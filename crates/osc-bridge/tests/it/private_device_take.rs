//! `take_sound` and `load_preset` keep the answers of a private device on the machine (PRIVACY.md,
//! « A private device »): with a non-empty private list and no `confirm_private: true`, each reply
//! received from a port is judged by the decision of the private ports before it is sent to the
//! service, and a reply of a port the list covers, or in doubt, is not sent. The service and the
//! hardware are fakes (`common`).

use crate::common::{device05, files, temp, tool_call, ConfigHome, FakeHardware, FakeSynthHub, texts};
use osc_bridge::mcp::McpOptions;
use osc_bridge::synthub::catalogue::tier_rank;
use osc_bridge::synthub::online::Settings;
use serde_json::{json, Value};

const fn identity_of(maker: u8) -> [u8; 17] {
    [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x21, maker, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0xF7]
}

const BOX_REPLY: [u8; 17] = identity_of(9);
const CLAV_REPLY: [u8; 17] = identity_of(10);
const UNKNOWN_REPLY: [u8; 17] = identity_of(99);
const BOX_IDENTITY: &str = r#","identity":{"reply":[240,126,0,6,2,0,33,9,1,0,1,0]}"#;
const CLAV_IDENTITY: &str = r#","identity":{"reply":[240,126,0,6,2,0,33,10,1,0,1,0]}"#;
const BOX: &str = "Box:Box MIDI 1 24:0";
const CLAV: &str = "Clav:Clav MIDI 1 28:0";
const MYSTERY: &str = "Mystery:Mystery MIDI 1 32:0";
const DUMP_REQUEST: [u8; 4] = [0xF0, 0x7D, 0x01, 0xF7];
const SOUND: [u8; 4] = [0xF0, 0x7D, 0x02, 0xF7];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

/// The Box, the Clav and an unknown Mystery, each answering the identity request and the dump request.
fn plugged(ports: &[&str]) -> FakeHardware {
    let mut hardware = FakeHardware::none();
    for &port in ports {
        let reply = match port { BOX => BOX_REPLY, CLAV => CLAV_REPLY, _ => UNKNOWN_REPLY };
        hardware = hardware.with_device(port, &reply).with_answer(port, port, &DUMP_REQUEST, &SOUND);
    }
    hardware
}

struct Run {
    reply: Value,
    /// Method, URL and body of every request the service received.
    requests: Vec<(String, String, String)>,
    forwarded: Vec<Value>,
}

impl Run {
    /// One call of `tool` on a linked copy whose private list is `private`, the drivers of the Box
    /// and of the Clav cached on the machine.
    fn call(private: &[&str], hardware: &FakeHardware, tool: &str, mut args: Value) -> Self {
        let (home, dir) = (ConfigHome::new(), temp("private-take"));
        let cache = dir.path().join("cache");
        for (id, name, prefix, body) in [("acme/box", "Box", "/bx", BOX_IDENTITY), ("acme/clav", "Clav", "/clav", CLAV_IDENTITY)] {
            files(&cache, &[(&format!("{id}.json"), &device05(name, prefix, body))]);
        }
        let server = FakeSynthHub::start(std::path::Path::new("/nonexistent"), None);
        {
            let mut canned = server.canned.lock().unwrap();
            canned.insert("/v1/librarian/request".into(), json!({ "request": hex(&DUMP_REQUEST) }));
            canned.insert("/v1/librarian/receive".into(),
                json!({ "part": true, "complete": true, "name": "Lead", "keep": hex(&SOUND) }));
            for url in ["/v1/presets/p1/messages", "/v1/presets/p1/messages?channel=0"] {
                canned.insert(url.into(), json!({ "messages": ["B0 4A 40"] }));
            }
        }
        *server.tool_answer.lock().unwrap() = Some((200, json!({ "jsonrpc": "2.0", "id": 1, "result": {
            "content": [{ "type": "text", "text": "got it" }],
            "structuredContent": { "name": "Warm pad", "device": "acme/box", "librarian": "acme-box@1" } } })));
        let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
        Settings { private: private.clone(), ..Settings::default() }.save(&home.settings()).unwrap();
        if tool == "take_sound" { args["file"] = json!(dir.path().join("lead.syx")); }
        let options = McpOptions { devices_dir: None, default_target: "127.0.0.1:9000".parse().unwrap(),
            tier_order: tier_rank, detect_mode: Some(osc_bridge::synthub::learn::detect_offline) };
        let input = format!("{}\n", tool_call(1, tool, args));
        let mut out = Vec::new();
        osc_bridge::synthub::mcp::serve_with_midi(options, &server.base, Some(cache), &private, input.as_bytes(), &mut out,
            &hardware.opener()).unwrap();
        let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
        let (requests, forwarded) = (server.received.lock().unwrap().clone(), server.forwarded.lock().unwrap().clone());
        Self { reply, requests, forwarded }
    }

