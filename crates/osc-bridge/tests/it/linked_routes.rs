//! `list_routes` through the link: for a driver of the service whose four route lists are empty, a
//! linked copy gives the answer of the hosted server when it carries a note; in every other case it
//! gives the local answer, and the cases a copy keeps to itself send no `list_routes` call.
//!
//! No network: the service is a fake one on a local port (`common`).

use std::path::{Path, PathBuf};

use crate::common::{device05, files, refusing, temp, tool_call, ConfigHome, FakeSynthHub, D05};
use osc_bridge::mcp::McpOptions;
use serde_json::{json, Value};

const D07: &str = "https://w3id.org/osd/0.7/device.schema.json";
/// An address no server listens on.
const NOBODY: &str = "http://127.0.0.1:9";
const NOTE: &str = "This device has no settings in the catalogue yet: read its MIDI chart and give them with submit_driver.";

fn options(devices_dir: Option<PathBuf>) -> McpOptions {
    McpOptions {
        devices_dir,
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    }
}

fn input(calls: &[(&str, Value)]) -> String {
    calls.iter().enumerate().map(|(n, (tool, args))| format!("{}\n", tool_call(n as u64 + 1, tool, args.clone()))).collect()
}

fn results(out: Vec<u8>) -> Vec<Value> {
    String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["result"].clone()).collect()
}

/// The results of one session linked to the server at `base`.
fn linked(devices_dir: Option<PathBuf>, base: &str, cache: &Path, private: &[&str], calls: &[(&str, Value)]) -> Vec<Value> {
    let _home = ConfigHome::new();
    let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
    let mut out = Vec::new();
    osc_bridge::synthub::mcp::serve_with_midi(options(devices_dir), base, Some(cache.to_path_buf()), &private,
        input(calls).as_bytes(), &mut out, &refusing("linked_routes")).unwrap();
    results(out)
}

/// What an unlinked copy answers to `list_routes` of `device` on the drivers under `root`.
fn local(root: &Path, device: &str) -> Value {
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(options(Some(root.to_path_buf())), input(&[routes_of(device)]).as_bytes(), &mut out,
        &refusing("linked_routes")).unwrap();
    results(out).remove(0)
}

fn routes_of(device: &str) -> (&'static str, Value) {
    ("list_routes", json!({ "device": device }))
}

/// A service that keeps the one driver `acme/box`, written `driver`, and an empty cache.
struct Rig {
    dir: tempfile::TempDir,
    server: FakeSynthHub,
}

impl Rig {
    fn new(driver: &str) -> Self {
        let dir = temp("linked-routes");
        files(&dir.path().join("server"), &[("acme/box.json", driver)]);
        let server = FakeSynthHub::start(&dir.path().join("server"), None);
        Self { dir, server }
    }

    fn cache(&self) -> PathBuf {
        self.dir.path().join("cache")
    }

    fn drivers(&self) -> PathBuf {
        self.dir.path().join("server")
    }

    fn answers(&self, status: u16, body: Value) {
        *self.server.tool_answer.lock().unwrap() = Some((status, body));
    }

    fn gives(&self, result: &Value) {
        self.answers(200, json!({ "jsonrpc": "2.0", "id": 1, "result": result }));
    }

    fn ask(&self, device: &str) -> Value {
        linked(None, &self.server.base, &self.cache(), &[], &[routes_of(device)]).remove(0)
    }

    fn sent(&self) -> Vec<Value> {
        self.server.forwarded.lock().unwrap().clone()
    }
}

/// A driver with none of the four route lists.
fn bare() -> String {
    device05("Box", "/box", "")
}

/// What the hosted server answers for a driver without settings.
fn noted() -> Value {
    let structured = json!({ "device": "acme/box", "name": "Box", "vendor": "Acme", "osc_prefix": "/box",
        "identity": { "address": "/box/identity", "reply_address": "/box/identity/reply <firmware> <hex>" },
        "commands": [], "cc_params": [], "params": [], "triggers": [], "note": NOTE, "remaining": 4 });
    json!({ "content": [{ "type": "text", "text": format!("{NOTE} (4 remaining)") }], "structuredContent": structured })
}

fn relayed_call() -> Value {
    json!({ "name": "list_routes", "arguments": { "device": "acme/box" } })
}

