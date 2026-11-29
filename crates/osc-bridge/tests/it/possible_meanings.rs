//! A control of OSD 0.7 whose message has several possible meanings carries them in
//! `possible_meanings`: `list_routes` gives each, to be confirmed; the control is driven by its
//! own ways and scale, and no meaning gives it a role. The controls of a 0.4 or 0.5 driver that
//! claim one message are read as one such control. No MIDI port; the roles go to a UDP stand-in
//! of the bridge.

use crate::common::{files, temp, tool_call};
use crate::control_ways::{loaded, refused, sent};
use crate::roles::{call, is_error, roles, FakeBridge};
use crate::route_ways::routes;
use serde_json::{json, Value};

const D07: &str = "https://w3id.org/osd/0.7/device.schema.json";

fn cc(number: u8) -> Value {
    json!({ "ctrlType": "cc", "ctrlIndex": [number], "range": [0, 127] })
}

fn nrpn(msb: u8, lsb: u8) -> Value {
    json!({ "ctrlType": "nrpn", "ctrlIndex": [msb, lsb], "value_bits": 14, "range": [0, 16383] })
}

fn role(part: &str, setting: &str) -> Value {
    json!({ "parts": [{ "part": part }], "setting": setting })
}

/// A 0.7 driver at `/box` whose `cc_params` entries are `entries`.
fn driver(entries: Value) -> Value {
    json!({
        "$schema": D07, "role_vocabulary": "1",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "channel": 0, "entries": entries }
    })
}

/// A control on CC 100 whose three meanings write, between them, every key a meaning has, in an
/// order no sorting gives; then an ordinary control.
fn grouped() -> Value {
    driver(json!([
        { "osc": "/cc/100", "ways": [cc(100)], "possible_meanings": [
            { "_osc": "/z", "title": "Zone cutoff", "role": role("filter", "cutoff"), "polarity": "bipolar",
              "range": [0, 63], "values": [{ "value": 0, "title": "Off" }], "_section": "Filter" },
            { "title": "Amplifier attack", "ways": [cc(101), nrpn(1, 60)], "_osc": "/a" },
            { "title": "Mix" }
        ] },
        { "osc": "/pan", "ways": [cc(10)], "role": role("output", "pan") }
    ]))
}

/// The `possible_meanings` `list_routes` gives for [`grouped`].
fn listed_meanings() -> Value {
    json!([
        { "title": "Zone cutoff", "to_confirm": true, "role": role("filter", "cutoff"), "polarity": "bipolar",
          "range": [0, 63], "values": [{ "value": 0, "title": "Off" }] },
        { "title": "Amplifier attack", "to_confirm": true, "ways": [cc(101), nrpn(1, 60)] },
        { "title": "Mix", "to_confirm": true }
    ])
}

fn catalogue(document: &Value) -> tempfile::TempDir {
    let root = temp("meanings");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    root
}

// ---- what the tools give ----------------------------------------------------

#[test]
fn list_routes_gives_each_possible_meaning_of_a_control_to_be_confirmed_in_the_drivers_order_without_notes() {
    let r = routes(grouped());
    let control = &r["cc_params"][0];
    assert_eq!(control["address"], "/box/cc/100", "{r}");
    assert_eq!(control["possible_meanings"], listed_meanings(), "{r}");
    assert_eq!(control["ways"], json!([cc(100)]), "the ways of the control stay its own: {r}");
    assert_eq!(control["range"], json!([0, 127]), "{r}");
}

#[test]
fn list_routes_gives_no_possible_meanings_to_an_entry_that_has_none() {
    let mut document = grouped();
    document["params"] = json!({ "value_type": "u7", "get_frame": [240, 1, { "arg": "p" }, 247],
        "set_frame": [240, 2, { "arg": "p" }, { "arg": "val" }, 247],
        "entries": [{ "osc": "/volume", "ways": [{ "ctrlType": "sysex", "p": 3 }] }] });
    let r = routes(document);
    assert!(r["cc_params"][0].get("possible_meanings").is_some(), "{r}");
    assert!(r["cc_params"][1].get("possible_meanings").is_none(), "{r}");
    assert!(r["params"][0].get("possible_meanings").is_none(), "{r}");
}

