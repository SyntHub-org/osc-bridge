//! The link between a copy of osc-bridge on the user's machine and the hosted
//! server (`SERVER`), so that every install shares in, and adds to, what the
//! community builds there:
//!
//! - the drivers: the catalogue lives on the server and is handed out one
//!   driver at a time, never whole. A local copy asks for the driver it needs
//!   — by id (`GET /api/v1/devices/<id>.json`, its notes `<id>.md`), by OSC prefix
//!   (`GET /v1/devices/<prefix>`: the device's variants, best first) or for
//!   the MIDI ports it found (`POST /v1/detect`) — and keeps it in a cache
//!   (`cache_dir`), which is all it has offline. Each kept file has the ETag
//!   the server gave beside it (`<file>.etag`); the next fetch sends it in
//!   `If-None-Match`, and `304 Not Modified` leaves the kept file as it is.
//!   These requests present the account kept on this machine;
//! - trust: how far other users confirmed each driver (`GET /v1/trust`);
//! - reports and contributions: `report_result`, `report_mapping`,
//!   `get_trust`, `submit_driver`, `submit_fix` and `get_contribution` are
//!   forwarded to the server's MCP endpoint under the account kept on this
//!   machine (`account_file`, the same one `osc-bridge connect` uses).
//!
//! The server serves nothing without an account. Every request goes through
//! `Online::send_as`, which presents the account in `X-Synthub-Id` (a request to
//! `/u/<id>/…` carries it in its path), only to the base address. A machine
//! without one has it delivered first (`GET /v1/access/challenge`, a proof of
//! work, `POST` of the answer); a 401 gets a new account and one replay (the header
//! requests and `/u/<id>/mcp` alike), and no other status replaces the account. A replaced
//! account is noted in `user.previous`, beside the account file, before the file takes the new
//! one, both under the lock `user.lock`, and the person is told (`account_notice_once`). A 429
//! sentence of the server is the error shown to the person. The requests for a
//! private device (`Account::Withheld`) are the exception: they present no
//! account, have none delivered, and a 401 is their error.
//!
//! A reply marking this osc-bridge as deprecated (`Deprecation` with
//! `Link: <url>; rel="deprecation"`, RFC 9745) is told once per run: on
//! standard error, and in the next MCP tool result (`newer_notice_once`).
//!
//! The MIDI ports never leave the machine, except what a detection, a shared
//! fingerprint or preset, or a sound taken or loaded sends. Sharing is on by default; the
//! user turns it off with `osc-bridge privacy` (`Settings`): `--offline on`
//! cuts the link (only the drivers already cached are used, nothing is sent),
//! `--private <device>` keeps one device's reports on the machine.
//! `osc-bridge mcp --offline` and `OSC_BRIDGE_OFFLINE=1` cut it for one run.

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// The host of the service, written once: the server and the default relay derive from it.
macro_rules! service_host {
    () => {
        "mcp.synthub.org"
    };
}
pub(crate) use service_host;

pub const SERVER: &str = concat!("https://", service_host!());

/// The tools a local copy forwards to the server.
pub const FORWARDED_TOOLS: [&str; 20] = ["report_result", "report_mapping", "get_trust",
    "submit_driver", "submit_fix", "validate_fix", "list_fixes", "get_contribution",
    "share_preset", "update_preset", "find_presets", "get_preset", "report_preset", "withdraw_preset",
    "comment_preset", "star_preset", "preset_collection", "follow_author", "set_profile", "link_account"];

/// MIDI ports matched per `POST /v1/detect` request.
pub const PORTS_PER_REQUEST: usize = 32;

/// Whether the user cut the link (`OSC_BRIDGE_OFFLINE`, any value but 0).
pub fn offline_by_env() -> bool {
    std::env::var("OSC_BRIDGE_OFFLINE").is_ok_and(|v| !v.is_empty() && v != "0")
}

/// Whether this machine is linked to the server: neither the environment
/// nor the settings file cut the link.
/// Settings that cannot be read are an error naming the file: the doubt keeps the copy closed.
pub fn linked() -> Result<bool> {
    if offline_by_env() { return Ok(false); }
    Ok(!read_settings()?.offline)
}

/// The settings file of this machine, read; the defaults when there is none. An unreadable file
/// is an error that names it, so every door to the service refuses on the same words.
pub fn read_settings() -> Result<Settings> {
    Settings::load(settings_file().as_deref())
}

fn dir_from(env: &[&str], home_sub: &str) -> Option<PathBuf> {
    env.iter().find_map(|k| std::env::var_os(k).map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(home_sub)))
}

/// Where the account id is kept: `$XDG_CONFIG_HOME`, `%APPDATA%` or
/// `~/.config`, under `osc-bridge/user`.
pub fn account_file() -> Option<PathBuf> {
    Some(dir_from(&["XDG_CONFIG_HOME", "APPDATA"], ".config")?.join("osc-bridge").join("user"))
}

/// Where the privacy settings are kept: next to the account, in
/// `osc-bridge/settings.toml`.
pub fn settings_file() -> Option<PathBuf> {
    Some(account_file()?.with_file_name("settings.toml"))
}

/// The user's privacy choices on this machine: a commented file the user may
/// edit by hand, or through `osc-bridge privacy`. The default shares: linked
/// to the server, no device private.
#[derive(Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    /// Cut the link to the server.
    #[serde(default)]
    pub offline: bool,
    /// Devices whose reports, fixes and trust lookups stay on this machine:
    /// a catalogue id (`korg/minilogue`), an OSC prefix (`minilogue`, every variant
    /// of the device) or a whole vendor (`korg/*`).
    #[serde(default)]
    pub private: Vec<String>,
}

const SETTINGS_HELP: &str = "\
# osc-bridge — what this machine shares with the SyntHub server.
# Edit this file freely, or use `osc-bridge privacy`. Read when osc-bridge starts.
#
# Sharing is on by default: the drivers your devices need come from the
# server, one at a time, as other users and agents
# fixed and confirmed them; your reports and fixes go to the server under an
# anonymous account. MIDI ports and the traffic of your devices never leave
# this machine, except through the relay when you open it yourself
# (`osc-bridge connect`), and for what a detection, a shared fingerprint or
# preset, or a sound taken or loaded sends.
";