fn assert_given_as_the_service_gives_it(reply: &Value, service: &Value) {
    assert_ne!(reply["isError"], json!(true), "{reply}");
    assert_eq!(reply["structuredContent"], service["structuredContent"], "{reply}");
    assert_eq!(reply["content"], service["content"], "{reply}");
}

// ---- a driver without any route ---------------------------------------------

#[test]
fn list_routes_of_a_driver_without_any_route_gives_the_note_of_the_service_as_it_gives_it() {
    let rig = Rig::new(&bare());
    rig.gives(&noted());
    let reply = rig.ask("acme/box");
    assert_given_as_the_service_gives_it(&reply, &noted());
    assert_eq!(rig.sent(), [relayed_call()]);
}

#[test]
fn list_routes_asked_by_the_osc_prefix_asks_the_service_with_the_id_of_the_driver() {
    let rig = Rig::new(&bare());
    rig.gives(&noted());
    let reply = rig.ask("box");
    assert_given_as_the_service_gives_it(&reply, &noted());
    assert_eq!(rig.sent(), [relayed_call()]);
}

#[test]
fn list_routes_of_a_driver_whose_four_lists_are_written_empty_is_asked_of_the_service() {
    let driver = json!({ "$schema": D07, "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "commands": [], "cc_params": { "entries": [] },
        "params": { "value_type": "u7", "get_frame": [240, 1, { "arg": "p" }, 247],
            "set_frame": [240, 2, { "arg": "p" }, { "arg": "val" }, 247], "entries": [] },
        "triggers": { "entries": [] } });
    let rig = Rig::new(&driver.to_string());
    rig.gives(&noted());
    let reply = rig.ask("acme/box");
    assert_given_as_the_service_gives_it(&reply, &noted());
    assert_eq!(rig.sent(), [relayed_call()]);
}

#[test]
fn list_routes_of_a_driver_with_only_midi_out_is_asked_of_the_service() {
    let driver = json!({ "$schema": D07, "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "midi_out": { "default_channel": 3 } });
    let rig = Rig::new(&driver.to_string());
    rig.gives(&noted());
    let reply = rig.ask("acme/box");
    assert_given_as_the_service_gives_it(&reply, &noted());
    assert_eq!(rig.sent(), [relayed_call()]);
}

#[test]
fn list_routes_gives_the_note_of_the_service_for_a_driver_already_in_the_cache() {
    let rig = Rig::new(&bare());
    linked(None, &rig.server.base, &rig.cache(), &[], &[("get_device_docs", json!({ "device": "acme/box" }))]);
    rig.gives(&noted());
    let reply = rig.ask("acme/box");
    assert_given_as_the_service_gives_it(&reply, &noted());
    assert_eq!(rig.sent(), [relayed_call()]);
}

// ---- a driver with a route --------------------------------------------------

#[test]
fn list_routes_of_a_driver_with_one_route_in_any_of_the_four_lists_stays_local() {
    let lists = [
        ("commands", json!([{ "osc": "/panic", "frame": [240, 1, 247] }])),
        ("cc_params", json!({ "entries": [{ "osc": "/cutoff", "ways": [{ "ctrlType": "cc", "ctrlIndex": [74] }] }] })),
        ("params", json!({ "value_type": "u7", "get_frame": [240, 1, { "arg": "p" }, 247],
            "set_frame": [240, 2, { "arg": "p" }, { "arg": "val" }, 247],
            "entries": [{ "osc": "/volume", "ways": [{ "ctrlType": "sysex", "p": 3, "range": [0, 99] }] }] })),
        ("triggers", json!({ "entries": [{ "osc": "/kick", "sound": "Kick", "channel": 9, "note_range": [36, 36], "note": 36 }] })),
    ];
    for (list, written) in lists {
        let mut driver = json!({ "$schema": D07, "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" } });
        driver[list] = written;
        let rig = Rig::new(&driver.to_string());
        rig.gives(&noted());
        let reply = rig.ask("acme/box");
        assert_eq!(reply["structuredContent"][list].as_array().map(Vec::len), Some(1), "{list}: {reply}");
        assert_eq!(reply, local(&rig.drivers(), "acme/box"), "{list}");
        assert_eq!(rig.sent(), Vec::<Value>::new(), "{list}");
    }
}

// ---- no note from the service -----------------------------------------------

/// Ask once with the service answering `status` and `body`: the call is made, the answer is local.
fn assert_asked_then_answered_locally(case: &str, status: u16, body: Value) {
    let rig = Rig::new(&bare());
    rig.answers(status, body);
    let reply = rig.ask("acme/box");
    assert_eq!(rig.sent().first(), Some(&relayed_call()), "{case}");
    assert_eq!(reply, local(&rig.drivers(), "acme/box"), "{case}");
}

#[test]
fn list_routes_stays_local_when_the_service_answers_without_a_note() {
    let mut without = noted();
    without["structuredContent"].as_object_mut().unwrap().remove("note");
    let mut null = noted();
    null["structuredContent"]["note"] = Value::Null;
    let mut number = noted();
    number["structuredContent"]["note"] = json!(3);
    let text_only = json!({ "content": [{ "type": "text", "text": NOTE }] });
    for (case, result) in [("no note", without), ("a null note", null), ("a note that is no text", number), ("no structuredContent", text_only)] {
        assert_asked_then_answered_locally(case, 200, json!({ "jsonrpc": "2.0", "id": 1, "result": result }));
    }
}

#[test]
fn list_routes_stays_local_when_the_service_answers_with_an_error() {
    let mut tool_error = noted();
    tool_error["isError"] = json!(true);
    for (case, status, body) in [
        ("a tool error that carries a note", 200, json!({ "jsonrpc": "2.0", "id": 1, "result": tool_error })),
        ("a protocol error", 200, json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32000, "message": "quota reached" } })),
        ("a server failure", 500, json!({})),
    ] {
        assert_asked_then_answered_locally(case, status, body);
    }
}

