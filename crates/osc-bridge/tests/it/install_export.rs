//! One generic gesture puts the export of a device on a recognised target device: the format
//! and the way come from the target's descriptor (what it receives, `resources`), the export is
//! built in that format, and the messages go by the declared way (a file written by SysEx, step
//! by step). Nothing is sent without the person's consent; nothing names a device.
//!
//! The gesture is `osc_bridge::install::install(source, target, confirm_overwrite, midi, clock)`
//! over the `midi_port::Midi` ports and the `programs::Clock` of the other gestures: small tests,
//! the ports are a recorded exchange. The tool and the command refuse before touching any port
//! when the target is not plugged.

use crate::common::{files, temp, tool_call, FakeHardware};
use osc_bridge::install::install;
use osc_bridge::midi_port::Midi;
use osc_bridge::programs::Clock;
use serde_json::{json, Value};
use std::time::Duration;

// ---- the descriptors, read by osd ----------------------------------------------------------

const SCHEMA: &str = "https://w3id.org/osd/0.6/device.schema.json";

fn read(doc: Value) -> osd::Device {
    crate::common::device_of(&doc.to_string())
}

fn source_doc(vendor: &str, name: &str, with_sources: bool) -> Value {
    let mut doc = json!({
        "$schema": SCHEMA,
        "device": {"name": name, "vendor": vendor, "osc_prefix": "/src"},
        "cc_params": {"entries": [{"osc": "/cutoff", "cc": 74}, {"osc": "/resonance", "cc": 71}, {"osc": "/attack", "cc": 73},
            {"osc": "/decay", "cc": 75}, {"osc": "/release", "cc": 72}, {"osc": "/volume", "cc": 7}]},
    });
    if with_sources {
        doc["_sources"] = json!([{"type": "community-re", "url": "https://example.org/box", "author": "A maker", "license": "CC-BY-4.0"}]);
    }
    doc
}

fn source() -> osd::Device {
    read(source_doc("Acme", "Box", true))
}

const HEAD: [u8; 7] = [0xF0, 0x00, 0x21, 0x7B, 0x01, 0x04, 0x00];
const REPLY_HEAD: [u8; 6] = [0xF0, 0x00, 0x21, 0x7B, 0x01, 0x05];

fn with(bytes: &[u8], text: &str, tail: &[u8]) -> Vec<u8> {
    [bytes, text.as_bytes(), tail].concat()
}

/// A device that receives its definition file by a file written in SysEx: the steps of the OSD
/// conformance suite for a Deluge, with a small chunk so that a file takes several writes.
fn deluge() -> osd::Device {
    let head: Vec<Value> = HEAD.iter().map(|b| json!(b)).collect();
    let reply: Vec<Value> = REPLY_HEAD
        .iter()
        .map(|b| json!(b))
        .chain([json!("any")])
        .collect();
    let cat = |a: &[Value], b: Vec<Value>| -> Vec<Value> { a.iter().cloned().chain(b).collect() };
    read(json!({
        "$schema": SCHEMA,
        "device": {"name": "Deluge", "vendor": "Synthstrom Audible", "osc_prefix": "/deluge"},
        "resources": [{
            "resource": "X-DeviceDefinition", "canSet": "full", "mediaTypes": ["application/xml"], "export": "deluge",
            "via": {"file_write": {
                "path": ["MIDI_DEVICES", "DEFINITION", {"variable": "vendor"}, {"variable": "device", "suffix": ".xml"}],
                "carried_by": "sysex",
                "steps": [
                    {"step": "open",
                     "send": cat(&head, vec![json!({"text": "{\"open\":{\"path\":\""}), json!({"file": "path"}), json!({"text": "\",\"write\":1}}"}), json!(247)]),
                     "reply": cat(&reply, vec![json!({"capture_json": "fid"})]), "reply_timeout_ms": 1000},
                    {"step": "write", "chunk_bytes": 64, "coding": "msb_first_7in8",
                     "send": cat(&head, vec![json!({"text": "{\"write\":{\"fid\":"}), json!({"captured": "fid", "as": "decimal"}),
                        json!({"text": ",\"addr\":"}), json!({"file": "offset", "as": "decimal"}),
                        json!({"text": ",\"size\":"}), json!({"file": "chunk_size", "as": "decimal"}),
                        json!({"text": "}}"}), json!(0), json!({"file": "chunk"}), json!(247)]),
                     "reply": reply, "reply_timeout_ms": 1000},
                    {"step": "close",
                     "send": cat(&head, vec![json!({"text": "{\"close\":{\"fid\":"}), json!({"captured": "fid", "as": "decimal"}), json!({"text": "}}"}), json!(247)]),
                     "reply": reply, "reply_timeout_ms": 1000}
                ]}}
        }],
        "_sources": [{"type": "community-re", "url": "https://example.org/target", "license": "GPL-3.0-only"}]
    }))
}

/// A target that is not a Deluge: another format, another path, another messages and another
/// coding, another pause.
fn rack() -> osd::Device {
    read(json!({
        "$schema": SCHEMA,
        "device": {"name": "Rack One", "vendor": "Zed", "osc_prefix": "/rack"},
        "resources": [{
            "resource": "X-Names", "canSet": "full", "mediaTypes": ["application/xml"], "export": "midnam",
            "via": {"file_write": {
                "path": ["Names", {"variable": "device", "suffix": ".midnam"}],
                "carried_by": "sysex",
                "steps": [
                    {"step": "open", "send": [240, 0, 32, 9, 2, {"text": "PUT "}, {"file": "path"}, {"text": " "}, {"file": "size", "as": "decimal"}, 247],
                     "reply": [240, 0, 32, 9, 3, {"capture_json": "fid"}], "reply_timeout_ms": 500},
                    {"step": "write", "chunk_bytes": 200, "coding": "mcoded7", "delay_ms": 5,
                     "send": [240, 0, 32, 9, 4, {"text": "DATA "}, {"captured": "fid", "as": "decimal"}, {"text": " "}, {"file": "offset", "as": "decimal"}, 0, {"file": "chunk"}, 247],
                     "reply": [240, 0, 32, 9, 3], "reply_timeout_ms": 500},
                    {"step": "close", "send": [240, 0, 32, 9, 5, {"captured": "fid", "as": "decimal"}, 247]}
                ]}}
        }],
        "_sources": [{"type": "community-re", "url": "https://example.org/rack", "license": "CC0-1.0"}]
    }))
}

