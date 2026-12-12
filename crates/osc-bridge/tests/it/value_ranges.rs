//! What leaves for the device is what the caller asked for, or a fault says it: a value, a
//! channel, a note or a number outside the range its address declares, bounds included, sends
//! nothing and is answered `/bridge/fault` naming it. No socket, no MIDI port.

use std::sync::{Arc, Mutex};

use crate::control_ways::loaded;
use crossbeam_channel::bounded;
use osc_bridge::programs::Paced;
use osc_bridge::routing::CcRoute;
use osc_bridge::runtime::{dispatch_to_device, DeviceDispatch, ReplyTo, SendOsc};
use rosc::{OscMessage, OscType};
use serde_json::{json, Value};

use OscType::{Bool, Double, Float, Int, Long, Nil};

fn s(t: &str) -> OscType {
    OscType::String(t.into())
}

/// A 0.7 driver at `/box`: the performance routes, one trigger, programs, and `extra`'s blocks.
fn driver(extra: Value) -> osc_bridge::Device {
    let mut d = json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "midi_out": { "default_channel": 0 },
    });
    d.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    loaded(d)
}

/// What one call queued, and the reason of each fault its sender got at that address.
fn call_on(state: &DeviceDispatch, rx: &crossbeam_channel::Receiver<Paced>, address: &str, args: &[OscType]) -> (Vec<Vec<u8>>, Vec<String>) {
    let faults: Arc<Mutex<Vec<String>>> = Default::default();
    let sink = faults.clone();
    let at = address.to_string();
    let reply: ReplyTo = Arc::new(move |_, m| {
        if let (true, [OscType::String(a), OscType::String(r)]) = (m.addr == "/bridge/fault", m.args.as_slice()) {
            assert_eq!(a, &at, "the fault names the address of the message");
            sink.lock().unwrap().push(r.clone());
        }
    });
    let send: SendOsc = Arc::new(|_| {});
    let message = OscMessage { addr: address.into(), args: args.to_vec() };
    dispatch_to_device(state, message, &send, &reply, "127.0.0.1:9999".parse().unwrap());
    let frames = rx.try_iter().map(|p| p.bytes).collect();
    let faults = faults.lock().unwrap().clone();
    (frames, faults)
}

fn call(d: &osc_bridge::Device, address: &str, args: &[OscType]) -> (Vec<Vec<u8>>, Vec<String>) {
    let (tx, rx) = bounded::<Paced>(64);
    call_on(&DeviceDispatch::build(d.clone(), tx), &rx, address, args)
}

#[track_caller]
fn sends(d: &osc_bridge::Device, address: &str, args: &[OscType], expected: &[&[u8]]) {
    let (frames, faults) = call(d, address, args);
    assert!(faults.is_empty(), "{address} {args:?}: {faults:?}");
    assert_eq!(frames, expected, "{address} {args:?}");
}

/// Nothing is sent and one fault answers; its reason names `named`.
#[track_caller]
fn refuses(d: &osc_bridge::Device, address: &str, args: &[OscType], named: &str) {
    let (frames, faults) = call(d, address, args);
    assert!(frames.is_empty(), "{address} {args:?} sends nothing: {frames:?}");
    assert_eq!(faults.len(), 1, "{address} {args:?}: {faults:?}");
    assert!(faults[0].contains(named), "{address} {args:?}: the reason names {named}: {}", faults[0]);
}

fn plain() -> osc_bridge::Device {
    driver(json!({}))
}

// ---- the performance addresses ----------------------------------------------

