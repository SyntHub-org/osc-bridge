//! What a detection says when one device's identity rule is more precise than another's: the
//! more precise one is recognised with its command, and an equality gives none.

use crate::common::{files, temp, D05};
use osc_bridge::capture::{Capture, FORMAT_VERSION};
use osc_bridge::synthub::catalogue::tier_rank;
use serde_json::{json, Value};

const PORT: &str = "USB MIDI Interface";
const REPLY: [u8; 17] = [
    0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x7F, 0x7F, 0x02, 0x00, 0x05, 0x52, 0x01, 0x00, 0x00, 0x00,
    0xF7,
];
const HEAD: &str = r#"240,126,{"device_id":true},6,2,0,127,127,2,0,5"#;

/// The one device a capture of the reply shows, among the cards `(file, reply rule, more)`.
fn detected(cards: &[(&str, String, &str)]) -> Value {
    let root = temp("precision");
    for (file, reply, more) in cards {
        let slug = file.replace('.', "-");
        let text = format!(
            r#"{{"$schema":"{D05}","device":{{"name":"Box {slug}","vendor":"Acme","osc_prefix":"/{slug}"}},"identity":{{"reply":[{reply}]{more}}}}}"#
        );
        files(root.path(), &[(&format!("acme/{file}.json"), &text)]);
    }
    let capture = Capture::parse(
        &json!({
            "format_version": FORMAT_VERSION, "outputs": [PORT], "inputs": [PORT],
            "cards": "", "usbids": [], "clients": "", "requests": [],
            "received": [{ "port": PORT, "bytes": REPLY, "ms": 5 }],
        })
        .to_string(),
    )
    .unwrap();
    let mut devices = osc_bridge::mcp::detect_capture(root.path(), &capture, tier_rank).unwrap();
    assert_eq!(devices.len(), 1, "{devices:#?}");
    devices.remove(0)
}

fn recognised(device: &Value) -> Vec<&str> {
    let mut out: Vec<&str> = device["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("no candidates: {device}"))
        .iter()
        .filter(|c| {
            c["proofs"]
                .as_array()
                .is_some_and(|p| p.iter().any(|p| p["kind"] == "identity reply"))
        })
        .filter_map(|c| c["device"].as_str())
        .collect();
    out.sort_unstable();
    out
}

#[test]
fn the_more_precise_device_is_alone_recognised_and_its_run_command_is_proposed() {
    let device = detected(&[("a", HEAD.into(), ""), ("b", format!("{HEAD},82"), "")]);
    assert_eq!(recognised(&device), ["acme/b"], "{device:#}");
    assert!(
        device["run_command"]
            .as_str()
            .is_some_and(|c| c.contains("b.json")),
        "{device:#}"
    );
}

#[test]
fn a_firmware_card_that_fixes_the_version_leaves_two_devices_tied_without_a_run_command() {
    let device = detected(&[
        ("a", HEAD.into(), ""),
        ("b", HEAD.into(), ""),
        ("b.fw", format!(r#"{HEAD},"any",1,0,0,0"#), ""),
    ]);
    assert_eq!(
        recognised(&device),
        ["acme/a", "acme/b", "acme/b.fw"],
        "{device:#}"
    );
    assert!(device["run_command"].is_null(), "{device:#}");
}

#[test]
fn a_firmware_card_that_verifies_a_text_leaves_two_devices_recognised_without_a_run_command() {
    let device = detected(&[
        ("a", HEAD.into(), ""),
        ("a.fw", HEAD.into(), r#","reply_text":"R""#),
        ("b", format!("{HEAD},82"), ""),
    ]);
    assert_eq!(
        recognised(&device),
        ["acme/a", "acme/a.fw", "acme/b"],
        "{device:#}"
    );
    assert!(device["run_command"].is_null(), "{device:#}");
}