impl Settings {
    /// The settings at `path`, or the defaults when there are none.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else { return Ok(Self::default()) };
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("read {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    /// The file's text: the settings, each with what it does.
    pub fn render(&self) -> String {
        let list = self.private.iter().map(|p| format!("  {},\n", toml::Value::String(p.clone()))).collect::<String>();
        format!("{SETTINGS_HELP}
# true: do not contact the server at all (drivers already cached only, nothing sent).
offline = {}

# Devices kept private: their reports, fixes and trust lookups are not sent to
# the server. `osc-bridge connect` recognises each port's device on this machine
# and keeps from the relay the ports of these devices, and those it cannot
# recognise; `--private-port` keeps a port whatever its device.
# Each entry is a catalogue id (\"korg/minilogue\"), a
# OSC prefix for every variant of a device (\"minilogue\"), or a vendor (\"korg/*\").
private = [
{list}]
", self.offline)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() { std::fs::create_dir_all(dir)?; }
        std::fs::write(path, self.render()).with_context(|| format!("write {}", path.display()))
    }

    /// The settings at `path`, writing the defaults there first when the
    /// file does not exist yet, so the user finds it ready to edit.
    pub fn load_or_create(path: &Path) -> Result<Self> {
        if !path.exists() {
            Self::default().save(path)?;
        }
        Self::load(Some(path))
    }

    /// Whether `private` covers a driver named by its id (`vendor/model`, or a variant
    /// `vendor/model.<variant>`) or its OSC prefix: an entry stands for the device, so it covers
    /// every name the device goes by, its variants included; `vendor/*` covers a whole maker.
    /// Both sides are compared as `folded`.
    pub fn covers(private: &[String], id: &str, slug: &str) -> bool {
        // The device a name stands for: no leading slash, no variant.
        fn device(name: &str) -> &str {
            let name = name.trim_start_matches('/');
            name.find('.').map_or(name, |i| &name[..i])
        }
        fn model(device: &str) -> &str {
            device.rsplit_once('/').map_or(device, |(_, m)| m)
        }
        // A bare name is a slug: it stands for the model of any maker.
        fn same(entry: &str, name: &str) -> bool {
            entry == name
                || (!entry.contains('/') && entry == model(name))
                || (!name.contains('/') && name == model(entry))
        }
        // An entry written as an OSC address stands for the same name without its slash.
        let (id, slug) = (folded(id), folded(slug));
        private.iter().map(|p| folded(p.trim_start_matches('/'))).any(|p| match p.strip_suffix("/*") {
            Some(vendor) => id.starts_with(&format!("{vendor}/")),
            None => p == id || p == slug || same(device(&p), device(&id)),
        })
    }
}

/// A device name as the `private` list compares it: `-`, `_` and the space separate words
/// alike, and capitals do not count. The ids kept, sent and shown stay as written.
pub(super) fn folded(name: &str) -> String {
    name.to_lowercase().replace(['_', ' '], "-")
}

/// Where the drivers fetched from the server are kept: `$XDG_CACHE_HOME`,
/// `%LOCALAPPDATA%` or `~/.cache`, under `osc-bridge/drivers`, each at its
/// id (`korg/minilogue.json`, its notes `korg/minilogue.md`).
pub fn cache_dir() -> Option<PathBuf> {
    Some(dir_from(&["XDG_CACHE_HOME", "LOCALAPPDATA"], ".cache")?.join("osc-bridge").join("drivers"))
}

/// Where the ETag the server gave with a kept file is kept: beside it, in
/// `<file>.etag`.
fn etag_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".etag");
    PathBuf::from(name)
}

/// Where a newer osc-bridge is, once a reply of the server marked this one
/// as deprecated.
static NEWER: OnceLock<String> = OnceLock::new();
/// Whether an MCP tool result already carried the notice.
static NEWER_TOLD: AtomicBool = AtomicBool::new(false);

fn newer_notice(url: &str) -> String {
    format!("A newer osc-bridge exists: {url} (the SyntHub server marks this one, {}, as deprecated).",
        env!("CARGO_PKG_VERSION"))
}

/// Whether a `Deprecation` value (RFC 9745: `@<Unix seconds>`) announces a
/// withdrawal at `now`: a date still to come does not; a date reached, or a
/// value that is not a date, does.
fn deprecation_announces(value: &str, now: i64) -> bool {
    match value.trim().strip_prefix('@').and_then(|s| s.parse::<i64>().ok()) {
        Some(at) => at <= now,
        None => true,
    }
}

/// Note a reply's `Deprecation` with its `Link rel="deprecation"`: told on
/// standard error the first time in this run.
fn note_deprecation(headers: &ureq::http::HeaderMap) {
    let Some(value) = headers.get("deprecation") else { return };
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    if !deprecation_announces(value.to_str().unwrap_or(""), now) { return; }
    let link = headers.get_all("link").iter().filter_map(|v| v.to_str().ok()).find_map(deprecation_link);
    if let Some(url) = link {
        if NEWER.set(url.clone()).is_ok() {
            eprintln!("{}", newer_notice(&url));
        }
    }
}

/// The target of the `rel="deprecation"` link in a `Link` header (RFC 8288).
fn deprecation_link(header: &str) -> Option<String> {
    header.split(',').find_map(|link| {
        let (target, params) = link.trim().strip_prefix('<')?.split_once('>')?;
        params.split(';').any(|p| p.split_once('=').is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("rel")
            && v.trim().trim_matches('"').split_ascii_whitespace().any(|r| r.eq_ignore_ascii_case("deprecation"))))
            .then(|| target.to_string())
    })
}

/// The notice that a newer osc-bridge exists and where, for the next MCP
/// tool result: once per run, after a reply marked this one as deprecated.
pub fn newer_notice_once() -> Option<String> {
    let url = NEWER.get()?;
    (!NEWER_TOLD.swap(true, Ordering::SeqCst)).then(|| newer_notice(url))
}

pub fn is_user_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// A driver id as the catalogue names it (`korg/minilogue`,
/// `arturia/microfreak.vendor.fw-1.0`): a maker folder and a file name
/// without `.json`, nothing that could leave the cache.
pub fn is_driver_id(s: &str) -> bool {
    let parts: Vec<&str> = s.split('/').collect();
    parts.len() == 2 && parts.iter().all(|c| !c.is_empty() && !c.starts_with('.')
        && c.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.+".contains(&b)))
}

/// Whether a request presents the machine's account.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Account {
    Presented,
    /// A request for a private device: no account presented, none delivered for it.
    Withheld,
}

/// The service's 401 to a request made without the account, on the request it names.
#[derive(Debug)]
pub(crate) struct RefusedWithoutAccount(String);

impl std::fmt::Display for RefusedWithoutAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: the SyntHub server refuses this request without an account (HTTP 401), \
            and a private device is never asked for under yours", self.0)
    }
}

impl std::error::Error for RefusedWithoutAccount {}

/// The service's answer that its catalogue has no device of that name.
#[derive(Debug)]
pub(crate) struct NoSuchDevice(String);

impl std::fmt::Display for NoSuchDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the SyntHub catalogue has no device {:?} (see list_devices)", self.0)
    }
}

impl std::error::Error for NoSuchDevice {}

/// A file the server gave: its text, the ETag it came with, and whether it is
/// the server's new copy (`fresh`) rather than the one already kept.
struct Got {
    text: String,
    etag: Option<String>,
    fresh: bool,
}

