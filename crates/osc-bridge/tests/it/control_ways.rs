//! A control of a 0.7 driver reaches its messages by ways: the engine sends the value by the
//! first way written that it can send (a CC, an NRPN, an RPN, or the SysEx of a parameter),
//! whose `recognize` is not `none`, which holds in every context (no `in`) and whose `slice`, if it
//! has one, holds the value the way would carry, bounds included; the value, refused outside the
//! reference scale of the control, is scaled to the way, a `slice` changing no scale. Without such
//! a way nothing is sent and the sender gets `/bridge/fault <address> <reason>`. No socket, no
//! MIDI port.

use osc_bridge::programs::Paced;
use std::sync::{Arc, Mutex};

use crate::common::{files, temp};
use crossbeam_channel::bounded;
use osc_bridge::runtime::{dispatch_to_device, DeviceDispatch, ReplyTo, SendOsc};
use rosc::{OscMessage, OscType};
use serde_json::{json, Value};

/// The driver of `document`, loaded from a catalogue folder as the engine loads it.
pub(crate) fn loaded(document: Value) -> osc_bridge::Device {
    let root = temp("ways");
    files(root.path(), &[("acme/box.json", &document.to_string())]);
    osc_bridge::device::load(root.path().join("acme/box.json"))
        .unwrap_or_else(|e| panic!("{e:#}\n{document}"))
}

/// A 0.7 driver at `/box`, whose `cc_params` entries are `entries`, in a device with two modes.
fn controls(entries: Value) -> osc_bridge::Device {
    loaded(json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "contexts": { "mode": { "values": [{ "id": "single" }, { "id": "multi" }] } },
        "cc_params": { "channel": 0, "entries": entries }
    }))
}

/// A 0.5 driver at `/box` whose `cc_params` entries are `entries`.
fn controls05(entries: Value) -> osc_bridge::Device {
    loaded(json!({
        "$schema": crate::common::D05,
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "channel": 0, "entries": entries }
    }))
}

/// What one call queued, and the `(address, reason)` of each fault its sender got.
fn call(
    device: &osc_bridge::Device,
    address: &str,
    args: &[i32],
) -> (Vec<Vec<u8>>, Vec<(String, String)>) {
    call_prepared(device, address, args, |_| {})
}

/// The same call, on a dispatch state that `prepare` has changed first.
pub(crate) fn call_prepared(
    device: &osc_bridge::Device,
    address: &str,
    args: &[i32],
    prepare: impl FnOnce(&mut DeviceDispatch),
) -> (Vec<Vec<u8>>, Vec<(String, String)>) {
    let (tx, rx) = bounded::<Paced>(64);
    let mut state = DeviceDispatch::build(device.clone(), tx);
    prepare(&mut state);
    let faults: Arc<Mutex<Vec<(String, String)>>> = Default::default();
    let sink = faults.clone();
    let reply: ReplyTo = Arc::new(move |_, m| {
        if let (true, [OscType::String(a), OscType::String(r)]) =
            (m.addr == "/bridge/fault", m.args.as_slice())
        {
            sink.lock().unwrap().push((a.clone(), r.clone()));
        }
    });
    let send: SendOsc = Arc::new(|_| {});
    let args = args.iter().map(|v| OscType::Int(*v)).collect();
    dispatch_to_device(
        &state,
        OscMessage {
            addr: address.into(),
            args,
        },
        &send,
        &reply,
        "127.0.0.1:9999".parse().unwrap(),
    );
    let frames = rx.try_iter().map(|p| p.bytes).collect();
    let faults = faults.lock().unwrap().clone();
    (frames, faults)
}

/// The frames of a call that is answered with no fault.
pub(crate) fn sent(device: &osc_bridge::Device, address: &str, args: &[i32]) -> Vec<Vec<u8>> {
    let (frames, faults) = call(device, address, args);
    assert!(faults.is_empty(), "{address} {args:?}: {faults:?}");
    frames
}

/// The reason of the one fault of a call that queues nothing, answered at its address.
pub(crate) fn refused(device: &osc_bridge::Device, address: &str, args: &[i32]) -> String {
    let (frames, faults) = call(device, address, args);
    assert!(
        frames.is_empty(),
        "{address} {args:?} sends nothing: {frames:?}"
    );
    assert_eq!(faults.len(), 1, "{address} {args:?}: {faults:?}");
    assert_eq!(faults[0].0, address, "{faults:?}");
    faults[0].1.clone()
}

fn cc(numbers: Value) -> Value {
    json!({ "ctrlType": "cc", "ctrlIndex": numbers })
}

fn nrpn(msb: u8, lsb: u8, bits: u8, range: [i64; 2]) -> Value {
    json!({ "ctrlType": "nrpn", "ctrlIndex": [msb, lsb], "value_bits": bits, "range": range })
}

// ---- the way chosen ---------------------------------------------------------

#[test]
fn the_first_way_written_is_the_one_sent() {
    let d = controls(json!([
        { "osc": "/cc_first", "ways": [cc(json!([74])), nrpn(1, 2, 7, [0, 127])] },
        { "osc": "/nrpn_first", "ways": [nrpn(1, 3, 7, [0, 127]), cc(json!([75]))] }
    ]));
    assert_eq!(sent(&d, "/box/cc_first", &[9]), [vec![0xB0, 74, 9]]);
    assert_eq!(
        sent(&d, "/box/nrpn_first", &[9]),
        [vec![0xB0, 99, 1], vec![0xB0, 98, 3], vec![0xB0, 6, 9]]
    );
}

#[test]
fn a_0_5_control_that_mixes_a_cc_and_an_nrpn_sends_the_cc_once_converted() {
    let d = controls05(
        json!([{ "osc": "/wave", "cc": 9, "cc_lsb": 41, "nrpn_msb": 3, "nrpn_lsb": 96, "range": [0, 16383] }]),
    );
    assert_eq!(
        sent(&d, "/box/wave", &[8192]),
        [vec![0xB0, 9, 64], vec![0xB0, 41, 0]]
    );
}

#[test]
fn a_way_the_device_does_not_recognise_is_passed_over_whatever_it_transmits() {
    let mut deaf = cc(json!([13]));
    deaf["recognize"] = json!("none");
    deaf["transmit"] = json!("absolute");
    let mut mute = cc(json!([14]));
    mute["transmit"] = json!("none");
    let d = controls(json!([{ "osc": "/a", "ways": [deaf, mute] }]));
    assert_eq!(sent(&d, "/box/a", &[5]), [vec![0xB0, 14, 5]]);
}

