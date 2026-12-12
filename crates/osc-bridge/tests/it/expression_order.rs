//! The additive operators of a `pre` expression written as text read from left to right. No
//! socket, no MIDI port.

use crate::common::device_of;
use osc_bridge::runtime::encode;
use rosc::{OscMessage, OscType};

/// The byte a command sends for `pre` = `expr` over `a`, `b` and `c`.
fn value(expr: &str, a: i32, b: i32, c: i32) -> u8 {
    let mut d = device_of(r#"{
  "$schema": "https://w3id.org/osd/0.7/device.schema.json",
  "device": { "name": "Box", "vendor": "Acme", "osc_prefix": "/box" },
  "commands": [ { "osc": "/e",
    "args": [ { "name": "a", "type": "u7" }, { "name": "b", "type": "u7" }, { "name": "c", "type": "u7" } ],
    "pre": [ { "bind": "out", "expr": 0 } ],
    "frame": [240, { "arg": "out" }, 247] } ]
}"#);
    d.commands.as_mut().unwrap()[0].pre.as_mut().unwrap()[0].expr = osd::Expr::Text(expr.into());
    let args = [a, b, c].map(OscType::Int).to_vec();
    let frames = encode(d, OscMessage { addr: "/box/e".into(), args });
    assert_eq!(frames.len(), 1, "{expr}: {frames:?}");
    frames[0][1]
}

#[test]
fn a_chain_of_subtractions_reads_from_the_left() {
    assert_eq!(value("a - b - c", 20, 5, 3), 12);
    assert_eq!(value("a - b - c", 100, 60, 30), 10);
}

#[test]
fn an_addition_then_a_subtraction_reads_from_the_left() {
    assert_eq!(value("a + b - c", 10, 2, 5), 7);
    assert_eq!(value("a - b + c", 20, 5, 3), 18);
}