fn silent_target() -> osd::Device {
    read(
        json!({"$schema": SCHEMA, "device": {"name": "Mute", "vendor": "Zed", "osc_prefix": "/mute"}}),
    )
}

// ---- the ports: a recorded exchange --------------------------------------------------------

struct Bench {
    ports: Vec<String>,
    waiting: Vec<(String, Vec<u8>)>,
    sent: Vec<(String, Vec<u8>)>,
    attempts: usize,
    fail_at: Option<usize>,
    /// Every attempt from this one on is refused.
    broken_from: Option<usize>,
    /// How long each wait for a reply was asked to last.
    waits: Vec<Duration>,
    deaf: bool,
    answer: fn(&[u8]) -> Option<Vec<u8>>,
}

impl Bench {
    fn new(ports: &[&str], answer: fn(&[u8]) -> Option<Vec<u8>>) -> Self {
        Bench {
            ports: ports.iter().map(|p| p.to_string()).collect(),
            waiting: vec![],
            sent: vec![],
            attempts: 0,
            fail_at: None,
            broken_from: None,
            waits: vec![],
            deaf: false,
            answer,
        }
    }
    fn messages(&self) -> Vec<Vec<u8>> {
        self.sent.iter().map(|(_, m)| m.clone()).collect()
    }
}

impl Midi for Bench {
    fn outputs(&self) -> Vec<String> {
        self.ports.clone()
    }
    fn send(&mut self, port: &str, messages: &[Vec<u8>], _why: &str) -> Result<(), String> {
        for m in messages {
            self.attempts += 1;
            if self.fail_at == Some(self.attempts)
                || self.broken_from.is_some_and(|n| self.attempts >= n)
            {
                return Err("port closed".into());
            }
            self.sent.push((port.to_string(), m.clone()));
            if !self.deaf {
                if let Some(r) = (self.answer)(m) {
                    self.waiting.push((port.to_string(), r));
                }
            }
        }
        Ok(())
    }
    fn received(&mut self, wait: Duration) -> Vec<(String, Vec<u8>)> {
        self.waits.push(wait);
        std::mem::take(&mut self.waiting)
    }
}

#[derive(Default)]
struct FakeClock {
    asked: Vec<Duration>,
}
impl Clock for FakeClock {
    fn sleep(&mut self, d: Duration) {
        self.asked.push(d);
    }
}

fn has(m: &[u8], text: &str) -> bool {
    m.windows(text.len()).any(|w| w == text.as_bytes())
}

/// The Deluge's answers: the file id after an open, an acknowledgement after the rest.
fn deluge_answers(m: &[u8]) -> Option<Vec<u8>> {
    if !m.starts_with(&HEAD) {
        return None;
    }
    if has(m, "\"open\"") {
        Some(with(
            &[REPLY_HEAD.as_slice(), &[0]].concat(),
            "{\"fid\":7}",
            &[0xF7],
        ))
    } else {
        Some(with(
            &[REPLY_HEAD.as_slice(), &[0]].concat(),
            "{\"err\":0}",
            &[0xF7],
        ))
    }
}

fn rack_answers(m: &[u8]) -> Option<Vec<u8>> {
    if m.starts_with(&[240, 0, 32, 9, 2]) {
        Some(with(&[240, 0, 32, 9, 3], "{\"fid\":5}", &[0xF7]))
    } else if m.starts_with(&[240, 0, 32, 9, 4]) {
        Some(with(&[240, 0, 32, 9, 3], "{}", &[0xF7]))
    } else {
        None
    }
}

/// The file the export of `source` in `format` gives, as osd-formats writes it.
fn exported(source: &osd::Device, format: osd_formats::Format) -> osd_formats::Translated<String> {
    let resolved = osd::Resolved {
        device: source.clone(),
        files: Vec::new(),
        capabilities: Vec::new(),
        inherited: Vec::new(),
    };
    osd_formats::export(&resolved, format).unwrap_or_else(|e| panic!("{e}"))
}

/// The bytes of a chunk in 7 bits, `msb_first_7in8` (a byte of the high bits, the bit of byte k of
/// the group at bit k, then the 7 low bits of each byte), for every group of up to 7 bytes.
fn pack(chunk: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for group in chunk.chunks(7) {
        let high = group
            .iter()
            .enumerate()
            .fold(0u8, |acc, (i, b)| acc | ((b >> 7) << i));
        out.push(high);
        out.extend(group.iter().map(|b| b & 0x7F));
    }
    out
}

fn run(
    src: &osd::Device,
    target: &osd::Device,
    confirm: bool,
    bench: &mut Bench,
) -> (
    Result<osc_bridge::install::Installed, String>,
    Vec<Duration>,
) {
    let mut clock = FakeClock::default();
    let r = install(src, target, confirm, bench, &mut clock);
    (r, clock.asked)
}

// ---- the gesture on a Deluge described by its descriptor ------------------------------------

