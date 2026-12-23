use std::time::Duration;

use super::common::{self, Device, Mode, Sent};
use super::*;

#[test]
fn a_v15_receives_an_admitted_firmware_through_both_consents_and_the_copy() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    assert_eq!(run.consents.len(), 1);
    assert!(run.consents[0].warnings.is_empty());
    let end = run.full();
    assert_eq!(
        end,
        End::Done {
            identity: identity_of("plain").into()
        }
    );
    assert_ne!(run.consents[0].id, run.consents[1].id);
    assert_eq!(run.device.received.len(), 2);
    assert_eq!(package_sum(&run.device.received[0]), image(PLAIN_STAGE));
    assert_eq!(package_sum(&run.device.received[1]), image(PLAIN_IMAGE));
}

#[test]
fn nothing_but_questions_leaves_before_the_first_consent() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    for _ in 0..3 {
        if let Some(wake) = run.wake {
            run.now = run.now.max(wake);
            let out = run.install.poll(run.now);
            run.take(out);
        }
    }
    assert!(run
        .sent()
        .iter()
        .all(|(_, s)| matches!(s, Sent::Identity | Sent::Info)));
}

#[test]
fn no_block_of_the_image_leaves_before_the_second_consent_and_the_kept_copy() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.copy_made();
    let stage_sent = run.log.len();
    assert_eq!(run.consents.len(), 1, "asked before the copy is kept");
    // the device asks a block of its own accord
    let out = run.install.receive(&common::block_request(0, 512), run.now);
    run.take(out);
    if run.end.is_none() {
        run.keep();
        run.until(|r| r.consents.len() == 2);
        let out = run.install.receive(&common::block_request(0, 512), run.now);
        run.take(out);
    }
    assert!(run.sent()[stage_sent..]
        .iter()
        .all(|(_, s)| matches!(s, Sent::Identity | Sent::Info)));
}

#[test]
fn only_the_listed_messages_leave_and_no_read_before_the_stage_named_itself() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.full();
    let sent = run.sent();
    assert!(sent.iter().all(|(_, s)| *s != Sent::Other));
    let first_info = sent.iter().position(|(_, s)| *s == Sent::Info).unwrap();
    let first_read = sent
        .iter()
        .position(|(_, s)| matches!(s, Sent::Read { .. }))
        .unwrap();
    let stage_stored = sent
        .iter()
        .position(
            |(_, s)| matches!(s, Sent::Block { address, .. } if *address == common::STAGE_END),
        )
        .unwrap();
    assert!(stage_stored < first_read && first_info < first_read);
    assert!(sent[stage_stored..first_read]
        .iter()
        .any(|(_, s)| *s == Sent::Info));
}

#[test]
fn the_copy_is_the_one_whose_crc_the_device_computes() {
    let mut device = Device::v15();
    device.honest_crc = false;
    let mut run = Run::start(job("plain"), device).unwrap();
    run.answer(0, true);
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::CopyMismatch);
    assert_eq!(fault.state, State::StageRunning);
    assert!(run.copy.is_none());
}

#[test]
fn a_copy_reads_back_from_its_bytes() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.copy_made();
    let bytes = run.copy.unwrap().bytes();
    assert_eq!(Copy::read(&bytes).unwrap().bytes(), bytes);
}

#[test]
fn another_version_or_an_altered_copy_is_unreadable() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.copy_made();
    let bytes = run.copy.unwrap().bytes();
    let mut altered: Vec<Vec<u8>> = [0, 1, 4, 8, bytes.len() / 2, bytes.len() - 1]
        .iter()
        .map(|&at| {
            let mut bytes = bytes.clone();
            bytes[at] ^= 0x01;
            bytes
        })
        .collect();
    altered.push(bytes[..bytes.len() - 1].to_vec());
    altered.push(Vec::new());
    for bytes in altered {
        let Err(fault) = Copy::read(&bytes) else {
            panic!("an altered copy was read");
        };
        assert_eq!(fault.kind, FaultKind::CopyUnreadable);
    }
}

#[test]
fn the_same_inputs_give_the_same_messages() {
    let messages = || {
        let mut run = Run::start(job("plain"), Device::v15()).unwrap();
        run.full();
        run.log.into_iter().map(|(_, m)| m).collect::<Vec<_>>()
    };
    assert_eq!(messages(), messages());
}

#[test]
fn an_image_the_memory_already_holds_ends_without_a_consent_or_a_write() {
    let mut first = Run::start(job("plain"), Device::v15()).unwrap();
    first.full();
    let mut device = first.device;
    device.mode = Mode::Program("FM-1_015".into());
    device.received.clear();
    let mut run = Run::start(job("plain"), device).unwrap();
    run.copy_made();
    run.keep();
    assert_eq!(run.finish(), End::AlreadyInPlace);
    assert_eq!(run.consents.len(), 1);
    assert_eq!(run.device.received.len(), 1, "only the stage");
}

