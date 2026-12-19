//! A relayed call that names a private device waits for the person's consent before its name goes
//! to SyntHub (PRIVACY.md, « A private device »): without `confirm_private: true` nothing of the call
//! is sent and the reply asks for the agreement; with it the call goes, the argument removed.
//! Counted on a fake service on a local port.

use crate::common::{catalogue, temp, tool_call, ConfigHome, Fault, FakeSynthHub, Seen};
use osc_bridge::mcp::McpOptions;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// The relayed tools that designate a device, the always refused ones and `get_trust` apart.
const CONSENT: [&str; 3] = ["find_presets", "follow_author", "set_profile"];

struct Service {
    _home: ConfigHome,
    dir: tempfile::TempDir,
    server: FakeSynthHub,
}

impl Service {
    fn new() -> Self {
        let (home, dir) = (ConfigHome::new(), temp("private-consent"));
        catalogue(&dir.path().join("server"));
        let server = FakeSynthHub::start(&dir.path().join("server"), None);
        Self { _home: home, dir, server }
    }

    /// One linked session, `private` being the person's list, making `requests`.
    fn session(&self, private: &[&str], requests: &[Value]) -> Vec<Value> {
        let options = McpOptions { devices_dir: None, default_target: "127.0.0.1:9".parse().unwrap(),
            tier_order: osc_bridge::synthub::catalogue::tier_rank, detect_mode: None };
        let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
        let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
        let mut out = Vec::new();
        osc_bridge::synthub::mcp::serve_with_midi(options, &self.server.base, Some(self.dir.path().join("cache")), &private,
            input.as_bytes(), &mut out, &crate::common::refusing("private_device_consent")).unwrap();
        String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    /// The reply to one call in a session of its own.
    fn call(&self, private: &[&str], tool: &str, args: Value) -> Value {
        self.session(private, &[tool_call(1, tool, args)]).remove(0)
    }

    /// The `params` of the calls relayed under the account.
    fn relayed(&self) -> Vec<Value> {
        self.server.forwarded.lock().unwrap().clone()
    }

    fn requests(&self) -> Vec<Seen> {
        self.server.requests.lock().unwrap().clone()
    }

    /// Nothing of the call went under the person's account. The trust list every linked session
    /// reads at its start, under the account, names no device and is left out.
    fn assert_nothing_under_the_account(&self, case: &str) {
        assert_eq!(self.relayed(), Vec::<Value>::new(), "{case}: relayed");
        let signed: Vec<String> = self.requests().into_iter()
            .filter(|s| !["/v1/trust", "/v1/access/challenge", "/v1/access/deliver"].contains(&s.url.as_str()))
            .filter(|s| s.account.is_some() || s.url.starts_with("/u/"))
            .map(|s| s.url).collect();
        assert_eq!(signed, Vec::<String>::new(), "{case}: asked under an account");
    }
}

fn text(reply: &Value) -> String {
    crate::common::texts(reply).join("\n")
}

/// `reply` is the request for agreement about `tool`: a tool error with no structured content, which
/// says the device is private, that its name would go to SyntHub under the person's account, and to
/// ask them before calling again with `confirm_private: true`.
fn assert_asks_for_agreement(reply: &Value, tool: &str, case: &str) {
    assert_eq!(reply["result"]["isError"], json!(true), "{case}: {reply}");
    assert!(reply["result"].get("structuredContent").is_none(), "{case}: {reply}");
    let said = text(reply);
    for part in [tool, "private", "SyntHub", "account", "confirm_private: true"] {
        assert!(said.contains(part), "{case}: « {part} » is not said: {said}");
    }
    let lower = said.to_lowercase();
    assert!(lower.contains("ask") && (lower.contains("user") || lower.contains("person")), "{case}: nobody is to be asked: {said}");
}

fn params(tool: &str, args: Value) -> Value {
    json!({ "name": tool, "arguments": args })
}

/// `args` with `confirm_private` set to `value`.
fn with_consent(args: &Value, value: Value) -> Value {
    let mut args = args.clone();
    args["confirm_private"] = value;
    args
}

fn calls_naming(device: &str) -> [(&'static str, Value); 3] {
    [("find_presets", json!({ "device": device, "kind": "sound" })),
     ("follow_author", json!({ "author": "ada", "device": device })),
     ("set_profile", json!({ "name": "Ada", "gear": ["Moog Sub 37", device] }))]
}

#[test]
fn a_search_on_a_private_device_sends_nothing_and_asks_for_the_persons_agreement() {
    let service = Service::new();
    let reply = service.call(&["acme/synth"], "find_presets", json!({ "device": "acme/synth" }));
    assert_asks_for_agreement(&reply, "find_presets", "find_presets");
    let said = text(&reply);
    assert!(said.contains("acme/synth") && said.to_lowercase().contains("search"), "{said}");
    service.assert_nothing_under_the_account("find_presets");

    // One service at a time: each holds the configuration folder of the process.
    drop(service);
    // Capitals do not make it another device, in the call or in the list.
    for (entry, name) in [("acme/synth", "Acme/Synth"), ("acme/synth", "ACME/synth"), ("acme/synth", "acme/Synth"),
                          ("Acme/SYNTH", "acme/synth"), ("ACME/*", "acme/synth")] {
        let service = Service::new();
        let reply = service.call(&[entry], "find_presets", json!({ "device": name }));
        assert_asks_for_agreement(&reply, "find_presets", name);
        service.assert_nothing_under_the_account(name);
    }
    let said = asked_about_gear(&Service::new(), &["acme/synth"], &["Moog Sub 37", "Acme/Synth"]);
    assert!(said.contains("Acme/Synth"), "{said}");
}

#[test]
fn every_relayed_tool_that_names_a_private_device_asks_before_anything_is_sent() {
    for (tool, args) in calls_naming("acme/synth") {
        let service = Service::new();
        let reply = service.call(&["acme/synth"], tool, args);
        assert_asks_for_agreement(&reply, tool, tool);
        service.assert_nothing_under_the_account(tool);
    }
}

#[test]
fn the_request_to_follow_an_author_says_the_service_keeps_the_follow_and_speaks_of_no_search() {
    let service = Service::new();
    let reply = service.call(&["acme/synth"], "follow_author", json!({ "author": "ada", "on": true, "device": "acme/synth" }));
    assert_asks_for_agreement(&reply, "follow_author", "follow_author on");
    let said = text(&reply).to_lowercase().replace("follow_author", "");
    assert!(said.contains("follow") && (said.contains("keep") || said.contains("kept")), "the follow is not said kept: {said}");
    assert!(!said.contains("search"), "{said}");
    service.assert_nothing_under_the_account("follow_author on");
}

#[test]
fn a_confirmed_call_is_relayed_without_confirm_private_and_its_result_is_returned() {
    for (tool, args) in calls_naming("acme/synth") {
        let service = Service::new();
        let answer = json!({ "content": [{ "type": "text", "text": "three presets" }], "structuredContent": { "count": 3 } });
        *service.server.tool_answer.lock().unwrap() = Some((200, json!({ "jsonrpc": "2.0", "id": 1, "result": answer })));
        let reply = service.call(&["acme/synth"], tool, with_consent(&args, json!(true)));
        assert_eq!(service.relayed(), vec![params(tool, args)], "{tool}: {reply}");
        assert_eq!(reply["result"]["structuredContent"], json!({ "count": 3 }), "{tool}: {reply}");
        assert_eq!(text(&reply), "three presets", "{tool}");
        assert_ne!(reply["result"]["isError"], json!(true), "{tool}: {reply}");
    }
}

#[test]
fn an_agreement_holds_for_its_call_alone() {
    let service = Service::new();
    let args = json!({ "device": "acme/synth" });
    let replies = service.session(&["acme/synth"], &[
        tool_call(1, "find_presets", with_consent(&args, json!(true))),
        tool_call(2, "find_presets", args.clone()),
        tool_call(3, "follow_author", json!({ "author": "ada", "device": "acme/synth" })),
    ]);
    assert_ne!(replies[0]["result"]["isError"], json!(true), "{}", replies[0]);
    assert_asks_for_agreement(&replies[1], "find_presets", "the second search");
    assert_asks_for_agreement(&replies[2], "follow_author", "another tool after an agreement");
    assert_eq!(service.relayed(), vec![params("find_presets", args)]);
}

#[test]
fn only_the_boolean_true_is_an_agreement() {
    for value in [json!(false), json!("true"), json!(1), json!(null)] {
        for (tool, args) in calls_naming("acme/synth") {
            let service = Service::new();
            let reply = service.call(&["acme/synth"], tool, with_consent(&args, value.clone()));
            assert_asks_for_agreement(&reply, tool, &format!("{tool}, confirm_private: {value}"));
            service.assert_nothing_under_the_account(tool);
        }
    }
}

/// (private list, a name of the device that the list does not write so)
const OTHER_NAMES: [(&str, &str); 3] = [("acme/*", "acme/synth"), ("synth", "acme/synth"), ("acme/box", "box")];

#[test]
fn a_private_device_under_another_name_asks_too_and_only_an_unsigned_lookup_goes_out() {
    for (private, name) in OTHER_NAMES {
        for (tool, args) in calls_naming(name) {
            let service = Service::new();
            let case = format!("{private} private, {tool} on {name}");
            let reply = service.call(&[private], tool, args);
            assert_asks_for_agreement(&reply, tool, &case);
            service.assert_nothing_under_the_account(&case);
        }
    }
}

#[test]
fn a_private_device_under_another_name_goes_as_written_once_confirmed() {
    for (private, name) in OTHER_NAMES {
        for (tool, args) in calls_naming(name) {
            let service = Service::new();
            let reply = service.call(&[private], tool, with_consent(&args, json!(true)));
            assert_eq!(service.relayed(), vec![params(tool, args)], "{private} private, {tool} on {name}: {reply}");
        }
    }
}

#[test]
fn a_name_the_list_cannot_judge_alone_is_looked_up_without_an_account_before_the_agreement() {
    for (tool, args) in calls_naming("synth") {
        let service = Service::new();
        let reply = service.call(&["acme/*"], tool, args);
        assert_asks_for_agreement(&reply, tool, tool);
        let lookups: Vec<Seen> = service.requests().into_iter().filter(|s| s.url == "/v1/devices/synth").collect();
        assert!(!lookups.is_empty() && lookups.iter().all(|s| s.account.is_none()), "{tool}: {:?}", service.requests());
        service.assert_nothing_under_the_account(tool);
    }
}

#[test]
fn a_gear_only_the_service_can_place_in_a_private_vendor_asks_then_goes_whole_once_confirmed() {
    let service = Service::new();
    let args = json!({ "name": "Ada", "gear": ["synth"] });
    let reply = service.call(&["acme/*"], "set_profile", args.clone());
    assert_asks_for_agreement(&reply, "set_profile", "gear synth");
    assert!(service.requests().iter().any(|s| s.url == "/v1/devices/synth" && s.account.is_none()), "{:?}", service.requests());
    service.assert_nothing_under_the_account("gear synth");
    let reply = service.call(&["acme/*"], "set_profile", with_consent(&args, json!(true)));
    assert_eq!(service.relayed(), vec![params("set_profile", args)], "{reply}");
}

/// The reply to `set_profile` with `gear` in a new session of `service`, once it is checked to be the
/// request for agreement with nothing sent under the account.
fn asked_about_gear(service: &Service, private: &[&str], gear: &[&str]) -> String {
    let case = format!("{private:?} private, gear {gear:?}");
    let reply = service.call(private, "set_profile", json!({ "name": "Ada", "gear": gear }));
    assert_asks_for_agreement(&reply, "set_profile", &case);
    service.assert_nothing_under_the_account(&case);
    text(&reply)
}

/// Whether `said` holds the short name `name` on its own, not only inside the id `acme/<name>`.
fn names_as_written(said: &str, name: &str) -> bool {
    said.replace(&format!("acme/{name}"), "").contains(name)
}

#[test]
fn the_request_for_agreement_names_every_private_device_of_the_gear() {
    let cases: [(&[&str], &[&str]); 4] = [
        (&["acme/*"], &["acme/synth", "acme/box"]),
        (&["acme/*"], &["acme/box", "acme/synth"]),
        (&["acme/synth", "acme/box"], &["Moog Sub 37", "acme/synth", "acme/box"]),
        (&["acme/*"], &["Acme Box", "Acme Synth"]),
    ];
    for (private, gear) in cases {
        let said = asked_about_gear(&Service::new(), private, gear);
        for name in gear.iter().filter(|name| **name != "Moog Sub 37") {
            assert!(said.contains(name), "gear {gear:?}: « {name} » is not named: {said}");
        }
    }
}

#[test]
fn the_request_for_agreement_names_each_private_device_as_written_and_no_other() {
    let said = asked_about_gear(&Service::new(), &["acme/*"], &["acme/synth", "Acme Synth", "Moog Sub 37"]);
    assert!(said.contains("acme/synth") && said.contains("Acme Synth"), "{said}");
    assert!(!said.contains("Moog Sub 37"), "a device that is not private is named: {said}");

    let said = asked_about_gear(&Service::new(), &["acme/box"], &["korg/minilogue", "Acme Box", "acme/synth"]);
    assert!(said.contains("Acme Box"), "{said}");
    assert!(!said.contains("minilogue") && !said.contains("acme/synth"), "a device that is not private is named: {said}");
}

#[test]
fn a_private_device_only_the_unsigned_lookup_recognises_is_named_with_the_others() {
    for gear in [["acme/box", "synth"], ["synth", "acme/box"]] {
        let service = Service::new();
        let said = asked_about_gear(&service, &["acme/*"], &gear);
        assert!(said.contains("acme/box"), "gear {gear:?}: {said}");
        assert!(names_as_written(&said, "synth"), "gear {gear:?}: « synth » is not named as written: {said}");
        assert!(service.requests().iter().any(|s| s.url == "/v1/devices/synth" && s.account.is_none()), "{:?}", service.requests());
    }
}

#[test]
fn a_gear_name_the_service_could_not_judge_is_named_with_the_other_private_devices() {
    for gear in [["acme/synth", "mystery"], ["mystery", "acme/synth"]] {
        let service = Service::new();
        service.server.faults.lock().unwrap().push(Fault { times: usize::MAX, ..Fault::once("/v1/devices/mystery") });
        let said = asked_about_gear(&service, &["acme/*"], &gear);
        assert!(said.contains("acme/synth") && said.contains("mystery"), "gear {gear:?}: {said}");
    }
}

#[test]
fn a_confirmed_gear_of_several_private_devices_goes_whole() {
    let service = Service::new();
    let args = json!({ "name": "Ada", "gear": ["acme/synth", "Acme Box", "synth", "Moog Sub 37"] });
    let reply = service.call(&["acme/*"], "set_profile", with_consent(&args, json!(true)));
    assert_eq!(service.relayed(), vec![params("set_profile", args)], "{reply}");
}

#[test]
fn a_gear_written_as_maker_and_model_of_a_private_device_asks_too() {
    let service = Service::new();
    let args = json!({ "gear": ["Acme Box"] });
    let reply = service.call(&["acme/box"], "set_profile", args.clone());
    assert_asks_for_agreement(&reply, "set_profile", "Acme Box");
    service.assert_nothing_under_the_account("Acme Box");
    service.call(&["acme/box"], "set_profile", with_consent(&args, json!(true)));
    assert_eq!(service.relayed(), vec![params("set_profile", args)]);
}

#[test]
fn on_a_device_that_is_not_private_the_call_goes_as_it_is_and_nothing_is_asked() {
    let mut calls = calls_naming("korg/minilogue").to_vec();
    calls.push(("set_profile", json!({ "gear": [] })));
    calls.push(("set_profile", json!({ "bio": "hello" })));
    for (tool, args) in calls {
        for private in [&[][..], &["acme/synth"]] {
            let service = Service::new();
            let reply = service.call(private, tool, args.clone());
            assert_eq!(service.relayed(), vec![params(tool, args.clone())], "{tool} {private:?}: {reply}");
            assert_ne!(reply["result"]["isError"], json!(true), "{reply}");
        }
    }
}

#[test]
fn confirm_private_on_a_device_that_is_not_private_is_removed_before_the_call_goes() {
    for value in [json!(true), json!(false), json!("true")] {
        for (tool, args) in calls_naming("korg/minilogue") {
            let service = Service::new();
            let reply = service.call(&["acme/synth"], tool, with_consent(&args, value.clone()));
            assert_eq!(service.relayed(), vec![params(tool, args)], "{tool} confirm_private: {value}: {reply}");
        }
    }
}

#[test]
fn the_tools_that_report_or_share_stay_refused_on_a_private_device_even_confirmed() {
    let calls = [
        ("report_result", json!({ "device": "acme/synth", "outcome": "works" })),
        ("report_mapping", json!({ "device": "acme/synth", "address": "/filter/cutoff", "cc": 43 })),
        ("submit_fix", json!({ "device": "acme/synth", "sheet": {} })),
        ("submit_driver", json!({ "driver": { "device": { "name": "Synth", "vendor": "Acme", "osc_prefix": "/synth" } } })),
        ("share_preset", json!({ "device": "acme/synth", "name": "Warm", "hex": "F0 F7" })),
    ];
    for (tool, args) in calls {
        let service = Service::new();
        let reply = service.call(&["acme/synth"], tool, with_consent(&args, json!(true)));
        assert_eq!(reply["result"]["isError"], json!(true), "{tool}: {reply}");
        assert!(text(&reply).contains("is not sent"), "{tool}: {reply}");
        assert_eq!(service.relayed(), Vec::<Value>::new(), "{tool}");
    }
}

#[test]
fn free_texts_of_relayed_tools_go_as_written_without_asking() {
    let calls = [
        ("find_presets", json!({ "query": "acme synth pad", "tag": "acme/synth" })),
        ("follow_author", json!({ "author": "acme/synth" })),
        ("set_profile", json!({ "bio": "I play an Acme Synth", "about": "acme/synth", "location": "Acme Synth" })),
        ("comment_preset", json!({ "id": "p1", "text": "sounds great on my acme/synth" })),
    ];
    for (tool, args) in calls {
        let service = Service::new();
        let reply = service.call(&["acme/synth"], tool, args.clone());
        assert_eq!(service.relayed(), vec![params(tool, args)], "{tool}: {reply}");
    }
}

/// The tools a linked session lists, the service publishing `published` (nothing: its list does not
/// read, and the copy's own definitions are listed).
fn listed(published: Option<Vec<Value>>) -> Vec<Value> {
    let service = Service::new();
    *service.server.tools.lock().unwrap() = published;
    let replies = service.session(&[], &[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })]);
    replies[0]["result"]["tools"].as_array().unwrap().clone()
}

