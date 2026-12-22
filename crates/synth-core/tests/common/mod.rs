//! What the tests of the writes share: descriptors read by `osd`, the messages of the two
//! protocols, and a host that keeps what `Write` gives back.

use std::time::{Duration, Instant};

use osd::{Coding, Descriptor, Kind};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use synth_core::{
    Consent, End, Fault, Host, Identity, Job, MidiMessage, Outputs, Progress, StartingFirmware,
    Write,
};

pub const HOST: Host = Host { usb_identity: true };
pub const BLIND_HOST: Host = Host {
    usb_identity: false,
};
pub const HEADER: [u8; 3] = [1, 2, 3];
/// The addresses that end the two passes of the block-request sheets.
pub const PASSES: [u32; 2] = [5000, 6000];
/// What the computer sends to put the device in its loader.
pub const ENTER: [u8; 4] = [0xF0, 0x7D, 9, 0xF7];
pub const IDENTITY_REQUEST: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7];
pub const USB: Identity = Identity::Usb {
    vendor_id: 4660,
    product_id: 22136,
};

/// A file of `n` bytes that all differ from their neighbours.
pub fn file(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 251) as u8).collect()
}

/// A file of `n` bytes of 7 bits, sendable as they are in a SysEx message.
pub fn text_file(n: usize) -> Vec<u8> {
    (0..n).map(|i| b'a' + (i % 26) as u8).collect()
}

pub fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn usb_expect() -> Value {
    json!({"usb": {"vendor_id": 4660, "product_id": 22136}})
}

pub fn midi_expect() -> Value {
    json!({"midi": {"manufacturerId": [125], "family": [1, 2], "member": [3, 4]}})
}

pub fn maker_expect() -> Value {
    json!({"midi": {"request": [240, 125, 32, 247], "unpack": "lsb_8to7",
                    "reply": [1, "any", 3], "reply_text": "BOOT"}})
}

/// The install of `midi-block-request`, two passes, the loader announced as `expect`.
pub fn block_install(expect: Value) -> Value {
    json!({
        "protocol": "midi-block-request",
        "block_request": {"header": HEADER, "end_addresses": PASSES},
        "enter": {"send": ENTER, "expect": expect}
    })
}

pub fn steps() -> Value {
    json!([
        {"step": "open", "send": [240, 125, 1, {"file": "size", "as": "decimal"}, 247],
         "reply": [240, 125, 2], "reply_timeout_ms": 500},
        {"step": "write", "chunk_bytes": 4, "coding": "none", "delay_ms": 5,
         "send": [240, 125, 3, {"file": "offset", "as": "decimal"}, 0, {"file": "chunk"}, 247],
         "reply": [240, 125, 2], "reply_timeout_ms": 500},
        {"step": "close", "send": [240, 125, 4, 247]}
    ])
}

pub fn steps_install(steps: Value) -> Value {
    json!({"protocol": "midi-steps", "midi_steps": steps, "enter": {"expect": usb_expect()}})
}

/// The sheet of a firmware for `Example Demo-1` whose published file is `published`.
pub fn sheet(published: &[u8], install: Value) -> Value {
    json!({
        "$schema": "https://w3id.org/osd/0.8/firmware.schema.json",
        "name": "Demo Loader", "version": "2.0",
        "targets": [{"device": {"vendor": "Example", "model": "Demo-1"}}],
        "release": {"url": "https://example.org/demo.bin", "sha256": sha(published)},
        "install": install
    })
}

pub fn read(doc: &Value) -> osd::Firmware {
    let text = doc.to_string();
    match osd::read(&text, Kind::Firmware) {
        Ok(Descriptor::Firmware(f)) => *f,
        other => panic!("not a firmware: {other:?}\n{text}"),
    }
}

pub fn demo_device() -> osd::ForDevice {
    read(&sheet(b"x", json!({}))).targets.unwrap()[0]
        .device
        .clone()
}

pub fn other_device() -> osd::ForDevice {
    let mut d = demo_device();
    d.model = "Other-9".into();
    d
}

/// The write of the firmware `doc` on `Example Demo-1`, running `Stock` 1.0.
pub fn job(doc: &Value) -> Job {
    Job::Firmware {
        firmware: read(doc),
        device: demo_device(),
        installed: running("Stock", "1.0"),
    }
}

pub fn running(name: &str, version: &str) -> StartingFirmware {
    StartingFirmware::Read {
        name: name.into(),
        version: version.into(),
    }
}

pub fn file_job(steps: Value) -> Job {
    let firmware = read(&sheet(b"x", steps_install(steps)));
    Job::File {
        steps: firmware.install.unwrap().midi_steps.unwrap(),
        path: "Names/Box.midnam".into(),
        device: demo_device(),
    }
}

/// The fault of a write refused at its start.
pub fn refusal(job: Job, file: &[u8], host: Host) -> Fault {
    match Write::start(job, file, host) {
        Ok(_) => panic!("the write was accepted"),
        Err(fault) => fault,
    }
}

