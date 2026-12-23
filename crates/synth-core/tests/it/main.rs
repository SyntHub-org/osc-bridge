//! The integration tests of the crate synth-core, one executable: each test file a module of
//! tests/it/, declared here (`mod <fichier>;`).

#[path = "../common/mod.rs"]
mod common;

mod block_transfer;
mod write_block_request;
mod write_consent;
mod write_midi_steps;
mod write_passes;
mod write_refusals;
mod write_revert;