fn published(schema: Value) -> Vec<Value> {
    osc_bridge::synthub::online::FORWARDED_TOOLS.iter()
        .map(|name| json!({ "name": name, "description": format!("The service's {name}."), "inputSchema": schema }))
        .collect()
}

#[test]
fn the_tools_that_name_a_device_declare_confirm_private_and_no_other_tool_does() {
    let open = json!({ "type": "object", "properties": { "device": { "type": "string" } } });
    let closed = json!({ "type": "object", "properties": { "device": { "type": "string" } }, "additionalProperties": false });
    let cases = [("the copy's own", listed(None)), ("the service's", listed(Some(published(open)))),
        ("the service's, closed", listed(Some(published(closed)))), ("the service's, without properties", listed(Some(published(json!({ "type": "object" })))))];
    for (case, tools) in cases {
        let declaring: BTreeSet<&str> = tools.iter().filter(|t| t["inputSchema"]["properties"].get("confirm_private").is_some())
            .map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(declaring, BTreeSet::from(["find_presets", "follow_author", "set_profile", "take_sound", "load_preset"]), "{case}");
        for tool in tools.iter().filter(|t| CONSENT.contains(&t["name"].as_str().unwrap())) {
            let declared = &tool["inputSchema"]["properties"]["confirm_private"];
            assert_eq!(declared["type"], json!("boolean"), "{case}: {tool}");
            let description = declared["description"].as_str().unwrap_or_default().to_lowercase();
            assert!(description.contains("agree") && (description.contains("user") || description.contains("person")), "{case}: {tool}");
            let required = tool["inputSchema"]["required"].as_array().cloned().unwrap_or_default();
            assert!(!required.contains(&json!("confirm_private")), "{case}: {tool}");
            if case == "the service's, closed" {
                assert_eq!(tool["inputSchema"]["additionalProperties"], json!(false), "{case}: {tool}");
            }
        }
    }
}

#[test]
fn a_closed_schema_of_the_copy_stays_closed_with_confirm_private() {
    let tools = listed(None);
    for name in CONSENT {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(tool["inputSchema"]["additionalProperties"], json!(false), "{tool}");
    }
}
