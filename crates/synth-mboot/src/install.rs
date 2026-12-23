//! One installation, from the first consent to the identity of the device that came back.

use std::time::{Duration, Instant};

use synth_core::{BlockAnswer, BlockTransfer, ConsentId, MidiMessage, Payload};

use crate::flash::{self, sha_hex, Package, MEMORY_SIZE};
use crate::plan::{self, Plan, Refusal};
use crate::wire;
use crate::{
    Admitted, Consent, Copy, End, Fault, FaultKind, Found, Job, Outputs, Probe, Progress,
    StageFound, State, Step,
};

/// The only firmware an installation starts from, and the one a copy put back brings.
const V15: &str = "FM-1_015";
const CHIP: u32 = 0x85_6014;
/// The addresses whose request ends the upload of the stage, and of an image to the stage.
const STAGE_END: u32 = 0xE000_0000;
const IMAGE_END: u32 = 0xF000_0000;
/// The stage packages: without a `flash.bin`, and with a blank one listed.
const PLAIN_STAGE: &[u8] = include_bytes!("../assets/stage-fm1.fwsc");
const LISTED_STAGE: &[u8] = include_bytes!("../assets/stage-fm1-listed.fwsc");

/// How long the stage upload bears a silence before the other package.
const STAGE_SILENCE: Duration = Duration::from_secs(15);
const AFTER_STAGE: Duration = Duration::from_secs(45);
const AFTER_WRITE: Duration = Duration::from_secs(60);
const READ_WAIT: Duration = Duration::from_millis(1500);
const READ_TRIES: u8 = 4;
const READ_SIZE: usize = 512;
const CHECK_WAIT: Duration = Duration::from_secs(15);
const WRITE_SILENCE: Duration = Duration::from_secs(30);
/// The stage leaves after 5 minutes without a message.
const PING: Duration = Duration::from_secs(30);

/// What is written into the device.
#[derive(Debug)]
enum Work {
    Firmware(Package),
    Return(Copy),
}

#[derive(Debug)]
enum Phase {
    /// The first consent is awaited.
    First,
    Stage {
        other: bool,
        since: Instant,
    },
    /// The port of the device is awaited, after the stage or after the write.
    Away {
        written: bool,
        until: Instant,
    },
    Back {
        written: bool,
        probe: Probe,
    },
    Reading {
        data: Vec<u8>,
        tries: u8,
        until: Instant,
    },
    Checking {
        data: Vec<u8>,
        until: Instant,
    },
    /// The word that the copy is kept is awaited.
    Copied {
        ping: Instant,
    },
    /// The second consent is awaited.
    Second {
        ping: Instant,
    },
    Writing {
        since: Instant,
    },
    Over,
}

/// One installation on its way, fed by its host.
pub struct Install {
    work: Work,
    /// The SHA-256 of the package or copy file written.
    sum: String,
    /// The identity awaited after the write.
    identity: String,
    /// The identity in place when the installation started.
    in_place: String,
    resume: bool,
    /// The transfer of the stage, then of the image; none before a resumption has its image.
    transfer: Option<BlockTransfer>,
    /// The lengths of the payloads of `transfer`.
    lengths: Vec<usize>,
    /// The consent asked last.
    consent: Option<ConsentId>,
    phase: Phase,
    /// The unique id and chip of the device, once the stage named them.
    device: Option<StageFound>,
    /// The memory read, once checked.
    memory: Vec<u8>,
    /// Whether the device received the last block of the reading of the image.
    partly: bool,
}

fn fault(
    kind: FaultKind,
    expected: impl Into<String>,
    found: impl Into<String>,
    state: State,
) -> Fault {
    Fault {
        kind,
        expected: Some(expected.into()),
        found: Some(found.into()),
        state,
    }
}

/// The package of a job, with its entry of the list.
fn admit<'a>(
    admitted: &'a [Admitted],
    raw: &[u8],
    state: State,
) -> Result<(Package, &'a Admitted), Fault> {
    let package = flash::parse_package(raw).ok_or_else(|| {
        fault(
            FaultKind::PackageUnreadable,
            "a firmware package with its flash image",
            format!("{} bytes", raw.len()),
            state,
        )
    })?;
    let sum = sha_hex(raw);
    let listed = admitted.iter().find(|a| a.sha256 == sum).ok_or_else(|| {
        fault(
            FaultKind::FirmwareNotAdmitted,
            "a package of the list",
            format!("sha256 {sum}"),
            state,
        )
    })?;
    Ok((package, listed))
}

