//! The exchange of `midi-block-request`: the device asks for each block, the computer answers
//! with the requested bytes, and each pass ends with `success`. A message is
//! `header, size u24, 0, address u32, length u24, data, check` (little-endian), coded in 7 bits.

use super::Fault;

const DONE: &[u8] = b"success\0";
/// The length of the request that, at its end address, ends a pass.
const END_LENGTH: u32 = 8;
/// The bytes of a message around its header and data: the size, then what it counts and the check.
const SIZE: usize = 3;
const COUNTED: usize = 8;

#[derive(Debug)]
pub(super) struct Exchange {
    settings: osd::BlockRequest,
    pass: usize,
}

pub(super) enum Answer {
    Ignored,
    Block { message: Vec<u8>, reached: usize },
    PassOver { message: Vec<u8>, last: bool },
    Refused(Fault),
}

impl Exchange {
    pub(super) fn new(settings: osd::BlockRequest) -> Exchange {
        Exchange { settings, pass: 0 }
    }

    pub(super) fn answer(&mut self, message: &[u8], file: &[u8]) -> Answer {
        let Some((address, length)) = self.read(message) else {
            return Answer::Ignored;
        };
        if length == END_LENGTH && self.settings.end_addresses.get(self.pass) == Some(&address) {
            self.pass += 1;
            return Answer::PassOver {
                message: self.response(address, DONE),
                last: self.pass == self.settings.end_addresses.len(),
            };
        }
        let end = u64::from(address) + u64::from(length);
        if end > u64::from(address) && self.offset(end - 1) >= file.len() as u64 {
            return Answer::Refused(Fault::new(
                super::FaultKind::WriteRefused,
                Some(format!(
                    "a request within the {} bytes of the file",
                    file.len()
                )),
                Some(format!("{length} bytes at address {address}")),
            ));
        }
        let data: Vec<u8> = (u64::from(address)..end)
            .map(|a| file[self.offset(a) as usize])
            .collect();
        let reached = if length == 0 {
            0
        } else {
            self.offset(end - 1) as usize + 1
        };
        Answer::Block {
            message: self.response(address, &data),
            reached,
        }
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

fn check(bytes: &[u8]) -> u8 {
    !bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}
