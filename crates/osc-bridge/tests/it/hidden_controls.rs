//! Two entries of `cc_params` at one OSC address: the last one answers the address and hides the
//! others. `set_by_role` plays the role asked for only when what answers its address is the same
//! setting (same ways the engine can send, same effective channel, scale and `transform`), else
//! it sends nothing and says so; loading the sheet warns of the hidden settings. The bridge is the
//! UDP stand-in of `roles`.

use crate::common::{files, temp};
use crate::control_ways::{loaded, sent};
use crate::not_played::load_warnings;
use crate::roles::{call, is_error, one_int, text, FakeBridge};
use serde_json::{json, Value};

/// A 0.8 sheet at `/box` whose `cc_params` table states no channel.
fn sheet(entries: Vec<Value>) -> Value {
    let lua = entries.iter().any(|e| e.get("transform").is_some());
    let mut d = json!({
        "$schema": "https://w3id.org/osd/0.8/device.schema.json", "role_vocabulary": "1",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "contexts": { "mode": { "values": [{ "id": "single" }, { "id": "multi" }] } },
        "cc_params": { "entries": entries }
    });
    if lua {
        d["capabilities"] = json!(["lua"]);
    }
    d
}

/// The entry at `osc` with the role `filter/<setting>`, its other keys being those of `keys`.
fn entry(osc: &str, setting: &str, keys: &Value) -> Value {
    let mut e = json!({ "osc": osc,
        "role": { "parts": [{ "part": "filter" }], "setting": setting } });
    for (k, v) in keys.as_object().unwrap() {
        e[k] = v.clone();
    }
    e
}

/// `filter/cutoff` then `filter/resonance`, both at `/a`: the resonance answers the address. It
/// states the channel 0 where the cutoff states none, the same effective channel by two texts.
fn shared(hidden: &Value, answering: &Value) -> Value {
    let mut answering = answering.clone();
    if answering.get("channel").is_none() {
        answering["channel"] = json!(0);
    }
    sheet(vec![
        entry("/a", "cutoff", hidden),
        entry("/a", "resonance", &answering),
    ])
}

/// What `set_by_role` answers and what the bridge received.
fn set(document: &Value, setting: &str, value: f64) -> (Value, FakeBridge) {
    let root = temp("hidden");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    let bridge = FakeBridge::start(&[]);
    let r = call(
        &root,
        bridge.addr,
        "set_by_role",
        json!({ "device": "acme/box", "role": format!("filter/{setting}"), "value": value }),
    );
    (r, bridge)
}

#[track_caller]
fn refused_as_hidden(document: &Value, value: f64, case: &str) {
    let (r, bridge) = set(document, "cutoff", value);
    assert!(is_error(&r), "{case}: {r}");
    let said = text(&r);
    for part in ["filter/cutoff", "/box/a", "another"] {
        assert!(said.contains(part), "{case}: {part}: {said}");
    }
    let received = bridge.received_packets();
    assert!(received.is_empty(), "{case}: {received:?}");
}

fn cc(number: u8) -> Value {
    json!({ "ctrlType": "cc", "ctrlIndex": [number] })
}

fn nrpn(number: u8, bits: Value) -> Value {
    json!({ "ctrlType": "nrpn", "ctrlIndex": [1, number], "value_bits": bits })
}

/// `way` with the key `key`.
fn with(mut way: Value, key: &str, value: Value) -> Value {
    way[key] = value;
    way
}

fn ways(list: Vec<Value>) -> Value {
    json!({ "ways": list })
}

