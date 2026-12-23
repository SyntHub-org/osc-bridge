# synth-core — interface

`synth-core` offers a device compiled from a resolved descriptor, and a session that takes inputs and returns outputs. Every call returns its outputs or a typed fault; none performs I/O. The list below is the target of the core epic; once the crate exists, the part between the generated markers is drawn from its rustdoc comments.

## Overview

| Export | Shape | Returns | Refuses |
|---|---|---|---|
| `Device::compile` | `fn compile(device: &osd::Device) -> Result<Device, Fault>` | the compiled device | unknown capture, encoding, checksum or capability |
| `Session::new` | `fn new(device: Arc<Device>) -> Session` | a session with empty state | — |
| `Session::send` | `fn send(&mut self, msg: CoreMessage, now: Instant) -> Result<Outputs, Fault>` | MIDI or OSC messages, consent requests | unrouted message, argument out of range |
| `Session::receive` | `fn receive(&mut self, midi: MidiMessage, now: Instant) -> Result<Outputs, Fault>` | core messages to report | script over budget |
| `Session::consent` | `fn consent(&mut self, id: ConsentId, given: bool) -> Outputs` | the held messages, or nothing | — |
| `recognise` | `fn recognise(replies: &[Reply], candidates: &[Arc<Device>]) -> Vec<Match>` | the devices that match, best first, with firmware | — |
| `VirtualDevice` | `fn answer(&mut self, midi: MidiMessage) -> Vec<MidiMessage>` | what the described device would answer | — |
| `Write` | a write fed by the host, described under « The write »: `Write::start(job, file, host) -> Result<Write, Fault>`, `consent(id, given)`, `receive(message, now)`, `poll(now)`, `arrived(identity, now)`, `send_failed(why)`, `stop()`, each returning `Outputs`; protocols `midi-steps` and `midi-block-request` | messages to send, the time to call `poll` at (the core does not sleep, R7), the consent request, the identity awaited, progress, the end | every refusal of R16 and R17, before anything is written |
| `BlockTransfer` | `fn start(payloads, settings) -> Result<(BlockTransfer, ConsentId), Fault>`, then `consent(id, given)`, `receive(message)` and `next()` | the block each request asks for, with its address, and the end of each pass; `next` serves the following payload under the same consent | a payload whose sum differs; a block before the consent; a request outside the payload |
| `CoreMessage`, `MidiMessage`, `Outputs`, `Match`, `ConsentId` | typed values | — | — |
| `Payload`, `BlockAnswer` | the typed values of a `BlockTransfer` | — | — |
| `Job`, `Host`, `Identity`, `StartingFirmware`, `Consent`, `BackupStatus`, `Progress`, `End`, `FaultKind` | the typed values of a write | — | — |
| `Fault` | typed fault | — | — |

## The faults

- `UnknownCapture`, `UnknownEncoding`, `UnknownChecksum`, `MissingCapability` — at compile time.
- `Unrouted` — no route of the device accepts the message.
- `OutOfRange` — an argument outside its declared range.
- `ScriptBudget` — a script exceeded its time or memory budget.
- `ScriptFault` — a script failed.
- `ChecksumMismatch`, `DeviceNotTargeted`, `LoaderMismatch`, `RevertMismatch`, `WriteRefused`, `WriteTimeout`, `StartingFirmwareMismatch`, `UsbIdentityUnreadable`, `SendFailed` — for a write. Each carries what was expected and what was found when they exist, and whether something was already written into the device; a write by steps also names the step, and why its close message could not be built.

## The write

- **The job** says the case: `Job::Firmware` (the sheet, the device, the firmware it runs) is judged on the device, the sum of the file, the firmware it starts from and the loader; `Job::Revert` (the sheet of the maker, the `install.revert` of the installed firmware, the device) plays the protocol and `enter` of the sheet of the maker and judges the file on the sum of the revert, the device and the loader, never on `starts_from`; `Job::File` (the steps, the path, the device) asks the consent alone.
- **The starting firmware**: when the descriptor carries `install.starts_from` (the one of the package of the file replaces it), the host gives the firmware in place, name and version or unreadable. A start the list does not admit, or an unreadable one, is refused. The write never chains a revert: the caller offers it.
- **Consent**: the first outputs ask for it, with what the descriptor says of a backup (none described, or described and not made: the memory is not read). Nothing is sent before `consent` answers; after it the host calls `poll`.
- **One message at a time**: a call gives at most one message of a write by steps; the host calls `poll` at `wake`. A message it cannot send is told by `send_failed`.
- **The identity** between two passes, and before the first step of a `midi-steps` firmware that expects one: the outputs give `install.enter.expect`, the host, alone to see the ports, answers by `arrived`. For a MIDI identity the host announces the return of the port, the write returns the request and reads the answer by `receive`: the Universal Identity Request when `expect.midi` gives a `manufacturerId`, else its own `request`, repeated while no reply matches, the reply judged by `unpack`, `reply` and `reply_text`. `enter.send` goes only after. Another identity is `LoaderMismatch`.
- **A host that cannot read a USB identity** says so (`Host`): a sheet that expects one is refused at the start.
- **Blocks** (`midi-block-request`): the device asks for each block and the write answers, a pass ending with `success` at the request of 8 bytes at its end address. A message of another header or of a wrong check byte is ignored; a request outside the file is `WriteRefused` and stops the write. No delay is imposed between two requests: the progress gives the time of the last one, the caller stops when it decides. `Write` and `synth-mboot` serve their blocks through `BlockTransfer`. The person is asked once: `Write` asks, and passes the answer to its `BlockTransfer`.
- **Stop**: the caller stops at any time; nothing more is sent, and the end says whether the device is partly written.
- **Not played**: `midi-sysex-file`, `usb-dfu-1.1`, `midi-file-dump`, `file-copy` (`WriteRefused`), and the backup.

## The guard

- The shared cases: a driver, inputs, expected outputs, through `Session` only.
- A test that refuses any dependency performing I/O, and a build for `wasm32-unknown-unknown`.
- A bench of the message-to-bytes delay.

## Consumers

- `synth-io`: `MidiMessage`, `CoreMessage`
- `synth-mboot`: `BlockTransfer`, `ConsentId`, `Fault`, `Payload`, `BlockAnswer`, `MidiMessage`
- `osc-bridge`: `Device`, `Session`, `recognise`, `VirtualDevice`, `CoreMessage`, `MidiMessage`, `Outputs`, `Fault`, `Write`
- the SyntHub service: `Device`, `Session`, `recognise`, `CoreMessage`, `MidiMessage`, `Outputs`, `Fault`
- the SyntHub site: `Device`, `Session`, `recognise`, `VirtualDevice`, `MidiMessage`, `Outputs`, `Write`

<!-- généré: début -->
<!-- généré: fin -->
