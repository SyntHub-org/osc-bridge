//! The agent's door asks the person before any SysEx other than the Identity Request leaves for a
//! device, judged message by message on the bytes really sent (`needs_confirmation`, the judgement
//! of the relay): the MCP tools `send`, `set_by_role`, `add_link`, `take_sound`, `load_preset` and
//! `backup_presets` with `out_port`.
//! `send`, `set_by_role` and `add_link` ask the running bridge, which alone knows the bytes. The OSC port is the person's own
//! door and asks nothing. With the agreement (`confirm_overwrite: true`) each send leaves as before.

use crate::common::{
    initialize, mcp_session_midi, refusing, temp, texts, tool_call, ConfigHome, FakeHardware,
    FakeSynthHub,
};
use crate::roles::FakeBridge;
use osc_bridge::recognition::IDENTITY_REQUEST;
use osc_bridge::runtime::{dispatch_packet_to_device, DeviceDispatch, ReplyTo, SendOsc};
use serde_json::{json, Value};

const PORT: &str = "Acme Box:Acme Box MIDI 1 20:0";
/// An Identity Reply: Arturia (00 20 6B), family 0x0002, member 0x0004, version 1.0.4.0.
const REPLY: [u8; 17] = [
    0xF0, 0x7E, 0x7F, 0x06, 0x02, 0x00, 0x20, 0x6B, 0x02, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00,
    0xF7,
];
/// A write of a program (Korg-like) and a dump request: both are SysEx other than the Identity Request.
const WRITE: &str = "F0 42 30 00 01 2C 4C 00 F7";
const DUMP_REQUEST: &str = "F0 7D 01 F7";

fn bytes(hex: &str) -> Vec<u8> {
    hex.split_whitespace()
        .map(|t| u8::from_str_radix(t, 16).unwrap())
        .collect()
}

fn said(reply: &Value) -> String {
    format!("{} {}", reply["error"]["message"], texts(reply).join(" "))
}

fn failed(reply: &Value) -> bool {
    reply.get("error").is_some() || reply["result"]["isError"] == json!(true)
}