#[test]
fn list_routes_answers_from_the_cache_when_the_service_cannot_be_reached() {
    let rig = Rig::new(&bare());
    linked(None, &rig.server.base, &rig.cache(), &[], &[("get_device_docs", json!({ "device": "acme/box" }))]);
    for device in ["acme/box", "box"] {
        let reply = linked(None, NOBODY, &rig.cache(), &[], &[routes_of(device)]).remove(0);
        assert_ne!(reply["isError"], json!(true), "{reply}");
        assert_eq!(reply, local(&rig.cache(), device), "{device}");
    }
}

// ---- what the copy keeps to itself ------------------------------------------

#[test]
fn list_routes_of_a_private_device_sends_no_list_routes_call() {
    let rig = Rig::new(&bare());
    linked(None, &rig.server.base, &rig.cache(), &[], &[("get_device_docs", json!({ "device": "acme/box" }))]);
    rig.gives(&noted());
    for private in ["acme/box", "box", "acme/*"] {
        for device in ["acme/box", "box"] {
            let reply = linked(None, &rig.server.base, &rig.cache(), &[private], &[routes_of(device)]).remove(0);
            assert_eq!(reply, local(&rig.cache(), device), "{private} private, asked as {device}");
            assert_eq!(rig.sent(), Vec::<Value>::new(), "{private} private, asked as {device}");
        }
    }
}

#[test]
fn list_routes_on_a_folder_of_the_user_sends_no_call_to_the_service() {
    let rig = Rig::new(&bare());
    rig.gives(&noted());
    let reply = linked(Some(rig.drivers()), &rig.server.base, &rig.cache(), &[], &[routes_of("acme/box")]).remove(0);
    assert_eq!(reply, local(&rig.drivers(), "acme/box"));
    assert_eq!(rig.sent(), Vec::<Value>::new());
}

#[test]
fn list_routes_of_a_device_the_catalogue_does_not_have_sends_no_list_routes_call() {
    let rig = Rig::new(&bare());
    rig.gives(&noted());
    let reply = rig.ask("acme/nothing");
    assert_eq!(reply, local(&rig.cache(), "acme/nothing"));
    assert_eq!(reply["isError"], json!(true), "{reply}");
    assert_eq!(rig.sent(), Vec::<Value>::new());
}

#[test]
fn list_routes_of_a_document_osd_refuses_gives_the_fault_and_sends_no_list_routes_call() {
    let refused = format!(r#"{{"$schema":"{D05}","device":{{"name":"Box","vendor":"Acme","osc_prefix":"/box"}},
        "cc_params":{{"entries":[{{"osc":"/a","cc":7}},{{"osc":"/a","cc":7}}]}}}}"#);
    let rig = Rig::new(&refused);
    rig.gives(&noted());
    let reply = rig.ask("acme/box");
    assert_eq!(reply["isError"], json!(true), "{reply}");
    assert!(reply.to_string().contains("/cc_params/entries/1"), "{reply}");
    assert_eq!(rig.sent(), Vec::<Value>::new());
}

