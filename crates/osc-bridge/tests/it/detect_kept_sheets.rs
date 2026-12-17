//! The sheet of a device the service recognised is kept on the machine: a later detection with
//! the link cut recognises the device by its signs, and the kept sheet counts as a cached driver.
//! The service is a local fake and the MIDI ports are fakes.

use crate::common::dialogue::*;
use crate::common::{device05, files, temp, FakeHardware};
use osc_bridge::mcp::hex_bytes;
use osc_bridge::synthub::connect::kept_private;
use serde_json::{json, Value};
use std::path::Path;

const SYNTH: &str = "Synth:Synth MIDI 1 20:0";
const BOX: &str = "Box:Box MIDI 1 24:0";
const SYNTH_MAKER: u8 = 77;
const LATER_MAKER: u8 = 78;
const BOX_MAKER: u8 = 9;
const ID: &str = "example/synth";

fn sheet_of(body: &str) -> Value {
    serde_json::from_str(&device05("Example Synth", "/exsynth", body)).unwrap()
}

fn sheet(maker: u8) -> Value {
    sheet_of(&reply_identity(maker))
}

fn synth(maker: u8) -> FakeHardware {
    FakeHardware::device(SYNTH, &identity_reply(maker))
}

/// One linked detection over `cache` in which the service recognises the device as `id`, with
/// `sheet` when one is given; returns the report.
fn receive(cache: &Path, id: &'static str, sheet: Option<Value>) -> Value {
    let service = DialogueService::per_port(move |_| recognised(id, sheet.clone()));
    let reply = linked_call(&service.base, cache, &[], &synth(SYNTH_MAKER), "detect_hardware", json!({}));
    detected(&reply);
    reply
}

fn offline(cache: &Path, maker: u8) -> Value {
    offline_call(cache, &synth(maker), "detect_hardware", json!({}))
}

fn listed_offline(cache: &Path) -> String {
    let reply = offline_call(cache, &FakeHardware::none(), "list_devices", json!({}));
    assert!(reply["result"]["isError"] != true, "{reply}");
    reply.to_string()
}

// ---- recognised offline -----------------------------------------------------------------------

#[test]
fn after_a_linked_detection_a_new_session_with_the_link_cut_recognises_the_device_by_its_sheet() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    let reply = offline(cache.path(), SYNTH_MAKER);
    assert!(recognises(entry_of(&reply, SYNTH), ID), "{reply}");
}

#[test]
fn a_device_the_sheet_does_not_describe_is_not_recognised_by_it() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    let reply = offline(cache.path(), LATER_MAKER);
    assert!(!recognises(entry_of(&reply, SYNTH), ID), "{reply}");
}

const REQUEST: [u8; 6] = [0xF0, 0x7D, 0x46, 0x4C, 0x01, 0xF7];
const REPLY: [u8; 6] = [0xF0, 0x7D, 0x46, 0x4C, 0x02, 0xF7];

#[test]
fn a_maker_request_a_kept_sheet_names_waits_for_the_consent_of_the_port() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet_of(r#","identity":{"request":[240,125,70,76,1,247],"reply":[240,125,70,76,2]}"#)));
    let hardware = || synth(SYNTH_MAKER).with_answer(SYNTH, SYNTH, &REQUEST, &REPLY);
    let without = hardware();
    let held = offline_call(cache.path(), &without, "detect_hardware", json!({}));
    assert!(maker_sends(&without).is_empty(), "{:?}", without.sent_messages());
    assert!(entry_of(&held, SYNTH)["held_back"].as_array().is_some_and(|h| h.contains(&json!(hex_bytes(&REQUEST)))), "{held}");
    let with = hardware();
    let reply = offline_call(cache.path(), &with, "detect_hardware", json!({ "consent_ports": ["Synth"] }));
    assert_eq!(maker_sends(&with), [(SYNTH.to_string(), REQUEST.to_vec())]);
    assert!(recognises(entry_of(&reply, SYNTH), ID), "{reply}");
}

