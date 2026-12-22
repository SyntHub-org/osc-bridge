//! One generic gesture puts the export of a device on a recognised target
//! device. What the target receives, and the way it receives it, are read in
//! its own descriptor (`resources`): the format the resource exports, the path
//! of the file, and the steps of a file written by SysEx. Nothing here names a
//! device.
//!
//! A write on the target is always taken for one that may overwrite a file
//! (the device is not read first): without the person's consent nothing is
//! sent, and what would be written is returned.

use std::time::Instant;

use osd::{Device, FileItem, SendToken, StepKind};
use synth_core::{End, Fault, Host, Job, MidiMessage, Outputs, Write};

use crate::export::{self, Format, Loss};
use crate::midi_port::Midi;
use crate::programs::Clock;

/// What the gesture did, or, without consent, would do.
#[derive(Debug, Clone, PartialEq)]
pub struct Installed {
    /// The format of the export, by its name.
    pub format: String,
    /// What carries the file (`sysex`).
    pub way: String,
    /// The path of the file on the target.
    pub path: String,
    /// The size of the file, in bytes.
    pub size: usize,
    /// What the format could not carry.
    pub lost: Vec<Loss>,
    /// Whether the file was written.
    pub written: bool,
    /// The messages sent.
    pub messages: usize,
}

/// The `export --on` command: load both descriptors, take the MIDI from `open` (the guarded
/// `midi_port::open_hardware` for the program, the shared fake hardware for a test), and put the
/// export of `source` on `target`. A MIDI system that cannot be opened is an error naming it
/// and the cause.
pub fn install_command(
    source: &std::path::Path,
    target: &std::path::Path,
    confirm_overwrite: bool,
    open: crate::midi_port::Opener,
) -> anyhow::Result<Installed> {
    let source = crate::device::load(source)?;
    let target = crate::device::load(target)?;
    let mut midi = open().map_err(|e| {
        anyhow::anyhow!(
            "{} cannot be reached (MIDI system): {e}",
            export::device_title(&target)
        )
    })?;
    install(
        &source,
        &target,
        confirm_overwrite,
        midi.as_mut(),
        &mut crate::programs::SystemClock,
    )
    .map_err(anyhow::Error::msg)
}

/// Put the export of `source` on `target`, by the way `target`'s descriptor
/// declares. Without `confirm_overwrite` nothing is sent.
pub fn install(
    source: &Device,
    target: &Device,
    confirm_overwrite: bool,
    midi: &mut dyn Midi,
    clock: &mut dyn Clock,
) -> Result<Installed, String> {
    let name = export::device_title(target);
    let (resource, write) = target
        .resources
        .iter()
        .flatten()
        .filter(|r| r.can_set != osd::CanSet::None)
        .find_map(|r| {
            r.via
                .as_ref()?
                .file_write
                .as_ref()
                .filter(|w| w.steps.is_some())
                .map(|w| (r, w))
        })
        .ok_or_else(|| {
            format!("{name} declares no format it receives by a file written: nothing to put on it")
        })?;
    if write.carried_by != Some(osd::CarriedBy::Sysex) {
        return Err(format!(
            "{name} declares no way it receives {} that is known here (carried_by sysex)",
            resource.export
        ));
    }
    let unplayed: Vec<&str> = write
        .steps
        .iter()
        .flatten()
        .flat_map(crate::device::unplayed_step_keys)
        .collect();
    if !unplayed.is_empty() {
        return Err(format!(
            "{name} declares a file write with `{}`, which is not played: nothing is sent",
            unplayed.join("`, `")
        ));
    }
    let unnumbered = write
        .steps
        .iter()
        .flatten()
        .flat_map(|s| &s.send)
        .any(|token| {
            matches!(
                token,
                SendToken::File {
                    item: FileItem::Size | FileItem::Offset | FileItem::ChunkSize,
                    as_: None,
                }
            )
        });
    if unnumbered {
        return Err(format!(
            "{name} declares a file write with a number without `as`, which is not played: nothing is sent"
        ));
    }
    let way = format!("{:?}", osd::CarriedBy::Sysex).to_lowercase();
    let format: Format = resource
        .export
        .parse()
        .map_err(|e: anyhow::Error| format!("{name}: {e}"))?;
    let path = osd::resource_path(target, &resource.resource, source)
        .map_err(|e| format!("{name}: {e}"))?;
    let port = port_of(target, &midi.outputs())
        .ok_or_else(|| format!("{name} is not plugged: no MIDI output port is its own"))?;
    let out = export::export(source, format).map_err(|e| {
        format!(
            "the export of {} as {} cannot be built: {e}",
            export::device_title(source),
            format.name()
        )
    })?;
    let file = out.value.into_bytes();
    let mut done = Installed {
        format: format.name().into(),
        way,
        path,
        size: file.len(),
        lost: out.lost,
        written: false,
        messages: 0,
    };
    if !confirm_overwrite {
        return Ok(done);
    }
    let job = Job::File {
        steps: write.steps.clone().unwrap_or_default(),
        path: done.path.clone(),
        device: osd::ForDevice {
            descriptor: None,
            vendor: target.device.vendor.clone().unwrap_or_default(),
            model: target.device.name.clone(),
            remarks: Default::default(),
        },
    };
    done.messages = play(job, &done.path, &file, &port, midi, clock, &name)?;
    done.written = true;
    Ok(done)
}

