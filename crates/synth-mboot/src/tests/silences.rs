use std::time::{Duration, Instant};

use super::common::{self, Device, Sent};
use super::*;

fn seconds(n: u64) -> Duration {
    Duration::from_secs(n)
}

fn started() -> Run {
    Run::start(job("plain"), Device::v15()).unwrap()
}

/// From `at`, the end came after `wait` and no sooner.
fn ended_after(run: &Run, at: Instant, wait: Duration) {
    assert_eq!(run.ended_at.expect("no end") - at, wait);
}

#[test]
fn a_block_of_the_reading_is_asked_4_times_1_5_s_apart() {
    let mut run = started();
    run.damage = Box::new(|m| (m.len() < 100).then_some(m));
    run.answer(0, true);
    let fault = failed(run.finish());
    assert_eq!(fault.state, State::StageRunning);
    let reads = run.times(|s| matches!(s, Sent::Read { address: 0, .. }));
    assert_eq!(reads.len(), 4);
    assert!(reads
        .windows(2)
        .all(|w| w[1] - w[0] == Duration::from_millis(1500)));
    ended_after(&run, reads[0], seconds(6));
}

#[test]
fn a_cut_reply_of_a_read_is_asked_again() {
    let mut run = started();
    let mut cut = false;
    run.damage = Box::new(move |mut m| {
        if !cut && m.len() > 500 {
            cut = true;
            m.truncate(200);
        }
        Some(m)
    });
    run.copy_made();
    assert_eq!(
        run.times(|s| matches!(s, Sent::Read { address: 0, .. }))
            .len(),
        2
    );
}

#[test]
fn the_crc_of_the_memory_is_awaited_15_s() {
    let mut run = started();
    run.answer(0, true);
    run.until(|r| r.times(|s| matches!(s, Sent::Check { .. })).len() == 1);
    run.inbox.clear();
    let asked = *run
        .times(|s| matches!(s, Sent::Check { .. }))
        .first()
        .unwrap();
    let fault = failed(run.finish());
    assert_eq!(fault.state, State::StageRunning);
    assert_eq!(run.times(|s| matches!(s, Sent::Check { .. })).len(), 1);
    ended_after(&run, asked, seconds(15));
}

#[test]
fn the_port_is_awaited_45_s_after_the_stage() {
    let mut run = started();
    run.port_returns = false;
    run.answer(0, true);
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::NotReturned);
    assert_eq!(fault.state, State::NotReturned);
    let stored =
        run.times(|s| matches!(s, Sent::Block { address, .. } if *address == common::STAGE_END));
    ended_after(&run, stored[0], seconds(45));
}

#[test]
fn the_port_is_awaited_60_s_after_the_write() {
    let mut run = started();
    run.second_consent();
    run.port_returns = false;
    run.answer(1, true);
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::NotReturned);
    assert_eq!(fault.state, State::NotReturned);
    let written =
        run.times(|s| matches!(s, Sent::Block { address, .. } if *address == common::IMAGE_END));
    ended_after(&run, written[0], seconds(60));
}

#[test]
fn the_write_bears_30_s_of_silence() {
    let mut run = started();
    run.second_consent();
    run.answer(1, true);
    run.image_reaches(1024);
    let last = *run
        .times(|s| matches!(s, Sent::Block { .. }))
        .last()
        .unwrap();
    run.inbox.clear();
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::WriteTimeout);
    assert_eq!(fault.state, State::StageRunning);
    ended_after(&run, last, seconds(30));
}

#[test]
fn a_silent_stage_upload_is_tried_with_each_package_once() {
    let mut device = Device::v15();
    device.deaf_updates = 2;
    let mut run = Run::start(job("plain"), device).unwrap();
    run.answer(0, true);
    let fault = failed(run.finish());
    assert_eq!(fault.kind, FaultKind::StageRefused);
    assert_eq!(fault.state, State::StageInterrupted);
    let updates = run.times(|s| *s == Sent::Update);
    assert_eq!(updates.len(), 2);
    ended_after(&run, updates[0], seconds(30));
}

#[test]
fn a_silent_device_after_its_return_ends_the_installation() {
    let mut run = started();
    run.answer(0, true);
    run.until(|r| r.device.returning.is_some());
    run.device.returning = Some(common::Mode::Mute);
    let fault = failed(run.finish());
    assert!(run.copy.is_none(), "{fault:?}");
}