    fn take(private: &[&str], hardware: &FakeHardware, extra: Value) -> Self {
        Self::call(private, hardware, "take_sound", extra)
    }

    fn load(private: &[&str], hardware: &FakeHardware, port: &str, extra: Value) -> Self {
        let mut args = json!({ "id": "p1", "out_port": port, "gap_ms": 0 });
        for (k, v) in extra.as_object().unwrap() { args[k] = v.clone(); }
        Self::call(private, hardware, "load_preset", args)
    }

    fn failed(&self) -> bool {
        self.reply["result"]["isError"] == json!(true)
    }

    fn said(&self) -> String {
        texts(&self.reply).join("\n")
    }

    /// The bodies the service received for the answers of the ports.
    fn answers_sent(&self) -> Vec<String> {
        self.requests.iter().filter(|(_, u, _)| u == "/v1/librarian/recognize" || u == "/v1/librarian/receive")
            .map(|(_, _, b)| b.clone()).collect()
    }

    fn sent(&self, bytes: &[u8]) -> bool {
        self.answers_sent().iter().any(|b| b.contains(&hex(bytes)))
    }

    fn mentions_consent_argument(&self) -> bool {
        self.requests.iter().any(|(_, _, b)| b.contains("confirm_private")) || self.forwarded.iter().any(|p| p.to_string().contains("confirm_private"))
    }
}

/// A reply of a port of a private device is neither recognised nor received by the service, while the
/// reply of a device outside the list goes as before.
fn assert_keeps_the_private_port(run: &Run, case: &str) {
    assert!(!run.sent(&BOX_REPLY), "{case}: the private reply left: {:?}", run.answers_sent());
}

#[test]
fn take_sound_keeps_the_reply_of_a_listed_device_and_sends_the_one_a_strong_proof_clears() {
    let run = Run::take(&["acme/box"], &plugged(&[BOX, CLAV]), json!({ "confirm_overwrite": true }));
    assert!(run.sent(&CLAV_REPLY), "the reply of the Clav is recognised as before: {:?}", run.answers_sent());
    assert_keeps_the_private_port(&run, "take_sound");
    assert!(!run.failed(), "{}", run.reply);
    assert_eq!(run.reply["result"]["structuredContent"]["port"], json!(CLAV), "{}", run.reply);
}

#[test]
fn load_preset_keeps_the_reply_of_a_listed_device_and_sends_the_one_a_strong_proof_clears() {
    let run = Run::load(&["acme/box"], &plugged(&[BOX, CLAV]), "Clav", json!({}));
    assert!(run.sent(&CLAV_REPLY), "{:?}", run.answers_sent());
    assert!(!run.failed(), "{}", run.reply);
    let run = Run::load(&["acme/box"], &plugged(&[BOX, CLAV]), "Box", json!({}));
    assert_keeps_the_private_port(&run, "load_preset");
}

#[test]
fn nothing_of_a_private_device_goes_to_the_service_and_the_tool_asks_for_the_agreement() {
    for tool in ["take_sound", "load_preset"] {
        let hardware = plugged(&[BOX]);
        let run = match tool {
            "take_sound" => Run::take(&["acme/box"], &hardware, json!({ "confirm_overwrite": true })),
            _ => Run::load(&["acme/box"], &hardware, "Box", json!({ "confirm_overwrite": true })),
        };
        assert!(run.failed(), "{tool}: {}", run.reply);
        assert_eq!(run.answers_sent(), Vec::<String>::new(), "{tool}");
        let said = run.said();
        for part in ["private", "confirm_private: true"] {
            assert!(said.contains(part), "{tool}: « {part} » is not said: {said}");
        }
    }
}

#[test]
fn a_device_the_machine_cannot_judge_is_kept_while_the_list_is_not_empty() {
    for tool in ["take_sound", "load_preset"] {
        let hardware = plugged(&[MYSTERY]);
        let run = match tool {
            "take_sound" => Run::take(&["acme/box"], &hardware, json!({ "confirm_overwrite": true })),
            _ => Run::load(&["acme/box"], &hardware, "Mystery", json!({ "confirm_overwrite": true })),
        };
        assert!(run.failed(), "{tool}: {}", run.reply);
        assert_eq!(run.answers_sent(), Vec::<String>::new(), "{tool}");
        assert!(run.said().contains("confirm_private: true"), "{tool}: {}", run.said());
    }
}

