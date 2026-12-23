use std::collections::VecDeque;
use std::time::{Duration, Instant};

use synth_mboot::{Found, Probe};

use crate::common::{self, Device, Mode, Sent};

/// The probe of a device, with how long it took and what it sent, each at its time since the start.
fn probe(
    mut device: Device,
    mut at: impl FnMut(Duration, &mut Device),
) -> (Found, Duration, Vec<(Duration, Sent)>) {
    let start = Instant::now();
    let mut now = start;
    let (mut probe, mut out) = Probe::start(now);
    let mut inbox = VecDeque::new();
    let mut log = Vec::new();
    for _ in 0..1000 {
        if let Some(found) = out.found {
            return (found, now - start, log);
        }
        at(now - start, &mut device);
        for message in &out.messages {
            log.push((now - start, common::sent(&message.0)));
            inbox.extend(device.hear(&message.0));
        }
        out = match inbox.pop_front() {
            Some(reply) => {
                now += Duration::from_millis(1);
                probe.receive(&reply, now)
            }
            None => {
                now = now.max(out.wake.expect("the probe waits for nothing"));
                probe.poll(now)
            }
        };
    }
    panic!("the probe does not end");
}

fn of(mode: Mode) -> Device {
    Device {
        mode,
        ..Device::v15()
    }
}

#[test]
fn a_firmware_is_found_by_its_identity() {
    let (found, took, _) = probe(of(Mode::Program("FM-1_015".into())), |_, _| {});
    assert_eq!(found.identity.as_deref(), Some("FM-1_015"));
    assert!(found.stage.is_none());
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

#[test]
fn the_stage_is_found_with_its_version_chip_and_unique_id() {
    let (found, _, _) = probe(of(Mode::Stage), |_, _| {});
    assert_eq!(found.identity.as_deref(), Some(common::STAGE_IDENTITY));
    let stage = found.stage.expect("the stage");
    assert_eq!(stage.version, "0.9.0");
    assert_eq!(stage.chip, common::CHIP);
    assert_eq!(stage.unique_id, common::UID);
}

#[test]
fn a_silent_loader_is_questioned_15_s_before_it_is_taken_as_not_the_stage() {
    let loader = of(Mode::Program(common::STAGE_IDENTITY.into()));
    let (found, took, _) = probe(loader, |_, _| {});
    assert!(found.stage.is_none());
    assert!(took >= Duration::from_secs(15), "{took:?}");
    assert!(took < Duration::from_millis(16_500), "{took:?}");
}

#[test]
fn a_stage_that_answers_after_10_s_is_found() {
    let loader = of(Mode::Program(common::STAGE_IDENTITY.into()));
    let (found, _, _) = probe(loader, |since, device| {
        if since >= Duration::from_secs(10) {
            device.mode = Mode::Stage;
        }
    });
    assert!(found.stage.is_some());
}

#[test]
fn a_mute_device_is_unanswered_after_3_questions_of_identity_1_5_s_apart() {
    let (found, took, log) = probe(of(Mode::Mute), |_, _| {});
    assert!(found.identity.is_none() && found.stage.is_none());
    let asked: Vec<Duration> = log
        .iter()
        .filter(|(_, s)| *s == Sent::Identity)
        .map(|(at, _)| *at)
        .collect();
    let step = Duration::from_millis(1500);
    assert_eq!(asked, [Duration::ZERO, step, step * 2]);
    assert_eq!(took, step * 3);
}
