//! A simulated FM-1 and the fabricated inputs of tests/fixtures, in bytes alone: shared by the
//! tests through the interface (tests/it) and by the internal tests (src/tests).
#![allow(dead_code, reason = "each test executable uses its own part")]

use sha2::{Digest, Sha256};

pub const UPDATE: [u8; 6] = [0xF0, 0x22, 0x24, 0x35, 0x7F, 0xF7];
pub const STAGE_END: u32 = 0xE000_0000;
pub const IMAGE_END: u32 = 0xF000_0000;
pub const STAGE_IDENTITY: &str = "ota-FM-1_900";
pub const CHIP: u32 = 0x85_6014;
pub const KEY: u16 = 0x980F;
pub const UID: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

macro_rules! fixture {
    ($name:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/",
            $name
        ))
        .to_vec()
    };
}

pub fn package(name: &str) -> Vec<u8> {
    match name {
        "plain" => fixture!("plain.fwsc"),
        "mini" => fixture!("mini.fwsc"),
        "elsewhere" => fixture!("elsewhere.fwsc"),
        "resource-unplaced" => fixture!("resource-unplaced.fwsc"),
        "resource-inside" => fixture!("resource-inside.fwsc"),
        "resource-replaces" => fixture!("resource-replaces.fwsc"),
        "other-key" => fixture!("other-key.fwsc"),
        _ => panic!("no fixture {name}"),
    }
}

pub fn memory_v15() -> Vec<u8> {
    let sparse = fixture!("memory-v15.sparse");
    let mut memory = vec![0xFF; 0x10_0000];
    let mut rest = sparse.as_slice();
    while !rest.is_empty() {
        let (at, length) = (le32(rest) as usize, le32(&rest[4..]) as usize);
        memory[at..at + length].copy_from_slice(&rest[8..8 + length]);
        rest = &rest[8 + length..];
    }
    memory
}

/// Marks a memory as holding a factory calibration (`trimdat`), which the device keeps.
pub fn calibrate(memory: &mut [u8]) {
    memory[0xC1224..0xC122C].copy_from_slice(b"trimdat\0");
}

pub fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, &b| {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        c
    })
}

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |mut c, &b| {
        c ^= u16::from(b) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 {
                (c << 1) ^ 0x1021
            } else {
                c << 1
            };
        }
        c
    })
}

fn enc(data: &[u8]) -> Vec<u8> {
    enc_with(data, 0xFFFF)
}

fn enc_with(data: &[u8], mut key: u16) -> Vec<u8> {
    data.iter()
        .map(|&b| {
            let out = b ^ key as u8;
            key = (key << 1) ^ if key & 0x8000 != 0 { 0x1021 } else { 0 };
            out
        })
        .collect()
}

/// The image a .fwsc holds: its bytes without the identity markers of its 20 first blocks.
pub fn image_of(raw: &[u8]) -> Vec<u8> {
    let mut image: Vec<u8> = raw[..20 * 48]
        .chunks(48)
        .flat_map(|c| c[..47].to_vec())
        .collect();
    image.extend_from_slice(&raw[20 * 48..]);
    image
}

/// A .fwsc of `identity` whose flash.bin is that of `base`, grown with 0xFF to `size` bytes.
pub fn grown_package(base: &[u8], identity: &str, size: usize) -> Vec<u8> {
    let mut flash = image_of(base)[0x400..].to_vec();
    flash.resize(size, 0xFF);
    packed(identity, &flash, &[])
}

/// A resource of a fabricated package: its name, its address and its bytes.
pub type Resource<'a> = (&'a str, u32, Vec<u8>);

/// A .fwsc of `identity` with the flash.bin of `base`, whose app table also declares the data
/// region `region` (name, address, length), and these resources.
pub fn package_with(
    base: &[u8],
    identity: &str,
    region: Option<(&str, u32, u32)>,
    resources: &[Resource],
) -> Vec<u8> {
    let mut flash = image_of(base)[0x400..].to_vec();
    if let Some((name, address, length)) = region {
        // the fifth record of the app table, after app.bin and the regions of `base`
        let mut record = [0u8; 32];
        record[4..8].copy_from_slice(&address.to_le_bytes());
        record[8..12].copy_from_slice(&length.to_le_bytes());
        record[12] = 0x12;
        record[16..16 + name.len()].copy_from_slice(name.as_bytes());
        let sum = crc16(&record[2..]);
        record[..2].copy_from_slice(&sum.to_le_bytes());
        let at = 0x4000 + 4 * 32;
        flash[at..at + 32].copy_from_slice(&enc_with(&record, KEY ^ ((4 * 32) >> 2)));
    }
    packed(identity, &flash, resources)
}