/// Whether `sent` holds a SysEx that is not the Identity Request.
fn sent_a_sysex(hardware: &FakeHardware) -> bool {
    hardware
        .sent_messages()
        .iter()
        .any(|(_, m)| m.first() == Some(&0xF0) && *m != IDENTITY_REQUEST.to_vec())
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

/// A bridge serving `driver` under `prefix` on a free UDP port: the real dispatch of `osc-bridge run`,
/// its frames queued, no MIDI port.
struct RealBridge {
    addr: std::net::SocketAddr,
    frames: crossbeam_channel::Receiver<osc_bridge::programs::Paced>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl RealBridge {
    fn start(prefix: &str) -> RealBridge {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let (tx, frames) = crossbeam_channel::bounded(256);
        let text = driver().replace("\"/acme\"", &format!("\"{prefix}\""));
        let state = DeviceDispatch::build(crate::common::device_of(&text), tx);
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(std::time::Duration::from_millis(20)))
            .unwrap();
        let addr = sock.local_addr().unwrap();
        let out = sock.try_clone().unwrap();
        let reply_to: ReplyTo = Arc::new(move |to, m| {
            let _ = out.send_to(
                &rosc::encoder::encode(&rosc::OscPacket::Message(m)).unwrap(),
                to,
            );
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let send_osc: SendOsc = Arc::new(|_| {});
            let mut buf = [0u8; 65536];
            while !stopped.load(Ordering::Relaxed) {
                let Ok((n, from)) = sock.recv_from(&mut buf) else {
                    continue;
                };
                if let Ok((_, pkt)) = rosc::decoder::decode_udp(&buf[..n]) {
                    dispatch_packet_to_device(&state, pkt, &send_osc, &reply_to, from);
                }
            }
        });
        RealBridge { addr, frames, stop }
    }
}

impl Drop for RealBridge {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Call the agent tool `send` against a bridge serving Acme under `prefix`, the catalogue holding
/// Acme under `/acme`; the reply and the frames the bridge queued.
fn send_under(
    prefix: &str,
    addr: &str,
    args: Value,
    confirm: Option<bool>,
) -> (Value, Vec<Vec<u8>>) {
    let root = temp("agent-door-send");
    crate::common::files(root.path(), &[("acme/synth.json", &driver())]);
    let bridge = RealBridge::start(prefix);
    let mut a = json!({ "addr": addr, "args": args });
    if let Some(c) = confirm {
        a["confirm_overwrite"] = json!(c);
    }
    let r = crate::roles::call(&root, bridge.addr, "send", a);
    let frames = bridge.frames.try_iter().map(|p| p.bytes).collect();
    (r, frames)
}

fn send(addr: &str, args: Value, confirm: Option<bool>) -> (Value, Vec<Vec<u8>>) {
    send_under("/acme", addr, args, confirm)
}

fn text_of(r: &Value) -> String {
    r["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn raw(hex: &str) -> Value {
    json!([{ "string": hex }])
}

#[track_caller]
fn assert_refused(r: &Value, frames: &[Vec<u8>], what: &str) {
    assert!(
        crate::roles::is_error(r) || r["structuredContent"]["sent"] == json!(false),
        "{what}: {r}"
    );
    assert!(
        text_of(r).contains("confirm_overwrite"),
        "{what}: the refusal says how to give the agreement: {r}"
    );
    assert!(
        frames.is_empty(),
        "{what}: nothing leaves without the agreement: {frames:02X?}"
    );
}

#[test]
fn send_of_a_sysex_sends_nothing_without_the_agreement_and_says_how_to_give_it() {
    for hex in [
        WRITE,
        DUMP_REQUEST,
        "F04230 00012C4C00F7",
        "0xF04230 00 01 2C 4C 00 0xF7",
    ] {
        let (r, frames) = send("/acme/raw/syx", raw(hex), None);
        assert_refused(&r, &frames, hex);
    }
}

#[test]
fn send_of_a_sysex_with_confirm_false_sends_nothing_too() {
    let (r, frames) = send("/acme/raw/syx", raw(WRITE), Some(false));
    assert_refused(&r, &frames, "confirm false");
}

#[test]
fn send_to_a_device_whose_prefix_the_configuration_changed_is_judged_too() {
    let (r, frames) = send_under("/renamed", "/renamed/patch/write", json!([]), None);
    assert_refused(&r, &frames, "renamed");
}

#[test]
fn send_of_a_sysex_with_the_agreement_sends_the_message_as_before() {
    for hex in [WRITE, "F04230 00012C4C00F7"] {
        let (r, frames) = send("/acme/raw/syx", raw(hex), Some(true));
        assert!(!crate::roles::is_error(&r), "{r}");
        assert_eq!(r["structuredContent"]["sent"], json!(true), "{r}");
        assert_eq!(frames, [bytes(WRITE)]);
    }
}

#[test]
fn send_of_the_identity_request_alone_needs_no_agreement() {
    for hex in ["F0 7E 7F 06 01 F7", "F0 7E 00 06 01 F7"] {
        let (r, frames) = send("/acme/raw/syx", raw(hex), None);
        assert!(!crate::roles::is_error(&r), "{hex}: {r}");
        assert_eq!(r["structuredContent"]["sent"], json!(true), "{hex}: {r}");
        assert_eq!(frames, [bytes(hex)]);
    }
}

#[test]
fn send_to_the_address_of_a_parameter_or_a_command_written_in_sysex_needs_the_agreement() {
    for (addr, args) in [
        ("/acme/out/pan", json!([{ "int": 64 }])),
        ("/acme/patch/write", json!([])),
    ] {
        let (r, frames) = send(addr, args.clone(), None);
        assert_refused(&r, &frames, addr);
        let (r, frames) = send(addr, args, Some(true));
        assert!(!crate::roles::is_error(&r), "{addr}: {r}");
        assert_eq!(frames.len(), 1, "{addr}: {frames:02X?}");
    }
}

#[test]
fn send_to_a_control_that_writes_no_sysex_needs_no_agreement() {
    let (r, frames) = send("/acme/filter/cutoff", json!([{ "int": 64 }]), None);
    assert!(!crate::roles::is_error(&r), "{r}");
    assert_eq!(r["structuredContent"]["sent"], json!(true), "{r}");
    assert_eq!(frames, [vec![0xB0, 74, 64]]);
}

// ---- a bridge that does not know the address ----

/// An older bridge: it records every packet and only answers `/bridge/done` to the `/bridge/sync`
/// of it, after `/bridge/fault <address> unknown address` when `faults`.
fn old_bridge(
    faults: bool,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    use rosc::{OscMessage, OscPacket, OscType};
    let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = seen.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 65536];
        while let Ok((n, from)) = sock.recv_from(&mut buf) {
            let Ok((_, pkt)) = rosc::decoder::decode_udp(&buf[..n]) else {
                continue;
            };
            let messages = match pkt {
                OscPacket::Message(m) => vec![m],
                OscPacket::Bundle(b) => b
                    .content
                    .into_iter()
                    .filter_map(|p| match p {
                        OscPacket::Message(m) => Some(m),
                        OscPacket::Bundle(_) => None,
                    })
                    .collect(),
            };
            let answer = |m: OscMessage| {
                let _ = sock.send_to(
                    &rosc::encoder::encode(&OscPacket::Message(m)).unwrap(),
                    from,
                );
            };
            for m in &messages {
                if m.addr != "/bridge/sync" {
                    kept.lock().unwrap().push(m.addr.clone());
                    if faults {
                        answer(OscMessage {
                            addr: "/bridge/fault".into(),
                            args: vec![
                                OscType::String(m.addr.clone()),
                                OscType::String("unknown address".into()),
                            ],
                        });
                    }
                }
            }
            for m in messages.iter().filter(|m| m.addr == "/bridge/sync") {
                answer(OscMessage {
                    addr: "/bridge/done".into(),
                    args: m.args.clone(),
                });
            }
        }
    });
    (addr, seen)
}