#[test]
fn a_deluge_described_by_its_descriptor_receives_the_definition_file_as_a_file_written_by_sysex() {
    let (src, target) = (source(), deluge());
    let file = exported(&src, osd_formats::Format::Deluge)
        .value
        .into_bytes();
    assert!(
        file.is_ascii() && file.len() > 128,
        "a file of several chunks: {}",
        file.len()
    );
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    let (r, _) = run(&src, &target, true, &mut bench);
    let done = r.unwrap_or_else(|e| panic!("{e}"));

    let mut expected = vec![with(
        &HEAD,
        "{\"open\":{\"path\":\"MIDI_DEVICES/DEFINITION/Acme/Box.xml\",\"write\":1}}",
        &[0xF7],
    )];
    for (n, chunk) in file.chunks(64).enumerate() {
        let text = format!(
            "{{\"write\":{{\"fid\":7,\"addr\":{},\"size\":{}}}}}",
            n * 64,
            chunk.len()
        );
        expected.push([with(&HEAD, &text, &[0]), pack(chunk), vec![0xF7]].concat());
    }
    expected.push(with(&HEAD, "{\"close\":{\"fid\":7}}", &[0xF7]));
    assert_eq!(bench.messages(), expected);
    assert!(
        bench.sent.iter().all(|(p, _)| p == "Deluge MIDI 1"),
        "the port of the target"
    );
    assert!(done.written);
    assert_eq!(done.messages, expected.len());
}

#[test]
fn the_path_is_filled_from_the_vendor_and_the_name_of_the_device_placed() {
    let other = read(source_doc("Maker Inc", "Model 2", true));
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    let (r, _) = run(&other, &deluge(), true, &mut bench);
    let done = r.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(done.path, "MIDI_DEVICES/DEFINITION/Maker Inc/Model 2.xml");
    assert!(has(
        &bench.messages()[0],
        "MIDI_DEVICES/DEFINITION/Maker Inc/Model 2.xml"
    ));
}

// ---- no consent, nothing sent ---------------------------------------------------------------

#[test]
fn without_consent_nothing_is_sent_and_the_preview_gives_format_way_path_size_and_losses() {
    let (src, target) = (source(), deluge());
    let out = exported(&src, osd_formats::Format::Deluge);
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    let (r, asked) = run(&src, &target, false, &mut bench);
    let preview = r.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bench.attempts, 0, "no message, the device is not even read");
    assert!(asked.is_empty());
    assert!(!preview.written);
    assert_eq!(preview.messages, 0);
    assert_eq!(preview.format, "deluge");
    assert_eq!(preview.way, "sysex");
    assert_eq!(preview.path, "MIDI_DEVICES/DEFINITION/Acme/Box.xml");
    assert_eq!(preview.size, out.value.len());
    assert_eq!(preview.lost, out.lost);
}

#[test]
fn a_write_on_the_target_is_always_taken_for_one_that_may_overwrite() {
    // the target says canSet full and the gesture never reads the device first: no path
    // sends without the consent
    for target in [deluge(), rack()] {
        let mut bench = Bench::new(&["Deluge MIDI 1", "Rack One"], deluge_answers);
        let (r, _) = run(&source(), &target, false, &mut bench);
        assert!(r.is_ok());
        assert_eq!(bench.attempts, 0);
    }
}

// ---- the gesture on a target that is not a Deluge ------------------------------------------

#[test]
fn a_target_that_is_not_a_deluge_receives_the_format_by_the_way_its_descriptor_says() {
    let (src, target) = (source(), rack());
    let file = exported(&src, osd_formats::Format::Midnam)
        .value
        .into_bytes();
    assert!(file.is_ascii(), "the file stays in 7 bits");
    let mut bench = Bench::new(&["Rack One"], rack_answers);
    let (r, asked) = run(&src, &target, true, &mut bench);
    let done = r.unwrap_or_else(|e| panic!("{e}"));

    let mut expected = vec![[
        b"\xF0\x00\x20\x09\x02PUT Names/Box.midnam ".as_slice(),
        file.len().to_string().as_bytes(),
        &[0xF7],
    ]
    .concat()];
    for (n, chunk) in file.chunks(200).enumerate() {
        expected.push(
            [
                with(&[240, 0, 32, 9, 4], &format!("DATA 5 {}", n * 200), &[0]),
                pack(chunk),
                vec![0xF7],
            ]
            .concat(),
        );
    }
    expected.push(vec![240, 0, 32, 9, 5, b'5', 0xF7]);
    assert_eq!(bench.messages(), expected);
    assert_eq!(done.format, "midnam");
    assert_eq!(done.path, "Names/Box.midnam");
    assert!(
        asked.contains(&Duration::from_millis(5)),
        "the pause the descriptor declares: {asked:?}"
    );
}

// ---- refusals, before any message -----------------------------------------------------------

#[test]
fn a_target_that_declares_nothing_it_receives_is_refused_with_a_message_that_says_so() {
    for confirm in [false, true] {
        let mut bench = Bench::new(&["Mute"], deluge_answers);
        let (r, _) = run(&source(), &silent_target(), confirm, &mut bench);
        let e = r.unwrap_err();
        assert!(e.contains("Mute") && e.contains("receive"), "{e}");
        assert_eq!(bench.attempts, 0);
    }
}

#[test]
fn a_target_that_is_not_plugged_is_refused_naming_it_before_any_message() {
    let mut bench = Bench::new(&["Midi Through", "Other Synth"], deluge_answers);
    let (r, _) = run(&source(), &deluge(), true, &mut bench);
    let e = r.unwrap_err();
    assert!(e.contains("Deluge"), "{e}");
    assert_eq!(bench.attempts, 0);
}

#[test]
fn a_source_whose_export_cannot_be_built_is_refused_with_the_reason_and_nothing_is_sent() {
    let uncredited = read(source_doc("Acme", "Box", false));
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    let (r, _) = run(&uncredited, &deluge(), true, &mut bench);
    let e = r.unwrap_err();
    assert!(e.contains("sources"), "{e}");
    assert_eq!(bench.attempts, 0);
}

// ---- a failure on the way -------------------------------------------------------------------

