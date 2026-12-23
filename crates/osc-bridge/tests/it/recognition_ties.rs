//! Firmwares that answer alike: when the identity reply recognises several cards with the same
//! proofs, none is said recognised. Each carries `state: "tied"`, the label that asks the person to
//! confirm the firmware, and `equally_matching`, the ids of all the others of the equality, which
//! is the one of the first card of the ranking.

use crate::common::{device05, files, learned_hearing, read_device, temp, to07, FakeHardware, D05};
use osc_bridge::capture::{Capture, FORMAT_VERSION};
use osc_bridge::mcp::{format_detection, DeviceIndex};
use osc_bridge::recognition::{Candidate, Identity};
use osc_bridge::synthub::catalogue::tier_rank;
use osc_bridge::synthub::learn::{learn_report, ServiceMatches, Unit};
use serde_json::{json, Value};
use std::time::Duration;

const TIED: &str = "several firmwares answer alike, confirm yours";
const POSSIBLE: &str = "possible, to confirm";

/// The maker request of the FM-1 firmwares.
const REQUEST: [u8; 6] = [0xF0, 0x7D, 0x46, 0x4C, 0x01, 0xF7];

/// A maker reply carrying `text`.
fn reply(text: &str) -> Vec<u8> {
    [&[0xF0, 0x7D, 0x46, 0x4C, 0x02][..], text.as_bytes(), &[0xF7]].concat()
}

/// An identity block that recognises a reply to the maker request holding `text`, with the port
/// rules `ports` (none declared when empty).
fn block(text: &str, ports: &[&str]) -> Value {
    let mut b = json!({ "request": REQUEST, "reply": [240, 125, 70, 76], "reply_text": text,
        "firmware": { "decode": "ascii", "at": [5] } });
    if !ports.is_empty() {
        b["to"] = json!("named_ports");
        b["ports"] = json!(ports);
    }
    b
}