#[track_caller]
fn assert_asks_to_update(r: &Value, what: &str) {
    let said = text_of(r).to_lowercase();
    assert!(
        crate::roles::is_error(r) || r["structuredContent"]["sent"] == json!(false),
        "{what}: {r}"
    );
    assert_ne!(r["structuredContent"]["sent"], json!(true), "{what}: {r}");
    assert!(
        said.contains("update") && said.contains("restart") && said.contains("osc-bridge"),
        "{what}: it asks to update osc-bridge and restart it: {r}"
    );
}

fn call_old(tool: &str, args: Value, faults: bool) -> (Value, Vec<String>) {
    let root = temp("agent-door-old");
    crate::common::files(root.path(), &[("acme/synth.json", &driver())]);
    let (addr, seen) = old_bridge(faults);
    let r = crate::roles::call(&root, addr, tool, args);
    let seen = seen.lock().unwrap().clone();
    (r, seen)
}

/// The older bridge was asked nothing but by the address it does not know, so it emits nothing.
#[track_caller]
fn assert_only_the_unknown_address(seen: &[String]) {
    assert!(
        !seen.is_empty() && seen.iter().all(|a| a == "/bridge/unconfirmed"),
        "{seen:?}"
    );
}

#[test]
fn send_against_a_bridge_that_does_not_know_the_address_asks_to_update_it_and_plays_nothing() {
    for faults in [false, true] {
        let (r, seen) = call_old(
            "send",
            json!({ "addr": "/acme/filter/cutoff", "args": [64] }),
            faults,
        );
        assert_asks_to_update(&r, "send");
        assert_only_the_unknown_address(&seen);
    }
}

#[test]
fn set_by_role_against_a_bridge_that_does_not_know_the_address_asks_to_update_it_and_plays_nothing()
{
    for faults in [false, true] {
        let (r, seen) = call_old(
            "set_by_role",
            json!({ "device": "acme/synth", "role": "filter/cutoff", "value": 0.5 }),
            faults,
        );
        assert_asks_to_update(&r, "set_by_role");
        assert_only_the_unknown_address(&seen);
    }
}

