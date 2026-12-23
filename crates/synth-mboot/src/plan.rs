//! What a write changes, as `web/lib/unit.js` of the web page of M-Flasher (MIT) plans it for
//! an FM-1: the image the device is served, and what it leaves or replaces.

use crate::flash::{
    app_read, app_status, app_table, package_image, AppStatus, Entry, Package, BOOT_AREA,
    MEMORY_SIZE, SECTOR,
};
use crate::{Area, NotWritten, Warning};

/// The key of the chips the firmwares are written for.
pub(crate) const CHIP_KEY: u16 = 0x980F;
/// The key area at the end of the memory, which stays the device's.
const KEY_AREA: (usize, usize) = (0xFF000, MEMORY_SIZE);
const CALIBRATION: (usize, usize) = (0xC1000, 0xC2000);
const MODELS: [&str; 5] = ["FM-1", "MiniFM", "SMK-37 Pro", "SMK-37 Elite", "SMK-37+VA"];

/// The image to serve, and the warnings of the write. No image when the memory already holds it.
#[derive(Debug)]
pub(crate) struct Plan {
    pub image: Option<Vec<u8>>,
    pub warnings: Vec<Warning>,
}

/// Why a write cannot be planned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The firmware does not open with the key of the chip.
    Key,
    /// The firmware does not fit the memory, or would reach what the device keeps.
    Image,
}