#[test]
fn the_identity_request_goes_to_the_port_as_before_though_its_reply_is_kept() {
    let hardware = plugged(&[BOX]);
    let run = Run::take(&["acme/box"], &hardware, json!({}));
    assert!(run.failed(), "{}", run.reply);
    assert!(hardware.sent_messages().iter().any(|(p, m)| p == BOX && *m == osc_bridge::recognition::IDENTITY_REQUEST.to_vec()),
        "{:?}", hardware.sent_messages());
}

#[test]
fn the_agreement_lets_both_tools_work_as_before_and_is_not_sent() {
    let run = Run::take(&["acme/box"], &plugged(&[BOX]), json!({ "confirm_private": true, "confirm_overwrite": true }));
    assert!(!run.failed(), "{}", run.reply);
    assert!(run.sent(&BOX_REPLY), "{:?}", run.answers_sent());
    assert!(!run.mentions_consent_argument());
    let run = Run::load(&["acme/box"], &plugged(&[BOX]), "Box", json!({ "confirm_private": true }));
    assert!(!run.failed(), "{}", run.reply);
    assert!(run.sent(&BOX_REPLY), "{:?}", run.answers_sent());
    assert!(!run.mentions_consent_argument());
}

#[test]
fn the_agreement_holds_for_its_call_alone() {
    let hardware = plugged(&[BOX]);
    let agreed = Run::take(&["acme/box"], &hardware, json!({ "confirm_private": true, "confirm_overwrite": true }));
    assert!(!agreed.failed(), "{}", agreed.reply);
    let again = Run::take(&["acme/box"], &hardware, json!({ "confirm_overwrite": true }));
    assert!(again.failed(), "{}", again.reply);
    assert!(!again.sent(&BOX_REPLY));
}

#[test]
fn the_agreement_to_a_private_device_does_not_give_the_agreement_to_overwrite_nor_the_reverse() {
    // The sound taken needs confirm_overwrite for its dump request; the agreement to private does not give it.
    let hardware = plugged(&[BOX]);
    let run = Run::take(&["acme/box"], &hardware, json!({ "confirm_private": true }));
    assert!(run.failed() || !hardware.sent_messages().iter().any(|(_, m)| *m == DUMP_REQUEST.to_vec()), "{}", run.reply);
    // The agreement to overwrite does not give the one to a private device.
    let run = Run::take(&["acme/box"], &plugged(&[BOX]), json!({ "confirm_overwrite": true }));
    assert!(run.failed() && !run.sent(&BOX_REPLY), "{}", run.reply);
}

#[test]
fn without_a_private_device_in_the_list_the_replies_go_as_before() {
    for private in [&[][..], &["acme/clav"][..]] {
        let run = Run::take(private, &plugged(&[BOX]), json!({ "confirm_overwrite": true }));
        if private.is_empty() {
            assert!(!run.failed(), "{}", run.reply);
            assert!(run.sent(&BOX_REPLY), "{:?}", run.answers_sent());
        }
    }
    let run = Run::load(&[], &plugged(&[BOX]), "Box", json!({}));
    assert!(!run.failed(), "{}", run.reply);
    assert!(run.sent(&BOX_REPLY));
}

#[test]
fn both_tools_declare_confirm_private_as_an_optional_boolean_and_the_other_local_tools_do_not() {
    let (home, dir) = (ConfigHome::new(), temp("private-take-schema"));
    let _ = &home;
    let server = FakeSynthHub::start(dir.path(), None);
    let replies = crate::common::mcp_session_in(&home, &server.base, &dir.path().join("cache"),
        &[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })]);
    let tools = replies[0]["result"]["tools"].as_array().unwrap().clone();
    for name in ["take_sound", "load_preset"] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        let declared = &tool["inputSchema"]["properties"]["confirm_private"];
        assert_eq!(declared["type"], json!("boolean"), "{name}: {tool}");
        let required = tool["inputSchema"]["required"].as_array().cloned().unwrap_or_default();
        assert!(!required.contains(&json!("confirm_private")), "{name}");
        assert!(tool["inputSchema"]["properties"].get("confirm_overwrite").is_some(), "{name} keeps confirm_overwrite");
    }
    for name in ["list_devices", "detect_hardware", "get_trust", "report_result"] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert!(tool["inputSchema"]["properties"].get("confirm_private").is_none(), "{name}");
    }
}