#[test]
fn a_way_that_holds_in_a_context_or_in_a_slice_without_the_value_is_passed_over() {
    let mut in_mode = cc(json!([11]));
    in_mode["in"] = json!({ "mode": "single" });
    let mut sliced = cc(json!([12]));
    sliced["slice"] = json!([64, 127]);
    let d = controls(json!([{ "osc": "/a", "ways": [in_mode, sliced, cc(json!([20]))] }]));
    assert_eq!(sent(&d, "/box/a", &[5]), [vec![0xB0, 20, 5]]);
}

#[test]
fn a_way_of_a_kind_the_engine_cannot_send_is_passed_over() {
    let d = controls(json!([{ "osc": "/a", "scale": [0, 127], "ways": [
        { "ctrlType": "pPress", "ctrlIndex": [3] },
        { "ctrlType": "note", "ctrlIndex": [4] }, nrpn(1, 2, 7, [0, 127]) ] }]));
    assert_eq!(
        sent(&d, "/box/a", &[5]),
        [vec![0xB0, 99, 1], vec![0xB0, 98, 2], vec![0xB0, 6, 5]]
    );
}

// ---- the value, within the reference scale then scaled to the way ------------

#[test]
fn a_value_within_the_scale_of_the_control_is_scaled_to_the_way_sent() {
    let mut way = cc(json!([10]));
    way["range"] = json!([0, 127]);
    let d = controls(json!([{ "osc": "/pan", "scale": [-64, 63], "ways": [way] }]));
    for (value, byte) in [(-64, 0), (0, 64), (63, 127)] {
        assert_eq!(
            sent(&d, "/box/pan", &[value]),
            [vec![0xB0, 10, byte]],
            "{value}"
        );
    }
    for value in [-100, 100] {
        refused(&d, "/box/pan", &[value]);
    }
}

#[test]
fn without_a_written_scale_the_most_precise_way_gives_it_and_the_half_rounds_up() {
    let mut coarse = cc(json!([7]));
    coarse["range"] = json!([0, 127]);
    let mut small = cc(json!([8]));
    small["range"] = json!([0, 100]);
    let d = controls(json!([
        { "osc": "/level", "ways": [coarse, nrpn(1, 2, 14, [0, 16383])] },
        { "osc": "/half", "ways": [small, nrpn(1, 3, 14, [0, 200])] }
    ]));
    for (value, byte) in [(0, 0), (8192, 64), (16383, 127)] {
        assert_eq!(
            sent(&d, "/box/level", &[value]),
            [vec![0xB0, 7, byte]],
            "{value}"
        );
    }
    for value in [20000, -1] {
        refused(&d, "/box/level", &[value]);
    }
    assert_eq!(
        sent(&d, "/box/half", &[1]),
        [vec![0xB0, 8, 1]],
        "0.5 goes up"
    );
    assert_eq!(sent(&d, "/box/half", &[200]), [vec![0xB0, 8, 100]]);
}

// ---- no way to send ---------------------------------------------------------

#[test]
fn a_control_without_a_way_loads_sends_nothing_and_answers_a_fault_at_its_address() {
    let d = controls(
        json!([{ "osc": "/partial", "ways": [] }, { "osc": "/ok", "ways": [cc(json!([1]))] }]),
    );
    refused(&d, "/box/partial", &[5]);
    assert_eq!(
        sent(&d, "/box/ok", &[5]),
        [vec![0xB0, 1, 5]],
        "the rest of the driver is driven"
    );
}

#[test]
fn a_control_whose_ways_the_engine_cannot_send_answers_a_fault_at_its_address() {
    let mut deaf = cc(json!([13]));
    deaf["recognize"] = json!("none");
    let d = controls(
        json!([{ "osc": "/a", "ways": [{ "ctrlType": "pPress", "ctrlIndex": [3] }, deaf] }]),
    );
    refused(&d, "/box/a", &[5]);
}

#[test]
fn a_control_whose_ways_hold_only_in_a_context_or_a_slice_names_them_in_its_fault() {
    let mut in_mode = cc(json!([11]));
    in_mode["in"] = json!({ "mode": "single" });
    let mut sliced = cc(json!([12]));
    sliced["slice"] = json!([64, 127]);
    let d = controls(
        json!([{ "osc": "/in", "ways": [in_mode] }, { "osc": "/slice", "ways": [sliced] }]),
    );
    let reason = refused(&d, "/box/in", &[5]);
    assert!(reason.contains("`in`"), "{reason}");
    let reason = refused(&d, "/box/slice", &[5]);
    assert!(reason.contains("slice"), "{reason}");
}

// ---- a way that holds for a slice of its values ------------------------------

/// An NRPN way 0/`lsb` of 7 bits over `range`, that holds for `slice`.
fn sliced_nrpn(lsb: u8, range: [i64; 2], slice: [i64; 2]) -> Value {
    with(nrpn(0, lsb, 7, range), "slice", json!(slice))
}

/// The whole numbers a reason writes.
fn numbers(reason: &str) -> Vec<i64> {
    reason
        .split(|c: char| !c.is_ascii_digit())
        .filter_map(|n| n.parse().ok())
        .collect()
}

fn assert_gives(reason: &str, expected: &[i64]) {
    let given = numbers(reason);
    for n in expected {
        assert!(given.contains(n), "{n} is not given: {reason}");
    }
}

#[test]
fn a_way_whose_slice_holds_the_value_sends_its_message_and_nothing_else() {
    let d = controls(json!([{ "osc": "/a", "ways": [sliced_nrpn(122, [12, 13], [12, 13])] }]));
    for value in [12u8, 13] {
        assert_eq!(
            sent(&d, "/box/a", &[i32::from(value), 3]),
            [vec![0xB3, 99, 0], vec![0xB3, 98, 122], vec![0xB3, 6, value]],
            "{value}"
        );
    }
}

#[test]
fn a_value_outside_the_slice_sends_nothing_and_the_reason_gives_it_with_the_slice() {
    let d = controls(json!([{ "osc": "/a", "ways": [sliced_nrpn(71, [0, 31], [0, 15])] }]));
    let reason = refused(&d, "/box/a", &[20]);
    assert!(reason.contains("slice"), "{reason}");
    assert_gives(&reason, &[20, 0, 15, 71]);
}

#[test]
fn the_bounds_of_a_slice_are_included() {
    let d = controls(json!([{ "osc": "/a", "ways": [sliced_nrpn(71, [0, 63], [16, 31])] }]));
    for value in [16u8, 31] {
        assert_eq!(
            sent(&d, "/box/a", &[i32::from(value)]),
            entry(0, 71, value, None),
            "{value}"
        );
    }
    for value in [15, 32] {
        let reason = refused(&d, "/box/a", &[value]);
        assert_gives(&reason, &[i64::from(value), 16, 31]);
    }
}

