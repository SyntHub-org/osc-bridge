//! The reference frames of the relay protocol (`tests/fixtures/relay_frames.json`): the contract
//! the other doors read. What `osc-bridge connect` builds equals them field for field; what it
//! reads is recognised from them.

use osc_bridge::synthub::relay_protocol::{
    confirm_reply_frame, is_identity_request, midi_in_frame, needs_confirmation, parse_door_frame,
    ports_frame, ready_frame, share_frame, ServerFrame,
};
use serde_json::{json, Value};

fn reference() -> Value {
    serde_json::from_str(include_str!("../fixtures/relay_frames.json"))
        .expect("reference frames are JSON")
}

fn frame_text(name: &str) -> String {
    reference()[name].to_string()
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn messages_of(name: &str) -> Vec<Vec<u8>> {
    reference()[name]["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            m.as_array()
                .unwrap()
                .iter()
                .map(|b| b.as_u64().unwrap() as u8)
                .collect()
        })
        .collect()
}

#[test]
fn ports_frame_equals_its_reference_frame() {
    let frame = ports_frame(&strings(&["Out A", "Out B"]), &strings(&["In A"]));
    assert_eq!(frame, reference()["ports"]);
}

#[test]
fn ports_frame_with_no_ports_keeps_both_lists() {
    let frame = ports_frame(&[], &[]);
    assert_eq!(
        frame,
        json!({ "type": "ports", "outputs": [], "inputs": [] })
    );
}

#[test]
fn share_frame_equals_its_reference_frame() {
    assert_eq!(share_frame(true), reference()["share"]);
}

#[test]
fn share_frame_carries_only_whether_sharing_is_enabled() {
    assert_eq!(
        share_frame(false),
        json!({ "type": "share", "enabled": false })
    );
}

#[test]
fn midi_in_frame_equals_its_reference_frame() {
    assert_eq!(
        midi_in_frame("In A", &[144, 60, 100]),
        reference()["midi_in"]
    );
}

#[test]
fn confirm_reply_frame_equals_its_reference_frame() {
    assert_eq!(
        confirm_reply_frame(&json!("c1"), true),
        reference()["confirm_reply"]
    );
}

#[test]
fn confirm_reply_frame_refusal_keeps_the_request_id() {
    assert_eq!(
        confirm_reply_frame(&json!("c1"), false),
        json!({ "type": "confirm_reply", "id": "c1", "accepted": false })
    );
}

#[test]
fn hello_frame_is_read_with_its_code_and_user() {
    assert_eq!(
        parse_door_frame(&frame_text("hello")),
        Some(ServerFrame::Hello {
            code: "ABC-123".into(),
            user: "u_42".into()
        })
    );
}

#[test]
fn midi_out_frame_is_read_with_its_port_and_bytes() {
    assert_eq!(
        parse_door_frame(&frame_text("midi_out")),
        Some(ServerFrame::MidiOut {
            port: "Out A".into(),
            data: vec![176, 74, 64]
        })
    );
}

#[test]
fn confirm_frame_is_read_with_every_field() {
    assert_eq!(
        parse_door_frame(&frame_text("confirm")),
        Some(ServerFrame::Confirm {
            id: json!("c1"),
            port: "Out A".into(),
            messages: messages_of("confirm"),
            bytes: 15,
            gap_ms: 50,
            why: Some("stores a program".into()),
        })
    );
}

#[test]
fn confirm_cancel_frame_is_read_with_its_id() {
    assert_eq!(
        parse_door_frame(&frame_text("confirm_cancel")),
        Some(ServerFrame::ConfirmCancel { id: json!("c1") })
    );
}

#[test]
fn paired_frame_is_recognised() {
    assert_eq!(
        parse_door_frame(&frame_text("paired")),
        Some(ServerFrame::Paired)
    );
}

#[test]
fn an_opening_listen_frame_is_read_with_its_number() {
    assert_eq!(
        parse_door_frame(&frame_text("listen_open")),
        Some(ServerFrame::Listen { opened: Some(7) })
    );
    for id in [1, 2, 4_294_967_296_u64] {
        let text = json!({ "type": "listen", "open": true, "id": id }).to_string();
        assert_eq!(
            parse_door_frame(&text),
            Some(ServerFrame::Listen { opened: Some(id) }),
            "{text}"
        );
    }
}

