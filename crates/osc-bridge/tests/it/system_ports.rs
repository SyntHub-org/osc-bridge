//! A port of the system (a global client of the ALSA kernel, or a port the capture marks because the
//! system says it is its own) receives nothing, is in no request to the service and is said as what
//! it is; the printed text of a detection says what can be done next, and the held back requests once.

use crate::common::dialogue::{detected, linked_call, next, per_port, DialogueService};
use crate::common::port_system::FakePorts;
use crate::common::{device05, files, temp, FakeHardware};
use osc_bridge::capture::{Asound, Capture, FORMAT_VERSION};
use osc_bridge::mcp::{
    detect_capture, detect_capture_held, detect_hardware, format_detection, DeviceIndex, McpOptions,
};
use osc_bridge::midi_port::{Hardware, Midi};
use osc_bridge::recognition::{Probe, IDENTITY_REQUEST};
use osc_bridge::synthub::catalogue::tier_rank;
use osc_bridge::synthub::learn::{learn_all, learn_units, units};
use serde_json::{json, Value};
use std::time::Duration;

/// A global client of the kernel, whatever it is called.
const SYSTEM: &str = "Midi Through:Midi Through Port-0 14:0";
/// The client of a sound card.
const THING: &str = "Thing:Thing MIDI 1 24:0";
const CLIENTS: &str = "Client info\n  cur  clients : 2\nClient  14 : \"Midi Through\" [Kernel]\nClient  24 : \"Thing\" [Kernel]\n";

const MAKER: [u8; 3] = [0xF0, 0x11, 0xF7];

fn probes() -> Vec<Probe> {
    vec![Probe {
        request: MAKER.to_vec(),
        ports: vec![],
        usb: vec![],
        match_ports: vec![],
    }]
}

fn capture(ports: &[&str], clients: &str, marked: &[&str]) -> Capture {
    let mut raw = json!({ "format_version": FORMAT_VERSION, "outputs": ports, "inputs": ports,
        "cards": "", "usbids": [], "clients": clients, "requests": [], "received": [] });
    if !marked.is_empty() {
        raw["system_ports"] = json!(marked);
    }
    Capture::parse(&raw.to_string()).unwrap()
}

/// Drivers whose port rule names each of `words`, so a port of that name would get a candidate.
fn drivers(words: &[&str]) -> tempfile::TempDir {
    let dir = temp("system-ports");
    for (n, word) in words.iter().enumerate() {
        let identity = format!(r#","identity":{{"ports":[{{"match":"{word}"}}]}}"#);
        files(
            dir.path(),
            &[(
                &format!("acme/dev{n}.json"),
                &device05(word, &format!("/d{n}"), &identity),
            )],
        );
    }
    dir
}

fn replayed(capture: &Capture) -> Vec<Value> {
    detect_capture_held(
        drivers(&["Midi Through", "Thing", "IAC"]).path(),
        capture,
        &probes(),
        &[],
        tier_rank,
    )
    .unwrap()
}

fn of<'a>(devices: &'a [Value], port: &str) -> &'a Value {
    devices
        .iter()
        .find(|d| d["port"] == port)
        .unwrap_or_else(|| panic!("{port} in {devices:?}"))
}

fn assert_system(device: &Value) {
    assert_eq!(device["system_port"], true, "{device}");
    assert!(
        device["candidates"].as_array().is_some_and(Vec::is_empty),
        "{device}"
    );
    assert!(device["run_command"].is_null(), "{device}");
    assert!(
        device["held_back"].as_array().is_none_or(Vec::is_empty),
        "{device}"
    );
    assert!(device.get("unlisted").is_none(), "{device}");
}

// ---- which port is one of the system ----

#[test]
fn a_global_client_of_the_kernel_stays_in_the_result_as_a_system_port_and_no_device() {
    let other = "Anything:Anything Port 15:0";
    let clients = format!("{CLIENTS}Client  15 : \"Anything\" [Kernel]\n");
    let devices = replayed(&capture(&[SYSTEM, other, THING], &clients, &[]));
    assert_eq!(devices.len(), 3, "{devices:?}");
    assert_system(of(&devices, SYSTEM));
    assert_system(of(&devices, other));
    let thing = of(&devices, THING);
    assert!(
        thing.get("system_port").is_none(),
        "absent from the other ports: {thing}"
    );
    assert!(
        thing["held_back"].as_array().is_some_and(|h| !h.is_empty()),
        "{thing}"
    );
}

