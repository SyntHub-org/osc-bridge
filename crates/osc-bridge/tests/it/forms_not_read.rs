//! The forms of OSD 0.4 the types of `osd` still declare, met in a sheet built in memory, are
//! refused without a panic: the engine reads none of them. No socket, no MIDI port.

use std::sync::{Arc, Mutex};

use crate::common::device_of;
use crossbeam_channel::bounded;
use osc_bridge::midi_codec::{midi_to_osc, template};
use osc_bridge::programs::Paced;
use osc_bridge::recognition::recognise;
use osc_bridge::routing::DynamicRoutes;
use osc_bridge::runtime::{
    dispatch_to_device, handle_midi_in, DeviceDispatch, ReplyTo, ScriptCell, SendOsc,
};
use osd::{FrameToken, MidiIn, MidiTemplates, MidiType};
use rosc::{OscMessage, OscType};

#[test]
fn a_pre_expression_written_as_text_sends_no_byte_and_the_fault_says_so() {
    for expr in ["a", "a + 1", "a > 1 ? 2 : 3"] {
        let mut d = device_of(
            r#"{
  "$schema": "https://w3id.org/osd/0.7/device.schema.json",
  "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
  "commands": [ { "osc": "/e", "args": [ { "name": "a", "type": "u7" } ],
    "pre": [ { "bind": "out", "expr": 0 } ],
    "frame": [240, { "arg": "out" }, 247] } ]
}"#,
        );
        d.commands.as_mut().unwrap()[0].pre.as_mut().unwrap()[0].expr =
            osd::Expr::Text(expr.into());
        let (tx, rx) = bounded::<Paced>(8);
        let state = DeviceDispatch::build(d, tx);
        let told: Arc<Mutex<Vec<OscMessage>>> = Default::default();
        let sink = told.clone();
        let reply: ReplyTo = Arc::new(move |_, m| sink.lock().unwrap().push(m));
        let send: SendOsc = Arc::new(|_| {});
        let call = OscMessage {
            addr: "/box/e".into(),
            args: vec![OscType::Int(5)],
        };
        dispatch_to_device(
            &state,
            call,
            &send,
            &reply,
            "127.0.0.1:9000".parse().unwrap(),
        );
        assert!(rx.try_recv().is_err(), "{expr}: no byte");
        let told = told.lock().unwrap();
        assert_eq!(told.len(), 1, "{expr}: {told:?}");
        assert_eq!(told[0].addr, "/bridge/fault", "{expr}");
        let [OscType::String(address), OscType::String(reason)] = told[0].args.as_slice() else {
            panic!("{expr}: {told:?}");
        };
        assert_eq!(address, "/box/e", "{expr}");
        let reason = reason.to_lowercase();
        assert!(
            reason.contains("expression") && reason.contains("text"),
            "{expr}: {reason}"
        );
    }
}

#[test]
fn a_reply_pattern_holding_a_placeholder_recognises_no_message() {
    for placeholder in ["{v}", "{v:u7}"] {
        let mut dev = device_of(
            r#"{"device":{"name":"A","vendor":"Acme","osc_prefix":"/a"},"sysex":{"header":[240,125],"footer":[247]},
                "replies":[{"match_frame":[9,"{v}"],"emit_osc":"/x"}]}"#,
        );
        dev.replies.as_mut().unwrap()[0].match_frame = Some(vec![
            FrameToken::Byte(9),
            FrameToken::Placeholder(placeholder.into()),
        ]);
        let said: Arc<Mutex<Vec<String>>> = Default::default();
        let sink = said.clone();
        let send: SendOsc = Arc::new(move |m| sink.lock().unwrap().push(m.addr));
        let message = [0xF0, 125, 9, 5, 0xF7];
        handle_midi_in(
            &message,
            &Arc::new(dev),
            &send,
            &DynamicRoutes::handle(),
            &ScriptCell::default(),
        );
        assert_eq!(*said.lock().unwrap(), ["/a/sysex/raw"], "{placeholder}");
    }
}

#[test]
fn an_identity_pattern_holding_a_placeholder_recognises_no_reply() {
    let mut id = device_of(r#"{"device":{"name":"A","osc_prefix":"/a"},"identity":{"ports":[]}}"#)
        .identity
        .unwrap();
    let reply = vec![vec![0xF0, 125, 5, 0xF7]];
    id.reply = Some(Some(vec![
        FrameToken::Byte(0xF0),
        FrameToken::Byte(125),
        FrameToken::Placeholder("{v}".into()),
        FrameToken::Byte(0xF7),
    ]));
    assert!(recognise(&id, "port", None, &reply).is_none());
}

#[test]
fn incoming_midi_gets_no_address_from_a_midi_in_written_as_templates() {
    let written = |path: &str| Some(format!("{path} {{value}}"));
    let map = MidiIn::Templates(MidiTemplates {
        note_on: written("/my/on"),
        note_off: written("/my/off"),
        cc: written("/my/cc/{num}"),
        pitchbend: written("/my/bend"),
        aftertouch: written("/my/press"),
        poly_aftertouch: written("/my/poly"),
        program_change: written("/my/program"),
        remarks: Default::default(),
    });
    for t in [
        MidiType::NoteOn,
        MidiType::NoteOff,
        MidiType::Cc,
        MidiType::Pitchbend,
        MidiType::Aftertouch,
        MidiType::PolyAftertouch,
        MidiType::ProgramChange,
    ] {
        assert_eq!(template(Some(&map), t), None, "{t:?}");
    }
    for message in [
        &[0x90, 60, 100][..],
        &[0x80, 60, 0],
        &[0xB0, 3, 9],
        &[0xC0, 5],
    ] {
        assert_eq!(midi_to_osc(message, Some(&map), "/my"), None, "{message:?}");
    }
}