#[test]
fn a_send_that_fails_on_the_way_says_the_step_reached_and_the_messages_already_sent_without_retry()
{
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    bench.fail_at = Some(3); // the open and the first write went, the second write fails
    let (r, _) = run(&source(), &deluge(), true, &mut bench);
    let e = r.unwrap_err();
    assert!(e.contains("write"), "the step: {e}");
    assert!(e.contains('2'), "the two messages sent: {e}");
    assert!(e.contains("port closed"), "{e}");
    assert_eq!(bench.sent.len(), 3, "the open, the first write, the close");
    assert_eq!(bench.messages()[2], deluge_close());
    assert_eq!(
        bench.attempts, 4,
        "no retry: the failed write, then the close"
    );
}

#[test]
fn a_device_that_does_not_answer_the_open_step_stops_the_gesture_at_that_step() {
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    bench.deaf = true;
    let (r, _) = run(&source(), &deluge(), true, &mut bench);
    let e = r.unwrap_err();
    assert!(e.contains("open"), "{e}");
    assert_eq!(bench.sent.len(), 1, "only the open went");
}

// ---- a failure after the open: the file is closed -------------------------------------------

/// The close message of the Deluge for the file its open captured.
fn deluge_close() -> Vec<u8> {
    with(&HEAD, "{\"close\":{\"fid\":7}}", &[0xF7])
}

fn steps_of(device: &mut osd::Device) -> &mut Vec<osd::Step> {
    let resource = &mut device.resources.as_mut().unwrap()[0];
    resource
        .via
        .as_mut()
        .unwrap()
        .file_write
        .as_mut()
        .unwrap()
        .steps
        .as_mut()
        .unwrap()
}

/// Every captured value of the step `at` changed by `by`.
fn replace_captured(device: &mut osd::Device, at: usize, by: impl Fn(&mut osd::SendToken)) {
    for token in &mut steps_of(device)[at].send {
        if matches!(token, osd::SendToken::Captured { .. }) {
            by(token);
        }
    }
}

/// A Deluge whose close names the file by its path: it needs nothing from the open.
fn closing_by_path() -> osd::Device {
    let mut d = deluge();
    replace_captured(&mut d, 2, |t| {
        *t = osd::SendToken::File {
            item: osd::FileItem::Path,
            as_: None,
        }
    });
    d
}

fn answers_the_open_only(m: &[u8]) -> Option<Vec<u8>> {
    deluge_answers(m).filter(|_| has(m, "\"open\""))
}

fn answers_all_but_the_writes(m: &[u8]) -> Option<Vec<u8>> {
    deluge_answers(m).filter(|_| !has(m, "\"write\":{\"fid\""))
}

fn failed(target: &osd::Device, bench: &mut Bench) -> String {
    run(&source(), target, true, bench).0.unwrap_err()
}

fn closes(bench: &Bench) -> usize {
    bench
        .sent
        .iter()
        .filter(|(_, m)| has(m, "\"close\""))
        .count()
}

#[test]
fn a_write_left_without_reply_sends_the_close_once_and_keeps_the_cause_and_the_step() {
    let mut bench = Bench::new(&["Deluge MIDI 1"], answers_all_but_the_writes);
    let e = failed(&deluge(), &mut bench);
    assert_eq!(bench.sent.len(), 3, "open, one write, close");
    assert_eq!(bench.messages()[2], deluge_close());
    assert!(
        e.contains("write") && e.contains("no reply") && e.contains("close"),
        "{e}"
    );
}

#[test]
fn a_close_left_without_reply_after_a_failed_write_is_not_sent_again() {
    let mut bench = Bench::new(&["Deluge MIDI 1"], answers_the_open_only);
    let e = failed(&deluge(), &mut bench);
    assert_eq!(closes(&bench), 1);
    assert_eq!(bench.attempts, 3);
    assert!(e.contains("write") && e.contains("no reply"), "{e}");
}

#[test]
fn a_write_message_that_cannot_be_built_sends_the_close_once() {
    let mut target = deluge();
    steps_of(&mut target)[1].coding = None;
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    let e = failed(&target, &mut bench);
    assert_eq!(bench.sent.len(), 2, "open, close");
    assert_eq!(bench.messages()[1], deluge_close());
    assert!(
        e.contains("write") && e.contains("coding") && e.contains("close"),
        "{e}"
    );
}

#[test]
fn the_error_says_whether_the_close_went() {
    let mut went = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    went.fail_at = Some(3);
    let mut refused = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    refused.broken_from = Some(3);
    let (with_close, without) = (
        failed(&deluge(), &mut went),
        failed(&deluge(), &mut refused),
    );
    assert_eq!((closes(&went), closes(&refused)), (1, 0));
    assert_eq!(
        (went.attempts, refused.attempts),
        (4, 4),
        "the close is tried once"
    );
    for e in [&with_close, &without] {
        assert!(
            e.contains("write") && e.contains("port closed") && e.contains("close"),
            "{e}"
        );
    }
    assert_ne!(with_close, without);
}

#[test]
fn an_open_left_without_reply_sends_a_close_that_needs_nothing_from_it() {
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    bench.deaf = true;
    let e = failed(&closing_by_path(), &mut bench);
    assert_eq!(bench.sent.len(), 2, "open, close");
    assert!(has(
        &bench.messages()[1],
        "MIDI_DEVICES/DEFINITION/Acme/Box.xml"
    ));
    assert_eq!(closes(&bench), 1);
    assert!(
        e.contains("open") && e.contains("no reply") && e.contains("close"),
        "{e}"
    );
}

#[test]
fn an_open_that_was_never_sent_is_followed_by_no_close() {
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    bench.fail_at = Some(1);
    let e = failed(&closing_by_path(), &mut bench);
    assert_eq!(bench.attempts, 1);
    assert!(e.contains("open") && e.contains("port closed"), "{e}");
}