/// Whether the stage runs on a chip and a device a write can be undone on.
fn judge_device(stage: &StageFound, state: State) -> Result<(), Fault> {
    if stage.chip != CHIP || stage.capacity as usize != MEMORY_SIZE {
        return Err(fault(
            FaultKind::ChipNotAdmitted,
            format!("chip {CHIP:#08x}"),
            format!("chip {:#08x}", stage.chip),
            state,
        ));
    }
    if stage.unique_id == [0; 8] || stage.unique_id == [0xFF; 8] {
        return Err(fault(
            FaultKind::NoUniqueId,
            "a unique id",
            hex(&stage.unique_id),
            state,
        ));
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn another_device(copy: &Copy, stage: &StageFound, state: State) -> Result<(), Fault> {
    if copy.unique_id == stage.unique_id {
        return Ok(());
    }
    Err(fault(
        FaultKind::AnotherDevice,
        hex(&copy.unique_id),
        hex(&stage.unique_id),
        state,
    ))
}

fn refused(refusal: Refusal, state: State) -> Fault {
    match refusal {
        Refusal::Key => fault(
            FaultKind::KeyMismatch,
            "a firmware the key of the chip opens",
            "another key",
            state,
        ),
        Refusal::Image => fault(
            FaultKind::ImageRefused,
            "a firmware within the memory of the model, apart from what the device keeps",
            "one that does not fit",
            state,
        ),
    }
}

fn holds_v15(copy: &Copy, state: State) -> Result<(), Fault> {
    if plan::holds_v15(&copy.memory) {
        return Ok(());
    }
    Err(fault(
        FaultKind::FirmwareNotAdmitted,
        format!("a copy that holds {V15}"),
        "another firmware",
        state,
    ))
}

/// A transfer of `payloads` that ends at `end`, not yet consented.
fn transfer(
    payloads: Vec<Vec<u8>>,
    end: u32,
) -> Result<(BlockTransfer, ConsentId, Vec<usize>), Fault> {
    let lengths = payloads.iter().map(Vec::len).collect();
    let payloads = payloads
        .into_iter()
        .map(|bytes| Payload {
            sha256: sha_hex(&bytes),
            bytes,
        })
        .collect();
    let settings = osd::BlockRequest {
        header: wire::BLOCK_HEADER.to_vec(),
        end_addresses: vec![end],
        file_blocks: None,
        remarks: Default::default(),
    };
    let (transfer, id) = BlockTransfer::start(payloads, settings).map_err(|f| Fault {
        kind: FaultKind::WriteRefused,
        expected: f.expected,
        found: f.found,
        state: State::NothingSent,
    })?;
    Ok((transfer, id, lengths))
}

/// The stage packages, the one the firmware in place expects first.
fn stages(identity: &str) -> Vec<Vec<u8>> {
    let number = identity
        .rsplit_once('_')
        .and_then(|(_, n)| n.parse::<u32>().ok());
    let mut raws = [PLAIN_STAGE, LISTED_STAGE];
    if number.is_some_and(|n| n >= 900) {
        raws.reverse();
    }
    raws.iter()
        .map(|raw| flash::unpack(raw).map_or_else(Vec::new, |(_, image)| image))
        .collect()
}

impl Install {
    pub(crate) fn begin(
        admitted: &[Admitted],
        job: Job,
        found: &Found,
        now: Instant,
    ) -> Result<(Install, Outputs), Fault> {
        match job {
            Job::Firmware {
                package,
                sha256,
                model,
            } => Self::begin_firmware(admitted, &package, &sha256, &model, found),
            Job::Return { copy } => Self::begin_return(admitted, copy, found),
            Job::Resume { bytes, before } => {
                Self::begin_resume(admitted, &bytes, before, found, now)
            }
        }
    }

    fn begin_firmware(
        admitted: &[Admitted],
        raw: &[u8],
        card_sum: &str,
        card_model: &str,
        found: &Found,
    ) -> Result<(Install, Outputs), Fault> {
        let state = State::NothingSent;
        let sum = sha_hex(raw);
        if sum != card_sum {
            return Err(fault(FaultKind::ChecksumMismatch, card_sum, sum, state));
        }
        let package = flash::parse_package(raw);
        if let Some(package) = &package {
            if package.model != card_model {
                return Err(fault(
                    FaultKind::ModelMismatch,
                    card_model,
                    package.model.clone(),
                    state,
                ));
            }
        }
        let (package, listed) = admit(admitted, raw, state)?;
        let in_place = found.identity.as_deref().unwrap_or("no answer");
        if in_place != V15 {
            return Err(fault(FaultKind::FirmwareNotAdmitted, V15, in_place, state));
        }
        let identity = listed.identity.to_string();
        Self::first_consent(Work::Firmware(package), sum, identity, in_place)
    }

    fn begin_return(
        admitted: &[Admitted],
        copy: Copy,
        found: &Found,
    ) -> Result<(Install, Outputs), Fault> {
        let state = State::NothingSent;
        holds_v15(&copy, state)?;
        let in_place = found.identity.as_deref().unwrap_or("no answer");
        if in_place != V15 && !admitted.iter().any(|a| a.identity == in_place) {
            return Err(fault(
                FaultKind::FirmwareNotAdmitted,
                format!("{V15} or a firmware of the list"),
                in_place,
                state,
            ));
        }
        let sum = sha_hex(&copy.bytes());
        Self::first_consent(Work::Return(copy), sum, V15.into(), in_place)
    }

    fn first_consent(
        work: Work,
        sum: String,
        identity: String,
        in_place: &str,
    ) -> Result<(Install, Outputs), Fault> {
        let (transfer, consent, lengths) = transfer(stages(in_place), STAGE_END)?;
        let install = Install {
            work,
            sum,
            identity,
            in_place: in_place.into(),
            resume: false,
            transfer: Some(transfer),
            lengths,
            consent: Some(consent),
            phase: Phase::First,
            device: None,
            memory: Vec::new(),
            partly: false,
        };
        let out = Outputs {
            consent: Some(Consent {
                id: consent,
                warnings: Vec::new(),
            }),
            ..Outputs::default()
        };
        Ok((install, out))
    }

    fn begin_resume(
        admitted: &[Admitted],
        bytes: &[u8],
        before: Copy,
        found: &Found,
        now: Instant,
    ) -> Result<(Install, Outputs), Fault> {
        let state = State::PartlyWritten;
        let Some(stage) = found.stage.clone() else {
            return Err(fault(
                FaultKind::StageNotRunning,
                "the stage",
                found.identity.as_deref().unwrap_or("no answer"),
                state,
            ));
        };
        judge_device(&stage, state)?;
        another_device(&before, &stage, state)?;
        let sum = sha_hex(bytes);
        if sum != before.writing_sum {
            return Err(fault(
                FaultKind::AnotherPackage,
                format!("sha256 {}", before.writing_sum),
                format!("sha256 {sum}"),
                state,
            ));
        }
        let (work, identity, plan) = match Copy::read(bytes) {
            Ok(copy) => {
                holds_v15(&copy, state)?;
                let plan = plan::restore(&before.memory, &copy.memory, stage.key);
                (Work::Return(copy), V15.to_string(), plan)
            }
            Err(_) => {
                let (package, listed) = admit(admitted, bytes, state)?;
                let plan = plan::firmware(&before.memory, &package, stage.key);
                (Work::Firmware(package), listed.identity.to_string(), plan)
            }
        };
        let plan = plan.map_err(|r| refused(r, state))?;
        let mut install = Install {
            work,
            sum,
            identity,
            in_place: before.firmware,
            resume: true,
            transfer: None,
            lengths: Vec::new(),
            consent: None,
            phase: Phase::Over,
            device: Some(stage),
            memory: before.memory,
            partly: true,
        };
        let out = install.ask_second(plan, now + PING);
        Ok((install, out))
    }

    /// The second consent request, or the end when there is nothing to write.
    fn ask_second(&mut self, plan: Plan, ping: Instant) -> Outputs {
        let Some(image) = plan.image else {
            return self.end(End::AlreadyInPlace);
        };
        match transfer(vec![image], IMAGE_END) {
            Ok((transfer, consent, lengths)) => {
                self.transfer = Some(transfer);
                self.consent = Some(consent);
                self.lengths = lengths;
                self.phase = Phase::Second { ping };
                let mut out = self.outputs(Vec::new());
                out.consent = Some(Consent {
                    id: consent,
                    warnings: plan.warnings,
                });
                out
            }
            Err(fault) => self.fail(fault),
        }
    }

    pub fn consent(&mut self, id: ConsentId, given: bool, now: Instant) -> Outputs {
        let first = matches!(self.phase, Phase::First);
        let asked = first || matches!(self.phase, Phase::Second { .. });
        let (true, Some(transfer)) = (asked && self.consent == Some(id), &mut self.transfer) else {
            return self.outputs(Vec::new());
        };
        transfer.consent(id, given);
        if !given {
            return self.end(End::Refused);
        }
        self.phase = if first {
            Phase::Stage {
                other: false,
                since: now,
            }
        } else {
            Phase::Writing { since: now }
        };
        self.outputs(vec![wire::update()])
    }

    pub fn receive(&mut self, message: &[u8], now: Instant) -> Outputs {
        match &mut self.phase {
            Phase::Stage { .. } | Phase::Writing { .. } => self.serve(message, now),
            Phase::Back { probe, .. } => {
                let out = probe.receive(message, now);
                self.probed(out, now)
            }
            Phase::Reading { .. } => self.read(message, now),
            Phase::Checking { .. } => self.checked(message, now),
            _ => self.outputs(Vec::new()),
        }
    }

    pub fn poll(&mut self, now: Instant) -> Outputs {
        match &mut self.phase {
            Phase::Stage { other, since } if now >= *since + STAGE_SILENCE => {
                if *other {
                    return self.failure(
                        FaultKind::StageRefused,
                        "a request of a block",
                        "silence with both packages",
                    );
                }
                *other = true;
                *since = now;
                match self.transfer.as_mut().map_or(Ok(()), BlockTransfer::next) {
                    Ok(()) => {
                        self.lengths.remove(0);
                        self.outputs(vec![wire::update()])
                    }
                    Err(f) => self.failure(
                        FaultKind::WriteRefused,
                        "the other stage package",
                        f.found.unwrap_or_default(),
                    ),
                }
            }
            Phase::Away { until, .. } if now >= *until => {
                self.failure(FaultKind::NotReturned, "the port of the device", "no port")
            }
            Phase::Back { probe, .. } => {
                let out = probe.poll(now);
                self.probed(out, now)
            }
            Phase::Reading { data, tries, until } if now >= *until => {
                if *tries >= READ_TRIES {
                    let at = data.len();
                    return self.failure(
                        FaultKind::WriteTimeout,
                        format!("an answer to the read at {at:#07x}"),
                        "silence",
                    );
                }
                *tries += 1;
                *until = now + READ_WAIT;
                let request = read_request(data.len());
                self.outputs(vec![request])
            }
            Phase::Checking { until, .. } if now >= *until => self.failure(
                FaultKind::WriteTimeout,
                "the CRC-32 of the memory",
                "silence",
            ),
            Phase::Copied { ping } | Phase::Second { ping } if now >= *ping => {
                *ping = now + PING;
                self.outputs(vec![wire::identity()])
            }
            Phase::Writing { since } if now >= *since + WRITE_SILENCE => self.failure(
                FaultKind::WriteTimeout,
                "a request of a block",
                "30 s of silence",
            ),
            _ => self.outputs(Vec::new()),
        }
    }

    pub fn copy_kept(&mut self, now: Instant) -> Outputs {
        let (Phase::Copied { ping }, Some(device)) = (&self.phase, &self.device) else {
            return self.outputs(Vec::new());
        };
        let ping = (*ping).max(now);
        let plan = match &self.work {
            Work::Firmware(package) => plan::firmware(&self.memory, package, device.key),
            Work::Return(copy) => plan::restore(&self.memory, &copy.memory, device.key),
        };
        match plan {
            Ok(plan) => self.ask_second(plan, ping),
            Err(refusal) => {
                let state = self.state();
                self.fail(refused(refusal, state))
            }
        }
    }

    pub fn arrived(&mut self, now: Instant) -> Outputs {
        let Phase::Away { written, .. } = self.phase else {
            return self.outputs(Vec::new());
        };
        let (probe, out) = Probe::start(now);
        self.phase = Phase::Back { written, probe };
        self.outputs(out.messages)
    }

    pub fn send_failed(&mut self, why: String) -> Outputs {
        if matches!(self.phase, Phase::Over) {
            return Outputs::default();
        }
        self.failure(FaultKind::SendFailed, "a message sent", why)
    }

    pub fn stop(&mut self) -> Outputs {
        if matches!(self.phase, Phase::Over) {
            return Outputs::default();
        }
        let state = self.state();
        self.end(End::Stopped(state))
    }

    /// The request of a block of the stage or of the image.
    fn serve(&mut self, message: &[u8], now: Instant) -> Outputs {
        let Some(transfer) = &mut self.transfer else {
            return self.outputs(Vec::new());
        };
        let answer = match transfer.receive(MidiMessage(message.to_vec())) {
            Ok(answer) => answer,
            Err(f) => {
                return self.failure(
                    FaultKind::WriteRefused,
                    f.expected.unwrap_or_default(),
                    f.found.unwrap_or_default(),
                )
            }
        };
        let total = self.lengths.first().copied().unwrap_or(0);
        let writing = matches!(self.phase, Phase::Writing { .. });
        match answer {
            BlockAnswer::Ignored => self.outputs(Vec::new()),
            BlockAnswer::Block {
                message, reached, ..
            } => {
                if let Phase::Stage { since, .. } | Phase::Writing { since } = &mut self.phase {
                    *since = now;
                }
                self.partly |= writing && reached == total;
                let step = if writing { Step::Writing } else { Step::Stage };
                let mut out = self.outputs(vec![message]);
                out.progress = Some(Progress {
                    step,
                    done: reached,
                    total,
                });
                out
            }
            BlockAnswer::PassOver { message, .. } => {
                let wait = if writing { AFTER_WRITE } else { AFTER_STAGE };
                self.phase = Phase::Away {
                    written: writing,
                    until: now + wait,
                };
                self.outputs(vec![message])
            }
        }
    }

    /// What the question to the port that came back gives.
    fn probed(&mut self, probe: Outputs, now: Instant) -> Outputs {
        let Some(found) = probe.found else {
            return self.outputs(probe.messages);
        };
        let written = matches!(self.phase, Phase::Back { written: true, .. });
        let Some(identity) = found.identity else {
            return self.failure(FaultKind::NotReturned, "an identity", "no answer");
        };
        if written {
            if identity == self.identity {
                return self.end(End::Done { identity });
            }
            let expected = self.identity.clone();
            return self.failure(FaultKind::UnexpectedIdentity, expected, identity);
        }
        let Some(stage) = found.stage else {
            return self.failure(FaultKind::UnexpectedIdentity, "the stage", identity);
        };
        self.stage_running(stage, now)
    }

    /// The stage named itself: judges the device, then reads its memory.
    fn stage_running(&mut self, stage: StageFound, now: Instant) -> Outputs {
        let state = State::StageRunning;
        let judged = judge_device(&stage, state).and_then(|()| match &self.work {
            Work::Firmware(package) => plan::fits(package, stage.key)
                .map(drop)
                .map_err(|r| refused(r, state)),
            Work::Return(copy) => {
                another_device(copy, &stage, state)?;
                if flash::app_status(&copy.memory, stage.key) == flash::AppStatus::NotFound {
                    return Err(refused(Refusal::Key, state));
                }
                Ok(())
            }
        });
        if let Err(fault) = judged {
            return self.fail(fault);
        }
        self.device = Some(stage);
        self.phase = Phase::Reading {
            data: Vec::with_capacity(MEMORY_SIZE),
            tries: 1,
            until: now + READ_WAIT,
        };
        self.outputs(vec![read_request(0)])
    }

    fn read(&mut self, message: &[u8], now: Instant) -> Outputs {
        let Phase::Reading { data, tries, until } = &mut self.phase else {
            return self.outputs(Vec::new());
        };
        let at = data.len();
        let count = READ_SIZE.min(MEMORY_SIZE - at);
        match wire::parse(message) {
            Some((wire::REFUSED, _)) => {
                self.failure(FaultKind::WriteRefused, "a read", "the device refused it")
            }
            Some((wire::READ, body))
                if body.len() == 8 + count && body[..8] == wire::range(at, count) =>
            {
                data.extend_from_slice(&body[8..]);
                let done = data.len();
                let request = if done == MEMORY_SIZE {
                    let data = std::mem::take(data);
                    self.phase = Phase::Checking {
                        data,
                        until: now + CHECK_WAIT,
                    };
                    wire::check(0, MEMORY_SIZE)
                } else {
                    *tries = 1;
                    *until = now + READ_WAIT;
                    read_request(done)
                };
                let mut out = self.outputs(vec![request]);
                out.progress = Some(Progress {
                    step: Step::Reading,
                    done,
                    total: MEMORY_SIZE,
                });
                out
            }
            _ => self.outputs(Vec::new()),
        }
    }

    fn checked(&mut self, message: &[u8], now: Instant) -> Outputs {
        let Phase::Checking { data, .. } = &mut self.phase else {
            return self.outputs(Vec::new());
        };
        let body = match wire::parse(message) {
            Some((wire::CHECK, body))
                if body.len() == 12 && body[..8] == wire::range(0, MEMORY_SIZE) =>
            {
                body
            }
            Some((wire::REFUSED, _)) => {
                return self.failure(
                    FaultKind::WriteRefused,
                    "the CRC-32 of the memory",
                    "the device refused it",
                )
            }
            _ => return self.outputs(Vec::new()),
        };
        let theirs = flash::u32_at(&body, 8);
        let ours = flash::crc32(data);
        let memory = std::mem::take(data);
        let Some(device) = &self.device else {
            return self.outputs(Vec::new());
        };
        if theirs != ours {
            return self.failure(
                FaultKind::CopyMismatch,
                format!("CRC-32 {theirs:#010x}"),
                format!("CRC-32 {ours:#010x}"),
            );
        }
        let copy = Copy {
            chip: device.chip,
            unique_id: device.unique_id,
            model: self
                .in_place
                .rsplit_once('_')
                .map_or(self.in_place.as_str(), |(model, _)| model)
                .into(),
            firmware: self.in_place.clone(),
            crc32: theirs,
            writing: self.identity.clone(),
            writing_sum: self.sum.clone(),
            memory: memory.clone(),
        };
        self.memory = memory;
        self.phase = Phase::Copied { ping: now + PING };
        let mut out = self.outputs(Vec::new());
        out.copy = Some(copy);
        out
    }

    /// The state the device is left in, should the installation end now.
    fn state(&self) -> State {
        if self.resume {
            return State::PartlyWritten;
        }
        match self.phase {
            Phase::First | Phase::Over => State::NothingSent,
            Phase::Stage { .. }
            | Phase::Away { written: false, .. }
            | Phase::Back { written: false, .. } => State::StageInterrupted,
            Phase::Reading { .. }
            | Phase::Checking { .. }
            | Phase::Copied { .. }
            | Phase::Second { .. } => State::StageRunning,
            Phase::Writing { .. } if !self.partly => State::StageRunning,
            Phase::Writing { .. } | Phase::Away { .. } | Phase::Back { .. } => State::PartlyWritten,
        }
    }

    fn failure(
        &mut self,
        kind: FaultKind,
        expected: impl Into<String>,
        found: impl Into<String>,
    ) -> Outputs {
        let state = match kind {
            _ if self.resume => State::PartlyWritten,
            FaultKind::NotReturned => State::NotReturned,
            FaultKind::UnexpectedIdentity
                if matches!(self.phase, Phase::Back { written: true, .. }) =>
            {
                State::OtherIdentity
            }
            _ => self.state(),
        };
        self.fail(fault(kind, expected, found, state))
    }

    fn fail(&mut self, fault: Fault) -> Outputs {
        self.end(End::Failed(fault))
    }

    fn end(&mut self, end: End) -> Outputs {
        self.phase = Phase::Over;
        Outputs {
            end: Some(end),
            ..Outputs::default()
        }
    }

    /// The messages, with what the host is to wait for.
    fn outputs(&self, messages: Vec<MidiMessage>) -> Outputs {
        let wake = match &self.phase {
            Phase::First | Phase::Over => None,
            Phase::Stage { since, .. } => Some(*since + STAGE_SILENCE),
            Phase::Away { until, .. }
            | Phase::Reading { until, .. }
            | Phase::Checking { until, .. } => Some(*until),
            Phase::Back { probe, .. } => probe.wake(),
            Phase::Copied { ping } | Phase::Second { ping } => Some(*ping),
            Phase::Writing { since } => Some(*since + WRITE_SILENCE),
        };
        Outputs {
            messages,
            wake,
            awaits_port: matches!(self.phase, Phase::Away { .. }),
            ..Outputs::default()
        }
    }
}

fn read_request(at: usize) -> MidiMessage {
    wire::read(at, READ_SIZE.min(MEMORY_SIZE - at))
}