#[test]
fn a_performance_value_note_or_number_outside_0_to_127_is_refused_and_the_bounds_leave() {
    let d = plain();
    sends(&d, "/box/note/on", &[Int(0), Int(127)], &[&[0x90, 0, 127]]);
    sends(&d, "/box/note/off", &[Int(127), Int(0)], &[&[0x80, 127, 0]]);
    sends(&d, "/box/aftertouch", &[Int(127)], &[&[0xD0, 127]]);
    sends(&d, "/box/poly_aftertouch", &[Int(0), Int(127)], &[&[0xA0, 0, 127]]);
    sends(&d, "/box/program_change", &[Int(127)], &[&[0xC0, 127]]);
    sends(&d, "/box/cc/0", &[Int(0)], &[&[0xB0, 0, 0]]);
    sends(&d, "/box/cc/127", &[Int(127)], &[&[0xB0, 127, 127]]);

    refuses(&d, "/box/note/on", &[Int(128), Int(100)], "128");
    refuses(&d, "/box/note/on", &[Int(60), Int(200)], "200");
    refuses(&d, "/box/note/on", &[Int(60), Int(-1)], "-1");
    refuses(&d, "/box/note/off", &[Int(-1)], "-1");
    refuses(&d, "/box/note/off", &[Int(60), Int(128)], "128");
    refuses(&d, "/box/aftertouch", &[Int(128)], "128");
    refuses(&d, "/box/poly_aftertouch", &[Int(128), Int(1)], "128");
    refuses(&d, "/box/poly_aftertouch", &[Int(1), Int(128)], "128");
    refuses(&d, "/box/program_change", &[Int(128)], "128");
    refuses(&d, "/box/cc/128", &[Int(1)], "128");
    refuses(&d, "/box/cc/200", &[Int(1)], "200");
    refuses(&d, "/box/cc/300", &[Int(1)], "300");
    refuses(&d, "/box/cc/74", &[Int(128)], "128");
}

#[test]
fn a_pitchbend_outside_0_to_16383_is_refused() {
    let d = plain();
    sends(&d, "/box/pitchbend", &[Int(0)], &[&[0xE0, 0, 0]]);
    sends(&d, "/box/pitchbend", &[Int(16383)], &[&[0xE0, 127, 127]]);
    refuses(&d, "/box/pitchbend", &[Int(16384)], "16384");
    refuses(&d, "/box/pitchbend", &[Int(-1)], "-1");
}

#[test]
fn a_channel_outside_0_to_15_is_refused_on_every_performance_address() {
    let d = plain();
    sends(&d, "/box/note/on", &[Int(60), Int(1), Int(15)], &[&[0x9F, 60, 1]]);
    for (address, args) in [
        ("/box/note/on", vec![Int(60), Int(1), Int(16)]),
        ("/box/note/off", vec![Int(60), Int(0), Int(16)]),
        ("/box/pitchbend", vec![Int(0), Int(16)]),
        ("/box/aftertouch", vec![Int(1), Int(16)]),
        ("/box/poly_aftertouch", vec![Int(60), Int(1), Int(16)]),
        ("/box/program_change", vec![Int(1), Int(16)]),
        ("/box/cc/74", vec![Int(1), Int(16)]),
    ] {
        refuses(&d, address, &args, "16");
    }
    refuses(&d, "/box/note/on", &[Int(60), Int(1), Int(17)], "17");
    refuses(&d, "/box/note/on", &[Int(60), Int(1), Int(-1)], "-1");
}

// ---- controls and parameters ------------------------------------------------

fn controls() -> osc_bridge::Device {
    driver(json!({
        "capabilities": ["lua"],
        "cc_params": { "channel": 0, "entries": [
            { "osc": "/pan", "scale": [-64, 63], "ways": [{ "ctrlType": "cc", "ctrlIndex": [10], "range": [0, 127] }] },
            { "osc": "/level", "ways": [{ "ctrlType": "cc", "ctrlIndex": [7], "range": [0, 127] }] },
            { "osc": "/double", "transform": "return value * 2", "ways": [{ "ctrlType": "cc", "ctrlIndex": [8], "range": [0, 127] }] },
            { "osc": "/drum", "ways": [{ "ctrlType": "nrpn", "ctrlIndex": [20, 40], "value_bits": 7, "range": [0, 127], "nrpn_lsb_range": [12, 108] }] }
        ] }
    }))
}

#[test]
fn a_control_value_outside_the_scale_of_the_control_is_refused_and_its_bounds_leave() {
    let d = controls();
    sends(&d, "/box/pan", &[Int(-64)], &[&[0xB0, 10, 0]]);
    sends(&d, "/box/pan", &[Int(63)], &[&[0xB0, 10, 127]]);
    refuses(&d, "/box/pan", &[Int(-65)], "-65");
    refuses(&d, "/box/pan", &[Int(64)], "64");
    refuses(&d, "/box/level", &[Int(128)], "128");
    refuses(&d, "/box/level", &[Int(-1)], "-1");
}

