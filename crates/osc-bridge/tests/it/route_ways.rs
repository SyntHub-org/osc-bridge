//! The MCP device tools give each control with its `ways`, as the OSD version the sheet is read
//! in writes them, in place of the flat fields of earlier versions; its `range` is the reference
//! scale of the control and its `usage` the text of `value_description`. A command says by its
//! `mode` whether it leaves in OSC or as a frame.

use crate::common::{files, temp, tool_call};
use serde_json::{json, Value};

/// The result of one tool call over one offline session on the drivers under `root`.
fn call(root: &std::path::Path, tool: &str, args: Value) -> Value {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input = format!("{}\n", tool_call(1, tool, args));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        input.as_bytes(),
        &mut out,
        &crate::common::refusing("route_ways"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    reply["result"].clone()
}

pub(crate) fn routes(document: Value) -> Value {
    let root = temp("route-ways");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    let r = call(root.path(), "list_routes", json!({ "device": "acme/box" }));
    assert_ne!(r["isError"], json!(true), "{r}");
    r["structuredContent"].clone()
}

/// The flat fields of a control before 0.7.
const FLAT: [&str; 7] = [
    "cc",
    "cc_lsb",
    "nrpn_msb",
    "nrpn_lsb",
    "nrpn_lsb_range",
    "rpn_msb",
    "rpn_lsb",
];

fn ways_of_filter() -> Value {
    json!([
        { "ctrlType": "nrpn", "ctrlIndex": [1, 2], "value_bits": 14, "range": [0, 16383], "transmit": "absolute", "recognize": "both", "nrpn_lsb_range": [0, 10] },
        { "ctrlType": "cc", "ctrlIndex": [74], "range": [0, 127], "recognize": "none" },
        { "ctrlType": "cc", "ctrlIndex": [75], "in": { "mode": ["single", "multi"] }, "slice": [0, 63] },
        { "ctrlType": "pBend" }
    ])
}

fn driver() -> Value {
    json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "contexts": { "mode": { "values": [{ "id": "single" }, { "id": "multi" }] } },
        "cc_params": { "entries": [
            { "osc": "/filter", "value_description": "0 closed, 127 open", "ways": ways_of_filter() },
            { "osc": "/pan", "scale": [-64, 63], "ways": [{ "ctrlType": "cc", "ctrlIndex": [10], "range": [0, 127] }] },
            { "osc": "/partial", "range": [0, 100], "ways": [] },
            { "osc": "/fine", "ways": [{ "ctrlType": "cc", "ctrlIndex": [20] }, { "ctrlType": "cc", "ctrlIndex": [21, 53], "value_bits": 14 }] }
        ] },
        "params": { "value_type": "u7", "get_frame": [240, 1, { "arg": "p" }, 247], "set_frame": [240, 2, { "arg": "p" }, { "arg": "val" }, 247],
            "entries": [
                { "osc": "/volume", "ways": [{ "ctrlType": "sysex", "p": 3, "range": [0, 99] }] },
                { "osc": "/unknown", "ways": [] }
            ] }
    })
}

#[test]
fn list_routes_gives_each_control_its_ways_as_0_7_writes_them_in_their_order() {
    let r = routes(driver());
    let cc = &r["cc_params"];
    assert_eq!(cc[0]["address"], "/box/filter", "{r}");
    assert_eq!(cc[0]["ways"], ways_of_filter(), "{r}");
    assert_eq!(
        cc[2]["ways"],
        json!([]),
        "a control without a way has an empty list: {r}"
    );
    assert_eq!(
        r["params"][0]["ways"],
        json!([{ "ctrlType": "sysex", "p": 3, "range": [0, 99] }]),
        "{r}"
    );
    assert_eq!(r["params"][1]["ways"], json!([]), "{r}");
}

#[test]
fn list_routes_announces_a_pitch_bend_or_channel_pressure_control_with_the_fields_of_a_cc() {
    let r = routes(json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "entries": [
            { "osc": "/cc", "ways": [{ "ctrlType": "cc", "ctrlIndex": [10] }] },
            { "osc": "/bend", "ways": [{ "ctrlType": "pBend" }] },
            { "osc": "/press", "ways": [{ "ctrlType": "chPress" }] }
        ] }
    }));
    let cc = &r["cc_params"];
    let fields = |i: usize| {
        cc[i]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(fields(1), fields(0), "{r}");
    assert_eq!(fields(2), fields(0), "{r}");
    assert_eq!(cc[1]["range"], json!([0, 16383]), "{r}");
    assert_eq!(cc[2]["range"], json!([0, 127]), "{r}");
}

