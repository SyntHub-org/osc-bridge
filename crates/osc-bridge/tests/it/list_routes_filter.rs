//! `list_routes` of the local server takes `filter` and `limit`, with the sense they have on the
//! service, and says in `remaining` how many retained routes of each list it does not give. No MIDI
//! port, no network: one offline session on a folder of drivers per call.

use crate::common::{files, temp, tool_call};
use serde_json::{json, Value};

const D07: &str = "https://w3id.org/osd/0.7/device.schema.json";
const LISTS: [&str; 4] = ["commands", "cc_params", "params", "triggers"];

fn cc(osc: &str, number: u8, extra: Value) -> Value {
    let mut entry = json!({ "osc": osc, "ways": [{ "ctrlType": "cc", "ctrlIndex": [number], "range": [0, 127] }] });
    for (k, v) in extra.as_object().unwrap() {
        entry[k] = v.clone();
    }
    entry
}

fn param(osc: &str, p: u8, extra: Value) -> Value {
    let mut entry = json!({ "osc": osc, "ways": [{ "ctrlType": "sysex", "p": p, "range": [0, 99] }] });
    for (k, v) in extra.as_object().unwrap() {
        entry[k] = v.clone();
    }
    entry
}

fn command(osc: &str, args: &[&str]) -> Value {
    let args: Vec<Value> = args.iter().map(|name| json!({ "name": name, "type": "int" })).collect();
    json!({ "osc": osc, "args": args, "frame": [240, 1, 247] })
}

fn trigger(osc: &str, sound: &str, section: &str, note: u8) -> Value {
    json!({ "osc": osc, "sound": sound, "section": section, "channel": 9, "note_range": [note, note], "note": note })
}

fn driver(commands: Value, cc_params: Value, params: Value, triggers: Value) -> Value {
    json!({
        "$schema": D07,
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "commands": commands,
        "cc_params": { "channel": 0, "entries": cc_params },
        "params": { "value_type": "u7", "get_frame": [240, 1, { "arg": "p" }, 247],
            "set_frame": [240, 2, { "arg": "p" }, { "arg": "val" }, 247], "entries": params },
        "triggers": { "entries": triggers },
    })
}

/// One driver whose texts each carry a word of their own.
fn worded() -> Value {
    driver(
        json!([command("/panic", &["intensity"]), command("/reset/all", &["velocity"])]),
        json!([
            cc("/filter/cutoff", 74, json!({ "title": "Brillance" })),
            cc("/amp/level", 7, json!({ "description": "Overall Loudness of the patch" })),
            cc("/mod/depth", 1, json!({ "value_description": "0: Nebula, 127: Comet" })),
            cc("/macro/one", 20, json!({ "possible_meanings": [{ "title": "Shimmer" }, { "title": "Gravel" }] })),
            cc("/pan", 10, json!({ "section": "Zanzibar" })),
        ]),
        json!([
            param("/eq/tilt", 3, json!({ "title": "Quasar" })),
            param("/eq/mid", 4, json!({ "description": "Honky midrange" })),
        ]),
        json!([trigger("/kick", "Thunder", "Percussion", 36), trigger("/clap", "Snap", "Hands", 39)]),
    )
}

fn call(document: &Value, args: Value) -> Value {
    let root = temp("routes-filter");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let mut arguments = json!({ "device": "acme/box" });
    for (k, v) in args.as_object().unwrap() {
        arguments[k] = v.clone();
    }
    let input = format!("{}\n", tool_call(1, "list_routes", arguments));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(opts, input.as_bytes(), &mut out, &crate::common::refusing("list_routes_filter")).unwrap();
    let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    reply["result"].clone()
}

fn answer(document: &Value, args: Value) -> Value {
    let r = call(document, args);
    assert_ne!(r["isError"], json!(true), "{r}");
    r["structuredContent"].clone()
}

/// The addresses of each list of an answer, in the order it gives them.
fn addresses(answer: &Value) -> [Vec<String>; 4] {
    LISTS.map(|list| {
        answer[list].as_array().unwrap_or_else(|| panic!("no {list} in {answer}")).iter()
            .map(|r| r["address"].as_str().unwrap().to_string()).collect()
    })
}

fn found(filter: &str) -> [Vec<String>; 4] {
    addresses(&answer(&worded(), json!({ "filter": filter })))
}

fn expected(lists: [&[&str]; 4]) -> [Vec<String>; 4] {
    lists.map(|l| l.iter().map(|a| a.to_string()).collect())
}

// ---- where the filter looks -------------------------------------------------

#[test]
fn a_filter_finds_a_command_by_its_address_without_the_prefix() {
    assert_eq!(found("reset"), expected([&["/box/reset/all"], &[], &[], &[]]));
    assert_eq!(found("panic"), expected([&["/box/panic"], &[], &[], &[]]));
}

#[test]
fn a_filter_finds_a_command_by_the_name_of_one_of_its_arguments() {
    assert_eq!(found("velocity"), expected([&["/box/reset/all"], &[], &[], &[]]));
    assert_eq!(found("intensity"), expected([&["/box/panic"], &[], &[], &[]]));
}

