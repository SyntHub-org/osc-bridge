//! The OSCQuery namespace announces the arguments a trigger accepts: velocity, note, channel.

use crate::common::device_of;
use osc_bridge::export::{export, Format};
use osc_bridge::runtime::trigger_note_on;
use rosc::{OscMessage, OscType};
use serde_json::Value;

fn kit() -> osd::Device {
    device_of(r#"{
        "device": { "name": "Kit", "osc_prefix": "/kit" },
        "midi_out": { "default_channel": 3 },
        "_sources": [{ "type": "community-re", "url": "https://example.org/kit", "author": "A maker", "license": "CC-BY-4.0" }],
        "cc_params": { "entries": [{ "osc": "/cutoff", "cc": 74 }] },
        "triggers": { "entries": [
            { "osc": "/drum/kick", "sound": "Kick", "channel": 9, "note_range": [36, 36], "note": 36 },
            { "osc": "/drum/tom", "sound": "Tom", "note_range": [41, 47], "note": 45 },
            { "osc": "/drum/single", "sound": "Single", "note_range": [40, 40] },
            { "osc": "/drum/chromatic", "sound": "Chromatic", "channel": 0, "note_range": [12, 59] }
        ]}
    }"#)
}

fn namespace() -> Value {
    let out = export(&kit(), "oscquery".parse::<Format>().unwrap()).unwrap();
    serde_json::from_str(&out.value).unwrap()
}

fn node<'a>(ns: &'a Value, path: &str) -> &'a Value {
    let mut at = ns;
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        at = at["CONTENTS"].get(seg).unwrap_or_else(|| panic!("no node {path}"));
    }
    at
}

/// Every signature a method accepts: its primary one, then its OVERLOADS.
fn signatures(n: &Value) -> Vec<(String, Vec<Value>)> {
    let one = |s: &Value| {
        let ranges = s.get("RANGE").and_then(Value::as_array).cloned().unwrap_or_default();
        (s["TYPE"].as_str().unwrap_or("").to_string(), ranges)
    };
    let mut all = vec![one(n)];
    all.extend(n.get("OVERLOADS").and_then(Value::as_array).into_iter().flatten().map(one));
    all
}

fn shortest(n: &Value) -> (String, Vec<Value>) {
    signatures(n).into_iter().min_by_key(|(t, _)| t.len()).unwrap()
}

fn range(lo: i64, hi: i64) -> Value {
    serde_json::json!({ "MIN": lo, "MAX": hi })
}

#[test]
fn a_trigger_with_its_note_announces_velocity_note_channel_with_their_ranges() {
    let ns = namespace();
    let n = node(&ns, "/kit/drum/tom");
    let (t, r) = signatures(n).into_iter().max_by_key(|(t, _)| t.len()).unwrap();
    assert_eq!(t, "iii");
    assert_eq!(r, vec![range(1, 127), range(41, 47), range(0, 15)]);
}

#[test]
fn a_trigger_with_its_note_accepts_every_shorter_signature_down_to_none() {
    let ns = namespace();
    for path in ["/kit/drum/kick", "/kit/drum/tom"] {
        let mut lens: Vec<usize> = signatures(node(&ns, path)).iter().map(|(t, _)| t.len()).collect();
        lens.sort();
        assert_eq!(lens, vec![0, 1, 2, 3], "{path}");
    }
}

#[test]
fn a_trigger_without_natural_note_requires_velocity_then_note_whatever_its_range() {
    let ns = namespace();
    for (path, lo, hi) in [("/kit/drum/chromatic", 12, 59), ("/kit/drum/single", 40, 40)] {
        let n = node(&ns, path);
        let mut lens: Vec<usize> = signatures(n).iter().map(|(t, _)| t.len()).collect();
        lens.sort();
        assert_eq!(lens, vec![2, 3], "{path}");
        let (t, r) = shortest(n);
        assert_eq!(t, "ii", "{path}");
        assert_eq!(r, vec![range(1, 127), range(lo, hi)], "{path}");
    }
}

#[test]
fn a_fixed_channel_trigger_still_announces_the_optional_channel() {
    let ns = namespace();
    for path in ["/kit/drum/kick", "/kit/drum/chromatic"] {
        let (t, r) = signatures(node(&ns, path)).into_iter().max_by_key(|(t, _)| t.len()).unwrap();
        assert_eq!(t, "iii", "{path}");
        assert_eq!(r.last().unwrap(), &range(0, 15), "{path}");
    }
}

#[test]
fn the_description_says_a_missing_velocity_is_100() {
    let ns = namespace();
    for path in ["/kit/drum/kick", "/kit/drum/chromatic"] {
        let d = node(&ns, path)["DESCRIPTION"].as_str().unwrap();
        assert!(d.contains("100"), "{path}: {d}");
    }
}

#[test]
fn a_call_built_from_the_shortest_announced_signature_plays_the_sound() {
    let ns = namespace();
    let dev = kit();
    for (path, note_lo) in [("/kit/drum/kick", None), ("/kit/drum/tom", None), ("/kit/drum/single", Some(40)), ("/kit/drum/chromatic", Some(12))] {
        let (t, r) = shortest(node(&ns, path));
        let args: Vec<OscType> = r.iter().map(|x| OscType::Int(x["MIN"].as_i64().unwrap() as i32)).collect();
        assert_eq!(args.len(), t.len(), "{path}");
        let msg = OscMessage { addr: path.into(), args };
        let bytes = trigger_note_on(&dev, &msg).unwrap().unwrap_or_else(|e| panic!("{path}: {e}"));
        assert_eq!(bytes[0] & 0xF0, 0x90, "{path}");
        if let Some(lo) = note_lo {
            assert_eq!(bytes[1], lo, "{path}");
        }
    }
}

#[test]
fn every_trigger_has_its_method_and_other_addresses_are_unchanged() {
    let ns = namespace();
    for path in ["/kit/drum/kick", "/kit/drum/tom", "/kit/drum/single", "/kit/drum/chromatic"] {
        assert!(node(&ns, path).get("TYPE").is_some(), "{path}");
    }
    let resolved = osd::Resolved { device: kit(), files: Vec::new(), capabilities: Vec::new(), inherited: Vec::new() };
    let base: Value = serde_json::from_str(&osd_formats::export(&resolved, osd_formats::Format::OscQuery).unwrap().value).unwrap();
    assert_eq!(node(&ns, "/kit/cutoff"), node(&base, "/kit/cutoff"));
}