/// A host that keeps everything the write gave back, and the time it feeds it.
pub struct Rig {
    pub write: Write,
    pub now: Instant,
    pub sent: Vec<Vec<u8>>,
    pub consent: Option<Consent>,
    pub expect: Option<osd::ExpectedIdentity>,
    pub progress: Option<Progress>,
    pub wake: Option<Instant>,
    pub end: Option<End>,
}

impl Rig {
    /// Started and polled once, no answer given to the consent request.
    pub fn start(job: Job, file: &[u8], host: Host) -> Rig {
        let write = match Write::start(job, file, host) {
            Ok(write) => write,
            Err(fault) => panic!("the write was refused: {fault:?}"),
        };
        let mut rig = Rig {
            write,
            now: Instant::now(),
            sent: vec![],
            consent: None,
            expect: None,
            progress: None,
            wake: None,
            end: None,
        };
        rig.poll();
        rig
    }

    /// Started, the consent given.
    pub fn consented(job: Job, file: &[u8]) -> Rig {
        let mut rig = Rig::start(job, file, HOST);
        rig.answer_consent(true);
        rig
    }

    pub fn see(&mut self, out: Outputs) {
        self.sent.extend(out.messages.into_iter().map(|m| m.0));
        self.consent = out.consent.or(self.consent.take());
        self.expect = out.expect.or(self.expect.take());
        self.progress = out.progress.or(self.progress.take());
        self.wake = out.wake;
        self.end = out.end.or(self.end.take());
    }

    pub fn answer_consent(&mut self, given: bool) {
        let id = self.consent.as_ref().expect("a consent request").id;
        let out = self.write.consent(id, given);
        self.see(out);
        self.poll();
    }

    pub fn poll(&mut self) {
        let out = self.write.poll(self.now);
        self.see(out);
    }

    pub fn after(&mut self, ms: u64) {
        self.now += Duration::from_millis(ms);
        self.poll();
    }

    pub fn receive(&mut self, message: &[u8]) {
        let out = self.write.receive(MidiMessage(message.to_vec()), self.now);
        self.see(out);
        self.poll();
    }

    pub fn arrived(&mut self, identity: Identity) {
        let out = self.write.arrived(identity, self.now);
        self.see(out);
        self.poll();
    }

    pub fn stop(&mut self) {
        let out = self.write.stop();
        self.see(out);
    }

    /// The messages given since the last call.
    pub fn take(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.sent)
    }

    pub fn failure(&self) -> &Fault {
        match &self.end {
            Some(End::Failed(fault)) => fault,
            other => panic!("the write did not fail: {other:?}"),
        }
    }

    /// The device asks, the computer answers: what was sent for this request.
    pub fn ask(&mut self, address: u32, length: u32) -> Vec<Vec<u8>> {
        self.take();
        self.receive(&request(address, length));
        self.take()
    }

    /// The request that ends the pass `n`, answered.
    pub fn end_pass(&mut self, n: usize) {
        assert_eq!(self.ask(PASSES[n], 8), [response(PASSES[n], b"success\0")]);
    }
}

fn body(header: &[u8], address: u32, length: u32, data: &[u8]) -> Vec<u8> {
    let mut body = header.to_vec();
    body.extend(&(8 + data.len() as u32).to_le_bytes()[..3]);
    let from = body.len();
    body.push(0);
    body.extend(address.to_le_bytes());
    body.extend(&length.to_le_bytes()[..3]);
    body.extend_from_slice(data);
    let sum = body[from..].iter().fold(0u8, |a, b| a.wrapping_add(*b));
    body.push(!sum);
    body
}

/// F0, the bytes coded `bits7_lsb_first`, F7.
pub fn coded(bytes: &[u8]) -> Vec<u8> {
    let mut message = vec![0xF0];
    message.extend(osd::encode_chunk(Coding::Bits7LsbFirst, bytes));
    message.push(0xF7);
    message
}

/// The request of the device: no data.
pub fn request(address: u32, length: u32) -> Vec<u8> {
    coded(&body(&HEADER, address, length, &[]))
}

pub fn response(address: u32, data: &[u8]) -> Vec<u8> {
    coded(&body(&HEADER, address, data.len() as u32, data))
}

/// A request that the loader of another product would send.
pub fn foreign_request(address: u32, length: u32) -> Vec<u8> {
    coded(&body(&[9, 9, 9], address, length, &[]))
}

/// A request whose check byte is wrong.
pub fn damaged_request(address: u32, length: u32) -> Vec<u8> {
    let mut bytes = body(&HEADER, address, length, &[]);
    *bytes.last_mut().unwrap() ^= 1;
    coded(&bytes)
}

/// The reply to the Universal Identity Request of the maker `maker`.
pub fn identity_reply(maker: u8) -> Vec<u8> {
    vec![
        0xF0, 0x7E, 0x00, 0x06, 0x02, maker, 1, 2, 3, 4, 0, 0, 0, 1, 0xF7,
    ]
}