/// The model and version the installed firmware names, the highest version winning.
fn installed(flash: &[u8], key: u16) -> Option<(&'static str, String)> {
    if app_status(flash, key) == AppStatus::NotFound {
        return None;
    }
    let table = app_table(flash, key);
    let app = table.iter().find(|e| e.name == "app.bin")?;
    if BOOT_AREA.saturating_add(app.addr).saturating_add(app.len) > flash.len() {
        return None;
    }
    let text = app_read(flash, app.addr, app.len, key);
    let mut found: Vec<(&'static str, String)> = Vec::new();
    for model in MODELS {
        let prefix = format!("{model}_");
        for (at, window) in text.windows(prefix.len()).enumerate() {
            if window != prefix.as_bytes() {
                continue;
            }
            let from = at + prefix.len();
            if let Some(digits) = text.get(from..from + 3) {
                if digits.iter().all(u8::is_ascii_digit) {
                    found.push((model, digits.iter().map(|&d| char::from(d)).collect()));
                }
            }
        }
    }
    found.sort_by(|a, b| a.1.cmp(&b.1));
    let mut unique: Vec<(&'static str, String)> = Vec::new();
    for identity in found {
        if !unique.contains(&identity) {
            unique.push(identity);
        }
    }
    unique.pop()
}

/// Whether a memory holds the FM-1 015 of the maker.
pub(crate) fn holds_v15(flash: &[u8]) -> bool {
    matches!(installed(flash, CHIP_KEY), Some(("FM-1", version)) if version == "015")
}

/// The ranges with the factory data of this device.
fn factory(flash: &[u8]) -> Vec<(usize, usize)> {
    let mut ranges = vec![KEY_AREA];
    if flash.get(0xC1224..0xC122C) == Some(b"trimdat\0") {
        ranges.push(CALIBRATION);
    }
    ranges
}

fn overlaps(ranges: &[(usize, usize)], from: usize, to: usize) -> bool {
    ranges.iter().any(|&(a, b)| from < b && a < to)
}

/// Where each region of the firmware in place ends up, sector by sector.
fn sector_areas(flash: &[u8], key: u16) -> Vec<Option<Area>> {
    let mut out = vec![None; flash.len() / SECTOR];
    let mut mark = |area: Area, start: usize, end: usize| {
        let last = end.div_ceil(SECTOR).min(out.len());
        for slot in out.iter_mut().take(last).skip(start / SECTOR) {
            *slot = Some(area);
        }
    };
    let table = app_table(flash, key);
    let ends = table
        .iter()
        .filter(|e| e.is_file())
        .map(|e| BOOT_AREA + e.addr + e.len);
    if let Some(mut end) = ends.max() {
        // PRCT: the code area the firmware protects
        for e in &table {
            if e.name == "PRCT" && e.addr == 0 && e.len <= flash.len() {
                end = end.max(e.len);
            }
        }
        mark(Area::Firmware, BOOT_AREA, end);
        for e in table.iter().filter(|e| e.is_region()) {
            let area = match e.name.as_str() {
                "VM" => Area::Settings,
                "BTIF" => Area::Pairings,
                "USRTRIM" => Area::Calibration,
                "USRFLASH" => Area::Presets,
                "SEQ64" => Area::Sequences,
                "USR" => Area::Sounds,
                _ => continue,
            };
            if e.len > 0 && e.addr.saturating_add(e.len) <= flash.len() {
                mark(area, e.addr, e.addr + e.len);
            }
        }
    } else {
        mark(Area::Firmware, BOOT_AREA, 0x93000);
        mark(Area::Settings, 0x93000, 0xE9000);
        mark(Area::Pairings, 0xE9000, 0xEA000);
        mark(Area::Sounds, 0xEA000, 0xFC000);
    }
    mark(Area::Boot, 0, BOOT_AREA);
    mark(Area::Mac, KEY_AREA.0, KEY_AREA.1);
    out
}

/// The image that brings `flash` to `target`: its first sectors, up to the last that differs.
fn image(flash: &[u8], target: &[u8]) -> Option<Vec<u8>> {
    let last = flash
        .chunks(SECTOR)
        .zip(target.chunks(SECTOR))
        .rposition(|(a, b)| a != b)?;
    let size = ((last + 1) * SECTOR).max(BOOT_AREA + SECTOR);
    Some(package_image(&target[..size]))
}

/// Putting a copy back: everything a write over MIDI reaches.
pub(crate) fn restore(flash: &[u8], copy: &[u8], key: u16) -> Result<Plan, Refusal> {
    if app_status(copy, key) == AppStatus::NotFound {
        return Err(Refusal::Key);
    }
    let mut target = flash.to_vec();
    target[BOOT_AREA..KEY_AREA.0].copy_from_slice(&copy[BOOT_AREA..KEY_AREA.0]);
    for (a, b) in factory(flash) {
        target[a..b].copy_from_slice(&flash[a..b]);
    }
    let mut warnings = Vec::new();
    if copy[..BOOT_AREA] != flash[..BOOT_AREA] {
        warnings.push(Warning::LoaderNotRestored);
    }
    Ok(Plan {
        image: image(flash, &target),
        warnings,
    })
}

/// The package's memory, when the chip opens its firmware and it fits.
pub(crate) fn fits(package: &Package, key: u16) -> Result<Vec<u8>, Refusal> {
    let end = package.flash.len();
    if end > MEMORY_SIZE {
        return Err(Refusal::Image);
    }
    let mut padded = vec![0xFF; MEMORY_SIZE];
    padded[..end].copy_from_slice(&package.flash);
    if app_status(&padded, key) != AppStatus::Ok {
        return Err(Refusal::Key);
    }
    // the firmware is all in the package's image: past it, only data is written
    let firmware_end = app_table(&padded, key)
        .iter()
        .map(|e| {
            if e.is_file() {
                BOOT_AREA + e.addr + e.len
            } else if e.name == "PRCT" {
                e.addr.saturating_add(e.len)
            } else {
                0
            }
        })
        .max()
        .unwrap_or(0);
    if firmware_end > end || overlaps(&[KEY_AREA], BOOT_AREA, end) {
        return Err(Refusal::Image);
    }
    Ok(padded)
}

fn regions(flash: &[u8], key: u16) -> Vec<(String, usize, usize)> {
    let mut regions: Vec<_> = app_table(flash, key)
        .into_iter()
        .filter(Entry::is_region)
        .map(|e| (e.name, e.addr, e.len))
        .collect();
    regions.sort();
    regions
}

/// Installing the firmware of a package.
pub(crate) fn firmware(flash: &[u8], package: &Package, key: u16) -> Result<Plan, Refusal> {
    let padded = fits(package, key)?;
    let end = package.flash.len();
    let factory = factory(flash);
    if overlaps(&factory, BOOT_AREA, end) {
        return Err(Refusal::Image);
    }
    let mut warnings = Vec::new();
    if let Some((model, _)) = installed(flash, key) {
        if model != "SMK-37+VA" && model != package.model {
            warnings.push(Warning::OtherModel {
                package: package.model.clone(),
                in_place: model.into(),
            });
        }
    }
    let old = regions(flash, key);
    if !old.is_empty() && old != regions(&padded, key) {
        warnings.push(Warning::DataElsewhere);
    }
    let mut target = flash.to_vec();
    target[BOOT_AREA..end].copy_from_slice(&package.flash[BOOT_AREA..]);
    write_resources(
        flash,
        &padded,
        package,
        key,
        &factory,
        &mut target,
        &mut warnings,
    );
    Ok(Plan {
        image: image(flash, &target),
        warnings,
    })
}

/// The resources that say where they go, as their own loader writes them.
fn write_resources(
    flash: &[u8],
    padded: &[u8],
    package: &Package,
    key: u16,
    factory: &[(usize, usize)],
    target: &mut [u8],
    warnings: &mut Vec<Warning>,
) {
    let end = package.flash.len();
    let declared: Vec<(usize, usize)> = app_table(padded, key)
        .iter()
        .filter(|e| e.is_region() && e.addr >= end)
        .map(|e| (e.addr, e.addr.saturating_add(e.len)))
        .collect();
    let areas = sector_areas(flash, key);
    let mut written: Vec<(&str, usize, usize)> = Vec::new();
    for resource in &package.resources {
        let len = resource.data.len();
        let at = resource.addr.unwrap_or(0);
        let to = at.saturating_add(len);
        let why = if resource.addr.is_none() {
            Some(NotWritten::NoAddress)
        } else if len == 0 || len % SECTOR != 0 {
            Some(NotWritten::NotWholeSectors)
        } else if to > MEMORY_SIZE {
            Some(NotWritten::PastMemory)
        } else if at < BOOT_AREA {
            Some(NotWritten::InBootArea)
        } else if at < end {
            Some(NotWritten::InsideFirmware)
        } else if at % SECTOR != 0 {
            Some(NotWritten::NotOnSector)
        } else if !declared.iter().any(|&(a, b)| a <= at && to <= b) {
            Some(NotWritten::OutsideDataRegions)
        } else if overlaps(factory, at, to) {
            Some(NotWritten::FactoryData)
        } else {
            written
                .iter()
                .find(|&&(_, a, b)| at < b && a < to)
                .map(|&(other, _, _)| NotWritten::Overlaps {
                    other: other.into(),
                })
        };
        if let Some(why) = why {
            warnings.push(Warning::ResourceNotWritten {
                name: resource.name.clone(),
                why,
            });
            continue;
        }
        written.push((&resource.name, at, to));
        if flash[at..to] == resource.data[..] {
            continue;
        }
        // the sectors whose data it replaces
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut touched = Vec::new();
        for s in (at..to).step_by(SECTOR) {
            let now = &flash[s..s + SECTOR];
            if now == &resource.data[s - at..s - at + SECTOR] || now.iter().all(|&b| b == 0xFF) {
                continue;
            }
            let (from, until) = (s as u32, (s + SECTOR) as u32);
            match ranges.last_mut() {
                Some(last) if last.1 == from => last.1 = until,
                _ => ranges.push((from, until)),
            }
            if let Some(area) = areas[s / SECTOR] {
                if !touched.contains(&area) {
                    touched.push(area);
                }
            }
        }
        if !ranges.is_empty() {
            warnings.push(Warning::ResourceReplaces {
                name: resource.name.clone(),
                ranges,
                areas: touched,
            });
        }
        target[at..to].copy_from_slice(&resource.data);
    }
}
