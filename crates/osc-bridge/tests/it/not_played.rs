//! What a 0.8 sheet describes and the engine does not play: the sheet loads, a call sends
//! nothing and answers `/bridge/fault` naming what is not played, and the warnings given when the
//! sheet is loaded say it before any send. No socket, no MIDI port.

use crate::common::{files, temp, tool_call};
use crate::control_ways::{loaded, refused, sent};
use osc_bridge::commands;
use serde_json::{json, Value};

/// A way with a byte order, a playable way written after it.
fn swapped() -> Value {
    json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"cc_params":{"channel":0,"entries":[{"osc":"/swapped","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,1],"value_bits":14,"byte_order":"lsb_first"}]},{"osc":"/later","scale":[0,127],"ways":[{"ctrlType":"nrpn","ctrlIndex":[3,2],"value_bits":14,"byte_order":"lsb_first"},{"ctrlType":"cc","ctrlIndex":[74]}]}]}})
}

/// Commands with an s7, an s14 and a u7 argument.
fn signed_arguments() -> Value {
    json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"commands":[{"osc":"/pan","args":[{"name":"v","type":"s7"}],"frame":[240,125,{"arg":"v"},247]},{"osc":"/tune","args":[{"name":"v","type":"s14"}],"frame":[240,125,{"arg":"v","encoding":"u14_msb"},{"arg":"v","encoding":"u14_lsb"},247]},{"osc":"/gain","args":[{"name":"v","type":"u7"}],"frame":[240,125,{"arg":"v"},247]}]})
}

/// A trigger held to a context, another that holds everywhere.
fn held_triggers() -> Value {
    json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"contexts":{"mode":{"values":[{"id":"single"},{"id":"multi"}]}},"triggers":{"entries":[{"osc":"/drum/kick","sound":"Kick","note_range":[36,36],"note":36,"in":{"mode":["multi"]}},{"osc":"/drum/snare","sound":"Snare","note_range":[38,38],"note":38}]}})
}

/// Everything above in one sheet, with an NRPN and an RPN of unknown width.
fn everything() -> Value {
    json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"contexts":{"mode":{"values":[{"id":"single"},{"id":"multi"}]}},"cc_params":{"channel":0,"entries":[{"osc":"/swapped","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,1],"value_bits":14,"byte_order":"lsb_first"}]},{"osc":"/wide","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,4],"value_bits":"unknown"}]},{"osc":"/counted","ways":[{"ctrlType":"rpn","ctrlIndex":[0,1],"value_bits":"unknown","range":[0,100]}]},{"osc":"/plain","ways":[{"ctrlType":"cc","ctrlIndex":[7]}]}]},"commands":[{"osc":"/pan","args":[{"name":"v","type":"s7"}],"frame":[240,125,{"arg":"v"},247]},{"osc":"/tune","args":[{"name":"v","type":"s14"}],"frame":[240,125,{"arg":"v","encoding":"u14_msb"},{"arg":"v","encoding":"u14_lsb"},247]},{"osc":"/gain","args":[{"name":"v","type":"u7"}],"frame":[240,125,{"arg":"v"},247]}],"triggers":{"entries":[{"osc":"/drum/kick","sound":"Kick","note_range":[36,36],"note":36,"in":{"mode":["multi"]}},{"osc":"/drum/snare","sound":"Snare","note_range":[38,38],"note":38}]}})
}

#[test]
fn a_way_with_a_byte_order_sends_nothing_and_the_fault_names_it() {
    let why = refused(&loaded(swapped()), "/box/swapped", &[5]);
    assert!(why.contains("byte_order"), "{why}");
}

#[test]
fn a_playable_way_written_after_a_way_with_a_byte_order_is_played() {
    assert_eq!(
        sent(&loaded(swapped()), "/box/later", &[5]),
        [vec![0xB0, 74, 5]]
    );
}

#[test]
fn a_command_with_an_s7_or_s14_argument_sends_nothing_over_midi_and_the_fault_names_the_type() {
    let d = loaded(signed_arguments());
    for (address, ty) in [("/box/pan", "s7"), ("/box/tune", "s14")] {
        for value in [-1, 5] {
            let why = refused(&d, address, &[value]);
            assert!(why.contains(ty), "{address} {value}: {why}");
        }
    }
    assert_eq!(sent(&d, "/box/gain", &[5]), [vec![0xF0, 125, 5, 0xF7]]);
}

#[test]
fn a_trigger_held_to_a_context_sends_nothing_and_the_fault_names_the_context_key() {
    let d = loaded(held_triggers());
    let why = refused(&d, "/box/drum/kick", &[100]);
    assert!(why.contains("`in`"), "{why}");
    assert_eq!(sent(&d, "/box/drum/snare", &[100]), [vec![0x90, 38, 100]]);
}

/// The warning lines `inspect` gives when it loads `document`.
fn warnings(document: &Value) -> Vec<String> {
    warnings_of_set(document, None)
}

/// The warning lines `inspect` gives when it loads `document` beside the maker's `profile`.
fn warnings_of_set(document: &Value, profile: Option<&Value>) -> Vec<String> {
    let root = temp("not-played");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    if let Some(profile) = profile {
        files(root.path(), &[("acme/_profile.json", &profile.to_string())]);
    }
    let (mut out, mut err) = (Vec::new(), Vec::new());
    commands::inspect(&root.path().join("acme/box.json"), &mut out, &mut err)
        .unwrap_or_else(|e| panic!("{e:#}"));
    String::from_utf8(err)
        .unwrap()
        .lines()
        .filter(|l| l.contains("WARN"))
        .map(str::to_string)
        .collect()
}

