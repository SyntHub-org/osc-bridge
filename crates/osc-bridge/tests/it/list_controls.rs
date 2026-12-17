//! `list_controls` gives the controls of a device by role, most important first, with their range
//! and the way to command each, in the form of the service's tool of the same name. No MIDI port, no
//! network: one offline session on a folder of drivers per call.

use crate::common::{files, temp, tool_call};
use serde_json::{json, Value};

fn role(parts: Value, setting: &str) -> Value {
    json!({ "parts": parts, "setting": setting })
}

fn part(name: &str) -> Value {
    json!([{ "part": name }])
}

/// A 0.7 driver at `/box`: controls of `cc_params` and `params` with and without priority, a
/// numbered part, an extension, a control without role, a control whose role is only that of a
/// possible meaning, a command and a trigger.
fn driver() -> Value {
    let cc = |n: u8| json!([{ "ctrlType": "cc", "ctrlIndex": [n], "range": [0, 127] }]);
    json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json", "role_vocabulary": "1",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "sources": [{ "type": "contributed", "url": "https://example.org/box-chart", "firmware": "unknown",
                      "attribution": "a tester", "license": "CC-BY-SA-4.0" }],
        "cc_params": { "channel": 0, "entries": [
            { "osc": "/wobble", "ways": cc(20), "role": role(part("filter"), "x-acme-wobble") },
            { "osc": "/res", "title": "Resonance", "priority": 2, "ways": cc(71), "role": role(part("filter"), "resonance") },
            { "osc": "/cutoff", "title": "Cutoff", "priority": 1, "role": role(part("filter"), "cutoff"), "ways": [
                { "ctrlType": "cc", "ctrlIndex": [74], "range": [0, 127] },
                { "ctrlType": "nrpn", "ctrlIndex": [1, 2], "value_bits": 14, "range": [0, 16383] }] },
            { "osc": "/pitch2", "priority": 3, "scale": [-64, 63], "ways": cc(36),
              "role": role(json!([{ "part": "oscillator", "index": 2 }]), "pitch") },
            { "osc": "/plain", "priority": 1, "ways": cc(9) },
            { "osc": "/macro", "ways": cc(22), "possible_meanings": [{ "title": "Maybe pan", "role": role(part("output"), "pan") }, { "title": "Maybe level" }] },
            { "osc": "/attack", "ways": cc(16), "role": role(json!([{ "part": "filter" }, { "part": "envelope" }]), "attack-time") }
        ] },
        "params": { "value_type": "u7", "get_frame": [240, 1, { "arg": "p" }, 247],
            "set_frame": [240, 2, { "arg": "p" }, { "arg": "val" }, 247],
            "entries": [{ "osc": "/pan", "title": "Pan", "priority": 2,
                "role": role(part("output"), "pan"),
                "ways": [{ "ctrlType": "sysex", "p": 9, "range": [0, 99] }] }] },
        "commands": [{ "osc": "/panic", "frame": [240, 1, 247] }],
        "triggers": { "entries": [{ "osc": "/kick", "sound": "Kick", "channel": 9, "note_range": [36, 36], "note": 36 }] }
    })
}

fn call(document: &Value, args: Value) -> Value {
    let root = temp("list-controls");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input = format!("{}\n", tool_call(1, "list_controls", args));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(opts, input.as_bytes(), &mut out, &crate::common::refusing("list_controls")).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    assert!(reply["error"].is_null(), "{reply}");
    reply["result"].clone()
}

fn answer(device: &str) -> Value {
    let r = call(&driver(), json!({ "device": device }));
    assert_ne!(r["isError"], json!(true), "{r}");
    r["structuredContent"].clone()
}

fn controls() -> Vec<Value> {
    answer("acme/box")["controls"].as_array().unwrap().clone()
}

fn of(role: &str) -> Value {
    controls().into_iter().find(|c| c["role"] == role).unwrap_or_else(|| panic!("no control {role}"))
}

#[test]
fn the_controls_of_cc_params_and_params_come_by_priority_then_without_priority_in_the_drivers_order() {
    let roles: Vec<String> = controls().iter().map(|c| c["role"].as_str().unwrap().to_string()).collect();
    assert_eq!(roles, ["/Filter/Cutoff", "/Filter/Resonance", "/Output/Pan", "/Oscillator/2/Pitch",
        "/Filter/x-acme-wobble", "/Filter/Envelope/AttackTime"]);
}

#[test]
fn a_control_without_role_a_possible_meanings_role_a_command_and_a_trigger_are_no_controls() {
    let addresses: Vec<String> = controls().iter().map(|c| c["command"]["address"].as_str().unwrap().to_string()).collect();
    for absent in ["/box/plain", "/box/macro", "/box/panic", "/box/kick"] {
        assert!(!addresses.iter().any(|a| a == absent), "{absent}: {addresses:?}");
    }
    assert!(addresses.iter().any(|a| a == "/box/pan"), "a SysEx control is one: {addresses:?}");
}

#[test]
fn a_control_gives_its_title_and_priority_as_the_driver_writes_them() {
    let c = of("/Filter/Resonance");
    assert_eq!(c["title"], "Resonance");
    assert_eq!(c["priority"], 2);
}