#[test]
fn a_slice_is_judged_against_the_value_scaled_to_its_way_the_first_holding_way_being_sent() {
    let d = controls(json!([{ "osc": "/a", "scale": [0, 31], "ways": [
        sliced_nrpn(1, [0, 31], [0, 15]),
        sliced_nrpn(2, [0, 62], [32, 62]) ] }]));
    for (value, lsb, carried) in [
        (5, 1, 5),
        (15, 1, 15),
        (16, 2, 32),
        (20, 2, 40),
        (31, 2, 62),
    ] {
        assert_eq!(
            sent(&d, "/box/a", &[value]),
            entry(0, lsb, carried, None),
            "{value}"
        );
    }
}

#[test]
fn a_way_without_a_slice_holds_for_every_value_and_the_first_written_goes_first() {
    let d = controls(json!([
        { "osc": "/sliced_first", "ways": [sliced_nrpn(1, [0, 31], [0, 15]), nrpn(0, 2, 7, [0, 31])] },
        { "osc": "/whole_first", "ways": [nrpn(0, 3, 7, [0, 31]), sliced_nrpn(4, [0, 31], [0, 15])] }
    ]));
    assert_eq!(sent(&d, "/box/sliced_first", &[5]), entry(0, 1, 5, None));
    assert_eq!(sent(&d, "/box/sliced_first", &[20]), entry(0, 2, 20, None));
    assert_eq!(sent(&d, "/box/whole_first", &[5]), entry(0, 3, 5, None));
}

#[test]
fn a_slice_is_judged_against_the_result_of_the_transform() {
    let d = loaded(json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "capabilities": ["lua"],
        "cc_params": { "channel": 0, "entries": [
            { "osc": "/a", "scale": [0, 62], "transform": "return value * 2",
              "ways": [sliced_nrpn(71, [0, 62], [32, 62])] }
        ] }
    }));
    assert_eq!(sent(&d, "/box/a", &[20]), entry(0, 71, 40, None));
    let reason = refused(&d, "/box/a", &[13]);
    assert_gives(&reason, &[13, 26, 32, 62, 71]);
}

#[test]
fn a_slice_is_judged_against_the_pitch_bend_the_value_is_converted_to() {
    let bend = with(p_bend(), "slice", json!([640, 650]));
    let d = one(Some([0, 127]), json!([bend]));
    assert_eq!(sent(&d, "/box/a", &[5]), [vec![0xE0, 5, 5]]);
    refused(&d, "/box/a", &[6]);
}

#[test]
fn the_reason_of_a_value_no_slice_holds_names_each_way_with_what_it_would_carry() {
    let d = controls(json!([{ "osc": "/a", "scale": [0, 31], "ways": [
        sliced_nrpn(71, [0, 31], [0, 15]),
        sliced_nrpn(93, [0, 62], [50, 62]) ] }]));
    let reason = refused(&d, "/box/a", &[20]);
    assert!(reason.contains("slice"), "{reason}");
    assert_gives(&reason, &[20, 71, 0, 15, 93, 40, 50, 62]);
}

#[test]
fn two_controls_sharing_a_number_in_disjoint_slices_are_each_played_by_their_address() {
    let d = controls(json!([
        { "osc": "/low", "ways": [sliced_nrpn(122, [0, 15], [0, 15])] },
        { "osc": "/high", "ways": [sliced_nrpn(122, [16, 31], [16, 31])] }
    ]));
    assert_eq!(sent(&d, "/box/low", &[9]), entry(0, 122, 9, None));
    assert_eq!(sent(&d, "/box/high", &[25]), entry(0, 122, 25, None));
    refused(&d, "/box/low", &[25]);
    refused(&d, "/box/high", &[9]);
}

#[test]
fn a_way_bound_to_a_context_is_not_sent_even_when_its_slice_holds_the_value() {
    let mut both = sliced_nrpn(1, [0, 127], [0, 63]);
    both["in"] = json!({ "mode": "single" });
    let mut in_mode = cc(json!([11]));
    in_mode["in"] = json!({ "mode": "multi" });
    let d = controls(json!([
        { "osc": "/both", "ways": [both] },
        { "osc": "/apart", "ways": [in_mode, sliced_nrpn(2, [0, 127], [0, 63])] }
    ]));
    let reason = refused(&d, "/box/both", &[5]);
    assert!(reason.contains("`in`"), "{reason}");
    let reason = refused(&d, "/box/apart", &[100]);
    assert!(reason.contains("`in`"), "{reason}");
    assert!(reason.contains("slice"), "{reason}");
}

// ---- Pitch Bend and Channel Pressure ----------------------------------------

fn p_bend() -> Value {
    json!({ "ctrlType": "pBend" })
}

fn ch_press() -> Value {
    json!({ "ctrlType": "chPress" })
}

/// `way` with `key` set to `value`.
fn with(mut way: Value, key: &str, value: Value) -> Value {
    way[key] = value;
    way
}

/// A driver whose one control, `/box/a`, has `ways` and the reference scale `scale`, if written.
/// One control claims a Pitch Bend or a Channel Pressure, so each case has a driver of its own.
fn one(scale: Option<[i64; 2]>, ways: Value) -> osc_bridge::Device {
    let mut entry = json!({ "osc": "/a", "ways": ways });
    if let Some(scale) = scale {
        entry["scale"] = json!(scale);
    }
    controls(json!([entry]))
}

#[test]
fn a_pitch_bend_way_sends_the_value_on_14_bits_low_byte_first() {
    let d = one(None, json!([p_bend()]));
    for (value, low, high) in [
        (0, 0, 0),
        (127, 127, 0),
        (300, 44, 2),
        (8192, 0, 64),
        (16383, 127, 127),
    ] {
        assert_eq!(
            sent(&d, "/box/a", &[value]),
            [vec![0xE0, low, high]],
            "{value}"
        );
    }
    let ranged = one(None, json!([with(p_bend(), "range", json!([0, 8000]))]));
    assert_eq!(sent(&ranged, "/box/a", &[8000]), [vec![0xE0, 64, 62]]);
}

#[test]
fn a_channel_pressure_way_sends_the_value_in_one_data_byte() {
    let d = one(None, json!([ch_press()]));
    for value in [0, 64, 127] {
        assert_eq!(
            sent(&d, "/box/a", &[value]),
            [vec![0xD0, value as u8]],
            "{value}"
        );
    }
    let ranged = one(None, json!([with(ch_press(), "range", json!([0, 100]))]));
    assert_eq!(sent(&ranged, "/box/a", &[100]), [vec![0xD0, 100]]);
}

#[test]
fn a_pitch_bend_or_channel_pressure_takes_its_channel_as_a_cc_does() {
    let d = loaded(json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "channel": 3, "entries": [
            { "osc": "/bend", "ways": [p_bend()] },
            { "osc": "/press", "ways": [ch_press()] }
        ] }
    }));
    assert_eq!(sent(&d, "/box/bend", &[8192]), [vec![0xE3, 0, 64]]);
    assert_eq!(sent(&d, "/box/press", &[5]), [vec![0xD3, 5]]);
    assert_eq!(sent(&d, "/box/bend", &[8192, 9]), [vec![0xE9, 0, 64]]);
    assert_eq!(sent(&d, "/box/press", &[5, 15]), [vec![0xDF, 5]]);
    refused(&d, "/box/bend", &[8192, 16]);
    refused(&d, "/box/press", &[5, -1]);
}

