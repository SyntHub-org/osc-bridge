//! The agent's door asks the person before any SysEx other than the Identity Request leaves for a
//! device, judged message by message on the bytes really sent (`needs_confirmation`, the judgement
//! of the relay): the MCP tools `send`, `take_sound` and `load_preset`. The OSC port is the person's own
//! door and asks nothing. With the agreement (`confirm_overwrite: true`) each send leaves as before.

use crate::common::{initialize, mcp_session_midi, temp, texts, tool_call, ConfigHome, FakeHardware, FakeSynthHub, refusing};
use crate::roles::FakeBridge;
use osc_bridge::recognition::IDENTITY_REQUEST;
use serde_json::{json, Value};

const PORT: &str = "Acme Box:Acme Box MIDI 1 20:0";
/// An Identity Reply: Arturia (00 20 6B), family 0x0002, member 0x0004, version 1.0.4.0.
const REPLY: [u8; 17] = [0xF0, 0x7E, 0x7F, 0x06, 0x02, 0x00, 0x20, 0x6B, 0x02, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0xF7];
/// A write of a program (Korg-like) and a dump request: both are SysEx other than the Identity Request.
const WRITE: &str = "F0 42 30 00 01 2C 4C 00 F7";
const DUMP_REQUEST: &str = "F0 7D 01 F7";

fn bytes(hex: &str) -> Vec<u8> {
    hex.split_whitespace().map(|t| u8::from_str_radix(t, 16).unwrap()).collect()
}

fn said(reply: &Value) -> String {
    format!("{} {}", reply["error"]["message"], texts(reply).join(" "))
}

fn failed(reply: &Value) -> bool {
    reply.get("error").is_some() || reply["result"]["isError"] == json!(true)
}

/// Whether `sent` holds a SysEx that is not the Identity Request.
fn sent_a_sysex(hardware: &FakeHardware) -> bool {
    hardware.sent_messages().iter().any(|(_, m)| m.first() == Some(&0xF0) && *m != IDENTITY_REQUEST.to_vec())
}

// ---- send ----

/// Acme: a CC control, a parameter and a command written in SysEx, and raw SysEx.
fn driver() -> String {
    r#"{"$schema":"https://w3id.org/osd/0.6/device.schema.json","role_vocabulary":"1",
        "device":{"name":"Synth","vendor":"Acme","osc_prefix":"/acme"},
        "cc_params":{"channel":0,"entries":[{"osc":"/filter/cutoff","cc":74,"priority":1,
            "role":{"parts":[{"part":"filter"}],"setting":"cutoff"},"range":[0,127],"default":100,"_":"x"}]},
        "sysex":{"header":[240,67],"footer":[247]},
        "params":{"value_type":"u7","set_frame":[{"arg":"p"},{"arg":"val"}],"get_frame":[{"arg":"p"}],
        "entries":[{"osc":"/out/pan","pr":0,"p":9,"c":0,"r":0,"range":[0,127],"priority":2,
            "role":{"parts":[{"part":"output"}],"setting":"pan"}}]},
        "commands":[{"osc":"/patch/write","args":[],"frame":[1,2]}]}"#.to_string()
}

fn send(addr: &str, args: Value, confirm: Option<bool>) -> (Value, Vec<(String, Vec<rosc::OscType>)>) {
    let root = temp("agent-door-send");
    crate::common::files(root.path(), &[("acme/synth.json", &driver())]);
    let bridge = FakeBridge::start(&[]);
    let mut a = json!({ "addr": addr, "args": args });
    if let Some(c) = confirm { a["confirm_overwrite"] = json!(c); }
    let r = crate::roles::call(&root, bridge.addr, "send", a);
    std::thread::sleep(std::time::Duration::from_millis(150));
    (r, bridge.received())
}

fn text_of(r: &Value) -> String {
    r["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n")
}

fn raw(hex: &str) -> Value {
    json!([{ "string": hex }])
}

#[test]
fn send_of_a_sysex_other_than_the_identity_request_sends_nothing_without_the_agreement_and_says_how_to_give_it() {
    for hex in [WRITE, DUMP_REQUEST,
        // an Identity Request glued to a write, a real-time byte inside a SysEx, running status before one
        "F0 7E 7F 06 01 F7 F0 43 10 F7", "F0 43 F8 10 F7", "90 3C 40 F0 43 10 F7"] {
        let (r, received) = send("/acme/raw/syx", raw(hex), None);
        assert!(crate::roles::is_error(&r) || r["structuredContent"]["sent"] == json!(false), "{hex}: {r}");
        assert!(text_of(&r).contains("confirm_overwrite"), "{hex}: the refusal says how to give the agreement: {r}");
        assert!(received.is_empty(), "{hex}: nothing leaves without the agreement: {received:?}");
    }
}

#[test]
fn send_of_a_sysex_with_confirm_false_sends_nothing_too() {
    let (r, received) = send("/acme/raw/syx", raw(WRITE), Some(false));
    assert!(text_of(&r).contains("confirm_overwrite"), "{r}");
    assert!(received.is_empty(), "{received:?}");
}