#[test]
fn a_closing_listen_frame_is_read_without_a_number() {
    assert_eq!(
        parse_door_frame(&frame_text("listen_closed")),
        Some(ServerFrame::Listen { opened: None })
    );
}

#[test]
fn a_listen_frame_of_another_shape_is_not_read() {
    for text in [
        r#"{"type":"listen"}"#,
        r#"{"type":"listen","id":1}"#,
        r#"{"type":"listen","open":"true","id":1}"#,
        r#"{"type":"listen","open":1,"id":1}"#,
        r#"{"type":"listen","open":null}"#,
        r#"{"type":"listen","open":"false"}"#,
        r#"{"type":"listen","open":true}"#,
        r#"{"type":"listen","open":true,"id":0}"#,
        r#"{"type":"listen","open":true,"id":-1}"#,
        r#"{"type":"listen","open":true,"id":1.5}"#,
        r#"{"type":"listen","open":true,"id":"1"}"#,
        r#"{"type":"listen","open":true,"id":null}"#,
    ] {
        assert_eq!(parse_door_frame(text), None, "{text}");
    }
}

#[test]
fn ready_frame_equals_its_reference_frame() {
    let frame = ready_frame(&strings(&["Out A", "Out B"]), &strings(&["In A"]), 7);
    assert_eq!(frame, reference()["ports_ready"]);
}

#[test]
fn ready_frame_with_no_ports_keeps_both_lists_and_the_number() {
    assert_eq!(
        ready_frame(&[], &[], 1),
        json!({ "type": "ports", "outputs": [], "inputs": [], "ready": 1 })
    );
}

#[test]
fn error_frame_is_read_with_its_cause() {
    assert_eq!(
        parse_door_frame(&frame_text("error")),
        Some(ServerFrame::Error {
            error: json!("unknown session")
        })
    );
}

#[test]
fn text_that_is_not_a_known_frame_is_not_read() {
    assert_eq!(parse_door_frame("not json"), None);
    assert_eq!(parse_door_frame(r#"{"type":"unheard_of"}"#), None);
    assert_eq!(parse_door_frame("{}"), None);
}

#[test]
fn confirmation_rule_holds_on_the_reference_messages() {
    for m in messages_of("confirm") {
        let identity = m[..] == [0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7];
        assert_eq!(needs_confirmation(&m), !identity);
    }
    assert!(needs_confirmation(&messages_of("confirm")[0]));

    let midi_out: Vec<u8> = reference()["midi_out"]["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b.as_u64().unwrap() as u8)
        .collect();
    assert!(!needs_confirmation(&midi_out));
    assert!(!is_identity_request(&midi_out));
    assert!(is_identity_request(&[0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7]));
    assert!(!is_identity_request(&messages_of("confirm")[0]));
}

const IDENTITY: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7];

fn frame(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

#[test]
fn a_sysex_anywhere_in_a_frame_waits_for_the_person() {
    let write: &[u8] = &[0xF0, 0x41, 0x10, 0x42, 0x12, 0x00, 0xF7];
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "ordinary message then sysex",
            frame(&[&[0xB0, 0x07, 0x64], write]),
        ),
        (
            "two ordinary messages then sysex",
            frame(&[&[0xB0, 0x07, 0x64], &[0xC0, 0x05], write]),
        ),
        (
            "running status then sysex",
            frame(&[&[0xB0, 0x07, 0x64, 0x08, 0x65], write]),
        ),
        ("real-time byte first", frame(&[&[0xF8], write])),
        ("data byte first", frame(&[&[0x10], write])),
        (
            "sysex then ordinary message",
            frame(&[write, &[0xB0, 0x07, 0x64]]),
        ),
        ("identity request then sysex", frame(&[&IDENTITY, write])),
        ("sysex then identity request", frame(&[write, &IDENTITY])),
        (
            "mixed with an identity request and a write",
            frame(&[&[0xB0, 0x07, 0x64], &IDENTITY, write]),
        ),
    ];
    for (name, data) in cases {
        assert!(needs_confirmation(&data), "{name}: {data:02X?}");
    }
}

#[test]
fn a_frame_that_does_not_split_into_complete_messages_waits_for_the_person() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("unclosed sysex", vec![0xF0, 0x41, 0x10]),
        (
            "unclosed sysex after an ordinary message",
            vec![0xB0, 0x07, 0x64, 0xF0, 0x41, 0x10],
        ),
        (
            "status byte inside a sysex",
            vec![0xF0, 0x41, 0x90, 0x10, 0xF7],
        ),
        (
            "ordinary status inside a sysex then close",
            vec![0xF0, 0x41, 0xB0, 0x07, 0x64, 0xF7],
        ),
        (
            "identity request without its end",
            vec![0xF0, 0x7E, 0x7F, 0x06, 0x01],
        ),
        ("lone F0", vec![0xF0]),
        (
            "identity request then an unclosed sysex",
            frame(&[&IDENTITY, &[0xF0, 0x41]]),
        ),
    ];
    for (name, data) in cases {
        assert!(needs_confirmation(&data), "{name}: {data:02X?}");
    }
}