#[test]
fn add_link_against_a_bridge_that_does_not_know_the_address_asks_to_update_it_and_adds_nothing() {
    let (r, seen) = call_old(
        "add_link",
        json!({ "from": "/acme/filter/cutoff", "to": "/acme/raw/syx" }),
        false,
    );
    assert_asks_to_update(&r, "add_link");
    assert_only_the_unknown_address(&seen);
}

#[test]
fn set_by_role_with_a_bridge_that_knows_the_address_sends_the_control() {
    let root = temp("agent-door-role");
    crate::common::files(root.path(), &[("acme/synth.json", &driver())]);
    let bridge = RealBridge::start("/acme");
    let r = crate::roles::call(
        &root,
        bridge.addr,
        "set_by_role",
        json!({ "device": "acme/synth", "role": "filter/cutoff", "value": 1.0 }),
    );
    assert_eq!(r["structuredContent"]["sent"], json!(true), "{r}");
    assert_eq!(
        bridge
            .frames
            .try_iter()
            .map(|p| p.bytes)
            .collect::<Vec<_>>(),
        [vec![0xB0, 74, 127]]
    );
}

// ---- add_link ----

/// What the orchestrator receives for one `add_link`.
fn added_by(args: Value) -> Vec<(String, Vec<rosc::OscType>)> {
    let root = temp("agent-door-link");
    let bridge = FakeBridge::start(&[]);
    let r = crate::roles::call(&root, bridge.addr, "add_link", args);
    assert!(!crate::roles::is_error(&r), "{r}");
    bridge.received_packets()
}

#[test]
fn add_link_without_the_agreement_goes_through_the_address_that_asks_for_it() {
    let got = added_by(json!({ "from": "/acme/filter/cutoff", "to": "/acme/raw/syx" }));
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "/bridge/unconfirmed");
    assert_eq!(
        got[0].1.first(),
        Some(&rosc::OscType::String("/bridge/link/add".into())),
        "{got:?}"
    );
}

#[test]
fn add_link_with_the_agreement_adds_the_link_directly() {
    let got = added_by(
        json!({ "from": "/acme/filter/cutoff", "to": "/acme/raw/syx", "confirm_overwrite": true }),
    );
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].0, "/bridge/link/add", "{got:?}");
}

#[test]
fn the_tools_that_may_replace_something_declare_confirm_overwrite_when_listed() {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: None,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        format!("{list}\n").as_bytes(),
        &mut out,
        &refusing("agent_door_consent"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let send_tool = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "send")
        .unwrap()
        .clone();
    assert_eq!(
        send_tool["inputSchema"]["properties"]["confirm_overwrite"]["type"], "boolean",
        "{send_tool}"
    );
    assert_ne!(
        send_tool["annotations"]["destructiveHint"],
        json!(false),
        "{send_tool}"
    );
    let take = osc_bridge::synthub::mcp::linked_tool_schemas()["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "take_sound")
        .unwrap()
        .clone();
    let add = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "add_link")
        .unwrap()
        .clone();
    assert_eq!(
        add["inputSchema"]["properties"]["confirm_overwrite"]["type"], "boolean",
        "{add}"
    );
    assert_eq!(
        take["inputSchema"]["properties"]["confirm_overwrite"]["type"], "boolean",
        "{take}"
    );
    assert_ne!(
        take["annotations"]["destructiveHint"],
        json!(false),
        "{take}"
    );
}

#[test]
fn the_tools_that_write_a_file_declare_replace_file_when_listed() {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: None,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        format!("{list}\n").as_bytes(),
        &mut out,
        &refusing("agent_door_consent"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let linked = osc_bridge::synthub::mcp::linked_tool_schemas();
    let named = |list: &Value, name: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()["inputSchema"]["properties"]
            .clone()
    };
    let backup = named(&reply["result"]["tools"], "backup_presets");
    assert_eq!(backup["replace_file"]["type"], "boolean", "{backup}");
    let take = named(&linked["tools"], "take_sound");
    assert_eq!(take["replace_file"]["type"], "boolean", "{take}");
    assert_eq!(take["confirm_overwrite"]["type"], "boolean", "{take}");
}

