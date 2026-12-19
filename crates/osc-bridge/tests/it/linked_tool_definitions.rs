//! The tool definitions of a copy linked to the service: the 18 tools the link relays are announced
//! as the service publishes them, read once from its `tools/list`; the fallback is the embedded copy
//! of the service's tool reference, field for field. On both, `share_preset` and `update_preset` also
//! declare the files the link reads on this machine. `take_sound` and `load_preset`, which the link
//! runs itself, keep a definition of their own. A private device's `get_trust` answer, taken from
//! the trust read at startup, holds the service's output schema.
//!
//! No network: the service is a fake one on a local port (`common`).

use crate::common::{catalogue, service_tools, temp, tool_call, ConfigHome, FakeSynthHub};
use osc_bridge::synthub::online::FORWARDED_TOOLS;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// The definitions of the two tools of the link that it runs itself.
const LOCAL: &str = include_str!("../fixtures/linked_local_tools.json");

/// The arguments of files on this machine, as the link declares them on the tools that take them.
const FILE_ARGUMENTS: &str = include_str!("../fixtures/linked_file_arguments.json");

/// The relayed tools whose files on this machine the link reads.
const WITH_FILES: [&str; 2] = ["share_preset", "update_preset"];

fn file_arguments() -> serde_json::Map<String, Value> {
    serde_json::from_str(FILE_ARGUMENTS).unwrap()
}

/// `def` as the link announces it: the file arguments added to the properties of the two tools that
/// take them, nothing else changed.
fn completed(def: &Value) -> Value {
    let mut def = def.clone();
    if WITH_FILES.contains(&def["name"].as_str().unwrap()) {
        let schema = def["inputSchema"].as_object_mut().unwrap();
        let properties = schema.entry("properties").or_insert_with(|| json!({}));
        properties.as_object_mut().unwrap().extend(file_arguments());
    }
    def
}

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

/// What the service publishes for each of the 18 relayed tools: a definition of its own, unlike the
/// embedded copy.
fn service_definitions() -> Vec<Value> {
    FORWARDED_TOOLS.iter().map(|name| json!({
        "name": name,
        "description": format!("The service's {name}."),
        "inputSchema": { "type": "object", "properties": { "device": { "type": "string" } }, "required": ["device"] },
        "outputSchema": { "type": "object", "properties": { "done": { "type": "boolean" } }, "required": ["done"] },
    })).collect()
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

/// The relayed tools that declare `confirm_private` (`private_device_consent`).
const WITH_CONSENT: [&str; 5] = ["find_presets", "follow_author", "set_profile", "take_sound", "load_preset"];

/// `def` without the `confirm_private` the link adds to the tools that name a device.
fn without_consent(def: &Value) -> Value {
    let mut def = def.clone();
    if WITH_CONSENT.contains(&def["name"].as_str().unwrap()) {
        if let Some(properties) = def["inputSchema"]["properties"].as_object_mut() {
            properties.remove("confirm_private");
        }
    }
    def
}

fn compact(def: &Value) -> Value {
    let def = without_consent(def);
    json!({ "description": def["description"], "inputSchema": def["inputSchema"], "outputSchema": def["outputSchema"] })
}

#[test]
fn the_link_announces_each_relayed_tool_as_the_service_publishes_it_plus_its_file_arguments() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_definitions());
    let replies = session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes());
    let announced = defs(&replies[0]);
    for published in service_definitions() {
        let name = published["name"].as_str().unwrap();
        assert_eq!(compact(&announced[name]), compact(&completed(&published)), "{name}");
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

/// Each relayed tool of `announced` is the one of the embedded copy, every field of it and no other
/// than the file arguments of the link and `confirm_private`.
fn assert_relayed_as_in_the_copy(announced: &BTreeMap<String, Value>, case: &str) {
    let copy = service_tools::copy();
    let gaps = service_tools::differences(
        &FORWARDED_TOOLS.iter().map(|n| completed(copy.get(*n).unwrap_or_else(|| panic!("the copy has no {n}")))).collect::<Vec<_>>(),
        &FORWARDED_TOOLS.iter().map(|n| without_consent(announced.get(*n).unwrap_or_else(|| panic!("{case}: {n} is not announced")))).collect::<Vec<_>>(),
    );
    assert!(gaps.is_empty(), "{case} (the second side is what is announced):\n{}", gaps.join("\n"));
}

#[test]
fn offline_each_relayed_tool_is_announced_as_in_the_embedded_copy_plus_the_file_arguments_of_the_link() {
    let _home = ConfigHome::new();
    let dir = temp("linked-tool-definitions");
    let announced = defs(&session(&unreachable_base(), dir.path(), &[], lines(&[list(1)]).as_bytes())[0]);
    assert_relayed_as_in_the_copy(&announced, "the service out of reach");
    assert_relayed_as_in_the_copy(&fallback(), "the fallback the link holds");
}

#[test]
fn a_service_list_that_does_not_read_gives_the_definitions_of_the_embedded_copy() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    let announced = defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0]);
    assert_relayed_as_in_the_copy(&announced, "a service list that does not read");
}

