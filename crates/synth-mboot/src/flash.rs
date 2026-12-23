//! The formats of a memory and of a firmware package, as `web/lib/formats.js` of the web page of
//! M-Flasher (MIT) reads and writes them.

use sha2::{Digest, Sha256};

pub(crate) const SECTOR: usize = 0x1000;
pub(crate) const BOOT_AREA: usize = 0x4000;
pub(crate) const MEMORY_SIZE: usize = 0x10_0000;

const BLOCK: usize = 48;
const KEEP: usize = 47;
const SENTINEL: u8 = 0x7D;
const RESOURCE_TYPE: u16 = 101;

pub(crate) fn sha_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn crc16(data: &[u8]) -> u16 {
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

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|i| {
        (0..8).fold(i as u32, |c, _| {
            if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            }
        })
    });
    !data
        .iter()
        .fold(!0u32, |c, &b| table[usize::from(c as u8 ^ b)] ^ (c >> 8))
}

/// JieLi's ENC cipher, its own inverse.
fn enc(data: &[u8], mut key: u16) -> Vec<u8> {
    data.iter()
        .map(|&b| {
            let out = b ^ key as u8;
            key = (key << 1) ^ if key & 0x8000 != 0 { 0x1021 } else { 0 };
            out
        })
        .collect()
}

pub(crate) fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

pub(crate) fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn cstr(b: &[u8]) -> String {
    b.iter()
        .take_while(|&&c| c != 0)
        .map(|&c| char::from(c))
        .collect()
}

/// A record of a file table.
pub(crate) struct Entry {
    pub data_crc: u16,
    pub addr: usize,
    pub len: usize,
    pub attr: u8,
    pub name: String,
}

impl Entry {
    /// A region descriptor (VM, BTIF, ...), whose address is absolute.
    pub fn is_region(&self) -> bool {
        self.attr == 0x12 || self.attr == 0x92
    }

    /// A file, whose address is in the app area.
    pub fn is_file(&self) -> bool {
        self.attr == 0x82
    }
}

/// The record of 32 bytes, when its CRC holds.
fn entry(raw: &[u8]) -> Option<Entry> {
    (crc16(&raw[2..32]) == u16_at(raw, 0)).then(|| Entry {
        data_crc: u16_at(raw, 2),
        addr: u32_at(raw, 4) as usize,
        len: u32_at(raw, 8) as usize,
        attr: raw[12],
        name: cstr(&raw[16..32]),
    })
}

/// `n` plain bytes at `offset` of the app area.
pub(crate) fn app_read(flash: &[u8], offset: usize, n: usize, key: u16) -> Vec<u8> {
    let first = offset - offset % 32;
    let mut out = Vec::new();
    let mut a = first;
    while a < offset.saturating_add(n) {
        let start = BOOT_AREA.saturating_add(a);
        let Some(chunk) = flash.get(start..start.saturating_add(32)) else {
            break;
        };
        out.extend(enc(chunk, key ^ (a >> 2) as u16));
        a += 32;
    }
    let skip = (offset % 32).min(out.len());
    out.drain(..skip);
    out.truncate(n);
    out
}

