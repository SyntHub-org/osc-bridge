# synth-mboot — interface

`synth-mboot` offers a question to the device and one installation, both fed by their host: every call returns its outputs or a typed fault, and none performs I/O.

**Langage** : cargo

## Overview

| Export | Shape | Returns | Refuses |
|---|---|---|---|
| `Probe` | `start(now) -> (Probe, Outputs)`, `receive(message, now)`, `poll(now)` | `Found`: the identity in place, and for the stage its version, chip and unique id; after 15 s, a loader that is not the stage, or no answer | — |
| `Install::start` | `fn start(job: Job, found: &Found, now: Instant) -> Result<(Install, Outputs), Fault>` | the installation, and its first consent request; the two consents of an installation have each their own id | R10; for a resumption, a stage that does not run, a chip or a unique id of R11, another device, another file |
| `Install::consent` | `fn consent(&mut self, id: ConsentId, given: bool, now: Instant) -> Outputs` | the messages of the step, or the end | — |
| `Install::receive`, `Install::poll` | `fn receive(&mut self, message: &[u8], now: Instant) -> Outputs`, `fn poll(&mut self, now: Instant) -> Outputs` | messages, the copy, progress, the end | R11 |
| `Install::copy_kept` | `fn copy_kept(&mut self, now: Instant) -> Outputs` | the second consent request | — |
| `Install::arrived` | `fn arrived(&mut self, now: Instant) -> Outputs` | the questions to the port that came back | — |
| `Install::send_failed`, `Install::stop` | `fn send_failed(&mut self, why: String) -> Outputs`, `fn stop(&mut self) -> Outputs` | the end, with the state of the device | — |
| `Job` | `Firmware { package, sha256, model }`, `Return { copy }`, `Resume { bytes, before }` | — | — |
| `Copy` | `fn read(bytes: &[u8]) -> Result<Copy, Fault>`, `fn bytes(&self) -> Vec<u8>` | the copy of R3, in one versioned file | another version, a sum that differs |
| `Outputs` | `messages`, `wake`, `consent`, `copy`, `awaits_port`, `progress`, `found`, `end` | — | — |
| `End` | `Done { identity }`, `AlreadyInPlace`, `Refused`, `Stopped(State)`, `Failed(Fault)` | — | — |
| `admitted` | `fn admitted() -> &'static [Admitted]` | the firmwares admitted: sum, version, identity read, date of the proof | — |
| `STAGE_NOTICE` | text | the source, version, sums and licences of the stage (MIT, and the core library of Rust, MIT or Apache-2.0) | — |
| `Found`, `StageFound`, `ConsentId`, `Consent`, `Warning`, `NotWritten`, `Area`, `Progress`, `Step`, `State`, `Admitted`, `Fault`, `FaultKind`, `MidiMessage` | the typed values of an installation; `Consent` carries the warnings on what the write changes or leaves | — | — |

## The faults

- `ChecksumMismatch`, `ModelMismatch`, `PackageUnreadable`, `CopyUnreadable`, `FirmwareNotAdmitted`, `StageNotRunning` — before anything is sent.
- `StageRefused` — neither package of the stage was taken.
- `UnexpectedIdentity` — another program than the stage answered, or, after the write, another identity than the one the list gives for that firmware (not the one its package announces).
- `ChipNotAdmitted`, `ImageRefused`, `NoUniqueId`, `KeyMismatch`, `AnotherDevice`, `AnotherPackage`, `CopyMismatch` — the stage runs, the firmware is whole, or partly written when a resumption is refused.
- `WriteRefused`, `WriteTimeout`, `SendFailed`, `NotReturned` — in a step; the state says which.

Each carries what was expected, what was found and the `State` of the device.

## The guard

- A simulated device plays an installation, a return and a resumption, then a silence at each step, a request outside the package, another identity, a cut message, a lost port, a stop during the reading and during the write, and each consent refused.
- The image is compared with the one of M-Flasher for the same package and memory.
- The sums of the stage packages are compared with `STAGE_NOTICE`.

## Consumers

- `osc-bridge`: `Probe`, `Install`, `Job`, `Copy`, `Outputs`, `End`, `admitted`, `STAGE_NOTICE`, `Found`, `ConsentId`, `Consent`, `Progress`, `State`, `Fault`, `Warning`, `StageFound`, `NotWritten`, `Area`, `Step`, `FaultKind`, `MidiMessage`

<!-- généré: début -->
<!-- généré: fin -->