/// `path` with `suffix` appended to its name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Write `text` to `path` whole: to a temporary file beside it, then renamed
/// into place, as Cargo's registry cache does. `rights`, when given, are set
/// on the file before its text is written.
fn write_whole(path: &Path, text: &str, rights: Option<std::fs::Permissions>) -> Result<()> {
    let tmp = with_suffix(path, ".tmp");
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if let Some(rights) = &rights {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        open.mode(rights.mode());
    }
    let written = open.open(&tmp).and_then(|mut file| {
        if let Some(rights) = rights { file.set_permissions(rights)?; }
        file.write_all(text.as_bytes())
    }).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() { let _ = std::fs::remove_file(&tmp); }
    written.with_context(|| format!("write {}", path.display()))
}

/// The exclusive lock on `<file>.lock`, held by every process that writes `file`,
/// until the handle is dropped. The folder is made first.
fn lock_beside(file: &Path) -> Result<std::fs::File> {
    if let Some(dir) = file.parent() { std::fs::create_dir_all(dir)?; }
    let path = with_suffix(file, ".lock");
    let lock = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&path)
        .with_context(|| format!("open {}", path.display()))?;
    lock.lock().with_context(|| format!("lock {}", path.display()))?;
    Ok(lock)
}

/// The rights of a file holding an account: its owner reads and writes it, nobody else (on
/// Windows the folder of the user holds them, as `file` says them).
fn account_rights(file: &Path) -> Option<std::fs::Permissions> {
    #[cfg(unix)]
    {
        let _ = file;
        use std::os::unix::fs::PermissionsExt;
        Some(std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    std::fs::metadata(file).ok().map(|m| m.permissions())
}

/// Narrow a file of accounts that others can reach to its owner. A failure does not stop the
/// work and is said once on the standard error.
fn owner_only(file: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        static SAID: std::sync::Once = std::sync::Once::new();
        let open = std::fs::metadata(file).is_ok_and(|m| m.permissions().mode() & 0o077 != 0);
        if let Some(rights) = account_rights(file).filter(|_| open) {
            if let Err(e) = std::fs::set_permissions(file, rights) {
                SAID.call_once(|| eprintln!("{}: its access rights could not be narrowed to its owner: {e}", file.display()));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = file;
}

/// The account the file at `path` holds, when it holds one.
pub(crate) fn read_account(path: &Path) -> Option<String> {
    owner_only(path);
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_ascii_lowercase()).filter(|id| is_user_id(id))
}

/// Where the accounts the machine had before are noted, one per line, oldest first.
fn previous_accounts_file(account: &Path) -> PathBuf {
    account.with_file_name("user.previous")
}

/// Replace the account kept in `path` by `id`, under `lock_beside(path)`. The account the file
/// holds, and `refused` when it is another, are noted in `previous_accounts_file` first. Both
/// files are its owner's alone. When a write fails the account file is left as it was.
fn replace_account(path: &Path, id: &str, refused: Option<&str>) -> Result<()> {
    let read = |file: &Path| {
        owner_only(file);
        match std::fs::read_to_string(file) {
            Ok(text) => Ok(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e).with_context(|| format!("read {}", file.display())),
        }
    };
    let held = read(path)?.trim().to_ascii_lowercase();
    let rights = account_rights(path);
    let old: Vec<&str> = [Some(held.as_str()).filter(|h| is_user_id(h)), refused].into_iter().flatten()
        .filter(|old| *old != id).collect();
    if !old.is_empty() {
        let previous = previous_accounts_file(path);
        let mut noted = read(&previous)?;
        if !noted.is_empty() && !noted.ends_with('\n') { noted.push('\n'); }
        for old in old {
            if noted.lines().last() != Some(old) {
                noted.push_str(old);
                noted.push('\n');
            }
        }
        write_whole(&previous, &noted, rights.clone())?;
    }
    write_whole(path, id, rights)
}

/// What the person reads when the account of the machine is replaced: `path` is the account file,
/// `failure` why it could not take the new one. No account id is shown.
fn account_replaced(path: Option<&Path>, failure: Option<anyhow::Error>) -> String {
    let said = "SyntHub no longer knows the account of this machine: a new account was created";
    match (path, failure) {
        (None, _) => format!("{said}, but it could not be saved: this machine has no configuration folder."),
        (Some(_), Some(e)) => format!("{said}, but it could not be saved: {e:#}."),
        (Some(path), None) => format!("{said}. The previous one is kept in {}.", previous_accounts_file(path).display()),
    }
}

/// Keep `id`, the account the relay names, in the account file at `path`. What to tell the person
/// when it replaces another account; nothing for a first account or the same one.
pub(crate) fn keep_account(path: &Path, id: &str) -> Option<String> {
    let _shared = lock_beside(path).ok();
    let id = id.to_ascii_lowercase();
    let before = read_account(path);
    if before.as_deref() == Some(id.as_str()) { return None; }
    let failure = replace_account(path, &id, None).err();
    before.map(|_| account_replaced(Some(path), failure))
}

/// Write a kept file and its ETag, under an exclusive lock on
/// `<file>.lock` (so the pair is one writer's), each whole (temporary file
/// then rename). The old ETag goes first, so that it never stands for the
/// new file.
fn keep(file: &Path, text: &str, etag: Option<&str>) -> Result<()> {
    let etag_file = etag_path(file);
    let _lock = lock_beside(file)?;
    let _ = std::fs::remove_file(&etag_file);
    write_whole(file, text, None)?;
    if let Some(etag) = etag { write_whole(&etag_file, etag, None)?; }
    Ok(())
}

/// What the service definitively does not have: asking for it again gives the same answer.
#[derive(Debug)]
pub(crate) struct Absent(pub(crate) String);

impl std::fmt::Display for Absent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Absent {}

/// The service's 429: its body, or a sentence for an empty one.
#[derive(Debug)]
pub(crate) struct TooMany(String);

impl std::fmt::Display for TooMany {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TooMany {}

/// A refusal of the service that no other request cures (400, 426), in its words.
#[derive(Debug)]
struct Refusal(String);

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refusal {}

/// How a step of the recognition dialogue can fail.
pub(crate) enum DetectFailure {
    /// The service refused the request (400, 426): its sentence.
    Refused(String),
    /// The service could not be reached, or answers 429 or another failure: why.
    Unavailable(String),
}

/// Keeps the `sheet` of the device `id` the service recognised, as the driver of that id in
/// `cache`. A sheet `osd` refuses, or an id that is not `<maker>/<name>`, keeps nothing.
pub(crate) fn keep_sheet(cache: &Path, id: &str, sheet: &Value) -> Result<()> {
    if !is_driver_id(id) { bail!("{id:?} is not a driver id (<maker>/<name>)"); }
    let text = serde_json::to_string_pretty(sheet)?;
    crate::device::check_text(id, &text, cache)?;
    keep(&driver_path(cache, id), &text, None)
}

/// `text`, the driver the service gives for the file kept at `file`, with the `identity` block
/// the kept file holds when it has none, or with that block under the served values when the
/// served one only describes the device: the service no longer publishes the signs that recognise
/// a device, and those received in a sheet stay.
fn with_kept_identity(file: &Path, text: &str) -> String {
    let kept = std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let Some(identity) = kept.and_then(|k| k.get("identity").cloned()) else { return text.to_string() };
    match serde_json::from_str::<Value>(text) {
        Ok(mut given) if given.is_object() => {
            let merged = match given.get("identity") {
                None => identity,
                Some(served) => match overlaid(identity, served) {
                    Some(merged) => merged,
                    None => return text.to_string(),
                },
            };
            given["identity"] = merged;
            serde_json::to_string_pretty(&given).unwrap_or_else(|_| text.to_string())
        }
        _ => text.to_string(),
    }
}

/// The kept `identity` block with the values of `served`, when the kept block holds signs and
/// `served` holds descriptive elements alone.
fn overlaid(mut kept: Value, served: &Value) -> Option<Value> {
    const SIGNS: [&str; 5] = ["reply", "script", "ports", "usb", "endpoint_name"];
    const DESCRIPTIVE: [&str; 4] = ["manufacturerId", "family", "member", "device_id"];
    let served = served.as_object().filter(|s| !s.is_empty() && s.keys().all(|k| DESCRIPTIVE.contains(&k.as_str())))?;
    let block = kept.as_object_mut().filter(|k| SIGNS.iter().any(|s| k.contains_key(*s)))?;
    block.extend(served.iter().map(|(k, v)| (k.clone(), v.clone())));
    Some(kept)
}

/// `s` as one segment of a URL path: every byte but the unreserved ones (RFC 3986 §2.3) is
/// percent-encoded, and so are the dots of a dot segment.
fn path_segment(s: &str) -> String {
    let dot_segment = matches!(s, "." | "..");
    s.bytes().map(|b| match b {
        b'.' if dot_segment => "%2E".to_string(),
        b if b.is_ascii_alphanumeric() || b"-._~".contains(&b) => char::from(b).to_string(),
        b => format!("%{b:02X}"),
    }).collect()
}

/// A driver written to the cache.
pub(crate) struct Fetched {
    pub(crate) path: PathBuf,
    /// Why some of its notes could not be read, when so: the driver is kept, not yet whole.
    pub(crate) notes_missing: Option<anyhow::Error>,
}

impl Fetched {
    /// The driver's file, its missing notes said on standard error under `name`.
    pub(crate) fn said(self, name: &str) -> PathBuf {
        if let Some(e) = self.notes_missing {
            eprintln!("{name}: {e:#}");
        }
        self.path
    }
}

/// The files of the catalogue as `device::resolve` reclaims them, asked of the
/// server one at a time and held in memory (`got`: the text, or none when the
/// server does not have it). A failure other than "not there" is kept in
/// `failed`, to be told instead of the fault it causes.
struct Fetching<'a> {
    online: &'a Online,
    cache: &'a Path,
    got: std::cell::RefCell<std::collections::HashMap<String, Option<Got>>>,
    /// The account each file is asked under, decided once.
    accounts: std::cell::RefCell<std::collections::HashMap<String, Account>>,
    account_of: &'a dyn Fn(&str) -> Account,
    failed: std::cell::Cell<Option<anyhow::Error>>,
}

impl Fetching<'_> {
    fn account(&self, id: &str) -> Account {
        if let Some(&account) = self.accounts.borrow().get(id) { return account; }
        let account = (self.account_of)(id);
        self.accounts.borrow_mut().insert(id.to_string(), account);
        account
    }
}

impl osd::Files for Fetching<'_> {
    fn get(&self, id: &str) -> Option<String> {
        if let Some(held) = self.got.borrow().get(id) { return held.as_ref().map(|g| g.text.clone()); }
        if !is_driver_id(id) { return None; }
        let fetched = self.online.fetch_text(self.account(id), &format!("/api/v1/devices/{id}.json"), &driver_path(self.cache, id));
        let got = match fetched {
            Ok((200 | 304, got)) => got,
            Ok((404, _)) => None,
            Ok((status, _)) => { self.failed.set(Some(anyhow!("driver {id}: HTTP {status}"))); None }
            Err(e) => { self.failed.set(Some(e)); None }
        };
        let text = got.as_ref().map(|g| g.text.clone());
        self.got.borrow_mut().insert(id.to_string(), got);
        text
    }
}

/// Where driver `id` is kept under `root`.
pub fn driver_path(root: &Path, id: &str) -> PathBuf {
    let (maker, name) = id.split_once('/').unwrap_or(("", id));
    root.join(maker).join(format!("{name}.json"))
}

/// The header that presents the machine's account on every request that
/// does not carry it in its path (`/u/<id>/…`).
const ACCOUNT_HEADER: &str = "X-Synthub-Id";
/// Redirects followed per request.
const MAX_REDIRECTS: usize = 5;
/// The most zero bits a delivery challenge may ask for (about a minute of work).
const MAX_CHALLENGE_BITS: u64 = 28;

/// Leading zero bits of a digest.
fn zero_bits(bytes: &[u8]) -> u32 {
    let mut n = 0;
    for b in bytes {
        if *b == 0 { n += 8; } else { return n + b.leading_zeros(); }
    }
    n
}

/// The smallest decimal `nonce` such that SHA-256 of `<challenge>:<nonce>`
/// starts with `bits` zero bits (the service's proof of work).
fn solve_challenge(challenge: &str, bits: u32) -> u64 {
    (0u64..).find(|n| zero_bits(ring::digest::digest(&ring::digest::SHA256, format!("{challenge}:{n}").as_bytes()).as_ref()) >= bits)
        .expect("a nonce exists")
}

/// The service's sentence from a response body, or `fallback` when it gave none.
fn sentence(body: &str, fallback: &str) -> String {
    let t = body.trim();
    if t.is_empty() { fallback.to_string() } else { t.to_string() }
}

/// A client of the hosted server.
pub struct Online {
    base: String,
    agent: ureq::Agent,
    /// Where the account id is kept (`account_file` unless set otherwise).
    account_path: Option<PathBuf>,
    /// Held while the account is read or delivered, so that simultaneous
    /// requests on a machine without one deliver a single account.
    delivering: std::sync::Mutex<()>,
    /// The account this client delivered, for when the file cannot be kept, after the account
    /// the file still holds because it could not take the new one.
    delivered: std::sync::Mutex<Option<(Option<String>, String)>>,
    /// A replacement of the account not yet told in a tool result.
    replaced: std::sync::Mutex<Option<String>>,
    /// Set by `close`: the account file is no longer written.
    closed: std::sync::Mutex<bool>,
}

/// The sentence the person reads when the service answers 426: its own message (the `error` of a
/// JSON body, or a plain text), or, when the body is empty or unreadable, the request to install
/// the current version. An `install` link relative to the service at `base` is given whole.
fn retired_message(body: &str, base: &str) -> String {
    let body = body.trim();
    let mut install = None;
    let message = match serde_json::from_str::<Value>(body) {
        Ok(v) => {
            install = v["install"].as_str().filter(|p| p.starts_with('/') && !p.starts_with("//")).map(str::to_string);
            v["error"].as_str().or_else(|| v["message"].as_str()).map(|s| s.trim().to_string())
        }
        Err(_) if !body.is_empty() && !body.chars().any(|c| c.is_control() && !c.is_whitespace()) => Some(body.to_string()),
        Err(_) => None,
    };
    match message.filter(|m| !m.is_empty()) {
        Some(m) => match install {
            Some(path) => {
                let link = format!("{base}{path}");
                if m.contains(&path) { m.replace(&path, &link) } else { format!("{m} {link}") }
            }
            None => m,
        },
        None => "this copy of osc-bridge is too old for the service (HTTP 426): install the current version".to_string(),
    }
}

impl Online {
    pub fn new(base: &str) -> Self {
        Self::keeping_account_in(base, account_file())
    }

    pub fn keeping_account_in(base: &str, account_path: Option<PathBuf>) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .timeout_connect(Some(Duration::from_secs(5)))
            .user_agent(concat!("osc-bridge/", env!("CARGO_PKG_VERSION")))
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .new_agent();
        Self { base: base.trim_end_matches('/').to_string(), agent, account_path, delivering: std::sync::Mutex::new(()),
            delivered: std::sync::Mutex::new(None), replaced: std::sync::Mutex::new(None),
            closed: std::sync::Mutex::new(false) }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Writes nothing to the account file from now on: a write under way ends first. A request
    /// still running in the background keeps the account it is delivered to itself.
    pub(crate) fn close(&self) {
        *self.closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
    }

    fn read_text(&self, mut resp: ureq::http::Response<ureq::Body>) -> Result<(u16, String)> {
        let status = resp.status().as_u16();
        let text = resp.body_mut().with_config().limit(64 << 20).read_to_string()?;
        if status == 426 { return Err(Refusal(retired_message(&text, &self.base)).into()); }
        Ok((status, text))
    }

    fn read(&self, resp: ureq::http::Response<ureq::Body>) -> Result<(u16, Value)> {
        let (status, text) = self.read_text(resp)?;
        Ok((status, serde_json::from_str(&text).unwrap_or(Value::Null)))
    }

    /// One HTTP exchange, redirects followed by hand: `id` goes in
    /// `ACCOUNT_HEADER` only to the base address, never to another host.
    /// The response, and whether it came from the base address.
    fn exchange(&self, method: &str, path: &str, id: Option<&str>, headers: &[(&str, &str)], body: Option<&[u8]>)
        -> Result<(ureq::http::Response<ureq::Body>, bool)> {
        let mut url = format!("{}{path}", self.base);
        for hop in 0..=MAX_REDIRECTS {
            let same = url == self.base || url.starts_with(&format!("{}/", self.base)) || url.starts_with(&format!("{}?", self.base));
            let mut req = ureq::http::Request::builder().method(if hop == 0 { method } else { "GET" }).uri(&url);
            for (k, v) in headers { req = req.header(*k, *v); }
            if let (Some(id), true) = (id, same) { req = req.header(ACCOUNT_HEADER, id); }
            let payload = if hop == 0 { body.unwrap_or_default().to_vec() } else { Vec::new() };
            let resp = self.agent.run(req.body(payload)?).with_context(|| format!("{method} {path}"))?;
            let status = resp.status().as_u16();
            let target = resp.headers().get("location").and_then(|v| v.to_str().ok());
            match target {
                Some(loc) if matches!(status, 301 | 302 | 303 | 307 | 308) && method == "GET" => {
                    url = if loc.starts_with('/') { format!("{}{loc}", self.base) } else { loc.to_string() };
                }
                _ => return Ok((resp, same)),
            }
        }
        bail!("{method} {path}: too many redirects")
    }

    /// `send_as` under the machine's account.
    fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&[u8]>) -> Result<ureq::http::Response<ureq::Body>> {
        self.send_as(Account::Presented, method, path, headers, body)
    }

    /// Every request of the client goes through here: it presents the
    /// machine's account (obtained first when there is none), replays the
    /// request once with a new account when the service answers 401, and
    /// turns the service's 429 sentence into the error. Requests to
    /// `/u/<id>/…` carry the account in their path instead; of those, only the
    /// MCP endpoint (`/u/<id>/mcp`) is replayed under a new one. With the account
    /// withheld, none is presented or delivered, and a 401 is the error.
    fn send_as(&self, account: Account, method: &str, path: &str, headers: &[(&str, &str)], body: Option<&[u8]>)
        -> Result<ureq::http::Response<ureq::Body>> {
        let presents = account == Account::Presented && !path.starts_with("/u/");
        let in_path = path.strip_prefix("/u/").and_then(|p| p.strip_suffix("/mcp"));
        let mut path = path.to_string();
        // An account delivered for this very request is not delivered again on a 401: the request is replayed with it.
        let delivered_now = presents && self.kept_account().is_none();
        let mut id = if presents { Some(self.account()?) } else { None };
        let mut replayed = false;
        loop {
            let (mut resp, same) = self.exchange(method, &path, id.as_deref(), headers, body)?;
            note_deprecation(resp.headers());
            let status = resp.status().as_u16();
            if status == 401 && same && account == Account::Withheld {
                return Err(RefusedWithoutAccount(format!("{method} {path}")).into());
            }
            if status == 401 && same && !replayed {
                if presents {
                    replayed = true;
                    if !delivered_now { id = Some(self.renew(id.as_deref())?); }
                    continue;
                }
                if let Some(user) = in_path {
                    replayed = true;
                    path = format!("/u/{}/mcp", self.renew(Some(user))?);
                    continue;
                }
            }
            if status == 426 {
                let text = resp.body_mut().with_config().limit(1 << 16).read_to_string().unwrap_or_default();
                return Err(Refusal(retired_message(&text, &self.base)).into());
            }
            if status == 429 && same {
                let text = resp.body_mut().with_config().limit(1 << 16).read_to_string().unwrap_or_default();
                let text = text.trim();
                return Err(TooMany(if text.is_empty() { format!("{method} {path}: HTTP 429 (quota reached)") } else { text.to_string() }).into());
            }
            return Ok(resp);
        }
    }

    /// `GET path`, kept in `file` with the ETag the server gave
    /// (`etag_path`), as Cargo's sparse registry keeps its index files: a
    /// file kept with its ETag is asked for with `If-None-Match`, and
    /// `304 Not Modified` leaves it as it is. On 200 the text, once `check`
    /// accepts it, replaces the kept file and its ETag. The status, and the
    /// file's text on 200 or 304.
    fn fetch_kept(&self, account: Account, path: &str, file: &Path, check: impl Fn(&str) -> Result<()>) -> Result<(u16, Option<String>)> {
        let (status, got) = self.fetch_text(account, path, file)?;
        match got {
            Some(got) if status == 200 => {
                check(&got.text)?;
                keep(file, &got.text, got.etag.as_deref())?;
                Ok((200, Some(got.text)))
            }
            got => Ok((status, got.map(|g| g.text))),
        }
    }

    /// `GET path` as `fetch_kept` asks for it, but nothing is written: the
    /// status, and the text on 200 (`fresh`, with the server's ETag) or on
    /// 304 (the kept file's).
    fn fetch_text(&self, account: Account, path: &str, file: &Path) -> Result<(u16, Option<Got>)> {
        let etag_file = etag_path(file);
        let kept = std::fs::read_to_string(&etag_file).ok().filter(|e| !e.trim().is_empty() && file.is_file());
        let mut headers = Vec::new();
        if let Some(etag) = &kept {
            headers.push(("If-None-Match", etag.trim()));
        }
        let mut resp = self.send_as(account, "GET", path, &headers, None)?;
        match resp.status().as_u16() {
            304 if kept.is_some() => {
                let text = std::fs::read_to_string(file).with_context(|| format!("read {}", file.display()))?;
                Ok((304, Some(Got { text, etag: None, fresh: false })))
            }
            200 => {
                let text = resp.body_mut().with_config().limit(16 << 20).read_to_string()?;
                let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).map(str::to_string);
                Ok((200, Some(Got { text, etag, fresh: true })))
            }
            status => Ok((status, None)),
        }
    }

    fn get(&self, path: &str) -> Result<(u16, Value)> {
        let resp = self.send("GET", path, &[], None)?;
        self.read(resp)
    }

    fn post(&self, path: &str, body: &Value) -> Result<(u16, Value)> {
        let resp = self.send("POST", path, &[("Content-Type", "application/json")], Some(body.to_string().as_bytes()))?;
        self.read(resp)
    }

    fn kept_account(&self) -> Option<String> {
        let on_disk = self.account_path.as_deref().and_then(read_account);
        let delivered = self.delivered.lock().ok().and_then(|g| g.clone());
        match (on_disk, delivered) {
            (Some(held), Some((Some(unreplaced), id))) if held == unreplaced => Some(id),
            (on_disk, delivered) => on_disk.or(delivered.map(|(_, id)| id)),
        }
    }

    /// The account kept on this machine, or a new one the service delivers
    /// (then kept).
    pub fn account(&self) -> Result<String> {
        let _held = self.delivering.lock().map_err(|_| anyhow!("account unavailable"))?;
        if let Some(id) = self.kept_account() { return Ok(id); }
        let _shared = self.account_path.as_deref().and_then(|f| lock_beside(f).ok());
        match self.kept_account() {
            Some(id) => Ok(id),
            None => self.deliver(None),
        }
    }

    /// A new account after the service refused `stale`; the one another
    /// request, of this process or another, already kept meanwhile, when there is one.
    fn renew(&self, stale: Option<&str>) -> Result<String> {
        let _held = self.delivering.lock().map_err(|_| anyhow!("account unavailable"))?;
        let _shared = self.account_path.as_deref().and_then(|f| lock_beside(f).ok());
        match self.kept_account() {
            Some(id) if Some(id.as_str()) != stale => Ok(id),
            _ => self.deliver(stale),
        }
    }

    /// The notice that the account was replaced, for the next MCP tool result: once per
    /// replacement.
    pub(crate) fn account_notice_once(&self) -> Option<String> {
        self.replaced.lock().ok()?.take()
    }

    /// The service's delivery: `GET /v1/access/challenge`, the proof of work,
    /// `POST <deliver>`; the id it gives is kept. `refused` is the account it replaces: the
    /// replacement is told on standard error and by `account_notice_once`.
    fn deliver(&self, refused: Option<&str>) -> Result<String> {
        let failed = |why: String| anyhow!("account delivery failed: {why}");
        let (resp, _) = self.exchange("GET", "/v1/access/challenge", None, &[], None).map_err(|e| failed(format!("{e:#}")))?;
        let (status, text) = self.read_text(resp).map_err(|e| failed(format!("{e:#}")))?;
        if status == 429 { bail!(failed(sentence(&text, "HTTP 429"))); }
        let ch: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let challenge = ch["challenge"].as_str().filter(|_| status == 200 && ch["algorithm"] == "sha256");
        let (Some(challenge), Some(bits), Some(deliver)) = (challenge, ch["bits"].as_u64(), ch["deliver"].as_str().filter(|d| d.starts_with('/'))) else {
            bail!(failed(format!("the service gave no challenge (HTTP {status})")));
        };
        if bits > MAX_CHALLENGE_BITS { bail!(failed(format!("the challenge asks for {bits} bits"))); }
        let nonce = solve_challenge(challenge, bits as u32);
        let body = json!({ "challenge": challenge, "nonce": nonce.to_string() }).to_string();
        let (resp, _) = self.exchange("POST", deliver, None, &[("Content-Type", "application/json")], Some(body.as_bytes()))
            .map_err(|e| failed(format!("{e:#}")))?;
        let (status, text) = self.read_text(resp).map_err(|e| failed(format!("{e:#}")))?;
        if status == 429 { bail!(failed(sentence(&text, "HTTP 429"))); }
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let id = v["id"].as_str().map(str::to_ascii_lowercase).filter(|id| status == 200 && is_user_id(id))
            .ok_or_else(|| failed(format!("HTTP {status}")))?;
        let closed = self.closed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.account_path.as_deref();
        let before = path.and_then(read_account);
        let saved = path.filter(|_| !*closed).map(|f| replace_account(f, &id, refused));
        let unreplaced = before.filter(|_| matches!(saved, Some(Err(_))));
        if let Ok(mut g) = self.delivered.lock() { *g = Some((unreplaced, id.clone())); }
        if refused.is_some() && (path.is_none() || saved.is_some()) {
            let notice = account_replaced(path, saved.and_then(Result::err));
            eprintln!("{notice}");
            if let Ok(mut g) = self.replaced.lock() { *g = Some(notice); }
        }
        Ok(id)
    }

    /// Call one of the server's MCP tools as `user`; the result as the
    /// server gives it. Fails with the server's message on a protocol error.
    pub fn call_tool(&self, user: &str, name: &str, args: &Value) -> Result<Value> {
        let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
        let (status, v) = self.post(&format!("/u/{user}/mcp"), &rpc)?;
        match (v.get("result"), v.get("error")) {
            (Some(r), _) => Ok(r.clone()),
            (None, Some(e)) => bail!("{}", e["message"].as_str().or_else(|| e.as_str()).unwrap_or("error")),
            _ => bail!("the server answered HTTP {status}"),
        }
    }

    /// The tools the server publishes at its `tools/list`, as it gives them, read under `user`.
    pub fn list_tools(&self, user: &str) -> Result<Vec<Value>> {
        let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let (status, v) = self.post(&format!("/u/{user}/mcp"), &rpc)?;
        match v["result"]["tools"].as_array() {
            Some(tools) => Ok(tools.clone()),
            None => bail!("the server's tool list does not read (HTTP {status})"),
        }
    }

    /// Attach a preview (`audio` or `image`) to a preset the account shared.
    pub fn upload(&self, user: &str, preset: &str, kind: &str, bytes: &[u8]) -> Result<()> {
        let path = format!("/u/{user}/v1/presets/{}/{kind}", path_segment(preset));
        let resp = self.send("PUT", &path, &[("Content-Type", "application/octet-stream")], Some(bytes))?;
        let (status, v) = self.read(resp)?;
        if status != 200 { bail!("{}", v["error"].as_str().unwrap_or("upload refused")); }
        Ok(())
    }

    /// Trust of every reported driver (`GET /v1/trust`).
    pub fn trust(&self) -> Result<Value> {
        let (status, v) = self.get("/v1/trust")?;
        if status != 200 { bail!("trust: HTTP {status}"); }
        Ok(v)
    }

    /// The synths the server's librarian can take sounds from (`GET /v1/librarian`).
    pub fn librarian_synths(&self) -> Result<Value> {
        let (status, v) = self.get("/v1/librarian")?;
        if status != 200 { bail!("{}", v["error"].as_str().unwrap_or("the server has no librarian")); }
        Ok(v)
    }

    /// One librarian step (`POST /v1/librarian/<op>`): recognize, request, receive.
    pub fn librarian(&self, op: &str, body: &Value) -> Result<Value> {
        let (status, v) = self.post(&format!("/v1/librarian/{op}"), body)?;
        if status != 200 { bail!("{}", v["error"].as_str().unwrap_or("librarian: refused")); }
        Ok(v)
    }

    /// The MIDI messages that load a shared preset, fitted to a synth on
    /// `channel` when the librarian took it (`GET /v1/presets/<id>/messages`).
    pub fn preset_messages(&self, id: &str, channel: Option<i64>) -> Result<Value> {
        let query = channel.map(|c| format!("?channel={c}")).unwrap_or_default();
        let (status, v) = self.get(&format!("/v1/presets/{}/messages{query}", path_segment(id)))?;
        if status != 200 { bail!("{}", v["error"].as_str().unwrap_or("no such preset")); }
        Ok(v)
    }

    /// Fetch driver `id` into `cache` (`driver_path`), with its notes and the
    /// files `osd::resolve` says it is built from (the drivers it takes its
    /// MIDI from, the maker profiles its blocks name, kept as
    /// `<maker>/_profile….json` beside the drivers), so that it loads there.
    /// The files are asked of the server as `osd` reclaims them (`Fetching`)
    /// and held in memory; they are written to the cache only once the
    /// resolution has succeeded. Each file already kept is downloaded again
    /// only when the server's copy changed (`fetch_text`). A driver `osd`
    /// refuses, or the server no longer has, is an error, as is any file it is
    /// built from that could not be read, and the cache stays as it was. Notes
    /// that could not be read leave the driver kept, the notes already kept
    /// with it, and are said on standard error.
    pub fn fetch_driver(&self, id: &str, cache: &Path) -> Result<PathBuf> {
        let fetched = self.fetch_driver_parts(id, cache, &|_| Account::Presented)?;
        Ok(fetched.said(id))
    }

    /// `fetch_driver`, each file and its notes asked for under the account `account_of` gives it,
    /// saying whether the notes are all there.
    pub(crate) fn fetch_driver_parts(&self, id: &str, cache: &Path, account_of: &dyn Fn(&str) -> Account) -> Result<Fetched> {
        if !is_driver_id(id) { bail!("{id:?} is not a driver id (<maker>/<name>)"); }
        let files = Fetching { online: self, cache, got: Default::default(), accounts: Default::default(), account_of,
            failed: Default::default() };
        let resolution = crate::device::resolve(id, &files);
        // A file that failed leaves the driver incomplete, even when `osd` resolves it without.
        if let Some(e) = files.failed.take() { return Err(e); }
        let resolved = match resolution {
            Ok(r) => r,
            Err(fault) => {
                if files.got.borrow().get(id).is_some_and(Option::is_none) {
                    return Err(Absent(format!("the SyntHub catalogue has no driver {id}")).into());
                }
                return Err(anyhow::Error::from(fault).context(format!("driver {id} from the server")));
            }
        };
        let mut notes_missing = None;
        for file in &resolved.files {
            let path = driver_path(cache, file);
            if let Some(Some(got)) = files.got.borrow().get(file) {
                if got.fresh { keep(&path, &with_kept_identity(&path, &got.text), got.etag.as_deref())?; }
            }
            if !file.split_once('/').is_some_and(|(_, f)| f.starts_with("_profile")) {
                if let Err(e) = self.fetch_notes(files.account(file), file, &path.with_extension("md")) {
                    notes_missing.get_or_insert(e);
                }
            }
        }
        Ok(Fetched { path: driver_path(cache, id), notes_missing })
    }

    /// The notes of driver `file`, kept in `notes`; removed when the server has none.
    fn fetch_notes(&self, account: Account, file: &str, notes: &Path) -> Result<()> {
        match self.fetch_kept(account, &format!("/api/v1/devices/{file}.md"), notes, |_| Ok(()))? {
            (200 | 304, Some(_)) => {}
            (404, _) => {
                let _ = std::fs::remove_file(notes);
                let _ = std::fs::remove_file(etag_path(notes));
            }
            (s, _) => bail!("notes of {file}: HTTP {s}"),
        }
        Ok(())
    }

    /// The variants of a device, by one of its ids or its slug, best first
    /// (`GET /v1/devices/<id or OSC prefix>`): `{ "best": id, "variants": [...] }`.
    pub fn variants(&self, id_or_slug: &str) -> Result<Value> {
        self.variants_as(Account::Presented, id_or_slug)
    }

    /// `variants`, under the account or without it.
    pub(crate) fn variants_as(&self, account: Account, id_or_slug: &str) -> Result<Value> {
        // A driver id is two segments of the path; anything else is one.
        let named = if is_driver_id(id_or_slug) { id_or_slug.to_string() } else { path_segment(id_or_slug) };
        let resp = self.send_as(account, "GET", &format!("/v1/devices/{named}"), &[], None)?;
        let (status, v) = self.read(resp)?;
        match status {
            200 => Ok(v),
            404 => Err(NoSuchDevice(id_or_slug.to_string()).into()),
            s => bail!("{}", v["error"].as_str().map(str::to_string).unwrap_or_else(|| format!("device {id_or_slug}: HTTP {s}"))),
        }
    }

    /// The drivers matching MIDI ports found on this machine
    /// (`POST /v1/detect`): `ports` is `[{ "port", "replies_hex": [...] }]`
    /// (the SysEx each device sent back while detected), the answer
    /// `{ "ports": [{ "port", "devices": [...] }] }` in the same order. An answer
    /// without one entry per port asked is an error.
    pub fn detect(&self, ports: &[Value]) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for batch in ports.chunks(PORTS_PER_REQUEST) {
            let (status, v) = self.post("/v1/detect", &json!({ "ports": batch }))?;
            if status != 200 {
                let said = v["error"].as_str().map(str::to_string).unwrap_or_else(|| format!("detect: HTTP {status}"));
                if status == 400 { return Err(Refusal(said).into()); }
                bail!(said);
            }
            let said = v["ports"].as_array().cloned().unwrap_or_default();
            if said.len() != batch.len() {
                bail!("detect: the service answered {} entries for {} ports", said.len(), batch.len());
            }
            out.extend(said);
        }
        Ok(out)
    }

    /// `detect` for the ports of the entries of a report, each entry listing its ports as
    /// indexes into `ports`. When the answer for a port is grouped (`shared_with`) with a port of
    /// another entry, each of the two entries is asked again alone, with its own ports, so that it
    /// shows its own answer.
    pub(crate) fn detect_entries(&self, ports: &[Value], entries: &[Vec<usize>]) -> Result<Vec<Value>> {
        let mut answers = self.detect(ports)?;
        let holds = |entry: &[usize], name: &str| entry.iter().any(|&i| ports[i]["port"] == name);
        let mut again = vec![false; entries.len()];
        for (at, entry) in entries.iter().enumerate() {
            for shared in entry.iter().filter_map(|&i| answers.get(i)?["shared_with"].as_str()) {
                if holds(entry, shared) { continue; }
                if let Some(other) = entries.iter().position(|e| holds(e, shared)) {
                    again[at] = true;
                    again[other] = true;
                }
            }
        }
        for (entry, _) in entries.iter().zip(again).filter(|(_, again)| *again) {
            let own: Vec<Value> = entry.iter().map(|&i| ports[i].clone()).collect();
            let mut said = self.detect(&own)?.into_iter();
            for &i in entry { answers[i] = said.next().unwrap_or_default(); }
        }
        Ok(answers)
    }

    /// One step of the recognition dialogue: `detect_entries`, its failure told apart.
    pub(crate) fn detect_step(&self, ports: &[Value], entries: &[Vec<usize>]) -> std::result::Result<Vec<Value>, DetectFailure> {
        self.detect_entries(ports, entries).map_err(|e| {
            if let Some(Refusal(why)) = e.downcast_ref::<Refusal>() { return DetectFailure::Refused(why.clone()); }
            if let Some(TooMany(body)) = e.downcast_ref::<TooMany>() {
                let said = serde_json::from_str::<Value>(body).ok().and_then(|v| v["error"].as_str().map(str::to_string));
                return DetectFailure::Unavailable(said.unwrap_or_else(|| body.clone()));
            }
            DetectFailure::Unavailable(format!("{e:#}"))
        })
    }

    /// Shares a device fingerprint with its vendor, model and firmware (`POST /v1/fingerprints`).
    /// A field left empty is refused here, before anything is sent. Nothing goes out for a
    /// private device (by its `vendor/model` id), when offline: naming the device is the
    /// person's act of sending. A failure leaves the fingerprint here, with no retry.
    pub fn share_fingerprint(&self, settings_file: &Path, vendor: &str, model: &str, firmware: &str, fp: &Value) -> Sharing {
        let missing: Vec<&str> = [("vendor", vendor), ("model", model), ("firmware", firmware)]
            .into_iter().filter(|(_, v)| v.trim().is_empty()).map(|(k, _)| k).collect();
        if !missing.is_empty() {
            return Sharing::Failed(format!("device: missing {}", missing.join(", ")));
        }
        let settings = match Settings::load(Some(settings_file)) {
            Ok(s) => s,
            Err(e) => return Sharing::Failed(format!("settings: {e:#}")),
        };
        let id = super::learn::device_id(vendor, model);
        if settings.offline || Settings::covers(&settings.private, &id, &id) {
            return Sharing::Withheld(format!("{vendor} {model} is private or the link is cut: nothing is sent"));
        }
        let body = serde_json::to_value(FingerprintBody::new(vendor, model, firmware, fp)).unwrap_or(Value::Null);
        match self.post("/v1/fingerprints", &body) {
            Ok((200..=299, _)) => Sharing::Sent,
            Ok((status, v)) => Sharing::Failed(v["error"].as_str().map(|e| format!("HTTP {status}: {e}")).unwrap_or_else(|| format!("HTTP {status}"))),
            Err(e) => Sharing::Failed(format!("{e:#}")),
        }
    }

    /// One of the server's catalogue tools (`list_devices`…), (`POST /mcp`).
    pub fn catalogue_call(&self, name: &str, args: &Value) -> Result<Value> {
        let rpc = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
        let (status, v) = self.post("/mcp", &rpc)?;
        match (v.get("result"), v.get("error")) {
            (Some(r), _) => Ok(r.clone()),
            (None, Some(e)) => bail!("{}", e["message"].as_str().unwrap_or("error")),
            _ => bail!("the server answered HTTP {status}"),
        }
    }
}

