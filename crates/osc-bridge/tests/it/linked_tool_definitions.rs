//! The tool definitions of a copy linked to the service: the 18 tools the link relays are announced
//! as the service publishes them, read once from its `tools/list`; the copy's own definitions are
//! the fallback, equal to the service's reference for `get_trust`, `submit_fix` and
//! `get_contribution`. A private device's `get_trust` answer, taken from the trust read at startup, holds the service's
//! output schema.
//!
//! No network: the service is a fake one on a local port (`common`).

use crate::common::{catalogue, temp, tool_call, ConfigHome, FakeSynthHub};
use osc_bridge::synthub::online::FORWARDED_TOOLS;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The service's reference definitions of `get_trust`, `submit_fix` and `get_contribution`.
const REFERENCE: &str = include_str!("../fixtures/service_tools.json");

fn options() -> osc_bridge::mcp::McpOptions {
    osc_bridge::mcp::McpOptions {
        devices_dir: None,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    }
}

fn session(base: &str, cache: &std::path::Path, private: &[&str], input: impl std::io::BufRead) -> Vec<Value> {
    let mut out = Vec::new();
    let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
    osc_bridge::synthub::mcp::serve_with_midi(options(), base, Some(cache.to_path_buf()), &private, input, &mut out,
        &crate::common::refusing("linked_tool_definitions")).unwrap();
    String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn lines(requests: &[Value]) -> String {
    requests.iter().map(|r| format!("{r}\n")).collect()
}

fn list(id: u64) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" })
}

fn defs(reply: &Value) -> BTreeMap<String, Value> {
    reply["result"]["tools"].as_array().unwrap_or_else(|| panic!("no tools in {reply}")).iter()
        .map(|t| (t["name"].as_str().unwrap().to_string(), t.clone())).collect()
}

fn reference() -> BTreeMap<String, Value> {
    let doc: Value = serde_json::from_str(REFERENCE).unwrap();
    doc["tools"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap().to_string(), t.clone())).collect()
}

/// What the service publishes for each of the 18 relayed tools: its reference for three of them, a
/// definition of its own for the others.
fn service_definitions() -> Vec<Value> {
    let reference = reference();
    FORWARDED_TOOLS.iter().map(|name| reference.get(*name).cloned().unwrap_or_else(|| json!({
        "name": name,
        "description": format!("The service's {name}."),
        "inputSchema": { "type": "object", "properties": { "marker": { "type": "string" } }, "required": [] },
        "outputSchema": { "type": "object", "properties": { "done": { "type": "boolean" } }, "required": ["done"] },
    }))).collect()
}

/// The copy's own definitions, the fallback.
fn fallback() -> BTreeMap<String, Value> {
    osc_bridge::synthub::mcp::linked_tool_schemas()["tools"].as_array().unwrap().iter()
        .map(|t| (t["name"].as_str().unwrap().to_string(), t.clone())).collect()
}

fn service() -> (FakeSynthHub, tempfile::TempDir) {
    let dir = temp("linked-tool-definitions");
    catalogue(&dir.path().join("server"));
    (FakeSynthHub::start(&dir.path().join("server"), None), dir)
}

/// A base address nothing listens on.
fn unreachable_base() -> String {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", free.local_addr().unwrap())
}

fn compact(def: &Value) -> Value {
    json!({ "description": def["description"], "inputSchema": def["inputSchema"], "outputSchema": def["outputSchema"] })
}

#[test]
fn the_link_announces_each_relayed_tool_as_the_service_publishes_it() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_definitions());
    let replies = session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes());
    let announced = defs(&replies[0]);
    for published in service_definitions() {
        let name = published["name"].as_str().unwrap();
        assert_eq!(compact(&announced[name]), compact(&published), "{name}");
    }
}

#[test]
fn the_link_announces_the_trust_and_fix_tools_with_the_services_reference() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_definitions());
    let announced = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    assert_eq!(announced["get_trust"], reference()["get_trust"], "get_trust is announced field for field as the service publishes it");
    assert_eq!(announced["submit_fix"]["inputSchema"]["required"], json!(["device"]));
    assert!(announced["submit_fix"]["description"].as_str().unwrap().contains("3 signed-in people"));
    assert_eq!(announced["get_contribution"]["description"], json!("Where one of your contributions stands, and why."));
    assert_eq!(announced["submit_fix"]["inputSchema"]["properties"]["sheet"]["description"], json!("Corrected .json, or part."));
    for name in ["submit_fix", "get_contribution"] {
        assert_eq!(announced[name], reference()[name], "{name} is announced field for field as the service publishes it");
    }
}