#[test]
fn a_filter_finds_a_cc_setting_by_its_address_title_description_value_description_and_meaning_titles() {
    for (filter, address) in [("cutoff", "/box/filter/cutoff"), ("brillance", "/box/filter/cutoff"),
        ("loudness", "/box/amp/level"), ("nebula", "/box/mod/depth"), ("comet", "/box/mod/depth"),
        ("shimmer", "/box/macro/one"), ("gravel", "/box/macro/one")] {
        assert_eq!(found(filter), expected([&[], &[address], &[], &[]]), "{filter}");
    }
}

#[test]
fn a_filter_finds_a_sysex_setting_by_its_address_title_and_description() {
    for (filter, address) in [("tilt", "/box/eq/tilt"), ("quasar", "/box/eq/tilt"), ("honky", "/box/eq/mid")] {
        assert_eq!(found(filter), expected([&[], &[], &[address], &[]]), "{filter}");
    }
}

#[test]
fn a_filter_finds_a_trigger_by_its_address_sound_and_section() {
    for (filter, address) in [("kick", "/box/kick"), ("thunder", "/box/kick"), ("percussion", "/box/kick"),
        ("snap", "/box/clap"), ("hands", "/box/clap")] {
        assert_eq!(found(filter), expected([&[], &[], &[], &[address]]), "{filter}");
    }
}

#[test]
fn a_filter_applies_to_the_four_lists_at_once() {
    let d = driver(
        json!([command("/zap", &["amount"]), command("/other", &[])]),
        json!([cc("/cc/zap", 3, json!({})), cc("/cc/plain", 4, json!({}))]),
        json!([param("/px/zap", 5, json!({})), param("/px/plain", 6, json!({}))]),
        json!([trigger("/zapper", "Zap", "Fx", 40), trigger("/tom", "Tom", "Drums", 41)]),
    );
    assert_eq!(addresses(&answer(&d, json!({ "filter": "zap" }))),
        expected([&["/box/zap"], &["/box/cc/zap"], &["/box/px/zap"], &["/box/zapper"]]));
}

#[test]
fn a_filter_does_not_read_the_device_prefix() {
    assert_eq!(found("box"), expected([&[], &[], &[], &[]]));
}

#[test]
fn a_filter_does_not_read_the_section_of_a_setting() {
    assert_eq!(found("zanzibar"), expected([&[], &[], &[], &[]]));
}

// ---- how the filter is read -------------------------------------------------

#[test]
fn a_filter_ignores_case_and_surrounding_spaces() {
    for filter in ["BRILLANCE", "bRiLLance", "  brillance  ", "\tBrillance\n"] {
        assert_eq!(found(filter), expected([&[], &["/box/filter/cutoff"], &[], &[]]), "{filter:?}");
    }
}

#[test]
fn an_empty_or_blank_filter_is_no_filter() {
    let all = addresses(&answer(&worded(), json!({})));
    for filter in ["", "   "] {
        assert_eq!(addresses(&answer(&worded(), json!({ "filter": filter }))), all, "{filter:?}");
    }
}

#[test]
fn a_filter_nothing_carries_gives_the_four_lists_empty_without_error() {
    assert_eq!(found("no-such-word-anywhere"), expected([&[], &[], &[], &[]]));
}

// ---- the limit --------------------------------------------------------------

/// Eight CC settings, seven SysEx settings, six commands and three triggers, every address carrying "osc".
fn many() -> Value {
    driver(
        (0..6).map(|n| command(&format!("/osc/cmd{n}"), &[])).collect(),
        (0..8).map(|n| cc(&format!("/osc/cc{n}"), n + 20, json!({}))).collect(),
        (0..7).map(|n| param(&format!("/osc/px{n}"), n + 1, json!({}))).collect(),
        (0..3).map(|n| trigger(&format!("/osc/t{n}"), "Hit", "Kit", 36 + n)).collect(),
    )
}

fn first(kind: &str, n: usize) -> Vec<String> {
    (0..n).map(|i| format!("/box/osc/{kind}{i}")).collect()
}

fn firsts(commands: usize, cc: usize, px: usize, t: usize) -> [Vec<String>; 4] {
    [first("cmd", commands), first("cc", cc), first("px", px), first("t", t)]
}

#[test]
fn a_limit_bounds_each_of_the_four_lists_separately_in_the_drivers_order() {
    assert_eq!(addresses(&answer(&many(), json!({ "limit": 2 }))), firsts(2, 2, 2, 2));
    assert_eq!(addresses(&answer(&many(), json!({ "limit": 7 }))), firsts(6, 7, 7, 3));
}

#[test]
fn a_limit_applies_after_the_filter() {
    let d = driver(
        json!([]),
        json!([cc("/a/one", 1, json!({})), cc("/osc/two", 2, json!({})), cc("/a/three", 3, json!({})),
               cc("/osc/four", 4, json!({})), cc("/osc/five", 5, json!({}))]),
        json!([]), json!([]),
    );
    assert_eq!(addresses(&answer(&d, json!({ "filter": "osc", "limit": 2 })))[1], ["/box/osc/two", "/box/osc/four"]);
}