#[test]
fn a_close_that_needs_a_value_the_open_did_not_return_is_not_sent() {
    let mut target = deluge();
    replace_captured(&mut target, 2, |t| {
        if let osd::SendToken::Captured { name, .. } = t {
            *name = "token".into();
        }
    });
    let mut bench = Bench::new(&["Deluge MIDI 1"], answers_all_but_the_writes);
    let e = failed(&target, &mut bench);
    assert_eq!(bench.attempts, 2, "open and write, nothing else");
    assert!(e.contains("write") && e.contains("no reply"), "{e}");
}

// ---- what the person is told about the file of the target -----------------------------------

#[test]
fn a_failure_at_the_write_says_the_file_of_the_target_is_incomplete_and_to_reinstall() {
    let mut refused = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    refused.fail_at = Some(3);
    let mut unanswered = Bench::new(&["Deluge MIDI 1"], answers_all_but_the_writes);
    for bench in [&mut refused, &mut unanswered] {
        let e = failed(&deluge(), bench);
        assert!(e.contains("incomplete") && e.contains("reinstall"), "{e}");
    }
}

#[test]
fn an_open_left_without_reply_and_without_a_possible_close_says_the_file_may_have_stayed_open() {
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    bench.deaf = true;
    let e = failed(&deluge(), &mut bench);
    assert_eq!(bench.attempts, 1);
    assert!(e.contains("may have stayed open"), "{e}");
}

// ---- a failure at the close, the writes done -----------------------------------------------

fn answers_all_but_the_close(m: &[u8]) -> Option<Vec<u8>> {
    deluge_answers(m).filter(|_| !has(m, "\"close\""))
}

/// The attempt number of the close of the Deluge with the test source: after the open and every write.
fn unanswered_attempts() -> usize {
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    run(&source(), &deluge(), true, &mut bench).0.unwrap();
    bench.attempts
}

fn a_close_that_cannot_be_built() -> osd::Device {
    let mut target = deluge();
    replace_captured(&mut target, 2, |t| {
        if let osd::SendToken::Captured { name, .. } = t {
            *name = "token".into();
        }
    });
    target
}

#[test]
fn a_close_that_fails_after_the_writes_says_the_file_may_have_stayed_open_and_to_check_the_device()
{
    let mut unanswered = Bench::new(&["Deluge MIDI 1"], answers_all_but_the_close);
    let mut refused = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    refused.broken_from = Some(unanswered_attempts()); // every attempt from the close on is refused
    let mut unbuilt = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    let cases = [
        (failed(&deluge(), &mut unanswered), "no reply"),
        (failed(&deluge(), &mut refused), "port closed"),
        (
            failed(&a_close_that_cannot_be_built(), &mut unbuilt),
            "token",
        ),
    ];
    assert_eq!(
        (closes(&unanswered), closes(&unbuilt)),
        (1, 0),
        "the close is tried once, or cannot be built"
    );
    assert_eq!(
        refused.attempts,
        unanswered_attempts(),
        "the refused close is tried once"
    );
    for (e, cause) in cases {
        assert!(
            e.contains("close") && e.contains(cause),
            "the step and the cause: {e}"
        );
        assert!(
            e.contains("message(s) already sent"),
            "the count of messages: {e}"
        );
        assert!(
            e.contains("may have stayed open") && e.contains("Deluge"),
            "{e}"
        );
        assert!(e.contains("check"), "{e}");
        assert!(
            !e.contains("incomplete"),
            "the file is not said incomplete: {e}"
        );
    }
}

// ---- the wait for a reply -------------------------------------------------------------------

#[test]
fn a_step_that_waits_for_a_reply_without_a_declared_delay_waits_1000_ms() {
    let mut target = deluge();
    steps_of(&mut target)
        .iter_mut()
        .for_each(|s| s.reply_timeout_ms = None);
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    run(&source(), &target, true, &mut bench)
        .0
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        bench.waits,
        vec![Duration::from_millis(1000); bench.sent.len()]
    );
}

#[test]
fn a_declared_reply_delay_is_waited_as_declared() {
    for declared in [1u64, 250, 3000] {
        let mut target = deluge();
        steps_of(&mut target)
            .iter_mut()
            .for_each(|s| s.reply_timeout_ms = Some(declared as i64));
        let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
        run(&source(), &target, true, &mut bench)
            .0
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            bench.waits,
            vec![Duration::from_millis(declared); bench.sent.len()]
        );
    }
}

// ---- the chunks of a write without a declared size ------------------------------------------

/// The bytes packed in `msb_first_7in8`.
fn unpack(packed: &[u8]) -> Vec<u8> {
    packed
        .chunks(8)
        .flat_map(|g| {
            g[1..]
                .iter()
                .enumerate()
                .map(|(i, b)| b | (((g[0] >> i) & 1) << 7))
        })
        .collect()
}

#[test]
fn without_a_declared_chunk_size_each_chunk_is_sent_at_its_offset() {
    let file = exported(&source(), osd_formats::Format::Deluge)
        .value
        .into_bytes();
    let mut target = deluge();
    steps_of(&mut target)[1].chunk_bytes = None;
    let mut bench = Bench::new(&["Deluge MIDI 1"], deluge_answers);
    run(&source(), &target, true, &mut bench)
        .0
        .unwrap_or_else(|e| panic!("{e}"));

    let mut written = Vec::new();
    let messages = bench.messages();
    for m in &messages[1..messages.len() - 1] {
        let body = &m[HEAD.len()..m.len() - 1];
        let end = body.iter().position(|b| *b == 0).unwrap();
        let head: Value = serde_json::from_slice(&body[..end]).unwrap();
        let chunk = unpack(&body[end + 1..]);
        assert_eq!(
            head["write"]["addr"],
            json!(written.len()),
            "the offset of this chunk"
        );
        assert_eq!(head["write"]["size"], json!(chunk.len()));
        written.extend(chunk);
    }
    assert_eq!(written, file);
}

// ---- the coding of the chunks ----------------------------------------------------------------

