//! `<prefix>/raw/syx` sends exactly the one SysEx message it was written as, or answers a
//! `/bridge/fault` with the cause and sends nothing. No socket, no MIDI port.

use osc_bridge::programs::Paced;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use crate::common::device_of;
use crossbeam_channel::{bounded, Receiver};
use osc_bridge::runtime::{dispatch_to_device, DeviceDispatch, ReplyTo, SendOsc};
use rosc::{OscMessage, OscType};

const RAW: &str = "/acme/raw/syx";

fn driver() -> osd::Device {
    device_of(r#"{ "device": { "name": "Acme", "vendor": "Acme", "revision": "A1", "osc_prefix": "/acme" }, "commands": [] }"#)
}

/// Sends the string to `RAW`; what was queued, and what the sender was told.
fn raw(text: &str) -> (Vec<Vec<u8>>, Vec<OscMessage>) {
    let (tx, rx): (_, Receiver<Paced>) = bounded(8);
    let st = DeviceDispatch::build(driver(), tx);
    let told: Arc<Mutex<Vec<OscMessage>>> = Default::default();
    let sink = told.clone();
    let reply: ReplyTo = Arc::new(move |_to, m| sink.lock().unwrap().push(m));
    let send_osc: SendOsc = Arc::new(|_| {});
    let from: SocketAddr = "127.0.0.1:9000".parse().unwrap();
    let m = OscMessage { addr: RAW.into(), args: vec![OscType::String(text.into())] };
    dispatch_to_device(&st, m, &send_osc, &reply, from);
    let told = told.lock().unwrap().clone();
    (rx.try_iter().map(|p| p.bytes).collect(), told)
}

fn fault_reason(told: &[OscMessage]) -> String {
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].addr, "/bridge/fault");
    match (&told[0].args[0], &told[0].args[1]) {
        (OscType::String(a), OscType::String(r)) => { assert_eq!(a, RAW); r.clone() }
        o => panic!("{o:?}"),
    }
}

#[test]
fn a_well_written_sysex_is_sent_as_written() {
    for (text, bytes) in [
        ("F0 43 10 4C 00 00 7F F7", vec![0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7F, 0xF7]),
        ("0xF0 0x7e 0x7F 06 01 0xf7", vec![0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7]),
    ] {
        let (sent, told) = raw(text);
        assert_eq!(sent, vec![bytes], "{text}");
        assert!(told.is_empty(), "{text}: {told:?}");
    }
}

#[test]
fn a_token_of_several_bytes_is_sent_as_those_bytes() {
    let (sent, told) = raw("F043104C00007FF7");
    assert_eq!(sent, vec![vec![0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7F, 0xF7]]);
    assert!(told.is_empty());
}

#[test]
fn a_token_that_is_not_a_hex_byte_sends_nothing_and_is_a_fault_naming_it() {
    for (text, token) in [("F0 43 10 4C 0G 00 7F F7", "0G"), ("F0 43 zz 7F F7", "zz"), ("F0 43 4 7F F7", "4"), ("F0 43 100 7F F7", "100")] {
        let (sent, told) = raw(text);
        assert!(sent.is_empty(), "{text}: {sent:?}");
        let reason = fault_reason(&told);
        assert!(reason.contains(token), "{text}: {reason}");
    }
}

#[test]
fn a_non_ascii_character_sends_nothing_and_is_a_fault() {
    let (sent, told) = raw("F0 43 é0 F7");
    assert!(sent.is_empty());
    fault_reason(&told);
}

#[test]
fn a_data_byte_above_7f_sends_nothing_and_is_a_fault() {
    for text in ["F0 43 80 F7", "F0 43 10 FF 00 F7"] {
        let (sent, told) = raw(text);
        assert!(sent.is_empty(), "{text}: {sent:?}");
        assert!(!fault_reason(&told).is_empty());
    }
}

#[test]
fn a_string_that_is_not_exactly_one_f0_f7_message_sends_nothing_and_says_why() {
    let (sent, told) = raw("43 10 4C F7");
    assert!(sent.is_empty());
    assert!(fault_reason(&told).contains("F0"));
    let (sent, told) = raw("F0 43 10 4C");
    assert!(sent.is_empty());
    assert!(fault_reason(&told).contains("F7"));
    let (sent, told) = raw("F0 01 F7 F0 02 F7");
    assert!(sent.is_empty());
    assert!(!fault_reason(&told).is_empty());
    let (sent, told) = raw("");
    assert!(sent.is_empty());
    assert!(!fault_reason(&told).is_empty());
}