#[test]
fn a_tool_the_service_publishes_beyond_the_relayed_ones_is_not_added() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    let mut published = service_definitions();
    published.push(json!({ "name": "service_only_tool", "description": "Not relayed.", "inputSchema": { "type": "object" } }));
    *server.tools.lock().unwrap() = Some(published);
    let linked = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    assert!(!linked.contains_key("service_only_tool"));
    let offline = defs(&session(&unreachable_base(), &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    assert_eq!(linked.keys().collect::<Vec<_>>(), offline.keys().collect::<Vec<_>>());
}

#[test]
fn a_relayed_tool_the_service_does_not_list_keeps_the_definition_of_the_copy() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    let published: Vec<Value> = service_definitions().into_iter().filter(|t| t["name"] != "report_result" && t["name"] != "get_preset").collect();
    *server.tools.lock().unwrap() = Some(published);
    let announced = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    for kept in ["report_result", "get_preset"] {
        assert_eq!(announced[kept], fallback()[kept], "{kept}");
    }
    assert_eq!(announced["follow_author"]["description"], json!("The service's follow_author."));
}

#[test]
fn the_tools_of_the_copy_other_than_the_relayed_ones_keep_their_local_definition() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_definitions());
    let announced = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    for kept in ["take_sound", "load_preset"] {
        assert_eq!(announced[kept], fallback()[kept], "{kept}");
    }
    assert_eq!(announced["list_routes"], osc_bridge::mcp::local_tool_schemas()["tools"].as_array().unwrap().iter()
        .find(|t| t["name"] == "list_routes").unwrap().clone());
}

#[test]
fn an_unreachable_service_still_gets_a_tool_list_with_the_reference_definitions() {
    let _home = ConfigHome::new();
    let dir = temp("linked-tool-definitions");
    let announced = defs(&session(&unreachable_base(), dir.path(), &[], lines(&[list(1)]).as_bytes())[0]);
    for (name, published) in reference() {
        assert_eq!(compact(&announced[&name]), compact(&published), "{name}");
    }
    assert_eq!(announced["submit_fix"]["inputSchema"]["required"], json!(["device"]));
    for field in ["device", "sheet", "base", "firmware", "note", "sources", "user_id"] {
        assert!(announced["submit_fix"]["inputSchema"]["properties"].get(field).is_some(), "submit_fix takes {field}");
    }
    assert_eq!(announced.len(), defs(&session(&unreachable_base(), dir.path(), &[], lines(&[list(1)]).as_bytes())[0]).len());
}

#[test]
fn a_service_list_that_does_not_read_gives_the_reference_definitions() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    let announced = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    for (name, published) in reference() {
        assert_eq!(compact(&announced[&name]), compact(&published), "{name}");
    }
}

#[test]
fn offline_the_trust_tool_is_defined_field_for_field_as_the_service_publishes_it() {
    let _home = ConfigHome::new();
    let dir = temp("linked-tool-definitions");
    assert_eq!(fallback()["get_trust"], reference()["get_trust"], "the definition the copy holds");
    let offline = defs(&session(&unreachable_base(), dir.path(), &[], lines(&[list(1)]).as_bytes())[0]);
    assert_eq!(offline["get_trust"], reference()["get_trust"], "the service out of reach");
    let (server, dir) = service();
    let unread = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    assert_eq!(unread["get_trust"], reference()["get_trust"], "a service list that does not read");
}

#[test]
fn no_description_of_the_copy_speaks_of_a_merge_job_or_a_pull_request() {
    let _home = ConfigHome::new();
    let dir = temp("linked-tool-definitions");
    let announced = defs(&session(&unreachable_base(), dir.path(), &[], lines(&[list(1)]).as_bytes())[0]);
    for (name, def) in &announced {
        let text = def["description"].as_str().unwrap().to_lowercase();
        for banned in ["merge job", "pull request", "merged"] {
            assert!(!text.contains(banned), "{name} says '{banned}': {text}");
        }
    }
}

#[test]
fn the_service_list_is_read_once_per_session_and_not_for_initialize() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_definitions());
    session(&server.base, &dir.path().join("cache"), &[], lines(&[crate::common::initialize()]).as_bytes());
    assert_eq!(*server.list_requests.lock().unwrap(), 0, "initialize reads no list");
    let replies = session(&server.base, &dir.path().join("cache"), &[], lines(&[crate::common::initialize(), list(1), list(2), list(3)]).as_bytes());
    assert_eq!(*server.list_requests.lock().unwrap(), 1, "one read for three lists");
    assert_eq!(replies[1]["result"], replies[3]["result"]);
}