#[test]
fn a_card_of_the_kernel_or_a_program_is_no_system_port_whatever_its_name() {
    for (port, clients) in [
        (
            "Midi Through:Midi Through Port-0 16:0",
            "Client  16 : \"Midi Through\" [Kernel]\n",
        ),
        (
            "IAC Driver:IAC Driver Bus 1 24:0",
            "Client  24 : \"IAC Driver\" [Kernel]\n",
        ),
        (
            "Midi Through:Midi Through Port-0 128:0",
            "Client 128 : \"Midi Through\" [User]\n",
        ),
        (
            "Midi Through:Midi Through Port-0 14:0",
            "Client  14 : \"Midi Through\" [User]\n",
        ),
        ("Midi Through:Midi Through Port-0 14:0", ""),
        ("IAC Driver Bus 1", ""),
    ] {
        let devices = replayed(&capture(&[port], clients, &[]));
        assert!(
            devices[0].get("system_port").is_none(),
            "{port} {clients}: {devices:?}"
        );
    }
}

#[test]
fn a_port_the_capture_marks_is_a_system_port_whatever_its_name() {
    let renamed = "Bus de la maison";
    let synth = "Microsoft GS Wavetable Synth";
    let unmarked = "IAC Driver Bus 1";
    let devices = replayed(&capture(&[renamed, synth, unmarked], "", &[renamed, synth]));
    assert_system(of(&devices, renamed));
    assert_system(of(&devices, synth));
    assert!(
        of(&devices, unmarked).get("system_port").is_none(),
        "{devices:?}"
    );
}

#[test]
fn the_system_mark_of_a_capture_is_written_back() {
    let written = capture(&["Bus"], "", &["Bus"]).to_json();
    let raw: Value = serde_json::from_str(&written).unwrap();
    assert_eq!(raw["system_ports"], json!(["Bus"]), "{written}");
}

#[test]
fn a_capture_without_the_system_mark_is_read_and_written_without_it() {
    let old = capture(&["IAC Driver Bus 1"], "", &[]);
    assert!(!old.to_json().contains("system_ports"), "{}", old.to_json());
    assert!(replayed(&old)[0].get("system_port").is_none());
}

// ---- nothing is sent to it ----

/// The result of a detection over the machine's own port handling, and what went out.
fn detect_over_hardware(consent: &[&str]) -> (Value, Vec<(String, Vec<u8>)>) {
    let ports = FakePorts::new(&[SYSTEM, THING], &[SYSTEM, THING]);
    let asound = Asound {
        cards: String::new(),
        usbids: vec![],
        clients: CLIENTS.into(),
    };
    let open = || -> anyhow::Result<Box<dyn Midi>> {
        Ok(Box::new(Hardware::over(ports.system(), asound.clone())?))
    };
    let dir = drivers(&[]);
    let index = DeviceIndex::build(dir.path(), tier_rank);
    let consent: Vec<String> = consent.iter().map(|c| c.to_string()).collect();
    let asks = || Ok(probes());
    let report = detect_hardware(
        &index,
        Some(&asks),
        &|_| Ok(Vec::new()),
        false,
        true,
        Duration::from_millis(100),
        None,
        &consent,
        tier_rank,
        &open,
    )
    .unwrap();
    (report, ports.sent())
}

#[test]
fn a_detection_sends_nothing_on_a_system_port_even_when_the_consent_names_it() {
    for consent in [&[][..], &["Midi Through", "Thing"][..]] {
        let (report, sent) = detect_over_hardware(consent);
        assert!(
            sent.iter().all(|(port, _)| port != SYSTEM),
            "{consent:?}: {sent:?}"
        );
        assert!(
            sent.iter()
                .any(|(port, bytes)| port == THING && bytes[..] == IDENTITY_REQUEST),
            "{sent:?}"
        );
        assert_eq!(
            sent.iter()
                .any(|(port, bytes)| port == THING && bytes[..] == MAKER),
            !consent.is_empty(),
            "{sent:?}"
        );
        assert_system(of(
            report["structuredContent"]["devices"].as_array().unwrap(),
            SYSTEM,
        ));
    }
}

