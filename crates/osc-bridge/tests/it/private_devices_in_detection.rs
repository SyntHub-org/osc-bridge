//! A device of the person's `private` list stays private when the person looks for what is plugged
//! in: a linked detection, `detect_hardware` in both its modes and the voice `detect` shares with it
//! (`synthub::mcp::detect_answers`), sends the service nothing of a device the list covers, or
//! whose device is in doubt, and says so in its result. The service is a local fake.

use crate::common::{device05, files, temp, tool_call, ConfigHome, FakeHardware, FakeSynthHub};
use osc_bridge::detect::{replay, Probed};
use osc_bridge::mcp::{detect_tool, format_detection, hex_bytes, DeviceIndex, McpOptions};
use osc_bridge::synthub::catalogue::tier_rank;
use osc_bridge::synthub::mcp::detect_answers;
use osc_bridge::synthub::online::Settings;
use serde_json::{json, Value};
use std::path::Path;

const fn identity_of(maker: u8) -> [u8; 17] {
    [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x21, maker, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0xF7]
}

/// The identity replies of the Box and of the Clav, each declared by its driver.
const BOX_REPLY: [u8; 17] = identity_of(9);
const CLAV_REPLY: [u8; 17] = identity_of(10);
/// A reply no cached driver declares.
const UNKNOWN_REPLY: [u8; 17] = identity_of(99);
const BOX_IDENTITY: &str = r#","identity":{"reply":[240,126,0,6,2,0,33,9,1,0,1,0]}"#;
const CLAV_IDENTITY: &str = r#","identity":{"reply":[240,126,0,6,2,0,33,10,1,0,1,0]}"#;
const PAD_IDENTITY: &str = r#","identity":{"usb":[{"vendor_id":4660,"product_id":22136}]}"#;
const ASKS_IDENTITY: &str = r#","identity":{"request":[240,125,70,76,1,247],"reply":[240,125,70,76,2]}"#;
const ASKS_REQUEST: [u8; 6] = [0xF0, 0x7D, 0x46, 0x4C, 0x01, 0xF7];
const ASKS_REPLY: [u8; 6] = [0xF0, 0x7D, 0x46, 0x4C, 0x02, 0xF7];
/// The Big Box, whose catalogue id carries underscores.
const BIG_REPLY: [u8; 17] = identity_of(11);
const BIG_IDENTITY: &str = r#","identity":{"reply":[240,126,0,6,2,0,33,11,1,0,1,0]}"#;
const BIG: &str = "Big:Big MIDI 1 44:0";

const BOX: &str = "Box:Box MIDI 1 24:0";
const BOX_SECOND: &str = "Box:Box MIDI 2 24:1";
const CLAV: &str = "Clav:Clav MIDI 1 28:0";
const MYSTERY: &str = "Mystery:Mystery MIDI 1 32:0";
const PAD: &str = "Pad:Pad MIDI 1 36:0";
const ASKS: &str = "Asks:Asks MIDI 1 40:0";

/// The USB ids of the Box's and of the Pad's cards, as the system lists them.
const CARDS: &str = " 1 [Box            ]: USB-Audio - Box\n                      Acme Box at usb-0000:00:14.0-1, full speed\n 2 [Pad            ]: USB-Audio - Pad\n                      Other Pad at usb-0000:00:14.0-2, full speed\n";
const USBIDS: [(u32, &str); 2] = [(1, "1a2b:3c4d\n"), (2, "1234:5678\n")];

/// The drivers cached on the machine.
fn cache() -> tempfile::TempDir {
    let root = temp("detect-private");
    for (id, name, prefix, body) in [("acme/box", "Box", "/bx", BOX_IDENTITY), ("acme/clav", "Clav", "/clav", CLAV_IDENTITY),
                                     ("other/pad", "Pad", "/pad", PAD_IDENTITY), ("other/asks", "Asks", "/asks", ASKS_IDENTITY),
                                     ("acme/big_box", "Big Box", "/bigbx", BIG_IDENTITY)] {
        files(root.path(), &[(&format!("{id}.json"), &device05(name, prefix, body))]);
    }
    root
}

