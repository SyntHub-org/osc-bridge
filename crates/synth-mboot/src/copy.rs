//! The copy of a device's memory, in one versioned file.

use sha2::{Digest, Sha256};

use crate::flash::{sha_hex, u32_at, MEMORY_SIZE};
use crate::{Fault, FaultKind, State};

const MAGIC: &[u8] = b"synth-mboot copy";
const VERSION: u8 = 1;
/// The length of a SHA-256 in hexadecimal, and of one in bytes.
const HEX: usize = 64;
const SUM: usize = 32;

/// The memory of a device, copied before a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub(crate) chip: u32,
    pub(crate) unique_id: [u8; 8],
    pub(crate) model: String,
    /// The identity of the firmware the device held.
    pub(crate) firmware: String,
    /// The CRC-32 of the memory, as the device computed it.
    pub(crate) crc32: u32,
    /// The identity of what was about to be written after this copy was made.
    pub(crate) writing: String,
    /// The SHA-256 of the package, or of the copy file, about to be written.
    pub(crate) writing_sum: String,
    pub(crate) memory: Vec<u8>,
}

/// Cuts the next `n` bytes off `rest`.
fn take<'a>(rest: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, tail) = rest.split_at_checked(n)?;
    *rest = tail;
    Some(head)
}

/// Cuts off a text written after its length on one byte.
fn text(rest: &mut &[u8]) -> Option<String> {
    let n = usize::from(take(rest, 1)?[0]);
    String::from_utf8(take(rest, n)?.to_vec()).ok()
}

impl Copy {
    /// The content of a file of version 1, after its version.
    fn parse(mut rest: &[u8]) -> Option<Copy> {
        let chip = u32_at(take(&mut rest, 4)?, 0);
        let unique_id = take(&mut rest, 8)?.try_into().ok()?;
        let crc32 = u32_at(take(&mut rest, 4)?, 0);
        let writing_sum = String::from_utf8(take(&mut rest, HEX)?.to_vec()).ok()?;
        let model = text(&mut rest)?;
        let firmware = text(&mut rest)?;
        let writing = text(&mut rest)?;
        (rest.len() == MEMORY_SIZE).then(|| Copy {
            chip,
            unique_id,
            model,
            firmware,
            crc32,
            writing,
            writing_sum,
            memory: rest.to_vec(),
        })
    }
}

impl Copy {
    /// Reads the file of a copy; refuses another version and a content whose sum differs.
    pub fn read(bytes: &[u8]) -> Result<Copy, Fault> {
        let unreadable = |expected: &str| Fault {
            kind: FaultKind::CopyUnreadable,
            expected: Some(expected.into()),
            found: Some(format!("{} bytes, sha256 {}", bytes.len(), sha_hex(bytes))),
            state: State::NothingSent,
        };
        if bytes.len() < MEMORY_SIZE + SUM {
            return Err(unreadable("a whole copy file"));
        }
        let (content, sum) = bytes.split_at(bytes.len() - SUM);
        if Sha256::digest(content).as_slice() != sum {
            return Err(unreadable("the sum the file carries"));
        }
        content
            .strip_prefix(MAGIC)
            .and_then(|rest| rest.strip_prefix(&[VERSION]))
            .and_then(Copy::parse)
            .ok_or_else(|| unreadable("a copy of version 1"))
    }

    /// The file of the copy.
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.push(VERSION);
        bytes.extend(self.chip.to_le_bytes());
        bytes.extend(self.unique_id);
        bytes.extend(self.crc32.to_le_bytes());
        bytes.extend(self.writing_sum.bytes());
        for text in [&self.model, &self.firmware, &self.writing] {
            // identities of the list or of the V15, far under 255 bytes
            bytes.push(text.len() as u8);
            bytes.extend(text.bytes());
        }
        bytes.extend(&self.memory);
        let sum = Sha256::digest(&bytes);
        bytes.extend_from_slice(&sum);
        bytes
    }
}
