//! A SysEx way of OSD 0.7 gives the numbers of the maker's frame under their names, `pr`, `p`,
//! `c`, `r` and `id`: each goes in the argument of the same name, an absent `pr`, `p`, `c` or
//! `r` is 0, and a number above 127 is never truncated. No socket for what is written, no MIDI
//! port; `get_by_role` asks a UDP stand-in of the bridge.

use osc_bridge::programs::Paced;
use crate::common::{files, temp};
use crate::control_ways::{loaded, refused, sent};
use crate::roles::{call, is_error, FakeBridge};
use osc_bridge::runtime::{dispatch_to_device, DeviceDispatch, ReplyTo, SendOsc};
use rosc::{OscMessage, OscType};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

const D06: &str = "https://w3id.org/osd/0.6/device.schema.json";
const D07: &str = "https://w3id.org/osd/0.7/device.schema.json";

/// The argument `name` of a frame, with no coding.
fn arg(name: &str) -> Value {
    json!({ "arg": name })
}

/// The frame `F0 7D <head> <body> F7`.
fn frame(head: u8, body: &[Value]) -> Vec<Value> {
    [vec![json!(240), json!(125), json!(head)], body.to_vec(), vec![json!(247)]].concat()
}

/// A 0.7 driver whose parameter `/p` has one SysEx way of `numbers`, both its frames holding
/// `body`, the value after it in `set_frame`.
fn document(body: &[Value], numbers: &Value) -> Value {
    let mut way = numbers.clone();
    way["ctrlType"] = json!("sysex");
    json!({
        "$schema": D07,
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "params": {
            "value_type": "u7",
            "get_frame": frame(1, body),
            "set_frame": frame(2, &[body, &[arg("val")]].concat()),
            "entries": [{ "osc": "/p", "ways": [way] }]
        }
    })
}

/// The bytes between the head and the value that writing 9 to `/p` sends.
fn written(body: &[Value], numbers: Value) -> Vec<u8> {
    let frames = sent(&loaded(document(body, &numbers)), "/box/p", &[9]);
    assert_eq!(frames.len(), 1, "{numbers}: {frames:?}");
    let f = &frames[0];
    assert_eq!((&f[..3], &f[f.len() - 2..]), (&[0xF0, 0x7D, 2][..], &[9, 0xF7][..]), "{numbers}: {f:?}");
    f[3..f.len() - 2].to_vec()
}

/// What one message queued, and the `(address, reason)` of each fault its sender got.
fn dispatched(device: osc_bridge::Device, address: &str, args: &[i32]) -> (Vec<Vec<u8>>, Vec<(String, String)>) {
    let (tx, rx) = crossbeam_channel::bounded::<Paced>(8);
    let state = DeviceDispatch::build(device, tx);
    let faults: Arc<Mutex<Vec<(String, String)>>> = Default::default();
    let sink = faults.clone();
    let reply: ReplyTo = Arc::new(move |_, m| {
        if let (true, [OscType::String(a), OscType::String(r)]) = (m.addr == "/bridge/fault", m.args.as_slice()) {
            sink.lock().unwrap().push((a.clone(), r.clone()));
        }
    });
    let send: SendOsc = Arc::new(|_| {});
    let args = args.iter().map(|v| OscType::Int(*v)).collect();
    dispatch_to_device(&state, OscMessage { addr: address.into(), args }, &send, &reply, "127.0.0.1:9999".parse().unwrap());
    let frames = rx.try_iter().map(|p| p.bytes).collect();
    let faults = faults.lock().unwrap().clone();
    (frames, faults)
}

// ---- each number in the argument of its name --------------------------------

