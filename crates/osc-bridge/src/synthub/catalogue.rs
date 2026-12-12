//! Where a driver comes from.
//!
//! The catalogue lives on the SyntHub server, which hands it out one driver
//! at a time (`crate::synthub::online`). A driver is named by a file on this machine,
//! or by its catalogue id (`korg/minilogue`) or OSC prefix (`minilogue`, the best
//! variant of the device): linked to the server, the driver is fetched into
//! the cache (`online::cache_dir`), downloaded again only when the server's
//! copy changed, and loaded from there; offline, only the cached drivers are
//! found. A driver the `private` list covers comes from the cache; missing
//! there, it is asked for without the machine's account.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

use crate::mcp::DeviceIndex;
use crate::synthub::mcp::{covers_card, private_device};
use crate::synthub::online::{driver_path, is_driver_id, read_settings, Absent, Account, Fetched, Online};

/// The file of the driver `spec` names: a file on this machine, else a
/// catalogue id or OSC prefix, fetched when linked (`online::linked`), from the
/// cache otherwise or when the server cannot be reached.
pub fn locate(spec: &Path) -> Result<PathBuf> {
    if spec.exists() {
        return Ok(spec.to_path_buf());
    }
    let name = spec.to_str().filter(|s| is_driver_id(s) || is_slug(s))
        .with_context(|| format!("{}: no such file, nor a device (a catalogue id <maker>/<name>, or an OSC prefix)", spec.display()))?;
    let cache = crate::synthub::online::cache_dir().context("no cache directory (HOME is not set)")?;
    let online = crate::synthub::online::linked()?.then(|| Online::new(crate::synthub::online::SERVER));
    from_cache_or_server(name, &cache, online.as_ref())
}

/// A device slug (`minilogue`, `tr_8s`): the OSC prefix without its slash.
pub fn is_slug(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b))
}

/// Driver `name` (an id or a slug), fetched from `online` into `cache`
/// when given, else (or when that fails) as cached. A cached driver the
/// `private` list of the machine covers is served with nothing asked.
pub fn from_cache_or_server(name: &str, cache: &Path, online: Option<&Online>) -> Result<PathBuf> {
    let fetched = match online {
        Some(online) => {
            let private = read_settings()?.private;
            let index = DeviceIndex::build(cache, tier_rank);
            if let (Judged::Private, Some(path)) = (judge(&private, &index, name), cached(name, cache)) {
                return Ok(path);
            }
            Some(designate(online, name, &private, &index).and_then(|d| Ok(fetch_designated(online, &d, cache, &private, &index)?.said(name))))
        }
        None => None,
    };
    match fetched {
        Some(Ok(path)) => return Ok(path),
        Some(Err(e)) => match cached(name, cache) {
            Some(path) => {
                eprintln!("{name}: {e:#}; using the cached copy");
                return Ok(path);
            }
            None => return Err(e),
        },
        None => {}
    }
    cached(name, cache).with_context(|| format!("{name} is not in the drivers cached on this machine ({}), \
        and this copy is offline (osc-bridge privacy --offline off links it to the SyntHub server)", cache.display()))
}

/// Fetch driver `name` (an id, or a slug: its best variant) into `cache`, with no `private` list.
pub fn fetch(online: &Online, name: &str, cache: &Path) -> Result<PathBuf> {
    let index = DeviceIndex::build(cache, tier_rank);
    Ok(fetch_designated(online, &designate(online, name, &[], &index)?, cache, &[], &index)?.said(name))
}

/// What the `private` list says of a name before anything is asked of the service.
enum Judged {
    Private,
    Shared,
    /// The name alone does not tell: the device it designates has to be looked up.
    Unjudged,
}

/// Judge `name` against `private` with the cached drivers of `index`. A name none of them
/// resolves stays open: a slug as soon as the list is not empty (an entry may name the device by
/// its id, maker or another prefix), an id when a prefix of the list is on no cached driver.
fn judge(private: &[String], index: &DeviceIndex, name: &str) -> Judged {
    if private.is_empty() { return Judged::Shared; }
    if private_device(index, private, &serde_json::json!({ "device": name })).is_some() { return Judged::Private; }
    if index.find(name).is_some() { return Judged::Shared; }
    let unknown_prefix = || private.iter().any(|p| !p.trim_start_matches('/').contains('/')
        && !index.entries.iter().any(|e| covers_card(index, std::slice::from_ref(p), &e.id, &e.slug)));
    if !is_driver_id(name) || unknown_prefix() { Judged::Unjudged } else { Judged::Shared }
}

