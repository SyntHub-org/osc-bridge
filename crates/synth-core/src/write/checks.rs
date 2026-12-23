//! What refuses a write before any message: the device, the sum of the file, the protocol, the
//! firmware it starts from, the identity the host cannot read.

use super::blocks::{sha, BlockTransfer, Payload};
use super::steps::{self, Run};
use super::{
    BackupStatus, Entry, Fault, FaultKind, Host, Job, Phase, Protocol, StartingFirmware, Write,
};

pub(super) fn judge(job: Job, file: &[u8], host: Host) -> Result<Write, Fault> {
    match job {
        Job::File { steps, path, .. } => Ok(write(
            file,
            BackupStatus::NoneDescribed,
            Entry::default(),
            Protocol::Steps(Run::new(steps, Some(path))),
        )),
        Job::Firmware {
            firmware,
            device,
            installed,
        } => {
            let firmware = targeted(&firmware, &device)?;
            let sum = sha(file);
            let packages = firmware.packages.iter().flatten();
            let published: Vec<&str> = firmware
                .release
                .iter()
                .filter_map(|r| r.sha256.as_deref())
                .chain(packages.clone().map(|p| p.sha256.as_str()))
                .collect();
            if !published.contains(&sum.as_str()) {
                let expected = if published.is_empty() {
                    "a sha256 in the descriptor".to_string()
                } else {
                    format!("sha256 {}", published.join(" or "))
                };
                return Err(Fault::new(
                    FaultKind::ChecksumMismatch,
                    Some(expected),
                    Some(format!("sha256 {sum}")),
                ));
            }
            // The package of the file says what it starts from in place of the install.
            let own = packages
                .filter(|p| p.sha256 == sum)
                .find_map(|p| p.starts_from.as_deref());
            let starts = own.or(install(&firmware)?.starts_from.as_deref());
            if let Some(starts) = starts {
                admit(starts, &installed, &device)?;
            }
            play(&firmware, file, host)
        }
        Job::Revert {
            official,
            revert,
            device,
        } => {
            let official = targeted(&official, &device)?;
            let sum = sha(file);
            if sum != revert.sha256 {
                return Err(Fault::new(
                    FaultKind::RevertMismatch,
                    Some(format!("sha256 {}", revert.sha256)),
                    Some(format!("sha256 {sum}")),
                ));
            }
            play(&official, file, host)
        }
    }
}

fn install(firmware: &osd::Firmware) -> Result<&osd::Install, Fault> {
    firmware
        .install
        .as_ref()
        .ok_or_else(|| Fault::refused("the descriptor declares no install"))
}

fn write(file: &[u8], backup: BackupStatus, entry: Entry, protocol: Protocol) -> Write {
    Write {
        file: file.to_vec(),
        backup,
        entry,
        protocol,
        phase: Phase::Consent,
        reached: 0,
        written: false,
        last_request: None,
        done: false,
    }
}

/// The firmware as it stands for `device`.
fn targeted(firmware: &osd::Firmware, device: &osd::ForDevice) -> Result<osd::Firmware, Fault> {
    let targets = firmware.targets.as_deref().unwrap_or_default();
    let same = |t: &osd::Target| t.device.vendor == device.vendor && t.device.model == device.model;
    targets
        .iter()
        .position(same)
        .and_then(|n| firmware.for_target(n))
        .ok_or_else(|| {
            let named: Vec<String> = targets
                .iter()
                .map(|t| format!("{} {}", t.device.vendor, t.device.model))
                .collect();
            Fault::new(
                FaultKind::DeviceNotTargeted,
                Some(named.join(" or ")),
                Some(format!("{} {}", device.vendor, device.model)),
            )
        })
}

/// The installed firmware must be one of `starts`.
fn admit(
    starts: &[osd::RunsOn],
    installed: &StartingFirmware,
    device: &osd::ForDevice,
) -> Result<(), Fault> {
    let admitted = match installed {
        StartingFirmware::Unreadable => false,
        StartingFirmware::Read { name, version } => starts.iter().any(|point| {
            let target = osd::Target {
                device: device.clone(),
                midi: None,
                based_on: None,
                runs_on: Some(point.clone()),
                input: None,
                parts: None,
                release: None,
                packages: None,
                install: None,
                hardware: None,
                remarks: Default::default(),
            };
            point.name == *name
                && (point.versions.is_none()
                    || matches!(osd::version_in_target(version, &target), osd::Fit::Yes))
        }),
    };
    if admitted {
        return Ok(());
    }
    let expected: Vec<String> = starts
        .iter()
        .map(|p| match &p.versions {
            None => p.name.clone(),
            Some(osd::BaseVersions::List(list)) => format!("{} {}", p.name, list.join(", ")),
            Some(osd::BaseVersions::Range(range)) => format!(
                "{} {} to {}",
                p.name,
                range.min.as_deref().unwrap_or("any"),
                range.max.as_deref().unwrap_or("any")
            ),
        })
        .collect();
    let found = match installed {
        StartingFirmware::Unreadable => "an unreadable firmware".to_string(),
        StartingFirmware::Read { name, version } => format!("{name} {version}"),
    };
    Err(Fault::new(
        FaultKind::StartingFirmwareMismatch,
        Some(expected.join(" or ")),
        Some(found),
    ))
}

/// The write of a firmware by the protocol of its install.
fn play(firmware: &osd::Firmware, file: &[u8], host: Host) -> Result<Write, Fault> {
    let install = install(firmware)?;
    let enter = install.enter.as_ref();
    let mut entry = Entry {
        send: None,
        wait_ms: enter.and_then(|e| e.wait_ms).unwrap_or(0).max(0) as u64,
        expect: enter.and_then(|e| e.expect.clone()),
    };
    if let Some(send) = enter.and_then(|e| e.send.as_deref()) {
        entry.send = Some(steps::message(send, file.len()).map_err(Fault::refused)?);
    }
    if !host.usb_identity && entry.expect.as_ref().is_some_and(|e| e.usb.is_some()) {
        return Err(Fault::new(
            FaultKind::UsbIdentityUnreadable,
            entry.expect.as_ref().map(super::identity::describe),
            None,
        ));
    }
    let protocol = match (
        install.protocol,
        &install.midi_steps,
        &install.block_request,
    ) {
        (Some(osd::InstallProtocol::MidiSteps), Some(steps), _) => {
            Protocol::Steps(Run::new(steps.clone(), None))
        }
        (Some(osd::InstallProtocol::MidiBlockRequest), _, Some(settings)) => {
            let payload = Payload {
                bytes: file.to_vec(),
                sha256: sha(file),
            };
            let (transfer, id) = BlockTransfer::start(vec![payload], settings.clone())?;
            Protocol::Blocks(transfer, id)
        }
        (found, ..) => {
            return Err(Fault::new(
                FaultKind::WriteRefused,
                Some("the protocol midi-steps or midi-block-request".into()),
                Some(format!("{found:?}")),
            ))
        }
    };
    let backup = match install.backup {
        Some(_) => BackupStatus::DescribedNotDone,
        None => BackupStatus::NoneDescribed,
    };
    Ok(write(file, backup, entry, protocol))
}