#[test]
fn each_number_of_a_sysex_way_goes_in_the_argument_of_the_same_name_whatever_the_order_of_the_frame() {
    let all = ["pr", "p", "c", "r", "id"].map(arg);
    assert_eq!(written(&all, json!({ "pr": 1, "p": 2, "c": 3, "r": 4, "id": 42 })), [1, 2, 3, 4, 42]);
    let reversed = ["id", "r", "c", "p", "pr"].map(arg);
    assert_eq!(written(&reversed, json!({ "pr": 1, "p": 2, "c": 3, "r": 4, "id": 42 })), [42, 4, 3, 2, 1]);
}

#[test]
fn an_absent_pr_p_c_or_r_is_written_as_zero() {
    let four = ["pr", "p", "c", "r"].map(arg);
    assert_eq!(written(&four, json!({ "p": 5 })), [0, 5, 0, 0]);
    assert_eq!(written(&four, json!({ "pr": 7 })), [7, 0, 0, 0]);
    assert_eq!(written(&four, json!({ "c": 3, "r": 4 })), [0, 0, 3, 4]);
    assert_eq!(written(&[arg("p"), arg("c")], json!({ "id": 12 })), [0, 0]);
}

#[test]
fn the_id_of_a_way_never_fills_pr_and_its_pr_never_fills_id() {
    let body = ["pr", "p", "id"].map(arg);
    assert_eq!(written(&body, json!({ "id": 42 })), [0, 0, 42]);
    refused(&loaded(document(&[arg("pr"), arg("id")], &json!({ "pr": 7 }))), "/box/p", &[9]);
}

#[test]
fn a_negative_or_large_id_is_coded_as_the_encoding_of_its_argument_says() {
    let s32 = [json!({ "arg": "id", "encoding": "s32" })];
    assert_eq!(written(&s32, json!({ "id": -1 })), [0x0F, 0x7F, 0x7F, 0x7F, 0x7F]);
    assert_eq!(written(&s32, json!({ "id": -36 })), [0x0F, 0x7F, 0x7F, 0x7F, 0x5C]);
    assert_eq!(written(&s32, json!({ "id": 100000 })), [0, 0, 6, 13, 32]);
    assert_eq!(written(&s32, json!({ "id": 42 })), [0, 0, 0, 0, 42]);
    let u14 = [json!({ "arg": "id", "encoding": "u14_msb" }), json!({ "arg": "id", "encoding": "u14_lsb" })];
    assert_eq!(written(&u14, json!({ "id": 1000 })), [7, 104]);
    assert_eq!(written(&u14, json!({ "id": 5 })), [0, 5]);
}

#[test]
fn a_0_5_or_0_6_parameter_emits_once_converted_the_bytes_its_fields_name() {
    for schema in [crate::common::D05, D06] {
        let four = ["pr", "p", "c", "r"].map(arg);
        let converted = |body: &[Value], mut entry: Value| {
            entry["osc"] = json!("/p");
            let mut d = document(body, &json!({ "p": 0 }));
            d["$schema"] = json!(schema);
            d["params"]["entries"] = json!([entry]);
            sent(&loaded(d), "/box/p", &[9])
        };
        let bytes = |numbers: &[u8]| [&[0xF0, 0x7D, 2][..], numbers, &[9, 0xF7]].concat();
        assert_eq!(converted(&four, json!({ "p": 5, "r": 7 })), [bytes(&[0, 5, 0, 7])], "{schema}");
        assert_eq!(converted(&four, json!({ "pr": 1, "p": 2, "c": 3, "r": 4 })), [bytes(&[1, 2, 3, 4])], "{schema}");
        assert_eq!(converted(&[arg("pr"), arg("p"), arg("id")], json!({ "pr": 9, "id": 42 })), [bytes(&[9, 0, 42])], "{schema}");
    }
}

// ---- a number above 127 -----------------------------------------------------

