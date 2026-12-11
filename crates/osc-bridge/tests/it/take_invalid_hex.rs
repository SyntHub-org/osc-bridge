//! A hex string the server's librarian sends back that is not valid is an error that reaches the
//! caller of `take::find` / `take::take`: nothing is sent to the port from it, no sound is
//! kept from it.

use osc_bridge::midi_port::Midi;
use osc_bridge::synthub::take::{find, take, Found};
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Default)]
struct Port { sent: Vec<Vec<u8>>, waiting: Vec<(String, Vec<u8>)> }

impl Midi for Port {
    fn outputs(&self) -> Vec<String> { vec!["Acme".into()] }
    fn send(&mut self, _port: &str, messages: &[Vec<u8>], _why: &str) -> Result<(), String> {
        self.sent.extend(messages.iter().cloned());
        Ok(())
    }
    fn received(&mut self, _wait: Duration) -> Vec<(String, Vec<u8>)> { std::mem::take(&mut self.waiting) }
}

fn found() -> Found {
    Found { synth: "acme".into(), name: "Acme".into(), channel: 0, port: "Acme".into(), devices: vec![], firmware: None }
}

#[test]
fn a_request_that_is_not_valid_hex_is_an_error_and_nothing_is_sent() {
    for bad in ["F0 4G F7", "F0 43 80 F7", "F0 é F7"] {
        let ask = move |_: &str, _: &Value| Ok(json!({ "request": bad }));
        let mut port = Port::default();
        let r = take(&mut port, &ask, &found(), None, Duration::from_millis(50));
        assert!(r.is_err(), "{bad}");
        assert!(port.sent.is_empty(), "{bad}: {:?}", port.sent);
    }
}

#[test]
fn a_valid_request_is_sent_as_written() {
    let ask = |_: &str, _: &Value| Ok(json!({ "request": "F0 43 20 7F F7" }));
    let mut port = Port::default();
    let _ = take(&mut port, &ask, &found(), None, Duration::from_millis(50));
    assert_eq!(port.sent, vec![vec![0xF0, 0x43, 0x20, 0x7F, 0xF7]]);
}

#[test]
fn an_answer_or_a_kept_sound_that_is_not_valid_hex_is_an_error_and_nothing_is_kept() {
    for field in ["answer", "keep"] {
        let ask = move |op: &str, _: &Value| Ok(match op {
            "request" => json!({ "request": "F0 43 20 7F F7" }),
            _ => json!({ "part": true, "complete": true, "name": "x", field: "F0 4G F7" }),
        });
        let mut port = Port::default();
        port.waiting.push(("Acme".into(), vec![0xF0, 0x43, 0x01, 0xF7]));
        let r = take(&mut port, &ask, &found(), None, Duration::from_millis(500));
        assert!(r.is_err(), "{field}: {r:?}");
        assert_eq!(port.sent, vec![vec![0xF0, 0x43, 0x20, 0x7F, 0xF7]], "{field}: only the request went");
    }
}

#[test]
fn a_detect_message_that_is_not_valid_hex_is_an_error_and_nothing_is_sent() {
    let lib = json!({ "synths": [{ "name": "Acme X1", "detect": ["F0 43 4G F7"], "detect_wait_ms": 1 }] });
    let ask = |_: &str, _: &Value| Ok(json!({ "found": [] }));
    let mut port = Port::default();
    let r = find(&mut port, &lib, &ask, Some("Acme"));
    assert!(r.is_err(), "{r:?}");
    assert!(port.sent.is_empty(), "{:?}", port.sent);
}