#[test]
fn a_pitch_bend_or_channel_pressure_refuses_a_value_outside_its_range() {
    for (way, outside) in [(p_bend(), [-1, 16384]), (ch_press(), [-1, 128])] {
        let d = one(None, json!([way]));
        for value in outside {
            refused(&d, "/box/a", &[value]);
        }
    }
    let wide_press = with(ch_press(), "range", json!([0, 200]));
    let wide_bend = with(p_bend(), "range", json!([0, 20000]));
    for (way, value) in [(wide_press, 150), (wide_bend, 17000)] {
        let reason = refused(&one(None, json!([way])), "/box/a", &[value]);
        assert!(reason.contains(&value.to_string()), "{reason}");
    }
}

#[test]
fn a_pitch_bend_or_channel_pressure_way_with_a_negative_minimum_sends_nothing() {
    let bend = with(p_bend(), "range", json!([-8192, 8191]));
    let press = with(ch_press(), "range", json!([-64, 63]));
    for way in [bend, press] {
        let d = one(None, json!([way, cc(json!([10]))]));
        let reason = refused(&d, "/box/a", &[0]);
        assert!(
            reason.contains("range") && reason.contains("cod"),
            "{reason}"
        );
    }
}

#[test]
fn a_scale_other_than_the_range_of_the_pitch_bend_is_converted_linearly_without_recentring() {
    let signed = one(Some([-64, 63]), json!([p_bend()]));
    assert_eq!(sent(&signed, "/box/a", &[0]), [vec![0xE0, 64, 64]], "8256");
    assert_eq!(sent(&signed, "/box/a", &[-64]), [vec![0xE0, 0, 0]]);
    assert_eq!(sent(&signed, "/box/a", &[63]), [vec![0xE0, 127, 127]]);
    refused(&signed, "/box/a", &[64]);
    let half = one(Some([0, 2]), json!([p_bend()]));
    assert_eq!(
        sent(&half, "/box/a", &[1]),
        [vec![0xE0, 0, 64]],
        "8191.5 goes up"
    );
    let press = one(Some([-64, 63]), json!([ch_press()]));
    assert_eq!(sent(&press, "/box/a", &[0]), [vec![0xD0, 64]]);
}

#[test]
fn a_pitch_bend_or_channel_pressure_written_first_is_sent_before_a_later_cc_nrpn_or_rpn() {
    let bend = one(Some([0, 127]), json!([p_bend(), cc(json!([74]))]));
    assert_eq!(sent(&bend, "/box/a", &[127]), [vec![0xE0, 127, 127]]);
    for later in [nrpn(1, 2, 7, [0, 127]), rpn(1, 7, [0, 127])] {
        let press = one(None, json!([ch_press(), later]));
        assert_eq!(sent(&press, "/box/a", &[9]), [vec![0xD0, 9]]);
    }
    let cc_first = one(Some([0, 127]), json!([cc(json!([75])), p_bend()]));
    assert_eq!(sent(&cc_first, "/box/a", &[9]), [vec![0xB0, 75, 9]]);
}

#[test]
fn a_pitch_bend_or_channel_pressure_way_deaf_or_bound_to_a_context_or_a_slice_is_passed_over() {
    for way in [p_bend(), ch_press()] {
        for (key, value) in [
            ("recognize", json!("none")),
            ("in", json!({ "mode": "single" })),
            ("slice", json!([1000, 2000])),
        ] {
            let passed = with(way.clone(), key, value);
            let d = one(Some([0, 127]), json!([passed, cc(json!([20]))]));
            assert_eq!(sent(&d, "/box/a", &[5]), [vec![0xB0, 20, 5]], "{key}");
        }
    }
    let deaf = with(ch_press(), "recognize", json!("none"));
    let d = one(None, json!([deaf, p_bend()]));
    assert_eq!(sent(&d, "/box/a", &[8192]), [vec![0xE0, 0, 64]]);
}

// ---- the data bytes of a way ------------------------------------------------

fn two_cc(msb: u8, range: [i64; 2]) -> Value {
    json!({ "ctrlType": "cc", "ctrlIndex": [msb, msb + 32], "value_bits": 14, "range": range })
}

fn rpn(lsb: u8, bits: u8, range: [i64; 2]) -> Value {
    json!({ "ctrlType": "rpn", "ctrlIndex": [0, lsb], "value_bits": bits, "range": range })
}

/// The Data Entry messages of an NRPN `msb`/`lsb`: the two numbers, then CC 6 and, with `low`, CC 38.
fn entry(msb: u8, lsb: u8, high: u8, low: Option<u8>) -> Vec<Vec<u8>> {
    let mut out = vec![
        vec![0xB0, 99, msb],
        vec![0xB0, 98, lsb],
        vec![0xB0, 6, high],
    ];
    out.extend(low.map(|l| vec![0xB0, 38, l]));
    out
}

fn rpn_entry(lsb: u8, high: u8, low: Option<u8>) -> Vec<Vec<u8>> {
    let mut out = vec![
        vec![0xB0, 101, 0],
        vec![0xB0, 100, lsb],
        vec![0xB0, 6, high],
    ];
    out.extend(low.map(|l| vec![0xB0, 38, l]));
    out
}

#[test]
fn an_nrpn_or_rpn_of_14_bits_sends_cc_6_then_cc_38_whatever_the_maximum_of_its_range() {
    let d = controls(json!([
        { "osc": "/narrow", "ways": [nrpn(3, 76, 14, [0, 8])] },
        { "osc": "/seven_wide", "ways": [nrpn(3, 77, 14, [0, 127])] },
        { "osc": "/wide", "ways": [nrpn(3, 75, 14, [0, 128])] },
        { "osc": "/rpn/narrow", "ways": [rpn(1, 14, [0, 24])] },
        { "osc": "/rpn/wide", "ways": [rpn(2, 14, [0, 16383])] }
    ]));
    assert_eq!(sent(&d, "/box/narrow", &[5]), entry(3, 76, 0, Some(5)));
    assert_eq!(
        sent(&d, "/box/seven_wide", &[127]),
        entry(3, 77, 0, Some(127))
    );
    assert_eq!(sent(&d, "/box/wide", &[128]), entry(3, 75, 1, Some(0)));
    assert_eq!(
        sent(&d, "/box/rpn/narrow", &[12]),
        rpn_entry(1, 0, Some(12))
    );
    assert_eq!(sent(&d, "/box/rpn/wide", &[300]), rpn_entry(2, 2, Some(44)));
}