#[test]
fn the_embedded_copy_is_the_whole_tool_reference_of_the_service() {
    let copy = service_tools::copy();
    for name in FORWARDED_TOOLS {
        assert!(copy.contains_key(name), "the copy has no {name}");
    }
    assert!(copy.contains_key("list_devices"), "the copy holds only the relayed tools");
}

#[test]
fn offline_the_two_tools_the_link_runs_itself_keep_their_own_definition() {
    let _home = ConfigHome::new();
    let dir = temp("linked-tool-definitions");
    let announced = defs(&session(&unreachable_base(), dir.path(), &[], lines(&[list(1)]).as_bytes())[0]);
    for kept in service_tools::tools_of(LOCAL) {
        assert_eq!(without_consent(&announced[kept["name"].as_str().unwrap()]), kept);
    }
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
    assert_eq!(announced["submit_fix"], fallback()["submit_fix"]);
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

/// The definitions a linked session announces when the service publishes `published`.
fn announced_when_the_service_publishes(published: Vec<Value>) -> BTreeMap<String, Value> {
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(published);
    defs(&session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes())[0])
}

fn announced_offline() -> BTreeMap<String, Value> {
    let dir = temp("linked-tool-definitions");
    defs(&session(&unreachable_base(), dir.path(), &[], lines(&[list(1)]).as_bytes())[0])
}

/// `def` declares the three file arguments as the link does, each an optional string.
fn assert_declares_the_file_arguments(def: &Value, case: &str) {
    let required = def["inputSchema"]["required"].as_array().cloned().unwrap_or_default();
    for (argument, declared) in file_arguments() {
        assert_eq!(def["inputSchema"]["properties"][&argument], declared, "{case}: {}.{argument}", def["name"]);
        assert!(!required.contains(&json!(argument)), "{case}: {}.{argument} is required", def["name"]);
    }
}

#[test]
fn online_and_offline_the_tools_that_share_a_preset_declare_the_files_of_this_machine() {
    let _home = ConfigHome::new();
    let online = announced_when_the_service_publishes(service_definitions());
    let offline = announced_offline();
    for name in WITH_FILES {
        assert_declares_the_file_arguments(&online[name], "online");
        assert_declares_the_file_arguments(&offline[name], "offline");
        assert_eq!(offline[name]["inputSchema"]["additionalProperties"], json!(false), "{name} offline stays closed");
        assert!(online[name]["inputSchema"].get("additionalProperties").is_none(), "{name}: the service did not close it");
    }
}

#[test]
fn a_closed_schema_of_the_service_stays_closed_with_the_file_arguments_added() {
    let _home = ConfigHome::new();
    let mut published = service_definitions();
    for def in &mut published {
        def["inputSchema"]["additionalProperties"] = json!(false);
    }
    let announced = announced_when_the_service_publishes(published.clone());
    for def in published.iter().filter(|t| WITH_FILES.contains(&t["name"].as_str().unwrap())) {
        let name = def["name"].as_str().unwrap();
        assert_declares_the_file_arguments(&announced[name], "closed");
        assert_eq!(compact(&announced[name]), compact(&completed(def)), "{name}");
    }
}

#[test]
fn a_schema_of_the_service_without_properties_gets_the_file_arguments() {
    let _home = ConfigHome::new();
    let mut published = service_definitions();
    for def in &mut published {
        def["inputSchema"] = json!({ "type": "object" });
    }
    let announced = announced_when_the_service_publishes(published);
    for name in WITH_FILES {
        assert_eq!(announced[name]["inputSchema"], json!({ "type": "object", "properties": file_arguments() }), "{name}");
    }
    assert_eq!(announced["submit_fix"]["inputSchema"], json!({ "type": "object" }));
}

#[test]
fn a_file_argument_the_service_declares_itself_is_announced_as_the_link_declares_it() {
    let _home = ConfigHome::new();
    // Each of the three alone, then all of them.
    for taken in [&["file"][..], &["midi_file"], &["audio_file"], &["file", "midi_file", "audio_file"]] {
        let mut published = service_definitions();
        for def in &mut published {
            for argument in taken {
                def["inputSchema"]["properties"][*argument] = json!({ "type": "object", "description": "The service's own." });
            }
        }
        let announced = announced_when_the_service_publishes(published.clone());
        for def in &published {
            let name = def["name"].as_str().unwrap();
            // `completed` replaces the service's property on the two tools, and leaves the others as published.
            assert_eq!(compact(&announced[name]), compact(&completed(def)), "{name}, the service declaring {taken:?}");
        }
    }
}

