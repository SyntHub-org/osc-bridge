//! A write by the protocol `midi-steps`: the messages of its steps, the waits, the replies of
//! OSD 0.8 (negative, wait, cancel, tries), the progress and the end.

use std::time::Duration;

use serde_json::{json, Value};
use synth_core::{End, FaultKind};

use crate::common::*;

const ACK: [u8; 4] = [0xF0, 0x7D, 2, 0xF7];
const NAK: [u8; 4] = [0xF0, 0x7D, 6, 0xF7];
const WAIT: [u8; 4] = [0xF0, 0x7D, 7, 0xF7];
const CANCEL: [u8; 4] = [0xF0, 0x7D, 8, 0xF7];

fn message(head: u8, text: &str, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xF0, 0x7D, head];
    out.extend_from_slice(text.as_bytes());
    if head == 3 {
        out.push(0);
    }
    out.extend_from_slice(data);
    out.push(0xF7);
    out
}

/// The steps of the common sheet, the write step completed with `more`.
fn with_write(more: Value) -> Value {
    let mut all = steps();
    let write = all[1].as_object_mut().unwrap();
    write.extend(more.as_object().unwrap().clone());
    all
}

/// A write of 10 bytes whose open message was answered: the first chunk is out.
fn at_first_chunk(steps: Value) -> Rig {
    let mut rig = Rig::consented(file_job(steps), &text_file(10));
    rig.take(); // the open message
    rig.receive(&ACK);
    rig
}

#[test]
fn a_write_sends_open_then_each_chunk_after_its_reply_and_delay_then_close_and_ends() {
    let file = text_file(10);
    let mut rig = Rig::consented(file_job(steps()), &file);
    assert_eq!(rig.take(), [message(1, "10", &[])]);
    for (n, chunk) in file.chunks(4).enumerate() {
        rig.receive(&ACK);
        // The pause of the step before comes first; the open step declares none.
        if n > 0 {
            assert_eq!(rig.sent, Vec::<Vec<u8>>::new(), "nothing before the delay");
            assert_eq!(rig.wake, Some(rig.now + Duration::from_millis(5)));
            rig.after(5);
        }
        assert_eq!(rig.take(), [message(3, &(n * 4).to_string(), chunk)]);
        assert!(rig.end.is_none());
    }
    rig.receive(&ACK);
    rig.after(5);
    assert_eq!(rig.take(), [message(4, "", &[])]);
    assert_eq!(rig.end, Some(End::Done));
    let progress = rig.progress.expect("a progress");
    assert_eq!((progress.written, progress.total), (10, 10));
}

#[test]
fn a_message_that_is_not_the_awaited_reply_is_ignored() {
    let mut rig = Rig::consented(file_job(steps()), &text_file(10));
    rig.take();
    rig.receive(&[0xF0, 0x7D, 99, 0xF7]);
    rig.receive(&[0x90, 60, 100]);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
    assert!(rig.end.is_none());
}

#[test]
fn the_time_to_wake_at_is_the_end_of_the_declared_reply_delay() {
    let rig = Rig::consented(file_job(steps()), &text_file(10));
    assert_eq!(rig.wake, Some(rig.now + Duration::from_millis(500)));
}

#[test]
fn a_reply_that_does_not_come_ends_the_write_as_timed_out_and_nothing_was_written() {
    let mut rig = Rig::consented(file_job(steps()), &text_file(10));
    rig.take();
    rig.after(499);
    assert!(rig.end.is_none());
    rig.after(1);
    let fault = rig.failure();
    assert_eq!(fault.kind, FaultKind::WriteTimeout);
    assert!(!fault.written);
}

#[test]
fn a_timeout_after_a_chunk_sends_the_close_once_and_says_the_device_is_partly_written() {
    let mut rig = at_first_chunk(steps());
    rig.take();
    rig.after(500);
    assert_eq!(rig.take(), [message(4, "", &[])]);
    let fault = rig.failure();
    assert_eq!(fault.kind, FaultKind::WriteTimeout);
    assert!(fault.written);
    rig.after(5000);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
}

#[test]
fn a_negative_reply_plays_the_step_again_up_to_its_tries() {
    let steps = with_write(json!({"reply_nak": [240, 125, 6], "retries": 2}));
    let mut rig = at_first_chunk(steps);
    let chunk = rig.take();
    rig.receive(&NAK);
    rig.after(5);
    assert_eq!(rig.take(), chunk, "played a second time");
    assert!(rig.end.is_none());
    rig.receive(&NAK);
    rig.after(5);
    let fault = rig.failure();
    assert_eq!(fault.kind, FaultKind::WriteRefused);
    assert!(fault.written);
}

#[test]
fn a_reply_that_asks_to_wait_has_the_reply_awaited_again_without_playing_the_step() {
    let steps = with_write(json!({"reply_wait": [240, 125, 7]}));
    let mut rig = at_first_chunk(steps);
    rig.take();
    rig.after(400);
    rig.receive(&WAIT);
    rig.after(400);
    assert_eq!(
        rig.sent,
        Vec::<Vec<u8>>::new(),
        "the step is not played again"
    );
    assert!(rig.end.is_none(), "the delay starts again at the wait");
    rig.receive(&ACK);
    rig.after(5);
    assert_eq!(rig.take(), [message(3, "4", b"efgh")]);
}

#[test]
fn a_reply_that_cancels_abandons_the_write() {
    let steps = with_write(json!({"reply_cancel": [240, 125, 8]}));
    let mut rig = at_first_chunk(steps);
    rig.receive(&CANCEL);
    let fault = rig.failure();
    assert_eq!(fault.kind, FaultKind::WriteRefused);
    assert!(fault.written);
}

#[test]
fn a_number_without_as_is_written_as_four_bytes_of_7_bits_the_most_significant_first() {
    let mut all = steps();
    all[0]["send"] = json!([240, 125, 1, {"file": "size"}, 247]);
    let mut rig = Rig::consented(file_job(all), &text_file(200));
    assert_eq!(rig.take(), [[0xF0, 0x7D, 1, 0, 0, 1, 72, 0xF7]]);
}

#[test]
fn the_same_inputs_give_the_same_messages() {
    let run = || {
        let mut rig = at_first_chunk(steps());
        rig.receive(&ACK);
        rig.after(5);
        rig.sent
    };
    assert_eq!(run(), run());
}
