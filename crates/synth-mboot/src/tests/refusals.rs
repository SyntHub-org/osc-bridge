use super::common::{self, Device, Mode};
use super::*;

fn refused_before_sending(job: Job, device: Device) -> Fault {
    let fault = Run::start(job, device).err().expect("refused");
    assert_eq!(fault.state, State::NothingSent);
    fault
}

#[test]
fn a_package_that_is_not_its_cards_or_not_listed_is_refused_before_anything_is_sent() {
    let plain = common::package("plain");
    let garbage = vec![0x55; 0x2000];
    let listed = admitted_with(&[(garbage.clone(), "FM-1_900")]);
    let cases = [
        (
            Job::Firmware {
                package: plain.clone(),
                sha256: common::sha(b"other"),
                model: "FM-1".into(),
            },
            FaultKind::ChecksumMismatch,
        ),
        (job_of(plain, "MiniFM"), FaultKind::ModelMismatch),
        (job_of(garbage, "FM-1"), FaultKind::PackageUnreadable),
        (
            job_of(
                common::grown_package(&common::package("plain"), "FM-1_016", 0x7000),
                "FM-1",
            ),
            FaultKind::FirmwareNotAdmitted,
        ),
    ];
    for (job, expected) in cases {
        let fault = Run::start_listed(&listed, job, Device::v15())
            .err()
            .expect("refused");
        assert_eq!(fault.kind, expected);
        assert_eq!(fault.state, State::NothingSent);
    }
}

#[test]
fn an_installation_starts_from_the_v15_alone() {
    for identity in ["FM-1_014", "FM-1_016", "FM-1_967", "SMK-37_015"] {
        let mut device = Device::v15();
        device.mode = Mode::Program(identity.into());
        let fault = refused_before_sending(job("plain"), device);
        assert_eq!(fault.kind, FaultKind::FirmwareNotAdmitted, "{identity}");
    }
}

/// The fault of an installation refused once the stage runs: no second consent, no image.
fn refused_by_the_stage(name: &str, device: Device) -> Fault {
    let mut run = Run::start(job(name), device).unwrap();
    run.answer(0, true);
    run.until(|r| r.copy.is_some());
    if run.end.is_none() {
        run.keep();
    }
    let fault = failed(run.finish());
    assert_eq!(fault.state, State::StageRunning);
    assert_eq!(run.consents.len(), 1, "the second consent was asked");
    assert_eq!(run.device.received.len(), 1, "only the stage");
    fault
}

#[test]
fn a_chip_on_which_no_return_is_proven_is_refused() {
    for chip in [0xB36014, 0xEB6014, 0] {
        let mut device = Device::v15();
        device.chip = chip;
        assert_eq!(
            refused_by_the_stage("plain", device).kind,
            FaultKind::ChipNotAdmitted
        );
    }
}

#[test]
fn a_device_without_a_unique_id_is_refused() {
    for unique_id in [[0; 8], [0xFF; 8]] {
        let mut device = Device::v15();
        device.unique_id = unique_id;
        assert_eq!(
            refused_by_the_stage("plain", device).kind,
            FaultKind::NoUniqueId
        );
    }
}

#[test]
fn a_firmware_the_key_of_the_chip_does_not_open_is_refused() {
    assert_eq!(
        refused_by_the_stage("other-key", Device::v15()).kind,
        FaultKind::KeyMismatch
    );
}

#[test]
fn a_firmware_that_does_not_fit_or_reaches_what_the_device_keeps_is_refused() {
    // past the memory, and over the key area at its end
    for size in [0x10_1000, 0x10_0000] {
        let package = common::grown_package(&common::package("plain"), "FM-1_016", size);
        let listed = admitted_with(&[(package.clone(), "FM-1_900")]);
        let mut run = Run::start_listed(&listed, job_of(package, "FM-1"), Device::v15()).unwrap();
        run.answer(0, true);
        run.until(|r| r.copy.is_some());
        if run.end.is_none() {
            run.keep();
        }
        let fault = failed(run.finish());
        assert_eq!(fault.kind, FaultKind::ImageRefused, "{size:#x}");
        assert_eq!(fault.state, State::StageRunning);
        assert_eq!(run.consents.len(), 1);
    }
}

#[test]
fn a_firmware_that_reaches_the_calibration_of_the_device_is_refused() {
    // the same package is taken by a device that carries no calibration
    let package = common::grown_package(&common::package("plain"), "FM-1_016", 0xC2000);
    let listed = admitted_with(&[(package.clone(), "FM-1_967")]);
    let start = |device: Device| {
        let job = job_of(package.clone(), "FM-1");
        Run::start_listed(&listed, job, device).unwrap()
    };
    start(Device::v15()).second_consent();
    let mut device = Device::v15();
    common::calibrate(&mut device.memory);
    let mut run = start(device);
    run.answer(0, true);
    run.until(|r| r.copy.is_some());
    if run.end.is_none() {
        run.keep();
    }
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::ImageRefused);
    assert_eq!(fault.state, State::StageRunning);
    assert_eq!(run.consents.len(), 1);
}

#[test]
fn a_refused_first_consent_sends_nothing() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.answer(0, false);
    assert_eq!(run.finish(), End::Refused);
    assert!(run.log.is_empty());
}

#[test]
fn a_refused_second_consent_writes_nothing() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.second_consent();
    let before = run.log.len();
    run.answer(1, false);
    assert_eq!(run.finish(), End::Refused);
    assert_eq!(run.log.len(), before);
}

#[test]
fn another_program_than_the_stage_is_an_unexpected_identity() {
    for identity in ["FM-1_015", common::STAGE_IDENTITY] {
        let mut device = Device::v15();
        device.after_stage = Mode::Program(identity.into());
        let mut run = Run::start(job("plain"), device).unwrap();
        run.answer(0, true);
        let fault = failed(run.finish());
        assert_eq!(fault.kind, FaultKind::UnexpectedIdentity, "{identity}");
        assert!(run.copy.is_none());
    }
}

#[test]
fn another_identity_than_the_listed_one_after_the_write_is_unexpected() {
    // the one the package announces, not the one the list gives
    let mut device = Device::v15();
    device.after_write = "FM-1_016".into();
    let mut run = Run::start(job("plain"), device).unwrap();
    let fault = failed(run.full());
    assert_eq!(fault.kind, FaultKind::UnexpectedIdentity);
    assert_eq!(fault.state, State::OtherIdentity);
}

#[test]
fn a_block_request_outside_the_image_ends_the_write() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.second_consent();
    run.answer(1, true);
    run.image_reaches(1024);
    run.inbox.clear();
    run.inbox
        .push_back(common::block_request(PLAIN_IMAGE.0 as u32, 512));
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::WriteRefused);
    assert_eq!(fault.state, State::StageRunning);
}