#[test]
fn an_nrpn_or_rpn_of_7_bits_sends_cc_6_alone() {
    let d = controls(json!([
        { "osc": "/nrpn", "ways": [nrpn(3, 77, 7, [0, 127])] },
        { "osc": "/rpn", "ways": [rpn(1, 7, [0, 24])] },
        { "osc": "/wide_range", "ways": [nrpn(3, 78, 7, [0, 16383])] }
    ]));
    assert_eq!(sent(&d, "/box/nrpn", &[100]), entry(3, 77, 100, None));
    assert_eq!(sent(&d, "/box/rpn", &[12]), rpn_entry(1, 12, None));
    assert_eq!(sent(&d, "/box/wide_range", &[127]), entry(3, 78, 127, None));
}

#[test]
fn a_cc_of_two_numbers_always_sends_both_data_bytes() {
    let d = controls(json!([
        { "osc": "/wide", "ways": [two_cc(9, [0, 16383])] },
        { "osc": "/narrow", "ways": [two_cc(10, [0, 127])] }
    ]));
    assert_eq!(
        sent(&d, "/box/wide", &[300]),
        [vec![0xB0, 9, 2], vec![0xB0, 41, 44]]
    );
    assert_eq!(
        sent(&d, "/box/narrow", &[100]),
        [vec![0xB0, 10, 0], vec![0xB0, 42, 100]]
    );
}

#[test]
fn a_cc_of_one_number_is_7_bits_whatever_the_maximum_of_its_range() {
    let wide = json!({ "ctrlType": "cc", "ctrlIndex": [9], "range": [0, 16383] });
    let current = controls(json!([{ "osc": "/a", "ways": [wide] }]));
    let earlier = controls05(json!([{ "osc": "/a", "cc": 9, "range": [0, 255] }]));
    for d in [current, earlier] {
        for value in [0, 100, 127] {
            assert_eq!(
                sent(&d, "/box/a", &[value]),
                [vec![0xB0, 9, value as u8]],
                "{value}"
            );
        }
        for value in [128, 200] {
            let reason = refused(&d, "/box/a", &[value]);
            assert!(reason.contains(&value.to_string()), "{reason}");
        }
    }
}

#[test]
fn a_value_that_does_not_fit_the_width_of_the_way_is_refused_never_cut() {
    let d = controls(json!([
        { "osc": "/nrpn", "ways": [nrpn(3, 77, 7, [0, 16383])] },
        { "osc": "/rpn", "ways": [rpn(1, 7, [0, 16383])] },
        { "osc": "/fine", "ways": [nrpn(3, 78, 14, [0, 20000])] },
        { "osc": "/two_cc", "ways": [two_cc(9, [0, 20000])] }
    ]));
    for (address, value) in [
        ("/box/nrpn", 128),
        ("/box/nrpn", 300),
        ("/box/rpn", 200),
        ("/box/fine", 16384),
        ("/box/two_cc", 17000),
    ] {
        let reason = refused(&d, address, &[value]);
        assert!(reason.contains(&value.to_string()), "{address}: {reason}");
    }
    assert_eq!(
        sent(&d, "/box/fine", &[16383]),
        entry(3, 78, 127, Some(127))
    );
}

// ---- a signed range: two's complement ----------------------------------------

#[test]
fn a_cc_nrpn_or_rpn_of_a_signed_range_sends_its_values_in_twos_complement_on_its_width() {
    let d = controls(json!([
        { "osc": "/cc", "ways": [with(cc(json!([10])), "range", json!([-64, 63]))] },
        { "osc": "/two_cc", "ways": [two_cc(9, [-8192, 8191])] },
        { "osc": "/nrpn", "ways": [nrpn(3, 1, 14, [-3600, 3600])] },
        { "osc": "/nrpn/seven", "ways": [nrpn(3, 2, 7, [-64, 63])] },
        { "osc": "/nrpn/narrow", "ways": [nrpn(3, 3, 14, [-64, 63])] },
        { "osc": "/rpn", "ways": [rpn(1, 14, [-3600, 3600])] },
        { "osc": "/rpn/seven", "ways": [rpn(2, 7, [-64, 63])] }
    ]));
    for (value, byte) in [(-64, 64), (-1, 127), (0, 0), (63, 63)] {
        assert_eq!(
            sent(&d, "/box/cc", &[value]),
            [vec![0xB0, 10, byte]],
            "{value}"
        );
    }
    assert_eq!(
        sent(&d, "/box/two_cc", &[-3600]),
        [vec![0xB0, 9, 99], vec![0xB0, 41, 112]]
    );
    assert_eq!(sent(&d, "/box/nrpn", &[-3600]), entry(3, 1, 99, Some(112)));
    assert_eq!(sent(&d, "/box/nrpn", &[3600]), entry(3, 1, 28, Some(16)));
    assert_eq!(sent(&d, "/box/nrpn/seven", &[-1]), entry(3, 2, 127, None));
    assert_eq!(
        sent(&d, "/box/nrpn/narrow", &[-1]),
        entry(3, 3, 127, Some(127))
    );
    assert_eq!(sent(&d, "/box/rpn", &[-3600]), rpn_entry(1, 99, Some(112)));
    assert_eq!(sent(&d, "/box/rpn/seven", &[-1]), rpn_entry(2, 127, None));
}

#[test]
fn a_signed_value_the_width_does_not_hold_is_refused_and_the_others_are_sent() {
    let d = controls(json!([
        { "osc": "/seven", "ways": [nrpn(3, 1, 7, [-200, 200])] },
        { "osc": "/wide", "ways": [nrpn(3, 2, 14, [-10000, 10000])] }
    ]));
    for (address, value) in [
        ("/box/seven", -65),
        ("/box/seven", 64),
        ("/box/seven", -200),
        ("/box/wide", -8193),
        ("/box/wide", 8192),
    ] {
        let reason = refused(&d, address, &[value]);
        assert!(reason.contains(&value.to_string()), "{address}: {reason}");
    }
    assert_eq!(sent(&d, "/box/seven", &[-64]), entry(3, 1, 64, None));
    assert_eq!(sent(&d, "/box/seven", &[63]), entry(3, 1, 63, None));
    assert_eq!(sent(&d, "/box/wide", &[-8192]), entry(3, 2, 64, Some(0)));
    assert_eq!(sent(&d, "/box/wide", &[8191]), entry(3, 2, 63, Some(127)));
}

