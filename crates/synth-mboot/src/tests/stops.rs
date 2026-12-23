use super::common::{Device, Mode};
use super::*;

/// How an installation is brought to a step.
type Reach<'a> = &'a dyn Fn(&mut Run);

fn stopped_and_silent(run: &mut Run, state: State) {
    let sent = run.log.len();
    run.stop();
    assert_eq!(run.end, Some(End::Stopped(state)));
    let out = run.install.poll(run.now);
    run.take(out);
    assert_eq!(run.log.len(), sent, "a message after the end");
}

fn started() -> Run {
    Run::start(job("plain"), Device::v15()).unwrap()
}

#[test]
fn a_stop_says_the_state_of_the_device_at_each_step() {
    let mut run = started();
    stopped_and_silent(&mut run, State::NothingSent);

    let mut run = started();
    run.answer(0, true);
    run.until(|r| {
        r.device
            .upload
            .as_ref()
            .is_some_and(|u| u.data.len() > 1024)
    });
    stopped_and_silent(&mut run, State::StageInterrupted);

    let mut run = started();
    run.answer(0, true);
    run.until(|r| r.times(|s| matches!(s, common::Sent::Read { .. })).len() > 4);
    stopped_and_silent(&mut run, State::StageRunning);

    let mut run = started();
    run.copy_made();
    stopped_and_silent(&mut run, State::StageRunning);
}

#[test]
fn the_firmware_is_whole_until_the_last_block_of_the_reading_and_partly_written_from_then_on() {
    for (held, state) in [
        (PLAIN_IMAGE.0 - 512, State::StageRunning),
        (PLAIN_IMAGE.0, State::PartlyWritten),
    ] {
        let mut run = started();
        run.second_consent();
        run.answer(1, true);
        run.image_reaches(held);
        assert_eq!(run.device.mode, Mode::Stage);
        stopped_and_silent(&mut run, state);
    }
}

#[test]
fn a_failed_send_ends_with_the_state_and_no_step_is_played_again() {
    let during_stage = |r: &mut Run| {
        r.answer(0, true);
        r.until(|r| {
            r.device
                .upload
                .as_ref()
                .is_some_and(|u| u.data.len() > 1024)
        });
    };
    let during_reading = |r: &mut Run| {
        r.answer(0, true);
        r.until(|r| r.times(|s| matches!(s, common::Sent::Read { .. })).len() > 4);
    };
    let during_write = |r: &mut Run| {
        r.second_consent();
        r.answer(1, true);
        r.image_reaches(1024);
    };
    let after_the_last_block = |r: &mut Run| {
        r.second_consent();
        r.answer(1, true);
        r.image_reaches(PLAIN_IMAGE.0);
    };
    let cases: [(Reach, State); 4] = [
        (&during_stage, State::StageInterrupted),
        (&during_reading, State::StageRunning),
        (&during_write, State::StageRunning),
        (&after_the_last_block, State::PartlyWritten),
    ];
    for (reach, state) in cases {
        let mut run = started();
        reach(&mut run);
        let sent = run.log.len();
        run.send_fails();
        let fault = failed(run.end.clone().expect("the end"));
        assert_eq!(fault.kind, FaultKind::SendFailed);
        assert_eq!(fault.state, state);
        let out = run.install.poll(run.now);
        run.take(out);
        assert_eq!(run.log.len(), sent);
    }
}
