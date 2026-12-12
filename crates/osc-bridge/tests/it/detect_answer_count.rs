//! `POST /v1/detect` answers one entry per port asked, in order: an answer of another length is
//! an error, never answers attributed to the wrong ports.
//!
//! No network: the service is a fake one on a local port (`common`).

use crate::common::{online_in, temp, FakeSynthHub};
use osc_bridge::synthub::online::PORTS_PER_REQUEST;
use serde_json::{json, Value};

fn ports(count: usize) -> Vec<Value> {
    (0..count).map(|i| json!({ "port": format!("Port {i}"), "replies_hex": [] })).collect()
}

fn detect(asked: usize, answer: Value) -> anyhow::Result<Vec<Value>> {
    let dir = temp("detect-count");
    let server = FakeSynthHub::start(dir.path(), None);
    server.canned.lock().unwrap().insert("/v1/detect".into(), answer);
    online_in(&server.base, dir.path()).detect(&ports(asked))
}

fn entries(count: usize) -> Value {
    json!({ "ports": (0..count).map(|i| json!({ "port": format!("Port {i}"), "devices": [] })).collect::<Vec<_>>() })
}

#[test]
fn a_detection_answer_without_one_entry_per_port_is_an_error() {
    for (asked, answer) in [
        (2, entries(1)),
        (2, entries(3)),
        (1, entries(0)),
        (2, json!({})),
        (PORTS_PER_REQUEST + 1, entries(PORTS_PER_REQUEST)),
        (PORTS_PER_REQUEST + 1, entries(1)),
    ] {
        let got = detect(asked, answer.clone());
        assert!(got.is_err(), "{asked} ports asked, answered {answer}: {got:?}");
    }
}

#[test]
fn a_detection_answer_with_one_entry_per_port_is_given_in_order() {
    let got = detect(2, entries(2)).unwrap();
    assert_eq!(got.iter().map(|e| e["port"].clone()).collect::<Vec<_>>(), [json!("Port 0"), json!("Port 1")]);
}