#[test]
fn a_control_the_driver_gives_no_title_nor_priority_carries_neither() {
    let c = of("/Filter/Envelope/AttackTime");
    assert!(c.get("title").is_none() && c.get("priority").is_none(), "{c}");
    let numbered = of("/Oscillator/2/Pitch");
    assert!(numbered.get("title").is_none(), "{numbered}");
    assert_eq!(numbered["priority"], 3);
}

#[test]
fn a_controls_range_is_the_reference_scale_of_its_ways() {
    assert_eq!(of("/Filter/Cutoff")["range"], json!([0, 16383]));
    assert_eq!(of("/Oscillator/2/Pitch")["range"], json!([-64, 63]));
    assert_eq!(of("/Output/Pan")["range"], json!([0, 99]));
}

#[test]
fn a_controls_command_gives_its_complete_address_and_the_ways_the_driver_writes() {
    assert_eq!(of("/Filter/Cutoff")["command"], json!({ "address": "/box/cutoff", "ways": [
        { "ctrlType": "cc", "ctrlIndex": [74], "range": [0, 127] },
        { "ctrlType": "nrpn", "ctrlIndex": [1, 2], "value_bits": 14, "range": [0, 16383] }] }));
    assert_eq!(of("/Output/Pan")["command"], json!({ "address": "/box/pan", "ways": [
        { "ctrlType": "sysex", "p": 9, "range": [0, 99] }] }));
}

#[test]
fn a_controls_command_gives_the_channel_when_the_control_writes_one() {
    let mut d = driver();
    d["cc_params"]["entries"][1]["channel"] = json!(3);
    let r = call(&d, json!({ "device": "acme/box" }));
    let controls = r["structuredContent"]["controls"].as_array().unwrap_or_else(|| panic!("{r}"));
    let res = controls.iter().find(|c| c["role"] == "/Filter/Resonance").unwrap();
    assert_eq!(res["command"]["channel"], 3, "{res}");
    let cut = controls.iter().find(|c| c["role"] == "/Filter/Cutoff").unwrap();
    assert!(cut["command"].get("channel").is_none(), "{cut}");
}

#[test]
fn a_control_carries_no_field_but_those_of_the_services_answer() {
    for c in controls() {
        let keys: Vec<&String> = c.as_object().unwrap().keys().collect();
        assert!(keys.iter().all(|k| ["role", "title", "priority", "range", "command"].contains(&k.as_str())), "{keys:?}");
    }
}

#[test]
fn the_answer_names_the_device_by_the_id_of_the_driver_when_asked_by_id_or_by_osc_prefix() {
    assert_eq!(answer("acme/box")["device"], "acme/box");
    assert_eq!(answer("box")["device"], "acme/box");
    assert_eq!(answer("box")["controls"], answer("acme/box")["controls"]);
}

#[test]
fn the_answer_credits_the_sources_of_the_driver_with_their_licence() {
    let credit = answer("acme/box")["credit"].clone();
    let sources = credit.as_array().unwrap_or_else(|| panic!("credit is a list: {credit}"));
    assert_eq!(sources.len(), 1, "{credit}");
    assert_eq!(sources[0]["license"], "CC-BY-SA-4.0", "{credit}");
    assert_eq!(sources[0]["url"], "https://example.org/box-chart", "{credit}");
}

#[test]
fn a_driver_without_roles_gives_empty_controls_and_no_error() {
    let d = json!({ "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "channel": 0, "entries": [{ "osc": "/cutoff", "ways": [{ "ctrlType": "cc", "ctrlIndex": [74], "range": [0, 127] }] }] } });
    let r = call(&d, json!({ "device": "acme/box" }));
    assert_ne!(r["isError"], json!(true), "{r}");
    assert_eq!(r["structuredContent"]["controls"], json!([]), "{r}");
}

#[test]
fn an_unknown_device_is_an_error_that_names_it() {
    let r = call(&driver(), json!({ "device": "no-such-device" }));
    assert_eq!(r["isError"], json!(true), "{r}");
    assert!(r["content"].to_string().contains("no-such-device"), "{r}");
}

#[test]
fn a_call_without_device_says_device_is_missing() {
    let r = call(&driver(), json!({}));
    assert_eq!(r["isError"], json!(true), "{r}");
    let said = r["content"].to_string();
    assert!(said.contains("device") && !said.contains("unknown tool"), "{r}");
}

#[test]
fn list_controls_is_published_with_device_alone_and_read_only() {
    let tools = osc_bridge::mcp::local_tool_schemas();
    let tool = tools["tools"].as_array().unwrap().iter().find(|t| t["name"] == "list_controls")
        .unwrap_or_else(|| panic!("list_controls is not published"));
    let schema = &tool["inputSchema"];
    assert_eq!(schema["required"], json!(["device"]));
    assert_eq!(schema["properties"].as_object().unwrap().keys().collect::<Vec<_>>(), ["device"]);
    assert_eq!(schema["properties"]["device"]["type"], "string");
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    let output = &tool["outputSchema"];
    for field in ["device", "controls"] {
        assert!(output["required"].as_array().unwrap().iter().any(|r| r == field), "{output}");
    }
    assert!(output["properties"].get("credit").is_some(), "{output}");
}
