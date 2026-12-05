//! `find_presets` through the link filters the shared sounds by licence, as the
//! service's hosted schema does, and no text says they all share one licence.
//!
//! No network: the service is a fake one on a local port (`common`).

// @lit docs/MCP.md

use crate::common::{catalogue, temp, tool_call, ConfigHome, FakeSynthHub};
use serde_json::{json, Value};
use std::path::PathBuf;

fn find_presets() -> Value {
    let linked = osc_bridge::synthub::mcp::linked_tool_schemas();
    linked["tools"].as_array().unwrap().iter().find(|t| t["name"] == "find_presets").unwrap().clone()
}

#[test]
fn find_presets_declares_license_as_the_hosted_schema_does() {
    let schema = find_presets()["inputSchema"].clone();
    assert_eq!(schema["properties"]["license"],
        json!({ "type": "string", "description": "SPDX id, public-domain or NOASSERTION." }), "{schema}");
}

#[test]
fn find_presets_keeps_license_optional_and_refuses_unknown_arguments() {
    let schema = find_presets()["inputSchema"].clone();
    let required = schema["required"].as_array().cloned().unwrap_or_default();
    assert!(!required.contains(&json!("license")), "{schema}");
    assert_eq!(schema["additionalProperties"], json!(false), "{schema}");
}

#[test]
fn the_mcp_guide_no_longer_announces_every_shared_sound_under_one_licence() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/MCP.md");
    let text = std::fs::read_to_string(&path).unwrap();
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(!words.contains("**Shared presets** (CC BY-SA 4.0)"), "docs/MCP.md puts all shared presets under CC BY-SA 4.0");
}

#[test]
fn a_find_presets_call_reaches_the_service_with_its_licence_filter() {
    let _home = ConfigHome::new();
    let dir = temp("preset-licence");
    catalogue(&dir.path().join("server"));
    let server = FakeSynthHub::start(&dir.path().join("server"), None);
    let options = osc_bridge::mcp::McpOptions {
        devices_dir: None,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let asked = [json!({ "license": "CC0-1.0" }), json!({ "license": "NOASSERTION", "kind": "sound" })];
    let input: String = asked.iter().enumerate()
        .map(|(i, args)| format!("{}\n", tool_call(i as u64 + 1, "find_presets", args.clone()))).collect();
    let mut out = Vec::new();
    osc_bridge::synthub::mcp::serve_with_midi(options, &server.base, Some(dir.path().join("cache")), &[], input.as_bytes(), &mut out,
        &crate::common::refusing("preset_licence")).unwrap();
    let expected: Vec<Value> = asked.iter().map(|args| json!({ "name": "find_presets", "arguments": args })).collect();
    assert_eq!(*server.forwarded.lock().unwrap(), expected, "{}", String::from_utf8_lossy(&out));
}