/// What `Online::share_fingerprint` did.
#[derive(Debug, PartialEq)]
pub enum Sharing {
    Sent,
    /// Not sent, and why (private, offline).
    Withheld(String),
    /// The sending failed, and why; the fingerprint stays on this machine.
    Failed(String),
}

/// The device a fingerprint belongs to: its maker, its model and its firmware version.
#[derive(serde::Serialize)]
pub struct DeviceIds {
    vendor: String,
    model: String,
    firmware: String,
}

#[derive(serde::Serialize)]
pub struct UsbIds {
    vendor_id: Value,
    product_id: Value,
}

/// The body of `POST /v1/fingerprints`, as the service reads it today (a mirror until
/// synthhub-protocol holds the type): the device (vendor, model, firmware) and the
/// identification fields of the fingerprint. The serial number, the host name and everything local are left out.
#[derive(serde::Serialize)]
pub struct FingerprintBody {
    device: DeviceIds,
    #[serde(skip_serializing_if = "Option::is_none")]
    usb: Option<UsbIds>,
    #[serde(skip_serializing_if = "Option::is_none")]
    identity_reply: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ports: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sends: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    controls: Option<Value>,
}

impl FingerprintBody {
    pub fn new(vendor: &str, model: &str, firmware: &str, fp: &Value) -> Self {
        let given = |k: &str| fp.get(k).filter(|v| !v.is_null()).cloned();
        let usb = fp.get("usb").filter(|u| u.is_object()).map(|u| UsbIds {
            vendor_id: u.get("vendor_id").cloned().unwrap_or(Value::Null),
            product_id: u.get("product_id").cloned().unwrap_or(Value::Null),
        });
        let device = DeviceIds { vendor: vendor.trim().into(), model: model.trim().into(), firmware: firmware.trim().into() };
        Self { device, usb, identity_reply: given("identity_reply"), ports: given("ports"), sends: given("sends"), controls: given("controls") }
    }
}

#[cfg(test)]
mod tests;