/// The .fwsc of a flash.bin (type 0) and its resources (type 101).
fn packed(identity: &str, flash: &[u8], resources: &[Resource]) -> Vec<u8> {
    let mut files = vec![(0u16, "flash.bin", 0u32, flash)];
    files.extend(
        resources
            .iter()
            .map(|(name, address, data)| (101, *name, *address, data.as_slice())),
    );
    let (mut list, mut data) = (Vec::new(), Vec::new());
    for &(kind, name, address, bytes) in &files {
        let mut entry = [0u8; 0x50];
        entry[..2].copy_from_slice(&kind.to_le_bytes());
        entry[4..6].copy_from_slice(&crc16(bytes).to_le_bytes());
        entry[8..12].copy_from_slice(&(0x400 + data.len() as u32).to_le_bytes());
        entry[12..16].copy_from_slice(&(bytes.len() as u32).to_le_bytes());
        entry[0x14..0x18].copy_from_slice(&address.to_le_bytes());
        entry[0x40..0x40 + name.len()].copy_from_slice(name.as_bytes());
        list.extend(enc(&entry));
        data.extend_from_slice(bytes);
    }
    let mut head = vec![0u8; 0x40];
    head[2..4].copy_from_slice(&crc16(&list).to_le_bytes());
    head[4..8].copy_from_slice(&(0x400 + data.len() as u32).to_le_bytes());
    head[8] = files.len() as u8;
    let sum = crc16(&head[2..]);
    head[0..2].copy_from_slice(&sum.to_le_bytes());
    let mut image = vec![0xFF; 0x400];
    image[..0x40].copy_from_slice(&enc(&head));
    image[0x40..0x40 + list.len()].copy_from_slice(&list);
    image.extend(data);
    let mut raw = Vec::new();
    for (i, block) in image[..20 * 47].chunks(47).enumerate() {
        raw.extend_from_slice(block);
        raw.push(
            identity
                .as_bytes()
                .get(i)
                .map_or(0x7D, |c| c.wrapping_add(i as u8 + 1)),
        );
    }
    raw.extend_from_slice(&image[20 * 47..]);
    raw
}

/// F0, the 7-bit packing of `00 59, command, length u24, body, complement of the sum`, F7.
pub fn frame(command: u8, body: &[u8]) -> Vec<u8> {
    let n = (body.len() as u32).to_le_bytes();
    let mut bytes = vec![0, 0x59, command, n[0], n[1], n[2]];
    bytes.extend_from_slice(body);
    bytes.push(!body.iter().fold(0u8, |a, &b| a.wrapping_add(b)));
    let mut out = vec![0xF0];
    let (mut acc, mut bits) = (0u32, 0);
    for b in bytes {
        acc |= u32::from(b) << bits;
        bits += 8;
        while bits >= 7 {
            out.push((acc & 0x7F) as u8);
            acc >>= 7;
            bits -= 7;
        }
    }
    if bits > 0 {
        out.push((acc & 0x7F) as u8);
    }
    out.push(0xF7);
    out
}

fn unframe(message: &[u8]) -> Option<(u8, Vec<u8>)> {
    let packed = message.strip_prefix(&[0xF0])?.strip_suffix(&[0xF7])?;
    let (mut acc, mut bits, mut bytes) = (0u32, 0, Vec::new());
    for &b in packed {
        acc |= u32::from(b) << bits;
        bits += 7;
        while bits >= 8 {
            bytes.push(acc as u8);
            acc >>= 8;
            bits -= 8;
        }
    }
    if bytes.len() < 7 || bytes[..2] != [0, 0x59] {
        return None;
    }
    let body = bytes[6..bytes.len() - 1].to_vec();
    (frame(bytes[2], &body) == message).then_some((bytes[2], body))
}

/// What a message of the computer is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    Identity,
    Info,
    Read { address: u32, count: u32 },
    Check { address: u32, count: u32 },
    Update,
    Block { address: u32, data: Vec<u8> },
    Other,
}

pub fn sent(message: &[u8]) -> Sent {
    if message == UPDATE {
        return Sent::Update;
    }
    let u24 = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], 0]);
    match unframe(message) {
        Some((0x11, b)) if b.is_empty() => Sent::Identity,
        Some((0x12, b)) if b.is_empty() => Sent::Info,
        Some((c @ (0x23 | 0x24), b)) if b.len() == 8 && b[0] == 0 => {
            let (address, count) = (le32(&b[1..]), u24(&b[5..]));
            if c == 0x23 {
                Sent::Read { address, count }
            } else {
                Sent::Check { address, count }
            }
        }
        Some((0x30, b)) if b.len() >= 8 && b.len() == 8 + u24(&b[5..]) as usize => Sent::Block {
            address: le32(&b[1..]),
            data: b[8..].to_vec(),
        },
        _ => Sent::Other,
    }
}