#[test]
fn set_by_role_of_a_control_hidden_by_another_message_channel_or_scale_sends_nothing_and_says_so() {
    let plain = ways(vec![cc(74)]);
    let sliced = |n: u8, high: i64| with(cc(n), "slice", json!([0, high]));
    let ranged =
        |range: Value| json!({ "scale": [0, 127], "ways": [with(cc(74), "range", range)] });
    let fourteen = |bits: u8| ways(vec![with(nrpn(2, json!(bits)), "range", json!([0, 127]))]);
    let narrow = |way: Value| ways(vec![with(way, "range", json!([0, 63]))]);
    let block = |high: u8| {
        ways(vec![with(
            nrpn(2, json!(14)),
            "nrpn_lsb_range",
            json!([0, high]),
        )])
    };
    let cases = [
        ("number", plain.clone(), ways(vec![cc(75)])),
        (
            "kind",
            plain.clone(),
            ways(vec![json!({ "ctrlType": "chPress" })]),
        ),
        (
            "channel",
            json!({ "channel": 1, "ways": [cc(74)] }),
            plain.clone(),
        ),
        (
            "scale",
            json!({ "scale": [-64, 63], "ways": [cc(74)] }),
            plain.clone(),
        ),
        ("range", ranged(json!([0, 100])), ranged(json!([0, 127]))),
        ("width", fourteen(7), fourteen(14)),
        (
            "sign_mode",
            narrow(with(
                nrpn(2, json!(14)),
                "sign_mode",
                json!("twos_complement"),
            )),
            narrow(nrpn(2, json!(14))),
        ),
        ("nrpn_lsb_range", block(3), block(7)),
        (
            "transform",
            json!({ "transform": "return x", "ways": [cc(74)] }),
            plain.clone(),
        ),
        (
            "slice",
            ways(vec![sliced(74, 63), cc(75)]),
            ways(vec![sliced(74, 100), cc(75)]),
        ),
        (
            "way after a slice",
            ways(vec![sliced(74, 63), cc(76)]),
            ways(vec![sliced(74, 63), cc(77)]),
        ),
        (
            "order of the ways",
            ways(vec![sliced(74, 63), sliced(75, 127)]),
            ways(vec![sliced(75, 127), sliced(74, 63)]),
        ),
    ];
    for (case, hidden, answering) in &cases {
        refused_as_hidden(&shared(hidden, answering), 0.6, case);
    }
}

#[test]
fn set_by_role_refuses_a_hidden_control_whatever_the_value_asked() {
    let first = with(cc(74), "slice", json!([0, 63]));
    let document = shared(
        &ways(vec![first.clone(), cc(76)]),
        &ways(vec![first, cc(77)]),
    );
    for value in [0.0, 0.2, 1.0] {
        refused_as_hidden(&document, value, &value.to_string());
    }
}

#[test]
fn set_by_role_refuses_a_hidden_control_when_one_address_is_written_with_the_device_prefix() {
    for (hidden, answering) in [("/a", "/box/a"), ("/box/a", "/a")] {
        let document = sheet(vec![
            entry(hidden, "cutoff", &ways(vec![cc(74)])),
            entry(answering, "resonance", &ways(vec![cc(75)])),
        ]);
        refused_as_hidden(&document, 0.6, hidden);
    }
}

#[test]
fn set_by_role_of_the_control_that_answers_a_shared_address_sends_it_as_before() {
    let document = shared(
        &ways(vec![cc(74)]),
        &json!({ "scale": [-64, 63], "ways": [cc(75)] }),
    );
    let (r, bridge) = set(&document, "resonance", 1.0);
    assert!(!is_error(&r), "{r}");
    assert_eq!(one_int(&bridge.received(), "/box/a"), 63);
}