#[test]
fn a_consent_naming_a_system_port_is_said_without_effect_in_a_text_block() {
    let (report, _) = detect_over_hardware(&["Midi Through"]);
    let told = report["content"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .filter_map(|b| b["text"].as_str())
        .any(|t| t.contains(SYSTEM) && t.to_lowercase().contains("no effect"));
    assert!(told, "{report}");
    let (report, _) = detect_over_hardware(&["Thing"]);
    assert!(
        !report.to_string().to_lowercase().contains("no effect"),
        "{report}"
    );
}

#[test]
fn a_system_port_is_in_no_request_to_the_service() {
    let service = DialogueService::start(None, |asked, _| {
        Some((200, per_port(asked, &|_| next(&MAKER))))
    });
    let mut hardware = FakeHardware::with_ports(&[SYSTEM, THING]).with_asound("", &[], CLIENTS);
    hardware.inputs = hardware.ports.clone();
    let cache = temp("system-ports-cache");
    let reply = linked_call(
        &service.base,
        cache.path(),
        &[],
        &hardware,
        "detect_hardware",
        json!({ "consent_ports": ["Midi Through"] }),
    );
    let devices = detected(&reply);
    assert_system(of(devices, SYSTEM));
    assert!(service.asked_of(SYSTEM).is_empty(), "{:?}", service.posts());
    assert!(!service.asked_of(THING).is_empty(), "{:?}", service.posts());
    assert!(
        hardware
            .sent_messages()
            .iter()
            .all(|(port, bytes)| port != SYSTEM || bytes[..] == IDENTITY_REQUEST),
        "no maker request"
    );
}

#[test]
fn detect_hardware_publishes_the_system_port_field() {
    let dir = temp("system-ports-schema");
    let opts = McpOptions {
        devices_dir: Some(dir.path().to_path_buf()),
        default_target: "127.0.0.1:9000".parse().unwrap(),
        tier_order: tier_rank,
        detect_mode: None,
    };
    let input = format!(
        "{}\n",
        json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })
    );
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        input.as_bytes(),
        &mut out,
        &crate::common::refusing("system_ports"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    let tool = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "detect_hardware")
        .unwrap();
    let field =
        &tool["outputSchema"]["properties"]["devices"]["items"]["properties"]["system_port"];
    assert_eq!(field["type"], "boolean", "{field}");
}

// ---- the learn mode ----

#[test]
fn the_learn_mode_sends_nothing_to_a_system_port_and_gives_it_no_fingerprint() {
    let relay = "Relay:Relay Port-0 14:0";
    let mut hardware = FakeHardware::with_ports(&[relay, THING]).with_asound(
        "",
        &[],
        "Client  14 : \"Relay\" [Kernel]\n",
    );
    hardware.inputs = hardware.ports.clone();
    let learned = learn_all(&hardware.opener(), Duration::from_millis(50)).unwrap();
    assert_eq!(
        learned
            .iter()
            .map(|(u, _)| u.label().to_string())
            .collect::<Vec<_>>(),
        [THING]
    );
    assert!(
        hardware
            .sent_messages()
            .iter()
            .all(|(port, _)| port != relay),
        "{:?}",
        hardware.sent_messages()
    );
}

#[test]
fn the_learn_mode_leaves_out_a_port_the_capture_marks_whatever_its_name() {
    let devices = units(&capture(&["Bus de la maison"], "", &["Bus de la maison"]));
    let learned = learn_units(
        &crate::common::refusing("system_ports"),
        &devices,
        Duration::from_millis(50),
    )
    .unwrap();
    assert!(learned.is_empty());
}

// ---- what the printed text of a detection says ----