#[test]
fn a_number_above_127_in_an_argument_without_a_coding_is_refused_naming_the_address_and_the_number() {
    for (name, number) in [("pr", 128), ("p", 200), ("c", 129), ("r", 255), ("id", 128), ("id", 1000), ("id", 100000)] {
        let mut numbers = json!({});
        numbers[name] = json!(number);
        let reason = refused(&loaded(document(&[arg(name)], &numbers)), "/box/p", &[9]);
        assert!(reason.contains(&number.to_string()), "{name} {number}: {reason}");
        numbers[name] = json!(127);
        assert_eq!(written(&[arg(name)], numbers), [127], "{name}: 127 is written");
    }
}

#[test]
fn a_number_above_127_in_an_argument_with_an_offset_is_refused_naming_the_address_and_the_number() {
    for (name, number) in [("p", 200), ("id", 1000)] {
        let mut numbers = json!({});
        numbers[name] = json!(number);
        let body = [json!({ "arg": name, "add": 16 })];
        let reason = refused(&loaded(document(&body, &numbers)), "/box/p", &[9]);
        assert!(reason.contains(&number.to_string()), "{name} {number}: {reason}");
        numbers[name] = json!(2);
        assert_eq!(written(&body, numbers), [18]);
    }
}

#[test]
fn a_number_above_127_in_arguments_of_14_bits_is_written_whole() {
    for name in ["pr", "p", "c", "r"] {
        let mut numbers = json!({});
        numbers[name] = json!(200);
        let body = [json!({ "arg": name, "encoding": "u14_msb" }), json!({ "arg": name, "encoding": "u14_lsb" })];
        assert_eq!(written(&body, numbers), [1, 72], "{name}");
    }
}

#[test]
fn a_number_above_127_that_no_argument_of_the_frame_takes_stops_nothing() {
    assert_eq!(written(&[arg("p")], json!({ "p": 5, "id": 1000, "r": 200 })), [5]);
}

// ---- asking for the value ---------------------------------------------------

/// The role of the parameter at the place `n`: the pitch of the oscillator `n + 1`.
fn role(n: usize) -> String {
    format!("oscillator/{}/pitch", n + 1)
}

/// A 0.7 driver at `/box` whose parameters, one at `/p<n>` per set of way numbers, carry the role
/// [`role`] and report their value; its `get_frame` names the arguments `names`.
fn reporting(names: &[&str], parameters: &[Value]) -> tempfile::TempDir {
    let entries: Vec<Value> = parameters.iter().enumerate().map(|(n, numbers)| {
        let mut way = numbers.clone();
        way["ctrlType"] = json!("sysex");
        way["range"] = json!([0, 100]);
        let role = json!({ "parts": [{ "part": "oscillator", "index": n + 1 }], "setting": "pitch" });
        json!({ "osc": format!("/p{n}"), "role": role, "ways": [way] })
    }).collect();
    let replies: Vec<Value> = (0..parameters.len()).map(|n| {
        json!({ "match_frame": [240, 9, n, { "capture": "v" }, 247], "emit_osc": format!("/box/p{n}"), "emit_args": [{ "capture": "v" }] })
    }).collect();
    let body: Vec<Value> = names.iter().map(|n| arg(n)).collect();
    let driver = json!({
        "$schema": D07, "role_vocabulary": "1",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "params": { "value_type": "u7", "get_frame": frame(1, &body), "set_frame": frame(2, &[arg("val")]), "entries": entries },
        "replies": replies
    });
    let root = temp("sysex-reporting");
    files(root.path(), &[("acme/box.json", &driver.to_string())]);
    root
}

#[test]
fn get_by_role_asks_with_the_pr_p_c_and_r_of_the_way_and_not_its_id() {
    let root = reporting(&["pr", "p", "c", "r"], &[json!({ "p": 5, "r": 7, "id": 1000 })]);
    let bridge = FakeBridge::start(&[("/box/param/get", "/box/p0", 50)]);
    let r = call(&root, bridge.addr, "get_by_role", json!({ "device": "acme/box", "role": role(0) }));
    assert!(!is_error(&r), "{r}");
    assert_eq!(r["structuredContent"]["value"], 0.5, "{r}");
    assert_eq!(bridge.received(), [("/box/param/get".to_string(), [0, 5, 0, 7].map(OscType::Int).to_vec())]);
}