#[test]
fn a_value_is_scaled_to_a_signed_way_before_it_is_coded_in_twos_complement() {
    let d = controls(json!([
        { "osc": "/cc", "scale": [0, 127], "ways": [with(cc(json!([10])), "range", json!([-64, 63]))] },
        { "osc": "/nrpn", "scale": [0, 127], "ways": [nrpn(3, 1, 14, [-8192, 8191])] }
    ]));
    for (value, byte) in [(0, 64), (64, 0), (127, 63)] {
        assert_eq!(
            sent(&d, "/box/cc", &[value]),
            [vec![0xB0, 10, byte]],
            "{value}"
        );
    }
    assert_eq!(sent(&d, "/box/nrpn", &[0]), entry(3, 1, 64, Some(0)));
    assert_eq!(sent(&d, "/box/nrpn", &[127]), entry(3, 1, 63, Some(127)));
}

#[test]
fn a_0_4_or_0_5_control_of_a_signed_range_sends_twos_complement_on_the_width_its_maximum_gives() {
    for version in ["0.4", "0.5"] {
        let d = controls_of(
            version,
            json!([
                { "osc": "/cc", "cc": 11, "range": [-64, 63] },
                { "osc": "/cc/two_narrow", "cc": 9, "cc_lsb": 41, "range": [-64, 63] },
                { "osc": "/cc/two_wide", "cc": 10, "cc_lsb": 42, "range": [-3600, 3600] },
                { "osc": "/nrpn/narrow", "nrpn_msb": 3, "nrpn_lsb": 1, "range": [-64, 63] },
                { "osc": "/nrpn/wide", "nrpn_msb": 3, "nrpn_lsb": 2, "range": [-3600, 3600] },
                { "osc": "/rpn/narrow", "rpn_msb": 0, "rpn_lsb": 1, "range": [-64, 63] },
                { "osc": "/rpn/wide", "rpn_msb": 0, "rpn_lsb": 2, "range": [-3600, 3600] }
            ]),
        );
        assert_eq!(
            sent(&d, "/box/cc", &[-1]),
            [vec![0xB0, 11, 127]],
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/cc/two_narrow", &[-1]),
            [vec![0xB0, 9, 127]],
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/cc/two_wide", &[-3600]),
            [vec![0xB0, 10, 99], vec![0xB0, 42, 112]],
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/nrpn/narrow", &[-1]),
            entry(3, 1, 127, None),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/nrpn/wide", &[-3600]),
            entry(3, 2, 99, Some(112)),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/rpn/narrow", &[-1]),
            rpn_entry(1, 127, None),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/rpn/wide", &[-3600]),
            rpn_entry(2, 99, Some(112)),
            "{version}"
        );
    }
}

#[test]
fn a_way_that_refuses_a_value_is_not_passed_over_for_a_later_one() {
    let d = controls(json!([
        { "osc": "/narrow_first", "scale": [0, 16383], "ways": [nrpn(3, 77, 7, [0, 16383]), nrpn(3, 78, 14, [0, 16383])] },
        { "osc": "/signed_first", "scale": [-100, 100], "ways": [
            { "ctrlType": "cc", "ctrlIndex": [10], "range": [-100, 100] }, cc(json!([11])) ] }
    ]));
    refused(&d, "/box/narrow_first", &[200]);
    refused(&d, "/box/signed_first", &[-80]);
}

// ---- a driver that does not say the width (0.4 and 0.5) ----------------------

/// A driver at `/box` of `version` whose `cc_params` entries are `entries`.
fn controls_of(version: &str, entries: Value) -> osc_bridge::Device {
    loaded(of_version(
        version,
        json!({
            "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
            "cc_params": { "channel": 0, "entries": entries }
        }),
    ))
}

/// `document` written in `version`: a 0.4 text names no schema.
fn of_version(version: &str, mut document: Value) -> Value {
    if version != "0.4" {
        document["$schema"] = json!(format!("https://w3id.org/osd/{version}/device.schema.json"));
    }
    document
}

#[test]
fn a_0_4_or_0_5_control_sends_two_data_bytes_only_when_its_maximum_is_above_127() {
    for version in ["0.4", "0.5"] {
        let d = controls_of(
            version,
            json!([
                { "osc": "/nrpn/narrow", "nrpn_msb": 3, "nrpn_lsb": 76, "range": [0, 127] },
                { "osc": "/nrpn/wide", "nrpn_msb": 3, "nrpn_lsb": 75, "range": [0, 128] },
                { "osc": "/rpn/narrow", "rpn_msb": 0, "rpn_lsb": 1, "range": [0, 24] },
                { "osc": "/rpn/wide", "rpn_msb": 0, "rpn_lsb": 2, "range": [0, 16383] },
                { "osc": "/cc/narrow", "cc": 9, "cc_lsb": 41, "range": [0, 127] },
                { "osc": "/cc/wide", "cc": 10, "cc_lsb": 42, "range": [0, 16383] }
            ]),
        );
        assert_eq!(
            sent(&d, "/box/nrpn/narrow", &[5]),
            entry(3, 76, 5, None),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/nrpn/wide", &[5]),
            entry(3, 75, 0, Some(5)),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/rpn/narrow", &[12]),
            rpn_entry(1, 12, None),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/rpn/wide", &[300]),
            rpn_entry(2, 2, Some(44)),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/cc/narrow", &[100]),
            [vec![0xB0, 9, 100]],
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/cc/wide", &[300]),
            [vec![0xB0, 10, 2], vec![0xB0, 42, 44]],
            "{version}"
        );
    }
}

#[test]
fn a_0_6_driver_says_the_width_so_a_narrow_range_of_14_bits_sends_both_bytes() {
    let d = controls_of(
        "0.6",
        json!([{ "osc": "/a", "nrpn_msb": 3, "nrpn_lsb": 76, "value_bits": 14, "range": [0, 127] }]),
    );
    assert_eq!(sent(&d, "/box/a", &[5]), entry(3, 76, 0, Some(5)));
}

// ---- a driver built on another's MIDI -----------------------------------------