#[test]
fn send_of_a_sysex_with_the_agreement_sends_the_message_as_before() {
    let (r, received) = send("/acme/raw/syx", raw(WRITE), Some(true));
    assert!(!crate::roles::is_error(&r), "{r}");
    assert_eq!(received.len(), 1, "{received:?}");
    assert_eq!(received[0].0, "/acme/raw/syx");
}

#[test]
fn send_of_the_identity_request_alone_needs_no_agreement() {
    for hex in ["F0 7E 7F 06 01 F7", "F0 7E 00 06 01 F7"] {
        let (r, received) = send("/acme/raw/syx", raw(hex), None);
        assert!(!crate::roles::is_error(&r), "{hex}: {r}");
        assert_eq!(received.len(), 1, "{hex}: {received:?}");
    }
}

#[test]
fn send_to_the_address_of_a_parameter_or_a_command_written_in_sysex_needs_the_agreement() {
    for (addr, args) in [("/acme/out/pan", json!([{ "int": 64 }])), ("/acme/patch/write", json!([]))] {
        let (r, received) = send(addr, args.clone(), None);
        assert!(text_of(&r).contains("confirm_overwrite"), "{addr}: {r}");
        assert!(received.is_empty(), "{addr}: {received:?}");
        let (r, received) = send(addr, args, Some(true));
        assert!(!crate::roles::is_error(&r), "{addr}: {r}");
        assert_eq!(received.len(), 1, "{addr}: {received:?}");
    }
}

#[test]
fn send_to_a_control_that_writes_no_sysex_needs_no_agreement() {
    let (r, received) = send("/acme/filter/cutoff", json!([{ "int": 64 }]), None);
    assert!(!crate::roles::is_error(&r), "{r}");
    assert_eq!(received.len(), 1, "{received:?}");
}