#[test]
fn get_by_role_refuses_without_sending_a_way_whose_pr_p_c_or_r_is_above_127() {
    let root = reporting(&["pr", "p", "c", "r"], &[
        json!({ "pr": 128 }),
        json!({ "p": 200 }),
        json!({ "p": 1, "c": 129 }),
        json!({ "p": 1, "r": 255 }),
        json!({ "p": 127, "id": 1000 }),
    ]);
    let bridge = FakeBridge::start(&[("/box/param/get", "/box/p4", 100)]);
    for n in 0..4 {
        let r = call(&root, bridge.addr, "get_by_role", json!({ "device": "acme/box", "role": role(n) }));
        assert!(is_error(&r), "{n}: {r}");
        assert!(bridge.received().is_empty(), "{n} sends nothing: {:?}", bridge.received());
    }
    let r = call(&root, bridge.addr, "get_by_role", json!({ "device": "acme/box", "role": role(4) }));
    assert!(!is_error(&r), "127 is asked for: {r}");
    assert_eq!(bridge.received(), [("/box/param/get".to_string(), [0, 127, 0, 0].map(OscType::Int).to_vec())]);
}

#[test]
fn param_get_does_not_pass_on_an_id_so_a_read_frame_that_names_it_reaches_no_device() {
    let root = reporting(&["p", "id"], &[json!({ "p": 5, "id": 42 })]);
    let device = osc_bridge::device::load(root.path().join("acme/box.json")).unwrap_or_else(|e| panic!("{e:#}"));
    for args in [&[0, 5, 0, 0][..], &[0, 5, 0, 0, 42]] {
        let (frames, faults) = dispatched(device.clone(), "/box/param/get", args);
        assert!(frames.is_empty(), "{args:?}: {frames:?}");
        assert_eq!(faults.len(), 1, "{args:?}: {faults:?}");
        assert_eq!(faults[0].0, "/box/param/get");
    }
    // The stand-in reports nothing, as a device that received nothing.
    let bridge = FakeBridge::start(&[]);
    let r = call(&root, bridge.addr, "get_by_role", json!({ "device": "acme/box", "role": role(0) }));
    assert!(is_error(&r), "{r}");
}

// ---- the form published and read --------------------------------------------

#[test]
fn list_routes_gives_a_sysex_way_its_numbers_under_their_names() {
    let ways = |d: Value| crate::route_ways::routes(d)["params"][0]["ways"].clone();
    let numbers = json!({ "pr": 1, "p": 200, "c": 3, "r": 4, "id": -5 });
    let mut expected = numbers.clone();
    expected["ctrlType"] = json!("sysex");
    assert_eq!(ways(document(&[arg("p")], &numbers)), json!([expected]));
    let mut old = document(&[arg("p")], &json!({ "p": 0 }));
    old["$schema"] = json!(crate::common::D05);
    old["params"]["entries"] = json!([{ "osc": "/p", "p": 5, "id": 1000 }]);
    assert_eq!(ways(old), json!([{ "ctrlType": "sysex", "p": 5, "id": 1000 }]));
}

#[test]
fn a_0_7_driver_whose_sysex_way_writes_ctrl_index_is_refused_naming_the_file_and_the_field() {
    let root = temp("sysex-ctrl-index");
    files(root.path(), &[("acme/box.json", &document(&[arg("p")], &json!({ "ctrlIndex": [3] })).to_string())]);
    let said = match osc_bridge::device::load(root.path().join("acme/box.json")) {
        Ok(_) => panic!("a ctrlIndex on a sysex way is read"),
        Err(e) => format!("{e:#}"),
    };
    assert!(said.contains("box.json") || said.contains("acme/box"), "{said}");
    assert!(said.contains("/params/entries/0/ways/0/ctrlIndex"), "{said}");
}