/// The card `acme/card` of version `card`, built with `midi_of` on a driver of version `target`.
/// The target writes `/kept` and `/replaced`; the card replaces `/replaced` and adds `/added`, all
/// narrow NRPN and two-CC ways.
fn built_on(target: &str, card: &str) -> osc_bridge::Device {
    let control = |version: &str, address: &str, lsb: u8| match version {
        "0.7" | "0.8" => json!({ "osc": address, "ways": [nrpn(3, lsb, 14, [0, 127])] }),
        _ => json!({ "osc": address, "nrpn_msb": 3, "nrpn_lsb": lsb, "range": [0, 127] }),
    };
    let stock = of_version(
        target,
        json!({ "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "cc_params": { "channel": 0, "entries": [control(target, "/kept", 1), control(target, "/replaced", 2)] } }),
    );
    let own = of_version(
        card,
        json!({ "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "midi_of": "acme/stock",
        "cc_params": { "entries": [control(card, "/replaced", 12), control(card, "/added", 3)] } }),
    );
    let root = temp("ways-midi-of");
    files(
        root.path(),
        &[
            ("acme/stock.json", &stock.to_string()),
            ("acme/card.json", &own.to_string()),
        ],
    );
    osc_bridge::device::load(root.path().join("acme/card.json")).unwrap_or_else(|e| panic!("{e:#}"))
}

#[test]
fn a_0_7_card_keeps_the_bytes_of_the_0_5_settings_it_takes_from_its_target() {
    let d = built_on("0.5", "0.7");
    assert_eq!(sent(&d, "/box/kept", &[5]), entry(3, 1, 5, None));
    assert_eq!(sent(&d, "/box/replaced", &[5]), entry(3, 12, 0, Some(5)));
    assert_eq!(sent(&d, "/box/added", &[5]), entry(3, 3, 0, Some(5)));
}

#[test]
fn a_0_5_card_keeps_the_bytes_of_its_own_settings_and_not_of_those_of_its_0_7_target() {
    let d = built_on("0.7", "0.5");
    assert_eq!(sent(&d, "/box/kept", &[5]), entry(3, 1, 0, Some(5)));
    assert_eq!(sent(&d, "/box/replaced", &[5]), entry(3, 12, 5, None));
    assert_eq!(sent(&d, "/box/added", &[5]), entry(3, 3, 5, None));
}

#[test]
fn a_set_holding_a_0_8_file_sends_the_bytes_the_same_files_send_in_one_version() {
    // (target, card, then the data bytes of the control taken from the target, of the one the card
    // replaces and of the one it adds): each file keeps the width its own version says.
    let narrow = (5, None);
    let wide = (0, Some(5));
    for (target, card, kept, replaced, added) in [
        ("0.7", "0.8", wide, wide, wide),
        ("0.8", "0.7", wide, wide, wide),
        ("0.5", "0.8", narrow, wide, wide),
        ("0.4", "0.8", narrow, wide, wide),
        ("0.8", "0.5", wide, narrow, narrow),
        ("0.8", "0.4", wide, narrow, narrow),
    ] {
        let d = built_on(target, card);
        for (address, lsb, (high, low)) in [
            ("/box/kept", 1, kept),
            ("/box/replaced", 12, replaced),
            ("/box/added", 3, added),
        ] {
            assert_eq!(
                sent(&d, address, &[5]),
                entry(3, lsb, high, low),
                "{target} under {card}: {address}"
            );
        }
    }
}

#[test]
fn a_0_7_sheet_with_a_0_8_maker_profile_sends_the_bytes_of_the_same_sheet_with_a_0_7_one() {
    for version in ["0.7", "0.8"] {
        let mut profile = json!({"$schema":"https://w3id.org/osd/0.8/profile.schema.json","programs":{"banks":[{"name":"A","size":100}],"before":[[240,125,9,247]]}});
        profile["$schema"] = json!(format!(
            "https://w3id.org/osd/{version}/profile.schema.json"
        ));
        let root = temp("ways-profile");
        files(root.path(), &[
            ("acme/_profile.json", &profile.to_string()),
            ("acme/box.json", &json!({"$schema":"https://w3id.org/osd/0.7/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"programs":{"profile":"acme"},"cc_params":{"channel":0,"entries":[{"osc":"/a","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,1],"value_bits":14,"range":[0,127]}]}]}}).to_string()),
        ]);
        let d = osc_bridge::device::load(root.path().join("acme/box.json"))
            .unwrap_or_else(|e| panic!("{version}: {e:#}"));
        assert_eq!(
            sent(&d, "/box/a", &[5]),
            entry(3, 1, 0, Some(5)),
            "{version}"
        );
        assert_eq!(
            sent(&d, "/box/program/recall", &[0, 4]),
            [vec![0xF0, 125, 9, 0xF7], vec![0xC0, 3]],
            "{version}"
        );
    }
}

// ---- the width a 0.8 sheet does not know, and its signed ways ----------------

#[test]
fn an_nrpn_or_rpn_of_unknown_width_sends_nothing_with_or_without_a_range_and_says_so() {
    let d = loaded(
        json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"cc_params":{"channel":0,"entries":[{"osc":"/bare","ways":[{"ctrlType":"nrpn","ctrlIndex":[1,2],"value_bits":"unknown"}]},{"osc":"/ranged","ways":[{"ctrlType":"nrpn","ctrlIndex":[1,3],"value_bits":"unknown","range":[0,100]}]},{"osc":"/signed","ways":[{"ctrlType":"nrpn","ctrlIndex":[1,4],"value_bits":"unknown","range":[-100,100]}]},{"osc":"/rbare","ways":[{"ctrlType":"rpn","ctrlIndex":[0,1],"value_bits":"unknown"}]},{"osc":"/rranged","ways":[{"ctrlType":"rpn","ctrlIndex":[0,2],"value_bits":"unknown","range":[0,24]}]}]}}),
    );
    for address in [
        "/box/bare",
        "/box/ranged",
        "/box/signed",
        "/box/rbare",
        "/box/rranged",
    ] {
        for value in [0, 5] {
            let why = refused(&d, address, &[value]);
            assert!(
                why.contains("width") && why.contains("unknown"),
                "{address} {value}: {why}"
            );
        }
    }
}

#[test]
fn a_signed_way_without_a_range_sends_the_signed_scale_of_its_width_in_twos_complement() {
    let d = loaded(
        json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"cc_params":{"channel":0,"entries":[{"osc":"/narrow","ways":[{"ctrlType":"cc","ctrlIndex":[20],"sign_mode":"twos_complement"}]},{"osc":"/pair","ways":[{"ctrlType":"cc","ctrlIndex":[21,53],"value_bits":14,"sign_mode":"twos_complement"}]},{"osc":"/nrpn/wide","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,2],"value_bits":14,"sign_mode":"twos_complement"}]},{"osc":"/nrpn/narrow","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,1],"value_bits":7,"sign_mode":"twos_complement"}]},{"osc":"/scaled","scale":[0,127],"ways":[{"ctrlType":"cc","ctrlIndex":[22],"sign_mode":"twos_complement"}]}]}}),
    );
    let cc = |n: u8, v: u8| vec![0xB0, n, v];
    for (value, byte) in [(-64, 64), (-1, 127), (0, 0), (63, 63)] {
        assert_eq!(sent(&d, "/box/narrow", &[value]), [cc(20, byte)], "{value}");
        assert_eq!(
            sent(&d, "/box/nrpn/narrow", &[value]),
            entry(3, 1, byte, None),
            "{value}"
        );
    }
    for (value, high, low) in [
        (-8192, 64, 0),
        (-3600, 99, 112),
        (-1, 127, 127),
        (8191, 63, 127),
    ] {
        assert_eq!(
            sent(&d, "/box/nrpn/wide", &[value]),
            entry(3, 2, high, Some(low)),
            "{value}"
        );
        assert_eq!(
            sent(&d, "/box/pair", &[value]),
            [cc(21, high), cc(53, low)],
            "{value}"
        );
    }
    for value in [-65, 64] {
        refused(&d, "/box/narrow", &[value]);
        refused(&d, "/box/nrpn/narrow", &[value]);
    }
    refused(&d, "/box/nrpn/wide", &[8192]);
}

