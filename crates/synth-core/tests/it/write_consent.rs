//! Nothing is sent without the consent of the person; the request says what it knows of a backup;
//! the caller stops a write at any time.

use serde_json::json;
use synth_core::{BackupStatus, End, FaultKind};

use crate::common::*;

const ACK: [u8; 4] = [0xF0, 0x7D, 2, 0xF7];

fn block_sheet(file: &[u8]) -> serde_json::Value {
    sheet(file, block_install(usb_expect()))
}

#[test]
fn nothing_is_sent_while_the_consent_is_not_answered() {
    let file = file(100);
    let mut rig = Rig::start(job(&block_sheet(&file)), &file, HOST);
    assert!(rig.consent.is_some());
    rig.after(60_000);
    rig.receive(&request(0, 4));
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
}

#[test]
fn a_file_write_asks_for_the_consent_alone_before_its_first_message() {
    let mut rig = Rig::start(file_job(steps()), &text_file(10), BLIND_HOST);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
    assert!(rig.expect.is_none());
    assert_eq!(
        rig.consent.as_ref().unwrap().backup,
        BackupStatus::NoneDescribed
    );
    rig.answer_consent(true);
    assert_eq!(rig.take(), [b"\xF0\x7D\x0110\xF7".to_vec()]);
}

#[test]
fn a_refused_consent_ends_the_write_as_refused_and_nothing_is_ever_sent() {
    let file = file(100);
    let mut rig = Rig::start(job(&block_sheet(&file)), &file, HOST);
    rig.answer_consent(false);
    let fault = rig.failure();
    assert_eq!(fault.kind, FaultKind::WriteRefused);
    assert!(!fault.written);
    rig.receive(&request(0, 4));
    rig.after(60_000);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
}

#[test]
fn the_consent_request_of_a_sheet_without_backup_says_no_backup_is_described() {
    let file = file(100);
    let rig = Rig::start(job(&block_sheet(&file)), &file, HOST);
    assert_eq!(rig.consent.unwrap().backup, BackupStatus::NoneDescribed);
}

#[test]
fn a_described_backup_is_said_not_done_and_the_memory_is_not_read() {
    let file = file(100);
    let mut install = block_install(usb_expect());
    install["backup"] = json!({"what": "content", "protocol": "file-copy",
                               "restores": true, "folder": "/SOUNDS"});
    let mut rig = Rig::start(job(&sheet(&file, install)), &file, HOST);
    assert_eq!(
        rig.consent.as_ref().unwrap().backup,
        BackupStatus::DescribedNotDone
    );
    rig.answer_consent(true);
    assert_eq!(rig.take(), [ENTER], "the write starts, no reading first");
}

#[test]
fn a_stop_before_the_first_block_sends_nothing_more_and_says_the_device_is_untouched() {
    let file = file(100);
    let mut rig = Rig::consented(job(&block_sheet(&file)), &file);
    rig.take();
    rig.stop();
    assert_eq!(rig.end, Some(End::Stopped { written: false }));
    rig.receive(&request(0, 4));
    rig.after(60_000);
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
}

#[test]
fn a_stop_after_a_block_says_the_device_is_partly_written() {
    let file = file(100);
    let mut rig = Rig::consented(job(&block_sheet(&file)), &file);
    assert_eq!(rig.ask(0, 4).len(), 1);
    rig.stop();
    assert_eq!(rig.end, Some(End::Stopped { written: true }));
    assert_eq!(rig.ask(4, 4), Vec::<Vec<u8>>::new());
}

#[test]
fn a_stop_of_a_file_write_after_its_open_message_alone_says_the_device_is_untouched() {
    let mut rig = Rig::consented(file_job(steps()), &text_file(10));
    rig.stop();
    assert_eq!(rig.end, Some(End::Stopped { written: false }));
}

#[test]
fn a_stop_of_a_file_write_after_a_chunk_says_the_device_is_partly_written() {
    let mut rig = Rig::consented(file_job(steps()), &text_file(10));
    rig.receive(&ACK);
    rig.stop();
    assert_eq!(rig.end, Some(End::Stopped { written: true }));
}