/// The files and region descriptors of the app area.
pub(crate) fn app_table(flash: &[u8], key: u16) -> Vec<Entry> {
    (0..16)
        .map_while(|i| {
            let raw = app_read(flash, 32 * i, 32, key);
            (raw.len() == 32).then(|| entry(&raw)).flatten()
        })
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum AppStatus {
    Ok,
    Damaged,
    NotFound,
}

/// Whether the files of the app area are there and whole.
pub(crate) fn app_status(flash: &[u8], key: u16) -> AppStatus {
    let table = app_table(flash, key);
    let mut files = table.iter().filter(|e| e.is_file()).peekable();
    if files.peek().is_none() {
        return AppStatus::NotFound;
    }
    let whole = files.all(|e| {
        BOOT_AREA.saturating_add(e.addr).saturating_add(e.len) <= flash.len()
            && crc16(&app_read(flash, e.addr, e.len, key)) == e.data_crc
    });
    if whole {
        AppStatus::Ok
    } else {
        AppStatus::Damaged
    }
}

/// A resource of a package: data a firmware reads in place.
#[derive(Debug)]
pub(crate) struct Resource {
    pub name: String,
    pub addr: Option<usize>,
    pub data: Vec<u8>,
}

/// An M-UPGRADE `.fwsc`, with its `flash.bin`.
#[derive(Debug)]
pub(crate) struct Package {
    pub model: String,
    pub flash: Vec<u8>,
    pub resources: Vec<Resource>,
}

/// The identity a package announces and the image a device is served.
pub(crate) fn unpack(raw: &[u8]) -> Option<(String, Vec<u8>)> {
    if raw.len() < 0x1000 {
        return None;
    }
    let mut blocks = 0;
    while blocks < 20 || raw[blocks * BLOCK + KEEP] == SENTINEL {
        blocks += 1;
        if (blocks + 1) * BLOCK > raw.len() {
            return None;
        }
    }
    let identity = (0..blocks)
        .map(|i| (i, raw[i * BLOCK + KEEP]))
        .take_while(|&(_, m)| m != SENTINEL)
        .map(|(i, m)| char::from(m.wrapping_sub(i as u8 + 1)))
        .collect();
    let mut image = Vec::with_capacity(raw.len() - blocks);
    for block in raw[..blocks * BLOCK].chunks(BLOCK) {
        image.extend_from_slice(&block[..KEEP]);
    }
    image.extend_from_slice(&raw[blocks * BLOCK..]);
    Some((identity, image))
}

/// The package, checked; `None` when it is damaged or holds no flash image.
pub(crate) fn parse_package(raw: &[u8]) -> Option<Package> {
    let (identity, image) = unpack(raw)?;
    let head = enc(image.get(..0x40)?, 0xFFFF);
    if crc16(&head[2..]) != u16_at(&head, 0) {
        return None;
    }
    let count = usize::from(u16_at(&head, 8));
    let list = image.get(0x40..0x40 + 0x50 * count)?;
    if crc16(list) != u16_at(&head, 2) {
        return None;
    }
    let mut flash: Option<(u16, u16, &[u8])> = None;
    let mut resources = Vec::new();
    for stored in list.chunks(0x50) {
        let e = enc(stored, 0xFFFF);
        let offset = u32_at(&e, 8) as usize;
        let size = u32_at(&e, 12) as usize;
        let data = image.get(offset..offset.checked_add(size)?)?;
        let (kind, crc) = (u16_at(&e, 0), u16_at(&e, 4));
        let name = cstr(&e[0x40..]);
        if kind == RESOURCE_TYPE {
            if crc16(data) != crc {
                return None;
            }
            let shown: String = name
                .chars()
                .map(|c| if c.is_ascii_graphic() { c } else { '?' })
                .collect();
            let addr = u32_at(&e, 0x14) as usize;
            resources.push(Resource {
                name: if shown.is_empty() {
                    "resource".into()
                } else {
                    shown
                },
                addr: (addr != 0).then_some(addr),
                data: data.to_vec(),
            });
        }
        // another file named flash.bin doesn't take the flash image's place
        if name == "flash.bin" && (kind == 0 || flash.is_none()) {
            flash = Some((kind, crc, data));
        }
    }
    let (kind, crc, data) = flash?;
    if kind != 0 || crc16(data) != crc || data.len() <= BOOT_AREA || data.len() % SECTOR != 0 {
        return None;
    }
    let model = identity
        .rsplit_once('_')
        .map_or(identity.as_str(), |(model, _)| model)
        .to_string();
    let flash = data.to_vec();
    Some(Package {
        model,
        flash,
        resources,
    })
}

/// A package a device installs from: a header at 0, and the first bytes of the memory at 0x400.
pub(crate) fn package_image(flash: &[u8]) -> Vec<u8> {
    const OFFSET: usize = 0x400;
    let size = (flash.len() as u32).to_le_bytes();
    let mut entry = [0u8; 0x50];
    entry[4..6].copy_from_slice(&crc16(flash).to_le_bytes());
    entry[8..12].copy_from_slice(&(OFFSET as u32).to_le_bytes());
    entry[12..16].copy_from_slice(&size);
    entry[16..20].copy_from_slice(&size);
    entry[0x40..0x49].copy_from_slice(b"flash.bin");
    let stored = enc(&entry, 0xFFFF);
    let mut head = [0u8; 0x40];
    head[2..4].copy_from_slice(&crc16(&stored).to_le_bytes());
    head[4..8].copy_from_slice(&((OFFSET + flash.len()) as u32).to_le_bytes());
    head[8] = 1;
    let crc = crc16(&head[2..]);
    head[0..2].copy_from_slice(&crc.to_le_bytes());
    let mut image = vec![0xFF; OFFSET];
    image[..0x40].copy_from_slice(&enc(&head, 0xFFFF));
    image[0x40..0x90].copy_from_slice(&stored);
    image.extend_from_slice(flash);
    image
}