#[test]
fn a_slow_service_does_not_hold_the_tool_list_beyond_a_bounded_wait() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_definitions());
    *server.list_delay_ms.lock().unwrap() = 6000;
    let announced = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    assert_eq!(announced["follow_author"], fallback()["follow_author"], "the fallback is served, not the late list");
    assert_eq!(compact(&announced["submit_fix"]), compact(&reference()["submit_fix"]));
}

#[test]
fn a_fix_made_to_the_announced_schema_is_accepted_by_the_service() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_definitions());
    let cache = dir.path().join("cache");
    let announced = defs(&session(&server.base, &cache, &[], lines(&[list(1)]).as_bytes())[0])["submit_fix"].clone();
    let sample = |kind: &str| match kind { "object" => json!({ "device": { "name": "Box" } }), "array" => json!(["manual p. 3"]), _ => json!("x") };
    let mut args = serde_json::Map::new();
    for field in announced["inputSchema"]["required"].as_array().unwrap() {
        let field = field.as_str().unwrap();
        args.insert(field.into(), sample(announced["inputSchema"]["properties"][field]["type"].as_str().unwrap()));
    }
    args.insert("device".into(), json!("acme/box"));
    let reply = &session(&server.base, &cache, &[], lines(&[tool_call(1, "submit_fix", Value::Object(args.clone()))]).as_bytes())[0];
    assert_ne!(reply["result"]["isError"], json!(true), "{reply}");
    let sent = server.forwarded.lock().unwrap().clone();
    assert_eq!(sent.last().unwrap()["name"], json!("submit_fix"));
    assert_eq!(sent.last().unwrap()["arguments"], Value::Object(args));
}

/// Whether `value` holds what `schema` asks: its type, its required fields, the types of its fields.
fn violations(schema: &Value, value: &Value, at: &str) -> Vec<String> {
    let mut found = Vec::new();
    let kind = schema["type"].as_str();
    let ok = match kind {
        Some("object") => value.is_object(), Some("array") => value.is_array(), Some("string") => value.is_string(),
        Some("boolean") => value.is_boolean(), Some("integer") => value.is_i64() || value.is_u64(), _ => true,
    };
    if !ok { found.push(format!("{at}: not a {kind:?}: {value}")); return found; }
    for field in schema["required"].as_array().into_iter().flatten() {
        let field = field.as_str().unwrap();
        if value.get(field).is_none() { found.push(format!("{at}: missing {field}")); }
    }
    for (field, sub) in schema["properties"].as_object().into_iter().flatten() {
        if let Some(v) = value.get(field) { found.extend(violations(sub, v, &format!("{at}.{field}"))); }
    }
    found
}

/// A session where `get_trust` is asked once the copy has read the trust from the service.
struct AfterTrust<'a> { server: &'a FakeSynthHub, data: std::io::Cursor<Vec<u8>>, waited: bool }

impl std::io::Read for AfterTrust<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if !self.waited {
            self.waited = true;
            for _ in 0..200 {
                if self.server.requests.lock().unwrap().iter().any(|s| s.url == "/v1/trust") { break; }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        self.data.read(buf)
    }
}

/// The reply to `get_trust` on `device`, kept private by `private`, once the copy has read `trust`
/// from the service; `cached` puts the driver `acme/box` in the copy's cache beforehand. The service
/// is asked nothing about the device, and the answer holds the service's output schema.
fn private_trust_of(device: &str, private: &str, cached: bool, trust: Value) -> Value {
    let (server, dir) = service();
    let cache = dir.path().join("cache");
    if cached { catalogue(&cache); }
    *server.trust.lock().unwrap() = trust;
    let input = AfterTrust { server: &server, data: std::io::Cursor::new(lines(&[tool_call(1, "get_trust", json!({ "device": device }))]).into_bytes()), waited: false };
    let replies = session(&server.base, &cache, &[private], std::io::BufReader::new(input));
    let asked: Vec<String> = server.requests.lock().unwrap().iter().map(|s| s.url.clone())
        .filter(|url| url.ends_with("/mcp") || url.contains("box")).collect();
    assert_eq!(asked, Vec::<String>::new(), "the service is asked nothing about the device");
    let reply = replies[0].clone();
    let schema = &reference()["get_trust"]["outputSchema"];
    assert_eq!(violations(schema, &reply["result"]["structuredContent"], "get_trust"), Vec::<String>::new(), "{reply}");
    reply
}

fn private_trust(trust: Value) -> Value {
    private_trust_of("acme/box", "acme/box", false, trust)
}

fn box_addresses() -> Value {
    json!({ "/box/cutoff": { "status": "usage-verified", "firmware": { "1.2": "usage-verified" } },
            "/box/resonance": { "status": "unconfirmed" } })
}

fn structured(reply: &Value) -> &Value {
    &reply["result"]["structuredContent"]
}

