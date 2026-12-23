//! The messages of the stage, as `web/lib/protocol.js` of the web page of M-Flasher (MIT) builds
//! them. Only the questions of identity and information, the reads, the request of the CRC-32 and
//! the update request can be built here: no command that erases or writes exists.

use synth_core::MidiMessage;

pub(crate) const IDENTITY: u8 = 0x11;
pub(crate) const INFO: u8 = 0x12;
pub(crate) const READ: u8 = 0x23;
pub(crate) const CHECK: u8 = 0x24;
/// The command of the device's answer to what it refuses.
pub(crate) const REFUSED: u8 = 0;
/// The header of the blocks the computer serves.
pub(crate) const BLOCK_HEADER: [u8; 3] = [0, 0x59, 0x30];

pub(crate) fn update() -> MidiMessage {
    MidiMessage(vec![0xF0, 0x22, 0x24, 0x35, 0x7F, 0xF7])
}

fn frame(command: u8, body: &[u8]) -> MidiMessage {
    let mut bytes = vec![0, 0x59, command];
    bytes.extend(&(body.len() as u32).to_le_bytes()[..3]);
    bytes.extend_from_slice(body);
    bytes.push(!body.iter().fold(0u8, |a, &b| a.wrapping_add(b)));
    let mut message = vec![0xF0];
    message.extend(osd::encode_chunk(osd::Coding::Bits7LsbFirst, &bytes));
    message.push(0xF7);
    MidiMessage(message)
}

pub(crate) fn identity() -> MidiMessage {
    frame(IDENTITY, &[])
}

pub(crate) fn info() -> MidiMessage {
    frame(INFO, &[])
}

/// The bytes that name a range, in a read or a CRC request and in their replies.
pub(crate) fn range(address: usize, count: usize) -> [u8; 8] {
    let mut bytes = [0; 8];
    bytes[1..5].copy_from_slice(&(address as u32).to_le_bytes());
    bytes[5..].copy_from_slice(&(count as u32).to_le_bytes()[..3]);
    bytes
}

pub(crate) fn read(address: usize, count: usize) -> MidiMessage {
    frame(READ, &range(address, count))
}

pub(crate) fn check(address: usize, count: usize) -> MidiMessage {
    frame(CHECK, &range(address, count))
}

/// The command and body of a message of the device; `None` when it is another, or cut.
pub(crate) fn parse(message: &[u8]) -> Option<(u8, Vec<u8>)> {
    let packed = message.strip_prefix(&[0xF0])?.strip_suffix(&[0xF7])?;
    let bytes = osd::decode(osd::Coding::Bits7LsbFirst, packed).ok()?;
    let [0, 0x59, command, a, b, c, rest @ ..] = bytes.as_slice() else {
        return None;
    };
    let length = u32::from_le_bytes([*a, *b, *c, 0]) as usize;
    let (sum, body) = rest.split_last()?;
    let expected = !body.iter().fold(0u8, |a, &b| a.wrapping_add(b));
    (body.len() == length && *sum == expected).then(|| (*command, body.to_vec()))
}