#[test]
fn a_signed_way_under_an_unsigned_scale_receives_the_value_scaled_on_its_signed_scale() {
    let d = loaded(
        json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"cc_params":{"channel":0,"entries":[{"osc":"/narrow","ways":[{"ctrlType":"cc","ctrlIndex":[20],"sign_mode":"twos_complement"}]},{"osc":"/pair","ways":[{"ctrlType":"cc","ctrlIndex":[21,53],"value_bits":14,"sign_mode":"twos_complement"}]},{"osc":"/nrpn/wide","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,2],"value_bits":14,"sign_mode":"twos_complement"}]},{"osc":"/nrpn/narrow","ways":[{"ctrlType":"nrpn","ctrlIndex":[3,1],"value_bits":7,"sign_mode":"twos_complement"}]},{"osc":"/scaled","scale":[0,127],"ways":[{"ctrlType":"cc","ctrlIndex":[22],"sign_mode":"twos_complement"}]}]}}),
    );
    assert_eq!(sent(&d, "/box/scaled", &[0]), [vec![0xB0, 22, 64]]);
    assert_eq!(sent(&d, "/box/scaled", &[127]), [vec![0xB0, 22, 63]]);
}

#[test]
fn an_nrpn_way_with_a_block_takes_its_lsb_from_the_call_within_the_block_then_the_channel() {
    let mut way = nrpn(20, 40, 7, [0, 127]);
    way["nrpn_lsb_range"] = json!([12, 108]);
    let d = controls(json!([{ "osc": "/drum", "ways": [way] }]));
    assert_eq!(
        sent(&d, "/box/drum", &[90, 36, 9]),
        [vec![0xB9, 99, 20], vec![0xB9, 98, 36], vec![0xB9, 6, 90]]
    );
    refused(&d, "/box/drum", &[90, 5]);
    refused(&d, "/box/drum", &[90, 120]);
    refused(&d, "/box/drum", &[90]);
}

#[test]
fn a_0_5_block_converted_with_both_numbers_takes_its_lsb_from_the_call_and_one_without_an_lsb_has_no_way(
) {
    let d = controls05(json!([
        { "osc": "/both", "nrpn_msb": 21, "nrpn_lsb": 40, "nrpn_lsb_range": [12, 108], "range": [0, 127] },
        { "osc": "/msb_only", "nrpn_msb": 20, "nrpn_lsb_range": [12, 108], "range": [0, 127] }
    ]));
    assert_eq!(sent(&d, "/box/both", &[90, 50])[1], vec![0xB0, 98, 50]);
    refused(&d, "/box/msb_only", &[90, 36]);
}

// ---- a SysEx parameter ------------------------------------------------------

#[test]
fn a_0_5_parameter_that_gives_only_p_c_and_r_emits_the_same_bytes_once_converted() {
    let d = loaded(json!({
        "$schema": crate::common::D05,
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "params": {
            "value_type": "u7",
            "get_frame": [240, 1, { "arg": "p" }, { "arg": "c" }, { "arg": "r" }, 247],
            "set_frame": [240, 2, { "arg": "p" }, { "arg": "c" }, { "arg": "r" }, { "arg": "val" }, 247],
            "entries": [{ "osc": "/p", "p": 5, "c": 6, "r": 7, "range": [0, 100] }]
        }
    }));
    assert_eq!(
        sent(&d, "/box/p", &[100]),
        [vec![0xF0, 2, 5, 6, 7, 100, 0xF7]]
    );
    refused(&d, "/box/p", &[120]);
}

#[test]
fn a_parameter_without_a_way_the_engine_can_send_answers_a_fault_at_its_address() {
    let set = |ways: Value| {
        loaded(json!({
            "$schema": "https://w3id.org/osd/0.7/device.schema.json",
            "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
            "params": { "value_type": "u7", "get_frame": [240, 1, { "arg": "p" }, 247],
                "set_frame": [240, 2, { "arg": "p" }, { "arg": "val" }, 247],
                "entries": [{ "osc": "/p", "ways": ways }] }
        }))
    };
    refused(&set(json!([])), "/box/p", &[9]);
    refused(
        &set(json!([{ "ctrlType": "sysex", "p": 3, "recognize": "none", "transmit": "absolute" }])),
        "/box/p",
        &[9],
    );
}

// ---- parameterMap.get after conversion --------------------------------------

#[test]
fn parameter_map_get_of_a_sysex_number_reads_the_command_whose_id_is_that_number_value_sent_included(
) {
    let probe = |name: &str, number: i64| {
        json!({ "osc": name, "frame": [240, 247],
        "script": format!("local ctx = ...\nctx.payload = {{240, parameterMap.get(1, PT_SYSEX, {number}), 247}}\nreturn ctx") })
    };
    let level = |name: &str, extra: Value, default: i64| {
        let mut c = json!({ "osc": name, "frame": [240, 125, 247], "args": [{ "name": "v", "type": "u7", "range": [0, 127], "default": default }] });
        for (k, v) in extra.as_object().unwrap() {
            c[k] = v.clone();
        }
        c
    };
    let earlier = loaded(json!({
        "$schema": crate::common::D05,
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "capabilities": ["lua"],
        "commands": [
            level("/level", json!({ "_electra": { "parameter": { "type": "sysex", "number": 12 } } }), 100),
            probe("/probe", 12)
        ]
    }));
    let current = loaded(json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
        "capabilities": ["lua"],
        "commands": [level("/level", json!({ "id": 12 }), 100), probe("/probe", 12)]
    }));
    for d in [earlier, current] {
        let (tx, rx) = bounded::<Paced>(8);
        let state = DeviceDispatch::build(d, tx);
        let send: SendOsc = Arc::new(|_| {});
        let say = |address: &str, args: Vec<OscType>| {
            dispatch_to_device(
                &state,
                OscMessage {
                    addr: address.into(),
                    args,
                },
                &send,
                &crate::common::no_reply(),
                "127.0.0.1:9999".parse().unwrap(),
            );
            rx.try_iter().map(|p| p.bytes).collect::<Vec<_>>()
        };
        assert_eq!(
            say("/box/probe", vec![]),
            [vec![0xF0, 100, 0xF7]],
            "the default before anything is sent"
        );
        say("/box/level", vec![OscType::Int(55)]);
        assert_eq!(
            say("/box/probe", vec![]),
            [vec![0xF0, 55, 0xF7]],
            "then the value sent"
        );
    }
}