#[test]
fn list_routes_gives_no_flat_field_of_an_earlier_version() {
    let r = routes(driver());
    for table in ["cc_params", "params"] {
        for entry in r[table].as_array().unwrap() {
            assert!(entry.get("ways").is_some(), "{entry}");
            for field in FLAT {
                assert!(entry.get(field).is_none(), "{field} in {entry}");
            }
        }
    }
}

#[test]
fn list_routes_gives_the_reference_scale_as_range_and_value_description_as_usage() {
    let r = routes(driver());
    let cc = &r["cc_params"];
    assert_eq!(
        cc[0]["range"],
        json!([0, 16383]),
        "the most precise way: {r}"
    );
    assert_eq!(cc[1]["range"], json!([-64, 63]), "the written scale: {r}");
    assert_eq!(
        cc[2]["range"],
        json!([0, 100]),
        "the range of a control without a way: {r}"
    );
    assert_eq!(
        cc[3]["range"],
        json!([0, 16383]),
        "the range the 14-bit way implies: {r}"
    );
    assert_eq!(cc[0]["usage"], "0 closed, 127 open", "{r}");
    assert!(cc[1]["usage"].is_null(), "{r}");
    assert_eq!(r["params"][0]["range"], json!([0, 99]), "{r}");
    assert!(
        r["params"][0]["usage"].is_null(),
        "a parameter of 0.7 has no value_description: {r}"
    );
}

#[test]
fn list_routes_gives_a_0_5_driver_the_ways_of_its_conversion_and_its_usage_note() {
    let r = routes(json!({
        "$schema": crate::common::D05,
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "entries": [{ "osc": "/porta", "cc": 5, "nrpn_msb": 0, "nrpn_lsb": 9, "range": [0, 100], "_usage": "0: Off" }] }
    }));
    let entry = &r["cc_params"][0];
    assert_eq!(
        entry["ways"],
        json!([
            { "ctrlType": "cc", "ctrlIndex": [5], "range": [0, 100] },
            { "ctrlType": "nrpn", "ctrlIndex": [0, 9], "value_bits": 7, "range": [0, 100] }
        ]),
        "{r}"
    );
    assert_eq!(
        (&entry["usage"], &entry["range"]),
        (&json!("0: Off"), &json!([0, 100])),
        "{r}"
    );
}

#[test]
fn list_routes_gives_a_0_4_or_0_5_control_the_width_it_really_sends() {
    for schema in [None, Some(crate::common::D05)] {
        let mut document = json!({
            "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
            "cc_params": { "entries": [
                { "osc": "/nrpn/narrow", "nrpn_msb": 0, "nrpn_lsb": 1, "range": [0, 127] },
                { "osc": "/nrpn/wide", "nrpn_msb": 0, "nrpn_lsb": 2, "range": [0, 128] },
                { "osc": "/rpn/narrow", "rpn_msb": 0, "rpn_lsb": 1, "range": [0, 24] },
                { "osc": "/rpn/wide", "rpn_msb": 0, "rpn_lsb": 2, "range": [0, 16383] },
                { "osc": "/cc/narrow", "cc": 9, "cc_lsb": 41, "range": [0, 127] },
                { "osc": "/cc/wide", "cc": 10, "cc_lsb": 42, "range": [0, 16383] }
            ] }
        });
        if let Some(schema) = schema {
            document["$schema"] = json!(schema);
        }
        let r = routes(document);
        let ways: Vec<Value> = r["cc_params"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["ways"][0].clone())
            .collect();
        let way = |kind: &str, lsb: u8, bits: u8, max: u16| json!({ "ctrlType": kind, "ctrlIndex": [0, lsb], "value_bits": bits, "range": [0, max] });
        assert_eq!(
            ways,
            [
                way("nrpn", 1, 7, 127),
                way("nrpn", 2, 14, 128),
                way("rpn", 1, 7, 24),
                way("rpn", 2, 14, 16383),
                json!({ "ctrlType": "cc", "ctrlIndex": [9], "range": [0, 127] }),
                json!({ "ctrlType": "cc", "ctrlIndex": [10, 42], "value_bits": 14, "range": [0, 16383] }),
            ],
            "{schema:?}: {r}"
        );
    }
}