/// A source whose export holds bytes with bit 7 set: the author it credits is not ASCII.
fn accented_source() -> osd::Device {
    let mut doc = source_doc("Acme", "Box", true);
    doc["_sources"][0]["author"] = json!("Éloïse Müller-Ørsted ÀÉÎÕÜçñ");
    read(doc)
}

/// The rack, its write step in `coding`.
fn rack_coding(coding: &str) -> osd::Device {
    read(json!({
        "$schema": "https://w3id.org/osd/0.7/device.schema.json",
        "device": {"name": "Rack One", "vendor": "Zed", "osc_prefix": "/rack"},
        "resources": [{
            "resource": "X-Names", "canSet": "full", "mediaTypes": ["application/xml"], "export": "midnam",
            "via": {"file_write": {
                "path": ["Names", {"variable": "device", "suffix": ".midnam"}],
                "carried_by": "sysex",
                "steps": [
                    {"step": "open", "send": [240, 0, 32, 9, 2, {"file": "path"}, 247],
                     "reply": [240, 0, 32, 9, 3, {"capture_json": "fid"}], "reply_timeout_ms": 500},
                    {"step": "write", "chunk_bytes": 60, "coding": coding,
                     "send": [240, 0, 32, 9, 4, {"file": "chunk"}, 247],
                     "reply": [240, 0, 32, 9, 3], "reply_timeout_ms": 500},
                    {"step": "close", "send": [240, 0, 32, 9, 5, {"captured": "fid", "as": "decimal"}, 247]}
                ]}}
        }],
        "sources": [{"type": "community-re", "url": "https://example.org/rack", "license": "CC0-1.0"}]
    }))
}

/// The chunks the write messages carry when `src` is installed on the rack in `coding`, and the file.
fn written_chunks(src: &osd::Device, coding: &str) -> (Vec<Vec<u8>>, Vec<u8>) {
    let file = exported(src, osd_formats::Format::Midnam)
        .value
        .into_bytes();
    let mut bench = Bench::new(&["Rack One MIDI 1"], rack_answers);
    let (r, _) = run(src, &rack_coding(coding), true, &mut bench);
    r.unwrap_or_else(|e| panic!("{coding}: {e}"));
    let chunks = bench
        .messages()
        .iter()
        .filter(|m| m.starts_with(&[240, 0, 32, 9, 4]))
        .map(|m| m[5..m.len() - 1].to_vec())
        .collect();
    (chunks, file)
}

/// The bytes the `osd` reader gives for the coding the write step of the target declares.
fn read_coding(coding: &str, chunk: &[u8]) -> Vec<u8> {
    let target = rack_coding(coding);
    let via = target.resources.as_ref().unwrap()[0].via.as_ref().unwrap();
    let steps = via.file_write.as_ref().unwrap().steps.as_ref().unwrap();
    osd::encode_chunk(steps[1].coding.unwrap(), chunk)
}

#[test]
fn a_chunk_in_msb_first_7in8_puts_the_high_bit_of_byte_k_of_the_group_at_bit_k() {
    let (chunks, file) = written_chunks(&accented_source(), "msb_first_7in8");
    assert!(!file.is_ascii(), "the file must hold bytes with bit 7 set");
    assert_eq!(chunks, file.chunks(60).map(pack).collect::<Vec<_>>());
}

