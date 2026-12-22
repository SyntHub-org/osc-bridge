//! The crate synth-core: its interface, docs/INTERFACE.md, says what it offers.

mod write;

pub use write::{
    BackupStatus, Consent, ConsentId, End, Fault, FaultKind, Host, Identity, Job, MidiMessage,
    Outputs, Progress, StartingFirmware, Write,
};
