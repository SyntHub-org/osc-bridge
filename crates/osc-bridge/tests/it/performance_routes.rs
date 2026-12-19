//! `list_routes` says, in `performance`, each playing address the bridge accepts for a driver that
//! carries `midi_out`, and the bridge answers the MIDI each of them promises. No MIDI port, no
//! network: one offline session on a folder of drivers per call.

use crate::common::{device_of, files, temp, tool_call};
use rosc::{OscMessage, OscType};
use serde_json::{json, Value};

const D07: &str = "https://w3id.org/osd/0.7/device.schema.json";

/// The 7 playing addresses without a controller number, then the `cc` template.
const ADDRESSES: [&str; 7] = ["/zed/note/on", "/zed/note/off", "/zed/pitchbend", "/zed/aftertouch",
    "/zed/poly_aftertouch", "/zed/program_change", "/zed/cc/<controller>"];

fn driver(midi_out: Option<Value>) -> Value {
    let mut d = json!({ "$schema": D07, "device": { "name": "Zed", "vendor": "Acme", "osc_prefix": "/zed" } });
    if let Some(m) = midi_out {
        d["midi_out"] = m;
    }
    d
}

fn session(document: &Value, requests: &[Value]) -> Vec<Value> {
    let root = temp("performance-routes");
    files(root.path(), &[("acme/zed.json", &document.to_string())]);
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input: String = requests.iter().map(|r| format!("{r}\n")).collect();
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(opts, input.as_bytes(), &mut out, &crate::common::refusing("performance_routes")).unwrap();
    String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["result"].clone()).collect()
}

fn answer(document: &Value, args: Value) -> Value {
    let mut arguments = json!({ "device": "acme/zed" });
    for (k, v) in args.as_object().unwrap() {
        arguments[k] = v.clone();
    }
    let r = session(document, &[tool_call(1, "list_routes", arguments)]).remove(0);
    assert_ne!(r["isError"], json!(true), "{r}");
    r["structuredContent"].clone()
}

fn performance(document: &Value, args: Value) -> Vec<Value> {
    let a = answer(document, args);
    a["performance"].as_array().unwrap_or_else(|| panic!("no performance in {a}")).clone()
}

fn addresses(entries: &[Value]) -> Vec<String> {
    let mut a: Vec<String> = entries.iter().map(|e| e["address"].as_str().unwrap().to_string()).collect();
    a.sort();
    a
}

fn sorted(list: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = list.iter().map(|s| s.to_string()).collect();
    a.sort();
    a
}

fn entry<'a>(entries: &'a [Value], address: &str) -> &'a Value {
    entries.iter().find(|e| e["address"] == address).unwrap_or_else(|| panic!("no {address} in {entries:?}"))
}

fn arg_names(e: &Value) -> Vec<String> {
    e["args"].as_array().unwrap().iter().map(|a| a["name"].as_str().unwrap().to_string()).collect()
}

fn played() -> Value {
    driver(Some(json!({ "default_channel": 9 })))
}

#[test]
fn a_driver_with_midi_out_lists_every_playing_address_under_its_prefix() {
    assert_eq!(addresses(&performance(&played(), json!({}))), sorted(&ADDRESSES));
}

#[test]
fn a_driver_without_midi_out_has_an_empty_performance_list() {
    assert_eq!(performance(&driver(None), json!({})), Vec::<Value>::new());
}

#[test]
fn a_playing_address_gives_its_arguments_in_sending_order_with_their_bounds() {
    let p = performance(&played(), json!({}));
    let on = entry(&p, "/zed/note/on");
    assert_eq!(arg_names(on), ["note", "velocity", "channel"]);
    let args = on["args"].as_array().unwrap();
    assert_eq!((args[0]["min"].clone(), args[0]["max"].clone(), args[0]["optional"].clone()), (json!(0), json!(127), json!(false)));
    assert_eq!((args[1]["min"].clone(), args[1]["max"].clone(), args[1]["optional"].clone()), (json!(0), json!(127), json!(false)));
    assert_eq!((args[2]["min"].clone(), args[2]["max"].clone(), args[2]["optional"].clone()), (json!(0), json!(15), json!(true)));
    let bend = entry(&p, "/zed/pitchbend");
    assert_eq!(bend["args"][0]["min"], json!(0));
    assert_eq!(bend["args"][0]["max"], json!(16383));
}

#[test]
fn the_channel_is_the_last_optional_argument_of_every_playing_address() {
    for e in performance(&played(), json!({})) {
        let args = e["args"].as_array().unwrap();
        let last = args.last().unwrap();
        assert_eq!(last["name"], json!("channel"), "{e}");
        assert_eq!((last["min"].clone(), last["max"].clone(), last["optional"].clone()), (json!(0), json!(15), json!(true)), "{e}");
        assert_eq!(last["default"], json!(9), "{e}");
        assert!(args[..args.len() - 1].iter().all(|a| a["name"] != "channel"), "{e}");
        assert!(e["title"].as_str().is_some_and(|t| !t.trim().is_empty()), "{e}");
    }
}

#[test]
fn the_channel_defaults_to_zero_when_midi_out_names_none() {
    for e in performance(&driver(Some(json!({}))), json!({})) {
        assert_eq!(e["args"].as_array().unwrap().last().unwrap()["default"], json!(0), "{e}");
    }
}

#[test]
fn the_velocity_of_a_note_off_is_optional_and_defaults_to_zero() {
    let p = performance(&played(), json!({}));
    let off = entry(&p, "/zed/note/off");
    assert_eq!(arg_names(off), ["note", "velocity", "channel"]);
    assert_eq!(off["args"][1]["optional"], json!(true));
    assert_eq!(off["args"][1]["default"], json!(0));
}