#[test]
fn a_chunk_without_coding_is_written_as_the_bytes_of_the_file() {
    let (chunks, file) = written_chunks(&source(), "none");
    assert!(file.is_ascii());
    assert_eq!(
        chunks,
        file.chunks(60).map(<[u8]>::to_vec).collect::<Vec<_>>()
    );
    assert_eq!(
        chunks,
        file.chunks(60)
            .map(|c| read_coding("none", c))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_written_chunk_carries_the_bytes_the_osd_reader_gives_for_each_coding_in_7_bits() {
    let src = accented_source();
    for coding in [
        "msb_first_7in8",
        "mcoded7",
        "nibbles_msb_first",
        "bits7_lsb_first",
    ] {
        let (chunks, file) = written_chunks(&src, coding);
        let expected: Vec<Vec<u8>> = file.chunks(60).map(|c| read_coding(coding, c)).collect();
        assert_eq!(chunks, expected, "{coding}");
        assert!(
            chunks.iter().flatten().all(|b| *b < 0x80),
            "{coding}: 7 bits"
        );
    }
}

// ---- the tool and the command ---------------------------------------------------------------

fn catalogue() -> tempfile::TempDir {
    let root = temp("install-export");
    files(
        root.path(),
        &[
            (
                "acme/box.json",
                &source_doc("Acme", "Box", true).to_string(),
            ),
            ("synthstrom/deluge.json", &deluge_doc().to_string()),
        ],
    );
    root
}

fn deluge_doc() -> Value {
    json!({
        "$schema": SCHEMA,
        "device": {"name": "Deluge", "vendor": "Synthstrom Audible", "osc_prefix": "/deluge"},
        "resources": [{
            "resource": "X-DeviceDefinition", "canSet": "full", "mediaTypes": ["application/xml"], "export": "deluge",
            "via": {"file_write": {
                "path": ["MIDI_DEVICES", "DEFINITION", {"variable": "vendor"}, {"variable": "device", "suffix": ".xml"}],
                "carried_by": "sysex",
                "steps": [
                    {"step": "open", "send": [240, 0, 33, 123, 1, 4, 0, {"text": "{\"open\":{\"path\":\""}, {"file": "path"}, {"text": "\",\"write\":1}}"}, 247],
                     "reply": [240, 0, 33, 123, 1, 5, "any", {"capture_json": "fid"}], "reply_timeout_ms": 1000},
                    {"step": "write", "chunk_bytes": 1024, "coding": "msb_first_7in8",
                     "send": [240, 0, 33, 123, 1, 4, 0, {"text": "{\"write\":{\"fid\":"}, {"captured": "fid", "as": "decimal"}, {"text": "}}"}, 0, {"file": "chunk"}, 247],
                     "reply": [240, 0, 33, 123, 1, 5, "any"], "reply_timeout_ms": 1000},
                    {"step": "close", "send": [240, 0, 33, 123, 1, 4, 0, {"text": "{\"close\":{\"fid\":"}, {"captured": "fid", "as": "decimal"}, {"text": "}}"}, 247],
                     "reply": [240, 0, 33, 123, 1, 5, "any"], "reply_timeout_ms": 1000}
                ]}}
        }],
        "_sources": [{"type": "community-re", "url": "https://example.org/target", "license": "GPL-3.0-only"}]
    })
}

fn call(root: &tempfile::TempDir, args: Value) -> Value {
    call_on(root, args, &crate::common::FakeHardware::none().opener())
}

fn call_on(
    root: &tempfile::TempDir,
    args: Value,
    open: &dyn Fn() -> anyhow::Result<Box<dyn Midi>>,
) -> Value {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.path().to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let input = format!("{}\n", tool_call(1, "install_export", args));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(opts, input.as_bytes(), &mut out, open).unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    reply["result"].clone()
}

fn text(r: &Value) -> String {
    r["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn install_export_refuses_a_target_that_is_not_plugged_naming_it_before_any_send() {
    let root = catalogue();
    let r = call(
        &root,
        json!({"device": "acme/box", "on": "synthstrom/deluge", "confirm_overwrite": true}),
    );
    assert_eq!(r["isError"], json!(true), "{r}");
    assert!(text(&r).contains("Deluge"), "{}", text(&r));
}

#[test]
fn install_export_refuses_a_target_the_catalogue_does_not_know() {
    let root = catalogue();
    let r = call(
        &root,
        json!({"device": "acme/box", "on": "nobody/nothing", "confirm_overwrite": true}),
    );
    assert_eq!(r["isError"], json!(true), "{r}");
    assert!(text(&r).contains("nobody/nothing"), "{}", text(&r));
}

#[test]
fn install_export_refuses_a_call_without_a_target_naming_the_argument() {
    let root = catalogue();
    let r = call(&root, json!({"device": "acme/box"}));
    assert_eq!(r["isError"], json!(true), "{r}");
    assert!(text(&r).contains("on"), "{}", text(&r));
}

#[test]
fn the_export_command_function_refuses_a_target_that_is_not_plugged_naming_it_whatever_else_is_plugged(
) {
    let root = catalogue();
    let src = root.path().join("acme/box.json");
    let target = root.path().join("synthstrom/deluge.json");
    for hardware in [
        FakeHardware::none(),
        FakeHardware::with_ports(&["Some Keyboard", "Midi Through"]),
    ] {
        let e = osc_bridge::install::install_command(&src, &target, true, &hardware.opener())
            .unwrap_err()
            .to_string();
        assert!(e.contains("Deluge"), "{e}");
        assert!(
            hardware.sent.lock().unwrap().is_empty(),
            "nothing is sent to a port that is not the target's"
        );
    }
}

#[test]
fn the_export_command_function_names_the_midi_system_and_the_cause_when_it_cannot_be_opened() {
    let root = catalogue();
    let src = root.path().join("acme/box.json");
    let target = root.path().join("synthstrom/deluge.json");
    let e = osc_bridge::install::install_command(
        &src,
        &target,
        true,
        &crate::common::failing_opener("no sequencer"),
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("MIDI"), "{e}");
    assert!(e.contains("no sequencer"), "{e}");
}

#[test]
fn install_export_names_the_midi_system_and_the_cause_when_it_cannot_be_opened() {
    let root = catalogue();
    let r = call_on(
        &root,
        json!({"device": "acme/box", "on": "synthstrom/deluge", "confirm_overwrite": true}),
        &crate::common::failing_opener("no sequencer"),
    );
    assert_eq!(r["isError"], json!(true), "{r}");
    assert!(
        text(&r).contains("MIDI") && text(&r).contains("no sequencer"),
        "{}",
        text(&r)
    );
}

#[test]
fn install_export_takes_its_midi_from_the_opener_it_is_given() {
    let root = catalogue();
    let hardware = FakeHardware::with_ports(&["Some Keyboard"]);
    let r = call_on(
        &root,
        json!({"device": "acme/box", "on": "synthstrom/deluge", "confirm_overwrite": true}),
        &hardware.opener(),
    );
    assert_eq!(r["isError"], json!(true), "{r}");
    assert!(text(&r).contains("Deluge"), "{}", text(&r));
    assert!(hardware.sent.lock().unwrap().is_empty());
}

#[test]
fn the_export_command_without_a_target_still_writes_the_document() {
    let root = catalogue();
    let src = root.path().join("acme/box.json");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_osc-bridge"))
        .args(["export", "--format", "deluge", "--device"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .contains("<midiDevice>"));
}

// ---- a 0.8 write the engine does not play -----------------------------------

#[test]
fn a_file_write_of_0_8_with_a_refusing_wait_or_cancel_reply_or_retries_sends_nothing_and_names_it()
{
    let load = |text: String| {
        let root = temp("install-0-8");
        files(root.path(), &[("acme/box.json", &text)]);
        osc_bridge::device::load(root.path().join("acme/box.json"))
            .unwrap_or_else(|e| panic!("{e:#}\n{text}"))
    };
    for (key, sheet) in [
        (
            "reply_nak",
            serde_json::json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"resources":[{"resource":"X-Names","canSet":"full","mediaTypes":["application/xml"],"export":"midnam","via":{"file_write":{"path":["Names",{"variable":"device","suffix":".midnam"}],"carried_by":"sysex","steps":[{"step":"open","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100},{"step":"write","send":[240,125,5,{"file":"chunk"},247],"reply":[240,125,2,247],"reply_timeout_ms":100,"chunk_bytes":64,"coding":"msb_first_7in8","reply_nak":[240,125,6,247]},{"step":"close","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100}]}}}]}),
        ),
        (
            "reply_wait",
            serde_json::json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"resources":[{"resource":"X-Names","canSet":"full","mediaTypes":["application/xml"],"export":"midnam","via":{"file_write":{"path":["Names",{"variable":"device","suffix":".midnam"}],"carried_by":"sysex","steps":[{"step":"open","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100,"reply_wait":[240,125,7,247]},{"step":"write","send":[240,125,5,{"file":"chunk"},247],"reply":[240,125,2,247],"reply_timeout_ms":100,"chunk_bytes":64,"coding":"msb_first_7in8"},{"step":"close","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100}]}}}]}),
        ),
        (
            "reply_cancel",
            serde_json::json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"resources":[{"resource":"X-Names","canSet":"full","mediaTypes":["application/xml"],"export":"midnam","via":{"file_write":{"path":["Names",{"variable":"device","suffix":".midnam"}],"carried_by":"sysex","steps":[{"step":"open","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100},{"step":"write","send":[240,125,5,{"file":"chunk"},247],"reply":[240,125,2,247],"reply_timeout_ms":100,"chunk_bytes":64,"coding":"msb_first_7in8"},{"step":"close","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100,"reply_cancel":[240,125,8,247]}]}}}]}),
        ),
        (
            "retries",
            serde_json::json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"resources":[{"resource":"X-Names","canSet":"full","mediaTypes":["application/xml"],"export":"midnam","via":{"file_write":{"path":["Names",{"variable":"device","suffix":".midnam"}],"carried_by":"sysex","steps":[{"step":"open","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100},{"step":"write","send":[240,125,5,{"file":"chunk"},247],"reply":[240,125,2,247],"reply_timeout_ms":100,"chunk_bytes":64,"coding":"msb_first_7in8"},{"step":"close","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100,"retries":3}]}}}]}),
        ),
    ] {
        let target = load(sheet.to_string());
        let mut bench = Bench::new(&["Box MIDI 1"], |_| Some(vec![240, 125, 2, 247]));
        let refused = run(&source(), &target, true, &mut bench).0.expect_err(key);
        assert!(bench.sent.is_empty(), "{key}: {:?}", bench.messages());
        assert!(refused.contains(key), "{key}: {refused}");
    }
}

