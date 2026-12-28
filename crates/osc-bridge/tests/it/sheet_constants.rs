//! A string constant of an OSC message a 0.8 sheet describes is sent as written: braces in it name
//! no argument. Sockets on the loopback only, no MIDI port.

use std::net::UdpSocket;
use std::sync::{Arc, Mutex};

use crate::common::read_device;
use osc_bridge::runtime::{dispatch_osc_to_device, OscDeviceHandle, ReplyTo, SendOsc};
use rosc::{OscMessage, OscPacket, OscType};
use serde_json::{json, Value};

/// What the software target of a 0.8 sheet receives, and what the sender is told, for one call of
/// its command `/play`, which takes `declared` and writes `sent`.
fn play(
    declared: Value,
    sent: Value,
    given: Vec<OscType>,
) -> (Option<OscMessage>, Vec<OscMessage>) {
    let target = UdpSocket::bind("127.0.0.1:0").unwrap();
    // Loopback delivery is done when `send_to` returns: nothing to wait for.
    target.set_nonblocking(true).unwrap();
    let sheet = json!({
        "$schema": "https://w3id.org/osd/0.8/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box",
            "transport": { "kind": "osc", "host": "127.0.0.1", "port": target.local_addr().unwrap().port() } },
        "commands": [{ "osc": "/play", "args": declared,
            "ways": [{ "ctrlType": "osc", "path": "/transport/play", "args": sent }] }]
    });
    let handle = OscDeviceHandle::build(read_device(&sheet.to_string())).unwrap();
    let told: Arc<Mutex<Vec<OscMessage>>> = Default::default();
    let sink = told.clone();
    let reply: ReplyTo = Arc::new(move |_, m| sink.lock().unwrap().push(m));
    let send: SendOsc = Arc::new(|_| {});
    let call = OscMessage {
        addr: "/box/play".into(),
        args: given,
    };
    dispatch_osc_to_device(
        &handle,
        call,
        &send,
        &reply,
        "127.0.0.1:9999".parse().unwrap(),
    );
    let mut buf = [0u8; 1024];
    let received = target.recv_from(&mut buf).ok().map(|(n, _)| {
        match rosc::decoder::decode_udp(&buf[..n]).unwrap().1 {
            OscPacket::Message(m) => m,
            other => panic!("{other:?}"),
        }
    });
    let told = told.lock().unwrap().clone();
    (received, told)
}

fn text(s: &str) -> OscType {
    OscType::String(s.into())
}

#[test]
fn a_string_constant_written_in_braces_is_sent_as_written() {
    for constant in ["{x}", "{}", "{two words}", "a{x}b"] {
        let (received, told) = play(
            json!([]),
            json!([{ "type": "string", "const": constant }]),
            vec![],
        );
        let received =
            received.unwrap_or_else(|| panic!("{constant}: nothing sent, told {told:?}"));
        assert_eq!(received.addr, "/transport/play", "{constant}");
        assert_eq!(received.args, [text(constant)], "{constant}");
        assert_eq!(told, [], "{constant}");
    }
}

#[test]
fn a_string_constant_naming_an_argument_in_braces_does_not_take_its_value() {
    let (received, told) = play(
        json!([{ "name": "x", "type": "int" }]),
        json!([{ "type": "string", "const": "{x}" }, { "type": "int32", "name": "x" }]),
        vec![OscType::Int(5)],
    );
    assert_eq!(
        received.map(|m| m.args),
        Some(vec![text("{x}"), OscType::Int(5)]),
        "{told:?}"
    );
}