#[test]
fn the_controller_of_the_cc_template_is_its_first_path_argument_then_value_and_channel() {
    let p = performance(&played(), json!({}));
    let cc = entry(&p, "/zed/cc/<controller>");
    assert_eq!(arg_names(cc), ["controller", "value", "channel"]);
    assert_eq!((cc["args"][0]["min"].clone(), cc["args"][0]["max"].clone(), cc["args"][0]["optional"].clone()), (json!(0), json!(127), json!(false)));
}

#[test]
fn an_address_sent_for_each_playing_address_makes_the_expected_midi_leave() {
    let dev = device_of(&played().to_string());
    for e in performance(&played(), json!({})) {
        let mut address = e["address"].as_str().unwrap().to_string();
        let mut args = Vec::new();
        for a in e["args"].as_array().unwrap() {
            if a["optional"] == json!(true) {
                continue;
            }
            let max = a["max"].as_i64().unwrap() as i32;
            if address.contains(&format!("<{}>", a["name"].as_str().unwrap())) {
                address = address.replace(&format!("<{}>", a["name"].as_str().unwrap()), &max.to_string());
            } else {
                args.push(OscType::Int(max));
            }
        }
        let sent = osc_bridge::runtime::midi_out_for_msg(&dev, &OscMessage { addr: address.clone(), args });
        let expected: Vec<u8> = match e["address"].as_str().unwrap() {
            "/zed/note/on" => vec![0x99, 127, 127],
            "/zed/note/off" => vec![0x89, 127, 0],
            "/zed/pitchbend" => vec![0xE9, 0x7F, 0x7F],
            "/zed/aftertouch" => vec![0xD9, 127],
            "/zed/poly_aftertouch" => vec![0xA9, 127, 127],
            "/zed/program_change" => vec![0xC9, 127],
            "/zed/cc/<controller>" => vec![0xB9, 127, 127],
            other => panic!("an address nobody expected: {other}"),
        };
        assert_eq!(sent, Some(expected), "{address}");
    }
}

#[test]
fn every_playing_address_the_bridge_accepts_is_said_by_performance() {
    let dev = device_of(&played().to_string());
    let said = addresses(&performance(&played(), json!({})));
    let mut accepted: Vec<String> = Vec::new();
    let args = vec![OscType::Int(1), OscType::Int(1)];
    for rel in ["/note/on", "/note/off", "/pitchbend", "/aftertouch", "/poly_aftertouch", "/program_change"] {
        let msg = OscMessage { addr: format!("/zed{rel}"), args: args.clone() };
        if osc_bridge::runtime::midi_out_for_msg(&dev, &msg).is_some() {
            accepted.push(format!("/zed{rel}"));
        }
    }
    for n in 0..=127 {
        let msg = OscMessage { addr: format!("/zed/cc/{n}"), args: args.clone() };
        if osc_bridge::runtime::midi_out_for_msg(&dev, &msg).is_some() {
            accepted.push("/zed/cc/<controller>".to_string());
        }
    }
    accepted.dedup();
    assert_eq!(accepted.len(), 7, "the bridge accepts {accepted:?}");
    for a in &accepted {
        assert!(said.contains(a), "{a} is accepted and not said in {said:?}");
    }
}

#[test]
fn a_filter_keeps_playing_addresses_by_address_without_prefix_and_by_argument_name() {
    let d = played();
    assert_eq!(addresses(&performance(&d, json!({ "filter": "pitchbend" }))), sorted(&["/zed/pitchbend"]));
    assert_eq!(addresses(&performance(&d, json!({ "filter": " PITCHBEND " }))), sorted(&["/zed/pitchbend"]));
    assert_eq!(addresses(&performance(&d, json!({ "filter": "pressure" }))), sorted(&["/zed/aftertouch", "/zed/poly_aftertouch"]));
    assert_eq!(addresses(&performance(&d, json!({ "filter": "controller" }))), sorted(&["/zed/cc/<controller>"]));
    // the prefix is no part of what the filter reads
    assert_eq!(performance(&d, json!({ "filter": "zed" })), Vec::<Value>::new());
}

#[test]
fn a_limit_bounds_the_performance_list_and_remaining_counts_the_rest() {
    let a = answer(&played(), json!({ "limit": 2 }));
    assert_eq!(a["performance"].as_array().unwrap().len(), 2);
    assert_eq!(a["remaining"]["performance"], json!(5));
    let all = answer(&played(), json!({}));
    assert_eq!(all["remaining"]["performance"], json!(0));
}

#[test]
fn a_filter_without_limit_gives_at_most_five_playing_addresses() {
    let a = answer(&played(), json!({ "filter": "channel" }));
    assert_eq!(a["performance"].as_array().unwrap().len(), 5);
    assert_eq!(a["remaining"]["performance"], json!(2));
}

#[test]
fn the_output_schema_of_list_routes_names_performance() {
    let r = session(&driver(None), &[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })]).remove(0);
    let tool = r["tools"].as_array().unwrap().iter().find(|t| t["name"] == "list_routes").unwrap().clone();
    assert_eq!(tool["outputSchema"]["properties"]["performance"]["type"], json!("array"), "{tool}");
    assert!(tool["outputSchema"]["properties"]["remaining"]["properties"]["performance"].is_object()
        || tool["outputSchema"]["properties"]["remaining"].get("properties").is_none(), "{tool}");
}