#[test]
fn a_file_write_with_a_number_without_as_after_its_open_sends_nothing_and_names_it() {
    for item in ["offset", "chunk_size", "size"] {
        let sheet = json!({
            "$schema": "https://w3id.org/osd/0.8/device.schema.json",
            "device": {"name": "Box", "vendor": "Acme", "osc_prefix": "/box"},
            "resources": [{
                "resource": "X-Names", "canSet": "full", "mediaTypes": ["application/xml"],
                "export": "midnam",
                "via": {"file_write": {
                    "path": ["Names", {"variable": "device", "suffix": ".midnam"}],
                    "carried_by": "sysex",
                    "steps": [
                        {"step": "open", "send": [240, 125, 1, 247]},
                        {"step": "write", "chunk_bytes": 64, "coding": "msb_first_7in8",
                         "send": [240, 125, 5, {"file": item}, {"file": "chunk"}, 247]},
                        {"step": "close", "send": [240, 125, 1, 247]}
                    ]
                }}
            }]
        });
        let root = temp("install-number-without-as");
        files(root.path(), &[("acme/box.json", &sheet.to_string())]);
        let target = osc_bridge::device::load(root.path().join("acme/box.json"))
            .unwrap_or_else(|e| panic!("{e:#}"));
        let mut bench = Bench::new(&["Box MIDI 1"], |_| None);
        let refused = run(&source(), &target, true, &mut bench).0.expect_err(item);
        assert!(bench.sent.is_empty(), "{item}: {:?}", bench.messages());
        assert!(refused.contains("`as`"), "{item}: {refused}");
    }
}

#[test]
fn loading_a_sheet_whose_file_write_is_not_played_warns_of_it() {
    for (key, sheet) in [
        (
            "reply_nak",
            serde_json::json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"resources":[{"resource":"X-Names","canSet":"full","mediaTypes":["application/xml"],"export":"midnam","via":{"file_write":{"path":["Names",{"variable":"device","suffix":".midnam"}],"carried_by":"sysex","steps":[{"step":"open","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100},{"step":"write","send":[240,125,5,{"file":"chunk"},247],"reply":[240,125,2,247],"reply_timeout_ms":100,"chunk_bytes":64,"coding":"msb_first_7in8","reply_nak":[240,125,6,247]},{"step":"close","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100}]}}}]}),
        ),
        (
            "retries",
            serde_json::json!({"$schema":"https://w3id.org/osd/0.8/device.schema.json","device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"resources":[{"resource":"X-Names","canSet":"full","mediaTypes":["application/xml"],"export":"midnam","via":{"file_write":{"path":["Names",{"variable":"device","suffix":".midnam"}],"carried_by":"sysex","steps":[{"step":"open","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100},{"step":"write","send":[240,125,5,{"file":"chunk"},247],"reply":[240,125,2,247],"reply_timeout_ms":100,"chunk_bytes":64,"coding":"msb_first_7in8"},{"step":"close","send":[240,125,1,247],"reply":[240,125,2,247],"reply_timeout_ms":100,"retries":3}]}}}]}),
        ),
    ] {
        let root = temp("install-0-8-warning");
        files(root.path(), &[("acme/box.json", &sheet.to_string())]);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        osc_bridge::commands::inspect(&root.path().join("acme/box.json"), &mut out, &mut err)
            .unwrap_or_else(|e| panic!("{e:#}"));
        let said = String::from_utf8(err).unwrap();
        assert!(
            said.lines().any(|l| l.contains("WARN") && l.contains(key)),
            "{key}: {said}"
        );
    }
}