#[test]
fn frames_of_ordinary_messages_and_identity_requests_go_without_the_person() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "ordinary messages",
            vec![0xB0, 0x07, 0x64, 0xC0, 0x05, 0x90, 0x3C, 0x7F],
        ),
        ("running status", vec![0xB0, 0x07, 0x64, 0x08, 0x65]),
        ("identity request", IDENTITY.to_vec()),
        (
            "identity request for a device id",
            vec![0xF0, 0x7E, 0x00, 0x06, 0x01, 0xF7],
        ),
        (
            "ordinary message then identity request",
            frame(&[&[0xB0, 0x07, 0x64], &IDENTITY]),
        ),
        (
            "identity request then ordinary message",
            frame(&[&IDENTITY, &[0xB0, 0x07, 0x64]]),
        ),
        ("two identity requests", frame(&[&IDENTITY, &IDENTITY])),
        (
            "data byte then identity request",
            frame(&[&[0x10], &IDENTITY]),
        ),
        (
            "real-time byte then identity request",
            frame(&[&[0xF8], &IDENTITY]),
        ),
        (
            "real-time byte inside the identity request",
            vec![0xF0, 0x7E, 0x7F, 0xF8, 0x06, 0x01, 0xF7],
        ),
        ("real-time bytes only", vec![0xF8, 0xFE]),
    ];
    for (name, data) in cases {
        assert!(!needs_confirmation(&data), "{name}: {data:02X?}");
    }
}

#[test]
fn a_real_time_byte_inside_a_sysex_does_not_interrupt_it() {
    assert!(needs_confirmation(&[0xF0, 0x41, 0xF8, 0x10, 0xF7]));
    assert!(needs_confirmation(&[0xF0, 0x41, 0x10, 0xFF, 0xF7]));
}

#[test]
fn a_frame_without_any_sysex_start_goes_without_the_person_even_when_malformed() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("truncated control change", vec![0xB0, 0x07]),
        ("lone data byte", vec![0x64]),
        ("lone status byte", vec![0xB0]),
        ("stray sysex end", vec![0xF7]),
        ("empty frame", vec![]),
    ];
    for (name, data) in cases {
        assert!(!needs_confirmation(&data), "{name}: {data:02X?}");
    }
}

#[test]
fn a_midi_out_frame_with_a_value_that_is_not_a_byte_is_refused_whole() {
    for data in [
        json!([240, 256, 247]),
        json!([240, -1, 247]),
        json!([240, "x", 247]),
        json!([240, 1.5, 247]),
        json!([240, null, 247]),
    ] {
        let text = json!({ "type": "midi_out", "port": "Out A", "data": data }).to_string();
        assert_eq!(parse_door_frame(&text), None, "{text}");
    }
}

#[test]
fn a_midi_out_frame_with_bytes_from_0_to_255_is_read_whole() {
    let text = json!({ "type": "midi_out", "port": "Out A", "data": [0, 255, 7] }).to_string();
    assert_eq!(
        parse_door_frame(&text),
        Some(ServerFrame::MidiOut {
            port: "Out A".into(),
            data: vec![0, 255, 7]
        })
    );
}

#[test]
fn a_confirm_frame_with_one_bad_element_is_refused_whole() {
    for messages in [
        json!([[240, 1, 247], [240, 256, 247]]),
        json!([[240, 1, 247], [240, "x", 247]]),
        json!([[240, -1, 247]]),
        json!([[240, 1.5, 247]]),
    ] {
        let text = json!({ "type": "confirm", "id": "c1", "port": "Out A", "messages": messages, "bytes": 3, "gap_ms": 0 }).to_string();
        assert_eq!(parse_door_frame(&text), None, "{text}");
    }
}