// ---- the linked tools ----

fn linked(
    hardware: &FakeHardware,
    hub: &FakeSynthHub,
    dir: &std::path::Path,
    call: Value,
) -> Value {
    let home = ConfigHome::new();
    let replies = mcp_session_midi(
        &home,
        &hardware.opener(),
        &hub.base,
        &dir.join("cache"),
        &[initialize(), call],
    );
    replies.into_iter().find(|r| r["id"] == 1).unwrap()
}

/// A hub whose librarian asks `request` of the synth and takes whatever it answers as the sound.
fn take_hub(dir: &std::path::Path, request: &str) -> FakeSynthHub {
    let hub = FakeSynthHub::start(dir, None);
    let mut canned = hub.canned.lock().unwrap();
    canned.insert(
        "/v1/librarian/request".into(),
        json!({ "request": request }),
    );
    canned.insert(
        "/v1/librarian/receive".into(),
        json!({ "part": true, "complete": true, "name": "Lead", "keep": "F0 7D 02 F7" }),
    );
    drop(canned);
    hub
}

fn synth_on_the_port(request: &str) -> FakeHardware {
    FakeHardware::device(PORT, &REPLY).with_answer(
        PORT,
        PORT,
        &bytes(request),
        &bytes("F0 7D 02 F7"),
    )
}

#[test]
fn take_sound_sends_no_sysex_request_without_the_agreement_and_says_how_to_give_it() {
    for request in [DUMP_REQUEST, WRITE, "F0 7E 7F 06 01 F7 F0 43 10 F7"] {
        let dir = temp("agent-door-take");
        let hub = take_hub(dir.path(), request);
        let hardware = synth_on_the_port(request);
        let reply = linked(
            &hardware,
            &hub,
            dir.path(),
            tool_call(1, "take_sound", json!({ "file": dir.path().join("x.syx") })),
        );
        assert!(failed(&reply), "{request}: {reply}");
        assert!(
            said(&reply).contains("confirm_overwrite"),
            "{request}: {reply}"
        );
        assert!(
            !sent_a_sysex(&hardware),
            "{request}: {:?}",
            hardware.sent_messages()
        );
    }
}

#[test]
fn take_sound_with_the_agreement_sends_the_request_and_saves_the_sound_as_before() {
    let dir = temp("agent-door-take");
    let hub = take_hub(dir.path(), DUMP_REQUEST);
    let hardware = synth_on_the_port(DUMP_REQUEST);
    let file = dir.path().join("lead.syx");
    let reply = linked(
        &hardware,
        &hub,
        dir.path(),
        tool_call(
            1,
            "take_sound",
            json!({ "file": file, "confirm_overwrite": true }),
        ),
    );
    assert!(!failed(&reply), "{reply}");
    assert!(
        hardware
            .sent_messages()
            .iter()
            .any(|(_, m)| *m == bytes(DUMP_REQUEST)),
        "{:?}",
        hardware.sent_messages()
    );
    assert_eq!(std::fs::read(&file).unwrap(), bytes("F0 7D 02 F7"));
}

#[test]
fn take_sound_whose_request_is_the_identity_request_needs_no_agreement() {
    let dir = temp("agent-door-take");
    let request = "F0 7E 7F 06 01 F7";
    let hub = take_hub(dir.path(), request);
    let hardware = FakeHardware::device(PORT, &REPLY);
    let reply = linked(
        &hardware,
        &hub,
        dir.path(),
        tool_call(1, "take_sound", json!({ "file": dir.path().join("x.syx") })),
    );
    assert!(!failed(&reply), "{reply}");
}