/// A copy of the V15, and the device that holds the firmware installed over it.
fn installed() -> (Copy, Device) {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.full();
    let mut device = run.device;
    device.received.clear();
    device.after_write = "FM-1_015".into();
    (run.copy.unwrap(), device)
}

#[test]
fn a_copy_holding_the_v15_is_put_back_on_the_same_device() {
    let (copy, device) = installed();
    let mut run = Run::start(Job::Return { copy }, device).unwrap();
    assert_eq!(
        run.full(),
        End::Done {
            identity: "FM-1_015".into()
        }
    );
    assert!(run.consents[1].warnings.is_empty());
    // the identity in place carries 900 or more: the listed package goes first
    assert_eq!(package_sum(&run.device.received[0]), image(LISTED_STAGE));
    assert_eq!(package_sum(&run.device.received[1]), image(RETURN_IMAGE));
}

#[test]
fn a_copy_of_another_device_is_refused_once_the_stage_runs() {
    let (copy, mut device) = installed();
    device.unique_id = [9; 8];
    let mut run = Run::start(Job::Return { copy }, device).unwrap();
    run.answer(0, true);
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::AnotherDevice);
    assert_eq!(fault.state, State::StageRunning);
    assert_eq!(run.consents.len(), 1);
}

#[test]
fn a_copy_that_does_not_hold_the_v15_is_refused_before_anything_is_sent() {
    let (copy, device) = installed();
    let mut back = Run::start(Job::Return { copy }, device).unwrap();
    back.copy_made();
    let of_the_installed = back.copy.clone().unwrap();
    let mut device = Device::v15();
    device.mode = Mode::Program("FM-1_967".into());
    let fault = Run::start(
        Job::Return {
            copy: of_the_installed,
        },
        device,
    )
    .err()
    .expect("refused");
    assert_eq!(fault.kind, FaultKind::FirmwareNotAdmitted);
    assert_eq!(fault.state, State::NothingSent);
}

#[test]
fn a_return_starts_only_from_the_v15_or_a_listed_identity() {
    let (copy, mut device) = installed();
    device.mode = Mode::Program("FM-1_123".into());
    let fault = Run::start(Job::Return { copy }, device)
        .err()
        .expect("refused");
    assert_eq!(fault.kind, FaultKind::FirmwareNotAdmitted);
    assert_eq!(fault.state, State::NothingSent);
}

#[test]
fn the_second_package_follows_15_s_of_silence_under_the_same_consent() {
    let mut device = Device::v15();
    device.deaf_updates = 1;
    let mut run = Run::start(job("plain"), device).unwrap();
    let end = run.full();
    assert_eq!(
        end,
        End::Done {
            identity: identity_of("plain").into()
        }
    );
    assert_eq!(run.consents.len(), 2);
    let updates = run.times(|s| *s == Sent::Update);
    assert_eq!(updates[1] - updates[0], Duration::from_secs(15));
    assert_eq!(package_sum(&run.device.received[0]), image(LISTED_STAGE));
}

#[test]
fn a_stage_neither_package_of_which_is_taken_is_refused() {
    let (copy, listed) = installed();
    let cases = [
        (job("plain"), Device::v15()),
        (Job::Return { copy }, listed),
    ];
    for (job, mut device) in cases {
        device.deaf_updates = 2;
        let mut run = Run::start(job, device).unwrap();
        run.answer(0, true);
        let fault = failed(run.finish());
        assert_eq!(fault.kind, FaultKind::StageRefused);
        assert_eq!(fault.state, State::StageInterrupted);
        assert_eq!(run.times(|s| *s == Sent::Update).len(), 2);
    }
}

#[test]
fn a_silent_loader_is_questioned_while_the_stage_asks_its_blocks_again() {
    let loader = Mode::Program(common::STAGE_IDENTITY.into());
    let mut device = Device::v15();
    device.after_stage = loader.clone();
    let mut run = Run::start(job("plain"), device).unwrap();
    run.answer(0, true);
    run.until(|r| r.device.mode == loader);
    let back = run.now;
    run.until(|r| r.now - back >= Duration::from_secs(10));
    assert!(run.end.is_none(), "{:?}", run.end);
    run.device.mode = Mode::Stage;
    run.until(|r| r.copy.is_some());
    assert!(run.copy.is_some(), "{:?}", run.end);
}

#[test]
fn the_device_is_questioned_every_30_s_from_the_copy_to_the_second_consent() {
    let mut run = Run::start(job("plain"), Device::v15()).unwrap();
    run.copy_made();
    let copied = run.copied_at.unwrap();
    for kept in [false, true] {
        if kept {
            run.keep();
        }
        let from = run.now;
        run.until(|r| r.now - from > Duration::from_secs(100));
        assert!(run.end.is_none(), "{:?}", run.end);
    }
    let mut last = copied;
    let questions = run.times(|s| matches!(s, Sent::Identity | Sent::Info));
    for at in questions.into_iter().filter(|at| *at > copied) {
        assert!(at - last <= Duration::from_secs(30), "{:?}", at - last);
        last = at;
    }
    assert!(run.now - last <= Duration::from_secs(30));
}