fn index(cache: &tempfile::TempDir) -> DeviceIndex {
    DeviceIndex::build(cache.path(), tier_rank)
}

/// The devices on these ports, each with an input of its name; the Box, the Clav and the unknown
/// Mystery answer the identity request.
fn plugged(ports: &[&str]) -> FakeHardware {
    let mut hardware = FakeHardware::none().with_asound(CARDS, &USBIDS, "");
    for &port in ports {
        let reply: Option<&[u8]> = match port {
            BOX => Some(&BOX_REPLY),
            CLAV => Some(&CLAV_REPLY),
            BIG => Some(&BIG_REPLY),
            MYSTERY => Some(&UNKNOWN_REPLY),
            _ => None,
        };
        hardware = match reply {
            Some(reply) => hardware.with_device(port, reply),
            None => {
                hardware.ports.push(port.to_string());
                hardware.inputs.push(port.to_string());
                hardware
            }
        };
    }
    hardware
}

fn list(private: &[&str]) -> Vec<String> {
    private.iter().map(|p| p.to_string()).collect()
}

/// One call of `detect_hardware` on a linked copy whose list is `private`.
struct Linked {
    reply: Value,
    /// Method, URL and body of every request the service received.
    requests: Vec<(String, String, String)>,
}

impl Linked {
    fn detect(private: &[&str], hardware: &FakeHardware, args: Value) -> Self {
        Self::detect_probed_by(Vec::new(), private, hardware, args)
    }

    fn detect_probed_by(probes: Vec<Value>, private: &[&str], hardware: &FakeHardware, args: Value) -> Self {
        let (home, cache) = (ConfigHome::new(), cache());
        let server = FakeSynthHub::start(Path::new("/nonexistent"), None);
        *server.matching.lock().unwrap() = Some(probes);
        let private = list(private);
        Settings { private: private.clone(), ..Settings::default() }.save(&home.settings()).unwrap();
        let options = McpOptions { devices_dir: None, default_target: "127.0.0.1:9000".parse().unwrap(),
            tier_order: tier_rank, detect_mode: Some(osc_bridge::synthub::learn::detect_offline) };
        let input = format!("{}\n", tool_call(1, "detect_hardware", args));
        let mut out = Vec::new();
        osc_bridge::synthub::mcp::serve_with_midi(options, &server.base, Some(cache.path().to_path_buf()), &private,
            input.as_bytes(), &mut out, &hardware.opener()).unwrap();
        let reply: Value = serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
        assert!(reply["error"].is_null() && reply["result"]["isError"] != true, "{reply}");
        let requests = server.received.lock().unwrap().clone();
        Self { reply, requests }
    }

    fn posts(&self, url: &str) -> Vec<Value> {
        self.requests.iter().filter(|(m, u, _)| m == "POST" && u == url)
            .map(|(_, _, body)| serde_json::from_str(body).unwrap()).collect()
    }

    /// The names of the ports asked of `POST /v1/detect`.
    fn asked(&self) -> Vec<String> {
        self.posts("/v1/detect").iter().flat_map(|b| b["ports"].as_array().unwrap().clone())
            .map(|p| p["port"].as_str().unwrap().to_string()).collect()
    }

    fn assert_nothing_of_the_box(&self) {
        let reply = hex_bytes(&BOX_REPLY);
        for (method, url, body) in &self.requests {
            for of_box in ["Box MIDI", reply.as_str(), "6699", "15437"] {
                assert!(!url.contains(of_box) && !body.contains(of_box), "{of_box} in {method} {url} {body}");
            }
        }
    }

    fn devices(&self) -> &Vec<Value> {
        self.reply["result"]["structuredContent"]["devices"].as_array().unwrap()
    }

    fn device(&self, port: &str) -> &Value {
        self.devices().iter().find(|d| d["port"] == port).unwrap_or_else(|| panic!("{port} in {}", self.reply))
    }