#[test]
fn a_control_with_a_transform_is_judged_on_what_the_transform_gives() {
    let d = controls();
    sends(&d, "/box/double", &[Int(63)], &[&[0xB0, 8, 126]]);
    refuses(&d, "/box/double", &[Int(64)], "128");
}

#[test]
fn an_nrpn_lsb_outside_its_block_is_refused() {
    let d = controls();
    sends(&d, "/box/drum", &[Int(90), Int(12)], &[&[0xB0, 99, 20], &[0xB0, 98, 12], &[0xB0, 6, 90]]);
    sends(&d, "/box/drum", &[Int(90), Int(108)], &[&[0xB0, 99, 20], &[0xB0, 98, 108], &[0xB0, 6, 90]]);
    refuses(&d, "/box/drum", &[Int(90), Int(11)], "11");
    refuses(&d, "/box/drum", &[Int(90), Int(109)], "109");
}

#[test]
fn a_control_channel_outside_0_to_15_is_refused() {
    let d = controls();
    sends(&d, "/box/level", &[Int(1), Int(15)], &[&[0xBF, 7, 1]]);
    refuses(&d, "/box/level", &[Int(1), Int(16)], "16");
    refuses(&d, "/box/drum", &[Int(1), Int(20), Int(16)], "16");
}

fn params() -> osc_bridge::Device {
    driver(json!({
        "sysex": { "header": [240, 125] },
        "params": {
            "value_type": "u7",
            "set_frame": [{ "arg": "p" }, { "arg": "val" }],
            "get_frame": [{ "arg": "pr" }, { "arg": "p" }, { "arg": "c" }, { "arg": "r" }],
            "entries": [{ "osc": "/cutoff", "ways": [{ "ctrlType": "sysex", "p": 5, "range": [0, 100] }] }]
        }
    }))
}

#[test]
fn a_parameter_value_outside_its_scale_is_refused_and_its_bounds_leave() {
    let d = params();
    sends(&d, "/box/cutoff", &[Int(0)], &[&[0xF0, 125, 5, 0, 0xF7]]);
    sends(&d, "/box/cutoff", &[Int(100)], &[&[0xF0, 125, 5, 100, 0xF7]]);
    refuses(&d, "/box/cutoff", &[Int(101)], "101");
    refuses(&d, "/box/cutoff", &[Int(-1)], "-1");
}

#[test]
fn a_parameter_address_called_without_an_argument_is_a_fault() {
    refuses(&params(), "/box/cutoff", &[], "");
    refuses(&controls(), "/box/level", &[], "");
}

#[test]
fn each_number_of_param_get_is_within_0_to_127() {
    let d = params();
    sends(&d, "/box/param/get", &[Int(0), Int(127), Long(2), Int(3)], &[&[0xF0, 125, 0, 127, 2, 3, 0xF7]]);
    for i in 0..4 {
        let mut args = vec![Int(1), Int(1), Int(1), Int(1)];
        args[i] = Int(128);
        refuses(&d, "/box/param/get", &args, "128");
        args[i] = Int(-1);
        refuses(&d, "/box/param/get", &args, "-1");
    }
    refuses(&d, "/box/param/get", &[Bool(true), Int(1), Int(1), Int(1)], "");
    refuses(&d, "/box/param/get", &[Float(1.5), Int(1), Int(1), Int(1)], "1.5");
}

// ---- commands: arguments, captures, enums -----------------------------------

fn commands() -> osc_bridge::Device {
    let frame = |name: &str| json!([240, { "arg": name }, 247]);
    driver(json!({
        "commands": [
            { "osc": "/seven", "args": [{ "name": "v", "type": "u7" }], "frame": frame("v") },
            { "osc": "/ranged", "args": [{ "name": "v", "type": "u7", "range": [10, 20] }], "frame": frame("v") },
            { "osc": "/wide", "args": [{ "name": "v", "type": "u14" }],
              "frame": [240, { "arg": "v", "encoding": "u14_msb" }, { "arg": "v", "encoding": "u14_lsb" }, 247] },
            { "osc": "/long", "args": [{ "name": "v", "type": "s32", "range": [-10, 10] }],
              "frame": [240, { "arg": "v", "encoding": "s32" }, 247] },
            { "osc": "/flag", "args": [{ "name": "v", "type": "bool" }], "frame": frame("v") },
            { "osc": "/wave", "args": [{ "name": "v", "type": "enum", "values": { "saw": 1, "7": 99 } }], "frame": frame("v") },
            { "osc": ["/slot/", { "capture": "n" }], "args": [{ "name": "n", "type": "u7", "range": [1, 8] }], "frame": frame("n") },
            { "osc": ["/raw/", { "capture": "k" }], "args": [], "frame": frame("k") }
        ]
    }))
}

