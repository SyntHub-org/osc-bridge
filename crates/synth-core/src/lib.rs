//! The crate synth-core: its interface, docs/INTERFACE.md, says what it offers.

mod write;

pub use write::{
    BackupStatus, BlockAnswer, BlockTransfer, Consent, ConsentId, End, Fault, FaultKind, Host,
    Identity, Job, MidiMessage, Outputs, Payload, Progress, StartingFirmware, Write,
};