    /// Why the device of `port` was kept, as its element says it.
    fn kept(&self, port: &str) -> &str {
        let device = self.device(port);
        let said = device["kept_private"].as_str().unwrap_or_else(|| panic!("no kept_private: {device}"));
        assert!(said.contains("not sent"), "{said}");
        said
    }

    fn assert_shared(&self, port: &str) {
        assert!(self.asked().iter().any(|p| p == port), "{port} not asked: {:?}", self.asked());
        assert!(self.device(port).get("kept_private").is_none(), "{}", self.device(port));
    }
}

fn candidate_ids(device: &Value) -> Vec<&str> {
    device["candidates"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect()
}

// ---- detect_hardware ------------------------------------------------------------------------

#[test]
fn nothing_of_a_listed_device_is_in_any_request_of_a_linked_detection() {
    for entry in ["acme/box", "bx", "/bx", "box", "acme/*"] {
        let run = Linked::detect(&[entry], &plugged(&[BOX, CLAV]), json!({}));
        run.assert_nothing_of_the_box();
        if entry != "acme/*" {
            assert_eq!(run.asked(), [CLAV], "listed as {entry}");
        }
    }
}

#[test]
fn a_hyphenated_entry_keeps_the_port_of_the_cached_driver_written_with_underscores() {
    let run = Linked::detect(&["acme/big-box"], &plugged(&[BIG, CLAV]), json!({}));
    assert_eq!(run.asked(), [CLAV], "{:?}", run.requests);
    assert!(run.kept(BIG).contains("private list"), "{}", run.reply);
    run.assert_shared(CLAV);
}

#[test]
fn every_port_of_a_listed_device_is_kept_from_the_service() {
    let mut hardware = plugged(&[BOX, CLAV]);
    hardware.ports.push(BOX_SECOND.to_string());
    hardware.inputs.push(BOX_SECOND.to_string());
    let run = Linked::detect(&["acme/box"], &hardware, json!({}));
    run.assert_nothing_of_the_box();
    assert_eq!(run.asked(), [CLAV]);
    run.kept(BOX);
}

#[test]
fn a_port_whose_device_is_not_recognised_is_not_sent_when_the_list_is_not_empty() {
    let run = Linked::detect(&["other/pad"], &plugged(&[MYSTERY, CLAV]), json!({}));
    assert_eq!(run.asked(), [CLAV]);
    run.assert_shared(CLAV);
}

#[test]
fn an_entry_with_no_cached_driver_leaves_no_detection_request_at_all() {
    let run = Linked::detect(&["zeta/unknown"], &plugged(&[BOX, CLAV, MYSTERY]), json!({}));
    assert!(run.posts("/v1/detect").is_empty(), "{:?}", run.requests);
    for port in [BOX, CLAV, MYSTERY] {
        let why = run.kept(port);
        assert!(why.contains("zeta/unknown"), "the entry is named: {why}");
    }
}

#[test]
fn without_a_private_list_every_port_is_sent_and_recognised_by_the_service() {
    let run = Linked::detect(&[], &plugged(&[BOX, MYSTERY]), json!({}));
    for port in [BOX, MYSTERY] {
        run.assert_shared(port);
        assert_eq!(candidate_ids(run.device(port)), ["service/said"], "{}", run.reply);
    }
}

#[test]
fn a_kept_device_stays_in_the_result_as_the_cached_drivers_alone_recognise_it() {
    let ports = [BOX, CLAV, MYSTERY];
    let run = Linked::detect(&["acme/box"], &plugged(&ports), json!({}));
    let cache = cache();
    let options = McpOptions { devices_dir: None, default_target: "127.0.0.1:9000".parse().unwrap(),
        tier_order: tier_rank, detect_mode: None };
    let offline = detect_tool(&json!({}), &index(&cache), &options, None, &|_| Ok(Vec::new()), &plugged(&ports).opener()).unwrap();
    let offline = offline["structuredContent"]["devices"].as_array().unwrap();
    assert_eq!(run.devices().len(), 3, "{}", run.reply);
    for port in [BOX, MYSTERY] {
        run.kept(port);
        let mine = run.device(port);
        let cached = offline.iter().find(|d| d["port"] == port).unwrap();
        assert_eq!(candidate_ids(mine), candidate_ids(cached), "{port}");
        assert_eq!(mine["run_command"], cached["run_command"], "{port}");
        let proofs = |d: &Value| d["candidates"].as_array().unwrap().iter().map(|c| c["proofs"].clone()).collect::<Vec<_>>();
        assert_eq!(proofs(mine), proofs(cached), "{port}");
    }
    assert_eq!(candidate_ids(run.device(BOX)), ["acme/box"]);
    assert_eq!(candidate_ids(run.device(CLAV)), ["service/said"], "the shared port is recognised by the service");
    run.assert_shared(CLAV);
}

#[test]
fn a_kept_device_says_whether_the_list_covers_it_or_it_is_not_recognised_and_how_to_lift_the_doubt() {
    let run = Linked::detect(&["acme/box"], &plugged(&[BOX, MYSTERY]), json!({}));
    let listed = run.kept(BOX);
    assert!(listed.contains("private list") && !listed.contains("not recognised"), "{listed}");
    let doubt = run.kept(MYSTERY);
    for part in ["not recognised", "osc-bridge inspect", "osc-bridge privacy --public"] {
        assert!(doubt.contains(part), "{part}: {doubt}");
    }
    assert!(doubt.contains("unplug") || doubt.contains("disconnect"), "the private devices unplugged first: {doubt}");
}

#[test]
fn a_device_kept_for_an_uncached_entry_says_how_to_lift_the_doubt_for_that_entry() {
    let run = Linked::detect(&["zeta/unknown"], &plugged(&[CLAV]), json!({}));
    let why = run.kept(CLAV);
    for part in ["zeta/unknown", "osc-bridge inspect", "osc-bridge privacy --public"] {
        assert!(why.contains(part), "{part}: {why}");
    }
    assert!(why.contains("unplug") || why.contains("disconnect"), "{why}");
}

#[test]
fn the_text_of_the_detect_command_says_that_a_kept_device_was_not_sent() {
    let run = Linked::detect(&["acme/box"], &plugged(&[BOX, CLAV]), json!({}));
    let said = run.kept(BOX).to_string();
    assert!(format_detection(run.devices(), true).contains(&said), "{}", format_detection(run.devices(), true));
    assert!(!format_detection(std::slice::from_ref(run.device(CLAV)), true).contains("not sent"));
}

#[test]
fn a_private_list_sends_the_devices_no_more_messages_than_no_list() {
    for args in [json!({}), json!({ "learn": true, "listen_ms": 1000 })] {
        let sent = |private: &[&str]| {
            let hardware = plugged(&[BOX, CLAV, MYSTERY]);
            Linked::detect(private, &hardware, args.clone());
            // The learn mode asks its devices at the same time: their order says nothing.
            let mut sent = hardware.sent_messages();
            sent.sort();
            sent
        };
        assert_eq!(sent(&["acme/box"]), sent(&[]), "{args}");
    }
}

#[test]
fn a_proof_from_a_request_the_person_consented_to_recognises_the_device_of_a_port() {
    let probes = || vec![json!({ "request_hex": hex_bytes(&ASKS_REQUEST) })];
    let hardware = || {
        let mut h = plugged(&[ASKS]);
        h = h.with_answer(ASKS, ASKS, &ASKS_REQUEST, &ASKS_REPLY);
        h
    };
    let consented = Linked::detect_probed_by(probes(), &["other/pad"], &hardware(), json!({ "consent_ports": ["Asks"] }));
    consented.assert_shared(ASKS);
    let listed = Linked::detect_probed_by(probes(), &["other/asks"], &hardware(), json!({ "consent_ports": ["Asks"] }));
    assert!(listed.asked().is_empty(), "{:?}", listed.requests);
    assert!(listed.kept(ASKS).contains("private list"));
    assert_eq!(candidate_ids(listed.device(ASKS)), ["other/asks"]);
    let held = Linked::detect_probed_by(probes(), &["other/pad"], &hardware(), json!({}));
    assert!(held.asked().is_empty(), "{:?}", held.requests);
    held.kept(ASKS);
}

#[test]
fn without_a_probe_only_a_port_its_usb_ids_recognise_is_sent() {
    let run = Linked::detect(&["acme/clav"], &plugged(&[BOX, PAD]), json!({ "probe": false }));
    assert_eq!(run.asked(), [PAD]);
    run.kept(BOX);
    run.assert_shared(PAD);
}

// ---- the voice the detect command shares ----------------------------------------------------

/// The ports observed with their identity replies, in the order given.
fn found(ports: &[&str]) -> Vec<Probed> {
    let mut hardware = plugged(ports);
    let capture = osc_bridge::detect::observe(&hardware.opener(), true, std::time::Duration::from_millis(100), &[], &[]).unwrap();
    hardware.sent.lock().unwrap().clear();
    hardware.answers.clear();
    replay(&capture)
}

/// The answers of `detect_answers` and the ports it asked.
fn answered(private: &[&str], found: &[Probed]) -> (Vec<Value>, Vec<Vec<String>>) {
    let (dir, cache) = (temp("detect-answers"), cache());
    let server = FakeSynthHub::start(Path::new("/nonexistent"), None);
    *server.matching.lock().unwrap() = Some(Vec::new());
    let client = crate::common::online_in(&server.base, dir.path());
    let answers = detect_answers(&client, found, &list(private), &index(&cache)).unwrap();
    let asked = server.received.lock().unwrap().iter().filter(|(m, u, _)| m == "POST" && u == "/v1/detect")
        .map(|(_, _, body)| serde_json::from_str::<Value>(body).unwrap()["ports"].as_array().unwrap().iter()
            .map(|p| p["port"].as_str().unwrap().to_string()).collect())
        .collect();
    (answers, asked)
}

#[test]
fn the_answer_of_the_service_for_each_shared_port_stays_at_its_rank_beside_the_kept_ones() {
    let found = found(&[BOX, CLAV, MYSTERY, PAD]);
    let (answers, asked) = answered(&["acme/box"], &found);
    assert_eq!(asked.concat(), [CLAV, PAD]);
    assert_eq!(answers.len(), found.len(), "{answers:?}");
    for at in [1, 3] {
        assert_eq!(answers[at]["port"], found[at].label(), "{answers:?}");
        assert_eq!(answers[at]["devices"][0]["id"], "service/said", "{answers:?}");
    }
    for at in [0, 2] {
        assert!(answers[at]["devices"].as_array().is_none_or(Vec::is_empty), "nothing of the service for a kept port: {answers:?}");
    }
}

#[test]
fn no_detection_request_leaves_when_every_port_is_kept() {
    for private in [&["acme/box"][..], &["zeta/unknown"]] {
        let (_, asked) = answered(private, &found(&[BOX, MYSTERY]));
        assert!(asked.is_empty(), "{private:?}: {asked:?}");
    }
}

#[test]
fn without_a_private_list_every_observed_port_is_asked() {
    let (answers, asked) = answered(&[], &found(&[BOX, MYSTERY]));
    assert_eq!(asked.concat(), [BOX, MYSTERY]);
    assert_eq!(answers.len(), 2, "{answers:?}");
}

// ---- learn mode -------------------------------------------------------------------------------

fn learn(private: &[&str], ports: &[&str], share: Value) -> Linked {
    let mut args = json!({ "learn": true, "listen_ms": 1000 });
    args.as_object_mut().unwrap().extend(share.as_object().cloned().unwrap_or_default());
    Linked::detect(private, &plugged(ports), args)
}

fn sharing(run: &Linked) -> &str {
    run.reply["result"]["structuredContent"]["sharing"].as_str().unwrap_or_else(|| panic!("no sharing: {}", run.reply))
}

fn share(port: &str, vendor: &str, model: &str) -> Value {
    json!({ "share_fingerprint": port, "vendor": vendor, "model": model, "firmware": "1.0" })
}

#[test]
fn the_learn_mode_sends_nothing_of_a_listed_device_and_says_it_was_kept() {
    let run = learn(&["acme/box"], &[BOX, CLAV], json!({}));
    run.assert_nothing_of_the_box();
    assert_eq!(run.asked(), [CLAV]);
    run.assert_shared(CLAV);
    assert_eq!(run.device(CLAV)["driver"]["id"], "service/said", "{}", run.reply);
    let said = run.kept(BOX);
    assert!(said.contains("private list"), "{said}");
    assert_eq!(run.device(BOX)["driver"]["id"], "acme/box", "the cached drivers alone: {}", run.reply);
    assert!(run.reply["result"]["content"][0]["text"].as_str().unwrap().contains("not sent"), "{}", run.reply);
}

#[test]
fn the_next_step_of_a_kept_unknown_device_says_only_the_local_catalogue_was_looked_at() {
    let run = learn(&["other/pad"], &[MYSTERY], json!({}));
    assert!(run.asked().is_empty(), "{:?}", run.requests);
    let why = run.kept(MYSTERY);
    assert!(why.contains("osc-bridge inspect") && why.contains("osc-bridge privacy --public"), "{why}");
    let next = run.device(MYSTERY)["next_step"].as_str().unwrap();
    assert!(next.to_lowercase().contains("only the local catalogue"), "{next}");
    assert!(!next.contains("SyntHub knows"), "{next}");
}

#[test]
fn the_fingerprint_of_a_listed_device_is_not_shared_whatever_name_is_declared() {
    for (vendor, model) in [("Mystery", "Synth"), ("Acme", "Box")] {
        let run = learn(&["acme/box"], &[BOX], share("Box", vendor, model));
        assert!(run.posts("/v1/fingerprints").is_empty(), "declared {vendor} {model}: {:?}", run.requests);
        assert!(sharing(&run).contains("private"), "{}", sharing(&run));
    }
}

#[test]
fn naming_an_unrecognised_device_outside_the_list_sends_its_fingerprint_and_nothing_else_of_its_port() {
    for private in ["other/pad", "zeta/unknown"] {
        let run = learn(&[private], &[MYSTERY], share("Mystery", "Mystery", "Synth"));
        assert_eq!(run.posts("/v1/fingerprints").len(), 1, "{private}: {}", run.reply);
        assert!(run.posts("/v1/detect").is_empty(), "{private}: {:?}", run.requests);
        assert!(sharing(&run).contains("was sent"), "{}", sharing(&run));
    }
}

#[test]
fn a_maker_and_model_written_with_spaces_are_covered_by_an_entry_written_with_underscores() {
    let run = learn(&["novation/bass_station_ii"], &[MYSTERY], share("Mystery", "Novation", "Bass Station II"));
    assert!(run.posts("/v1/fingerprints").is_empty(), "{:?}", run.requests);
    assert!(sharing(&run).contains("private"), "{}", sharing(&run));
}

#[test]
fn a_maker_and_model_written_with_spaces_are_covered_by_the_osc_prefix_of_their_cached_driver() {
    // The prefix of the cached Big Box is not spelled by its name.
    let run = learn(&["bigbx"], &[MYSTERY], share("Mystery", "Acme", "Big Box"));
    assert!(run.posts("/v1/fingerprints").is_empty(), "{:?}", run.requests);
    assert!(sharing(&run).contains("private"), "{}", sharing(&run));
}

#[test]
fn naming_an_unrecognised_device_as_one_the_list_covers_sends_nothing() {
    for (private, vendor, model) in [("other/pad", "Other", "Pad"), ("zeta/unknown", "Zeta", "Unknown")] {
        let run = learn(&[private], &[MYSTERY], share("Mystery", vendor, model));
        assert!(run.posts("/v1/fingerprints").is_empty() && run.posts("/v1/detect").is_empty(), "{:?}", run.requests);
        assert!(sharing(&run).contains("private"), "{}", sharing(&run));
    }
}