fn preset_hub(dir: &std::path::Path, messages: Value) -> FakeSynthHub {
    let hub = FakeSynthHub::start(dir, None);
    *hub.tool_answer.lock().unwrap() = Some((
        200,
        json!({ "jsonrpc": "2.0", "id": 1, "result": {
        "content": [{ "type": "text", "text": "got it" }], "structuredContent": { "name": "Warm pad", "device": "acme/box" } } }),
    ));
    hub.canned
        .lock()
        .unwrap()
        .insert("/v1/presets/p1/messages".into(), messages);
    hub
}

fn load(
    hardware: &FakeHardware,
    hub: &FakeSynthHub,
    dir: &std::path::Path,
    confirm: Option<bool>,
) -> Value {
    let mut args = json!({ "id": "p1", "out_port": "Acme", "gap_ms": 0 });
    if let Some(c) = confirm {
        args["confirm_overwrite"] = json!(c);
    }
    linked(hardware, hub, dir, tool_call(1, "load_preset", args))
}

fn sent_bytes(hardware: &FakeHardware) -> Vec<Vec<u8>> {
    hardware
        .sent_messages()
        .into_iter()
        .map(|(_, m)| m)
        .collect()
}

#[test]
fn load_preset_with_a_write_sysex_sends_nothing_without_the_agreement_whether_or_not_the_service_flags_device_data(
) {
    for messages in [
        json!({ "messages": [WRITE] }),
        json!({ "messages": [WRITE], "device_data": false }),
        json!({ "messages": ["B0 4A 40", WRITE] }),
        json!({ "messages": ["F0 7E 7F 06 01 F7 F0 43 10 F7"] }),
    ] {
        let dir = temp("agent-door-load");
        let hub = preset_hub(dir.path(), messages.clone());
        let hardware = FakeHardware::with_ports(&["Acme Box 20:0"]);
        let reply = load(&hardware, &hub, dir.path(), None);
        assert!(failed(&reply), "{messages}: {reply}");
        assert!(
            said(&reply).contains("confirm_overwrite"),
            "{messages}: {reply}"
        );
        assert!(
            hardware.sent_messages().is_empty(),
            "{messages}: nothing leaves: {:?}",
            hardware.sent_messages()
        );
    }
}

/// Whether a refusal of `load_preset` names both things its agreement covers: the requests sent
/// to the synth and the replacement of the sound the device holds.
fn names_both_effects(reply: &Value) -> bool {
    let words = said(reply).to_lowercase();
    ["confirm_overwrite", "request", "replac", "sound"]
        .iter()
        .all(|word| words.contains(word))
}

#[test]
fn load_preset_refusing_the_patch_data_names_the_requests_and_the_replaced_sound() {
    let dir = temp("agent-door-load");
    let hub = preset_hub(dir.path(), json!({ "messages": [WRITE] }));
    let hardware = FakeHardware::with_ports(&["Acme Box 20:0"]);
    let reply = load(&hardware, &hub, dir.path(), None);
    assert!(failed(&reply), "{reply}");
    assert!(names_both_effects(&reply), "{reply}");
}

#[test]
fn load_preset_refusing_the_recognition_requests_names_the_requests_and_the_replaced_sound() {
    let dir = temp("agent-door-load");
    let hub = preset_hub(dir.path(), json!({ "messages": ["B0 4A 40"] }));
    *hub.tool_answer.lock().unwrap() = Some((
        200,
        json!({ "jsonrpc": "2.0", "id": 1, "result": {
        "content": [{ "type": "text", "text": "got it" }],
        "structuredContent": { "name": "Warm pad", "device": "acme/box", "librarian": "acme-box@1" } } }),
    ));
    hub.canned.lock().unwrap().insert(
        "/v1/librarian".into(),
        json!({ "synths": [{ "synth": "acme-box", "name": "Acme Box", "detect": [DUMP_REQUEST], "detect_wait_ms": 100 }] }),
    );
    let hardware = FakeHardware::with_ports(&["Acme Box 20:0"]);
    let reply = load(&hardware, &hub, dir.path(), None);
    assert!(failed(&reply), "{reply}");
    assert!(names_both_effects(&reply), "{reply}");
    assert!(
        hardware.sent_messages().is_empty(),
        "{:?}",
        hardware.sent_messages()
    );
}

