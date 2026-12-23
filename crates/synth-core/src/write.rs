//! A write of a file or of a firmware into a device, fed by its host: it takes the consent,
//! the messages of the device, the identity it announces and the time, and returns the messages
//! to send. It performs no I/O and reads no clock.

mod blocks;
mod checks;
mod identity;
mod steps;

use std::time::{Duration, Instant};

pub use self::blocks::{BlockAnswer, BlockTransfer, Payload};
use self::steps::{Reply, Run};

/// How long after a request of identity the next one goes, while no reply matches.
const IDENTITY_REPEAT: Duration = Duration::from_millis(1000);

/// One MIDI message, its bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiMessage(pub Vec<u8>);

/// What the host of a write is able to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Host {
    /// Whether it reads the USB identity of a device that comes back.
    pub usb_identity: bool,
}

/// The identity of a device that came back, as the host sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Identity {
    Usb {
        vendor_id: u16,
        product_id: u16,
    },
    /// Its MIDI ports are back: the write asks it who it is.
    Midi,
}

/// The firmware a device runs before a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartingFirmware {
    Read { name: String, version: String },
    Unreadable,
}

/// What is written.
#[derive(Debug, Clone)]
pub enum Job {
    /// A firmware, by its sheet, on a device that runs `installed`.
    Firmware {
        firmware: osd::Firmware,
        device: osd::ForDevice,
        installed: StartingFirmware,
    },
    /// The way back to the firmware of the maker: its sheet, and the `install.revert` of the
    /// installed firmware, whose sum judges the file.
    Revert {
        official: osd::Firmware,
        revert: osd::StockFirmware,
        device: osd::ForDevice,
    },
    /// A file written by the steps of a descriptor.
    File {
        steps: Vec<osd::Step>,
        path: String,
        device: osd::ForDevice,
    },
}

/// Names one request of consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConsentId(u64);

/// What the descriptor says of a backup before the write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupStatus {
    NoneDescribed,
    /// A backup is described; the write does not make it.
    DescribedNotDone,
}

/// The request of the consent of the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Consent {
    pub id: ConsentId,
    pub backup: BackupStatus,
}

/// How far the write went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// The bytes of the file the device received, up to the furthest.
    pub written: usize,
    pub total: usize,
    /// When the device last asked for a block.
    pub last_request: Option<Instant>,
}

/// How a write ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Done,
    Failed(Fault),
    /// Stopped by the caller; `written` says the device is partly written.
    Stopped {
        written: bool,
    },
}

/// Why a write is refused or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    ChecksumMismatch,
    DeviceNotTargeted,
    LoaderMismatch,
    RevertMismatch,
    /// The person, the device or the descriptor refuses the write.
    WriteRefused,
    WriteTimeout,
    StartingFirmwareMismatch,
    UsbIdentityUnreadable,
    /// The host could not send a message.
    SendFailed,
}

/// A typed fault of a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    /// What was awaited, when it exists.
    pub expected: Option<String>,
    /// What came instead, when it exists.
    pub found: Option<String>,
    /// Whether something was already written into the device.
    pub written: bool,
    /// The step of a write by steps at which it failed.
    pub step: Option<osd::StepKind>,
    /// Why the close message that should follow this fault could not be built.
    pub close_unbuilt: Option<String>,
}

impl Fault {
    fn new(kind: FaultKind, expected: Option<String>, found: Option<String>) -> Fault {
        Fault {
            kind,
            expected,
            found,
            written: false,
            step: None,
            close_unbuilt: None,
        }
    }

    fn refused(why: impl Into<String>) -> Fault {
        Fault::new(FaultKind::WriteRefused, None, Some(why.into()))
    }
}

/// What a call gives back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outputs {
    /// The messages to send, in order.
    pub messages: Vec<MidiMessage>,
    /// When to call `poll` next, at the latest.
    pub wake: Option<Instant>,
    /// Whether the time of `wake` bounds the wait for a reply of the device.
    pub awaiting_reply: bool,
    /// The consent awaited: nothing is sent until `consent` answers it.
    pub consent: Option<Consent>,
    /// The identity awaited: the host answers by `arrived`.
    pub expect: Option<osd::ExpectedIdentity>,
    pub progress: Option<Progress>,
    /// Given once, when the write ends.
    pub end: Option<End>,
}

/// How the file goes into the device.
#[derive(Debug)]
enum Protocol {
    Steps(Run),
    /// The transfer, and the consent it awaits: the write asks the person, and passes the answer.
    Blocks(BlockTransfer, ConsentId),
}

#[derive(Debug)]
enum Phase {
    Consent,
    /// `enter.send` is to go, when the device has one.
    Enter,
    /// The identity of the loader is awaited. `ask` is the time of the last request of it, once
    /// the ports are back.
    Identity {
        ask: Option<Option<Instant>>,
    },
    /// The pause `enter.wait_ms` asks when no identity is awaited.
    Pause {
        ms: u64,
        until: Option<Instant>,
    },
    Transfer,
    Over,
}