#[track_caller]
fn warns(lines: &[String], about: &str, what: &str) {
    assert!(
        lines.iter().any(|l| l.contains(about) && l.contains(what)),
        "{about} {what}: {lines:#?}"
    );
}

#[test]
fn loading_a_sheet_warns_of_each_way_argument_and_trigger_that_is_not_played() {
    let lines = warnings(&everything());
    warns(&lines, "swapped", "byte_order");
    warns(&lines, "wide", "unknown");
    warns(&lines, "counted", "unknown");
    warns(&lines, "pan", "s7");
    warns(&lines, "tune", "s14");
    warns(&lines, "drum/kick", "`in`");
    for played in ["plain", "gain", "drum/snare"] {
        assert!(
            !lines.iter().any(|l| l.contains(played)),
            "{played} is played: {lines:#?}"
        );
    }
}

/// An OSC software whose reply and subscription with a blob are not played, beside ones that are.
fn blob_messages() -> Value {
    json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json",
        "device":{"name":"Box","vendor":"Acme","osc_prefix":"/box","kind":"software",
            "transport":{"kind":"osc","host":"127.0.0.1","port":9000,"reply_port":9001}},
        "replies":[
            {"ways":[{"ctrlType":"osc","path":"/live/dump","args":[{"type":"blob","name":"data"}],"transmit":"absolute","recognize":"none"}],
             "emit":{"ctrlType":"osc","path":"/box/dump","args":[{"type":"blob","name":"data"}]}},
            {"ways":[{"ctrlType":"osc","path":"/live/volume","args":[{"type":"int32","name":"v"}],"transmit":"absolute","recognize":"none"}],
             "emit":{"ctrlType":"osc","path":"/box/volume","args":[{"type":"int32","name":"v"}]}}],
        "subscriptions":[
            {"on":"startup","ways":[{"ctrlType":"osc","path":"/live/listen/raw","args":[{"type":"blob","const":[1,2]}]}]},
            {"on":"startup","ways":[{"ctrlType":"osc","path":"/live/listen/tempo","args":[]}]}]})
}

#[test]
fn loading_a_sheet_warns_of_each_reply_and_subscription_that_is_not_played() {
    let lines = warnings(&blob_messages());
    warns(&lines, "/box/dump", "blob");
    warns(&lines, "/live/listen/raw", "blob");
    for played in ["/box/volume", "/live/listen/tempo"] {
        assert!(
            !lines.iter().any(|l| l.contains(played)),
            "{played} is played: {lines:#?}"
        );
    }
}

#[test]
fn a_set_read_in_0_8_warns_of_a_0_7_reply_that_loses_the_message_it_emits() {
    // A reply with a script has no `emit` in 0.8: beside a 0.8 profile it reports nothing.
    let sheet = json!({"$schema":"https://w3id.org/osd/0.7/device.schema.json",
        "device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},
        "programs":{"profile":"acme"},
        "capabilities":["lua"],
        "replies":[
            {"match_frame":[240,125,6,{"capture":"page"},247],"emit_osc":"/page/switched","emit_args":[{"capture":"page"}],"script":"return ctx"},
            {"match_frame":[240,125,7,{"capture":"v"},247],"emit_osc":"/volume","emit_args":[{"capture":"v"}]}]});
    for (version, lost) in [("0.7", false), ("0.8", true)] {
        let profile = json!({"$schema":format!("https://w3id.org/osd/{version}/profile.schema.json"),
            "programs":{"banks":[{"name":"A","size":100}]}});
        let lines = warnings_of_set(&sheet, Some(&profile));
        assert_eq!(
            lines.iter().any(|l| l.contains("/page/switched")),
            lost,
            "{version}: {lines:#?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("/volume")),
            "{version}: {lines:#?}"
        );
    }
}

/// One offline MCP call on the sheet `document`, its structured result.
fn answer(document: &Value, tool: &str) -> Value {
    let root = temp("not-played-mcp");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input = format!("{}\n", tool_call(1, tool, json!({ "device": "acme/box" })));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        input.as_bytes(),
        &mut out,
        &crate::common::refusing("not_played"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    assert_ne!(reply["result"]["isError"], json!(true), "{reply}");
    reply["result"]["structuredContent"].clone()
}

#[test]
fn a_control_of_unknown_width_is_listed_with_the_range_the_sheet_gives_and_without_one_when_it_gives_none(
) {
    let listed = json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"role_vocabulary":"1","cc_params":{"channel":0,"entries":[{"osc":"/bare","role":{"parts":[{"part":"filter"}],"setting":"cutoff"},"ways":[{"ctrlType":"nrpn","ctrlIndex":[1,2],"value_bits":"unknown"}]},{"osc":"/ranged","role":{"parts":[{"part":"filter"}],"setting":"resonance"},"ways":[{"ctrlType":"nrpn","ctrlIndex":[1,3],"value_bits":"unknown","range":[-100,100]}]}]}});
    for (tool, list, key) in [
        ("list_routes", "cc_params", "address"),
        ("list_controls", "controls", "role"),
    ] {
        let r = answer(&listed, tool);
        let entries = r[list].as_array().unwrap_or_else(|| panic!("{tool}: {r}"));
        let of = |name: &str| {
            entries
                .iter()
                .find(|e| e[key].as_str().is_some_and(|v| v.ends_with(name)))
                .unwrap_or_else(|| panic!("{tool} {name}: {r}"))
        };
        let (bare, ranged) = if key == "role" {
            (of("/Filter/Cutoff"), of("/Filter/Resonance"))
        } else {
            (of("/bare"), of("/ranged"))
        };
        assert!(bare["range"].is_null(), "{tool}: {bare}");
        assert_eq!(ranged["range"], json!([-100, 100]), "{tool}: {ranged}");
    }
}
