//! The exchange of `midi-block-request`, as `BlockTransfer`: the device asks for each block, the
//! computer answers with the requested bytes, and each pass ends with `success`. A message is
//! `header, size u24, 0, address u32, length u24, data, check` (little-endian), coded in 7 bits.

use sha2::{Digest, Sha256};

use super::{ConsentId, Fault, FaultKind, MidiMessage};

const DONE: &[u8] = b"success\0";
/// The length of the request that, at its end address, ends a pass.
const END_LENGTH: u32 = 8;
/// The bytes of a message around its header and data: the size, then what it counts and the check.
const SIZE: usize = 3;
const COUNTED: usize = 8;

/// One payload of a `BlockTransfer`: its bytes and their SHA-256 in hexadecimal.
#[derive(Debug, Clone)]
pub struct Payload {
    pub bytes: Vec<u8>,
    pub sha256: String,
}

/// What a message of the device gets from a `BlockTransfer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockAnswer {
    /// Foreign, damaged, or after the last pass of the payload: nothing to send.
    Ignored,
    /// The block the request asks for.
    Block {
        message: MidiMessage,
        /// The address the device asked.
        address: u32,
        /// How far into the payload the block goes.
        reached: usize,
    },
    /// The end of a pass; `last` when the payload has no other.
    PassOver { message: MidiMessage, last: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Consented {
    Asked,
    Given,
    /// Refused, or a request left the payload: nothing more is served.
    Closed,
}

/// The exchange of blocks alone, over several payloads under one consent. It performs no I/O.
#[derive(Debug)]
pub struct BlockTransfer {
    settings: osd::BlockRequest,
    id: ConsentId,
    consented: Consented,
    payload: Vec<u8>,
    following: std::vec::IntoIter<Vec<u8>>,
    pass: usize,
    /// Whether the last pass of the payload ended.
    over: bool,
    /// Whether the device received anything, from any payload.
    written: bool,
}

impl BlockTransfer {
    /// Judges every payload before any message, and names the consent to ask.
    pub fn start(
        payloads: Vec<Payload>,
        settings: osd::BlockRequest,
    ) -> Result<(BlockTransfer, ConsentId), Fault> {
        for payload in &payloads {
            let found = sha(&payload.bytes);
            if found != payload.sha256 {
                return Err(Fault::new(
                    FaultKind::ChecksumMismatch,
                    Some(format!("sha256 {}", payload.sha256)),
                    Some(format!("sha256 {found}")),
                ));
            }
        }
        let id = consent_id(&payloads);
        let mut following = payloads
            .into_iter()
            .map(|p| p.bytes)
            .collect::<Vec<_>>()
            .into_iter();
        let Some(payload) = following.next() else {
            return Err(Fault::refused("no payload to transfer"));
        };
        let transfer = BlockTransfer {
            settings,
            id,
            consented: Consented::Asked,
            payload,
            following,
            pass: 0,
            over: false,
            written: false,
        };
        Ok((transfer, id))
    }

    /// The answer of the person. Another identifier changes nothing.
    pub fn consent(&mut self, id: ConsentId, given: bool) {
        if self.consented == Consented::Asked && id == self.id {
            self.consented = if given {
                Consented::Given
            } else {
                Consented::Closed
            };
        }
    }

    /// A message of the device.
    pub fn receive(&mut self, message: MidiMessage) -> Result<BlockAnswer, Fault> {
        let Some((address, length)) = self.read(&message.0) else {
            return Ok(BlockAnswer::Ignored);
        };
        self.admitted()?;
        if self.over {
            return Ok(BlockAnswer::Ignored);
        }
        if length == END_LENGTH && self.settings.end_addresses.get(self.pass) == Some(&address) {
            self.pass += 1;
            self.over = self.pass == self.settings.end_addresses.len();
            self.written = true;
            return Ok(BlockAnswer::PassOver {
                message: MidiMessage(self.response(address, DONE)),
                last: self.over,
            });
        }
        let end = u64::from(address) + u64::from(length);
        let size = self.payload.len();
        if end > u64::from(address) && self.offset(end - 1) >= size as u64 {
            self.consented = Consented::Closed;
            let mut fault = Fault::new(
                FaultKind::WriteRefused,
                Some(format!("a request within the {size} bytes of the file")),
                Some(format!("{length} bytes at address {address}")),
            );
            fault.written = self.written;
            return Err(fault);
        }
        let data: Vec<u8> = (u64::from(address)..end)
            .map(|a| self.payload[self.offset(a) as usize])
            .collect();
        let reached = if length == 0 {
            0
        } else {
            self.offset(end - 1) as usize + 1
        };
        self.written = true;
        Ok(BlockAnswer::Block {
            message: MidiMessage(self.response(address, &data)),
            address,
            reached,
        })
    }

    /// Serves the following payload, from its first pass, under the same consent.
    #[expect(
        clippy::should_implement_trait,
        reason = "the published name; a transfer is not an iterator"
    )]
    pub fn next(&mut self) -> Result<(), Fault> {
        self.admitted()?;
        let Some(payload) = self.following.next() else {
            let mut fault = Fault::refused("no payload follows");
            fault.written = self.written;
            return Err(fault);
        };
        self.payload = payload;
        self.pass = 0;
        self.over = false;
        Ok(())
    }

    fn admitted(&self) -> Result<(), Fault> {
        let why = match self.consented {
            Consented::Given => return Ok(()),
            Consented::Asked => "no consent of the person yet",
            Consented::Closed => "the transfer is closed",
        };
        let mut fault = Fault::refused(why);
        fault.written = self.written;
        Err(fault)
    }

    /// Where in the file the device's `address` is: with `file_blocks`, it sees only the first
    /// `served` bytes of each of the first `count` blocks.
    fn offset(&self, address: u64) -> u64 {
        let Some(blocks) = &self.settings.file_blocks else {
            return address;
        };
        let (count, bytes, served) = (
            blocks.count as u64,
            blocks.bytes as u64,
            blocks.served as u64,
        );
        if address < count.saturating_mul(served) {
            (address / served) * bytes + address % served
        } else {
            address.saturating_add(count.saturating_mul(bytes - served))
        }
    }

    /// The address and length a request asks for; None for a foreign or damaged message.
    fn read(&self, message: &[u8]) -> Option<(u32, u32)> {
        let body = message.strip_prefix(&[0xF0])?.strip_suffix(&[0xF7])?;
        let bytes = osd::decode(osd::Coding::Bits7LsbFirst, body).ok()?;
        let rest = bytes.strip_prefix(self.settings.header.as_slice())?;
        if rest.len() != SIZE + COUNTED + 1 {
            return None;
        }
        let (size, counted) = rest.split_at(SIZE);
        let (counted, sum) = counted.split_at(COUNTED);
        if size != [COUNTED as u8, 0, 0] || counted[0] != 0 || sum != [check(counted)] {
            return None;
        }
        let address = u32::from_le_bytes(counted[1..5].try_into().ok()?);
        let length = u32::from_le_bytes([counted[5], counted[6], counted[7], 0]);
        Some((address, length))
    }

    fn response(&self, address: u32, data: &[u8]) -> Vec<u8> {
        let mut bytes = self.settings.header.clone();
        bytes.extend(&((COUNTED + data.len()) as u32).to_le_bytes()[..SIZE]);
        let from = bytes.len();
        bytes.push(0);
        bytes.extend(address.to_le_bytes());
        bytes.extend(&(data.len() as u32).to_le_bytes()[..3]);
        bytes.extend_from_slice(data);
        let sum = check(&bytes[from..]);
        bytes.push(sum);
        let mut message = vec![0xF0];
        message.extend(osd::encode_chunk(osd::Coding::Bits7LsbFirst, &bytes));
        message.push(0xF7);
        message
    }
}

/// The consent is named after what it covers, so that the same payloads ask under the same
/// identifier and different ones under another.
fn consent_id(payloads: &[Payload]) -> ConsentId {
    let mut hasher = Sha256::new();
    for payload in payloads {
        hasher.update(payload.sha256.as_bytes());
    }
    let mut first = [0; 8];
    first.copy_from_slice(&hasher.finalize()[..8]);
    ConsentId(u64::from_le_bytes(first))
}

pub(super) fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn check(bytes: &[u8]) -> u8 {
    !bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}
