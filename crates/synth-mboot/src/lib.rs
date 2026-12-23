//! The crate synth-mboot: its interface, docs/INTERFACE.md, says what it offers.

mod admitted;
mod copy;
mod flash;
mod install;
mod plan;
mod probe;
mod wire;

use std::time::Instant;

pub use synth_core::{ConsentId, MidiMessage};

pub use crate::admitted::admitted;
pub use crate::copy::Copy;
pub use crate::install::Install;
pub use crate::probe::Probe;

/// The source, version, sums and licences of the stage the crate carries.
pub const STAGE_NOTICE: &str = "\
The RAM stage of m-bootloader, version 3.1 (commit f71b87f), as the web page of M-Flasher at commit 500cb94 \
serves it (https://github.com/jvitkauskas/m-flasher, web/assets; source: \
https://github.com/jvitkauskas/m-bootloader).
stage-fm1.fwsc sha256 b00d99269bc2e96a8b50b7e12ceb4cd559b8e6caec46c26d1f8a3f657bbaee07
stage-fm1-listed.fwsc sha256 7a725a5972b0110bd041d25386a510c0d4a506ab647f86a2709bdbe9881393df
Licence: MIT, Copyright (c) 2026 Julius Vitkauskas. It includes the core library of Rust, MIT or \
Apache-2.0.";

/// One firmware whose return to the maker's firmware is proven on a real device.
#[derive(Debug, Clone, std::marker::Copy, PartialEq, Eq)]
pub struct Admitted {
    pub sha256: &'static str,
    pub version: &'static str,
    /// The identity the device gives once it runs it.
    pub identity: &'static str,
    /// The date of the proof.
    pub date: &'static str,
}

/// What an installation writes.
#[derive(Debug, Clone)]
pub enum Job {
    /// A firmware package, with the sum and the model its card gives.
    Firmware {
        package: Vec<u8>,
        sha256: String,
        model: String,
    },
    /// A copy to put back.
    Return { copy: Copy },
    /// A write that stopped: the file that was being written, and the copy made before.
    Resume { bytes: Vec<u8>, before: Copy },
}

/// What the device answered when questioned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The identity in place; `None` when it did not answer.
    pub identity: Option<String>,
    /// What the stage says, when it is the program that runs.
    pub stage: Option<StageFound>,
}

/// What the stage says of the device it runs on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageFound {
    pub version: String,
    /// The JEDEC identifier of the memory chip.
    pub chip: u32,
    pub unique_id: [u8; 8],
    pub(crate) key: u16,
    pub(crate) capacity: u32,
}

/// A request of the consent of the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Consent {
    pub id: ConsentId,
    /// What the write changes or leaves.
    pub warnings: Vec<Warning>,
}

/// What a write changes or leaves, as the web page of M-Flasher judges it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    /// The package is for another model than the firmware in place names.
    OtherModel { package: String, in_place: String },
    /// The new firmware keeps its data in other places.
    DataElsewhere,
    /// A resource of the package is not written.
    ResourceNotWritten { name: String, why: NotWritten },
    /// A resource of the package replaces what the device holds in these ranges, ends excluded.
    ResourceReplaces {
        name: String,
        ranges: Vec<(u32, u32)>,
        areas: Vec<Area>,
    },
    /// The loader of the copy differs from the device's, which stays.
    LoaderNotRestored,
}

/// Why a resource of a package is not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotWritten {
    /// It does not say where it goes.
    NoAddress,
    NotWholeSectors,
    PastMemory,
    InBootArea,
    InsideFirmware,
    NotOnSector,
    /// It is not inside one data region the firmware declares.
    OutsideDataRegions,
    FactoryData,
    /// It overlaps another resource of the package.
    Overlaps {
        other: String,
    },
}

/// What a firmware keeps in a part of the memory.
#[derive(Debug, Clone, std::marker::Copy, PartialEq, Eq)]
pub enum Area {
    Boot,
    Firmware,
    Settings,
    Pairings,
    Calibration,
    Presets,
    Sequences,
    Sounds,
    Mac,
}

/// The step an installation reports its progress in.
#[derive(Debug, Clone, std::marker::Copy, PartialEq, Eq)]
pub enum Step {
    /// The stage goes into the device.
    Stage,
    /// The memory is read into the copy.
    Reading,
    /// The image goes into the device.
    Writing,
}

/// How far a step went, in bytes.
#[derive(Debug, Clone, std::marker::Copy, PartialEq, Eq)]
pub struct Progress {
    pub step: Step,
    pub done: usize,
    pub total: usize,
}

/// The state the device is left in.
#[derive(Debug, Clone, std::marker::Copy, PartialEq, Eq)]
pub enum State {
    NothingSent,
    /// The stage is interrupted, the firmware whole.
    StageInterrupted,
    /// The stage runs, the firmware is whole.
    StageRunning,
    /// The firmware is partly written, the stage runs.
    PartlyWritten,
    NotReturned,
    /// Written, and another identity than the one awaited.
    OtherIdentity,
}

/// Why an installation is refused or failed.
#[derive(Debug, Clone, std::marker::Copy, PartialEq, Eq)]
pub enum FaultKind {
    ChecksumMismatch,
    ModelMismatch,
    PackageUnreadable,
    CopyUnreadable,
    FirmwareNotAdmitted,
    StageNotRunning,
    StageRefused,
    UnexpectedIdentity,
    ChipNotAdmitted,
    NoUniqueId,
    KeyMismatch,
    ImageRefused,
    AnotherDevice,
    AnotherPackage,
    CopyMismatch,
    WriteRefused,
    WriteTimeout,
    SendFailed,
    NotReturned,
}

/// A typed fault of an installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    /// What was awaited.
    pub expected: Option<String>,
    /// What came instead.
    pub found: Option<String>,
    pub state: State,
}

/// How an installation ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Done {
        identity: String,
    },
    /// The memory already holds the image: nothing was written.
    AlreadyInPlace,
    /// The person refused a consent.
    Refused,
    /// Stopped by the host.
    Stopped(State),
    Failed(Fault),
}

/// What a call gives back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outputs {
    /// The messages to send, in order.
    pub messages: Vec<MidiMessage>,
    /// When to call `poll` next, at the latest.
    pub wake: Option<Instant>,
    /// The consent awaited, given once.
    pub consent: Option<Consent>,
    /// The copy of the memory, given once: the host keeps it, then calls `copy_kept`.
    pub copy: Option<Copy>,
    /// Whether the device restarts: the host looks for its port and calls `arrived`.
    pub awaits_port: bool,
    pub progress: Option<Progress>,
    /// What a `Probe` found, given once.
    pub found: Option<Found>,
    /// Given once, when the installation ends.
    pub end: Option<End>,
}

impl Install {
    /// Judges the job before any message, and asks the first consent.
    pub fn start(job: Job, found: &Found, now: Instant) -> Result<(Install, Outputs), Fault> {
        start_with(admitted(), job, found, now)
    }
}

/// `Install::start` with a list of firmwares admitted.
fn start_with(
    admitted: &[Admitted],
    job: Job,
    found: &Found,
    now: Instant,
) -> Result<(Install, Outputs), Fault> {
    Install::begin(admitted, job, found, now)
}

#[cfg(test)]
mod tests;