#[test]
fn load_preset_sends_through_the_opener_of_the_session_with_the_agreement_and_in_order() {
    let dir = temp("agent-door-load");
    let hub = preset_hub(
        dir.path(),
        json!({ "messages": ["B0 4A 40", WRITE], "device_data": true }),
    );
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
    assert_eq!(
        sent_bytes(&hardware),
        vec![bytes("B0 4A 40"), bytes("C0 05")]
    );
}

#[test]
fn load_preset_opens_no_hardware_port_of_the_machine_when_the_opener_refuses() {
    let dir = temp("agent-door-load");
    let hub = preset_hub(dir.path(), json!({ "messages": ["B0 4A 40"] }));
    let home = ConfigHome::new();
    let replies = mcp_session_midi(
        &home,
        &crate::common::failing_opener("no sequencer here"),
        &hub.base,
        &dir.path().join("cache"),
        &[
            initialize(),
            tool_call(1, "load_preset", json!({ "id": "p1", "out_port": "Acme" })),
        ],
    );
    let reply = replies.into_iter().find(|r| r["id"] == 1).unwrap();
    assert!(said(&reply).contains("no sequencer here"), "{reply}");
}

// ---- backup_presets ----

/// The person's own file, at the place a backup would write.
const KEPT: &[u8] = b"the person's own file";

/// Whether the call got as far as this machine's MIDI: the port it names is not there, or the
/// machine gives no MIDI at all. Both are said only once a port is being opened.
fn reached_the_ports(reply: &Value) -> bool {
    let words = said(reply);
    words.contains("no MIDI port") || words.contains("MIDI support could not be initialized")
}

/// `backup_presets` of an Acme Box whose driver holds `programs`, between ports this machine does
/// not have: a call that goes past the agreement answers with the error of the port.
fn backup(root: &std::path::Path, programs: &Value, args: Value) -> Value {
    let driver = json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "midi_out": { "default_channel": 0 },
        "programs": programs,
    });
    crate::common::files(root, &[("acme/box.json", &driver.to_string())]);
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let mut args = args;
    args["device"] = json!("acme/box");
    args["in_port"] = json!("no-such-port");
    let call = tool_call(1, "backup_presets", args);
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        format!("{call}\n").as_bytes(),
        &mut out,
        &refusing("agent_door_consent"),
    )
    .unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()
}

/// A driver's programs whose dump request is `request`.
fn dump_asking(request: &str) -> Value {
    json!({
        "banks": [{ "name": "User", "msb": 0, "size": 8, "writable": true }],
        "dump": { "kind": "request", "request": bytes(request) },
    })
}

/// SysEx requests other than the Identity Request, alone or beside it.
const SYSEX_REQUESTS: [&str; 3] = [DUMP_REQUEST, WRITE, "F0 7E 7F 06 01 F7 F0 43 10 F7"];

#[test]
fn backup_presets_refuses_a_sysex_request_without_the_agreement_before_any_port_or_file() {
    for request in SYSEX_REQUESTS {
        for agreements in [json!({}), json!({ "confirm_overwrite": false })] {
            let dir = temp("agent-door-backup");
            let file = dir.path().join("bank.syx");
            let mut args = agreements.clone();
            args["out_port"] = json!("no-such-port");
            args["file"] = json!(file);
            let reply = backup(dir.path(), &dump_asking(request), args);
            let case = format!("{request} {agreements}: {reply}");
            assert_eq!(reply["result"]["isError"], json!(true), "{case}");
            assert!(said(&reply).contains("confirm_overwrite"), "{case}");
            assert!(!reached_the_ports(&reply), "{case}");
            assert!(!file.exists(), "{case}");
        }
    }
}

#[test]
fn backup_presets_with_the_agreement_goes_on_to_the_ports_with_its_request() {
    for request in SYSEX_REQUESTS {
        let dir = temp("agent-door-backup");
        let reply = backup(
            dir.path(),
            &dump_asking(request),
            json!({ "out_port": "no-such-port", "file": dir.path().join("bank.syx"),
                "confirm_overwrite": true }),
        );
        assert!(reached_the_ports(&reply), "{request}: {reply}");
        assert!(
            !said(&reply).contains("confirm_overwrite"),
            "{request}: {reply}"
        );
    }
}

