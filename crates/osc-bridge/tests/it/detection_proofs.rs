//! A candidate carries its proofs, each with its nature (strong, medium, weak): the name alone
//! is a weak proof, never a recognition, and a name made of common words is no proof at all.
//! A proof is `{"nature": "strong" | "medium" | "weak", "kind": "identity reply" | "usb id" |
//! "maker" | "name"}`; a candidate with no strong proof is `state_label: "possible, to confirm"`.

use crate::common::{device05, files, learned_hearing, temp, to07};
use osc_bridge::capture::{Capture, FORMAT_VERSION};
use osc_bridge::mcp::DeviceIndex;
use osc_bridge::recognition::{Candidate, Identity};
use osc_bridge::synthub::catalogue::tier_rank;
use osc_bridge::synthub::learn::{learn_report, Learned, ServiceMatches, Unit};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

/// `match_port` with the catalogue's order of tiers, the order of every caller of the bridge.
fn match_port(
    cat: &[Candidate],
    port: &str,
    usb: Option<(u16, u16)>,
    replies: &[Vec<u8>],
) -> Vec<Value> {
    osc_bridge::mcp::match_port(cat, port, usb, replies, tier_rank)
}

/// `detect_capture` with the catalogue's order of tiers.
fn detect_capture(dir: &Path, capture: &Capture) -> Result<Vec<Value>, String> {
    osc_bridge::mcp::detect_capture(dir, capture, tier_rank)
}

const POSSIBLE: &str = "possible, to confirm";

fn captures_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/captures")
}

fn capture(name: &str) -> Capture {
    Capture::parse(&std::fs::read_to_string(captures_dir().join(name)).unwrap()).unwrap()
}