#[test]
fn the_description_and_output_schema_of_list_routes_say_it_gives_the_possible_meanings_to_confirm() {
    let root = temp("meanings-tools");
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input = format!("{}\n", json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(opts, input.as_bytes(), &mut out, &crate::common::refusing("possible_meanings")).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let tool = reply["result"]["tools"].as_array().unwrap().iter().find(|t| t["name"] == "list_routes").unwrap();
    let description = tool["description"].as_str().unwrap();
    assert!(description.contains("possible_meanings"), "{description}");
    let schema = tool["outputSchema"]["properties"]["cc_params"].to_string();
    assert!(schema.contains("possible_meanings") && schema.contains("to_confirm"), "{schema}");
}

// ---- how the control is driven ----------------------------------------------

#[test]
fn a_value_sent_to_a_control_with_possible_meanings_goes_by_its_own_ways_bounded_to_its_scale() {
    let d = loaded(grouped());
    assert_eq!(sent(&d, "/box/cc/100", &[100]), [vec![0xB0, 100, 100]], "above the range of the first meaning");
    assert_eq!(sent(&d, "/box/cc/100", &[300]), [vec![0xB0, 100, 127]]);
    assert_eq!(sent(&d, "/box/cc/100", &[-5]), [vec![0xB0, 100, 0]]);
}

#[test]
fn the_ways_of_a_meaning_send_nothing_for_a_control_that_has_no_way_of_its_own() {
    let d = loaded(driver(json!([
        { "osc": "/cc/100", "ways": [], "possible_meanings": [{ "title": "A", "ways": [cc(100)] }, { "title": "B", "ways": [cc(101)] }] },
        { "osc": "/ok", "ways": [cc(1)] }
    ])));
    refused(&d, "/box/cc/100", &[5]);
    assert_eq!(sent(&d, "/box/ok", &[5]), [vec![0xB0, 1, 5]]);
}

#[test]
fn the_role_of_a_possible_meaning_is_listed_by_no_tool_of_roles_and_set_by_role_sends_nothing() {
    let root = catalogue(&grouped());
    let bridge = FakeBridge::start(&[]);
    let r = call(&root, bridge.addr, "list_roles", json!({ "device": "acme/box" }));
    assert!(!is_error(&r), "{r}");
    assert_eq!(roles(&r), ["output/pan"], "{r}");
    let r = call(&root, bridge.addr, "set_by_role", json!({ "device": "acme/box", "role": "filter/cutoff", "value": 0.5 }));
    assert!(is_error(&r), "{r}");
    assert!(bridge.received().is_empty(), "{:?}", bridge.received());
}

// ---- controls of an earlier version that claim one message ------------------

/// A driver of 0.4 (no `$schema`) or 0.5 at `/box` whose controls `/release` and `/attack` claim
/// CC 100, and `/depth` and `/speed` the NRPN 1 60.
fn claimed_twice(schema: Option<&str>) -> Value {
    let mut d = json!({
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "channel": 0, "entries": [
            { "osc": "/release", "_name": "Filter release", "cc": 100 },
            { "osc": "/depth", "nrpn_msb": 1, "nrpn_lsb": 60 },
            { "osc": "/attack", "cc": 100 },
            { "osc": "/speed", "nrpn_msb": 1, "nrpn_lsb": 60 },
            { "osc": "/pan", "cc": 10 }
        ] }
    });
    if let Some(s) = schema {
        d["$schema"] = json!(s);
    }
    d
}

#[test]
fn controls_of_0_4_or_0_5_that_claim_one_message_are_listed_as_one_control_at_the_address_of_the_message() {
    for schema in [None, Some(crate::common::D05)] {
        let root = catalogue(&claimed_twice(schema));
        let opts = osc_bridge::mcp::McpOptions {
            devices_dir: Some(root.path().to_path_buf()),
            default_target: "127.0.0.1:9".parse().unwrap(),
            tier_order: osc_bridge::synthub::catalogue::tier_rank,
            detect_mode: None,
        };
        let input = format!("{}\n{}\n", tool_call(1, "list_devices", json!({})), tool_call(2, "list_routes", json!({ "device": "acme/box" })));
        let mut out = Vec::new();
        osc_bridge::mcp::serve_with_midi(opts, input.as_bytes(), &mut out, &crate::common::refusing("possible_meanings")).unwrap();
        let replies: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let devices = &replies[0]["result"]["structuredContent"]["devices"];
        assert!(devices.as_array().unwrap().iter().any(|d| d["device"] == "acme/box"), "{schema:?}: {devices}");
        let r = &replies[1]["result"];
        let entries = r["structuredContent"]["cc_params"].as_array().unwrap_or_else(|| panic!("{schema:?}: {r}"));
        let addresses: Vec<&Value> = entries.iter().map(|e| &e["address"]).collect();
        assert_eq!(addresses, ["/box/cc/100", "/box/nrpn/1/60", "/box/pan"], "{schema:?}: {r}");
        for (entry, titles) in entries.iter().zip([["Filter release", "/attack"], ["/depth", "/speed"]]) {
            assert_eq!(entry["possible_meanings"], json!([
                { "title": titles[0], "to_confirm": true },
                { "title": titles[1], "to_confirm": true }
            ]), "{schema:?}: {r}");
        }
        assert!(entries[2].get("possible_meanings").is_none(), "{schema:?}: {r}");
    }
}

#[test]
fn a_grouped_control_is_driven_at_its_new_address_and_an_address_of_its_source_is_unknown() {
    for schema in [None, Some(crate::common::D05)] {
        let d = loaded(claimed_twice(schema));
        assert_eq!(sent(&d, "/box/cc/100", &[5]), [vec![0xB0, 100, 5]], "{schema:?}");
        let nrpn = sent(&d, "/box/nrpn/1/60", &[5]);
        assert_eq!(nrpn[..2], [vec![0xB0, 99, 1], vec![0xB0, 98, 60]], "{schema:?}");
        for old in ["/box/release", "/box/attack", "/box/depth", "/box/speed"] {
            let reason = refused(&d, old, &[5]);
            assert!(reason.contains("unknown address"), "{old}: {reason}");
        }
    }
}