// ---- a kept sheet counts as a cached driver ---------------------------------------------------

fn with_box_and_kept_synth() -> tempfile::TempDir {
    let cache = temp("sheets-private");
    files(cache.path(), &[("acme/box.json", &device05("Box", "/bx", &reply_identity(BOX_MAKER)))]);
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    cache
}

fn synth_and_box() -> FakeHardware {
    synth(SYNTH_MAKER).with_device(BOX, &identity_reply(BOX_MAKER))
}

#[test]
fn a_private_entry_known_only_by_a_kept_sheet_is_covered_and_the_other_ports_are_judged_normally() {
    let cache = with_box_and_kept_synth();
    let service = DialogueService::per_port(|_| no_device());
    let reply = linked_call(&service.base, cache.path(), &[ID], &synth_and_box(), "detect_hardware", json!({}));
    let kept = entry_of(&reply, SYNTH)["kept_private"].as_str().unwrap_or_else(|| panic!("no kept_private: {reply}"));
    assert!(kept.contains("private list") && !kept.contains("not recognised"), "{kept}");
    assert!(service.asked_of(SYNTH).is_empty());
    assert_eq!(service.asked_of(BOX).len(), 1, "{:?}", service.posts());
}

#[test]
fn a_private_entry_known_only_by_a_kept_sheet_is_covered_at_the_relay() {
    let cache = with_box_and_kept_synth();
    let kept = kept_private(&[ID.to_string()], Some(cache.path()), false, &synth_and_box().opener()).unwrap();
    assert_eq!(kept.ports, [SYNTH.to_string()], "{:?}", kept.notices);
}

#[test]
fn list_devices_with_the_link_cut_lists_a_device_known_only_by_its_kept_sheet() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    assert!(listed_offline(cache.path()).contains(ID));
}

// ---- the sheets over time ---------------------------------------------------------------------

#[test]
fn reading_the_driver_again_without_its_identity_block_keeps_the_signs_of_the_sheet() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    let published = temp("sheets-published");
    files(published.path(), &[("example/synth.json", &device05("Example Synth", "/exsynth", ""))]);
    let service = DialogueService::start(Some(published.path().to_path_buf()), |_, _| None);
    let routes = linked_call(&service.base, cache.path(), &[], &FakeHardware::none(), "list_routes", json!({ "device": ID }));
    assert!(service.received.lock().unwrap().iter().any(|(_, u, _)| u == "/api/v1/devices/example/synth.json"), "{routes}");
    let reply = offline(cache.path(), SYNTH_MAKER);
    assert!(recognises(entry_of(&reply, SYNTH), ID), "{reply}");
}

#[test]
fn a_sheet_received_later_replaces_the_signs_kept_before() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    receive(cache.path(), ID, Some(sheet(LATER_MAKER)));
    assert!(recognises(entry_of(&offline(cache.path(), LATER_MAKER), SYNTH), ID));
    assert!(!recognises(entry_of(&offline(cache.path(), SYNTH_MAKER), SYNTH), ID));
}

/// Has the service serve `body` as the driver `ID` and a linked session read it into `cache`;
/// returns the file kept.
fn download(cache: &Path, body: &str) -> Value {
    let published = temp("sheets-published");
    files(published.path(), &[("example/synth.json", &device05("Example Synth", "/exsynth", body))]);
    let service = DialogueService::start(Some(published.path().to_path_buf()), |_, _| None);
    let routes = linked_call(&service.base, cache, &[], &FakeHardware::none(), "list_routes", json!({ "device": ID }));
    assert!(service.received.lock().unwrap().iter().any(|(_, u, _)| u == "/api/v1/devices/example/synth.json"), "{routes}");
    serde_json::from_str(&std::fs::read_to_string(cache.join("example/synth.json")).unwrap()).unwrap()
}