/// The lines of the block of `port`, up to the block of the next port.
fn block<'a>(text: &'a str, port: &str, others: &[&str]) -> &'a str {
    let at = text
        .find(&format!("{port}  (out"))
        .unwrap_or_else(|| panic!("{port} in {text}"));
    let end = others
        .iter()
        .filter_map(|o| text.find(&format!("{o}  (out")))
        .filter(|&o| o > at)
        .min();
    &text[at..end.unwrap_or(text.len())]
}

#[test]
fn a_system_port_is_printed_as_one_and_is_not_invited_to_be_learnt() {
    let text = format_detection(&replayed(&capture(&[SYSTEM], CLIENTS, &[])), true);
    assert!(text.to_lowercase().contains("system port"), "{text}");
    for no in ["unknown", "--learn", "--consent", "not consulted", "match:"] {
        assert!(!text.contains(no), "{no}: {text}");
    }
}

#[test]
fn an_unrecognised_device_of_a_detection_that_asks_no_service_is_said_not_looked_up_online() {
    let dir = drivers(&[]);
    let devices = detect_capture(dir.path(), &capture(&["Zork"], "", &[]), tier_rank).unwrap();
    let text = format_detection(&devices, false);
    assert!(
        text.contains("the online catalogue was not consulted"),
        "{text}"
    );
    assert!(text.contains("osc-bridge detect --learn"), "{text}");
    assert!(
        !text.contains("not in the catalogue yet") && !text.contains("--consent"),
        "{text}"
    );
}

#[test]
fn held_back_requests_are_said_once_at_the_end_with_the_ports_and_the_command() {
    let (one, two) = ("Zork One 20:0", "Quux Two 24:0");
    let devices = replayed(&capture(&[one, two, SYSTEM], CLIENTS, &[]));
    let text = format_detection(&devices, true);
    let command = "osc-bridge detect --consent <PORT>";
    assert_eq!(
        text.matches("osc-bridge detect --consent").count(),
        1,
        "{text}"
    );
    let at = text
        .find(command)
        .unwrap_or_else(|| panic!("{command} in {text}"));
    assert!(
        at > text.rfind("  (out ").unwrap(),
        "after the last port: {text}"
    );
    let lower = text.to_lowercase();
    assert!(
        lower.contains("universal") && lower.contains("per port"),
        "{text}"
    );
    for port in [one, two] {
        assert_eq!(
            text.matches(port).count(),
            2,
            "{port} heads its block and is listed at the end: {text}"
        );
    }
    assert_eq!(
        text.matches(SYSTEM).count(),
        1,
        "a system port is not listed: {text}"
    );
    assert!(
        devices
            .iter()
            .filter(|d| d["port"] != SYSTEM)
            .all(|d| d["held_back"].as_array().is_some_and(|h| h.len() == 1)),
        "{devices:?}"
    );
}

#[test]
fn the_final_list_of_held_back_ports_leaves_out_the_consented_port_of_the_same_device() {
    let (midi, din) = ("Mini:Mini MIDI 1 24:0", "Mini:Mini DIN 1 24:1");
    let devices = detect_capture_held(
        drivers(&[]).path(),
        &capture(&[midi, din], "", &[]),
        &probes(),
        &["MIDI 1".to_string()],
        tier_rank,
    )
    .unwrap();
    let text = format_detection(&devices, true);
    let listed = text
        .lines()
        .find(|line| line.starts_with("Requests held back"))
        .unwrap_or_else(|| panic!("a final list in {text}"));
    assert!(listed.contains(din), "{text}");
    assert!(!listed.contains(midi), "{text}");
}

#[test]
fn an_unrecognised_device_with_a_request_held_back_is_offered_consent_before_learning() {
    let (one, two) = ("Zork One 20:0", "Quux Two 24:0");
    let text = format_detection(&replayed(&capture(&[one, two], "", &[])), true);
    let under = block(&text, one, &[two]).to_lowercase();
    assert!(under.contains("not recognised yet"), "{text}");
    let consent = under
        .find("consent")
        .unwrap_or_else(|| panic!("consent under the port: {text}"));
    let learn = under
        .find("--learn")
        .unwrap_or_else(|| panic!("learning under the port: {text}"));
    assert!(consent < learn, "{text}");
}