fn usb_body(v: u16, p: u16) -> String {
    format!(r#","identity":{{"usb":[{{"vendor_id":{v},"product_id":{p}}}]}}"#)
}

/// The catalogue of the corpus: each driver declares its USB ids.
fn corpus_catalogue() -> tempfile::TempDir {
    let root = temp("proofs-corpus");
    files(
        root.path(),
        &[
            (
                "behringer/bcr32.json",
                &device05("BCR-32", "/bcr32", &usb_body(0x1397, 0x12cf)),
            ),
            (
                "electra-one/electra-one.json",
                &device05("Electra One", "/electra", &usb_body(0x1fc9, 0x82cf)),
            ),
            (
                "arturia/minilab3.json",
                &device05("MiniLab 3", "/minilab3", &usb_body(0x1c75, 0x020b)),
            ),
        ],
    );
    root
}

fn natures(candidate: &Value) -> Vec<String> {
    let mut v: Vec<String> = candidate["proofs"]
        .as_array()
        .unwrap_or_else(|| panic!("no proofs: {candidate}"))
        .iter()
        .map(|p| p["nature"].as_str().unwrap().to_string())
        .collect();
    v.sort();
    v
}

fn kinds(candidate: &Value) -> Vec<String> {
    let mut v: Vec<String> = candidate["proofs"]
        .as_array()
        .unwrap_or_else(|| panic!("no proofs: {candidate}"))
        .iter()
        .map(|p| p["kind"].as_str().unwrap().to_string())
        .collect();
    v.sort();
    v
}

fn driver(
    id: &str,
    name: &str,
    vendor: &str,
    maker: Vec<u8>,
    identity: Option<osd::Identity>,
) -> Candidate {
    Candidate {
        id: id.into(),
        slug: id.rsplit('/').next().unwrap().into(),
        name: name.into(),
        vendor: vendor.into(),
        file: format!("{id}.json"),
        tier: "official".into(),
        manufacturer_id: maker,
        identity,
        firmware: None,
        midi_of: None,
    }
}

fn usb_identity(v: u16, p: u16) -> osd::Identity {
    crate::common::device_of(&device05("X", "/x", &usb_body(v, p)))
        .identity
        .unwrap()
}

// ---- a candidate carries its proofs ----------------------------------------------

#[test]
fn a_usb_id_the_card_declares_is_a_strong_proof() {
    let cat = vec![driver(
        "acme/box",
        "Box",
        "Acme",
        vec![],
        Some(usb_identity(0x1234, 0x5678)),
    )];
    let got = match_port(&cat, "USB MIDI Interface", Some((0x1234, 0x5678)), &[]);
    assert_eq!(got[0]["id"], "acme/box", "{got:?}");
    assert_eq!(natures(&got[0]), ["strong"], "{got:?}");
    assert_eq!(kinds(&got[0]), ["usb id"], "{got:?}");
    assert!(
        got[0].get("recognised_by").is_none(),
        "proofs replace recognised_by: {got:?}"
    );
    assert_ne!(
        got[0]["state_label"], POSSIBLE,
        "a strong proof is no 'to confirm': {got:?}"
    );
}

#[test]
fn the_identity_reply_the_card_recognises_is_a_strong_proof() {
    let cat = vec![driver(
        "arturia/minilab3",
        "MiniLab 3",
        "Arturia",
        vec![0x00, 0x20, 0x6B],
        None,
    )];
    let reply = Identity {
        manufacturer: vec![0x00, 0x20, 0x6B],
        family: 2,
        model: 4,
        version: [1, 2, 3, 4],
    }
    .reply();
    // The card names the reply it recognises through the fixture driver of the catalogue.
    let index = DeviceIndex::build(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/devices"),
        osc_bridge::synthub::catalogue::tier_rank,
    );
    assert!(index.find("acme/box.vendor.fw-2").is_some());
    let acme = Identity {
        manufacturer: vec![0, 33, 9],
        family: 1,
        model: 1,
        version: [2, 0, 0, 0],
    }
    .reply();
    let fixtures = osc_bridge::mcp::hardware_candidates(&index);
    let got = match_port(&fixtures, "Box", None, &[acme]);
    assert_eq!(got[0]["id"], "acme/box.vendor.fw-2", "{got:?}");
    assert!(
        kinds(&got[0]).contains(&"identity reply".to_string()),
        "{got:?}"
    );
    assert!(natures(&got[0]).contains(&"strong".to_string()), "{got:?}");
    // The maker of a reply alone, with no card recognising it, is a medium proof, never a strong one.
    let maker_only = match_port(&cat, "MiniLab 3", None, &[reply]);
    assert_eq!(
        natures(&maker_only[0]),
        ["medium", "weak"],
        "{maker_only:?}"
    );
    assert_eq!(kinds(&maker_only[0]), ["maker", "name"], "{maker_only:?}");
}

#[test]
fn the_name_of_a_device_alone_is_a_weak_proof_and_the_candidate_is_possible_to_confirm() {
    let cat = vec![driver(
        "elektron/osmose",
        "Osmose",
        "Expressive E",
        vec![],
        None,
    )];
    let got = match_port(&cat, "Osmose:Osmose MIDI 1 24:0", None, &[]);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(natures(&got[0]), ["weak"], "{got:?}");
    assert_eq!(kinds(&got[0]), ["name"], "{got:?}");
    assert_eq!(got[0]["state_label"], POSSIBLE, "{got:?}");
}

#[test]
fn a_name_found_in_the_port_gives_the_weak_proof_of_each_of_the_cases_of_a_driver() {
    let cat = vec![
        driver("korg/minilogue", "minilogue", "Korg", vec![], None),
        driver(
            "novation/bass_station_ii",
            "Bass Station II",
            "Novation",
            vec![],
            None,
        ),
    ];
    for (port, want) in [
        ("minilogue MIDI 1", "korg/minilogue"),
        ("Bass Station II", "novation/bass_station_ii"),
    ] {
        let got = match_port(&cat, port, None, &[]);
        assert_eq!(got[0]["id"], want, "{port}: {got:?}");
        assert_eq!(natures(&got[0]), ["weak"], "{port}: {got:?}");
        assert_eq!(got[0]["state_label"], POSSIBLE, "{port}: {got:?}");
    }
}

#[test]
fn a_usb_id_with_a_name_keeps_both_proofs_and_is_not_possible_to_confirm() {
    let cat = vec![driver(
        "acme/box",
        "Box",
        "Acme",
        vec![],
        Some(usb_identity(0x1234, 0x5678)),
    )];
    let got = match_port(&cat, "Box MIDI 1", Some((0x1234, 0x5678)), &[]);
    assert_eq!(natures(&got[0]), ["strong", "weak"], "{got:?}");
    assert_ne!(got[0]["state_label"], POSSIBLE, "{got:?}");
}

#[test]
fn another_usb_id_than_the_one_declared_is_no_proof() {
    let cat = vec![driver(
        "acme/box",
        "Box",
        "Acme",
        vec![],
        Some(usb_identity(0x1234, 0x5678)),
    )];
    assert!(match_port(&cat, "USB MIDI Interface", Some((1, 2)), &[]).is_empty());
    assert!(match_port(&cat, "USB MIDI Interface", None, &[]).is_empty());
}

// ---- a name of common words is no proof -------------------------------------------

#[test]
fn a_port_name_made_of_common_words_gets_no_candidate_whatever_the_catalogue_names() {
    let cat = vec![
        driver("polyend/synth", "Synth", "Polyend", vec![], None),
        driver("acme/controller", "Controller", "Acme", vec![], None),
        driver(
            "acme/audio-interface",
            "Audio Interface",
            "Acme",
            vec![],
            None,
        ),
        driver("acme/mini", "Mini", "Acme", vec![], None),
        driver(
            "acme/midi-controller",
            "MIDI Controller",
            "Acme",
            vec![],
            None,
        ),
        driver("acme/port", "Port", "Acme", vec![], None),
    ];
    for port in [
        "FLUID Synth (4242):Synth input port (4242:0) 128:0",
        "Microsoft GS Wavetable Synth:Microsoft GS Wavetable Synth 0:0",
        "Synth input port",
        "Controller:Controller 130:0",
        "Audio Interface MIDI:Audio Interface MIDI 131:0",
        "Mini Output Port",
        "Midi Through:Midi Through Port-0 14:0",
    ] {
        let got = match_port(&cat, port, None, &[]);
        assert!(got.is_empty(), "{port}: {got:?}");
    }
}

#[test]
fn a_common_word_next_to_a_word_that_names_the_device_still_gives_the_weak_proof() {
    let cat = vec![driver(
        "elektron/osmose",
        "Osmose Synth",
        "Expressive E",
        vec![],
        None,
    )];
    let got = match_port(&cat, "Osmose:Osmose MIDI 1 24:0", None, &[]);
    assert_eq!(natures(&got[0]), ["weak"], "{got:?}");
}

#[test]
fn the_software_ports_of_the_corpus_get_no_candidate_from_a_catalogue_of_common_names() {
    let root = temp("proofs-common");
    files(
        root.path(),
        &[
            ("polyend/synth.json", &device05("Synth", "/synth", "")),
            (
                "acme/controller.json",
                &device05("Controller", "/controller", ""),
            ),
            (
                "acme/audio-interface.json",
                &device05("Audio Interface", "/ai", ""),
            ),
        ],
    );
    let devices = detect_capture(root.path(), &capture("2026-11-22-ports-logiciels.json")).unwrap();
    assert!(!devices.is_empty());
    for d in &devices {
        assert!(d["candidates"].as_array().unwrap().is_empty(), "{d}");
        assert!(d["run_command"].is_null(), "{d}");
    }
}

// ---- the run command ---------------------------------------------------------------

#[test]
fn a_name_alone_proposes_no_run_command_and_is_never_the_answer_of_the_port() {
    let root = temp("proofs-name");
    files(
        root.path(),
        &[("acme/osmose.json", &device05("Osmose", "/osmose", ""))],
    );
    let cap = Capture::parse(
        &json!({
            "format_version": osc_bridge::capture::FORMAT_VERSION,
            "outputs": ["Osmose:Osmose MIDI 1 24:0"], "inputs": ["Osmose:Osmose MIDI 1 24:0"],
            "cards": "", "usbids": [], "clients": "", "requests": [], "received": [],
        })
        .to_string(),
    )
    .unwrap();
    let devices = detect_capture(root.path(), &cap).unwrap();
    let c = &devices[0]["candidates"][0];
    assert_eq!(c["device"], "acme/osmose", "{devices:?}");
    assert_eq!(natures(c), ["weak"], "{devices:?}");
    assert_eq!(c["state_label"], POSSIBLE, "{devices:?}");
    assert!(devices[0]["run_command"].is_null(), "{devices:?}");
}

#[test]
fn a_strong_proof_without_a_rival_proposes_the_run_command() {
    let devices = detect_capture(corpus_catalogue().path(), &capture("2026-11-21.json")).unwrap();
    let minilab = devices
        .iter()
        .find(|d| d["port"] == "Minilab3:Minilab3 MIDI 40:0")
        .expect("the MiniLab 3 port");
    assert_eq!(
        minilab["candidates"][0]["device"], "arturia/minilab3",
        "{minilab}"
    );
    assert!(
        natures(&minilab["candidates"][0]).contains(&"strong".to_string()),
        "{minilab}"
    );
    assert!(
        minilab["run_command"].as_str().unwrap().contains("arturia"),
        "{minilab}"
    );
}

#[test]
fn two_candidates_with_a_strong_proof_on_one_port_propose_no_run_command_and_show_both_proofs() {
    let root = temp("proofs-rival");
    files(
        root.path(),
        &[
            (
                "acme/one.json",
                &device05("One", "/one", &usb_body(0x1c75, 0x020b)),
            ),
            (
                "acme/two.json",
                &device05("Two", "/two", &usb_body(0x1c75, 0x020b)),
            ),
        ],
    );
    let devices = detect_capture(root.path(), &capture("2026-11-21.json")).unwrap();
    let port = devices
        .iter()
        .find(|d| d["port"] == "Minilab3:Minilab3 MIDI 40:0")
        .unwrap();
    let cands = port["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 2, "{port}");
    for c in cands {
        assert_eq!(natures(c), ["strong"], "{port}");
    }
    assert!(port["run_command"].is_null(), "{port}");
}

#[test]
fn two_strong_proofs_of_different_scores_propose_no_run_command_and_show_both_proofs() {
    let root = temp("proofs-rival-score");
    files(
        root.path(),
        &[
            (
                "acme/one.json",
                &device05("Minilab3", "/one", &usb_body(0x1c75, 0x020b)),
            ),
            (
                "acme/two.json",
                &device05("Two", "/two", &usb_body(0x1c75, 0x020b)),
            ),
        ],
    );
    let devices = detect_capture(root.path(), &capture("2026-11-21.json")).unwrap();
    let port = devices
        .iter()
        .find(|d| d["port"] == "Minilab3:Minilab3 MIDI 40:0")
        .unwrap();
    let cands = port["candidates"].as_array().unwrap();
    assert_eq!(cands.len(), 2, "{port}");
    for c in cands {
        assert!(natures(c).contains(&"strong".to_string()), "{port}");
    }
    assert_ne!(cands[0]["score"], cands[1]["score"], "{port}");
    assert!(port["run_command"].is_null(), "{port}");
}

// ---- the corpus ----------------------------------------------------------------------

#[test]
fn the_bench_is_recognised_on_the_ports_that_answer_and_midi_through_gets_nothing() {
    let devices = detect_capture(
        corpus_catalogue().path(),
        &capture("2026-11-21-banc-7-appareils.json"),
    )
    .unwrap();
    let on = |client: &str| -> Vec<&Value> {
        devices
            .iter()
            .filter(|d| d["port"].as_str().unwrap().starts_with(client))
            .collect()
    };
    for (client, id) in [
        ("Minilab3", "arturia/minilab3"),
        ("Electra Controller", "electra-one/electra-one"),
    ] {
        assert!(!on(client).is_empty(), "{client}");
        for d in on(client) {
            assert_eq!(d["candidates"][0]["device"], id, "{d}");
            assert!(
                natures(&d["candidates"][0]).contains(&"strong".to_string()),
                "{d}"
            );
        }
    }
    for d in on("Midi Through") {
        assert!(d["candidates"].as_array().unwrap().is_empty(), "{d}");
    }
}

// ---- the learn mode ---------------------------------------------------------------------

fn unit(port: &str, usb: Option<(u16, u16)>) -> Unit {
    Unit {
        inputs: vec![port.into()],
        outputs: vec![port.into()],
        in_indexes: vec![0],
        out_indexes: vec![0],
        usb,
        client_kind: osc_bridge::detect::ClientKind::Unknown,
        system_port: false,
    }
}

fn learned(port: &str) -> Learned {
    let words = osc_bridge::synthub::learn::port_words(port);
    let mut learned = crate::common::learned_hearing(&unit(port, None), &[]);
    learned.fingerprint = json!({ "$schema": "https://w3id.org/osd/0.7/fingerprint.schema.json", "observed": "2026-11-21",
        "via": "native", "ports": { "inputs": [words], "outputs": [words] },
        "controls": [{ "type": "cc", "channel": 1, "number": 74 }] });
    learned.measured = json!({});
    learned
}

fn learn(root: &Path, port: &str, usb: Option<(u16, u16)>) -> Value {
    let index = DeviceIndex::build(root, osc_bridge::synthub::catalogue::tier_rank);
    learn_report(
        &[(unit(port, usb), learned(port))],
        &index,
        Duration::from_millis(5000),
        &ServiceMatches::NotLinked,
        osc_bridge::synthub::catalogue::tier_rank,
    )
}

#[test]
fn the_learn_mode_takes_over_when_the_only_proof_of_a_driver_is_the_name() {
    let root = temp("proofs-learn-name");
    files(
        root.path(),
        &[("acme/osmose.json", &device05("Osmose", "/osmose", ""))],
    );
    let r = learn(root.path(), "Osmose:Osmose MIDI 1 24:0", None);
    let d = &r["structuredContent"]["devices"][0];
    assert!(d.get("driver").is_none(), "{r}");
    assert!(d["next_step"].as_str().is_some(), "{r}");
}

#[test]
fn the_learn_mode_names_the_driver_of_a_strong_proof_with_its_proofs() {
    let root = temp("proofs-learn-usb");
    files(
        root.path(),
        &[(
            "arturia/minilab3.json",
            &device05("MiniLab 3", "/minilab3", &usb_body(0x1c75, 0x020b)),
        )],
    );
    let r = learn(
        root.path(),
        "Minilab3:Minilab3 MIDI 40:0",
        Some((0x1c75, 0x020b)),
    );
    let d = &r["structuredContent"]["devices"][0];
    assert_eq!(d["driver"]["id"], "arturia/minilab3", "{r}");
    assert!(natures(&d["driver"]).contains(&"strong".to_string()), "{r}");
    assert!(d.get("next_step").is_none(), "{r}");
}

// ---- the learn mode names the card detect puts first ------------------------------

const PORT_A: &str = "Box:Box A 20:0";
const PORT_B: &str = "Box:Box B 20:1";
const PORT_C: &str = "Box:Box C 20:2";

/// The original device, and a firmware of it under the same OSC prefix.
const DEVICE: &str = "elektron/machinedrum";
const FIRMWARE: &str = "elektron/machinedrum.vendor.fw-mdx-x.14";

/// The source tiers of the two cards: the firmware's card the better ranked, or the device's.
const FIRMWARE_RANKS_BETTER: (&str, &str) = ("community-re", "vendor-doc");
const DEVICE_RANKS_BETTER: (&str, &str) = ("vendor-doc", "community-re");

/// The shared USB ids of the machine, and others.
const USB: (u16, u16) = (4660, 1);
const OTHER_USB: (u16, u16) = (4660, 2);

/// A catalogue of the two cards, each `(name, identity block)`, under `/machinedrum`.
fn machinedrum(tiers: (&str, &str), device: &Value, firmware: &Value) -> tempfile::TempDir {
    let root = temp("proofs-learn-firmware");
    for (id, tier, identity) in [(DEVICE, tiers.0, device), (FIRMWARE, tiers.1, firmware)] {
        let text = device05(
            "Machinedrum",
            "/machinedrum",
            &format!(
                r#","identity":{identity},"_sources":[{{"type":"{tier}","url":"https://example.org/md","license":"CC0-1.0"}}]"#
            ),
        );
        files(root.path(), &[(&format!("{id}.json"), &text)]);
    }
    root
}

/// A universal Identity Reply of an unregistered maker, its version `n`.
fn version_reply(n: u8) -> Vec<u8> {
    Identity {
        manufacturer: vec![0x7D],
        family: 1,
        model: 1,
        version: [n, 0, 0, 0],
    }
    .reply()
}

/// An identity block: the USB ids `usb`, the reply `version` and the port rules `ports`, each
/// left out when not given.
fn block(usb: Option<(u16, u16)>, version: Option<u8>, ports: &[&str]) -> Value {
    let mut b = serde_json::Map::new();
    if let Some((vendor_id, product_id)) = usb {
        b.insert(
            "usb".into(),
            json!([{ "vendor_id": vendor_id, "product_id": product_id }]),
        );
    }
    if let Some(n) = version {
        b.insert("reply".into(), json!(version_reply(n)));
    }
    if !ports.is_empty() {
        b.insert("ports".into(), json!(ports));
    }
    b.into()
}

/// The unit of the machine on `ports`, in this order.
fn unit_of(ports: &[&str], usb: Option<(u16, u16)>) -> Unit {
    let names: Vec<String> = ports.iter().map(|p| p.to_string()).collect();
    let indexes: Vec<usize> = (0..ports.len()).collect();
    Unit {
        inputs: names.clone(),
        outputs: names,
        in_indexes: indexes.clone(),
        out_indexes: indexes,
        usb,
        client_kind: osc_bridge::detect::ClientKind::Unknown,
        system_port: false,
    }
}

/// The learn report of the unit on `ports`, each `(port, reply)` of `received` heard.
fn learn_on(
    root: &Path,
    ports: &[&str],
    usb: Option<(u16, u16)>,
    received: &[(&str, Vec<u8>)],
    service: &ServiceMatches,
) -> Value {
    let unit = unit_of(ports, usb);
    let learned = learned_hearing(&unit, received);
    learn_report(
        &[(unit, learned)],
        &DeviceIndex::build(root, tier_rank),
        Duration::from_millis(5000),
        service,
        tier_rank,
    )
}

/// The first candidate the detection gives for the same machine, ports and replies.
fn detected_head(
    root: &Path,
    ports: &[&str],
    usb: Option<(u16, u16)>,
    received: &[(&str, Vec<u8>)],
) -> Value {
    let system_usb: serde_json::Map<String, Value> = usb
        .iter()
        .flat_map(|(v, p)| {
            ports
                .iter()
                .map(move |port| (port.to_string(), json!([v, p])))
        })
        .collect();
    let capture = Capture::parse(&json!({
        "format_version": osc_bridge::capture::FORMAT_VERSION, "outputs": ports, "inputs": ports,
        "cards": "", "usbids": [], "clients": "", "requests": [], "system_usb": system_usb,
        "received": received.iter().map(|(p, b)| json!({ "port": p, "bytes": b, "ms": 5 })).collect::<Vec<_>>(),
    }).to_string()).unwrap();
    let devices = detect_capture(root, &capture).unwrap();
    assert_eq!(devices.len(), 1, "{devices:#?}");
    devices[0]["candidates"][0].clone()
}

/// Without a service, detect puts `expected` first and the learn mode names that same card.
fn assert_both_name(
    root: &Path,
    ports: &[&str],
    usb: Option<(u16, u16)>,
    received: &[(&str, Vec<u8>)],
    expected: &str,
) {
    let head = detected_head(root, ports, usb, received);
    assert_eq!(head["id"], expected, "detect on {ports:?}: {head:#}");
    let r = learn_on(root, ports, usb, received, &ServiceMatches::NotLinked);
    let driver = &r["structuredContent"]["devices"][0]["driver"];
    assert_eq!(
        (&driver["id"], &driver["name"]),
        (&head["id"], &head["name"]),
        "{ports:?}: {r:#}"
    );
}

#[test]
fn the_learn_mode_names_the_device_its_proof_designates_over_a_better_ranked_firmware() {
    let cases = [
        (
            "the USB ids both declare",
            block(Some(USB), None, &[]),
            block(Some(USB), None, &[]),
        ),
        (
            "the USB ids of the device alone",
            block(Some(USB), None, &[]),
            block(Some(OTHER_USB), None, &[]),
        ),
        (
            "the USB ids, the firmware declaring nothing",
            block(Some(USB), None, &[]),
            block(None, None, &[]),
        ),
    ];
    for (case, device, firmware) in cases {
        let cards = machinedrum(FIRMWARE_RANKS_BETTER, &device, &firmware);
        let r = learn_on(
            cards.path(),
            &[PORT_A],
            Some(USB),
            &[],
            &ServiceMatches::NotLinked,
        );
        assert_eq!(
            r["structuredContent"]["devices"][0]["driver"]["id"], DEVICE,
            "{case}: {r:#}"
        );
    }
}

#[test]
fn the_learn_mode_names_the_device_the_identity_reply_designates_over_a_better_ranked_firmware() {
    let cards = machinedrum(
        FIRMWARE_RANKS_BETTER,
        &block(None, Some(1), &[]),
        &block(None, Some(2), &[]),
    );
    let r = learn_on(
        cards.path(),
        &[PORT_A],
        None,
        &[(PORT_A, version_reply(1))],
        &ServiceMatches::NotLinked,
    );
    assert_eq!(
        r["structuredContent"]["devices"][0]["driver"]["id"], DEVICE,
        "{r:#}"
    );
}

#[test]
fn the_learn_mode_names_the_firmware_its_proof_designates_whatever_the_ranks() {
    for tiers in [FIRMWARE_RANKS_BETTER, DEVICE_RANKS_BETTER] {
        let cards = machinedrum(
            tiers,
            &block(None, Some(1), &[]),
            &block(None, Some(2), &[]),
        );
        let r = learn_on(
            cards.path(),
            &[PORT_A],
            None,
            &[(PORT_A, version_reply(2))],
            &ServiceMatches::NotLinked,
        );
        assert_eq!(
            r["structuredContent"]["devices"][0]["driver"]["id"], FIRMWARE,
            "{tiers:?}: {r:#}"
        );
        let cards = machinedrum(
            tiers,
            &block(Some(OTHER_USB), None, &[]),
            &block(Some(USB), None, &[]),
        );
        let r = learn_on(
            cards.path(),
            &[PORT_A],
            Some(USB),
            &[],
            &ServiceMatches::NotLinked,
        );
        assert_eq!(
            r["structuredContent"]["devices"][0]["driver"]["id"], FIRMWARE,
            "{tiers:?}: {r:#}"
        );
    }
}

#[test]
fn the_learn_mode_and_detect_put_the_same_card_first_for_one_device_and_catalogue() {
    let cards = machinedrum(
        FIRMWARE_RANKS_BETTER,
        &block(Some(USB), None, &[]),
        &block(Some(USB), None, &[]),
    );
    assert_both_name(cards.path(), &[PORT_A], Some(USB), &[], DEVICE);
    let cards = machinedrum(
        FIRMWARE_RANKS_BETTER,
        &block(None, Some(1), &[]),
        &block(None, Some(2), &[]),
    );
    assert_both_name(
        cards.path(),
        &[PORT_A],
        None,
        &[(PORT_A, version_reply(1))],
        DEVICE,
    );
    let cards = machinedrum(
        DEVICE_RANKS_BETTER,
        &block(None, Some(1), &[]),
        &block(None, Some(2), &[]),
    );
    assert_both_name(
        cards.path(),
        &[PORT_A],
        None,
        &[(PORT_A, version_reply(2))],
        FIRMWARE,
    );
}

#[test]
fn port_rules_naming_different_cards_at_equal_score_give_the_learn_mode_the_card_of_detect() {
    let device = block(Some(USB), None, &["Box A"]);
    let firmware = block(Some(USB), None, &["Box B"]);
    for tiers in [FIRMWARE_RANKS_BETTER, DEVICE_RANKS_BETTER] {
        let cards = machinedrum(tiers, &device, &firmware);
        assert_both_name(cards.path(), &[PORT_A, PORT_B], Some(USB), &[], DEVICE);
        assert_both_name(cards.path(), &[PORT_B, PORT_A], Some(USB), &[], FIRMWARE);
    }
}

#[test]
fn the_learn_mode_judges_a_device_on_all_its_ports_together_as_detect_does() {
    // The second port bears the name of the device and meets its rule: it scores above the first.
    const NAMED: &str = "Box:Machinedrum B 20:1";
    let cards = machinedrum(
        FIRMWARE_RANKS_BETTER,
        &block(Some(USB), None, &["Machinedrum B"]),
        &block(Some(USB), None, &["Box A"]),
    );
    assert_both_name(cards.path(), &[PORT_A, NAMED], Some(USB), &[], DEVICE);
    let cards = machinedrum(
        DEVICE_RANKS_BETTER,
        &block(Some(USB), None, &["Box A"]),
        &block(Some(USB), None, &["Machinedrum B"]),
    );
    assert_both_name(cards.path(), &[PORT_A, NAMED], Some(USB), &[], FIRMWARE);
}

#[test]
fn a_port_that_stayed_silent_gives_its_card_no_identity_reply_heard_on_another() {
    // Both cards recognise the reply; the device's rule names port A, the firmware's port B.
    let cards = machinedrum(
        FIRMWARE_RANKS_BETTER,
        &block(None, Some(1), &["Box A"]),
        &block(None, Some(1), &["Box B"]),
    );
    let heard_a = [(PORT_A, version_reply(1))];
    for ports in [&[PORT_A, PORT_B][..], &[PORT_B, PORT_A]] {
        assert_both_name(cards.path(), ports, None, &heard_a, DEVICE);
    }
    let heard_a_and_c = [(PORT_A, version_reply(1)), (PORT_C, version_reply(1))];
    assert_both_name(
        cards.path(),
        &[PORT_B, PORT_A, PORT_C],
        None,
        &heard_a_and_c,
        DEVICE,
    );
}

#[test]
fn each_identity_reply_counts_for_the_port_that_heard_it_when_several_answer() {
    // Port A answers the firmware's version, port B the device's, whose rule names port B.
    let cards = machinedrum(
        FIRMWARE_RANKS_BETTER,
        &block(None, Some(1), &["Box B"]),
        &block(None, Some(2), &[]),
    );
    let received = [(PORT_A, version_reply(2)), (PORT_B, version_reply(1))];
    assert_both_name(cards.path(), &[PORT_A, PORT_B], None, &received, DEVICE);
}

#[test]
fn the_published_output_of_the_learn_mode_has_no_field_for_the_replies_of_each_port() {
    let cards = machinedrum(
        FIRMWARE_RANKS_BETTER,
        &block(None, Some(1), &[]),
        &block(None, Some(2), &[]),
    );
    let received = [(PORT_A, version_reply(1)), (PORT_B, version_reply(2))];
    let r = learn_on(
        cards.path(),
        &[PORT_A, PORT_B],
        None,
        &received,
        &ServiceMatches::NotLinked,
    );
    let keys = |v: &Value| {
        v.as_object()
            .unwrap_or_else(|| panic!("{r:#}"))
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    let within = |v: &Value, allowed: &[&str]| {
        for k in keys(v) {
            assert!(allowed.contains(&k.as_str()), "a new field {k}: {r:#}");
        }
    };
    let s = &r["structuredContent"];
    within(s, &["probed", "learn", "listen_ms", "notice", "devices"]);
    let d = &s["devices"][0];
    within(
        d,
        &[
            "port",
            "inputs",
            "outputs",
            "fingerprint",
            "measured",
            "driver",
        ],
    );
    within(
        &d["fingerprint"],
        &["$schema", "observed", "via", "ports", "identity_reply"],
    );
    within(
        &d["measured"],
        &["identity_reply_ms", "identity_reply_port"],
    );
    within(
        &d["driver"],
        &["id", "name", "proofs", "state_label", "equally_matching"],
    );
    let proofs = d["driver"]["proofs"]
        .as_array()
        .unwrap_or_else(|| panic!("{r:#}"));
    assert!(!proofs.is_empty(), "{r:#}");
    for p in proofs {
        within(p, &["nature", "kind"]);
    }
}

#[test]
fn a_service_naming_nothing_above_possible_leaves_the_learn_mode_the_local_card_of_the_proof() {
    let answers = [
        ("nothing", vec![]),
        (
            "possible only",
            vec![
                json!({ "id": "a/guess", "name": "Guess", "kind": "candidate",
            "proofs": [{ "nature": "weak", "kind": "name", "port": PORT_A }] }),
            ],
        ),
        (
            "unlisted",
            vec![
                json!({ "kind": "unlisted", "vendor": "Elektron", "model": "Machinedrum", "confirmations": 1 }),
            ],
        ),
    ];
    for (case, named) in answers {
        let service = ServiceMatches::Answered(vec![named]);
        for (version, expected) in [(1, DEVICE), (2, FIRMWARE)] {
            let tiers = if expected == DEVICE {
                FIRMWARE_RANKS_BETTER
            } else {
                DEVICE_RANKS_BETTER
            };
            let cards = machinedrum(
                tiers,
                &block(None, Some(1), &[]),
                &block(None, Some(2), &[]),
            );
            let r = learn_on(
                cards.path(),
                &[PORT_A],
                None,
                &[(PORT_A, version_reply(version))],
                &service,
            );
            let d = &r["structuredContent"]["devices"][0];
            assert_eq!(d["driver"]["id"], expected, "{case}: {r:#}");
            assert!(
                d.get("next_step").is_none() && d.get("unlisted").is_none(),
                "{case}: {r:#}"
            );
        }
    }
}

// ---- the maker's own request counts only when it went out ------------------------

const ASKING_PORT: &str = "Mystery Box:Mystery Box 20:0";
const ASK: [u8; 6] = [0xF0, 0x00, 0x21, 0x09, 0x01, 0xF7];
const ANSWER: [u8; 6] = [0xF0, 0x00, 0x21, 0x09, 0x02, 0xF7];

/// Two cards recognising the same reply: `acme/asked` names the request it answers,
/// `acme/unasked` names none.
fn asking_catalogue() -> tempfile::TempDir {
    let root = temp("own-request");
    files(
        root.path(),
        &[
            (
                "acme/asked.json",
                &device05(
                    "Asked",
                    "/asked",
                    r#","identity":{"request":[240,0,33,9,1,247],"reply":[240,0,33,9,2]}"#,
                ),
            ),
            (
                "acme/unasked.json",
                &device05(
                    "Unasked",
                    "/unasked",
                    r#","identity":{"reply":[240,0,33,9,2]}"#,
                ),
            ),
        ],
    );
    root
}

/// The candidates are the two cards, the request giving neither an edge.
fn assert_tied_without_the_request(candidates: &[Value], case: &str) {
    assert_eq!(candidates.len(), 2, "{case}: {candidates:?}");
    assert!(
        candidates.iter().all(|c| c["state"] == "tied"),
        "{case}: {candidates:?}"
    );
    assert_eq!(
        candidates[0]["score"], candidates[1]["score"],
        "{case}: {candidates:?}"
    );
}

/// The card whose request was sent and answered is first, alone.
fn assert_the_asked_card_leads(candidates: &[Value], case: &str) {
    assert_eq!(candidates[0]["id"], "acme/asked", "{case}: {candidates:?}");
    assert!(
        candidates[0]["score"].as_u64() > candidates[1]["score"].as_u64(),
        "{case}: {candidates:?}"
    );
    assert!(
        candidates.iter().all(|c| c["state"] != "tied"),
        "{case}: {candidates:?}"
    );
}

/// The candidates replayed from a capture of `ports`, where `sent` went out and the answer
/// came back on `heard_on`.
fn replayed(ports: &[&str], sent: &[(&str, &[u8])], heard_on: &str) -> Vec<Value> {
    let requests: Vec<Value> = sent
        .iter()
        .map(|(port, bytes)| json!({ "port": port, "bytes": bytes }))
        .collect();
    let capture = Capture::parse(&json!({
        "format_version": osc_bridge::capture::FORMAT_VERSION, "outputs": ports, "inputs": ports,
        "cards": "", "usbids": [], "clients": "", "requests": requests,
        "received": [{ "port": heard_on, "bytes": ANSWER, "ms": 5 }],
    }).to_string()).unwrap();
    let cards = asking_catalogue();
    let devices = detect_capture(cards.path(), &capture).unwrap();
    let device = devices
        .iter()
        .find(|d| d["candidates"].as_array().is_some_and(|c| !c.is_empty()))
        .unwrap_or_else(|| panic!("{devices:?}"));
    device["candidates"].as_array().unwrap().clone()
}

/// The requests of a capture, each on the port it went out on.
type Sent<'a> = Vec<(&'a str, &'a [u8])>;

#[test]
fn a_replayed_capture_without_the_cards_request_to_the_device_counts_no_proof_of_it() {
    let other = "Other Thing:Other Thing 30:0";
    let identity: &[u8] = &osc_bridge::recognition::IDENTITY_REQUEST;
    let cases: [(&str, &[&str], Sent); 3] = [
        ("nothing sent", &[ASKING_PORT], vec![]),
        (
            "only other requests sent",
            &[ASKING_PORT],
            vec![
                (ASKING_PORT, identity),
                (ASKING_PORT, &[0xF0, 0x7D, 0x01, 0xF7]),
            ],
        ),
        (
            "the request sent to another device",
            &[ASKING_PORT, other],
            vec![(other, &ASK)],
        ),
    ];
    for (case, ports, sent) in cases {
        assert_tied_without_the_request(&replayed(ports, &sent, ASKING_PORT), case);
    }
}

#[test]
fn a_replayed_capture_with_the_cards_request_to_a_port_of_the_device_counts_its_proof() {
    assert_the_asked_card_leads(
        &replayed(&[ASKING_PORT], &[(ASKING_PORT, &ASK)], ASKING_PORT),
        "same port",
    );
    let ports = ["Box:Box A 20:0", "Box:Box B 20:1"];
    assert_the_asked_card_leads(
        &replayed(&ports, &[(ports[0], &ASK)], ports[1]),
        "answered on another port",
    );
}

/// The candidates of a live detection of a device that answers `ANSWER` to `request`.
fn detected_live(request: &[u8], consent: &[String]) -> Vec<Value> {
    let mut hardware = crate::common::FakeHardware::with_ports(&[ASKING_PORT]).with_answer(
        ASKING_PORT,
        ASKING_PORT,
        request,
        &ANSWER,
    );
    hardware.inputs = vec![ASKING_PORT.into()];
    let cards = asking_catalogue();
    let index = DeviceIndex::build(cards.path(), tier_rank);
    let out = osc_bridge::mcp::detect_hardware(
        &index,
        None,
        &|_| Ok(vec![]),
        true,
        true,
        Duration::from_millis(100),
        None,
        consent,
        tier_rank,
        &hardware.opener(),
    )
    .unwrap();
    out["structuredContent"]["devices"][0]["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("{out:#}"))
        .clone()
}

#[test]
fn a_live_detection_counts_the_proof_of_a_request_only_when_it_went_out() {
    // Without consent the maker request is held back: the same bytes come in answer to the
    // universal request.
    assert_tied_without_the_request(
        &detected_live(&osc_bridge::recognition::IDENTITY_REQUEST, &[]),
        "held back",
    );
    assert_the_asked_card_leads(&detected_live(&ASK, &["0".to_string()]), "consented");
}

#[test]
fn the_learn_mode_never_counts_the_proof_of_a_makers_request() {
    let cards = asking_catalogue();
    let report = learn_on(
        cards.path(),
        &[ASKING_PORT],
        None,
        &[(ASKING_PORT, ANSWER.to_vec())],
        &ServiceMatches::NotLinked,
    );
    let driver = &report["structuredContent"]["devices"][0]["driver"];
    assert_eq!(
        driver["state_label"], "several firmwares answer alike, confirm yours",
        "{report:#}"
    );
    assert_eq!(
        driver["equally_matching"],
        json!(["acme/unasked"]),
        "{report:#}"
    );
}

#[test]
fn match_port_judges_the_proof_of_a_makers_request_on_the_reply_it_receives() {
    let cards = asking_catalogue();
    let catalogue =
        osc_bridge::mcp::hardware_candidates(&DeviceIndex::build(cards.path(), tier_rank));
    let got = match_port(&catalogue, ASKING_PORT, None, &[ANSWER.to_vec()]);
    assert_the_asked_card_leads(&got, "match_port");
}

// ---- the run command between a device and its firmwares ------------------------------------

/// The port of the gadget: no name here is found in it.
const GADGET_PORT: &str = "Port:Port A 20:0";
const BY_USB: &str = r#""usb":[{"vendor_id":4660,"product_id":1}]"#;
const BY_REPLY: &str = r#""reply":[240,126,0,6,2,0,33,85,1,0,1,0]"#;

/// The card `acme/<id>`, recognised by `proofs` (none: not at all), with `more` keys.
fn gadget(id: &str, proofs: &[&str], more: &str) -> (String, String) {
    let identity = match proofs {
        [] => String::new(),
        _ => format!(r#","identity":{{{}}}"#, proofs.join(",")),
    };
    (
        format!("acme/{id}.json"),
        to07(&device05("Zulu", "/zulu", &format!("{identity}{more}"))),
    )
}

/// The one device found when the gadget's port shows its USB ids and answers the identity
/// request, over the catalogue `cards`.
fn gadget_found(cards: &[(String, String)]) -> Value {
    let root = temp("proofs-gadget");
    let cards: Vec<(&str, &str)> = cards
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    files(root.path(), &cards);
    let reply = crate::common::dialogue::identity_reply(85);
    let capture = Capture::parse(&serde_json::json!({
        "format_version": FORMAT_VERSION, "outputs": [GADGET_PORT], "inputs": [GADGET_PORT],
        "cards": " 1 [Port           ]: USB-Audio - Port\n", "usbids": [{ "card": 1, "text": "1234:0001" }],
        "clients": "", "requests": [], "received": [{ "port": GADGET_PORT, "bytes": reply.to_vec(), "ms": 5 }],
        "system_usb": { GADGET_PORT: [4660, 1] },
    }).to_string()).unwrap();
    let mut devices = detect_capture(root.path(), &capture).unwrap();
    assert_eq!(devices.len(), 1, "{devices:#?}");
    devices.remove(0)
}

/// The card the run command of `device` drives, `acme/<id>`; none without a command.
fn commanded(device: &Value) -> Option<String> {
    let command = device["run_command"].as_str()?;
    let driver = command
        .split_once("--device ")
        .unwrap()
        .1
        .split_once(" --out-port")
        .unwrap()
        .0;
    let driver = driver
        .trim_matches(['\'', '"'])
        .trim_end_matches(".json")
        .replace('\\', "/");
    Some(format!("acme/{}", driver.rsplit('/').next().unwrap()))
}

/// The id and score of each candidate, in the order of the report.
fn ranking(device: &Value) -> Vec<(&str, u64)> {
    device["candidates"]
        .as_array()
        .unwrap_or_else(|| panic!("no candidates: {device}"))
        .iter()
        .map(|c| (c["device"].as_str().unwrap(), c["score"].as_u64().unwrap()))
        .collect()
}

/// `first` leads with a score above every other candidate, and the run command is its own.
fn assert_commands_the_first(device: &Value, first: &str) {
    let ranked = ranking(device);
    assert_eq!(ranked[0].0, first, "{device:#}");
    assert!(
        ranked.len() > 1 && ranked[1..].iter().all(|c| c.1 < ranked[0].1),
        "{device:#}"
    );
    assert_eq!(commanded(device).as_deref(), Some(first), "{device:#}");
}

/// The two best candidates have one same score, and no run command is given.
fn assert_equal_and_without_command(device: &Value) {
    let ranked = ranking(device);
    assert_eq!(ranked[0].1, ranked[1].1, "{device:#}");
    assert!(device["run_command"].is_null(), "{device:#}");
}

#[test]
fn a_firmware_ranked_above_its_device_gets_the_run_command() {
    let device = gadget_found(&[
        gadget("gadget", &[BY_USB], ""),
        gadget("gadget.two", &[BY_USB, BY_REPLY], ""),
    ]);
    assert_commands_the_first(&device, "acme/gadget.two");
}

#[test]
fn a_device_ranked_above_all_its_firmwares_gets_the_run_command() {
    let device = gadget_found(&[
        gadget("gadget", &[BY_USB, BY_REPLY], ""),
        gadget("gadget.one", &[BY_USB], ""),
        gadget("gadget.two", &[BY_USB], ""),
    ]);
    assert_commands_the_first(&device, "acme/gadget");
}

#[test]
fn a_firmware_built_on_its_device_by_midi_of_alone_and_ranked_above_it_gets_the_run_command() {
    let device = gadget_found(&[
        gadget("gadget", &[BY_USB], ""),
        gadget("other", &[BY_USB, BY_REPLY], r#","midi_of":"acme/gadget""#),
    ]);
    assert_commands_the_first(&device, "acme/other");
}

#[test]
fn a_firmware_built_on_its_device_through_other_cards_gets_the_run_command() {
    let device = gadget_found(&[
        gadget("gadget", &[BY_USB], ""),
        gadget("middle", &[BY_USB], r#","midi_of":"acme/gadget""#),
        gadget("last", &[BY_USB, BY_REPLY], r#","midi_of":"acme/middle""#),
    ]);
    assert_commands_the_first(&device, "acme/last");
}

#[test]
fn the_better_ranked_of_two_firmwares_gets_the_run_command_when_their_device_is_no_candidate() {
    let device = gadget_found(&[
        gadget("gadget", &[], ""),
        gadget("gadget.one", &[BY_USB], ""),
        gadget("gadget.two", &[BY_REPLY], ""),
    ]);
    assert!(
        ranking(&device).iter().all(|c| c.0 != "acme/gadget"),
        "{device:#}"
    );
    assert_commands_the_first(&device, "acme/gadget.two");
}

#[test]
fn a_device_and_its_firmware_of_one_score_get_no_run_command() {
    let device = gadget_found(&[
        gadget("gadget", &[BY_USB], ""),
        gadget("gadget.one", &[BY_USB], ""),
    ]);
    assert_equal_and_without_command(&device);
}

#[test]
fn the_order_of_the_sources_does_not_part_two_cards_of_one_device_with_one_score() {
    let from = |id: &str, tier: &str| {
        let (path, text) = gadget(id, &[BY_USB], "");
        let mut card: Value = serde_json::from_str(&text).unwrap();
        card["sources"] =
            serde_json::json!([{ "type": tier, "attribution": "test", "license": "CC0-1.0" }]);
        (path, card.to_string())
    };
    let device = gadget_found(&[
        gadget("gadget", &[], ""),
        from("gadget.one", "vendor-doc"),
        from("gadget.two", "contributed"),
    ]);
    assert_equal_and_without_command(&device);
}

#[test]
fn two_firmwares_answering_alike_above_their_device_get_no_run_command() {
    let device = gadget_found(&[
        gadget("gadget", &[BY_USB], ""),
        gadget("gadget.one", &[BY_USB, BY_REPLY], ""),
        gadget("gadget.two", &[BY_USB, BY_REPLY], ""),
    ]);
    assert_eq!(device["candidates"][0]["state"], "tied", "{device:#}");
    assert!(device["run_command"].is_null(), "{device:#}");
}

#[test]
fn two_different_devices_get_no_run_command_even_with_a_firmware_of_the_first_above_them() {
    for more in ["", r#","midi_of":"acme/widget""#] {
        // With `midi_of`, the card named after the gadget is built on the widget.
        let device = gadget_found(&[
            gadget("gadget", &[BY_USB], ""),
            gadget("gadget.two", &[BY_USB, BY_REPLY], more),
            gadget("widget", &[BY_USB], ""),
        ]);
        assert_eq!(ranking(&device)[0].0, "acme/gadget.two", "{device:#}");
        assert!(device["run_command"].is_null(), "{device:#}");
    }
}