#[test]
fn a_driver_served_with_descriptive_identity_keeps_the_signs_and_takes_the_served_values() {
    let cache = temp("sheets");
    let reply = [240, 126, 0, 6, 2, 0, 33, SYNTH_MAKER, 1, 0, 1, 0];
    receive(cache.path(), ID, Some(sheet_of(&format!(
        r#","identity":{{"reply":{reply:?},"family":[1,0],"device_id":{{"default":0}}}}"#
    ))));
    let kept = download(cache.path(), r#","identity":{"family":[2,0],"device_id":{"default":5}}"#);
    let identity = &kept["identity"];
    assert_eq!(identity["reply"], json!(reply), "{kept}");
    assert_eq!(identity["family"], json!([2, 0]), "{kept}");
    assert_eq!(identity["device_id"]["default"], json!(5), "{kept}");
    let found = offline(cache.path(), SYNTH_MAKER);
    assert!(recognises(entry_of(&found, SYNTH), ID), "{found}");
}

#[test]
fn a_driver_served_with_one_descriptive_element_keeps_the_signs() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    let kept = download(cache.path(), r#","identity":{"device_id":{"default":3}}"#);
    assert_eq!(kept["identity"]["device_id"]["default"], json!(3), "{kept}");
    let found = offline(cache.path(), SYNTH_MAKER);
    assert!(recognises(entry_of(&found, SYNTH), ID), "{found}");
}

#[test]
fn a_driver_served_with_its_own_signs_replaces_the_kept_identity_block() {
    let cache = temp("sheets");
    receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
    let kept = download(cache.path(), &reply_identity(LATER_MAKER));
    assert_eq!(kept["identity"]["reply"], json!([240, 126, 0, 6, 2, 0, 33, LATER_MAKER, 1, 0, 1, 0]), "{kept}");
    assert!(recognises(entry_of(&offline(cache.path(), LATER_MAKER), SYNTH), ID));
    assert!(!recognises(entry_of(&offline(cache.path(), SYNTH_MAKER), SYNTH), ID));
}

// ---- what is not kept -------------------------------------------------------------------------

fn unusable() -> Vec<(&'static str, &'static str, Option<Value>)> {
    vec![
        ("no sheet", ID, None),
        ("a sheet osd refuses", ID, Some(json!({ "nope": 1, "device": { "name": "Example Synth" } }))),
        ("an id with no maker", "synth", Some(sheet(SYNTH_MAKER))),
        ("an id that leaves the cache", "../synth", Some(sheet(SYNTH_MAKER))),
    ]
}

#[test]
fn a_device_recognised_without_a_usable_sheet_stays_recognised_in_the_report() {
    for (what, id, sheet) in unusable() {
        let cache = temp("sheets");
        let reply = receive(cache.path(), id, sheet);
        assert!(recognises(entry_of(&reply, SYNTH), id), "{what}: {reply}");
    }
}

#[test]
fn nothing_is_kept_of_a_device_recognised_without_a_usable_sheet() {
    for (what, id, sheet) in unusable() {
        let outer = temp("sheets");
        let cache = outer.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        receive(&cache, id, sheet);
        assert!(!listed_offline(&cache).contains("Example Synth"), "{what}");
        assert!(!recognises(entry_of(&offline(&cache, SYNTH_MAKER), SYNTH), id), "{what}");
        let beside: Vec<_> = std::fs::read_dir(outer.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(beside, ["cache"], "{what}: nothing is written beside the cache");
    }
}

#[test]
fn signs_already_kept_stay_when_a_later_answer_has_no_usable_sheet() {
    for later in [None, Some(json!({ "nope": 1, "device": { "name": "Example Synth" } }))] {
        let cache = temp("sheets");
        receive(cache.path(), ID, Some(sheet(SYNTH_MAKER)));
        receive(cache.path(), ID, later.clone());
        let reply = offline(cache.path(), SYNTH_MAKER);
        assert!(recognises(entry_of(&reply, SYNTH), ID), "{later:?}: {reply}");
    }
}