/// The install of the descriptor, as far as the write plays it.
#[derive(Debug, Default)]
struct Entry {
    send: Option<Vec<u8>>,
    wait_ms: u64,
    expect: Option<osd::ExpectedIdentity>,
}

/// One write on its way into a device.
#[derive(Debug)]
pub struct Write {
    file: Vec<u8>,
    backup: BackupStatus,
    entry: Entry,
    protocol: Protocol,
    phase: Phase,
    /// The bytes of the file the device received, up to the furthest.
    reached: usize,
    /// Whether the device was modified.
    written: bool,
    last_request: Option<Instant>,
    /// Whether the write ended well.
    done: bool,
}

const CONSENT: ConsentId = ConsentId(1);

impl Write {
    /// Judges the job before any message: nothing is written on a fault.
    pub fn start(job: Job, file: &[u8], host: Host) -> Result<Write, Fault> {
        checks::judge(job, file, host)
    }

    /// The answer of the person. The write starts at the next `poll`.
    pub fn consent(&mut self, id: ConsentId, given: bool) -> Outputs {
        if !matches!(self.phase, Phase::Consent) || id != CONSENT {
            return Outputs::default();
        }
        if let Protocol::Blocks(transfer, asked) = &mut self.protocol {
            transfer.consent(*asked, given);
        }
        if !given {
            let fault = Fault::refused("the person refused the write");
            return self.fail(fault, Vec::new());
        }
        self.phase = Phase::Enter;
        self.outputs(Vec::new())
    }

    /// Gives what is due at `now`: one message at most.
    pub fn poll(&mut self, now: Instant) -> Outputs {
        self.advance(now)
    }

    /// A message of the device. One that is not awaited is ignored.
    pub fn receive(&mut self, message: MidiMessage, now: Instant) -> Outputs {
        let bytes = message.0;
        match &self.phase {
            Phase::Identity { ask: Some(_) } => self.identity_reply(&bytes, now),
            Phase::Transfer => match &mut self.protocol {
                Protocol::Steps(run) => match run.receive(&bytes, &self.file, now) {
                    Ok(Reply::Ignored) => self.outputs(Vec::new()),
                    Ok(Reply::Taken) => self.advance(now),
                    Err(fault) => self.fail_step(fault),
                },
                Protocol::Blocks(transfer, _) => match transfer.receive(MidiMessage(bytes)) {
                    Ok(BlockAnswer::Ignored) => self.outputs(Vec::new()),
                    Ok(BlockAnswer::Block {
                        message, reached, ..
                    }) => {
                        self.last_request = Some(now);
                        self.written = true;
                        self.reached = self.reached.max(reached);
                        self.outputs(vec![message])
                    }
                    Ok(BlockAnswer::PassOver { message, last }) => {
                        self.last_request = Some(now);
                        self.written = true;
                        if last {
                            self.end(End::Done, vec![message])
                        } else {
                            self.phase = Phase::Identity { ask: None };
                            self.outputs(vec![message])
                        }
                    }
                    Err(fault) => self.fail(fault, Vec::new()),
                },
            },
            _ => self.outputs(Vec::new()),
        }
    }

    /// The device came back and announces `identity`.
    pub fn arrived(&mut self, identity: Identity, now: Instant) -> Outputs {
        if !matches!(self.phase, Phase::Identity { ask: None }) {
            return Outputs::default();
        }
        let Some(expect) = &self.entry.expect else {
            return Outputs::default();
        };
        match (identity, &expect.usb, &expect.midi) {
            (
                Identity::Usb {
                    vendor_id,
                    product_id,
                },
                Some(usb),
                _,
            ) if (usb.vendor_id, usb.product_id) == (vendor_id, product_id) => {
                self.identified();
            }
            (Identity::Midi, _, Some(_)) => {
                self.phase = Phase::Identity { ask: Some(None) };
            }
            _ => {
                let fault = self.loader_mismatch(format!("{identity:?}"));
                return self.fail(fault, Vec::new());
            }
        }
        self.advance(now)
    }

    /// The host could not send the last message given: the write fails there.
    pub fn send_failed(&mut self, why: &str) -> Outputs {
        // The message that ends a write may be the one that did not go; after a failure or a
        // stop, the write has nothing more to say.
        if matches!(self.phase, Phase::Over) && !self.done {
            return Outputs::default();
        }
        self.done = false;
        if let Protocol::Steps(run) = &mut self.protocol {
            run.send_failed();
        }
        self.fail_step(Fault::new(
            FaultKind::SendFailed,
            None,
            Some(why.to_string()),
        ))
    }

    /// The caller stops the write: nothing more is sent.
    pub fn stop(&mut self) -> Outputs {
        if matches!(self.phase, Phase::Over) {
            return Outputs::default();
        }
        let written = self.written;
        self.end(End::Stopped { written }, Vec::new())
    }

    fn loader_mismatch(&self, found: String) -> Fault {
        let expected = self.entry.expect.as_ref().map(identity::describe);
        Fault::new(FaultKind::LoaderMismatch, expected, Some(found))
    }