/// Whether the list cannot judge `name` from the name alone.
pub(super) fn unjudged(private: &[String], index: &DeviceIndex, name: &str) -> bool {
    matches!(judge(private, index, name), Judged::Unjudged)
}

/// The driver a name designates, and whether the `private` list covers it.
pub(super) struct Designated {
    pub(super) id: String,
    pub(super) private: bool,
}

/// The driver `name` designates. The service is asked under the machine's account only for a
/// name the list does not cover and can judge alone; an id so judged asks nothing.
pub(super) fn designate(online: &Online, name: &str, private: &[String], index: &DeviceIndex) -> Result<Designated> {
    let judged = judge(private, index, name);
    let account = match judged {
        Judged::Shared if is_driver_id(name) => return Ok(Designated { id: name.to_string(), private: false }),
        Judged::Private if is_driver_id(name) => return Ok(Designated { id: name.to_string(), private: true }),
        Judged::Shared => Account::Presented,
        Judged::Private | Judged::Unjudged => Account::Withheld,
    };
    let found = online.variants_as(account, name)?;
    let id = match found["best"].as_str() {
        _ if is_driver_id(name) => name.to_string(),
        Some(id) => id.to_string(),
        None => return Err(Absent(format!("the SyntHub server named no driver for {name:?}")).into()),
    };
    let covered = matches!(judged, Judged::Private) || designates_private(private, index, &found, &id, name);
    Ok(Designated { id, private: covered })
}

/// Whether the list covers driver `id`, whose OSC prefix the service's answer `found` gives.
fn designates_private(private: &[String], index: &DeviceIndex, found: &serde_json::Value, id: &str, name: &str) -> bool {
    let variants = || found["variants"].as_array().into_iter().flatten();
    let slug = variants().find(|v| v["id"] == id).or_else(|| variants().next())
        .and_then(|v| v["slug"].as_str()).unwrap_or(name);
    covers_card(index, private, id, slug.trim_start_matches('/'))
}

/// Fetch the designated driver into `cache`. Of a private one, every file is asked for without
/// the account; of another, the files it is built on that the list covers are.
pub(super) fn fetch_designated(online: &Online, wanted: &Designated, cache: &Path, private: &[String], index: &DeviceIndex) -> Result<Fetched> {
    online.fetch_driver_parts(&wanted.id, cache, &|file| {
        if wanted.private { return Account::Withheld; }
        if file == wanted.id { return Account::Presented; }
        let covered = match judge(private, index, file) {
            Judged::Private => true,
            // A maker profile is no device: only a `vendor/*` or its name covers it.
            Judged::Unjudged if !file.split_once('/').is_some_and(|(_, f)| f.starts_with("_profile")) =>
                // The doubt is private.
                online.variants_as(Account::Withheld, file)
                    .map_or(true, |found| designates_private(private, index, &found, file, file)),
            _ => false,
        };
        if covered { Account::Withheld } else { Account::Presented }
    })
}

/// Lower is more trustworthy: tested on the device, then observed on it or
/// described by the vendor, then curated OSC surfaces, then community sources,
/// then what was contributed (checked automatically, not reviewed). Every type
/// of the OSD format has its rank, as does the tier of a contribution a product
/// provides (`mcp::source_tier`); an `x-` extension or unknown term ranks last.
pub fn tier_rank(tier: &str) -> u8 {
    match tier {
        "hardware-verified" | "software-verified" => 0,
        "hardware-observed" | "vendor-doc" | "vendor-self-described" => 1,
        "vendor-osc-api" | "third-party-osc" => 2,
        "electra-preset" => 3,
        "pencilresearch" | "knobkraft" | "midnam" | "community-re" => 4,
        "contributed" => 5,
        "test-fixture" => 6,
        _ => 7,
    }
}

/// The cached file of driver `name`: by id, or the best cached variant of a slug.
pub fn cached(name: &str, cache: &Path) -> Option<PathBuf> {
    if is_driver_id(name) {
        return Some(driver_path(cache, name)).filter(|p| p.is_file());
    }
    DeviceIndex::build(cache, tier_rank).find_path(name).map(Path::to_path_buf)
}

#[cfg(test)]
mod tests;