/// The card `m-vave/<slug>`, named `name`, with the identity block `identity`.
fn card(slug: &str, name: &str, identity: Option<Value>) -> Candidate {
    let identity = identity.map(|b| {
        read_device(&to07(&device05("Box", "/box", &format!(r#","identity":{b}"#)))).identity.unwrap()
    });
    Candidate { id: format!("m-vave/{slug}"), slug: slug.into(), name: name.into(), vendor: "M-VAVE".into(),
        file: format!("{slug}.json"), tier: "vendor".into(), manufacturer_id: vec![], identity, firmware: None, midi_of: None }
}

/// A card that declares the whole text `FM-1_900` and a port rule no port of these tests meets.
fn whole(slug: &str, name: &str) -> Candidate {
    card(slug, name, Some(block("FM-1_900", &["FM-1 MIDI"])))
}

/// The seven firmwares that recognise `FM-1_900`: four declare it whole (melodee with no port
/// rule, x0x with its own), three declare its beginning. The name of one is found whole in the
/// port, which gives it more points than the others.
fn fm1_cards() -> Vec<Candidate> {
    vec![
        whole("felucca", "FM-1 Felucca"),
        whole("felucca-salt", "FM-1 Felucca Salt"),
        card("melodee", "FM-1 Melodee", Some(block("FM-1_900", &[]))),
        card("x0x", "FM-1 X0X", Some(block("FM-1_900", &["X0X"]))),
        card("sloop", "FM-1 Sloop", Some(block("FM-1_", &["FM-1 MIDI"]))),
        card("jangada", "FM-1 Jangada", Some(block("FM-1_9", &["FM-1 MIDI"]))),
        card("hortator", "FM-1", Some(block("FM-1_", &["FM-1 MIDI"]))),
    ]
}

fn match_port(cat: &[Candidate], port: &str, usb: Option<(u16, u16)>, replies: &[Vec<u8>]) -> Vec<Value> {
    osc_bridge::mcp::match_port(cat, port, usb, replies, tier_rank)
}

fn answer(cat: &[Candidate], port: &str) -> Vec<Value> {
    match_port(cat, port, None, &[reply("FM-1_900")])
}

fn ids(slugs: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = slugs.iter().map(|s| format!("m-vave/{s}")).collect();
    v.sort();
    v
}

/// The id of a candidate: `id` from `match_port`, `device` in a report.
fn id_of(c: &Value) -> String {
    c["device"].as_str().or(c["id"].as_str()).unwrap_or_else(|| panic!("no id: {c}")).to_string()
}

fn ids_of(candidates: &[Value]) -> Vec<String> {
    let mut v: Vec<String> = candidates.iter().map(id_of).collect();
    v.sort();
    v
}

/// The candidates said tied are exactly `slugs`, each naming all the others under the label.
fn assert_equality(candidates: &[Value], slugs: &[&str]) {
    let tied: Vec<&Value> = candidates.iter().filter(|c| c["state"] == "tied").collect();
    let mut got: Vec<String> = tied.iter().map(|c| id_of(c)).collect();
    got.sort();
    assert_eq!(got, ids(slugs), "the cards of the equality: {candidates:#?}");
    for c in tied {
        assert_eq!(c["state_label"], TIED, "{c}");
        let mut others: Vec<String> = c["equally_matching"].as_array().unwrap_or_else(|| panic!("no equally_matching: {c}"))
            .iter().map(|v| v.as_str().unwrap().to_string()).collect();
        others.sort();
        let expected: Vec<String> = ids(slugs).into_iter().filter(|i| *i != id_of(c)).collect();
        assert_eq!(others, expected, "{c}");
    }
    for c in candidates.iter().filter(|c| c["state"] != "tied") {
        assert_ne!(c["state_label"], TIED, "{c}");
    }
}

/// The first candidate is `slug`, alone: not said tied, shown as a strong proof shows it today.
fn assert_first_alone(candidates: &[Value], slug: &str) {
    let first = &candidates[0];
    assert_eq!(id_of(first), format!("m-vave/{slug}"), "{candidates:#?}");
    assert!(first.get("state").is_none() && first.get("state_label").is_none(), "{first}");
    assert!(first.get("equally_matching").is_none(), "{first}");
    assert_equality(candidates, &[]);
}

// ---- match_port: the equality ----------------------------------------------------------

#[test]
fn the_seven_firmwares_answering_fm_1_900_are_all_candidates_and_tied() {
    let best = answer(&fm1_cards(), "FM-1");
    assert_eq!(best.len(), 7, "{best:#?}");
    assert_equality(&best, &["felucca", "felucca-salt", "melodee", "x0x", "sloop", "jangada", "hortator"]);
}

#[test]
fn a_tied_card_keeps_its_proofs() {
    let best = answer(&fm1_cards(), "FM-1");
    for c in &best {
        assert_eq!(c["proofs"], json!([{ "nature": "strong", "kind": "identity reply" }, { "nature": "weak", "kind": "name" }]), "{c}");
        assert_eq!(c["firmware"], "FM-1_900", "{c}");
        assert_eq!(c["state"], "tied", "{c}");
    }
}

#[test]
fn the_card_that_alone_recognises_the_port_comes_first_and_is_not_tied() {
    let best = answer(&fm1_cards(), "X0X FM-1");
    assert_first_alone(&best, "x0x");
    assert_eq!(best.len(), 3, "no equality, three candidates at most: {best:#?}");
}

#[test]
fn the_points_of_a_longer_name_in_the_port_order_the_cards_without_telling_them_apart() {
    let cat = vec![whole("a", "FM-1 Alpha"), whole("b", "FM-1")];
    let best = answer(&cat, "FM-1");
    assert_eq!(id_of(&best[0]), "m-vave/b", "the longer match first: {best:#?}");
    assert!(best[0]["score"].as_u64() > best[1]["score"].as_u64(), "{best:#?}");
    assert_equality(&best, &["a", "b"]);
}

#[test]
fn two_cards_that_read_the_same_version_are_tied() {
    let cat: Vec<Candidate> = [("a", "FM-1 Alpha"), ("b", "FM-1")].iter()
        .map(|(s, n)| Candidate { firmware: Some("FM-1_900".into()), ..whole(s, n) }).collect();
    assert_equality(&answer(&cat, "FM-1"), &["a", "b"]);
}

#[test]
fn two_cards_for_another_version_than_the_one_read_are_tied() {
    let cat: Vec<Candidate> = [("a", "FM-1 Alpha"), ("b", "FM-1")].iter()
        .map(|(s, n)| Candidate { firmware: Some("FM-1_015".into()), ..whole(s, n) }).collect();
    assert_equality(&answer(&cat, "FM-1"), &["a", "b"]);
}

#[test]
fn an_equality_of_two_leaves_the_card_behind_it_outside_within_three_candidates() {
    let mut cat = vec![whole("a", "FM-1 Alpha"), whole("b", "FM-1 Beta")];
    cat.extend(["c", "d", "e"].iter().map(|s| card(s, "FM-1 Name", None)));
    let best = answer(&cat, "FM-1");
    assert_eq!(best.len(), 3, "{best:#?}");
    assert_equality(&best, &["a", "b"]);
    assert_eq!(best[2]["state"], "possible", "{best:#?}");
    assert_eq!(best[2]["state_label"], POSSIBLE, "{best:#?}");
}

#[test]
fn the_cut_at_three_never_stops_inside_an_equality() {
    let mut cat: Vec<Candidate> = ["a", "b", "c", "d"].iter().map(|s| whole(s, "FM-1 Firmware")).collect();
    cat.extend(["e", "f"].iter().map(|s| card(s, "FM-1 Name", None)));
    let best = answer(&cat, "FM-1");
    assert_eq!(ids_of(&best), ids(&["a", "b", "c", "d"]), "{best:#?}");
    assert_equality(&best, &["a", "b", "c", "d"]);
}

// ---- match_port: one proof more ---------------------------------------------------------

#[test]
fn a_card_with_the_usb_id_of_the_port_keeps_its_rank() {
    let mut plus = block("FM-1_900", &["FM-1 MIDI"]);
    plus["usb"] = json!([{ "vendor_id": 4660, "product_id": 1 }]);
    let cat = vec![whole("a", "FM-1 Alpha"), whole("b", "FM-1 Beta"), card("z", "FM-1 Zed", Some(plus))];
    assert_first_alone(&match_port(&cat, "FM-1", Some((4660, 1)), &[reply("FM-1_900")]), "z");
}

#[test]
fn a_card_whose_port_rule_alone_meets_the_port_keeps_its_rank() {
    let cat = vec![whole("a", "FM-1 Alpha"), whole("b", "FM-1 Beta"), card("z", "FM-1 Zed", Some(block("FM-1_900", &["FM-1"])))];
    assert_first_alone(&answer(&cat, "FM-1"), "z");
}

#[test]
fn a_card_of_the_maker_of_the_identity_reply_keeps_its_rank() {
    let universal = Identity { manufacturer: vec![0x7D], family: 1, model: 1, version: [1, 0, 0, 0] }.reply();
    let cat = vec![whole("a", "FM-1 Alpha"), whole("b", "FM-1 Beta"),
        Candidate { manufacturer_id: vec![0x7D], ..whole("z", "FM-1 Zed") }];
    assert_first_alone(&match_port(&cat, "FM-1", None, &[universal, reply("FM-1_900")]), "z");
}

#[test]
fn a_card_with_the_name_proof_the_others_lack_keeps_its_rank() {
    let cat = vec![whole("a", "Alpha"), whole("b", "Beta"), whole("z", "FM-1 Zed")];
    assert_first_alone(&answer(&cat, "FM-1"), "z");
}

#[test]
fn a_card_that_recognises_the_reply_to_its_own_request_keeps_its_rank() {
    let universal = || json!({ "reply": [240, 125, 70, 76], "reply_text": "FM-1_900" });
    let cat = vec![card("a", "FM-1 Alpha", Some(universal())), card("b", "FM-1 Beta", Some(universal())), whole("z", "FM-1 Zed")];
    assert_first_alone(&answer(&cat, "FM-1"), "z");
}

#[test]
fn a_card_for_the_version_read_keeps_its_rank() {
    let cat = vec![whole("a", "FM-1 Alpha"), whole("b", "FM-1 Beta"),
        Candidate { firmware: Some("FM-1_900".into()), ..whole("z", "FM-1 Zed") }];
    assert_first_alone(&answer(&cat, "FM-1"), "z");
}

#[test]
fn a_card_for_no_given_version_stays_alone_above_the_cards_for_another() {
    let other = |s: &str| Candidate { firmware: Some("FM-1_015".into()), ..whole(s, "FM-1 Other") };
    let cat = vec![other("a"), other("b"), whole("z", "FM-1 Zed")];
    assert_first_alone(&answer(&cat, "FM-1"), "z");
}

// ---- match_port: no identity reply recognised, as today ---------------------------------

#[test]
fn cards_equal_by_the_name_alone_stay_three_possible_candidates() {
    let cat: Vec<Candidate> = ["a", "b", "c", "d", "e"].iter().map(|s| card(s, "FM-1 Name", None)).collect();
    let best = match_port(&cat, "FM-1", None, &[]);
    assert_eq!(ids_of(&best), ids(&["a", "b", "c"]), "{best:#?}");
    for c in &best {
        assert_eq!((&c["state"], &c["state_label"]), (&json!("possible"), &json!(POSSIBLE)), "{c}");
    }
}

#[test]
fn cards_equal_by_the_usb_ids_alone_stay_three_candidates_with_no_state() {
    let usb = || json!({ "usb": [{ "vendor_id": 4660, "product_id": 1 }] });
    let cat: Vec<Candidate> = ["a", "b", "c", "d", "e"].iter().map(|s| card(s, "Box", Some(usb()))).collect();
    let best = match_port(&cat, "USB MIDI Interface", Some((4660, 1)), &[]);
    assert_eq!(ids_of(&best), ids(&["a", "b", "c"]), "{best:#?}");
    for c in &best {
        assert!(c.get("state").is_none() && c.get("state_label").is_none(), "{c}");
    }
}

// ---- the offline detection ---------------------------------------------------------------

const PORT_A: &str = "FM-1:FM-1 A 20:0";
const PORT_B: &str = "FM-1:FM-1 B 20:1";

/// A folder of cards `m-vave/<slug>`, each `(slug, name, identity block)`.
fn folder(cards: &[(&str, &str, Value)]) -> tempfile::TempDir {
    let root = temp("ties");
    for (slug, name, identity) in cards {
        let text = format!(r#"{{"$schema":"{D05}","device":{{"name":"{name}","vendor":"M-VAVE","osc_prefix":"/{slug}"}},"identity":{identity}}}"#);
        files(root.path(), &[(&format!("m-vave/{slug}.json"), &text)]);
    }
    root
}

/// The one device a capture of `ports` shows, each reply received on its port.
fn detected(cards: &tempfile::TempDir, ports: &[&str], received: &[(&str, Vec<u8>)]) -> Value {
    let capture = Capture::parse(&json!({
        "format_version": FORMAT_VERSION, "outputs": ports, "inputs": ports,
        "cards": "", "usbids": [], "clients": "", "requests": [],
        "received": received.iter().map(|(p, b)| json!({ "port": p, "bytes": b, "ms": 5 })).collect::<Vec<_>>(),
    }).to_string()).unwrap();
    let mut devices = osc_bridge::mcp::detect_capture(cards.path(), &capture, tier_rank).unwrap();
    assert_eq!(devices.len(), 1, "{devices:#?}");
    devices.remove(0)
}

fn candidates(device: &Value) -> &[Value] {
    device["candidates"].as_array().unwrap_or_else(|| panic!("no candidates: {device}"))
}

fn plain(slug: &'static str, name: &'static str) -> (&'static str, &'static str, Value) {
    (slug, name, block("FM-1_900", &["FM-1 MIDI"]))
}

/// The report names every card of the equality under its label, says none recognised and gives
/// no command to run, in its JSON and in its text.
fn assert_reported_tied(device: &Value, slugs: &[&str]) {
    assert_equality(candidates(device), slugs);
    assert!(device["run_command"].is_null(), "{device:#}");
    assert!(candidates(device).iter().all(|c| c["state_label"] != "recognised"), "{device:#}");
    let text = format_detection(std::slice::from_ref(device), true);
    for id in ids(slugs) {
        assert!(text.lines().any(|l| l.contains("match:") && l.contains(&id) && l.ends_with(TIED)), "{id}: {text}");
    }
    assert!(!text.contains("— recognised") && !text.contains("run:"), "{text}");
}

#[test]
fn the_offline_detection_says_no_card_of_an_equality_recognised_and_gives_no_command() {
    let cards = folder(&[plain("a", "FM-1 Alpha"), plain("b", "FM-1"), plain("c", "FM-1 Gamma"), plain("d", "FM-1 Delta")]);
    let device = detected(&cards, &["FM-1"], &[("FM-1", reply("FM-1_900"))]);
    assert_reported_tied(&device, &["a", "b", "c", "d"]);
}

#[test]
fn detect_hardware_without_a_service_says_the_equality_in_its_text_and_structured_content() {
    let cards = folder(&[plain("a", "FM-1 Alpha"), plain("b", "FM-1")]);
    let index = DeviceIndex::build(cards.path(), tier_rank);
    let hardware = FakeHardware::device("FM-1", &reply("FM-1_900"));
    let report = osc_bridge::mcp::detect_hardware(&index, None, &|_| Ok(Vec::new()), false, true,
        Duration::from_millis(100), None, &[], tier_rank, &hardware.opener()).unwrap();
    let devices = report["structuredContent"]["devices"].as_array().unwrap();
    assert_eq!(devices.len(), 1, "{report:#}");
    assert_reported_tied(&devices[0], &["a", "b"]);
    let text = report["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(TIED) && text.contains("m-vave/a") && text.contains("m-vave/b"), "{text}");
    assert!(!text.contains("\"recognised\""), "{text}");
}

// ---- a device of several ports -----------------------------------------------------------

#[test]
fn a_card_that_leads_a_port_by_the_name_alone_stays_tied() {
    let cards = folder(&[plain("a", "FM-1 Alpha"), plain("b", "FM-1 Beta"), plain("c", "FM-1")]);
    let device = detected(&cards, &[PORT_A, PORT_B], &[(PORT_A, reply("FM-1_900"))]);
    assert_reported_tied(&device, &["a", "b", "c"]);
}

#[test]
fn cards_recognised_on_different_ports_with_the_same_proofs_are_tied() {
    let cards = folder(&[("a", "FM-1 Alpha", block("FM-1_AAA", &["FM-1 MIDI"])), ("b", "FM-1 Beta", block("FM-1_BBB", &["FM-1 MIDI"]))]);
    let device = detected(&cards, &[PORT_A, PORT_B], &[(PORT_A, reply("FM-1_AAA")), (PORT_B, reply("FM-1_BBB"))]);
    assert_reported_tied(&device, &["a", "b"]);
}

#[test]
fn a_card_that_one_more_proof_of_another_port_sets_apart_keeps_its_state_and_command() {
    let cards = folder(&[plain("a", "FM-1 Alpha"), plain("b", "FM-1 Beta"), ("z", "FM-1", block("FM-1_900", &["FM-1 B"]))]);
    let device = detected(&cards, &[PORT_A, PORT_B], &[(PORT_A, reply("FM-1_900"))]);
    let first = &candidates(&device)[0];
    assert_eq!(id_of(first), "m-vave/z", "{device:#}");
    assert_eq!(first["state_label"], "recognised", "{device:#}");
    assert!(first.get("equally_matching").is_none(), "{device:#}");
    assert_equality(candidates(&device), &[]);
    assert!(device["run_command"].as_str().is_some_and(|c| c.contains("m-vave/z.json")), "{device:#}");
}

#[test]
fn two_cards_with_the_same_proof_more_are_tied_with_each_other_alone() {
    let cards = folder(&[plain("a", "FM-1 Alpha"), plain("b", "FM-1 Beta"),
        ("y", "FM-1", block("FM-1_900", &["FM-1 B"])), ("z", "FM-1", block("FM-1_900", &["FM-1 B"]))]);
    let device = detected(&cards, &[PORT_A, PORT_B], &[(PORT_A, reply("FM-1_900"))]);
    assert_equality(candidates(&device), &["y", "z"]);
    assert!(device["run_command"].is_null(), "{device:#}");
}

#[test]
fn an_equality_by_the_usb_ids_alone_is_reported_as_today() {
    let usb = || json!({ "usb": [{ "vendor_id": 4660, "product_id": 1 }] });
    let cards = folder(&[("a", "Alpha", usb()), ("b", "Beta", usb())]);
    let capture = Capture::parse(&json!({
        "format_version": FORMAT_VERSION, "outputs": ["Box:Box A 20:0"], "inputs": ["Box:Box A 20:0"],
        "cards": " 1 [Box            ]: USB-Audio - Box\n", "usbids": [{ "card": 1, "text": "1234:0001" }],
        "clients": "", "requests": [], "received": [],
        "system_usb": { "Box:Box A 20:0": [4660, 1] },
    }).to_string()).unwrap();
    let devices = osc_bridge::mcp::detect_capture(cards.path(), &capture, tier_rank).unwrap();
    let found = candidates(&devices[0]);
    assert_eq!(ids_of(found), ids(&["a", "b"]), "{devices:#?}");
    for c in found {
        assert_eq!(c["state_label"], "recognised", "{c}");
        assert!(c.get("state").is_none(), "{c}");
    }
    assert!(devices[0]["run_command"].is_null(), "{devices:#?}");
}

/// The device `m-vave/fm-1`, whose card declares another USB id than its firmwares, and the
/// firmware cards `slugs`, attached to it by their identifiers alone, each with `identity`. All
/// bear the same name, so that a port designates the device and its firmwares alike.
fn device_and_firmwares(slugs: &[&str], identity: &Value) -> tempfile::TempDir {
    let mut cards = vec![("fm-1", "FM-1", json!({ "usb": [{ "vendor_id": 1, "product_id": 2 }] }))];
    cards.extend(slugs.iter().map(|s| (*s, "FM-1", identity.clone())));
    folder(&cards)
}

#[test]
fn the_offline_detection_ties_the_undeclaring_device_with_its_firmwares_answering_alike() {
    let cards = device_and_firmwares(&["fm-1.one", "fm-1.two"], &block("FM-1_900", &[]));
    for port in ["FM-1", "Box"] {
        let device = detected(&cards, &[port], &[(port, reply("FM-1_900"))]);
        assert_eq!(id_of(&candidates(&device)[0]), "m-vave/fm-1", "{port}: {device:#}");
        assert_reported_tied(&device, &["fm-1", "fm-1.one", "fm-1.two"]);
    }
}

#[test]
fn the_offline_detection_puts_the_undeclaring_device_first_on_the_shared_usb_id_with_no_command() {
    let usb = json!({ "usb": [{ "vendor_id": 4660, "product_id": 1 }] });
    let cards = device_and_firmwares(&["fm-1.one", "fm-1.two"], &usb);
    let capture = Capture::parse(&json!({
        "format_version": FORMAT_VERSION, "outputs": ["Box:Box A 20:0"], "inputs": ["Box:Box A 20:0"],
        "cards": " 1 [Box            ]: USB-Audio - Box\n", "usbids": [{ "card": 1, "text": "1234:0001" }],
        "clients": "", "requests": [], "received": [],
        "system_usb": { "Box:Box A 20:0": [4660, 1] },
    }).to_string()).unwrap();
    let devices = osc_bridge::mcp::detect_capture(cards.path(), &capture, tier_rank).unwrap();
    let found = candidates(&devices[0]);
    assert_eq!(id_of(&found[0]), "m-vave/fm-1", "{devices:#?}");
    assert!(found.iter().all(|c| c["state"] != "tied"), "{devices:#?}");
    let mut others: Vec<&str> = found[0]["equally_matching"].as_array().unwrap_or_else(|| panic!("{devices:#?}"))
        .iter().filter_map(|v| v.as_str()).collect();
    others.sort();
    assert_eq!(others, ["m-vave/fm-1.one", "m-vave/fm-1.two"], "{devices:#?}");
    assert!(devices[0]["run_command"].is_null(), "{devices:#?}");
}

/// Five cards `m-vave/a`..`e` that one same name, or identity block, makes equal.
fn five(name: &str, identity: &Value) -> tempfile::TempDir {
    folder(&["a", "b", "c", "d", "e"].map(|s| (s, name, identity.clone())))
}

#[test]
fn the_offline_detection_keeps_three_candidates_of_an_equality_by_the_name_alone() {
    let cards = five("FM-1 Name", &json!({}));
    for ports in [&["FM-1"][..], &[PORT_A, PORT_B]] {
        let device = detected(&cards, ports, &[]);
        let found = candidates(&device);
        assert_eq!(ids_of(found), ids(&["a", "b", "c"]), "{ports:?}: {device:#}");
        for c in found {
            assert_eq!((&c["state"], &c["state_label"]), (&json!("possible"), &json!(POSSIBLE)), "{c}");
            assert!(c.get("equally_matching").is_none(), "{c}");
        }
    }
}

#[test]
fn the_offline_detection_keeps_three_candidates_of_an_equality_by_the_usb_ids_alone() {
    let cards = five("Alpha", &json!({ "usb": [{ "vendor_id": 4660, "product_id": 1 }] }));
    for ports in [&["Box:Box A 20:0"][..], &["Box:Box A 20:0", "Box:Box B 20:1"]] {
        let system_usb: serde_json::Map<String, Value> =
            ports.iter().map(|p| (p.to_string(), json!([4660, 1]))).collect();
        let capture = Capture::parse(&json!({
            "format_version": FORMAT_VERSION, "outputs": ports, "inputs": ports,
            "cards": " 1 [Box            ]: USB-Audio - Box\n", "usbids": [{ "card": 1, "text": "1234:0001" }],
            "clients": "", "requests": [], "received": [], "system_usb": system_usb,
        }).to_string()).unwrap();
        let devices = osc_bridge::mcp::detect_capture(cards.path(), &capture, tier_rank).unwrap();
        assert_eq!(devices.len(), 1, "{ports:?}: {devices:#?}");
        let found = candidates(&devices[0]);
        assert_eq!(ids_of(found), ids(&["a", "b", "c"]), "{ports:?}: {devices:#?}");
        for c in found {
            assert_eq!(c["state_label"], "recognised", "{c}");
            assert!(c.get("state").is_none(), "{c}");
        }
        assert!(devices[0]["run_command"].is_null(), "{devices:#?}");
    }
}

// ---- the learn mode ------------------------------------------------------------------------

/// The learn report of one device on `port` whose identity reply is `FM-1_900`.
fn learned(cards: &tempfile::TempDir, port: &str) -> Value {
    let unit = Unit { inputs: vec![port.into()], outputs: vec![port.into()], in_indexes: vec![0], out_indexes: vec![0],
        usb: None, client_kind: osc_bridge::detect::ClientKind::Unknown, system_port: false };
    let words = osc_bridge::synthub::learn::port_words(port);
    let hex = reply("FM-1_900").iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
    let mut learned = learned_hearing(&unit, &[(port, reply("FM-1_900"))]);
    learned.fingerprint = json!({ "$schema": "https://w3id.org/osd/0.7/fingerprint.schema.json", "observed": "2026-12-01",
        "via": "native", "ports": { "inputs": [words], "outputs": [words] }, "identity_reply": hex });
    learned.measured = json!({});
    let index = DeviceIndex::build(cards.path(), tier_rank);
    learn_report(&[(unit, learned)], &index, Duration::from_millis(5000), &ServiceMatches::NotLinked, tier_rank)
}

#[test]
fn the_learn_mode_driver_in_an_equality_carries_its_label_and_the_others() {
    let cards = folder(&[plain("a", "FM-1 Alpha"), plain("b", "FM-1 Beta"), plain("c", "FM-1 Gamma"), plain("d", "FM-1 Delta")]);
    let report = learned(&cards, "FM-1");
    let driver = &report["structuredContent"]["devices"][0]["driver"];
    assert_eq!(driver["state_label"], TIED, "{report:#}");
    let mut all: Vec<String> = driver["equally_matching"].as_array().unwrap_or_else(|| panic!("no equally_matching: {report:#}"))
        .iter().map(|v| v.as_str().unwrap().to_string()).collect();
    all.push(driver["id"].as_str().unwrap().to_string());
    all.sort();
    assert_eq!(all, ids(&["a", "b", "c", "d"]), "{report:#}");
}

#[test]
fn the_learn_mode_driver_alone_in_front_stays_recognised() {
    let cards = folder(&[plain("a", "FM-1 Alpha"), plain("b", "FM-1 Beta"), ("x0x", "FM-1 X0X", block("FM-1_900", &["X0X"]))]);
    let report = learned(&cards, "X0X FM-1");
    let driver = &report["structuredContent"]["devices"][0]["driver"];
    assert_eq!(driver["id"], "m-vave/x0x", "{report:#}");
    assert_eq!(driver["state_label"], "recognised", "{report:#}");
    assert!(driver.get("equally_matching").is_none(), "{report:#}");
}
