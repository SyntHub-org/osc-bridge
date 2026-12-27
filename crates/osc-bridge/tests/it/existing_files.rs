//! `take_sound` and `backup_presets` replace no file without `confirm_overwrite: true`: the
//! refusal names the file and comes before anything is asked of the device, and the write itself
//! refuses a file that appeared meanwhile.

use crate::common::{
    initialize, mcp_session_midi, temp, texts, tool_call, ConfigHome, FakeHardware, FakeSynthHub,
};
use osc_bridge::midi_port::{Midi, Opener};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

const PORT: &str = "Acme Box:Acme Box MIDI 1 20:0";
const REPLY: [u8; 17] = [
    0xF0, 0x7E, 0x7F, 0x06, 0x02, 0x00, 0x20, 0x6B, 0x02, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00,
    0xF7,
];
const DUMP_REQUEST: [u8; 4] = [0xF0, 0x7D, 0x01, 0xF7];
/// The Identity Request, sent without agreement: the take that asks only it needs none.
const IDENTITY: &str = "F0 7E 7F 06 01 F7";
const SOUND: [u8; 4] = [0xF0, 0x7D, 0x02, 0xF7];
const KEPT: &[u8] = b"the person's own file";

/// A librarian asking `request` of the synth.
fn hub(dir: &Path, request: &str) -> FakeSynthHub {
    let hub = FakeSynthHub::start(dir, None);
    let mut canned = hub.canned.lock().unwrap();
    canned.insert(
        "/v1/librarian/request".into(),
        json!({ "request": request }),
    );
    canned.insert(
        "/v1/librarian/receive".into(),
        json!({ "part": true, "complete": true, "name": "Lead", "keep": "F0 7D 02 F7" }),
    );
    drop(canned);
    hub
}

fn synth() -> FakeHardware {
    FakeHardware::device(PORT, &REPLY).with_answer(PORT, PORT, &DUMP_REQUEST, &SOUND)
}

fn take(open: Opener, hub: &FakeSynthHub, dir: &Path, args: Value) -> Value {
    let home = ConfigHome::new();
    let replies = mcp_session_midi(
        &home,
        open,
        &hub.base,
        &dir.join("cache"),
        &[initialize(), tool_call(1, "take_sound", args)],
    );
    replies.into_iter().find(|r| r["id"] == 1).unwrap()
}

fn failed(reply: &Value) -> bool {
    reply.get("error").is_some() || reply["result"]["isError"] == json!(true)
}

fn said(reply: &Value) -> String {
    format!("{} {}", reply["error"]["message"], texts(reply).join(" "))
}

fn existing(dir: &Path) -> PathBuf {
    let file = dir.join("lead.syx");
    std::fs::write(&file, KEPT).unwrap();
    file
}

#[test]
fn take_sound_over_an_existing_file_leaves_it_and_asks_the_device_nothing() {
    let dir = temp("existing-take");
    let hub = hub(dir.path(), IDENTITY);
    let file = existing(dir.path());
    let hardware = FakeHardware::device(PORT, &REPLY);
    let reply = take(
        &hardware.opener(),
        &hub,
        dir.path(),
        json!({ "file": file }),
    );
    assert!(failed(&reply), "{reply}");
    assert!(said(&reply).contains("confirm_overwrite"), "{reply}");
    assert!(
        said(&reply).contains("lead.syx"),
        "the refusal names the file: {reply}"
    );
    assert!(
        hardware.sent_messages().is_empty(),
        "nothing is asked of the device: {:?}",
        hardware.sent_messages()
    );
    assert_eq!(std::fs::read(&file).unwrap(), KEPT);
}

#[test]
fn take_sound_over_an_existing_file_replaces_it_with_the_agreement() {
    let dir = temp("existing-take-agreed");
    let hub = hub(dir.path(), "F0 7D 01 F7");
    let file = existing(dir.path());
    let hardware = synth();
    let reply = take(
        &hardware.opener(),
        &hub,
        dir.path(),
        json!({ "file": file, "confirm_overwrite": true }),
    );
    assert!(!failed(&reply), "{reply}");
    assert_eq!(std::fs::read(&file).unwrap(), SOUND);
}

/// Ports where the file appears once the device is asked, between the check and the write.
struct Appearing {
    inner: Box<dyn Midi>,
    file: PathBuf,
}

impl Midi for Appearing {
    fn outputs(&self) -> Vec<String> {
        self.inner.outputs()
    }
    fn send(&mut self, port: &str, messages: &[Vec<u8>], why: &str) -> Result<(), String> {
        std::fs::write(&self.file, KEPT).unwrap();
        self.inner.send(port, messages, why)
    }
    fn received(&mut self, wait: Duration) -> Vec<(String, Vec<u8>)> {
        self.inner.received(wait)
    }
}

#[test]
fn take_sound_leaves_a_file_that_appeared_before_it_wrote_and_names_it() {
    let dir = temp("existing-take-race");
    let hub = hub(dir.path(), IDENTITY);
    let file = dir.path().join("lead.syx");
    let hardware = FakeHardware::device(PORT, &REPLY);
    let open = || -> anyhow::Result<Box<dyn Midi>> {
        Ok(Box::new(Appearing {
            inner: hardware.opener()()?,
            file: file.clone(),
        }))
    };
    let reply = take(&open, &hub, dir.path(), json!({ "file": file }));
    assert!(failed(&reply), "{reply}");
    assert!(said(&reply).contains("lead.syx"), "{reply}");
    assert_eq!(std::fs::read(&file).unwrap(), KEPT);
}

/// Acme's driver, as the catalogue the server is given holds it.
fn catalogue(root: &Path) {
    crate::common::files(
        root,
        &[(
            "acme/box.json",
            r#"{"$schema":"https://w3id.org/osd/0.6/device.schema.json",
        "device":{"name":"Box","vendor":"Acme","osc_prefix":"/box"},"midi_out":{"default_channel":0},
        "programs":{"banks":[{"name":"User","msb":0,"size":8,"writable":true}]}}"#,
        )],
    );
}

fn backup(root: &Path, file: &Path) -> Value {
    let opts = osc_bridge::mcp::McpOptions {
        devices_dir: Some(root.to_path_buf()),
        default_target: "127.0.0.1:9".parse().unwrap(),
        tier_order: osc_bridge::synthub::catalogue::tier_rank,
        detect_mode: None,
    };
    let call = tool_call(
        1,
        "backup_presets",
        json!({ "device": "acme/box", "in_port": "no-such-port", "file": file }),
    );
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(
        opts,
        format!("{call}\n").as_bytes(),
        &mut out,
        &crate::common::refusing("existing_files"),
    )
    .unwrap();
    let reply: Value =
        serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap();
    reply
}

#[test]
fn backup_presets_over_an_existing_file_refuses_before_it_opens_a_port_and_names_the_file() {
    let dir = temp("existing-backup");
    catalogue(dir.path());
    let file = existing(dir.path());
    let reply = backup(dir.path(), &file);
    assert!(failed(&reply), "{reply}");
    assert!(said(&reply).contains("confirm_overwrite"), "{reply}");
    assert!(said(&reply).contains("lead.syx"), "{reply}");
    assert_eq!(std::fs::read(&file).unwrap(), KEPT);
}

#[test]
fn backup_presets_to_a_new_path_asks_for_no_agreement() {
    let dir = temp("existing-backup-new");
    catalogue(dir.path());
    let reply = backup(dir.path(), &dir.path().join("new.syx"));
    assert!(!said(&reply).contains("confirm_overwrite"), "{reply}");
}