// ---- the offered tools -------------------------------------------------------

#[test]
fn list_routes_stays_one_local_tool_offered_with_its_local_schema() {
    assert!(!osc_bridge::synthub::online::FORWARDED_TOOLS.contains(&"list_routes"));
    let rig = Rig::new(&bare());
    let _home = ConfigHome::new();
    let listing = format!("{}\n", json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
    let named = |out: Vec<u8>| -> Vec<Value> {
        results(out)[0]["tools"].as_array().unwrap().iter().filter(|t| t["name"] == "list_routes").cloned().collect()
    };
    let (mut linked_out, mut local_out) = (Vec::new(), Vec::new());
    osc_bridge::synthub::mcp::serve_with_midi(options(None), &rig.server.base, Some(rig.cache()), &[], listing.as_bytes(),
        &mut linked_out, &refusing("linked_routes")).unwrap();
    osc_bridge::mcp::serve_with_midi(options(Some(rig.drivers())), listing.as_bytes(), &mut local_out, &refusing("linked_routes")).unwrap();
    let offered = named(linked_out);
    assert_eq!(offered.len(), 1, "{offered:?}");
    assert_eq!(offered, named(local_out));
}

// ---- a filter that finds nothing ---------------------------------------------

#[test]
fn list_routes_whose_filter_finds_nothing_on_a_driver_with_routes_stays_local() {
    let driver = json!({ "$schema": D07, "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "entries": [{ "osc": "/cutoff", "ways": [{ "ctrlType": "cc", "ctrlIndex": [74] }] }] } });
    let rig = Rig::new(&driver.to_string());
    rig.gives(&noted());
    let call = ("list_routes", json!({ "device": "acme/box", "filter": "no-such-word" }));
    let reply = linked(None, &rig.server.base, &rig.cache(), &[], &[call]).remove(0);
    assert_ne!(reply["isError"], json!(true), "{reply}");
    assert_eq!(reply["structuredContent"]["cc_params"], json!([]), "{reply}");
    assert!(reply["structuredContent"].get("note").is_none(), "{reply}");
    assert_eq!(rig.sent(), Vec::<Value>::new());
}

#[test]
fn list_routes_with_a_filter_on_a_driver_without_any_route_still_gives_the_note_of_the_service() {
    let rig = Rig::new(&bare());
    rig.gives(&noted());
    let call = ("list_routes", json!({ "device": "acme/box", "filter": "cutoff" }));
    let reply = linked(None, &rig.server.base, &rig.cache(), &[], &[call]).remove(0);
    assert_given_as_the_service_gives_it(&reply, &noted());
}

// ---- list_controls through the link ------------------------------------------

fn roled() -> String {
    json!({ "$schema": D07, "role_vocabulary": "1",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "entries": [{ "osc": "/cutoff", "priority": 1,
            "role": { "parts": [{ "part": "filter" }], "setting": "cutoff" },
            "ways": [{ "ctrlType": "cc", "ctrlIndex": [74] }] }] } }).to_string()
}

#[test]
fn list_controls_of_a_driver_absent_from_the_cache_fetches_it_and_is_answered_on_the_machine() {
    let rig = Rig::new(&roled());
    let call = ("list_controls", json!({ "device": "acme/box" }));
    let reply = linked(None, &rig.server.base, &rig.cache(), &[], &[call]).remove(0);
    assert_ne!(reply["isError"], json!(true), "{reply}");
    assert_eq!(reply["structuredContent"]["device"], "acme/box", "{reply}");
    assert_eq!(reply["structuredContent"]["controls"][0]["role"], "/Filter/Cutoff", "{reply}");
    assert_eq!(rig.sent(), Vec::<Value>::new());
    assert!(rig.server.requests.lock().unwrap().iter().any(|s| s.url.starts_with("/api/v1/devices/acme/box")));
}

#[test]
fn list_controls_of_a_private_device_sends_nothing_about_it_to_the_service() {
    let rig = Rig::new(&roled());
    let call = ("list_controls", json!({ "device": "acme/box" }));
    linked(None, &rig.server.base, &rig.cache(), &["acme/box"], &[call]);
    assert_eq!(rig.sent(), Vec::<Value>::new());
    let received = rig.server.received.lock().unwrap();
    assert!(received.iter().all(|(_, url, body)| !url.contains("box") && !body.contains("box")), "{received:?}");
}