#[test]
fn set_by_role_of_a_twin_of_the_control_that_answers_its_address_sends_it() {
    // Each control states the scale, so that 0.6 is 76 whatever its ways.
    let of = |list: Vec<Value>| json!({ "scale": [0, 127], "ways": list });
    let plain = of(vec![cc(74)]);
    let aside = |way: Value| of(vec![way, cc(74)]);
    let outside = |n: u8| with(cc(n), "in", json!({ "mode": "multi" }));
    let deaf = |n: u8| with(cc(n), "recognize", json!("none"));
    let swapped = |n: u8| with(nrpn(n, json!(14)), "byte_order", json!("lsb_first"));
    let cases = [
        ("same description", plain.clone(), plain.clone()),
        (
            "texts and ranking",
            json!({ "scale": [0, 127], "ways": [cc(74)], "title": "Cutoff", "priority": 1,
                "notes": "a" }),
            json!({ "scale": [0, 127], "ways": [cc(74)], "title": "Resonance", "priority": 3,
                "notes": "b" }),
        ),
        (
            "a way after the first without slice",
            of(vec![cc(74), cc(76)]),
            of(vec![cc(74), cc(77)]),
        ),
        ("recognize none", aside(deaf(76)), aside(deaf(77))),
        ("in", aside(outside(76)), aside(outside(77))),
        ("byte_order", aside(swapped(2)), aside(swapped(3))),
        (
            "unknown width",
            aside(nrpn(2, json!("unknown"))),
            aside(nrpn(3, json!("unknown"))),
        ),
    ];
    for (case, hidden, answering) in &cases {
        let (r, bridge) = set(&shared(hidden, answering), "cutoff", 0.6);
        assert!(!is_error(&r), "{case}: {r}");
        assert_eq!(one_int(&bridge.received(), "/box/a"), 76, "{case}");
    }
}

#[test]
fn set_by_role_of_a_twin_snaps_the_value_to_the_steps_of_the_role_asked() {
    let document = shared(
        &json!({ "step_count": 5, "ways": [cc(74)] }),
        &ways(vec![cc(74)]),
    );
    for (setting, raw) in [("cutoff", 64), ("resonance", 76)] {
        let (r, bridge) = set(&document, setting, 0.6);
        assert!(!is_error(&r), "{setting}: {r}");
        assert_eq!(one_int(&bridge.received(), "/box/a"), raw, "{setting}");
    }
}

#[test]
fn an_address_shared_by_two_controls_is_played_by_the_last_one_with_its_own_bytes() {
    let document = sheet(vec![
        entry("/a", "cutoff", &ways(vec![cc(74)])),
        entry(
            "/box/a",
            "resonance",
            &json!({ "channel": 2, "ways": [cc(75)] }),
        ),
    ]);
    assert_eq!(sent(&loaded(document), "/box/a", &[5]), [vec![0xB2, 75, 5]]);
}

#[test]
fn loading_a_sheet_warns_once_of_the_number_of_hidden_controls_and_one_shared_address() {
    let plain = ways(vec![cc(74)]);
    // Two hidden at `/a`, one of them a twin; two at `/b`, written with and without the prefix.
    let document = sheet(vec![
        entry("/a", "cutoff", &plain),
        entry(
            "/a",
            "resonance",
            &json!({ "channel": 0, "ways": [cc(74)] }),
        ),
        json!({ "osc": "/a", "ways": [cc(20)] }),
        json!({ "osc": "/b", "ways": [cc(21)] }),
        json!({ "osc": "/box/b", "ways": [cc(22)] }),
        json!({ "osc": "/b", "ways": [cc(23)] }),
        json!({ "osc": "/c", "ways": [cc(24)] }),
    ]);
    for lines in load_warnings(&document) {
        assert_eq!(lines.len(), 1, "{lines:#?}");
        let line = &lines[0];
        assert!(
            line.split(|c: char| !c.is_ascii_digit()).any(|n| n == "4"),
            "{line}"
        );
        assert!(line.contains("/box/a") || line.contains("/box/b"), "{line}");
    }
}

#[test]
fn loading_a_sheet_without_two_controls_at_one_address_warns_of_nothing() {
    let mut command_under_a_control = sheet(vec![entry("/a", "cutoff", &ways(vec![cc(74)]))]);
    command_under_a_control["sysex"] = json!({ "header": [240, 125] });
    command_under_a_control["commands"] = json!([{ "osc": "/a", "frame": [240, 125, 1, 247] }]);
    let distinct = sheet(vec![
        entry("/a", "cutoff", &ways(vec![cc(74)])),
        entry("/b", "resonance", &ways(vec![cc(75)])),
    ]);
    for document in [distinct, command_under_a_control] {
        for lines in load_warnings(&document) {
            assert!(lines.is_empty(), "{lines:#?}");
        }
    }
}