#[test]
fn a_command_argument_outside_its_range_or_the_width_of_its_type_is_refused() {
    let d = commands();
    sends(&d, "/box/seven", &[Int(127)], &[&[240, 127, 247]]);
    refuses(&d, "/box/seven", &[Int(128)], "128");
    refuses(&d, "/box/seven", &[Int(-1)], "-1");
    sends(&d, "/box/ranged", &[Int(10)], &[&[240, 10, 247]]);
    sends(&d, "/box/ranged", &[Int(20)], &[&[240, 20, 247]]);
    refuses(&d, "/box/ranged", &[Int(9)], "9");
    refuses(&d, "/box/ranged", &[Int(21)], "21");
    sends(&d, "/box/wide", &[Int(16383)], &[&[240, 127, 127, 247]]);
    refuses(&d, "/box/wide", &[Int(16384)], "16384");
    refuses(&d, "/box/long", &[Int(11)], "11");
    refuses(&d, "/box/long", &[Int(-11)], "-11");
    sends(&d, "/box/flag", &[Int(1)], &[&[240, 1, 247]]);
    refuses(&d, "/box/flag", &[Int(2)], "2");
}

#[test]
fn a_capture_follows_the_range_of_the_argument_of_its_name_else_0_to_127() {
    let d = commands();
    sends(&d, "/box/slot/1", &[], &[&[240, 1, 247]]);
    sends(&d, "/box/slot/8", &[], &[&[240, 8, 247]]);
    refuses(&d, "/box/slot/0", &[], "0");
    refuses(&d, "/box/slot/9", &[], "9");
    sends(&d, "/box/raw/127", &[], &[&[240, 127, 247]]);
    refuses(&d, "/box/raw/128", &[], "128");
}

#[test]
fn an_enum_number_follows_the_table_else_leaves_as_it_is_from_0_to_127() {
    let d = commands();
    sends(&d, "/box/wave", &[s("saw")], &[&[240, 1, 247]]);
    sends(&d, "/box/wave", &[Int(7)], &[&[240, 99, 247]]);
    sends(&d, "/box/wave", &[Long(7)], &[&[240, 99, 247]]);
    sends(&d, "/box/wave", &[Int(0)], &[&[240, 0, 247]]);
    sends(&d, "/box/wave", &[Long(127)], &[&[240, 127, 247]]);
    refuses(&d, "/box/wave", &[Int(128)], "128");
    refuses(&d, "/box/wave", &[Int(-1)], "-1");
    refuses(&d, "/box/wave", &[Float(2.5)], "");
}

// ---- triggers, dynamic routes, the common addresses -------------------------

fn kit() -> osc_bridge::Device {
    driver(json!({ "triggers": { "entries": [
        { "osc": "/kick", "sound": "Kick", "channel": 9, "note_range": [36, 40], "note": 36 }
    ] } }))
}

#[test]
fn a_trigger_velocity_outside_1_to_127_or_channel_outside_0_to_15_is_refused() {
    let d = kit();
    sends(&d, "/box/kick", &[Int(1)], &[&[0x99, 36, 1]]);
    sends(&d, "/box/kick", &[Int(127), Int(40), Int(15)], &[&[0x9F, 40, 127]]);
    refuses(&d, "/box/kick", &[Int(0)], "0");
    refuses(&d, "/box/kick", &[Int(128)], "128");
    refuses(&d, "/box/kick", &[Int(100), Int(36), Int(16)], "16");
}