#[test]
fn the_trust_of_a_private_device_gives_the_addresses_object_read_at_startup() {
    let _home = ConfigHome::new();
    let reply = private_trust(json!({ "devices": {
        "acme/box": { "status": "usage-verified", "addresses": box_addresses(), "overall": "usage-verified" },
        "acme/other": { "status": "unconfirmed", "addresses": { "/other/level": {} } } } }));
    assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "usage-verified", "addresses": box_addresses() }));
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("private") && text.contains("nothing asked of the server"), "{text}");
}

#[test]
fn a_private_vendor_gets_the_trust_of_its_device_from_what_was_read_at_startup() {
    let _home = ConfigHome::new();
    let reply = private_trust_of("acme/box", "acme/*", false,
        json!({ "devices": { "acme/box": { "status": "confirmed", "addresses": box_addresses() } } }));
    assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": box_addresses() }));
}

#[test]
fn a_private_short_name_reads_the_trust_under_the_id_of_the_cached_driver() {
    let _home = ConfigHome::new();
    let reply = private_trust_of("box", "box", true,
        json!({ "devices": { "acme/box": { "status": "confirmed", "addresses": box_addresses() } } }));
    assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": box_addresses() }));
}

#[test]
fn a_device_private_by_its_id_and_asked_by_its_short_name_is_not_asked_of_the_service() {
    let _home = ConfigHome::new();
    let reply = private_trust_of("box", "acme/box", true,
        json!({ "devices": { "acme/box": { "status": "confirmed", "addresses": box_addresses() } } }));
    assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": box_addresses() }));
}

#[test]
fn a_private_short_name_no_cached_driver_carries_is_unreported_with_no_address() {
    let _home = ConfigHome::new();
    let reply = private_trust_of("box", "box", false,
        json!({ "devices": { "acme/box": { "status": "confirmed", "addresses": box_addresses(), "needs_firmware": true } } }));
    assert_eq!(*structured(&reply), json!({ "device": "box", "status": "unreported", "addresses": {} }));
}

#[test]
fn the_trust_of_a_private_device_never_read_is_unreported_with_no_address() {
    let _home = ConfigHome::new();
    let reply = private_trust(json!({ "devices": { "acme/other": { "status": "confirmed", "addresses": box_addresses() } } }));
    assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "unreported", "addresses": {} }));
}

#[test]
fn a_private_trust_entry_without_an_addresses_object_gives_an_empty_one() {
    let _home = ConfigHome::new();
    let reply = private_trust(json!({ "devices": { "acme/box": { "status": "confirmed" } } }));
    assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": {} }));
    for read in [json!([{ "address": "/box/cutoff" }]), json!([]), json!("/box/cutoff"), json!(3), json!(true), Value::Null] {
        let reply = private_trust(json!({ "devices": { "acme/box": { "status": "confirmed", "addresses": read } } }));
        assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": {} }), "read {read}");
    }
}

#[test]
fn the_trust_of_a_private_device_carries_needs_firmware_facts_and_source_tier_unchanged() {
    let _home = ConfigHome::new();
    let facts = json!([{ "role": "cutoff", "state": "usage-verified", "extra": { "n": 2 } }, { "state": "no-such-state" }]);
    for needs_firmware in [true, false] {
        let reply = private_trust(json!({ "devices": { "acme/box": { "status": "confirmed", "addresses": box_addresses(),
            "needs_firmware": needs_firmware, "facts": facts, "source_tier": "vendor-doc", "reports": 4 } } }));
        assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": box_addresses(),
            "needs_firmware": needs_firmware, "facts": facts, "source_tier": "vendor-doc" }));
    }
    // Each is carried on its own.
    for (field, value) in [("needs_firmware", json!(true)), ("facts", json!([])), ("source_tier", json!("contributed"))] {
        let reply = private_trust(json!({ "devices": { "acme/box": { "status": "confirmed", field: value } } }));
        assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": {}, field: value }), "{field}");
    }
}

#[test]
fn a_private_trust_field_of_another_type_is_left_out() {
    let _home = ConfigHome::new();
    for (field, value) in [("needs_firmware", json!("yes")), ("needs_firmware", json!(1)), ("needs_firmware", Value::Null),
                           ("facts", json!({ "role": "cutoff" })), ("facts", json!("none")), ("facts", Value::Null),
                           ("source_tier", json!(2)), ("source_tier", json!(["vendor-doc"])), ("source_tier", Value::Null)] {
        let reply = private_trust(json!({ "devices": { "acme/box": { "status": "confirmed", field: value } } }));
        assert_eq!(*structured(&reply), json!({ "device": "acme/box", "status": "confirmed", "addresses": {} }), "{field}: {value}");
    }
}
