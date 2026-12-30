//! What a 0.8 sheet describes and the engine does not play: the sheet loads, a call sends
//! nothing and answers `/bridge/fault` naming what is not played, and the warnings given when the
//! sheet is loaded say it before any send. The same for a command or a parameter whose sheet
//! gives no message on a MIDI device, and for a command whose script cannot run. No socket, no
//! MIDI port.

use crate::common::{files, temp, tool_call};
use crate::control_ways::{call_prepared, loaded, refused, sent};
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

/// A MIDI driver at `/box` holding `commands`, with the SysEx header F0 7D when `header`.
fn midi_box(header: bool, commands: Value) -> Value {
    let mut d = json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json",
        "device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},
        "capabilities":["lua"],
        "commands":commands});
    if header {
        d["sysex"] = json!({"header":[240,125]});
    }
    d
}

fn value() -> Value {
    json!([{"name":"v","type":"u7"}])
}

fn osc_way() -> Value {
    json!([{"ctrlType":"osc","path":"/live/play","args":[]}])
}

/// Commands the sheet gives no message, beside commands it gives one.
fn incomplete(header: bool) -> Value {
    midi_box(
        header,
        json!([
            {"osc":"/unframed"},
            {"osc":"/unframed_valued","args":value()},
            {"osc":"/unframed_osc","ways":osc_way()},
            {"osc":"/empty_valued","args":value(),"frame":[]},
            {"osc":["/empty_captured/",{"capture":"n"}],"frame":[]},
            {"osc":"/empty_bare","frame":[]},
            {"osc":"/whole","args":value(),"frame":[240,126,{"arg":"v"},247]},
            {"osc":"/scripted","frame":[240,126,1,247],"script":"return ..."}
        ]),
    )
}

/// The fault of a call that sends nothing says why the sheet gives no message.
#[track_caller]
fn refused_for_its_message(d: &osc_bridge::Device, address: &str, args: &[i32]) {
    let why = refused(d, address, args);
    assert!(
        !why.is_empty() && !why.contains("unknown address") && !why.contains("missing arg"),
        "{address} {args:?}: {why}"
    );
}

#[test]
fn a_command_without_a_frame_or_script_sends_nothing_and_is_a_fault() {
    for header in [true, false] {
        let d = loaded(incomplete(header));
        refused_for_its_message(&d, "/box/unframed", &[]);
        refused_for_its_message(&d, "/box/unframed_valued", &[5]);
        refused_for_its_message(&d, "/box/unframed_osc", &[]);
    }
}

#[test]
fn a_command_with_an_empty_frame_that_takes_a_value_sends_nothing_and_is_a_fault() {
    for header in [true, false] {
        let d = loaded(incomplete(header));
        refused_for_its_message(&d, "/box/empty_valued", &[5]);
        refused_for_its_message(&d, "/box/empty_captured/3", &[]);
    }
}

#[test]
fn a_command_with_an_empty_frame_and_no_header_sends_nothing_and_is_a_fault() {
    refused_for_its_message(&loaded(incomplete(false)), "/box/empty_bare", &[]);
}

#[test]
fn a_command_with_an_empty_frame_and_no_value_sends_the_header_and_its_end() {
    assert_eq!(
        sent(&loaded(incomplete(true)), "/box/empty_bare", &[]),
        [vec![0xF0, 125, 0xF7]]
    );
}

#[test]
fn the_other_commands_of_an_incomplete_sheet_are_sent() {
    let d = loaded(incomplete(false));
    assert_eq!(sent(&d, "/box/whole", &[5]), [vec![0xF0, 126, 5, 0xF7]]);
    assert_eq!(sent(&d, "/box/scripted", &[]), [vec![0xF0, 126, 1, 0xF7]]);
}

#[test]
fn a_command_whose_script_cannot_run_sends_nothing_and_is_a_fault() {
    let d = loaded(incomplete(false));
    // A dispatch whose script engine did not start.
    let (frames, faults) = call_prepared(&d, "/box/scripted", &[], |s| {
        s.scripts = Default::default();
    });
    assert!(frames.is_empty(), "the untreated frame left: {frames:?}");
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert_eq!(faults[0].0, "/box/scripted");
    assert!(faults[0].1.contains("script engine"), "{faults:?}");
}