/// The output port that is the target's: one a port rule of its descriptor names
/// (a rule without direction or of the output direction), or, for a descriptor
/// without rules, a port name that holds its own name.
fn port_of(target: &Device, outputs: &[String]) -> Option<String> {
    let rules = target
        .identity
        .as_ref()
        .map(|i| crate::device::kept_list(&i.ports))
        .unwrap_or_default();
    let own = [target.device.name.clone()];
    outputs
        .iter()
        .find(|p| {
            if rules.is_empty() {
                crate::recognition::port_matches(&own, p)
            } else {
                crate::recognition::rules_match(rules, None, p)
            }
        })
        .cloned()
}

/// Run the write of the core on the port of the target; the number of messages sent.
///
/// The time given to the write is the one that passed for it: what the clock slept and what was
/// waited for a reply.
fn play(
    job: Job,
    path: &str,
    file: &[u8],
    port: &str,
    midi: &mut dyn Midi,
    clock: &mut dyn Clock,
    name: &str,
) -> Result<usize, String> {
    let host = Host {
        usb_identity: false,
    };
    let mut write = Write::start(job, file, host)
        .map_err(|fault| format!("the file write on {name} is refused: {}", why(&fault)))?;
    let mut now = Instant::now();
    let consent = write
        .poll(now)
        .consent
        .ok_or_else(|| format!("the file write on {name} asks no consent"))?;
    write.consent(consent.id, true);
    let context = format!("write {path} on {name}");
    let mut sent = 0;
    let mut out = write.poll(now);
    loop {
        let mut failed = None;
        for message in &out.messages {
            if let Some(End::Failed(fault)) = &out.end {
                // The message that follows a fault is the close, sent once.
                let close = midi.send(port, std::slice::from_ref(&message.0), &context);
                return Err(failure(fault, Some(close), path, name, sent));
            }
            if let Err(e) = midi.send(port, std::slice::from_ref(&message.0), &context) {
                failed = Some(e);
                break;
            }
            sent += 1;
        }
        if let Some(e) = failed {
            out = write.send_failed(&e);
            continue;
        }
        match &out.end {
            Some(End::Done) => return Ok(sent),
            Some(End::Failed(fault)) => return Err(failure(fault, None, path, name, sent)),
            Some(End::Stopped { .. }) => return Err(format!("the file write on {name} stopped")),
            None => {}
        }
        let wake = out
            .wake
            .ok_or_else(|| format!("the file write on {name} waits for nothing"))?;
        let wait = wake.saturating_duration_since(now);
        out = if out.awaiting_reply {
            match reply(&mut write, port, midi.received(wait), now) {
                Some(out) => out,
                None => {
                    now = wake;
                    write.poll(now)
                }
            }
        } else {
            if !wait.is_zero() {
                clock.sleep(wait);
                now = wake;
            }
            write.poll(now)
        };
    }
}

/// Give the write the messages of the target until one moves it on; None when none does.
fn reply(
    write: &mut Write,
    port: &str,
    received: Vec<(String, Vec<u8>)>,
    now: Instant,
) -> Option<Outputs> {
    received
        .into_iter()
        .filter(|(from, _)| from == port)
        .map(|(_, message)| write.receive(MidiMessage(message), now))
        .find(|out| !out.awaiting_reply || !out.messages.is_empty() || out.end.is_some())
}

fn why(fault: &Fault) -> &str {
    fault.found.as_deref().unwrap_or("refused")
}

/// The error of a write that failed on the way: the step reached, the messages already sent,
/// what became of the close (`close` is how its sending went) and what state the file may be in.
fn failure(
    fault: &Fault,
    close: Option<Result<(), String>>,
    path: &str,
    name: &str,
    sent: usize,
) -> String {
    let kind = fault.step.unwrap_or(StepKind::Open);
    let failed = format!(
        "{} step of the file write on {name}: {} ({sent} message(s) already sent, no retry)",
        step_name(kind),
        why(fault)
    );
    // The writes went: the file is whole, but the close did not, so it may still be open.
    if kind == StepKind::Close {
        return format!("{failed}; the file {path} may have stayed open on {name}: check the device before using it again");
    }
    // Nothing is open on the target while the open message has not gone.
    if sent == 0 {
        return failed;
    }
    let close = close.or_else(|| fault.close_unbuilt.clone().map(Err));
    let mut said = match close {
        Some(Err(why)) => format!(
            "{failed}; the close message did not go ({why}): the file may have stayed open on {name}"
        ),
        _ => format!("{failed}; the close message was sent"),
    };
    if kind == StepKind::Write {
        said.push_str(&format!(
            "; the file {path} on {name} is incomplete: reinstall it"
        ));
    }
    said
}

/// The word a descriptor gives a step: `open`, `write`, `close`.
fn step_name(kind: StepKind) -> String {
    format!("{kind:?}").to_lowercase()
}