#[test]
fn a_client_listing_the_tools_sees_send_and_take_sound_with_confirm_overwrite_and_not_marked_harmless() {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: None,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(opts, format!("{list}\n").as_bytes(), &mut out, &refusing("agent_door_consent")).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let send_tool = reply["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "send").unwrap().clone();
    assert_eq!(send_tool["inputSchema"]["properties"]["confirm_overwrite"]["type"], "boolean", "{send_tool}");
    assert_ne!(send_tool["annotations"]["destructiveHint"], json!(false), "{send_tool}");
    let take = osc_bridge::synthub::mcp::linked_tool_schemas()["tools"].as_array().unwrap().iter()
        .find(|t| t["name"] == "take_sound").unwrap().clone();
    assert_eq!(take["inputSchema"]["properties"]["confirm_overwrite"]["type"], "boolean", "{take}");
    assert_ne!(take["annotations"]["destructiveHint"], json!(false), "{take}");
}

// ---- the linked tools ----

fn linked(hardware: &FakeHardware, hub: &FakeSynthHub, dir: &std::path::Path, call: Value) -> Value {
    let home = ConfigHome::new();
    let replies = mcp_session_midi(&home, &hardware.opener(), &hub.base, &dir.join("cache"), &[initialize(), call]);
    replies.into_iter().find(|r| r["id"] == 1).unwrap()
}

/// A hub whose librarian asks `request` of the synth and takes whatever it answers as the sound.
fn take_hub(dir: &std::path::Path, request: &str) -> FakeSynthHub {
    let hub = FakeSynthHub::start(dir, None);
    let mut canned = hub.canned.lock().unwrap();
    canned.insert("/v1/librarian/request".into(), json!({ "request": request }));
    canned.insert("/v1/librarian/receive".into(), json!({ "part": true, "complete": true, "name": "Lead", "keep": "F0 7D 02 F7" }));
    drop(canned);
    hub
}

fn synth_on_the_port(request: &str) -> FakeHardware {
    FakeHardware::device(PORT, &REPLY).with_answer(PORT, PORT, &bytes(request), &bytes("F0 7D 02 F7"))
}

#[test]
fn take_sound_sends_no_sysex_request_without_the_agreement_and_says_how_to_give_it() {
    for request in [DUMP_REQUEST, WRITE, "F0 7E 7F 06 01 F7 F0 43 10 F7"] {
        let dir = temp("agent-door-take");
        let hub = take_hub(dir.path(), request);
        let hardware = synth_on_the_port(request);
        let reply = linked(&hardware, &hub, dir.path(), tool_call(1, "take_sound", json!({ "file": dir.path().join("x.syx") })));
        assert!(failed(&reply), "{request}: {reply}");
        assert!(said(&reply).contains("confirm_overwrite"), "{request}: {reply}");
        assert!(!sent_a_sysex(&hardware), "{request}: {:?}", hardware.sent_messages());
    }
}

#[test]
fn take_sound_with_the_agreement_sends_the_request_and_saves_the_sound_as_before() {
    let dir = temp("agent-door-take");
    let hub = take_hub(dir.path(), DUMP_REQUEST);
    let hardware = synth_on_the_port(DUMP_REQUEST);
    let file = dir.path().join("lead.syx");
    let reply = linked(&hardware, &hub, dir.path(), tool_call(1, "take_sound", json!({ "file": file, "confirm_overwrite": true })));
    assert!(!failed(&reply), "{reply}");
    assert!(hardware.sent_messages().iter().any(|(_, m)| *m == bytes(DUMP_REQUEST)), "{:?}", hardware.sent_messages());
    assert_eq!(std::fs::read(&file).unwrap(), bytes("F0 7D 02 F7"));
}

#[test]
fn take_sound_whose_request_is_the_identity_request_needs_no_agreement() {
    let dir = temp("agent-door-take");
    let request = "F0 7E 7F 06 01 F7";
    let hub = take_hub(dir.path(), request);
    let hardware = FakeHardware::device(PORT, &REPLY);
    let reply = linked(&hardware, &hub, dir.path(), tool_call(1, "take_sound", json!({ "file": dir.path().join("x.syx") })));
    assert!(!failed(&reply), "{reply}");
}

fn preset_hub(dir: &std::path::Path, messages: Value) -> FakeSynthHub {
    let hub = FakeSynthHub::start(dir, None);
    *hub.tool_answer.lock().unwrap() = Some((200, json!({ "jsonrpc": "2.0", "id": 1, "result": {
        "content": [{ "type": "text", "text": "got it" }], "structuredContent": { "name": "Warm pad", "device": "acme/box" } } })));
    hub.canned.lock().unwrap().insert("/v1/presets/p1/messages".into(), messages);
    hub
}

fn load(hardware: &FakeHardware, hub: &FakeSynthHub, dir: &std::path::Path, confirm: Option<bool>) -> Value {
    let mut args = json!({ "id": "p1", "out_port": "Acme", "gap_ms": 0 });
    if let Some(c) = confirm { args["confirm_overwrite"] = json!(c); }
    linked(hardware, hub, dir, tool_call(1, "load_preset", args))
}

fn sent_bytes(hardware: &FakeHardware) -> Vec<Vec<u8>> {
    hardware.sent_messages().into_iter().map(|(_, m)| m).collect()
}

#[test]
fn load_preset_with_a_write_sysex_sends_nothing_without_the_agreement_whether_or_not_the_service_flags_device_data() {
    for messages in [json!({ "messages": [WRITE] }), json!({ "messages": [WRITE], "device_data": false }),
        json!({ "messages": ["B0 4A 40", WRITE] }), json!({ "messages": ["F0 7E 7F 06 01 F7 F0 43 10 F7"] })] {
        let dir = temp("agent-door-load");
        let hub = preset_hub(dir.path(), messages.clone());
        let hardware = FakeHardware::with_ports(&["Acme Box 20:0"]);
        let reply = load(&hardware, &hub, dir.path(), None);
        assert!(failed(&reply), "{messages}: {reply}");
        assert!(said(&reply).contains("confirm_overwrite"), "{messages}: {reply}");
        assert!(hardware.sent_messages().is_empty(), "{messages}: nothing leaves: {:?}", hardware.sent_messages());
    }
}

#[test]
fn load_preset_sends_through_the_opener_of_the_session_with_the_agreement_and_in_order() {
    let dir = temp("agent-door-load");
    let hub = preset_hub(dir.path(), json!({ "messages": ["B0 4A 40", WRITE], "device_data": true }));
    let hardware = FakeHardware::with_ports(&["Acme Box 20:0"]);
    let reply = load(&hardware, &hub, dir.path(), Some(true));
    assert!(!failed(&reply), "{reply}");
    assert_eq!(sent_bytes(&hardware), vec![bytes("B0 4A 40"), bytes(WRITE)]);
}

#[test]
fn load_preset_of_messages_that_write_no_sysex_goes_through_the_opener_without_agreement() {
    let dir = temp("agent-door-load");
    let hub = preset_hub(dir.path(), json!({ "messages": ["B0 4A 40", "C0 05"] }));
    let hardware = FakeHardware::with_ports(&["Acme Box 20:0"]);
    let reply = load(&hardware, &hub, dir.path(), None);
    assert!(!failed(&reply), "{reply}");
    assert_eq!(sent_bytes(&hardware), vec![bytes("B0 4A 40"), bytes("C0 05")]);
}

#[test]
fn load_preset_opens_no_hardware_port_of_the_machine_when_the_opener_refuses() {
    let dir = temp("agent-door-load");
    let hub = preset_hub(dir.path(), json!({ "messages": ["B0 4A 40"] }));
    let home = ConfigHome::new();
    let replies = mcp_session_midi(&home, &crate::common::failing_opener("no sequencer here"), &hub.base, &dir.path().join("cache"),
        &[initialize(), tool_call(1, "load_preset", json!({ "id": "p1", "out_port": "Acme" }))]);
    let reply = replies.into_iter().find(|r| r["id"] == 1).unwrap();
    assert!(said(&reply).contains("no sequencer here"), "{reply}");
}
