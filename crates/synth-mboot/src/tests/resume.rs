use super::common::{self, Device, Mode};
use super::*;

/// A firmware install stopped after the last block of the reading: the copy, and the device.
fn stopped_firmware() -> (Copy, Device) {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.second_consent();
    run.answer(1, true);
    run.image_reaches(PLAIN_IMAGE.0);
    run.stop();
    let mut device = run.device;
    device.upload = None;
    device.received.clear();
    let copy = Copy::read(&run.copy.unwrap().bytes()).unwrap();
    (copy, device)
}

#[test]
fn a_stopped_write_of_a_firmware_is_resumed_with_the_same_package() {
    let (before, device) = stopped_firmware();
    let resume = Job::Resume {
        bytes: common::package("plain"),
        before,
    };
    let mut run = Run::start(resume, device).unwrap();
    run.until(|r| !r.consents.is_empty());
    run.answer(0, true);
    assert_eq!(
        run.finish(),
        End::Done {
            identity: identity_of("plain").into()
        }
    );
    assert!(run.copy.is_none(), "a resumption makes no copy");
    assert_eq!(run.device.received.len(), 1, "no stage is sent");
    assert_eq!(package_sum(&run.device.received[0]), image(PLAIN_IMAGE));
}

#[test]
fn a_stopped_return_is_resumed_with_the_same_copy_and_no_other() {
    let mut install = Run::start(job("plain"), Device::v15()).unwrap();
    install.full();
    let v15 = install.copy.unwrap();
    let mut device = install.device;
    device.after_write = "FM-1_015".into();
    let mut back = Run::start(Job::Return { copy: v15.clone() }, device).unwrap();
    back.second_consent();
    back.answer(1, true);
    back.image_reaches(RETURN_IMAGE.0);
    back.stop();
    let during = back.copy.clone().unwrap();
    let mut device = back.device;
    device.upload = None;
    device.received.clear();

    let other = Job::Resume {
        bytes: during.bytes(),
        before: during.clone(),
    };
    let fault = refusal(other, clone_of(&device));
    assert_eq!(fault.kind, FaultKind::AnotherPackage);
    assert_eq!(fault.state, State::PartlyWritten);

    let same = Job::Resume {
        bytes: v15.bytes(),
        before: during,
    };
    let mut run = Run::start(same, device).unwrap();
    run.until(|r| !r.consents.is_empty());
    run.answer(0, true);
    assert_eq!(
        run.finish(),
        End::Done {
            identity: "FM-1_015".into()
        }
    );
    assert_eq!(package_sum(&run.device.received[0]), image(RETURN_IMAGE));
}

fn clone_of(device: &Device) -> Device {
    Device {
        mode: device.mode.clone(),
        memory: device.memory.clone(),
        unique_id: device.unique_id,
        ..Device::v15()
    }
}

/// The fault of a resumption, given at the start or once the device is questioned.
fn refusal(job: Job, device: Device) -> Fault {
    match Run::start(job, device) {
        Err(fault) => fault,
        Ok(mut run) => {
            run.until(|r| !r.consents.is_empty());
            let fault = failed(run.end.expect("a consent was asked"));
            assert!(run.device.received.is_empty());
            fault
        }
    }
}

#[test]
fn a_resumption_refuses_another_package_and_another_device() {
    let (before, device) = stopped_firmware();
    let other_package = Job::Resume {
        bytes: common::package("elsewhere"),
        before: before.clone(),
    };
    let fault = refusal(other_package, clone_of(&device));
    assert_eq!(fault.kind, FaultKind::AnotherPackage);
    assert_eq!(fault.state, State::PartlyWritten);

    let mut other = clone_of(&device);
    other.unique_id = [9; 8];
    let same = Job::Resume {
        bytes: common::package("plain"),
        before,
    };
    let fault = refusal(same, other);
    assert_eq!(fault.kind, FaultKind::AnotherDevice);
    assert_eq!(fault.state, State::PartlyWritten);
}

#[test]
fn a_resumption_requires_the_stage_running() {
    let (before, mut device) = stopped_firmware();
    device.mode = Mode::Program("FM-1_015".into());
    let job = Job::Resume {
        bytes: common::package("plain"),
        before,
    };
    let fault = Run::start(job, device).err().expect("refused");
    assert_eq!(fault.kind, FaultKind::StageNotRunning);
}

#[test]
fn a_resumption_stopped_at_any_step_leaves_the_firmware_partly_written() {
    for reach in [false, true] {
        let (before, device) = stopped_firmware();
        let job = Job::Resume {
            bytes: common::package("plain"),
            before,
        };
        let mut run = Run::start(job, device).unwrap();
        if reach {
            run.until(|r| !r.consents.is_empty());
            run.answer(0, true);
            run.image_reaches(1024);
        }
        run.stop();
        assert_eq!(run.end, Some(End::Stopped(State::PartlyWritten)));
    }
}