#[test]
fn a_filter_without_a_limit_gives_at_most_five_routes_per_list() {
    assert_eq!(addresses(&answer(&many(), json!({ "filter": "osc" }))), firsts(5, 5, 5, 3));
}

#[test]
fn without_filter_nor_limit_every_route_is_given() {
    assert_eq!(addresses(&answer(&many(), json!({}))), firsts(6, 8, 7, 3));
}

#[test]
fn a_limit_above_five_with_a_filter_gives_what_was_asked() {
    assert_eq!(addresses(&answer(&many(), json!({ "filter": "osc", "limit": 8 }))), firsts(6, 8, 7, 3));
}

#[test]
fn a_local_answer_has_no_byte_bound_and_gives_as_many_routes_as_the_limit_asks() {
    let long = "a very long name of a drum sound ".repeat(40);
    let triggers: Value = (0..400).map(|n| trigger(&format!("/hit/{n}"), &long, "Kit", 36)).collect();
    let d = driver(json!([]), json!([]), json!([]), triggers);
    let lists = addresses(&answer(&d, json!({ "limit": 400 })));
    assert_eq!(lists[3].len(), 400);
    assert_eq!(addresses(&answer(&d, json!({ "limit": 399 })))[3].len(), 399);
}

#[test]
fn a_limit_that_is_not_a_whole_number_of_at_least_one_is_refused() {
    for limit in [json!(0), json!(-1), json!(2.5), json!("3"), json!(true)] {
        let r = call(&many(), json!({ "limit": limit }));
        assert_eq!(r["isError"], json!(true), "{limit}: {r}");
        assert!(r["content"].to_string().contains("limit"), "{limit}: the refusal names the argument: {r}");
    }
}

// ---- what is not given ------------------------------------------------------

fn remaining(commands: u64, cc: u64, params: u64, triggers: u64) -> Value {
    json!({ "commands": commands, "cc_params": cc, "params": params, "triggers": triggers, "performance": 0 })
}

#[test]
fn remaining_counts_the_routes_the_limit_holds_back_in_each_list() {
    assert_eq!(answer(&many(), json!({ "limit": 2 }))["remaining"], remaining(4, 6, 5, 1));
    assert_eq!(answer(&many(), json!({ "limit": 7 }))["remaining"], remaining(0, 1, 0, 0));
}

#[test]
fn remaining_counts_only_the_routes_the_filter_retained() {
    let d = driver(
        json!([command("/osc/a", &[]), command("/plain", &[])]),
        json!([cc("/osc/one", 1, json!({})), cc("/osc/two", 2, json!({})), cc("/plain", 3, json!({}))]),
        json!([param("/plain", 1, json!({}))]), json!([]),
    );
    assert_eq!(answer(&d, json!({ "filter": "osc", "limit": 1 }))["remaining"], remaining(0, 1, 0, 0));
}

#[test]
fn remaining_counts_the_routes_beyond_the_five_a_filter_gives_without_limit() {
    assert_eq!(answer(&many(), json!({ "filter": "osc" }))["remaining"], remaining(1, 3, 2, 0));
}

#[test]
fn remaining_is_zero_in_each_list_when_every_route_is_given() {
    assert_eq!(answer(&many(), json!({}))["remaining"], remaining(0, 0, 0, 0));
    assert_eq!(answer(&worded(), json!({ "filter": "no-such-word-anywhere" }))["remaining"], remaining(0, 0, 0, 0));
}

#[test]
fn the_answer_carries_no_cursor_nor_offset() {
    let a = answer(&many(), json!({ "limit": 1 }));
    for key in ["cursor", "nextCursor", "offset"] {
        assert!(a.get(key).is_none(), "{key}: {a}");
    }
}

// ---- what is announced ------------------------------------------------------

fn published() -> Value {
    osc_bridge::mcp::local_tool_schemas()["tools"].as_array().unwrap().iter()
        .find(|t| t["name"] == "list_routes").unwrap().clone()
}

#[test]
fn list_routes_is_published_with_filter_and_limit_and_device_alone_required() {
    let schema = published()["inputSchema"].clone();
    assert_eq!(schema["properties"]["filter"]["type"], "string", "{schema}");
    assert_eq!(schema["properties"]["limit"]["type"], "integer", "{schema}");
    assert_eq!(schema["properties"]["limit"]["minimum"], 1, "{schema}");
    assert_eq!(schema["required"], json!(["device"]));
}

#[test]
fn list_routes_is_published_with_neither_cursor_nor_offset() {
    let properties = published()["inputSchema"]["properties"].clone();
    assert!(properties.get("filter").is_some(), "{properties}");
    assert!(properties.get("cursor").is_none() && properties.get("offset").is_none(), "{properties}");
}

#[test]
fn list_routes_is_published_with_remaining_in_its_answer() {
    assert!(published()["outputSchema"]["properties"].get("remaining").is_some());
}