    fn identity_reply(&mut self, bytes: &[u8], now: Instant) -> Outputs {
        let Some(midi) = self.entry.expect.as_ref().and_then(|e| e.midi.as_ref()) else {
            return self.outputs(Vec::new());
        };
        match identity::judge(midi, bytes) {
            identity::Verdict::Match => {
                self.identified();
                self.advance(now)
            }
            identity::Verdict::Other => {
                let fault = self.loader_mismatch(format!("{bytes:02X?}"));
                self.fail(fault, Vec::new())
            }
            identity::Verdict::Ignored => self.outputs(Vec::new()),
        }
    }

    /// The loader is the awaited one: what follows it.
    fn identified(&mut self) {
        self.phase = match self.protocol {
            // The device restarted: `enter.send` sends it into its loader for the next pass.
            Protocol::Blocks(..) => Phase::Enter,
            Protocol::Steps(_) => Phase::Transfer,
        };
    }

    fn advance(&mut self, now: Instant) -> Outputs {
        loop {
            match &mut self.phase {
                Phase::Consent | Phase::Over => return self.outputs(Vec::new()),
                Phase::Enter => {
                    let send = self.entry.send.clone();
                    self.phase = match &self.protocol {
                        Protocol::Blocks(..) => Phase::Transfer,
                        Protocol::Steps(_) if self.entry.expect.is_some() => {
                            Phase::Identity { ask: None }
                        }
                        Protocol::Steps(_) => Phase::Pause {
                            ms: self.entry.wait_ms,
                            until: None,
                        },
                    };
                    if let Some(message) = send {
                        let mut out = self.outputs(vec![MidiMessage(message)]);
                        if matches!(self.phase, Phase::Pause { .. }) {
                            out.wake = Some(now);
                        }
                        return out;
                    }
                }
                Phase::Identity { ask: None } => return self.outputs(Vec::new()),
                Phase::Identity { ask: Some(last) } => {
                    let due = last.is_none_or(|at| now >= at + IDENTITY_REPEAT);
                    if due {
                        *last = Some(now);
                    }
                    let next = last.map(|at| at + IDENTITY_REPEAT);
                    let request = self
                        .entry
                        .expect
                        .as_ref()
                        .and_then(|e| e.midi.as_ref())
                        .filter(|_| due)
                        .map(|midi| MidiMessage(identity::request(midi)));
                    let mut out = self.outputs(request.into_iter().collect());
                    out.wake = next;
                    return out;
                }
                Phase::Pause { ms, until } => {
                    let end = *until.get_or_insert(now + Duration::from_millis(*ms));
                    if now < end {
                        let mut out = self.outputs(Vec::new());
                        out.wake = Some(end);
                        return out;
                    }
                    self.phase = Phase::Transfer;
                }
                Phase::Transfer => {
                    let Protocol::Steps(run) = &mut self.protocol else {
                        return self.outputs(Vec::new());
                    };
                    return match run.advance(&self.file, now) {
                        Ok(step) => {
                            self.written |= run.wrote;
                            self.reached = run.reached;
                            let messages = step.message.into_iter().map(MidiMessage).collect();
                            if step.done {
                                self.end(End::Done, messages)
                            } else {
                                self.outputs(messages)
                            }
                        }
                        Err(fault) => self.fail_step(fault),
                    };
                }
            }
        }
    }

    /// A failure of a write by steps: the close goes once when the file may be open.
    fn fail_step(&mut self, mut fault: Fault) -> Outputs {
        let mut messages = Vec::new();
        if let Protocol::Steps(run) = &mut self.protocol {
            fault.step = Some(run.kind());
            match run.give_up(&self.file) {
                Some(Ok(close)) => messages.push(MidiMessage(close)),
                Some(Err(why)) => fault.close_unbuilt = Some(why),
                None => {}
            }
        }
        self.fail(fault, messages)
    }

    fn fail(&mut self, mut fault: Fault, messages: Vec<MidiMessage>) -> Outputs {
        fault.written = self.written;
        self.end(End::Failed(fault), messages)
    }

    fn end(&mut self, end: End, messages: Vec<MidiMessage>) -> Outputs {
        self.phase = Phase::Over;
        self.done = end == End::Done;
        let mut out = self.outputs(messages);
        out.end = Some(end);
        out
    }

    fn outputs(&self, messages: Vec<MidiMessage>) -> Outputs {
        let mut out = Outputs {
            messages,
            ..Outputs::default()
        };
        match &self.phase {
            Phase::Consent => {
                out.consent = Some(Consent {
                    id: CONSENT,
                    backup: self.backup,
                });
                return out;
            }
            Phase::Identity { ask } => {
                out.expect = self.entry.expect.clone();
                out.wake = ask.flatten().map(|at| at + IDENTITY_REPEAT);
            }
            Phase::Transfer => {
                if let Protocol::Steps(run) = &self.protocol {
                    out.wake = run.wake();
                    out.awaiting_reply = run.awaiting();
                }
            }
            Phase::Enter | Phase::Pause { .. } | Phase::Over => {}
        }
        out.progress = Some(Progress {
            written: self.reached,
            total: self.file.len(),
            last_request: self.last_request,
        });
        out
    }
}
