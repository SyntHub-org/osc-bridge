//! The text `osc-bridge detect` prints on a linked copy: an unrecognised device is said missing from
//! the catalogue only when the service concluded for every port of it without naming a device.

use super::*;
use crate::capture::{Asound, Capture};
use crate::synthub::online::Online;

const ABSENT: &str = "not in the catalogue yet";
const NOT_CONSULTED: &str = "the online catalogue was not consulted";
const PORT: &str = "Zork:Zork MIDI 1 24:0";
const SECOND: &str = "Zork:Zork MIDI 2 24:1";

#[derive(Clone)]
struct Ports {
    names: Vec<&'static str>,
    clients: &'static str,
}

impl crate::midi_port::Midi for Ports {
    fn outputs(&self) -> Vec<String> {
        self.names.iter().map(|n| n.to_string()).collect()
    }
    fn send(&mut self, _port: &str, _messages: &[Vec<u8>], _why: &str) -> Result<(), String> {
        Ok(())
    }
    fn received(&mut self, _wait: std::time::Duration) -> Vec<(String, Vec<u8>)> {
        Vec::new()
    }
    fn capture(
        &mut self,
        _probe: bool,
        _wait: std::time::Duration,
        _probes: &[crate::recognition::Probe],
        _consent: &[String],
    ) -> anyhow::Result<Capture> {
        let asound = Asound {
            clients: self.clients.into(),
            ..Asound::default()
        };
        Ok(Capture::new(self.outputs(), self.outputs(), asound))
    }
}

/// A service answering each detect request with a status and the answer `each` gives a port.
fn service(status: u16, each: fn(&str) -> Value) -> String {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let base = format!("http://{}", server.server_addr());
    std::thread::spawn(move || {
        for mut req in server.incoming_requests() {
            let mut body = String::new();
            std::io::Read::read_to_string(req.as_reader(), &mut body).unwrap();
            let asked: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
            let ports: Vec<Value> = asked["ports"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    let mut answer = each(p["port"].as_str().unwrap());
                    answer["port"] = p["port"].clone();
                    answer
                })
                .collect();
            let reply = json!({ "ports": ports, "error": "too many requests" }).to_string();
            let _ = req.respond(tiny_http::Response::from_string(reply).with_status_code(status));
        }
    });
    base
}

fn printed(
    base: &str,
    ports: Ports,
    private: &[&str],
    consent: &[&str],
    cards: &[(&str, &str, &str)],
) -> String {
    let (cache, _) = cached(cards);
    let account = tempfile::Builder::new()
        .prefix("osc-bridge-printed-")
        .tempdir()
        .unwrap();
    std::fs::write(
        account.path().join("user"),
        "0123456789abcdef0123456789abcdef\n",
    )
    .unwrap();
    let client = Online::keeping_account_in(base, Some(account.path().join("user")));
    let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
    let consent: Vec<String> = consent.iter().map(|p| p.to_string()).collect();
    let open =
        move || -> anyhow::Result<Box<dyn crate::midi_port::Midi>> { Ok(Box::new(ports.clone())) };
    detection_text(
        &open,
        &client,
        cache.path(),
        &private,
        true,
        None,
        &consent,
        neutral,
    )
    .unwrap()
}

fn zork(names: &[&'static str]) -> Ports {
    Ports {
        names: names.to_vec(),
        clients: "",
    }
}

fn nothing(_: &str) -> Value {
    json!({ "devices": [] })
}

fn asks(_: &str) -> Value {
    json!({ "next": { "request_hex": "F0 11 F7" } })
}

#[test]
fn a_device_the_service_concludes_on_without_naming_it_is_said_missing_from_the_catalogue() {
    let text = printed(
        &service(200, nothing),
        zork(&[PORT]),
        &[],
        &[],
        &[("acme/zork", "Zork", "/zork")],
    );
    let line = text
        .lines()
        .find(|l| l.contains(ABSENT))
        .unwrap_or_else(|| panic!("{text}"));
    assert!(line.contains(PORT), "named by its port: {text}");
    assert!(
        text.contains("osc-bridge detect --learn") && text.contains("--share-fingerprint"),
        "{text}"
    );
    assert!(
        !text.contains(NOT_CONSULTED) && !text.contains("match:"),
        "no device of a near name: {text}"
    );
}

#[test]
fn a_port_the_service_did_not_answer_for_is_said_not_looked_up_online() {
    let private: &[&str] = &["zeta/unknown"];
    for (case, base, private) in [
        ("offline service", "http://127.0.0.1:9".to_string(), &[][..]),
        ("429", service(429, nothing), &[][..]),
        ("kept private", service(200, nothing), private),
    ] {
        let text = printed(&base, zork(&[PORT]), private, &[], &[]);
        assert!(text.contains(NOT_CONSULTED), "{case}: {text}");
        assert!(!text.contains(ABSENT), "{case}: {text}");
        assert!(text.contains("--learn"), "{case}: {text}");
        if !private.is_empty() {
            assert!(!text.contains("--share-fingerprint"), "{case}: {text}");
        }
    }
}

#[test]
fn a_device_whose_next_request_is_held_back_is_not_said_missing_from_the_catalogue() {
    for (case, ports, each) in [
        ("one port", zork(&[PORT]), asks as fn(&str) -> Value),
        (
            "one of two ports",
            zork(&[PORT, SECOND]),
            (|p: &str| if p == SECOND { asks(p) } else { nothing(p) }) as fn(&str) -> Value,
        ),
    ] {
        let text = printed(&service(200, each), ports, &[], &[], &[]);
        assert!(!text.contains(ABSENT), "{case}: {text}");
        assert!(text.contains("not recognised yet"), "{case}: {text}");
        assert_eq!(
            text.matches("osc-bridge detect --consent <PORT>").count(),
            1,
            "{case}: {text}"
        );
    }
}

#[test]
fn a_program_port_whose_candidates_are_set_aside_is_not_said_missing_and_keeps_the_learn_proposal()
{
    let program = Ports {
        names: vec!["FLUID Synth:FLUID Synth input 128:0"],
        clients: "Client 128 : \"FLUID Synth\" [User]\n",
    };
    let text = printed(
        &service(
            200,
            |_| json!({ "devices": [{ "id": "polyend/synth", "name": "Synth", "proofs": [{ "nature": "weak", "kind": "name" }] }] }),
        ),
        program,
        &[],
        &[],
        &[],
    );
    assert!(!text.contains(ABSENT) && text.contains("--learn"), "{text}");
}

#[test]
fn a_device_the_service_names_without_a_card_is_not_said_missing_from_the_catalogue() {
    let text = printed(
        &service(
            200,
            |_| json!({ "devices": [], "unlisted": [{ "vendor": "Behringer", "model": "BCR32" }] }),
        ),
        zork(&[PORT]),
        &[],
        &[],
        &[],
    );
    assert!(text.contains("BCR32") && !text.contains(ABSENT), "{text}");
}

#[test]
fn the_printed_text_says_a_consent_on_a_system_port_has_no_effect() {
    let system = "Midi Through:Midi Through Port-0 14:0";
    let ports = Ports {
        names: vec![system],
        clients: "Client  14 : \"Midi Through\" [Kernel]\n",
    };
    let text = printed(&service(200, nothing), ports, &[], &["Midi Through"], &[]);
    assert!(
        text.lines()
            .any(|l| l.contains(system) && l.to_lowercase().contains("no effect")),
        "{text}"
    );
    assert!(!text.contains(ABSENT), "{text}");
}
