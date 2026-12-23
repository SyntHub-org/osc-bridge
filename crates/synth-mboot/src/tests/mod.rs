//! The installations of synth-mboot, played with a simulated FM-1 (tests/common) and a list of
//! fabricated firmwares, which only `start_with` takes.
//!
//! The shapes these tests read, beside those of docs/INTERFACE.md:
//! - `Admitted { sha256, version, identity, date }`, each a `&'static str`;
//! - `Job::Firmware { package: Vec<u8>, sha256: String, model: String }`,
//!   `Job::Return { copy: Copy }`, `Job::Resume { bytes: Vec<u8>, before: Copy }`;
//! - `Outputs { messages: Vec<synth_core::MidiMessage>, wake, consent, copy, awaits_port: bool,
//!   progress, found, end }`, the others `Option`, `Copy: Clone`;
//! - `Consent { id: ConsentId, warnings: Vec<Warning> }`;
//! - `Found { identity: Option<String>, stage: Option<StageFound { version: String, chip: u32,
//!   unique_id: [u8; 8] }> }`;
//! - `Fault { kind: FaultKind, expected, found: Option<String>, state: State }`;
//! - `State`: `NothingSent`, `StageInterrupted`, `StageRunning`, `PartlyWritten`, `NotReturned`,
//!   `OtherIdentity`;
//! - `Warning`: `OtherModel { package, in_place }`, `DataElsewhere`,
//!   `ResourceNotWritten { name, why: NotWritten }`,
//!   `ResourceReplaces { name, ranges: Vec<(u32, u32)>, areas: Vec<Area> }` (ends excluded),
//!   `LoaderNotRestored`.

#[path = "../../tests/common/mod.rs"]
mod common;
mod install;
mod refusals;
mod resume;
mod silences;
mod stops;
mod warnings;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use common::{Device, Sent};

use crate::*;

/// SHA-256 and length of the image the web page of M-Flasher builds (tests/fixtures/README.md).
const PLAIN_IMAGE: (usize, &str) = (
    21504,
    "2495061abcfb3345ad1a5c5ce14d2c23d18bd946c9fef6caee379ed5c054da26",
);
const RETURN_IMAGE: (usize, &str) = (
    21504,
    "1c3ce72c36c346557fb5643f13adbd7a3c72d298d4273928a536a4019d758fe9",
);
/// The bytes of the two stage packages, without their identity markers.
const PLAIN_STAGE: (usize, &str) = (
    9248,
    "8e3a8bb8e055eda38bc54040cb970acd75baea0dad76f3edb27577fabc60c535",
);
const LISTED_STAGE: (usize, &str) = (
    9280,
    "05efe72b4dcc04bcb5624498d3bd8b5e6349a63c43a7892315825c52e9a6b749",
);

/// Each fixture package is admitted, under the identity the list gives for it.
const LISTED: [(&str, &str); 7] = [
    ("plain", "FM-1_967"),
    ("mini", "FM-1_966"),
    ("elsewhere", "FM-1_965"),
    ("resource-unplaced", "FM-1_964"),
    ("resource-inside", "FM-1_963"),
    ("resource-replaces", "FM-1_962"),
    ("other-key", "FM-1_961"),
];

fn leak(text: String) -> &'static str {
    Box::leak(text.into_boxed_str())
}

fn admitted_with(more: &[(Vec<u8>, &str)]) -> Vec<Admitted> {
    LISTED
        .iter()
        .map(|&(name, identity)| (common::package(name), identity))
        .chain(more.iter().cloned())
        .map(|(package, identity)| Admitted {
            sha256: leak(common::sha(&package)),
            version: "test",
            identity: leak(identity.into()),
            date: "2026-12-23",
        })
        .collect()
}

fn identity_of(name: &str) -> &'static str {
    LISTED.iter().find(|(n, _)| *n == name).unwrap().1
}

fn job_of(package: Vec<u8>, model: &str) -> Job {
    Job::Firmware {
        sha256: common::sha(&package),
        package,
        model: model.into(),
    }
}

fn job(name: &str) -> Job {
    job_of(
        common::package(name),
        if name == "mini" { "MiniFM" } else { "FM-1" },
    )
}

/// Probes the device, as the host does before an installation.
fn probe(device: &mut Device) -> Found {
    let mut now = Instant::now();
    let (mut probe, mut out) = Probe::start(now);
    let mut inbox = VecDeque::new();
    for _ in 0..1000 {
        if let Some(found) = out.found {
            return found;
        }
        inbox.extend(out.messages.iter().filter_map(|m| device.hear(&m.0)));
        out = match inbox.pop_front() {
            Some(reply) => {
                now += Duration::from_millis(1);
                probe.receive(&reply, now)
            }
            None => {
                now = now.max(out.wake.expect("the probe waits for nothing"));
                probe.poll(now)
            }
        };
    }
    panic!("the probe does not end");
}

/// An installation and the host that carries it, with a clock of its own.
struct Run {
    install: Install,
    device: Device,
    now: Instant,
    /// Each message of the computer, with its instant.
    log: Vec<(Instant, Vec<u8>)>,
    inbox: VecDeque<Vec<u8>>,
    /// What the port loses or damages on the way to the computer.
    damage: Box<dyn FnMut(Vec<u8>) -> Option<Vec<u8>>>,
    /// Whether the port that left comes back.
    port_returns: bool,
    wake: Option<Instant>,
    awaits_port: bool,
    consents: Vec<Consent>,
    copy: Option<Copy>,
    copied_at: Option<Instant>,
    end: Option<End>,
    ended_at: Option<Instant>,
}