fn routed(args: &[OscType]) -> (Vec<Vec<u8>>, Vec<String>) {
    let (tx, rx) = bounded::<Paced>(8);
    let state = DeviceDispatch::build(plain(), tx);
    state.routes.lock().unwrap().register(CcRoute {
        osc_addr: "/box/mix".into(), min: 0, max: 127, channel: 3, cc: 10, page: None,
    });
    call_on(&state, &rx, "/box/mix", args)
}

#[test]
fn a_dynamic_route_takes_a_float_from_0_to_1_or_an_int_from_0_to_127() {
    for (arg, byte) in [(Float(0.0), 0), (Float(1.0), 127), (Int(0), 0), (Int(127), 127), (Long(127), 127)] {
        assert_eq!(routed(std::slice::from_ref(&arg)), (vec![vec![0xB3, 10, byte]], vec![]), "{arg:?}");
    }
    for arg in [Float(1.5), Float(-0.5), Float(f32::NAN), Float(f32::INFINITY), Int(128), Int(-1), s("half")] {
        let (frames, faults) = routed(std::slice::from_ref(&arg));
        assert!(frames.is_empty(), "{arg:?} sends nothing: {frames:?}");
        assert_eq!(faults.len(), 1, "{arg:?}: {faults:?}");
    }
}

fn programs() -> osc_bridge::Device {
    driver(json!({ "programs": {
        "banks": [{ "name": "A", "size": 100 }],
        "dump": { "kind": "request", "request": [240, 66, { "arg": "channel", "add": 48 }, { "arg": "index" }, 247] }
    } }))
}

#[test]
fn a_recall_or_dump_channel_outside_0_to_15_is_refused() {
    let d = programs();
    sends(&d, "/box/program/recall", &[s("A"), Int(5), Int(15)], &[&[0xCF, 4]]);
    sends(&d, "/box/program/dump", &[s("A"), Int(5), Int(15)], &[&[240, 66, 0x3F, 4, 247]]);
    for address in ["/box/program/recall", "/box/program/dump"] {
        refuses(&d, address, &[s("A"), Int(5), Int(16)], "16");
        refuses(&d, address, &[s("A"), Int(5), Int(-1)], "-1");
        refuses(&d, address, &[s("A"), Float(5.5)], "5.5");
        refuses(&d, address, &[s("A"), Int(5), Float(1.5)], "1.5");
        refuses(&d, address, &[s("A"), Int(5), Bool(true)], "");
        refuses(&d, address, &[s("A"), Int(5), s("1")], "");
    }
}

// ---- floats, judged on the number received ----------------------------------

#[test]
fn a_float_outside_the_range_or_not_finite_is_refused_before_any_conversion() {
    let d = plain();
    refuses(&d, "/box/cc/74", &[Float(127.5)], "127.5");
    refuses(&d, "/box/cc/74", &[Float(127.6)], "");
    refuses(&d, "/box/cc/74", &[Float(-0.5)], "-0.5");
    refuses(&d, "/box/cc/74", &[Double(127.6)], "127.6");
    refuses(&d, "/box/cc/74", &[Float(1.0), Float(15.5)], "15.5");
    refuses(&d, "/box/cc/74", &[Float(1.0), Float(-0.5)], "-0.5");
    refuses(&d, "/box/pitchbend", &[Float(16383.5)], "16383.5");
    refuses(&kit(), "/box/kick", &[Float(0.5)], "0.5");
    refuses(&controls(), "/box/level", &[Float(127.5)], "127.5");
    refuses(&params(), "/box/cutoff", &[Float(100.5)], "100.5");
    refuses(&commands(), "/box/seven", &[Float(-0.5)], "-0.5");
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        refuses(&d, "/box/cc/74", &[Float(bad)], "");
        refuses(&controls(), "/box/level", &[Float(bad)], "");
        refuses(&params(), "/box/cutoff", &[Float(bad)], "");
        refuses(&commands(), "/box/seven", &[Float(bad)], "");
    }
}