#[test]
fn list_routes_gives_the_width_by_the_version_of_the_file_that_writes_each_control() {
    let root = temp("route-ways-midi-of");
    let stock = json!({ "$schema": crate::common::D05, "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "entries": [{ "osc": "/kept", "nrpn_msb": 0, "nrpn_lsb": 1, "range": [0, 127] }] } });
    let card = json!({ "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" }, "midi_of": "acme/stock",
        "cc_params": { "entries": [{ "osc": "/added", "ways": [{ "ctrlType": "nrpn", "ctrlIndex": [0, 2], "value_bits": 14, "range": [0, 127] }] }] } });
    files(
        root.path(),
        &[
            ("acme/stock.json", &stock.to_string()),
            ("acme/card.json", &card.to_string()),
        ],
    );
    let r = call(root.path(), "list_routes", json!({ "device": "acme/card" }))["structuredContent"]
        .clone();
    let bits = |address: &str| {
        let entries = r["cc_params"].as_array().unwrap_or_else(|| panic!("{r}"));
        entries
            .iter()
            .find(|e| e["address"] == address)
            .unwrap_or_else(|| panic!("{address}: {r}"))["ways"][0]["value_bits"]
            .clone()
    };
    assert_eq!(
        (bits("/box/kept"), bits("/box/added")),
        (json!(7), json!(14)),
        "{r}"
    );
}

#[test]
fn list_routes_gives_the_ways_of_a_possible_meaning_of_0_4_or_0_5_the_width_of_the_control() {
    for schema in [None, Some(crate::common::D05)] {
        let claim = |osc: &str, cc: u8, cc_lsb: u8| json!({ "osc": osc, "cc": cc, "cc_lsb": cc_lsb, "nrpn_msb": 1, "nrpn_lsb": 60, "range": [0, 127] });
        let mut document = json!({
            "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
            "cc_params": { "entries": [claim("/depth", 20, 52), claim("/speed", 21, 53)] }
        });
        if let Some(schema) = schema {
            document["$schema"] = json!(schema);
        }
        let r = routes(document);
        let control = &r["cc_params"][0];
        let nrpn =
            json!({ "ctrlType": "nrpn", "ctrlIndex": [1, 60], "value_bits": 7, "range": [0, 127] });
        assert_eq!(control["ways"], json!([nrpn]), "{schema:?}: {r}");
        for (n, cc) in [(0, 20), (1, 21)] {
            assert_eq!(
                control["possible_meanings"][n]["ways"],
                json!([{ "ctrlType": "cc", "ctrlIndex": [cc], "range": [0, 127] }, nrpn]),
                "{schema:?}: {r}"
            );
        }
    }
}

#[test]
fn the_description_of_detect_hardware_says_the_fingerprint_is_of_osd_0_7() {
    let root = temp("route-ways");
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input = format!(
        "{}\n",
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })
    );
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        input.as_bytes(),
        &mut out,
        &crate::common::refusing("route_ways"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let tool = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "detect_hardware")
        .unwrap();
    let said = tool.to_string();
    assert!(said.contains("OSD 0.7 fingerprint"), "{said}");
    assert!(!said.contains("OSD 0.6"), "{said}");
}

/// The `mode` `list_routes` gives each command of `document`, by address.
fn modes(document: Value) -> Vec<(String, String)> {
    routes(document)["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["address"].as_str().unwrap().into(),
                c["mode"].as_str().unwrap().into(),
            )
        })
        .collect()
}

#[test]
fn list_routes_says_a_command_of_0_8_sent_by_its_ways_goes_in_osc() {
    let document = json!({
        "$schema": "https://w3id.org/osd/0.8/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box", "transport": { "kind": "osc", "host": "127.0.0.1", "port": 9 } },
        "commands": [{ "osc": "/play", "ways": [{ "ctrlType": "osc", "path": "/transport/play", "args": [] }] }]
    });
    assert_eq!(
        modes(document),
        [("/box/play".into(), "forward (OSC)".into())]
    );
}

#[test]
fn list_routes_says_a_command_of_a_midi_driver_with_an_osc_way_goes_as_a_frame() {
    let document = json!({
        "$schema": "https://w3id.org/osd/0.8/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "commands": [{ "osc": "/ping", "frame": [240, 125, 247], "ways": [{ "ctrlType": "osc", "path": "/transport/ping", "args": [] }] }]
    });
    assert_eq!(
        modes(document),
        [("/box/ping".into(), "frame (MIDI/SysEx)".into())]
    );
}

#[test]
fn list_routes_says_a_command_goes_as_a_forward_or_as_a_frame_by_what_it_sends() {
    let osc = json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box", "transport": { "kind": "osc", "host": "127.0.0.1", "port": 9 } },
        "commands": [{ "osc": "/play", "forward": { "path": "/transport/play", "args": [] } }]
    });
    assert_eq!(modes(osc), [("/box/play".into(), "forward (OSC)".into())]);
    for version in ["0.7", "0.8"] {
        let midi = json!({
            "$schema": format!("https://w3id.org/osd/{version}/device.schema.json"),
            "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
            "commands": [{ "osc": "/ping", "frame": [240, 125, 247] }]
        });
        assert_eq!(
            modes(midi),
            [("/box/ping".into(), "frame (MIDI/SysEx)".into())],
            "{version}"
        );
    }
}