/// A MIDI driver with a header whose parameter frames are `set` and `get` (absent when null).
fn parameters(set: Value, get: Value) -> Value {
    let mut d = json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json",
        "device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},
        "sysex":{"header":[240,125]},
        "params":{"value_type":"u7","set_frame":set,"get_frame":get,"entries":[
            {"osc":"/level","scale":[0,127],"ways":[{"ctrlType":"sysex","pr":1,"p":2}]}]}});
    let params = d["params"].as_object_mut().unwrap();
    params.retain(|_, v| !v.is_null());
    d
}

#[test]
fn writing_a_parameter_with_an_empty_set_frame_sends_nothing_and_is_a_fault() {
    let d = loaded(parameters(json!([]), json!([1, 247])));
    refused_for_its_message(&d, "/box/level", &[5]);
    assert_eq!(sent(&d, "/box/param/get", &[1, 2, 0, 0]).len(), 1);
}

#[test]
fn reading_a_parameter_with_an_empty_get_frame_sends_nothing_and_is_a_fault() {
    let d = loaded(parameters(json!([2, {"arg":"val"}, 247]), json!([])));
    refused_for_its_message(&d, "/box/param/get", &[1, 2, 0, 0]);
    assert_eq!(sent(&d, "/box/level", &[5]).len(), 1);
}

/// The warning lines of `inspect` and those of the start of the bridge.
pub(crate) fn load_warnings(document: &Value) -> [Vec<String>; 2] {
    let start = osc_bridge::runtime::fault_lines(&loaded(document.clone()));
    [warnings(document), start]
}

#[test]
fn loading_a_sheet_warns_of_each_command_without_a_message() {
    for header in [true, false] {
        for lines in load_warnings(&incomplete(header)) {
            for command in [
                "/box/unframed:",
                "/box/unframed_valued",
                "/box/unframed_osc",
                "/box/empty_valued",
                "/box/empty_captured",
            ] {
                warns(&lines, command, "WARN");
            }
            assert_eq!(
                lines.iter().any(|l| l.contains("/box/empty_bare")),
                !header,
                "header {header}: {lines:#?}"
            );
            for played in ["/box/whole", "/box/scripted"] {
                assert!(!lines.iter().any(|l| l.contains(played)), "{lines:#?}");
            }
        }
    }
}

#[test]
fn loading_a_sheet_warns_of_an_empty_set_frame_and_not_of_an_empty_get_frame() {
    for lines in load_warnings(&parameters(json!([]), json!([1, 247]))) {
        warns(&lines, "Box", "set_frame");
    }
    for lines in load_warnings(&parameters(json!([2, {"arg":"val"}, 247]), json!([]))) {
        assert!(lines.is_empty(), "{lines:#?}");
    }
}

/// The `mode` `list_routes` gives each command of `document`.
fn modes(document: &Value) -> Vec<(String, String)> {
    let r = answer(document, "list_routes");
    r["commands"]
        .as_array()
        .unwrap_or_else(|| panic!("{r}"))
        .iter()
        .map(|c| {
            (
                c["address"].as_str().unwrap().to_string(),
                c["mode"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn list_routes_keeps_a_command_without_a_message_with_the_mode_none() {
    for header in [true, false] {
        let bare = if header { "frame (MIDI/SysEx)" } else { "none" };
        let expected = [
            ("/box/unframed", "none"),
            ("/box/unframed_valued", "none"),
            ("/box/unframed_osc", "none"),
            ("/box/empty_valued", "none"),
            ("/box/empty_captured/{n}", "none"),
            ("/box/empty_bare", bare),
            ("/box/whole", "frame (MIDI/SysEx)"),
            ("/box/scripted", "frame (MIDI/SysEx)"),
        ]
        .map(|(a, m)| (a.to_string(), m.to_string()));
        assert_eq!(modes(&incomplete(header)), expected, "header {header}");
    }
}

#[test]
fn list_routes_gives_the_mode_none_to_a_midi_command_that_only_writes_an_osc_forward() {
    let d = json!({"$schema":crate::common::D05,
        "device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},
        "commands":[{"osc":"/play","forward":{"path":"/transport/play","args":[]}}]});
    assert_eq!(modes(&d), [("/box/play".to_string(), "none".to_string())]);
    refused_for_its_message(&loaded(d), "/box/play", &[]);
}