impl Run {
    fn start(job: Job, device: Device) -> Result<Run, Fault> {
        Run::start_listed(&admitted_with(&[]), job, device)
    }

    fn start_listed(admitted: &[Admitted], job: Job, mut device: Device) -> Result<Run, Fault> {
        let found = probe(&mut device);
        let now = Instant::now();
        let (install, out) = start_with(admitted, job, &found, now)?;
        let mut run = Run {
            install,
            device,
            now,
            log: Vec::new(),
            inbox: VecDeque::new(),
            damage: Box::new(Some),
            port_returns: true,
            wake: None,
            awaits_port: false,
            consents: Vec::new(),
            copy: None,
            copied_at: None,
            end: None,
            ended_at: None,
        };
        run.take(out);
        Ok(run)
    }

    fn take(&mut self, out: Outputs) {
        for message in &out.messages {
            self.log.push((self.now, message.0.clone()));
            if let Some(reply) = self.device.hear(&message.0) {
                if let Some(reply) = (self.damage)(reply) {
                    self.inbox.push_back(reply);
                }
            }
        }
        self.wake = out.wake;
        self.awaits_port = out.awaits_port;
        if let Some(consent) = out.consent {
            if self.consents.iter().all(|c| c.id != consent.id) {
                self.consents.push(consent);
            }
        }
        if out.copy.is_some() {
            self.copy = out.copy;
            self.copied_at = Some(self.now);
        }
        if out.end.is_some() && self.end.is_none() {
            self.end = out.end;
            self.ended_at = Some(self.now);
        }
    }

    /// One thing happens: a reply arrives, the port comes back, or the wake time.
    fn step(&mut self) {
        let out = if let Some(reply) = self.inbox.pop_front() {
            self.now += Duration::from_millis(1);
            self.install.receive(&reply, self.now)
        } else if self.awaits_port && self.port_returns && self.device.returning.is_some() {
            self.now += Duration::from_secs(2);
            self.device.come_back();
            self.install.arrived(self.now)
        } else {
            let wake = self.wake.expect("the installation waits for nothing");
            self.now = self.now.max(wake);
            self.install.poll(self.now)
        };
        self.take(out);
    }

    /// Steps until `done`, or the end.
    fn until(&mut self, done: impl Fn(&Run) -> bool) {
        let started = self.now;
        for _ in 0..100_000 {
            if done(self) || self.end.is_some() {
                return;
            }
            assert!(
                self.now - started < Duration::from_secs(3600),
                "a wait without a bound"
            );
            self.step();
        }
        panic!("the installation does not end");
    }

    fn answer(&mut self, consent: usize, given: bool) {
        let id = self.consents[consent].id;
        let out = self.install.consent(id, given, self.now);
        self.take(out);
    }

    fn keep(&mut self) {
        let out = self.install.copy_kept(self.now);
        self.take(out);
    }

    fn stop(&mut self) {
        let out = self.install.stop();
        self.take(out);
    }

    fn send_fails(&mut self) {
        let out = self.install.send_failed("the port is gone".into());
        self.take(out);
    }

    /// From the first consent to the copy.
    fn copy_made(&mut self) {
        self.answer(0, true);
        self.until(|r| r.copy.is_some());
        assert!(self.copy.is_some(), "no copy: {:?}", self.end);
    }

    /// From the first consent to the second consent request.
    fn second_consent(&mut self) {
        self.copy_made();
        self.keep();
        self.until(|r| r.consents.len() == 2);
        assert_eq!(self.consents.len(), 2, "no second consent: {:?}", self.end);
    }

    fn finish(&mut self) -> End {
        self.until(|_| false);
        self.end.clone().unwrap()
    }

    /// Both consents given and the copy kept.
    fn full(&mut self) -> End {
        self.second_consent();
        self.answer(1, true);
        self.finish()
    }

    /// Until the device holds `bytes` of the image being written.
    fn image_reaches(&mut self, bytes: usize) {
        self.until(|r| {
            r.device.mode == common::Mode::Stage
                && r.device
                    .upload
                    .as_ref()
                    .is_some_and(|u| u.data.len() >= bytes)
        });
        assert!(self.end.is_none(), "ended early: {:?}", self.end);
    }

    fn sent(&self) -> Vec<(Instant, Sent)> {
        self.log
            .iter()
            .map(|(at, message)| (*at, common::sent(message)))
            .collect()
    }

    /// The instants of the messages that `wanted` matches.
    fn times(&self, wanted: impl Fn(&Sent) -> bool) -> Vec<Instant> {
        self.sent()
            .into_iter()
            .filter(|(_, s)| wanted(s))
            .map(|(at, _)| at)
            .collect()
    }
}

fn package_sum(bytes: &[u8]) -> (usize, String) {
    (bytes.len(), common::sha(bytes))
}

fn image(expected: (usize, &str)) -> (usize, String) {
    (expected.0, expected.1.into())
}

/// The fault an installation ends on.
fn failed(end: End) -> Fault {
    match end {
        End::Failed(fault) => fault,
        other => panic!("not a fault: {other:?}"),
    }
}
