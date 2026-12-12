//! The search for the synths on the ports, through the service's librarian: the wait the service
//! asks for is bounded at 5 seconds, and a recognition that fails does not lose the synths found.
//!
//! No network, no MIDI: the service and the hardware are fakes (`common`).

use crate::common::{mcp_session_midi, temp, texts, tool_call, ConfigHome, FakeHardware, FakeSynthHub, Fault};
use osc_bridge::midi_port::Midi;
use osc_bridge::synthub::take::find;
use serde_json::{json, Value};
use std::time::Duration;

/// A silent machine of one output that notes how long it is listened to.
#[derive(Default)]
struct Listened(Vec<Duration>);

impl Midi for Listened {
    fn outputs(&self) -> Vec<String> { vec!["Acme Box".into()] }
    fn send(&mut self, _: &str, _: &[Vec<u8>], _: &str) -> Result<(), String> { Ok(()) }
    fn received(&mut self, wait: Duration) -> Vec<(String, Vec<u8>)> {
        self.0.push(wait);
        Vec::new()
    }
}

/// How long the replies are listened for when the service asks for `asked` milliseconds.
fn waited(asked: u64) -> Duration {
    let lib = json!({ "synths": [{ "synth": "acme-box", "name": "Acme Box", "detect": [], "detect_wait_ms": asked }] });
    let mut midi = Listened::default();
    let _ = find(&mut midi, &lib, &|_, _| Ok(json!({ "found": [] })), None);
    midi.0[0]
}

#[test]
fn a_wait_the_service_asks_beyond_5_seconds_is_brought_back_to_5_seconds() {
    // The copy listens up to 300 ms beyond the wait asked for, for the replies to travel.
    for asked in [6_000, 60_000, u64::MAX] {
        let wait = waited(asked);
        assert!((Duration::from_secs(5)..=Duration::from_millis(5_300)).contains(&wait), "{asked} ms asked: {wait:?}");
    }
}

#[test]
fn a_shorter_wait_the_service_asks_is_followed_as_it_is() {
    for (asked, wait) in [(5_000, 5_300), (4_000, 4_300), (1_000, 1_300)] {
        assert_eq!(waited(asked), Duration::from_millis(wait), "{asked} ms asked");
    }
}

const FIRST: &str = "Acme Box:Acme Box MIDI 1 20:0";
const SECOND: &str = "Other Thing:Other Thing MIDI 1 24:0";
const FIRST_REPLY: [u8; 17] = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x21, 0x09, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0xF7];
const SECOND_REPLY: [u8; 17] = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x21, 0x09, 0x02, 0x00, 0x02, 0x00, 0x02, 0x00, 0x00, 0x00, 0xF7];
const DUMP_REQUEST: [u8; 4] = [0xF0, 0x7D, 0x01, 0xF7];
const SOUND: [u8; 4] = [0xF0, 0x7D, 0x02, 0xF7];
const DOWN: &str = "recognition is down for now";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

/// `take_sound` on two ports, each with a device that answers, the recognition of the replies in
/// `unrecognised` failing. A port in `unknown` has its reply recognised as no synth.
fn take_sound(unrecognised: &[[u8; 17]], unknown: bool) -> Value {
    let dir = temp("synth-search");
    let server = FakeSynthHub::start(dir.path(), None);
    {
        let mut canned = server.canned.lock().unwrap();
        canned.insert("/v1/librarian/request".into(), json!({ "request": hex(&DUMP_REQUEST) }));
        canned.insert("/v1/librarian/receive".into(),
            json!({ "part": true, "complete": true, "name": "Lead", "keep": hex(&SOUND) }));
        if unknown {
            canned.insert("/v1/librarian/recognize".into(), json!({ "found": [] }));
        }
    }
    for reply in unrecognised {
        server.faults.lock().unwrap().push(Fault { url: "/v1/librarian/recognize".into(), holding: hex(reply),
            status: 500, error: DOWN.into(), times: usize::MAX });
    }
    let hardware = FakeHardware::device(FIRST, &FIRST_REPLY).with_device(SECOND, &SECOND_REPLY)
        .with_answer(FIRST, FIRST, &DUMP_REQUEST, &SOUND)
        .with_answer(SECOND, SECOND, &DUMP_REQUEST, &SOUND);
    let call = tool_call(1, "take_sound", json!({ "file": dir.path().join("lead.syx"), "confirm_overwrite": true }));
    let home = ConfigHome::new();
    let mut replies = mcp_session_midi(&home, &hardware.opener(), &server.base, &dir.path().join("cache"), &[call]);
    replies.remove(0)
}

#[test]
fn a_synth_already_found_is_taken_when_the_recognition_of_another_port_fails() {
    for (unrecognised, found) in [(SECOND_REPLY, FIRST), (FIRST_REPLY, SECOND)] {
        let reply = take_sound(&[unrecognised], false);
        assert_ne!(reply["result"]["isError"], json!(true), "{reply}");
        assert_eq!(reply["result"]["structuredContent"]["port"], json!(found), "{reply}");
    }
}

#[test]
fn the_sound_taken_names_the_port_whose_recognition_failed_and_the_error() {
    for (unrecognised, lost) in [(SECOND_REPLY, SECOND), (FIRST_REPLY, FIRST)] {
        let reply = take_sound(&[unrecognised], false);
        assert_ne!(reply["result"]["isError"], json!(true), "{reply}");
        let said = reply["result"].to_string();
        assert!(said.contains(lost) && said.contains(DOWN), "{lost}: {reply}");
    }
}

#[test]
fn a_failed_recognition_with_no_synth_found_gives_the_services_error() {
    for (unrecognised, unknown) in [(&[FIRST_REPLY, SECOND_REPLY][..], false), (&[SECOND_REPLY][..], true)] {
        let reply = take_sound(unrecognised, unknown);
        let said = texts(&reply).join(" ");
        assert_eq!(reply["result"]["isError"], json!(true), "{reply}");
        assert!(said.contains(DOWN) && !said.contains("no synth"), "{reply}");
    }
}