#[test]
fn a_fraction_within_the_range_is_truncated_where_an_integer_is_expected() {
    sends(&plain(), "/box/cc/74", &[Float(64.7)], &[&[0xB0, 74, 64]]);
    sends(&plain(), "/box/note/on", &[Float(60.0), Float(100.9), Float(3.0)], &[&[0x93, 60, 100]]);
    sends(&controls(), "/box/level", &[Float(64.7)], &[&[0xB0, 7, 64]]);
    sends(&controls(), "/box/level", &[Float(1.0), Float(3.0)], &[&[0xB3, 7, 1]]);
    sends(&params(), "/box/cutoff", &[Float(64.7)], &[&[0xF0, 125, 5, 64, 0xF7]]);
    sends(&commands(), "/box/seven", &[Double(64.7)], &[&[240, 64, 247]]);
    sends(&kit(), "/box/kick", &[Float(100.5)], &[&[0x99, 36, 100]]);
}

#[test]
fn a_fractional_channel_note_or_number_is_refused() {
    let d = plain();
    refuses(&d, "/box/note/on", &[Float(60.5), Int(1)], "60.5");
    refuses(&d, "/box/note/off", &[Float(60.5)], "60.5");
    refuses(&d, "/box/poly_aftertouch", &[Float(60.5), Int(1)], "60.5");
    refuses(&d, "/box/note/on", &[Int(60), Int(1), Float(1.5)], "1.5");
    refuses(&d, "/box/program_change", &[Float(5.5)], "5.5");
    refuses(&controls(), "/box/level", &[Int(1), Float(1.5)], "1.5");
    refuses(&controls(), "/box/drum", &[Int(1), Float(36.5)], "36.5");
    refuses(&kit(), "/box/kick", &[Int(1), Float(36.5)], "36.5");
}

// ---- the types an argument is read from -------------------------------------

#[test]
fn a_long_is_read_as_an_int() {
    sends(&plain(), "/box/note/on", &[Long(60), Long(100), Long(2)], &[&[0x92, 60, 100]]);
    sends(&controls(), "/box/drum", &[Long(90), Long(36), Long(9)], &[&[0xB9, 99, 20], &[0xB9, 98, 36], &[0xB9, 6, 90]]);
    sends(&params(), "/box/param/get", &[Long(1), Long(2), Long(3), Long(4)], &[&[0xF0, 125, 1, 2, 3, 4, 0xF7]]);
    sends(&kit(), "/box/kick", &[Long(90), Long(37), Long(2)], &[&[0x92, 37, 90]]);
}

#[test]
fn a_boolean_is_0_or_1_where_a_value_accepts_it() {
    sends(&plain(), "/box/cc/74", &[Bool(true)], &[&[0xB0, 74, 1]]);
    sends(&controls(), "/box/level", &[Bool(false)], &[&[0xB0, 7, 0]]);
    sends(&params(), "/box/cutoff", &[Bool(true)], &[&[0xF0, 125, 5, 1, 0xF7]]);
    sends(&commands(), "/box/flag", &[Bool(true)], &[&[240, 1, 247]]);
}

#[test]
fn a_boolean_or_a_non_number_in_place_of_a_channel_note_or_number_is_refused_never_defaulted() {
    let d = plain();
    for bad in [Bool(true), s("3"), Nil] {
        refuses(&d, "/box/note/on", &[bad.clone(), Int(1)], "");
        refuses(&d, "/box/note/on", &[Int(60), Int(1), bad.clone()], "");
        refuses(&d, "/box/note/off", &[Int(60), Int(0), bad.clone()], "");
        refuses(&d, "/box/program_change", std::slice::from_ref(&bad), "");
        refuses(&d, "/box/cc/74", &[Int(1), bad.clone()], "");
        refuses(&controls(), "/box/level", &[Int(1), bad.clone()], "");
        refuses(&controls(), "/box/drum", &[Int(1), bad.clone()], "");
        refuses(&kit(), "/box/kick", &[Int(1), bad.clone()], "");
        refuses(&kit(), "/box/kick", &[Int(1), Int(36), bad.clone()], "");
    }
}

#[test]
fn a_non_number_in_place_of_a_value_is_refused_never_defaulted() {
    refuses(&plain(), "/box/note/off", &[Int(60), s("loud")], "");
    refuses(&kit(), "/box/kick", &[s("loud")], "");
    refuses(&kit(), "/box/kick", &[Bool(true)], "");
    refuses(&commands(), "/box/flag", &[s("yes")], "");
    refuses(&commands(), "/box/flag", &[Nil], "");
}
