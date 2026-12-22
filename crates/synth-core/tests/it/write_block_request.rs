//! The exchange of `midi-block-request`: the device asks for each block, the computer answers
//! with the requested bytes, and each pass ends with `success`.

use serde_json::json;
use synth_core::{End, FaultKind};

use crate::common::*;

fn started(file: &[u8], install: serde_json::Value) -> Rig {
    let mut rig = Rig::consented(job(&sheet(file, install)), file);
    assert_eq!(rig.take(), [ENTER], "the first pass awaits no identity");
    rig
}

fn plain(file: &[u8]) -> Rig {
    started(file, block_install(usb_expect()))
}

#[test]
fn requests_in_any_order_and_repeated_receive_the_requested_bytes_pass_after_pass() {
    let file = file(600);
    let mut rig = plain(&file);
    for pass in 0..2 {
        for (address, length) in [(300u32, 48u32), (0, 1), (300, 48), (599, 1), (7, 200)] {
            let from = address as usize;
            assert_eq!(
                rig.ask(address, length),
                [response(address, &file[from..from + length as usize])],
                "pass {pass}, address {address}"
            );
        }
        rig.end_pass(pass);
        if pass == 0 {
            assert!(rig.end.is_none());
            rig.take();
            rig.arrived(USB);
            assert_eq!(rig.take(), [ENTER]);
        }
    }
    assert_eq!(rig.end, Some(End::Done));
}

#[test]
fn only_the_request_of_8_bytes_at_its_end_address_ends_a_pass() {
    let file = file(6100);
    let mut rig = plain(&file);
    for pass in 0..2 {
        // Its own end address asked with another length, and the one of the other pass with 8.
        let own = PASSES[pass];
        let other = PASSES[1 - pass];
        for (address, length) in [(own, 4u32), (own, 7), (own, 9), (other, 8)] {
            let from = address as usize;
            assert_eq!(
                rig.ask(address, length),
                [response(address, &file[from..from + length as usize])],
                "pass {pass}, {length} bytes at address {address}"
            );
        }
        rig.end_pass(pass);
        if pass == 0 {
            assert!(rig.end.is_none());
            rig.arrived(USB);
        }
    }
    assert_eq!(rig.end, Some(End::Done));
}

#[test]
fn an_address_skips_the_bytes_the_device_does_not_see() {
    let file = file(1200);
    let mut install = block_install(usb_expect());
    install["block_request"]["file_blocks"] = json!({"count": 20, "bytes": 48, "served": 47});
    let mut rig = started(&file, install);
    for (address, byte) in [(46u32, 46usize), (47, 48), (940, 960), (1179, 1199)] {
        assert_eq!(
            rig.ask(address, 1),
            [response(address, &file[byte..=byte])],
            "address {address}"
        );
    }
    assert_eq!(
        rig.ask(45, 4),
        [response(45, &[file[45], file[46], file[48], file[49]])]
    );
    rig.receive(&request(1180, 1));
    assert_eq!(rig.failure().kind, FaultKind::WriteRefused);
}

#[test]
fn the_progress_gives_the_time_of_the_last_request() {
    let file = file(100);
    let mut rig = plain(&file);
    rig.after(10);
    rig.ask(0, 4);
    let first = rig.now;
    assert_eq!(rig.progress.as_ref().unwrap().last_request, Some(first));
    rig.after(3_600_000);
    assert!(
        rig.end.is_none(),
        "no delay is imposed between two requests"
    );
    rig.ask(4, 4);
    assert_eq!(rig.progress.as_ref().unwrap().last_request, Some(rig.now));
}

#[test]
fn a_request_outside_the_file_stops_the_write_as_refused() {
    let file = file(100);
    for (address, length) in [(100u32, 1u32), (99, 2), (4_000_000, 4)] {
        let mut rig = plain(&file);
        rig.receive(&request(address, length));
        let fault = rig.failure();
        assert_eq!(fault.kind, FaultKind::WriteRefused, "{address} {length}");
        assert!(!fault.written);
        assert_eq!(rig.ask(0, 4), Vec::<Vec<u8>>::new());
    }
}

#[test]
fn a_request_outside_the_file_after_a_block_says_the_device_is_partly_written() {
    let file = file(100);
    let mut rig = plain(&file);
    rig.ask(0, 4);
    rig.receive(&request(100, 1));
    assert!(rig.failure().written);
}

#[test]
fn a_foreign_or_damaged_message_is_ignored() {
    let file = file(100);
    let mut rig = plain(&file);
    for message in [
        foreign_request(0, 4),
        damaged_request(0, 4),
        vec![0xF0, 0x7D, 0xF7],
        vec![0xF0, 0xF7],
        vec![0x90, 60, 100],
    ] {
        rig.receive(&message);
    }
    assert_eq!(rig.sent, Vec::<Vec<u8>>::new());
    assert!(rig.end.is_none());
    assert_eq!(rig.ask(0, 4), [response(0, &file[0..4])]);
}