/// The request of a block, as the device sends it.
pub fn block_request(address: u32, length: u32) -> Vec<u8> {
    let mut body = vec![0];
    body.extend(address.to_le_bytes());
    body.extend(&length.to_le_bytes()[..3]);
    frame(0x30, &body)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// A firmware, or a loader when its identity starts with `ota-`: it answers its identity only.
    Program(String),
    Stage,
    Mute,
    /// Restarting: its port is not there.
    Gone,
}

#[derive(Debug, Default)]
pub struct Upload {
    pub data: Vec<u8>,
    pub total: Option<usize>,
}

pub struct Device {
    pub mode: Mode,
    pub memory: Vec<u8>,
    pub chip: u32,
    pub unique_id: [u8; 8],
    /// The identity it takes after an image was written.
    pub after_write: String,
    /// What it comes back as after the stage was stored.
    pub after_stage: Mode,
    /// How many update requests it lets pass without asking any block.
    pub deaf_updates: u32,
    /// Whether the CRC-32 it computes is that of its memory.
    pub honest_crc: bool,
    pub upload: Option<Upload>,
    /// The packages it received whole, in order.
    pub received: Vec<Vec<u8>>,
    /// What its port comes back as.
    pub returning: Option<Mode>,
}

impl Device {
    pub fn v15() -> Device {
        Device {
            mode: Mode::Program("FM-1_015".into()),
            memory: memory_v15(),
            chip: CHIP,
            unique_id: UID,
            after_write: "FM-1_967".into(),
            after_stage: Mode::Stage,
            deaf_updates: 0,
            honest_crc: true,
            upload: None,
            received: Vec::new(),
            returning: None,
        }
    }

    pub fn come_back(&mut self) {
        if let Some(mode) = self.returning.take() {
            self.mode = mode;
        }
    }

    fn identity(&self) -> Option<&str> {
        match &self.mode {
            Mode::Program(name) => Some(name),
            Mode::Stage => Some(STAGE_IDENTITY),
            Mode::Mute | Mode::Gone => None,
        }
    }

    /// What the device answers to a message of the computer.
    pub fn hear(&mut self, message: &[u8]) -> Option<Vec<u8>> {
        let stage = self.mode == Mode::Stage;
        match sent(message) {
            Sent::Identity => self.identity().map(|name| {
                let mut body = name.as_bytes().to_vec();
                body.resize(27, 0);
                frame(0x11, &body)
            }),
            Sent::Info if stage => {
                let mut body = b"MBOOT".to_vec();
                body.extend([1, 2, 0]);
                body.extend(KEY.to_le_bytes());
                body.extend((self.memory.len() as u32).to_le_bytes());
                body.extend(self.chip.to_le_bytes());
                body.extend(self.unique_id);
                body.extend(b"\0\x000.9.0\0");
                Some(frame(0x12, &body))
            }
            Sent::Read { address, count } if stage => {
                let range = address as usize..(address + count) as usize;
                let mut body = unframe(message)?.1;
                body.extend_from_slice(&self.memory[range]);
                Some(frame(0x23, &body))
            }
            Sent::Check { address, count } if stage => {
                let range = address as usize..(address + count) as usize;
                let mut body = unframe(message)?.1;
                let sum = crc32(&self.memory[range]) ^ u32::from(!self.honest_crc);
                body.extend(sum.to_le_bytes());
                Some(frame(0x24, &body))
            }
            Sent::Update if self.identity().is_some() => {
                if self.deaf_updates > 0 {
                    self.deaf_updates -= 1;
                    return None;
                }
                self.upload = Some(Upload::default());
                Some(block_request(0, 0x40))
            }
            Sent::Block { address, data } => self.take(address, &data),
            _ => None,
        }
    }

    fn take(&mut self, address: u32, data: &[u8]) -> Option<Vec<u8>> {
        let end = if self.mode == Mode::Stage {
            IMAGE_END
        } else {
            STAGE_END
        };
        let upload = self.upload.as_mut()?;
        if address == end {
            assert_eq!(data, b"success\0");
            let package = self.upload.take()?.data;
            if end == IMAGE_END {
                let flash = &package[0x400..];
                self.memory[..flash.len()].copy_from_slice(flash);
                self.returning = Some(Mode::Program(self.after_write.clone()));
            } else {
                self.returning = Some(self.after_stage.clone());
            }
            self.received.push(package);
            self.mode = Mode::Gone;
            return None;
        }
        assert_eq!(address as usize, upload.data.len(), "the block asked for");
        upload.data.extend_from_slice(data);
        let total = *upload
            .total
            .get_or_insert_with(|| le32(&enc(&upload.data[..0x40])[4..]) as usize);
        let at = upload.data.len();
        Some(if at == total {
            block_request(end, 8)
        } else {
            block_request(at as u32, (total - at).min(512) as u32)
        })
    }
}