#[test]
fn backup_presets_without_out_port_asks_for_no_agreement() {
    let dir = temp("agent-door-backup");
    let reply = backup(
        dir.path(),
        &dump_asking(DUMP_REQUEST),
        json!({ "file": dir.path().join("bank.syx") }),
    );
    assert!(reached_the_ports(&reply), "{reply}");
    assert!(!said(&reply).contains("confirm_overwrite"), "{reply}");
}

#[test]
fn backup_presets_whose_request_writes_no_sysex_needs_no_agreement() {
    for request in ["F0 7E 7F 06 01 F7", "B0 20 00", "B0 20 00 C0 05"] {
        let dir = temp("agent-door-backup");
        let reply = backup(
            dir.path(),
            &dump_asking(request),
            json!({ "out_port": "no-such-port", "file": dir.path().join("bank.syx") }),
        );
        assert!(reached_the_ports(&reply), "{request}: {reply}");
        assert!(
            !said(&reply).contains("confirm_overwrite"),
            "{request}: {reply}"
        );
    }
}

#[test]
fn backup_presets_refuses_an_existing_file_before_it_asks_for_the_request_agreement() {
    for agreements in [json!({}), json!({ "confirm_overwrite": true })] {
        let dir = temp("agent-door-backup");
        let file = dir.path().join("bank.syx");
        std::fs::write(&file, KEPT).unwrap();
        let mut args = agreements.clone();
        args["out_port"] = json!("no-such-port");
        args["file"] = json!(file);
        let reply = backup(dir.path(), &dump_asking(DUMP_REQUEST), args);
        assert!(failed(&reply), "{agreements}: {reply}");
        assert!(
            said(&reply).contains("replace_file"),
            "{agreements}: {reply}"
        );
        assert!(
            !said(&reply).contains("confirm_overwrite"),
            "{agreements}: {reply}"
        );
        assert_eq!(std::fs::read(&file).unwrap(), KEPT, "{agreements}");
    }
}

#[test]
fn backup_presets_with_replace_file_alone_sends_no_request() {
    let dir = temp("agent-door-backup");
    let file = dir.path().join("bank.syx");
    std::fs::write(&file, KEPT).unwrap();
    let reply = backup(
        dir.path(),
        &dump_asking(DUMP_REQUEST),
        json!({ "out_port": "no-such-port", "file": file, "replace_file": true }),
    );
    assert!(failed(&reply), "{reply}");
    assert!(said(&reply).contains("confirm_overwrite"), "{reply}");
    assert!(!reached_the_ports(&reply), "{reply}");
    assert_eq!(std::fs::read(&file).unwrap(), KEPT);
}

#[test]
fn backup_presets_of_a_driver_without_a_dump_request_says_so_rather_than_asking_to_agree() {
    let dir = temp("agent-door-backup");
    let reply = backup(
        dir.path(),
        &json!({ "banks": [{ "name": "User", "msb": 0, "size": 8, "writable": true }] }),
        json!({ "out_port": "no-such-port", "file": dir.path().join("bank.syx") }),
    );
    assert!(failed(&reply), "{reply}");
    assert!(!said(&reply).contains("confirm_overwrite"), "{reply}");
    assert!(!reached_the_ports(&reply), "{reply}");
}

#[test]
fn backup_presets_lists_confirm_overwrite_as_an_optional_boolean() {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: None,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        format!("{list}\n").as_bytes(),
        &mut out,
        &refusing("agent_door_consent"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let tool = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "backup_presets")
        .unwrap();
    let schema = &tool["inputSchema"];
    assert_eq!(
        schema["properties"]["confirm_overwrite"]["type"], "boolean",
        "{tool}"
    );
    assert!(
        !schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("confirm_overwrite")),
        "{tool}"
    );
}