#[test]
fn the_schemas_of_the_link_are_those_of_the_copy_completed_as_the_announced_ones() {
    let _home = ConfigHome::new();
    let copy = service_tools::copy();
    let held = fallback();
    let offline = announced_offline();
    let online = announced_when_the_service_publishes(copy.values().cloned().collect());
    for name in WITH_FILES {
        assert_eq!(held[name], completed(&copy[name]), "{name} held by the link");
        assert_eq!(offline[name], held[name], "{name} offline");
        assert_eq!(online[name], held[name], "{name} online, the service publishing the copy");
    }
}

#[test]
fn a_tool_sharing_a_preset_the_service_does_not_list_declares_the_file_arguments() {
    let _home = ConfigHome::new();
    let published: Vec<Value> = service_definitions().into_iter().filter(|t| !WITH_FILES.contains(&t["name"].as_str().unwrap())).collect();
    let announced = announced_when_the_service_publishes(published);
    for name in WITH_FILES {
        assert_declares_the_file_arguments(&announced[name], "not listed by the service");
        assert_eq!(announced[name], completed(&service_tools::copy()[name]), "{name}");
    }
}

/// What a client applying `schema` refuses in `arguments`: the violations of the declared fields, and
/// every argument a closed schema does not declare.
fn refused_by(schema: &Value, arguments: &Value) -> Vec<String> {
    let mut found = violations(schema, arguments, "arguments");
    if schema["additionalProperties"] == json!(false) {
        found.extend(arguments.as_object().unwrap().keys().filter(|k| schema["properties"].get(k.as_str()).is_none())
            .map(|k| format!("arguments.{k}: not declared")));
    }
    found
}

#[test]
fn sharing_a_taken_sound_by_its_file_passes_the_announced_schema_and_sends_its_bytes() {
    let _home = ConfigHome::new();
    let (server, dir) = service();
    *server.tools.lock().unwrap() = Some(service_tools::copy().into_values().collect());
    let syx = dir.path().join("taken.syx");
    std::fs::write(&syx, [0xF0, 0x42, 0x30, 0x01, 0xF7]).unwrap();
    // What take_sound says to give: the device, name, file, librarian and firmware it returned, and own_sound.
    let arguments = json!({ "device": "korg/minilogue", "name": "Warm", "file": syx.display().to_string(),
        "librarian": "KorgMinilogue", "firmware": "2.10", "own_sound": true });
    let cache = dir.path().join("cache");
    let online = defs(&session(&server.base, &cache, &[], lines(&[list(1)]).as_bytes())[0]);
    assert_eq!(refused_by(&online["share_preset"]["inputSchema"], &arguments), Vec::<String>::new(), "online");
    assert_eq!(refused_by(&announced_offline()["share_preset"]["inputSchema"], &arguments), Vec::<String>::new(), "offline");

    let reply = &session(&server.base, &cache, &[], lines(&[tool_call(1, "share_preset", arguments)]).as_bytes())[0];
    assert_ne!(reply["result"]["isError"], json!(true), "{reply}");
    let sent = server.forwarded.lock().unwrap().last().unwrap().clone();
    assert_eq!(sent["arguments"]["hex"], json!("F0 42 30 01 F7"), "{sent}");
    assert!(sent["arguments"].get("file").is_none(), "{sent}");
}

#[test]
fn updating_a_preset_by_its_files_passes_the_announced_schema() {
    let _home = ConfigHome::new();
    let arguments = json!({ "id": "p1", "file": "a.syx", "midi_file": "a.mid", "audio_file": "a.ogg" });
    let online = announced_when_the_service_publishes(service_tools::copy().into_values().collect());
    for (case, announced) in [("online", online), ("offline", announced_offline())] {
        let schema = &announced["update_preset"]["inputSchema"];
        assert_eq!(refused_by(schema, &arguments), Vec::<String>::new(), "{case}");
        assert_eq!(refused_by(schema, &json!({ "id": "p1", "other_file": "x" })), vec!["arguments.other_file: not declared".to_string()], "{case}");
    }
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
    let schema = &service_tools::copy()["get_trust"]["outputSchema"];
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

#[test]
fn every_listed_tool_has_an_input_schema_whatever_the_service_publishes() {
    let _home = ConfigHome::new();
    for given in [None, Some(Value::Null)] {
        let (server, dir) = service();
        let published = FORWARDED_TOOLS.iter().map(|name| {
            let mut def = json!({ "name": name, "description": format!("The service's {name}.") });
            if let Some(schema) = &given { def["inputSchema"] = schema.clone(); }
            def
        }).collect();
        *server.tools.lock().unwrap() = Some(published);
        let replies = session(&server.base, &dir.path().join("cache"), &[], lines(&[list(1)]).as_bytes());
        for (name, def) in defs(&replies[0]) {
            assert!(def["inputSchema"]["type"] == "object", "{name} (published {given:?}): {def}");
        }
    }
}
