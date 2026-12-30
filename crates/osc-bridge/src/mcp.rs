//! MCP (Model Context Protocol) server — exposes the driver catalogue and
//! OSC surface to LLMs via JSON-RPC 2.0 over stdio.
//!
//! Spec: <https://modelcontextprotocol.io/specification/2025-06-18>
//!
//! Tools exposed:
//!  - `list_devices`   — find drivers: in the driver catalogue, or under
//!    `--devices-dir` (offline: the drivers cached on this machine)
//!  - `get_device_docs`— fetch the .md companion of one device
//!  - `list_routes`    — return the OSC routes (commands + cc/params) of one device
//!  - `export_device`  — one driver written as OSCQuery or MIDNAM (`crate::export`)
//!  - `send`           — emit an OSC message to a running osc-bridge bind port
//!  - `get_status`     — round-trip `/bridge/status` to a running bridge
//!  - `add_link`, `remove_link`, `list_links` — change or list the links of a
//!    running orchestrator, through its `/bridge/link/*` control addresses
//!
//!  - `detect_hardware`, `backup_presets`, `restore_presets` — the MIDI
//!    ports of the machine the server runs on
//!
//! These are the 17 local tools, answered with no service (`call_local`, which takes what a
//! service knows as values: `Known`). The tools of the service — the reports, the
//! contributions, the shared presets, `take_sound`, `load_preset` — belong to the link, which
//! wraps this server: it answers its own tools first and hands every other request to the
//! local answer.
//!
//! The server reads one JSON-RPC request per line from stdin and writes one
//! response per line to stdout; logging goes to stderr.
//!
//! The hosted server is a separate program built on this module: it serves
//! the catalogue tools (`catalogue_tool`), the schemas of `local_tool_schemas` and
//! the same JSON-RPC framing (`rpc_reply`) over HTTP.

use anyhow::Result;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, Write};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use osd::Device;

pub const PROTOCOL_VERSION: &str = "2025-06-18";
pub const SERVER_NAME: &str = "osc-bridge";
pub const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How `detect_hardware` answers a call that asks for a listening mode (`learn: true`): the
/// arguments, the cards and the options of the server give the result or the refusal.
pub type DetectMode =
    fn(&Value, &DeviceIndex, &McpOptions, crate::midi_port::Opener) -> Result<Value, String>;

pub struct McpOptions {
    /// Which of two cards of one device wins: the caller's order (`recognition::TierOrder`).
    pub tier_order: crate::recognition::TierOrder,
    /// The folder of cards the server serves, used as it is. None: an empty index.
    pub devices_dir: Option<PathBuf>,
    pub default_target: SocketAddr,
    /// The handler of the listening mode, given by the caller; None: the mode is not given.
    pub detect_mode: Option<DetectMode>,
}

/// One lightweight catalogue entry. The full `Device` is loaded on demand
/// (per `get_device_docs` / `list_routes` call) — only this metadata is held
/// resident.
pub struct DeviceIndexEntry {
    pub path: PathBuf,
    /// Path under the catalogue root without `.json` (`korg/minilogue`),
    /// the same id as the site's API. A driver file given alone: its vendor
    /// and name (`bitwig/bitwig-studio`), its name without a vendor.
    pub id: String,
    pub slug: String,
    pub name: String,
    pub vendor: String,
    pub kind: String,
    pub tier: String,
    pub firmware: Option<String>,
    pub manufacturer_id: Vec<u8>,
    /// How the device is recognised (its own block, else the one of the
    /// file it shares its MIDI with).
    pub identity: Option<osd::Identity>,
    /// Slugs of the devices whose sounds this one loads as they are.
    pub loads_sounds_of: Vec<String>,
    /// The driver this one shares its MIDI with (`midi_of`), by id.
    pub midi_of: Option<String>,
}

/// Built once over a folder of drivers. Without it, every device tool call
/// would re-walk and re-parse the folder; with it, `list_devices` is a cheap
/// serialize and slug lookup is O(1).
pub struct DeviceIndex {
    pub entries: Vec<DeviceIndexEntry>,
    /// What a name that is no listed id leads to: an OSC prefix to its entry; the
    /// id of a driver `osd` refuses to its file and `osd`'s fault, on one line.
    by_slug: HashMap<String, Result<usize, String>>,
    /// The folders that could not be read, each with its cause.
    unread: Vec<(PathBuf, String)>,
}

impl DeviceIndex {
    /// Walk `dir` once, parsing each JSON just enough to capture the
    /// catalogue metadata. When several files share an `osc_prefix` (the
    /// per-variant convention), the most trustworthy source wins the slug
    /// lookup (the caller's `order`, lower first), ties broken by path so the choice is stable.
    pub fn build(dir: &Path, order: crate::recognition::TierOrder) -> Self {
        let mut entries: Vec<DeviceIndexEntry> = Vec::new();
        let mut by_slug: HashMap<String, usize> = HashMap::new();
        let mut refused: Vec<(String, String)> = Vec::new();
        let alone = dir.is_file();
        let unread = walk_json(dir, &mut |path| {
            // A maker's profile is not a driver.
            if path
                .file_name()
                .and_then(|f| f.to_str())
                .is_some_and(|f| f.starts_with('_'))
            {
                return;
            }
            // A file given alone has no path under the folder: a refused one is named by its file.
            let under = if alone {
                path.file_name().map_or(path, Path::new)
            } else {
                path.strip_prefix(dir).unwrap_or(path)
            };
            let id = under
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/");
            // The file's own text (what it says of itself), and the driver
            // as its firmware runs it: the MIDI it shares, and so the sounds
            // it loads, come from `osd`'s resolution.
            let read =
                crate::device::read_own(path).and_then(|own| match crate::device::load(path) {
                    // A driver `osd` refuses is not listed.
                    Err(e) if e.chain().any(|cause| cause.is::<osd::Fault>()) => Err(e),
                    shared => Ok((own, shared.ok())),
                });
            let (own, shared) = match read {
                Ok(read) => read,
                Err(e) => {
                    let why = one_line(&e);
                    eprintln!("refused: {why}");
                    refused.push((id, why));
                    return;
                }
            };
            let body = shared.as_ref().unwrap_or(&own);
            let id = if alone { alone_id(&own, id) } else { id };
            let slug = own.device.osc_prefix.trim_start_matches('/').to_string();
            let source = own.sources.iter().flatten().next();
            let tier = source.map(source_tier).unwrap_or_else(|| "unknown".into());
            let firmware = source
                .and_then(|s| s.firmware.clone())
                .filter(|f| f != "unknown");
            let idx = entries.len();
            if !slug.is_empty() {
                let better = match by_slug.get(&slug) {
                    None => true,
                    Some(&cur) => {
                        let c = &entries[cur];
                        (order(&tier), path) < (order(&c.tier), c.path.as_path())
                    }
                };
                if better {
                    by_slug.insert(slug.clone(), idx);
                }
            }
            entries.push(DeviceIndexEntry {
                path: path.to_path_buf(),
                id,
                slug,
                name: own.device.name.clone(),
                vendor: own.device.vendor.clone().unwrap_or_else(|| "?".into()),
                kind: crate::device::kind_name(own.device.kind).to_string(),
                tier,
                firmware,
                manufacturer_id: body
                    .identity
                    .as_ref()
                    .map(|i| crate::device::kept_list(&i.manufacturer_id).to_vec())
                    .unwrap_or_default(),
                identity: body.identity.clone(),
                loads_sounds_of: body.loads_sounds_of.clone().unwrap_or_default(),
                midi_of: own.midi_of.clone(),
            });
        });
        let mut by_slug: HashMap<_, _> =
            by_slug.into_iter().map(|(slug, i)| (slug, Ok(i))).collect();
        // A refused id never takes the name that leads to a valid driver.
        for (id, why) in refused {
            by_slug.entry(id).or_insert(Err(why));
        }
        for (folder, cause) in &unread {
            eprintln!("unread folder: {}: {cause}", folder.display());
        }
        Self {
            entries,
            by_slug,
            unread,
        }
    }

    /// The folders of the catalogue that could not be read, each with its cause: their
    /// drivers are not indexed. A folder that does not exist is not one of them.
    pub fn unread(&self) -> &[(PathBuf, String)] {
        &self.unread
    }

    /// Keeps why `osd` refuses the driver `name`, which is not among the files
    /// indexed: the answer to the tools that name it.
    pub(crate) fn refuse(&mut self, name: &str, why: &str) {
        self.by_slug
            .entry(name.to_string())
            .or_insert_with(|| Err(why.to_string()));
    }

    /// The driver a device tool is told to use, by its id or slug. A driver
    /// `osd` refuses is answered with its file and fault, one the catalogue
    /// does not know with `unknown`.
    pub(crate) fn driver(
        &self,
        id_or_slug: &str,
        unknown: impl FnOnce() -> String,
    ) -> Result<&DeviceIndexEntry, String> {
        self.find(id_or_slug)
            .ok_or_else(|| match self.by_slug.get(id_or_slug) {
                Some(Err(why)) => format!("the driver '{id_or_slug}' is refused: {why}"),
                _ => unknown(),
            })
    }

    pub fn find_path(&self, slug: &str) -> Option<&Path> {
        self.slug_entry(slug).map(|e| e.path.as_path())
    }

    /// A driver by its id (`korg/minilogue`) or, failing that, its slug.
    pub fn find(&self, id_or_slug: &str) -> Option<&DeviceIndexEntry> {
        self.entries
            .iter()
            .find(|e| e.id == id_or_slug)
            .or_else(|| self.slug_entry(id_or_slug))
    }

    fn slug_entry(&self, slug: &str) -> Option<&DeviceIndexEntry> {
        match self.by_slug.get(slug)? {
            Ok(i) => self.entries.get(*i),
            Err(_) => None,
        }
    }
}

/// The id of a driver file given alone: `vendor/name`, each slugged, the name alone without
/// a vendor; `file_id` when the name has no letter or digit.
fn alone_id(own: &Device, file_id: String) -> String {
    let name = slugify(&own.device.name, '-');
    let vendor = own
        .device
        .vendor
        .as_deref()
        .map(|v| slugify(v, '-'))
        .unwrap_or_default();
    match (vendor.is_empty(), name.is_empty()) {
        (_, true) => file_id,
        (true, false) => name,
        (false, false) => format!("{vendor}/{name}"),
    }
}

/// An error and its causes on one line, as a refused driver is told.
pub(crate) fn one_line(e: &anyhow::Error) -> String {
    format!("{e:#}").replace(['\n', '\r'], " ")
}

/// The trust of a driver as its first source says it: the source's type, or, for
/// a contribution a product provides, the tier of that product.
fn source_tier(source: &osd::Source) -> String {
    match (source.kind.as_str(), source.provider.as_deref()) {
        ("contributed", Some("electra-one")) => "electra-preset",
        ("contributed", Some("pencilresearch")) => "pencilresearch",
        ("contributed", Some("knobkraft")) => "knobkraft",
        (kind, _) => kind,
    }
    .into()
}

/// Build the catalogue index once — every device tool reads from it
/// instead of re-walking the tree.
pub fn build_index(devices_dir: &Path, opts: &McpOptions) -> DeviceIndex {
    eprintln!(
        "MCP server starting (devices_dir={}, default_target={})",
        devices_dir.display(),
        opts.default_target
    );
    let index = DeviceIndex::build(devices_dir, opts.tier_order);
    eprintln!("indexed {} device file(s)", index.entries.len());
    index
}

/// The local MCP server over stdio, its cards those of `opts.devices_dir` (an empty index
/// without it). A linked copy runs the server of the link, which wraps this one.
pub fn run(opts: McpOptions) -> Result<()> {
    serve(opts, std::io::stdin().lock(), std::io::stdout().lock())
}

/// `serve_with_midi` on the machine's MIDI system (the guarded opening).
pub fn serve(opts: McpOptions, input: impl BufRead, out: impl Write) -> Result<()> {
    serve_with_midi(opts, input, out, &crate::midi_port::open_hardware)
}

/// One local MCP session: a JSON-RPC message per line of `input`, each reply a line of `out`,
/// answered by the 17 local tools over the drivers of `opts.devices_dir`. The tools that reach
/// the MIDI system take it from `open`.
pub fn serve_with_midi(
    opts: McpOptions,
    input: impl BufRead,
    out: impl Write,
    open: crate::midi_port::Opener,
) -> Result<()> {
    let root = opts.devices_dir.clone().unwrap_or_default();
    serve_in(opts, &root, input, out, open)
}

fn serve_in(
    opts: McpOptions,
    root: &Path,
    input: impl BufRead,
    out: impl Write,
    open: crate::midi_port::Opener,
) -> Result<()> {
    let index = build_index(root, &opts);
    run_session(input, out, |req| {
        Ok(handle_request_with(req, &opts, &index, open))
    })
}

/// A session over JSON-RPC lines: each line of `input` parsed and handed to `handle`, each reply
/// written as a line of `out`. A line that does not parse is told on the standard error and answered
/// with the parse error of JSON-RPC (-32700, a null id).
pub fn run_session(
    input: impl BufRead,
    mut out: impl Write,
    mut handle: impl FnMut(&Value) -> Result<Option<Value>>,
) -> Result<()> {
    for line in input.split(b'\n') {
        let line = match line {
            Ok(l) if l.trim_ascii().is_empty() => continue,
            Ok(l) => l,
            Err(e) => {
                eprintln!("stdin err: {e}");
                break;
            }
        };
        let reply = match serde_json::from_slice::<Value>(&line) {
            Ok(req) => handle(&req)?,
            Err(e) => {
                eprintln!("parse err: {e} on line: {}", String::from_utf8_lossy(&line));
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") },
                }))
            }
        };
        if let Some(resp) = reply {
            let s = serde_json::to_string(&resp)?;
            writeln!(out, "{s}")?;
            out.flush()?;
        }
    }
    Ok(())
}

fn handle_request_with(
    req: &Value,
    opts: &McpOptions,
    index: &DeviceIndex,
    open: crate::midi_port::Opener,
) -> Option<Value> {
    let nothing = Known {
        trust: Value::Null,
        candidates: Vec::new(),
        status: &|_| None,
        private: &|_| false,
    };
    rpc_reply(
        req,
        &tool_names(opts),
        || tools_list(opts),
        |name, args| call_local(name, args, opts, index, open, &nothing),
    )
}

/// The reply to one JSON-RPC message of an MCP session — `initialize`,
/// `tools/list` (from `tools`), `tools/call` of one of `offered` (run by
/// `call`), `ping` — or None for a notification.
pub fn rpc_reply(
    req: &Value,
    offered: &[&str],
    tools: impl FnOnce() -> Value,
    call: impl FnOnce(&str, &Value) -> Result<Value, String>,
) -> Option<Value> {
    let id = req.get("id").cloned();
    let method = req.get("method").and_then(Value::as_str).unwrap_or("");

    // Notifications carry no id and expect no response.
    if id.is_none() && method.starts_with("notifications/") {
        return None;
    }

    let result: Result<Value, (i64, String)> = match method {
        "initialize" => Ok(init_result()),
        "tools/list" => Ok(tools()),
        "tools/call" => match req.get("params").and_then(|p| {
            Some((
                p.get("name")?.as_str()?,
                p.get("arguments").cloned().unwrap_or(json!({})),
            ))
        }) {
            // An unknown tool is a protocol error; a tool that fails reports
            // it in its result, so the model can read it and react (MCP spec).
            Some((name, _)) if !offered.contains(&name) => {
                Err((-32602, format!("unknown tool: {name}")))
            }
            Some((name, args)) => Ok(call(name, &args).unwrap_or_else(|e| {
                json!({
                    "content": [ { "type": "text", "text": e } ],
                    "isError": true,
                })
            })),
            None => Err((-32602, "missing params.name".into())),
        },
        "ping" => Ok(json!({})),
        _ => Err((-32601, format!("method not found: {method}"))),
    };

    match result {
        Ok(value) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": value,
        })),
        Err((code, msg)) => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": code, "message": msg },
        })),
    }
}

pub fn init_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": SERVER_VERSION,
        }
    })
}

fn tools_list(_opts: &McpOptions) -> Value {
    local_tool_schemas()
}

/// The schema of the 17 local tools. The tools of the service are the link's
/// (`linked_tool_schemas` of the link).
pub fn local_tool_schemas() -> Value {
    json!({
        "tools": [
            {
                "name": "list_devices",
                "description": "Find device drivers in the catalogue of synths, drum machines, controllers and DAWs. Without arguments it lists them all; `query` keeps drivers whose vendor, name or OSC prefix contain every word (e.g. 'korg minilogue'). Returns device (the catalogue id), name, vendor, OSC prefix, kind, source tier and firmware version when the source states one. Pass device to list_routes for the full CC/NRPN/SysEx map.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string", "description": "Words that must all appear in the vendor, name or OSC prefix (case-insensitive)." },
                        "vendor": { "type": "string", "description": "Exact vendor name, case-insensitive (e.g. 'Moog')." },
                        "kind": { "type": "string", "enum": ["hardware", "software"] },
                        "limit": { "type": "integer", "minimum": 1, "description": "Return at most this many drivers." }
                    },
                    "additionalProperties": false
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "count": { "type": "integer", "description": "Number of matching drivers, before `limit`." },
                        "devices": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "device": { "type": "string", "description": "The device: its catalogue id, e.g. 'korg/minilogue'. Pass it as it is to list_routes and the other tools." },
                                    "usage_status": { "type": ["string", "null"], "description": "Hosted server only: trust from usage reports (see get_trust)." },
                                    "name": { "type": "string" },
                                    "vendor": { "type": "string" },
                                    "osc_prefix": { "type": "string", "description": "OSC prefix without the leading slash." },
                                    "kind": { "type": "string", "description": "'hardware' or 'software'." },
                                    "source_tier": { "type": "string" },
                                    "firmware": { "type": ["string", "null"], "description": "Firmware the source documents; null when it does not say." },
                                    "file": { "type": "string" }
                                },
                                "required": ["device", "name", "vendor", "osc_prefix", "kind"]
                            }
                        }
                    },
                    "required": ["count", "devices"]
                },
                "annotations": {
                    "title": "List devices",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            },
            {
                "name": "get_device_docs",
                "description": "Fetch the markdown companion documentation for one device, if present. The device is a catalogue id or an OSC prefix without the leading slash (e.g. 'ableton' for /ableton).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "The device: a catalogue id or OSC prefix, e.g. 'ableton' or 'minilab3'." }
                    },
                    "required": ["device"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "The device as the caller named it." },
                        "has_docs": { "type": "boolean", "description": "False when no companion .md exists for the device." },
                        "markdown": { "type": "string", "description": "The companion documentation, or a not-found message when has_docs is false." }
                    },
                    "required": ["device", "has_docs", "markdown"]
                },
                "annotations": {
                    "title": "Get device docs",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            },
            {
                "name": "list_routes",
                "description": "Return the OSC routes a device exposes: declarative commands (OSC paths it accepts), cc/nrpn params, sysex params, named note triggers (drum sounds), the playing addresses of a driver with midi_out (performance: note on/off, pitchbend, aftertouch, program change, cc, with their arguments, bounds and default channel; an address the driver writes in full is not there: it is listed with its own entry, a custom command excepted, which has none), and reply patterns. `filter` keeps the routes carrying a word and `limit` bounds each list; `remaining` counts what was not given. Each param carries its 'ways' as the OSD version the sheet is read in writes them. A cc/nrpn param whose message may mean several things also carries 'possible_meanings', each to be confirmed: a value sent to its address goes by the ways of the control, within its 'range' (outside it, nothing is sent and the answer is a fault); the 'ways' and 'range' of a meaning inform, no send follows them, and a meaning whose ways do not contain those of the control is not reached by this address. Use this to discover what a device can do.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "The device: a catalogue id or OSC prefix, e.g. 'minilab3'." },
                        "filter": { "type": "string", "description": "Keep the routes that carry this text, case-insensitive: a command by its address and argument names, a setting by its address, title, description, value description and possible meanings, a trigger by its address, sound and section." },
                        "limit": { "type": "integer", "minimum": 1, "description": "Most routes per list (performance included). With a filter and no limit, each list gives at most 5." }
                    },
                    "required": ["device"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string" },
                        "vendor": { "type": "string" },
                        "osc_prefix": { "type": "string" },
                        "kind": { "type": "string" },
                        "commands": {
                            "type": "array",
                            "description": "Declarative OSC paths the device accepts, with typed args and mode (forward, frame, or none when the sheet gives the command no message).",
                            "items": { "type": "object" }
                        },
                        "cc_params": {
                            "type": "array",
                            "description": "CC / NRPN parameters, each mapped to an OSC address. Every entry carries 'ways' (the messages that reach the control, as the OSD version the sheet is read in writes them, in order of preference: ctrlType, ctrlIndex (pr, p, c, r and id for a sysex way), range, in, slice…; empty when the message is not known), 'range' (the scale a value sent to the address is in; null when the sheet gives no scale and the control has a way of unknown width without a range, or only osc ways without a range), 'usage' (what the values mean, or null) and an 'expects' field (continuous/switch/momentary/trigger/clock/discrete) describing the device-side nature of the control — informative only, the signal realization is the caller's concern. A value is sent by the first way that can be sent: a way with `in` is not sent, a way with `slice` is sent when the value it would carry is within it, bounds included. An entry whose message may mean several things also carries 'possible_meanings', in the driver's order, each with 'title', 'to_confirm': true and those of 'role', 'values', 'polarity', 'range' and 'ways' the driver writes: a value sent to the address goes by the ways of the control, within its 'range' (outside it, nothing is sent and the answer is a fault); the ways and range of a meaning inform, no send follows them, and a meaning whose ways do not contain those of the control is not reached by this address. An entry without possible meanings has no such field.",
                            "items": { "type": "object" }
                        },
                        "params": {
                            "type": "array",
                            "description": "SysEx parameters, each mapped to an OSC address. Each entry carries 'ways', 'range', 'usage' and 'expects' — see cc_params.",
                            "items": { "type": "object" }
                        },
                        "triggers": {
                            "type": "array",
                            "description": "Named note-triggered sounds (drum machines, samplers). Send '<address> [velocity] [note] [channel]' to fire a Note On; 'note' is required when the entry has no natural note.",
                            "items": { "type": "object" }
                        },
                        "performance": {
                            "type": "array",
                            "description": "The playing addresses a driver with 'midi_out' accepts (note on/off, pitchbend, aftertouch, poly aftertouch, program change, cc), each with 'address' (prefix included; '<controller>' stands for the number of a cc), 'args' in sending order (each with 'name', 'min', 'max', 'optional' and, when optional, 'default'; the channel, 0-15, is the last) and 'title'. An address the driver writes in full is not there. Empty for a driver without 'midi_out'.",
                            "items": { "type": "object" }
                        },
                        "replies": {
                            "type": "array",
                            "description": "Reply patterns the device emits back onto the OSC surface.",
                            "items": { "type": "object" }
                        },
                        "remaining": {
                            "type": "object",
                            "description": "For commands, cc_params, params, triggers and performance: how many routes kept by the filter are not given."
                        }
                    },
                    "required": ["device", "osc_prefix", "commands", "cc_params", "params", "triggers", "replies"]
                },
                "annotations": {
                    "title": "List device routes",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            },
            {
                "name": "export_device",
                "description": "Write one driver in a format other tools read, any of the formats of osd-formats: 'oscquery' gives its OSC namespace as OSCQuery JSON (every route with type tags, ranges and access, for OSC controllers and browsers); 'midnam' gives its MIDI names as a MIDI Name Document (controllers incl. NRPN/RPN, named values, drum notes per channel, for DAWs such as Ardour or Logic); 'deluge' gives the definition file of a Deluge; and the others in the enum. Each carries the credit and licence of the driver's sources. The document is the text content; an OSCQuery namespace is large (every address, each CC 0-127 included). It only reads: to put an export on a device, use install_export.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "Driver id (e.g. 'korg/minilogue') or OSC prefix, from list_devices." },
                        "format": { "type": "string", "enum": crate::export::format_names() }
                    },
                    "required": ["device", "format"],
                    "additionalProperties": false
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "Driver id." },
                        "format": { "type": "string" },
                        "media_type": { "type": "string", "description": "The media type of the format (e.g. 'application/json', 'application/xml')." },
                        "file_name": { "type": "string", "description": "A file name to save it under." },
                        "bytes": { "type": "integer", "description": "Size of the document, which is the text content." }
                    },
                    "required": ["device", "format", "media_type", "file_name", "bytes"]
                },
                "annotations": {
                    "title": "Export a driver",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            },
            {
                "name": "install_export",
                "description": "Put the export of one driver (device) on another device plugged into this computer (on), in one gesture the same for every target: the format the target receives, the path of the file and the way it is sent (a file written by SysEx, step by step) all come from the target's own driver, and a target that declares nothing it receives is refused. This may OVERWRITE a file on the device (it is not read first): without confirm_overwrite: true nothing is sent, and the call returns what it would write (format, way, path, size, what the format could not carry); confirm with the user, then call again with confirm_overwrite: true. A target that is not plugged in is refused before any message; a send that fails on the way says the step reached and the messages already sent, with no retry and no undo.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "The driver to export: id (e.g. 'korg/minilogue') or OSC prefix, from list_devices." },
                        "on": { "type": "string", "description": "The device that receives it: its catalogue id or OSC prefix; its driver says what it receives." },
                        "confirm_overwrite": { "type": "boolean", "description": "True once the user agreed that the file may be overwritten on the target; without it nothing is sent." }
                    },
                    "required": ["device", "on"],
                    "additionalProperties": false
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string" },
                        "on": { "type": "string" },
                        "format": { "type": "string", "description": "The format the target receives." },
                        "way": { "type": "string", "description": "How it is sent (sysex)." },
                        "path": { "type": "string", "description": "The path of the file on the target." },
                        "size": { "type": "integer", "description": "Bytes of the file." },
                        "lost": { "type": "array", "items": { "type": "object" }, "description": "What the format could not carry (place, reason)." },
                        "written": { "type": "boolean", "description": "False for a preview: nothing was sent." },
                        "messages": { "type": "integer", "description": "SysEx messages sent." }
                    },
                    "required": ["device", "on", "format", "way", "path", "size", "lost", "written", "messages"]
                },
                "annotations": {
                    "title": "Put an export on a device",
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": true,
                    "openWorldHint": true
                }
            },
            {
                "name": "send",
                "description": "Send a single OSC message to a running osc-bridge instance. Target defaults to the server's --default-target. Args are typed (int, float, string, bool).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "addr": { "type": "string", "description": "OSC address, e.g. /ableton/transport/play" },
                        "args": {
                            "type": "array",
                            "description": "Typed args. Each item is one of {int}, {float}, {string}, {bool}.",
                            "items": {}
                        },
                        "target": {
                            "type": "string",
                            "description": "Optional override host:port (e.g. 127.0.0.1:7777). Defaults to MCP server's --default-target."
                        },
                        "confirm_overwrite": { "type": "boolean", "description": "True once the user agreed that the message may overwrite the device's memory; needed when it makes a SysEx other than the Identity Request leave." }
                    },
                    "required": ["addr"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "sent": { "type": "boolean" },
                        "address": { "type": "string" },
                        "reason": { "type": "string", "description": "Present when osc-bridge could not handle the message (sent is false): why." },
                        "bytes": { "type": "integer", "description": "Encoded OSC packet size." },
                        "target": { "type": "string", "description": "host:port the packet was sent to." }
                    },
                    "required": ["sent", "address", "bytes", "target"]
                },
                "annotations": {
                    "title": "Send OSC message",
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            },
            {
                "name": "list_roles",
                "description": "List the roles of a driver's controls (OSD paths such as filter/cutoff), most important first, each with its address, range, default and steps. A driver without roles gives an empty list.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "Driver id (see list_devices)." },
                        "limit": { "type": "integer", "description": "Keep only the first roles, up to this number." }
                    },
                    "required": ["device"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string" },
                        "roles": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "role": { "type": "string" },
                                    "address": { "type": "string" },
                                    "range": { "type": "array", "items": { "type": "integer" } },
                                    "default": { "type": "integer" },
                                    "step_count": { "type": "integer" },
                                    "priority": { "type": "integer", "description": "1 (essential) to 5 (hidden)." }
                                },
                                "required": ["role", "address", "range", "priority"]
                            }
                        }
                    },
                    "required": ["device", "roles"]
                },
                "annotations": {
                    "title": "List the roles of a driver",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            },
            {
                "name": "list_controls",
                "description": "A device's controls by role (/Filter/Cutoff), most important first: priority, range, how to command each, with the credit of its driver. The role is passed as it is to set_by_role and get_by_role. A driver without roles gives an empty list.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "The device: a catalogue id or OSC prefix, e.g. 'korg/minilogue'." }
                    },
                    "required": ["device"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "Driver id." },
                        "controls": {
                            "type": "array",
                            "description": "Each with role, range and command (address, and the ways and channel the driver writes), and title and priority when the driver writes them.",
                            "items": { "type": "object" }
                        },
                        "credit": { "type": "array", "description": "The sources of the driver and their licence.", "items": { "type": "object" } }
                    },
                    "required": ["device", "controls"]
                },
                "annotations": {
                    "title": "List device controls",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": false
                }
            },
            {
                "name": "set_by_role",
                "description": "Set a control by its role (e.g. filter/cutoff) without knowing its address or numbers. value is from 0 to 1 on the range of the role; osc-bridge scales it on the range and steps of this driver. Sent like `send`. A role whose control writes the device's memory is refused: restore_presets (confirm_overwrite) does that.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "Driver id (see list_devices)." },
                        "role": { "type": "string", "description": "The role as listed by list_roles (filter/cutoff) or list_controls (/Filter/Cutoff)." },
                        "value": { "type": "number", "description": "From 0 to 1 on the range of the role." },
                        "target": { "type": "string", "description": "Optional override host:port. Defaults to MCP server's --default-target." }
                    },
                    "required": ["device", "role", "value"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "sent": { "type": "boolean" },
                        "address": { "type": "string" },
                        "reason": { "type": "string" },
                        "bytes": { "type": "integer" },
                        "target": { "type": "string" },
                        "role": { "type": "string", "description": "Present when the role is unknown." },
                        "nearest": { "type": "array", "items": { "type": "string" }, "description": "Present when the role is unknown: the nearest roles of the driver." }
                    }
                },
                "annotations": {
                    "title": "Set a control by its role",
                    "readOnlyHint": false,
                    "destructiveHint": false,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            },
            {
                "name": "get_by_role",
                "description": "Read a control's current value by its role: sends the read request the driver declares and gives the reply's value from 0 to 1 on the range of the role. A driver that declares no read for the control says it does not report it.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "Driver id (see list_devices)." },
                        "role": { "type": "string", "description": "The role as listed by list_roles or list_controls." },
                        "target": { "type": "string", "description": "Optional override host:port. Defaults to MCP server's --default-target." }
                    },
                    "required": ["device", "role"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string" },
                        "role": { "type": "string" },
                        "address": { "type": "string" },
                        "value": { "type": "number", "description": "From 0 to 1 on the range of the role." },
                        "raw": { "type": "number", "description": "The value the driver reported." },
                        "nearest": { "type": "array", "items": { "type": "string" }, "description": "Present when the role is unknown." }
                    }
                },
                "annotations": {
                    "title": "Read a control by its role",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": true
                }
            },
            {
                "name": "get_status",
                "description": "Send /bridge/status to a running osc-bridge and wait briefly for one reply per device (up to 500 ms).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "host:port to query, defaults to --default-target" }
                    }
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string" },
                        "replied": { "type": "boolean", "description": "False when no reply arrived within 500 ms." },
                        "replies": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "addr": { "type": "string" },
                                    "args": { "type": "array" }
                                },
                                "required": ["addr", "args"]
                            }
                        }
                    },
                    "required": ["target", "replied", "replies"]
                },
                "annotations": {
                    "title": "Get bridge status",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": true
                }
            },
            {
                "name": "add_link",
                "description": "Link two addresses of a running orchestrator, live: the next message at `from` also goes to `to`, with no restart. Optionally scale the first argument from an input range to an output range. Refused, with an error that names the address or the chain, when a device or an address is unknown to its driver, or when the chain of links would loop or pass four hops; nothing changes then. A link whose target can overwrite a device's memory (anything but channel messages or a software device), directly or through the other links, also needs confirm_overwrite: true: it will play with nobody to ask.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "from": { "type": "string", "description": "Source address, e.g. /keyboard/cc/1" },
                        "to": { "type": "string", "description": "Target address, e.g. /synth/filter/cutoff" },
                        "map": {
                            "type": "object",
                            "description": "Scaling of the first argument.",
                            "properties": {
                                "from": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": "Input range [lo, hi]." },
                                "to": { "type": "array", "items": { "type": "number" }, "minItems": 2, "maxItems": 2, "description": "Output range [lo, hi]." }
                            },
                            "required": ["from", "to"]
                        },
                        "target": { "type": "string", "description": "host:port of the orchestrator, defaults to --default-target" },
                        "confirm_overwrite": { "type": "boolean", "description": "True once the user agreed that the link may overwrite a device's memory when it plays." }
                    },
                    "required": ["from", "to"]
                },
                "outputSchema": link_tool_output(),
                "annotations": {
                    "title": "Add a link",
                    "readOnlyHint": false,
                    "destructiveHint": false,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            },
            {
                "name": "remove_link",
                "description": "Remove a link of a running orchestrator, live: the next message no longer follows it. Refused, naming the link, when it does not exist.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "from": { "type": "string", "description": "Source address of the link." },
                        "to": { "type": "string", "description": "Target address of the link." },
                        "target": { "type": "string", "description": "host:port of the orchestrator, defaults to --default-target" }
                    },
                    "required": ["from", "to"]
                },
                "outputSchema": link_tool_output(),
                "annotations": {
                    "title": "Remove a link",
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            },
            {
                "name": "list_links",
                "description": "List the links of a running orchestrator, those of its configuration file and those added live: one reply per link with its source, its target, its origin ('file' or 'live') and its scaling, then a final count.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "host:port of the orchestrator, defaults to --default-target" }
                    }
                },
                "outputSchema": link_tool_output(),
                "annotations": {
                    "title": "List the links",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": true
                }
            },
            {
                "name": "backup_presets",
                "description": "Back up a hardware device's presets as a .syx file. The device is named (device: a catalogue id or OSC prefix, see list_devices): its driver says which messages are its sounds, on any channel or device number, and how to ask for them. Listens on the device's MIDI input and records those messages (a 'bulk dump'), stopping 3 s after the last one. Either the user starts the dump from the device's menu during the call (nothing is sent, so no agreement is asked for the sending), or pass out_port and the driver's dump request is sent. A request that is a SysEx other than the Identity Request needs confirm_overwrite: true: its bytes come from the driver and osc-bridge cannot prove they change nothing on the device; without it no port is opened and nothing is sent. It replaces no file (replace_file does). Use detect_hardware first to find the ports.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "The device's catalogue id or OSC prefix (e.g. 'korg/minilogue'); a device the catalogue does not know has to be described first." },
                        "in_port": { "type": "string", "description": "MIDI IN port of the device: index or name fragment (e.g. 'minilab')." },
                        "file": { "type": "string", "description": "Path of the .syx file to write." },
                        "out_port": { "type": "string", "description": "MIDI OUT port: the driver's dump request is sent on it first (index or name fragment)." },
                        "max_seconds": { "type": "integer", "description": "Give up after this long, 1-600 (default 60)." },
                        "confirm_overwrite": { "type": "boolean", "description": "True once the user agreed to the driver's dump request being sent to the device; needed with out_port when that request is a SysEx other than the Identity Request. It replaces no file." },
                        "replace_file": { "type": "boolean", "description": "True once the user agreed to replace the file when it exists; without it an existing file is left as it is and nothing is asked of the device." }
                    },
                    "required": ["device", "in_port", "file"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string" },
                        "messages": { "type": "integer" },
                        "bytes": { "type": "integer" }
                    },
                    "required": ["file", "messages", "bytes"]
                },
                "annotations": {
                    "title": "Back up device presets",
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": false,
                    "openWorldHint": true
                }
            },
            {
                "name": "restore_presets",
                "description": "Send a .syx file to a hardware device, e.g. to restore a preset backup. This OVERWRITES the device's memory: confirm with the user first, then pass confirm_overwrite: true. The device is named (device): its driver sets the pause between messages, refuses a bank that cannot be written before anything is sent, and the sounds are sent on the configured channel. For a sound that carries no place, pass bank and number.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "device": { "type": "string", "description": "The device's catalogue id or OSC prefix (e.g. 'korg/minilogue'); a device the catalogue does not know has to be described first." },
                        "out_port": { "type": "string", "description": "MIDI OUT port of the device: index or name fragment." },
                        "file": { "type": "string", "description": "Path of the .syx file to send." },
                        "confirm_overwrite": { "type": "boolean", "description": "Must be true: the user agreed to overwrite the device's memory." },
                        "bank": { "type": "string", "description": "The bank to write into, by name or place (with number), for a sound that carries no place." },
                        "number": { "type": "integer", "description": "The program number to write into, as the device shows it (with bank)." }
                    },
                    "required": ["device", "out_port", "file", "confirm_overwrite"]
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string" },
                        "messages": { "type": "integer" },
                        "bytes": { "type": "integer" }
                    },
                    "required": ["file", "messages", "bytes"]
                },
                "annotations": {
                    "title": "Restore device presets",
                    "readOnlyHint": false,
                    "destructiveHint": true,
                    "idempotentHint": true,
                    "openWorldHint": true
                }
            },
            {
                "name": "detect_hardware",
                "description": "Find the MIDI devices plugged into this computer and match them to catalogue drivers. Lists MIDI ports and sends each port the standard MIDI Identity Request (universal, read-only by the norm), and nothing else without consent: whatever designates the port (its USB id, its name), no maker request goes out. A maker request may be a load for another maker's device, so every one is held back, port by port, and each device lists held_back, the requests not sent. Consent adds them: pass consent_ports, the ports that may receive every maker request; the person must have been asked and agreed for that port (never pass it on your own). Reads each device's manufacturer, model and firmware. Reads the USB ids (vendor_id, product_id) of each USB device's card (Linux; absent for a virtual or DIN port). Returns, per device, the devices it may be (candidates), each once, with its state_label ('recognised' with a strong proof, 'probable' with a probability and no strong proof, 'possible, to confirm' with the name alone, or the service's own label while it is being confirmed), its proofs (each proof has a nature, strong, medium or weak, and a kind such as identity reply, usb id, maker, name), its card (file) when the local catalogue has it, and its firmware when recognised. When a service matches the ports, it names the devices, each with its probability, the most probable first; offline, the cached drivers are matched, each with a score: a driver whose identity block recognises the reply, the USB ids (usb) or the port name comes first, the variant for the firmware read from it above the others; of drivers matching equally, the one the others share their MIDI with comes first. Offline, when an identity reply recognised the first driver, only the drivers of its equality (the same proofs: several firmwares answer alike) carry equally_matching, which lists the others of the equality; otherwise a recognised driver lists in equally_matching the other recognised drivers of the same score. When an identity reply recognised the first driver and others rest on the same proofs (several firmwares answer alike), none of them is recognised: each has state 'tied', the state_label 'several firmwares answer alike, confirm yours', all of them are candidates, and the person must be asked which firmware is theirs. A port with no candidate is 'unknown' and the learn mode takes over. A port of the system (a global client of the ALSA kernel, an IAC bus of macOS, the synthesizer of Windows) is no device: it receives nothing, is listed with system_port: true, and a consent naming it has no effect. A ready-to-run 'osc-bridge run' command with the right port numbers is given only for a candidate with a strong proof that is not in an equality, when no candidate of another device holds a strong proof too; between a device and the cards built on it (its firmwares), it is the command of the one ranked strictly first (probability, then score), and none when they are equal.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "probe": { "type": "boolean", "description": "Send the Identity Request (default true). False only lists ports and matches by port name." },
                        "timeout_ms": { "type": "integer", "description": "How long to wait for identity replies, 100-5000 ms (default 800)." },
                        "consent_ports": { "type": "array", "items": { "type": "string" }, "description": "Ports (a part of the name, or the exact out_port index) that receive every maker request, the held back ones too. Ask the person first and pass a port only with their explicit agreement for that port: a request meant for another maker's device may overwrite its memory. A fragment naming several ports or none is refused, and nothing is sent." },
                        "learn": { "type": "boolean", "description": "Learn mode: instead of matching drivers, listen to each device and return its fingerprint (an OSD 0.7 fingerprint: usb, ports, identity_reply, sends, controls) with the measured delay of the identity reply and the period of what it sends alone, beside it. Sends nothing but the universal Identity Request; tell the person to move the device's controls while it listens." },
                        "listen_ms": { "type": "integer", "description": "Learn mode only: how long to listen, 1000-30000 ms (default 5000)." },
                        "share_fingerprint": { "type": "string", "description": "Learn mode only: the port (a part of its name) whose fingerprint is sent to SyntHub, so that everyone recognises this device. Giving it, with vendor, model and firmware, sends that device's fingerprint to SyntHub (POST /v1/fingerprints): the vendor, model and firmware, the USB vendor and product ids, the identity_reply, the ports (names without machine numbers), what the device sends and its controls; never a serial number, a host name, a measure or anything about the person. Nothing is sent for a private device or when offline. Ask the person first. Needs vendor, model and firmware, none empty." },
                        "vendor": { "type": "string", "description": "Learn mode only, with share_fingerprint: the maker of the device, as the person names it (60 characters at most). Required." },
                        "model": { "type": "string", "description": "Learn mode only, with share_fingerprint: the model of the device, as the person names it (60 characters at most). Required." },
                        "firmware": { "type": "string", "description": "Learn mode only, with share_fingerprint: the firmware version of the device (40 characters at most). Required: when the identity reply carries one, the report proposes it as proposed_firmware and the person confirms it; otherwise ask the person." }
                    }
                },
                "outputSchema": {
                    "type": "object",
                    "properties": {
                        "probed": { "type": "boolean" },
                        "devices": {
                            "type": "array",
                            "description": "One entry per physical device (an output port paired with its input port by name); in learn mode, one entry per device with all its input and output ports.",
                            "items": {
                                "type": "object",
                                "properties": {
                                    "port": { "type": "string" },
                                    "out_port": { "type": ["integer", "null"] },
                                    "system_port": { "type": "boolean", "description": "True for a port of the system, which is no device: nothing is sent to it. Absent otherwise." },
                                    "held_back": { "type": "array", "items": { "type": "string" }, "description": "The maker requests (hex) not sent to this port for want of the person's consent." },
                                    "in_port": { "type": ["integer", "null"] },
                                    "inputs": { "type": "array", "items": { "type": "string" }, "description": "Learn mode: the raw names of all the input ports of the device." },
                                    "outputs": { "type": "array", "items": { "type": "string" }, "description": "Learn mode: the raw names of all the output ports of the device." },
                                    "usb": { "type": "object", "description": "The USB ids of the device's card (Linux), absent when it has none.",
                                        "properties": { "vendor_id": { "type": "integer" }, "product_id": { "type": "integer" } } },
                                    "identity": { "type": ["object", "null"], "description": "Identity Reply, when the device answered." },
                                    "candidates": { "type": "array", "items": { "type": "object" }, "description": "The devices it may be, each once: device (the catalogue id), name, proofs, state_label, file and source_tier when the local catalogue has its card, firmware when known; from a service, probability (absent for a possible device) and, while it is being confirmed, confirmations, disputed and state; offline, score, equally_matching and, in an equality of firmwares that answer alike, state 'tied'." },
                                    "unlisted": { "type": "array", "items": { "type": "object" }, "description": "Only when no candidate: the devices the service names for it without a card (vendor, model, firmware, confirmations, disputed, state, state_label); proposed to the person, never imposed." },
                                    "run_command": { "type": ["string", "null"] },
                                    "fingerprint": { "type": "object", "description": "Learn mode: the OSD 0.7 fingerprint of the device; a field it did not give is absent." },
                                    "measured": { "type": "object", "description": "Learn mode: local measures beside the fingerprint: identity_reply_ms with identity_reply_port, periods_ms (clock, active_sensing) with periods_port (the port each was measured on); absent when not observed." }
                                },
                                "required": ["port"]
                            }
                        }
                    },
                    "required": ["probed", "devices"]
                },
                "annotations": {
                    "title": "Detect connected hardware",
                    "readOnlyHint": true,
                    "idempotentHint": true,
                    "openWorldHint": true
                }
            },
        ]
    })
}

/// The output of the three link tools: the orchestrator's replies, as `get_status` gives them.
fn link_tool_output() -> Value {
    json!({
        "type": "object",
        "properties": {
            "target": { "type": "string" },
            "replied": { "type": "boolean", "description": "False when no reply arrived within 500 ms." },
            "replies": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": { "addr": { "type": "string" }, "args": { "type": "array" } },
                    "required": ["addr", "args"]
                }
            }
        },
        "required": ["target", "replied", "replies"]
    })
}

/// The 17 tools the local server answers.
pub fn tool_names(_opts: &McpOptions) -> Vec<&'static str> {
    vec![
        "list_devices",
        "get_device_docs",
        "list_routes",
        "export_device",
        "send",
        "get_status",
        "add_link",
        "remove_link",
        "list_links",
        "detect_hardware",
        "backup_presets",
        "restore_presets",
        "install_export",
        "list_roles",
        "list_controls",
        "set_by_role",
        "get_by_role",
    ]
}

/// What the service knows, given to the local answer as values: the trust of every reported
/// driver, the service's answers about the ports of a detection, the status of a card, and
/// whether a device is private on this machine. Without a service, nothing is known.
// The local tools read the card status and the candidates; the trust and the private decision
// are the link's own (its private-device branches) and ride along for the tools that learn them.
#[allow(dead_code)]
pub struct Known<'a> {
    pub trust: Value,
    pub candidates: Vec<Value>,
    pub status: &'a dyn Fn(&str) -> Option<String>,
    pub private: &'a dyn Fn(&str) -> bool,
}

/// The local answer to one call of the 17 local tools, with what the service knows given as values;
/// any other tool is unknown to it.
pub fn call_local(
    name: &str,
    args: &Value,
    opts: &McpOptions,
    index: &DeviceIndex,
    open: crate::midi_port::Opener,
    known: &Known,
) -> Result<Value, String> {
    if args.get("slug").is_some() {
        device_arg(args)?;
    }
    if let Some(done) = catalogue_tool(name, args, index, known.status) {
        return done;
    }
    match name {
        "send" => {
            let addr = args.get("addr").and_then(Value::as_str).ok_or("missing addr")?;
            let osc_args = args.get("args").cloned().unwrap_or(json!([]));
            let target = match args.get("target").and_then(Value::as_str) {
                Some(s) => s.parse::<SocketAddr>().map_err(|e| format!("invalid target: {e}"))?,
                None => opts.default_target,
            };
            let agreed = args.get("confirm_overwrite").and_then(Value::as_bool) == Some(true);
            send_osc_message(addr, &osc_args, target, agreed)
        }
        "list_controls" => roles::list_controls(index, args),
        "list_roles" => roles::list_roles(index, args),
        "set_by_role" | "get_by_role" => {
            let target = match args.get("target").and_then(Value::as_str) {
                Some(s) => s.parse::<SocketAddr>().map_err(|e| format!("invalid target: {e}"))?,
                None => opts.default_target,
            };
            if name == "set_by_role" { roles::set_by_role(index, args, target) } else { roles::get_by_role(index, args, target) }
        }
        "get_status" => {
            let target = match args.get("target").and_then(Value::as_str) {
                Some(s) => s.parse::<SocketAddr>().map_err(|e| format!("invalid target: {e}"))?,
                None => opts.default_target,
            };
            get_status(target)
        }
        "add_link" | "remove_link" | "list_links" => {
            let target = match args.get("target").and_then(Value::as_str) {
                Some(s) => s.parse::<SocketAddr>().map_err(|e| format!("invalid target: {e}"))?,
                None => opts.default_target,
            };
            link_tool(name, args, target)
        }
        "backup_presets" => {
            let wanted = device_arg(args)?;
            let in_port = args.get("in_port").and_then(Value::as_str).ok_or("missing in_port")?;
            let file = args.get("file").and_then(Value::as_str).ok_or("missing file")?;
            let out_port = args.get("out_port").and_then(Value::as_str);
            let max = args.get("max_seconds").and_then(Value::as_u64).unwrap_or(60).clamp(1, 600);
            let replace = args.get("replace_file").and_then(Value::as_bool) == Some(true);
            let dev = preset_device(index, wanted)?;
            if !replace && Path::new(file).symlink_metadata().is_ok() {
                return Err(crate::librarian::file_in_the_way(Path::new(file)));
            }
            // The request is read from the sheet, and judged on its bytes before any port is opened.
            if out_port.is_some() && args.get("confirm_overwrite").and_then(Value::as_bool) != Some(true) {
                let request = crate::programs::dump(&dev, None, None)?.concat();
                if crate::librarian::needs_confirmation(&request) {
                    return Err(format!(
                        "the dump request of {} is a SysEx read from its driver, and osc-bridge cannot prove it changes \
                         nothing on the device: nothing was sent. Ask the user, then call again with confirm_overwrite: \
                         true, or leave out out_port and start the dump from the device's menu",
                        dev.device.name
                    ));
                }
            }
            backup_presets(&dev, in_port, Path::new(file), out_port, max, replace)
        }
        "restore_presets" => {
            let wanted = device_arg(args)?;
            if args.get("confirm_overwrite").and_then(Value::as_bool) != Some(true) {
                return Err("restore overwrites the device's memory: ask the user, then pass confirm_overwrite: true".into());
            }
            let out_port = args.get("out_port").and_then(Value::as_str).ok_or("missing out_port")?;
            let file = args.get("file").and_then(Value::as_str).ok_or("missing file")?;
            let target = match (args.get("bank"), args.get("number").and_then(Value::as_i64)) {
                (Some(Value::Null), Some(_)) => return Err("bank: a bank name or number goes with the number; null names none".into()),
                (Some(b), Some(n)) => Some((match b { Value::String(s) => s.clone(), v => v.to_string() }, n)),
                (None | Some(Value::Null), None) => None,
                _ => return Err("bank and number go together: the place to write the sound".into()),
            };
            let dev = preset_device(index, wanted)?;
            restore_presets(&dev, out_port, Path::new(file), target.as_ref().map(|(b, n)| (b.as_str(), *n)))
        }
        "install_export" => {
            let wanted = device_arg(args)?;
            let on = args.get("on").and_then(Value::as_str).ok_or("missing on: the device that receives the export")?;
            let confirm = args.get("confirm_overwrite").and_then(Value::as_bool) == Some(true);
            install_export(&preset_device(index, wanted)?, &preset_device(index, on)?, wanted, on, confirm, open)
        }
        "detect_hardware" if args.get("learn").and_then(Value::as_bool) == Some(true) => match opts.detect_mode {
            Some(handler) => handler(args, index, opts, open),
            None => Err("detect_hardware with learn: true is not available: the mode is not given to this server.".into()),
        },
        "detect_hardware" => detect_tool(args, index, opts, None, &|_| Ok(known.candidates.clone()), open),
        other => Err(format!("unknown tool: {other}")),
    }
}

/// `consent_ports`: the ports the person agreed to send every maker request to, read like `out_port`.
fn consent_arg(args: &Value) -> Result<Vec<String>, String> {
    match args.get("consent_ports") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
                    .ok_or_else(|| "consent_ports: each entry is a port name or index".to_string())
            })
            .collect(),
        Some(_) => Err("consent_ports: a list of port names or indexes".into()),
    }
}

/// The one reading of the argument that names a device: `device`. The former
/// `slug`, alone or beside `device`, is refused before any device is read.
pub fn device_arg(args: &Value) -> Result<&str, String> {
    if args.get("slug").is_some() {
        return Err("`slug` no longer exists: name the device by `device` (a catalogue id or an OSC prefix, see list_devices)".into());
    }
    args.get("device").and_then(Value::as_str).ok_or_else(|| {
        "missing device: name the device (a catalogue id or an OSC prefix, see list_devices)"
            .to_string()
    })
}

/// The catalogue tools — `list_devices`, `get_device_docs`, `list_routes`,
/// `export_device` — shared with the hosted server; None for any other
/// tool. `status` gives a driver's trust for `list_devices`, when known.
pub fn catalogue_tool(
    name: &str,
    args: &Value,
    index: &DeviceIndex,
    status: &dyn Fn(&str) -> Option<String>,
) -> Option<Result<Value, String>> {
    Some(match name {
        "list_devices" => list_devices(index, &DeviceFilter::from_args(args), status),
        "get_device_docs" => device_arg(args).and_then(|d| get_device_docs(index, d)),
        "list_routes" => device_arg(args).and_then(|d| list_routes_asked(index, d, args)),
        "export_device" => export_device(index, args),
        _ => return None,
    })
}

/// The hardware drivers of the catalogue, in the shape `recognition::rank` scores.
pub fn hardware_candidates(index: &DeviceIndex) -> Vec<crate::recognition::Candidate> {
    index
        .entries
        .iter()
        .filter(|e| e.kind != "software")
        .map(|e| crate::recognition::Candidate {
            id: e.id.clone(),
            slug: e.slug.clone(),
            name: e.name.clone(),
            vendor: e.vendor.clone(),
            file: e.path.display().to_string(),
            tier: e.tier.clone(),
            manufacturer_id: e.manufacturer_id.clone(),
            identity: e.identity.clone(),
            firmware: e.firmware.clone(),
            midi_of: e.midi_of.clone(),
        })
        .collect()
}

/// The maker requests the identity blocks of `index` name, sent while
/// detecting after the Universal Identity Request.
pub fn detect_probes(index: &DeviceIndex) -> Vec<crate::recognition::Probe> {
    detect_plan(index).probes
}

/// The requests of `detect_probes` with the faults of the identities set aside.
fn detect_plan(index: &DeviceIndex) -> crate::recognition::Probes {
    crate::recognition::probes(
        index
            .entries
            .iter()
            .filter(|e| e.kind != "software")
            .filter_map(|e| e.identity.as_ref().map(|i| (e.name.as_str(), i))),
    )
}

/// A fault as one line of text: the device, the field and the cause.
fn fault_line(f: &crate::device::DeviceFault) -> String {
    format!("{}: {}: {}", f.device, f.field, f.cause)
}

/// The text blocks `detect_hardware` adds after its report, one per fault of an identity set
/// aside: only the Universal Identity Request went out for it. Pure: no MIDI.
pub fn fault_blocks(faults: &[crate::device::DeviceFault]) -> Vec<String> {
    faults.iter().map(|f| format!(
        "Fault, {}: its own identity request was not sent, only the Universal Identity Request was.", fault_line(f))).collect()
}

/// Bytes as `F0 7E 7F …`.
pub fn hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The three states of a device, from what it rests on: a strong proof, a probability without
/// one, or a name alone.
const RECOGNISED_LABEL: &str = "recognised";
const PROBABLE_LABEL: &str = "probable";
const POSSIBLE_LABEL: &str = "possible, to confirm";

/// The state, and its label, of the cards a device answers alike for: none is recognised until
/// the person confirms the firmware.
pub(crate) const TIED_STATE: &str = "tied";
const TIED_LABEL: &str = "several firmwares answer alike, confirm yours";

/// The candidates a port or a device shows when no equality asks for more.
const CANDIDATES: usize = 3;

/// The proofs of a candidate as published: `{nature, kind}` each.
pub fn proofs_json(proofs: &[crate::recognition::Proof]) -> Value {
    json!(proofs
        .iter()
        .map(|p| json!({ "nature": p.nature.as_str(), "kind": p.kind }))
        .collect::<Vec<_>>())
}

/// Whether a published candidate holds a strong proof.
pub(crate) fn has_strong(c: &Value) -> bool {
    c["proofs"]
        .as_array()
        .is_some_and(|ps| ps.iter().any(|p| p["nature"] == "strong"))
}

/// The state the proofs and the probability of a published candidate give it.
fn own_label(c: &Value) -> &'static str {
    if has_strong(c) {
        RECOGNISED_LABEL
    } else if c["probability"].is_number() {
        PROBABLE_LABEL
    } else {
        POSSIBLE_LABEL
    }
}

/// Whether a candidate is only possible: no strong proof and no probability.
pub(crate) fn is_possible(c: &Value) -> bool {
    own_label(c) == POSSIBLE_LABEL
}

/// The label the service gave a device of its own accord (being confirmed, in disagreement):
/// any but the three states.
fn service_label(c: &Value) -> Option<&str> {
    c["state_label"]
        .as_str()
        .filter(|l| ![RECOGNISED_LABEL, PROBABLE_LABEL, POSSIBLE_LABEL].contains(l))
}

/// Whether `a` ranks strictly above `b`, two candidates of one device: by the probability, then
/// by the score. A value that both do not have parts nothing.
fn ranks_above(a: &Value, b: &Value) -> bool {
    let of = |k: &str| a[k].as_f64().zip(b[k].as_f64()).filter(|(a, b)| a != b);
    of("probability")
        .or_else(|| of("score"))
        .is_some_and(|(a, b)| a > b)
}

/// The candidate a run command drives. Those with a strong proof are all of one device (its card
/// and the cards built on it, linked as `recognition::rank` links them, over the cards of `index`
/// and the candidates it has no card of), and it ranks strictly above the others, in no equality.
fn commanded_candidate<'a>(index: &DeviceIndex, candidates: &'a [Value]) -> Option<&'a Value> {
    let strong: Vec<&Value> = candidates.iter().filter(|c| has_strong(c)).collect();
    let mut cards: Vec<(&str, Option<&str>)> = index
        .entries
        .iter()
        .map(|e| (e.id.as_str(), e.midi_of.as_deref()))
        .collect();
    for id in strong.iter().filter_map(|c| c["id"].as_str()) {
        if !cards.iter().any(|card| card.0 == id) {
            cards.push((id, None));
        }
    }
    let lineages = crate::recognition::lineages(&cards);
    let devices: HashSet<Option<usize>> = strong
        .iter()
        .map(|c| {
            let at = cards.iter().position(|card| c["id"] == card.0)?;
            Some(lineages[at].last().copied().unwrap_or(at))
        })
        .collect();
    if devices.len() != 1 {
        return None;
    }
    strong
        .iter()
        .copied()
        .find(|c| {
            strong
                .iter()
                .all(|o| std::ptr::eq(*c, *o) || ranks_above(c, o))
        })
        .filter(|c| c["state"] != TIED_STATE)
}

/// The state a candidate is shown in: the service's own label, as given, else the one its
/// proofs and probability give it.
pub(crate) fn state_label(c: &Value) -> String {
    service_label(c).unwrap_or_else(|| own_label(c)).to_string()
}

/// The drivers of `catalogue` (`hardware_candidates`) that best match a MIDI
/// port, by its name and the SysEx the device sent back while detected
/// (`recognition::rank`), best first: id, slug, name, vendor, source tier,
/// score, and, when its identity block recognised the device, how, the
/// firmware read from the reply and the drivers matching it equally. Three at most, except the
/// equality of the first one (`Ranked::equally`), given whole, each in the state `tied`. The
/// hosted server answers `POST /v1/detect` with them.
pub fn match_port(
    catalogue: &[crate::recognition::Candidate],
    port: &str,
    usb: Option<(u16, u16)>,
    replies: &[Vec<u8>],
    order: crate::recognition::TierOrder,
) -> Vec<Value> {
    crate::recognition::rank(port, usb, replies, catalogue, CANDIDATES, order)
        .iter()
        .map(|r| {
            let mut out = candidate_json(catalogue, r);
            if r.tied {
                out["state"] = json!(TIED_STATE);
                out["state_label"] = json!(TIED_LABEL);
            }
            out
        })
        .collect()
}

/// One ranked card as published, before any equality is said.
fn candidate_json(
    catalogue: &[crate::recognition::Candidate],
    r: &crate::recognition::Ranked,
) -> Value {
    let c = &catalogue[r.index];
    let mut out = json!({ "id": c.id, "slug": c.slug, "name": c.name, "vendor": c.vendor, "source_tier": c.tier, "score": r.score });
    out["proofs"] = proofs_json(&r.proofs);
    if !r.is_strong() {
        out["state"] = json!("possible");
        out["state_label"] = json!(POSSIBLE_LABEL);
    }
    if let Some(fw) = r.recognised.as_ref().and_then(|rec| rec.firmware.as_ref()) {
        out["firmware"] = json!(fw);
    }
    if !r.equally.is_empty() {
        out["equally_matching"] = json!(r
            .equally
            .iter()
            .map(|&i| &catalogue[i].id)
            .collect::<Vec<_>>());
    }
    out
}

/// What the cards matched here give to judge the ports of one device together: the evidence of
/// each card over all its ports, and the cards within the cut of one port at least.
#[derive(Default)]
struct LocalRanking {
    evidence: HashMap<String, crate::recognition::Evidence>,
    within_cut: HashSet<String>,
}

impl LocalRanking {
    /// Every card of `catalogue` matching one port, its evidence added to the device's. `asked`
    /// are the requests sent to the device.
    fn port(
        &mut self,
        catalogue: &[crate::recognition::Candidate],
        port: &str,
        usb: Option<(u16, u16)>,
        replies: &[Vec<u8>],
        asked: &[&[u8]],
        order: crate::recognition::TierOrder,
    ) -> Vec<Value> {
        crate::recognition::rank_asked(
            port,
            usb,
            replies,
            Some(asked),
            catalogue,
            usize::MAX,
            order,
        )
        .iter()
        .enumerate()
        .map(|(at, r)| {
            let id = &catalogue[r.index].id;
            let seen = self.evidence.entry(id.clone()).or_default();
            *seen = seen.union(r.evidence);
            if at < CANDIDATES {
                self.within_cut.insert(id.clone());
            }
            let mut c = candidate_json(catalogue, r);
            c["kind"] = json!("candidate");
            c
        })
        .collect()
    }

    /// Judges the equality once over the merged candidates, best first: it is the one of the first
    /// card, and the cut never stops inside it. When an identity reply recognised that card, only
    /// the equality is left saying who matches equally.
    fn judge(&self, merged: &mut Vec<Value>) {
        let of = |c: &Value| {
            c["id"]
                .as_str()
                .and_then(|id| self.evidence.get(id))
                .copied()
                .unwrap_or_default()
        };
        let within = |c: &Value| {
            c["id"]
                .as_str()
                .is_some_and(|id| self.within_cut.contains(id))
        };
        let first = merged
            .iter()
            .find(|c| within(c) && has_strong(c))
            .or_else(|| merged.iter().find(|c| within(c)))
            .map(of)
            .unwrap_or_default();
        let tied: Vec<String> = merged
            .iter()
            .filter(|c| first.ties(of(c)))
            .filter_map(|c| c["id"].as_str().map(str::to_string))
            .collect();
        let tied = if tied.len() > 1 { tied } else { Vec::new() };
        merged.retain(|c| within(c) || tied.iter().any(|id| c["id"] == *id));
        if !first.by_reply() {
            return;
        }
        for c in merged.iter_mut() {
            let others: Vec<&String> = tied.iter().filter(|id| c["id"] != **id).collect();
            if others.len() < tied.len() {
                c["state"] = json!(TIED_STATE);
                c["state_label"] = json!(TIED_LABEL);
                c["equally_matching"] = json!(others);
            } else if let Some(o) = c.as_object_mut() {
                o.remove("equally_matching");
            }
        }
    }
}

/// The candidates of `catalogue` for one device seen on `ports`, each a label and what it
/// heard, best first: the list the detection of a device gives with no service. For the learn
/// mode, which sends no maker request: none counts.
pub(crate) fn local_candidates<'a>(
    catalogue: &[crate::recognition::Candidate],
    ports: impl Iterator<Item = (&'a str, &'a [Vec<u8>])>,
    usb: Option<(u16, u16)>,
    order: crate::recognition::TierOrder,
) -> Vec<Value> {
    let mut ranking = LocalRanking::default();
    let per_port = ports
        .map(|(port, replies)| {
            (
                port,
                ranking.port(catalogue, port, usb, replies, &[], order),
            )
        })
        .collect();
    merge_candidates(per_port, Some(&ranking))
}

/// The driver of the learn mode said tied: the label of the equality and its other cards.
pub(crate) fn say_tied(driver: &mut Value, equality: &[String]) {
    let others: Vec<&String> = equality.iter().filter(|id| driver["id"] != **id).collect();
    driver["equally_matching"] = json!(others);
    driver["state_label"] = json!(TIED_LABEL);
}

/// What a caller gives to know the requests that recognise devices: asked only when probing.
type ProbesOf<'a> = &'a dyn Fn() -> Result<Vec<crate::recognition::Probe>, String>;

/// What a caller gives to know what the service says of the ports found, one answer per port.
type AnswersOf<'a> = &'a dyn Fn(&[crate::detect::Probed]) -> Result<Vec<Value>, String>;

/// `detect_hardware` as the tool is called: the arguments read, then `detect_hardware`.
pub fn detect_tool(
    args: &Value,
    index: &DeviceIndex,
    opts: &McpOptions,
    probes_of: Option<ProbesOf>,
    answers: AnswersOf,
    open: crate::midi_port::Opener,
) -> Result<Value, String> {
    let (probe, wait, consent) = detect_args(args)?;
    detect_hardware(
        index,
        probes_of,
        answers,
        opts.devices_dir.is_some(),
        probe,
        wait,
        None,
        &consent,
        opts.tier_order,
        open,
    )
    .map(published)
}

/// The arguments of `detect_hardware`: whether it probes, how long it listens, and the ports the
/// person consented to.
pub(crate) fn detect_args(
    args: &Value,
) -> Result<(bool, std::time::Duration, Vec<String>), String> {
    let probe = args.get("probe").and_then(Value::as_bool).unwrap_or(true);
    let wait = args
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(800)
        .clamp(100, 5000);
    Ok((
        probe,
        std::time::Duration::from_millis(wait),
        consent_arg(args)?,
    ))
}

/// The report of `detect_hardware` over what `capture` holds, once a recognition dialogue has
/// ended: `answers` is one answer per port, `plan` the requests held back per output port, and
/// each of `notes` is told in a text block after the report.
#[allow(clippy::too_many_arguments)] // the caller's order of the cards is the eighth value
pub(crate) fn dialogue_report(
    index: &DeviceIndex,
    answers: &[Value],
    lookups: &[Lookup],
    probe: bool,
    capture: &crate::capture::Capture,
    plan: &[crate::recognition::PortSends],
    notes: Vec<String>,
    order: crate::recognition::TierOrder,
) -> Result<(Value, Vec<Lookup>), String> {
    // A device is judged on every port of it: one the service was not asked of, else one it
    // did not conclude on, decides.
    let of_devices = crate::detect::group_probed(&crate::detect::replay(capture))
        .iter()
        .map(|group| {
            group
                .iter()
                .map(|&i| lookups.get(i).copied().unwrap_or(Lookup::NotConsulted))
                .min()
                .unwrap_or(Lookup::NotConsulted)
        })
        .collect();
    let mut out = detection_report(
        index,
        answers,
        false,
        probe,
        Observed::replayed(capture),
        Vec::new(),
        plan,
        order,
    )?;
    if let Some(blocks) = out["content"].as_array_mut() {
        blocks.extend(
            notes
                .into_iter()
                .map(|text| json!({ "type": "text", "text": text })),
        );
    }
    Ok((out, of_devices))
}

/// Says in a text block of `report` each port of the system `consent` names.
pub(crate) fn say_consent_without_effect(report: &mut Value, consent: &[String]) {
    let devices = report["structuredContent"]["devices"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let notes = crate::detect::consent_without_effect(&devices, consent);
    if let Some(blocks) = report["content"].as_array_mut() {
        blocks.extend(
            notes
                .into_iter()
                .map(|text| json!({ "type": "text", "text": text })),
        );
    }
}

/// Find the MIDI devices plugged into this machine and their drivers: those
/// of `index`, or, given `answers`, those of the catalogue the service
/// matched the ports against. `probes_of`, when given, says which requests recognise devices
/// (else the drivers of `index` do). The command to run names the driver by its
/// file when `by_file` (a folder the user keeps), else by its id.
#[allow(clippy::too_many_arguments)] // the caller's order of the cards is the ninth value
pub fn detect_hardware(
    index: &DeviceIndex,
    probes_of: Option<ProbesOf>,
    answers: AnswersOf,
    by_file: bool,
    probe: bool,
    wait: std::time::Duration,
    write: Option<&Path>,
    consent: &[String],
    order: crate::recognition::TierOrder,
    open: crate::midi_port::Opener,
) -> Result<Value, String> {
    let mut faults = Vec::new();
    let probes = match probes_of {
        Some(probes_of) if probe => probes_of()?,
        _ => {
            let plan = detect_plan(index);
            faults = plan.faults;
            plan.probes
        }
    };
    let capture = crate::detect::observe(open, probe, wait, &probes, consent)
        .map_err(|e| format!("MIDI scan: {e}"))?;
    if let Some(path) = write {
        capture.write(path).map_err(|e| e.to_string())?;
    }
    let plan = if probe {
        held_plan(&capture, &probes, consent)?
    } else {
        Vec::new()
    };
    let found = crate::detect::replay(&capture);
    let said = answers(&found)?;
    let found = Observed {
        ports: found,
        sent: capture.requests,
    };
    let mut report = detection_report(index, &said, by_file, probe, found, faults, &plan, order)?;
    say_consent_without_effect(&mut report, consent);
    Ok(report)
}

/// What each output port of `capture` received of `probes`, and what was held back.
fn held_plan(
    capture: &crate::capture::Capture,
    probes: &[crate::recognition::Probe],
    consent: &[String],
) -> Result<Vec<crate::recognition::PortSends>, String> {
    let consented = crate::detect::consent_indexes(&capture.outputs, consent)?;
    Ok(crate::detect::plan_sends(capture, probes, &consented))
}

/// The devices a capture shows, matched against the drivers of `devices_dir`: the report of
/// `detect_hardware`, with no device plugged in and nothing sent. The caller's `order` ranks two
/// cards of one device.
pub fn detect_capture(
    devices_dir: &Path,
    capture: &crate::capture::Capture,
    order: crate::recognition::TierOrder,
) -> Result<Vec<Value>, String> {
    let index = DeviceIndex::build(devices_dir, order);
    let report = detection_report(
        &index,
        &[],
        true,
        false,
        Observed::replayed(capture),
        Vec::new(),
        &[],
        order,
    )?;
    Ok(report["structuredContent"]["devices"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

/// `detect_capture` with the requests `probes` would go out as, given the `consent` of the person:
/// each device lists the maker requests held back for its output port.
pub fn detect_capture_held(
    devices_dir: &Path,
    capture: &crate::capture::Capture,
    probes: &[crate::recognition::Probe],
    consent: &[String],
    order: crate::recognition::TierOrder,
) -> Result<Vec<Value>, String> {
    let index = DeviceIndex::build(devices_dir, order);
    let plan = held_plan(capture, probes, consent)?;
    let report = detection_report(
        &index,
        &[],
        true,
        true,
        Observed::replayed(capture),
        Vec::new(),
        &plan,
        order,
    )?;
    Ok(report["structuredContent"]["devices"]
        .as_array()
        .cloned()
        .unwrap_or_default())
}

/// The candidates of the ports of one device as one list: a device named on several ports is one
/// candidate, at the greatest probability and score of its ports, with the proofs of every port
/// (each nature and kind once, naming the port that gave it); the entry of a port with a strong
/// proof leads, so it beats the name alone of the others. The greatest probability first, the
/// devices without one after, then the best score. `local`, for the cards matched here, judges
/// their equality over all the ports.
fn merge_candidates(per_port: Vec<(&str, Vec<Value>)>, local: Option<&LocalRanking>) -> Vec<Value> {
    let mut merged: Vec<Value> = Vec::new();
    for (port, candidates) in per_port {
        for mut c in candidates {
            let proofs: Vec<Value> = c["proofs"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                // The service names the port of a proof; one found here was given by this port.
                .map(|mut p| {
                    if !p["port"].is_string() {
                        p["port"] = json!(port);
                    }
                    p
                })
                .collect();
            c["proofs"] = json!(proofs);
            let Some(at) = merged.iter().position(|m| m["id"] == c["id"]) else {
                merged.push(c);
                continue;
            };
            let mut base = std::mem::replace(&mut merged[at], Value::Null);
            let mut all = base["proofs"].as_array().cloned().unwrap_or_default();
            let score = base["score"].as_u64().max(c["score"].as_u64());
            let probability = [&base, &c]
                .into_iter()
                .filter_map(|d| Some((d["probability"].as_f64()?, d["probability"].clone())))
                .max_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, p)| p);
            for p in c["proofs"].as_array().cloned().unwrap_or_default() {
                if !all
                    .iter()
                    .any(|q| q["nature"] == p["nature"] && q["kind"] == p["kind"])
                {
                    all.push(p);
                }
            }
            if has_strong(&c) && !has_strong(&base) {
                std::mem::swap(&mut base, &mut c);
            }
            // What another port says of the device and the leading one does not is kept.
            for k in ["firmware", "confirmations", "disputed", "state"] {
                if let (None, Some(v)) = (base.get(k), c.get(k)) {
                    base[k] = v.clone();
                }
            }
            if service_label(&base).is_none() {
                if let Some(label) = service_label(&c) {
                    base["state_label"] = json!(label);
                }
            }
            base["proofs"] = json!(all);
            if let Some(score) = score {
                base["score"] = json!(score);
            }
            if let Some(probability) = probability {
                base["probability"] = probability;
            }
            merged[at] = base;
        }
    }
    let weight = |c: &Value| {
        (
            c["probability"].as_f64().unwrap_or(f64::NEG_INFINITY),
            c["score"].as_u64(),
        )
    };
    merged.sort_by(|a, b| {
        let ((pa, sa), (pb, sb)) = (weight(a), weight(b));
        pb.total_cmp(&pa).then(sb.cmp(&sa))
    });
    for c in merged.iter_mut() {
        let label = state_label(c);
        if !is_possible(c) && c["state"] == "possible" {
            if let Some(o) = c.as_object_mut() {
                o.remove("state");
            }
        }
        c["state_label"] = json!(label);
    }
    if let Some(local) = local {
        local.judge(&mut merged);
    }
    // A device recognised by a strong proof is not also offered as a guess on a name.
    if merged.iter().any(has_strong) {
        merged.retain(has_strong);
    }
    merged
}

/// What a port of a program keeps of the candidates: those whose card the local catalogue knows,
/// by id, as a software. A card it does not know, or of another kind, is no candidate for a program.
pub fn software_cards_only(index: &DeviceIndex, candidates: Vec<Value>) -> Vec<Value> {
    candidates
        .into_iter()
        .filter(|c| {
            c["id"]
                .as_str()
                .and_then(|id| index.find(id))
                .is_some_and(|e| e.kind == "software")
        })
        .collect()
}

/// The ports of the device of `group`, as a report lists them.
fn ports_of(found: &[crate::detect::Probed], group: &[usize]) -> Vec<Value> {
    group.iter().map(|&i| json!({
        "port": found[i].label(), "out_port": found[i].out_index, "in_port": found[i].in_index,
    })).collect()
}

/// The mark of a port entry holding a request back: read by the text of `detect`, never published.
const HELD_MARK: &str = "held";

/// `report` as the tool publishes it: its port entries without the marks of the printed text.
pub(crate) fn published(mut report: Value) -> Value {
    let devices = report["structuredContent"]["devices"].as_array_mut();
    for device in devices.into_iter().flatten() {
        for port in device["ports"].as_array_mut().into_iter().flatten() {
            if let Some(port) = port.as_object_mut() {
                port.remove(HELD_MARK);
            }
        }
    }
    let text = serde_json::to_string_pretty(&report["structuredContent"]).unwrap_or_default();
    report["content"][0]["text"] = json!(text);
    report
}

/// A port of the system as a report says it: no device, so no identity, candidate or request.
fn system_device(found: &[crate::detect::Probed], group: &[usize]) -> Value {
    let d = &found[group[0]];
    json!({
        "port": d.label(),
        "out_port": d.out_index,
        "in_port": d.in_index,
        "ports": ports_of(found, group),
        "client_kind": d.client_kind.word(),
        "identity": null,
        "candidates": [],
        "run_command": null,
        "system_port": true,
    })
}

/// What the online catalogue said of a port: the first of a device's ports in this order decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Lookup {
    /// The service was not asked, or did not answer.
    NotConsulted,
    /// It answered without concluding that it does not know the device.
    Consulted,
    /// It concluded without naming any device.
    Absent,
}

/// What a detection observed: its ports, and the requests that went out on them.
struct Observed {
    ports: Vec<crate::detect::Probed>,
    sent: Vec<crate::capture::Request>,
}

impl Observed {
    fn replayed(capture: &crate::capture::Capture) -> Self {
        Self {
            ports: crate::detect::replay(capture),
            sent: capture.requests.clone(),
        }
    }
}

/// Ports on which nothing is known to have gone out.
impl From<Vec<crate::detect::Probed>> for Observed {
    fn from(ports: Vec<crate::detect::Probed>) -> Self {
        Self {
            ports,
            sent: Vec::new(),
        }
    }
}

/// The report of `detect_hardware` over the devices `observed`. `answers` is what the service said of
/// each port, one answer per port in order; without any, the ports are matched against `index`.
#[allow(clippy::too_many_arguments)] // the caller's order of the cards is the eighth value
fn detection_report(
    index: &DeviceIndex,
    answers: &[Value],
    by_file: bool,
    probe: bool,
    observed: impl Into<Observed>,
    faults: Vec<crate::device::DeviceFault>,
    plan: &[crate::recognition::PortSends],
    order: crate::recognition::TierOrder,
) -> Result<Value, String> {
    let Observed { ports: found, sent } = observed.into();
    let offline = answers.is_empty();
    // Why a port was kept from the service: its device is judged here, as offline.
    let kept_of = |i: usize| answers.get(i).and_then(|a| a["kept_private"].as_str());
    // A port the service did not answer for is judged here too.
    let judged_here =
        |i: usize| kept_of(i).is_some() || answers.get(i).is_some_and(|a| a["local"] == true);
    let catalogue = if offline || (0..found.len()).any(judged_here) {
        hardware_candidates(index)
    } else {
        Vec::new()
    };
    let mut matched: Vec<Vec<Value>> = (0..found.len())
        .map(|i| answers.get(i).map(port_answer).unwrap_or_default())
        .collect();
    matched.resize_with(found.len(), Vec::new);
    // One answer per device: the ports of a device are judged together, a candidate keeping the
    // proofs of every port, each naming the port that gave it.
    let devices: Vec<Value> = crate::detect::group_probed(&found)
        .into_iter()
        .map(|group| {
            if found[group[0]].system_port {
                return system_device(&found, &group);
            }
            let mut per_port: Vec<(&str, Vec<Value>)> = Vec::new();
            let mut ranking = LocalRanking::default();
            let mut unlisted: Vec<Value> = Vec::new();
            let kept = group.iter().find_map(|&i| kept_of(i));
            let local = offline || kept.is_some() || group.iter().all(|&i| judged_here(i));
            // The requests that went out to one of the ports of this device.
            let asked: Vec<&[u8]> = sent
                .iter()
                .filter(|r| {
                    group
                        .iter()
                        .any(|&i| found[i].out_name.as_ref() == Some(&r.port))
                })
                .map(|r| r.bytes.as_slice())
                .collect();
            for &i in &group {
                if local || judged_here(i) {
                    matched[i] = ranking.port(
                        &catalogue,
                        found[i].label(),
                        found[i].usb,
                        &found[i].replies,
                        &asked,
                        order,
                    );
                }
                let (mut candidates, mut more): (Vec<Value>, Vec<Value>) =
                    std::mem::take(&mut matched[i])
                        .into_iter()
                        .partition(|c| c["kind"] == "candidate");
                if found[i].client_kind == crate::detect::ClientKind::User {
                    candidates = software_cards_only(index, candidates);
                    more.clear();
                }
                for u in more {
                    if !unlisted.contains(&u) {
                        unlisted.push(u);
                    }
                }
                per_port.push((found[i].label(), candidates));
            }
            let mut candidates = merge_candidates(per_port, local.then_some(&ranking));
            for c in candidates.iter_mut() {
                c["device"] = c["id"].clone();
                if let Some(e) = c["device"].as_str().and_then(|id| index.find(id)) {
                    c["file"] = json!(e.path.display().to_string());
                    // The source of the card, for its credit.
                    c["source_tier"] = json!(e.tier);
                }
            }
            let commanded = commanded_candidate(index, &candidates);
            // The port that carries the answer: the one of the first strong proof of the candidate
            // commanded, else of the first one, else the first port of the device.
            let proof_port = commanded.or_else(|| candidates.first()).and_then(|c| {
                c["proofs"].as_array().and_then(|ps| {
                    ps.iter()
                        .find(|p| p["nature"] == "strong")
                        .and_then(|p| p["port"].as_str())
                })
            });
            let main = proof_port
                .and_then(|n| group.iter().copied().find(|&i| found[i].label() == n))
                .unwrap_or(group[0]);
            let d = &found[main];
            let driver = commanded.and_then(|c| {
                if by_file {
                    c["file"].as_str()
                } else {
                    c["device"].as_str()
                }
            });
            let run_command = match (driver, d.out_index) {
                (Some(driver), Some(out)) => {
                    Some(run_command(driver, out, d.in_index, cfg!(windows)))
                }
                _ => None,
            };
            let identity = d
                .identity
                .as_ref()
                .or_else(|| group.iter().find_map(|&i| found[i].identity.as_ref()));
            let kind = if group
                .iter()
                .any(|&i| found[i].client_kind == crate::detect::ClientKind::Kernel)
            {
                crate::detect::ClientKind::Kernel
            } else {
                d.client_kind
            };
            let mut device = json!({
                "port": d.label(),
                "out_port": d.out_index,
                "in_port": d.in_index,
                "ports": ports_of(&found, &group),
                "client_kind": kind.word(),
                "identity": identity.map(|id| json!({
                    "manufacturer_id": id.manufacturer_hex(),
                    "manufacturer": crate::recognition::manufacturer_name(&id.manufacturer),
                    "family": id.family,
                    "model": id.model,
                    "firmware": id.version.iter().map(u8::to_string).collect::<Vec<_>>().join("."),
                })),
                "candidates": candidates,
                "run_command": run_command,
            });
            if candidates.is_empty() && !unlisted.is_empty() {
                device["unlisted"] = json!(unlisted);
            }
            if let Some(why) = kept {
                device["kept_private"] = json!(why);
            }
            let mut held: Option<Vec<String>> = None;
            for sends in group
                .iter()
                .filter_map(|&i| found[i].out_index.and_then(|o| plan.get(o)))
            {
                let h = held.get_or_insert_with(Vec::new);
                for m in sends.held.iter().map(|m| hex_bytes(m)) {
                    if !h.contains(&m) {
                        h.push(m);
                    }
                }
            }
            if let Some(held) = held {
                device["held_back"] = json!(held);
            }
            // Which of its ports hold a request back, for the text of `detect` (`published`).
            for (port, i) in device["ports"]
                .as_array_mut()
                .into_iter()
                .flatten()
                .zip(group.iter().copied())
            {
                if found[i]
                    .out_index
                    .and_then(|o| plan.get(o))
                    .is_some_and(|s| !s.held.is_empty())
                {
                    port[HELD_MARK] = json!(true);
                }
            }
            if let Some((vendor_id, product_id)) = group.iter().find_map(|&i| found[i].usb) {
                device["usb"] = json!({ "vendor_id": vendor_id, "product_id": product_id });
            }
            device
        })
        .collect();
    let structured = json!({ "probed": probe, "devices": devices });
    let text = serde_json::to_string_pretty(&structured).unwrap_or_default();
    let mut out = content_structured(&text, structured);
    // Each identity set aside is told in a text block of its own, after the report: only the
    // universal request went out for it. The report's JSON is unchanged.
    if let Some(blocks) = out["content"].as_array_mut() {
        for text in fault_blocks(&faults) {
            blocks.push(json!({ "type": "text", "text": text }));
        }
    }
    Ok(out)
}

/// One port of the detection request: its name, its identity replies and, when read, its USB ids
/// (`usb: {vendor_id, product_id}`, numbers); a port without ids has no `usb` field.
pub fn detect_port(port: &str, replies_hex: Vec<String>, usb: Option<(u16, u16)>) -> Value {
    let mut p = json!({ "port": port, "replies_hex": replies_hex });
    if let Some((vendor_id, product_id)) = usb {
        p["usb"] = json!({ "vendor_id": vendor_id, "product_id": product_id });
    }
    p
}

/// What the service says of one port, as one list: each entry of its `devices`, in its order and
/// as it gives it (marked `kind: candidate`); else, when it names no device, each entry of
/// `unlisted` that names a vendor or a model (marked `kind: unlisted`).
pub fn port_answer(answer: &Value) -> Vec<Value> {
    let list = |k: &str| answer[k].as_array().cloned().unwrap_or_default();
    let mut devices = list("devices");
    if devices.is_empty() {
        return list("unlisted")
            .into_iter()
            .filter(|u| u["vendor"].is_string() || u["model"].is_string())
            .map(|mut u| {
                u["kind"] = json!("unlisted");
                u
            })
            .collect();
    }
    for d in devices.iter_mut() {
        d["kind"] = json!("candidate");
    }
    devices
}

/// A device without a card in words, with the fields the service gave and no other: the maker and
/// model, then the firmware and the confirmations.
pub fn unlisted_text(u: &Value) -> String {
    let name = [u["vendor"].as_str(), u["model"].as_str()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let mut text = name;
    if let Some(f) = u["firmware"].as_str() {
        text.push_str(&format!(", firmware {f}"));
    }
    if let Some(n) = u["confirmations"].as_u64() {
        text.push_str(&format!(", {n} confirmation(s)"));
    }
    text
}

/// The driver of the device a preset tool is told to talk to; a device the
/// catalogue does not know is refused, with the invitation to describe it.
fn preset_device(index: &DeviceIndex, wanted: &str) -> Result<Device, String> {
    let entry = index.driver(wanted, || format!(
        "no driver '{wanted}' in the catalogue (see list_devices): describe the device first, so osc-bridge knows its banks and sounds"))?;
    crate::device::load(&entry.path).map_err(|e| format!("load {}: {e}", entry.path.display()))
}

/// `install_export`: the export of `source` put on `target` by the way its
/// driver declares (see `crate::install`).
fn install_export(
    source: &Device,
    target: &Device,
    device: &str,
    on: &str,
    confirm: bool,
    open: crate::midi_port::Opener,
) -> Result<Value, String> {
    let mut midi = open().map_err(|e| {
        format!(
            "{} cannot be reached (MIDI system): {e}",
            crate::export::device_title(target)
        )
    })?;
    let done = crate::install::install(
        source,
        target,
        confirm,
        midi.as_mut(),
        &mut crate::programs::SystemClock,
    )?;
    let lost: Vec<Value> = done
        .lost
        .iter()
        .map(|l| json!({ "place": l.place, "reason": l.reason }))
        .collect();
    let text = if done.written {
        format!(
            "Wrote {} ({} bytes, {}) on {on}: {} message(s) sent.",
            done.path, done.size, done.format, done.messages
        )
    } else {
        format!("Nothing sent. With confirm_overwrite: true it would write {} ({} bytes, {}) on {on}, by {}; it may overwrite a file there.",
            done.path, done.size, done.format, done.way)
    };
    let structured = json!({ "device": device, "on": on, "format": done.format, "way": done.way, "path": done.path,
        "size": done.size, "lost": lost, "written": done.written, "messages": done.messages });
    Ok(content_structured(&text, structured))
}

fn backup_presets(
    dev: &Device,
    in_port: &str,
    file: &Path,
    out_port: Option<&str>,
    max_secs: u64,
    replace: bool,
) -> Result<Value, String> {
    use crate::librarian::{backup_from_device, kept_aside, write_received};
    let cap = backup_from_device(
        dev,
        in_port,
        out_port,
        Duration::from_secs(3),
        Duration::from_secs(max_secs),
    )
    .map_err(|e| e.to_string())?;
    if cap.messages.is_empty() {
        return Err(format!("no sound of {} received within {max_secs} s — start the dump from the device's menu, or pass out_port to send the driver's request", dev.device.name));
    }
    let written = write_received(file, &cap.messages, replace).map_err(|e| format!("{e:#}"))?;
    let aside = if written == file {
        String::new()
    } else {
        format!(".{}", kept_aside(file, &written))
    };
    let structured = json!({ "file": written.display().to_string(), "messages": cap.messages.len(), "bytes": cap.bytes });
    Ok(content_structured(
        &format!(
            "Saved {} SysEx message(s), {} bytes, to {}{aside}",
            cap.messages.len(),
            cap.bytes,
            written.display()
        ),
        structured,
    ))
}

fn restore_presets(
    dev: &Device,
    out_port: &str,
    file: &Path,
    target: Option<(&str, i64)>,
) -> Result<Value, String> {
    let sent = crate::librarian::restore_to_device(dev, out_port, file, target)
        .map_err(|e| format!("{e:#}"))?;
    let bytes = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    let structured =
        json!({ "file": file.display().to_string(), "messages": sent, "bytes": bytes });
    Ok(content_structured(
        &format!(
            "Sent {sent} SysEx message(s), {bytes} bytes, from {}",
            file.display()
        ),
        structured,
    ))
}

/// The `match:` lines of a candidate, or of the driver of the learn mode.
pub(crate) fn write_match(out: &mut String, c: &Value) {
    use std::fmt::Write;
    let state = c["state_label"]
        .as_str()
        .map(|l| format!(" — {l}"))
        .unwrap_or_default();
    let id = c["device"].as_str().or(c["id"].as_str()).unwrap_or("");
    let name = c["name"]
        .as_str()
        .map(|n| format!("{n} — "))
        .unwrap_or_default();
    let file = c["file"]
        .as_str()
        .map(|f| format!(" — {f}"))
        .unwrap_or_default();
    // Only what the candidate carries: a card matched here has a score, a device of the
    // service a probability.
    let said: Vec<String> = [
        c["source_tier"].as_str().map(str::to_string),
        c["probability"]
            .as_number()
            .map(|p| format!("probability {p}")),
        c["score"].as_number().map(|s| format!("score {s}")),
        c["firmware"].as_str().map(|f| format!("firmware {f}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    let said = if said.is_empty() {
        String::new()
    } else {
        format!(" ({})", said.join(", "))
    };
    let _ = writeln!(out, "  match: {name}{id}{file}{said}{state}");
    let because: Vec<String> = c["proofs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            format!(
                "{} ({})",
                p["kind"].as_str().unwrap_or("?"),
                p["nature"].as_str().unwrap_or("?")
            )
        })
        .collect();
    if !because.is_empty() {
        let _ = writeln!(out, "    because: {}", because.join(", "));
    }
}

/// The `unlisted:` line of a device without a card; nothing when it names no maker and no model.
pub(crate) fn write_unlisted(out: &mut String, u: &Value) {
    use std::fmt::Write;
    let said = u["state_label"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| {
            if u["disputed"] == true {
                "disputed".into()
            } else {
                "named by the service".into()
            }
        });
    if !(u["vendor"].is_string() || u["model"].is_string()) {
        return;
    }
    let _ = writeln!(out, "  unlisted: {} — {said}", unlisted_text(u));
}

/// The text of a detection report: one block per port, `usb: vvvv:pppp`
/// (as `lsusb` writes it) right under the port when its ids are known.
pub fn format_detection(devices: &[Value], probe: bool) -> String {
    format_looked_up(devices, probe, &[])
}

/// `format_detection` given what the online catalogue said of each device, in order; a device
/// with none was not looked up in it.
pub(crate) fn format_looked_up(devices: &[Value], probe: bool, lookups: &[Lookup]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    if devices.is_empty() {
        out.push_str("No MIDI port found.\n");
    }
    let mut held_ports: Vec<&str> = Vec::new();
    for (at, d) in devices.iter().enumerate() {
        let _ = writeln!(
            out,
            "{}  (out {}, in {})",
            d["port"].as_str().unwrap_or("?"),
            d["out_port"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or("-".into()),
            d["in_port"]
                .as_u64()
                .map(|n| n.to_string())
                .unwrap_or("-".into())
        );
        // A device of several ports says which of them this block names.
        if let Some(ports) = d["ports"].as_array().filter(|p| p.len() > 1) {
            let name = d["port"].as_str().unwrap_or("?");
            if let Some(n) = ports.iter().position(|p| p["port"] == d["port"]) {
                let _ = writeln!(
                    out,
                    "  port {} of {}",
                    n + 1,
                    name.split(':').next().unwrap_or(name)
                );
            }
        }
        if d["system_port"] == true {
            out.push_str("  system port: no device, nothing is sent to it\n");
            continue;
        }
        let id16 = |k: &str| d["usb"][k].as_u64().and_then(|n| u16::try_from(n).ok());
        if let (Some(v), Some(p)) = (id16("vendor_id"), id16("product_id")) {
            let _ = writeln!(out, "  usb: {v:04x}:{p:04x}");
        }
        if let Some(why) = d["kept_private"].as_str() {
            let _ = writeln!(out, "  kept private: {why}");
        }
        let held = d["held_back"].as_array().filter(|h| !h.is_empty());
        if let Some(held) = held {
            held_ports.extend(
                d["ports"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|p| p[HELD_MARK] == true)
                    .filter_map(|p| p["port"].as_str()),
            );
            let _ = writeln!(
                out,
                "  held back (no consent, see --consent): {} maker request(s)",
                held.len()
            );
        }
        match d["identity"].as_object() {
            Some(id) => {
                let _ = writeln!(
                    out,
                    "  identity: {} [{}], family {}, model {}, firmware {}",
                    id["manufacturer"]
                        .as_str()
                        .unwrap_or("unknown manufacturer"),
                    id["manufacturer_id"].as_str().unwrap_or(""),
                    id["family"],
                    id["model"],
                    id["firmware"].as_str().unwrap_or("")
                );
            }
            None if probe => out.push_str("  identity: no reply\n"),
            None => {}
        }
        for c in d["candidates"].as_array().into_iter().flatten() {
            write_match(&mut out, c);
        }
        if d["candidates"].as_array().is_none_or(|c| c.is_empty())
            && d["unlisted"].as_array().is_none_or(|u| u.is_empty())
        {
            let port = d["port"].as_str().unwrap_or("?");
            unrecognised(
                &mut out,
                port,
                lookups.get(at).copied().unwrap_or(Lookup::NotConsulted),
                held.is_some(),
            );
        }
        for u in d["unlisted"].as_array().into_iter().flatten() {
            write_unlisted(&mut out, u);
        }
        if let Some(cmd) = d["run_command"].as_str() {
            let _ = writeln!(out, "  run:   {cmd}");
        }
    }
    if !held_ports.is_empty() {
        let _ = writeln!(out, "\nRequests held back without consent on: {}.\n\
            Consent lets osc-bridge recognise a device that does not answer the universal question. \
            Give it with `osc-bridge detect --consent <PORT>`, repeated per port.", held_ports.join(", "));
    }
    out
}

/// What is said of an unrecognised device, and what can be done next.
fn unrecognised(out: &mut String, port: &str, lookup: Lookup, held: bool) {
    use std::fmt::Write as _;
    const LEARN: &str = "`osc-bridge detect --learn` learns it";
    if lookup == Lookup::Absent {
        let _ = writeln!(
            out,
            "  {port} is not in the catalogue yet. To add it: {LEARN}, then share its fingerprint \
            (--share-fingerprint <PORT> --vendor <VENDOR> --model <MODEL> --firmware <FIRMWARE>)."
        );
        return;
    }
    let looked = if lookup == Lookup::NotConsulted {
        "; the online catalogue was not consulted"
    } else {
        ""
    };
    if held {
        let _ = writeln!(out, "  not recognised yet{looked}. First allow the held back requests (consent, see below), \
            else {LEARN}.");
    } else {
        let _ = writeln!(
            out,
            "  unknown: nothing proves which device it is{looked}; {LEARN}."
        );
    }
}

/// The `list_devices` arguments. Everything is optional; nothing given
/// keeps every driver.
#[derive(Default)]
struct DeviceFilter {
    words: Vec<String>,
    vendor: Option<String>,
    kind: Option<String>,
    limit: Option<usize>,
}

impl DeviceFilter {
    fn from_args(args: &Value) -> Self {
        let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_lowercase);
        Self {
            words: text("query")
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            vendor: text("vendor"),
            kind: text("kind"),
            limit: args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| n.max(1) as usize),
        }
    }

    fn keeps(&self, e: &DeviceIndexEntry) -> bool {
        let haystack = format!("{} {} {}", e.vendor, e.name, e.slug).to_lowercase();
        self.words.iter().all(|w| haystack.contains(w.as_str()))
            && self
                .vendor
                .as_ref()
                .is_none_or(|v| e.vendor.to_lowercase() == *v)
            && self.kind.as_ref().is_none_or(|k| e.kind == *k)
    }
}

fn list_devices(
    index: &DeviceIndex,
    filter: &DeviceFilter,
    status: &dyn Fn(&str) -> Option<String>,
) -> Result<Value, String> {
    let matching: Vec<&DeviceIndexEntry> =
        index.entries.iter().filter(|e| filter.keeps(e)).collect();
    let count = matching.len();
    let devices: Vec<Value> = matching
        .into_iter()
        .take(filter.limit.unwrap_or(usize::MAX))
        .map(|e| {
            json!({
                "device": e.id,
                "usage_status": status(&e.id),
                "name": e.name,
                "vendor": e.vendor,
                "osc_prefix": e.slug,
                "kind": e.kind,
                "source_tier": e.tier,
                "firmware": e.firmware,
                "loads_sounds_of": e.loads_sounds_of,
                "file": e.path.display().to_string(),
            })
        })
        .collect();
    let structured = json!({ "count": count, "devices": devices });
    let text = format!(
        "{count} devices found.\n\n{}",
        serde_json::to_string_pretty(&structured["devices"]).unwrap_or_default()
    );
    Ok(content_structured(&text, structured))
}

/// Every OSC address a driver answers to: commands, CC/NRPN and SysEx
/// parameters, drum sounds.
pub fn surface_addresses(dev: &Device) -> Vec<String> {
    let prefix = &dev.device.osc_prefix;
    let cc = dev
        .cc_params
        .iter()
        .flat_map(|t| t.entries.iter().map(|e| e.osc.clone()));
    let params = dev
        .params
        .iter()
        .flat_map(|t| t.entries.iter().map(|e| e.osc.clone()));
    let triggers = dev
        .triggers
        .iter()
        .flat_map(|t| t.entries.iter().map(|e| e.osc.clone()));
    dev.commands
        .iter()
        .flatten()
        .map(|c| crate::device::address_text(&c.osc))
        .chain(cc)
        .chain(params)
        .chain(triggers)
        .map(|a| format!("{prefix}{a}"))
        .collect()
}

/// `Moog Music` → `moog_music`: lower case, other characters as `sep`.
pub fn slugify(s: &str, sep: char) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with(sep) && !out.is_empty() {
            out.push(sep);
        }
    }
    out.trim_end_matches(sep).to_string()
}

/// The catalogue folder of a vendor: the one its drivers already use, else
/// a new one from its name.
pub fn vendor_dir(index: &DeviceIndex, vendor: &str) -> String {
    index
        .entries
        .iter()
        .find(|e| e.vendor.eq_ignore_ascii_case(vendor))
        .and_then(|e| e.id.split('/').next().map(str::to_string))
        .unwrap_or_else(|| slugify(vendor, '-'))
}

fn load_device_by_slug(index: &DeviceIndex, slug: &str) -> Result<Device, String> {
    let path = &index
        .driver(slug, || format!("no device '{slug}' (see list_devices)"))?
        .path;
    crate::device::load_with_docs(path).map_err(|e| format!("load {}: {e}", path.display()))
}

fn export_device(index: &DeviceIndex, args: &Value) -> Result<Value, String> {
    let wanted = device_arg(args)?;
    let format: crate::export::Format = args
        .get("format")
        .and_then(Value::as_str)
        .ok_or("missing format")?
        .parse()
        .map_err(|e: anyhow::Error| e.to_string())?;
    let entry = index.driver(wanted, || {
        format!("no driver '{wanted}' (see list_devices)")
    })?;
    let dev = crate::device::load(&entry.path)
        .map_err(|e| format!("load {}: {e}", entry.path.display()))?;
    let out = crate::export::export(&dev, format).map_err(|e| e.to_string())?;
    let document = out.value;
    let file_name = format!("{}.{}", entry.id.replace('/', "_"), format.extension());
    let lost: Vec<Value> = out
        .lost
        .iter()
        .map(|l| json!({ "place": l.place, "reason": l.reason }))
        .collect();
    let structured = json!({ "device": entry.id, "format": args["format"], "media_type": format.media_type(),
        "file_name": file_name, "bytes": document.len(), "lost": lost });
    Ok(content_structured(&document, structured))
}

fn get_device_docs(index: &DeviceIndex, slug: &str) -> Result<Value, String> {
    let dev = load_device_by_slug(index, slug)?;
    let (has_docs, markdown) = match crate::device::attached_docs(&dev) {
        Some(md) => (true, md),
        None => (
            false,
            format!("No companion .md found for device '{slug}'."),
        ),
    };
    let structured = json!({ "device": slug, "has_docs": has_docs, "markdown": markdown });
    Ok(content_structured(&markdown, structured))
}

/// A bank as `list_routes` states it: its numbering always, the rest when the driver gives it.
fn bank_json(b: &osd::Bank) -> Value {
    let mut o = json!({
        "name": b.name,
        "first_pc": b.first_pc.unwrap_or(0),
        "size": b.size,
        "first_number": b.first_number.unwrap_or(1),
    });
    for (k, v) in [("msb", b.msb), ("lsb", b.lsb), ("channel", b.channel)] {
        if let Some(v) = v {
            o[k] = json!(v);
        }
    }
    for (k, v) in [("display", &b.display), ("selects", &b.selects)] {
        if let Some(v) = v {
            o[k] = json!(v);
        }
    }
    o
}

/// A possible meaning of a control as `list_routes` states it: what the driver writes of
/// it, its notes apart, to be confirmed.
fn meaning_json(written: &Value) -> Value {
    let mut meaning = json!({ "to_confirm": true });
    for key in ["title", "role", "values", "polarity", "range", "ways"] {
        if let Some(v) = written.get(key) {
            meaning[key] = without_notes(v);
        }
    }
    meaning
}

/// `value` without the notes for people (the `_` keys) at any depth.
fn without_notes(value: &Value) -> Value {
    match value {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| !k.starts_with('_'))
                .map(|(k, v)| (k.clone(), without_notes(v)))
                .collect(),
        ),
        Value::Array(a) => a.iter().map(without_notes).collect(),
        other => other.clone(),
    }
}

/// Most routes each list of `list_routes` gives when a filter comes without a limit.
const FILTERED_LIMIT: usize = 5;

/// The `filter` of a `list_routes` call, trimmed and lower case; none when empty.
fn routes_filter(args: &Value) -> Option<String> {
    args.get("filter")
        .and_then(Value::as_str)
        .map(|f| f.trim().to_lowercase())
        .filter(|f| !f.is_empty())
}

fn routes_limit(args: &Value) -> Result<Option<usize>, String> {
    match args.get("limit") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) if n >= 1 => Ok(Some(usize::try_from(n).unwrap_or(usize::MAX))),
            _ => Err(format!(
                "`limit` must be a whole number of 1 or more, not {v}"
            )),
        },
    }
}

/// The text a filter looks in for a setting, as `osd` writes its entry.
fn setting_text(entry: &Value) -> String {
    let meanings = entry["possible_meanings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| &m["title"]);
    ["osc", "title", "description", "value_description"]
        .iter()
        .map(|k| &entry[*k])
        .chain(meanings)
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// `list_routes` with no argument but the device: every route of the driver.
#[cfg(test)]
fn list_routes(index: &DeviceIndex, slug: &str) -> Result<Value, String> {
    list_routes_asked(index, slug, &Value::Null)
}

/// `list_routes` of one device, `filter` and `limit` read in the arguments of the call.
fn list_routes_asked(index: &DeviceIndex, slug: &str, args: &Value) -> Result<Value, String> {
    let limit = routes_limit(args)?;
    let filter = routes_filter(args);
    let dev = load_device_by_slug(index, slug)?;
    let prefix = dev.device.osc_prefix.clone();
    let mut cmds: Vec<Value> = Vec::new();
    // A MIDI driver sends the frame, whatever `osc` ways a command also writes.
    let osc_driver = dev
        .device
        .transport
        .as_ref()
        .is_some_and(|t| t.kind == osd::TransportKind::Osc);
    for c in dev.commands.iter().flatten() {
        let mode = match crate::device::sent_message(c.forward.as_ref(), c.ways.as_deref()) {
            _ if crate::device::no_message(&dev, c).is_some() => "none",
            Some(_) if osc_driver || c.forward.is_some() => "forward (OSC)",
            _ => "frame (MIDI/SysEx)",
        };
        cmds.push(json!({
            "address": format!("{prefix}{}", crate::device::address_text(&c.osc)),
            "args": c.args.iter().flatten().map(|a| json!({"name": a.name, "type": crate::device::arg_type_name(a.ty)})).collect::<Vec<_>>(),
            "mode": mode,
        }));
    }
    let expects = |e: &Option<String>| e.clone().unwrap_or_else(|| "continuous".into());
    // The ways of each control as `osd` writes the driver.
    let written: Value =
        serde_json::from_str(&osd::write(&osd::Descriptor::Device(Box::new(dev.clone()))))
            .map_err(|e| format!("{slug}: {e}"))?;
    let ways = |table: &str, n: usize| written[table]["entries"][n]["ways"].clone();
    let cc_params: Vec<Value> = dev
        .cc_params
        .as_ref()
        .map(|t| {
            t.entries
                .iter()
                .enumerate()
                .map(|(n, e)| {
                    let mut entry = json!({
                        "address": format!("{prefix}{}", e.osc),
                        "ways": ways("cc_params", n),
                        "range": e.reference_scale(),
                        "expects": expects(&e.expects),
                        "usage": e.value_description,
                    });
                    if let Some(meanings) =
                        written["cc_params"]["entries"][n]["possible_meanings"].as_array()
                    {
                        entry["possible_meanings"] = meanings.iter().map(meaning_json).collect();
                    }
                    entry
                })
                .collect()
        })
        .unwrap_or_default();
    let params: Vec<Value> = dev
        .params
        .as_ref()
        .map(|t| {
            t.entries
                .iter()
                .enumerate()
                .map(|(n, e)| {
                    json!({
                        "address": format!("{prefix}{}", e.osc),
                        "ways": ways("params", n),
                        "range": e.reference_scale(),
                        "expects": expects(&e.expects),
                        // OSD gives a parameter no description of its values.
                        "usage": null,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let triggers: Vec<Value> = dev
        .triggers
        .as_ref()
        .map(|t| {
            t.entries
                .iter()
                .map(|e| {
                    json!({
                        "address": format!("{prefix}{}", e.osc),
                        "sound": e.sound,
                        "section": e.section,
                        "channel": e.channel,
                        "channel_mode": crate::device::channel_mode_name(e.channel_mode),
                        "note_range": e.note_range,
                        "note": e.note,
                        "velocity_usage": e.velocity_usage,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let replies: Vec<Value> = dev
        .replies
        .iter()
        .flatten()
        .map(|r| {
            json!({
                "match_osc": r.match_osc.as_ref().map(crate::device::address_text),
                "match_frame_len": r.match_frame.as_ref().map_or(0, Vec::len),
                "emit_osc": crate::device::emit_text(r),
            })
        })
        .collect();
    let identity = (dev.device.transport.as_ref().is_none_or(|t| t.kind != osd::TransportKind::Osc)).then(|| json!({
        "address": format!("{prefix}{}", crate::programs::IDENTITY),
        "reply_address": format!("{prefix}{} <firmware> <hex>", crate::programs::IDENTITY_REPLY),
        "profile": dev.identity.as_ref().and_then(|i| i.profile.clone()),
    }));
    let programs = dev.programs.as_ref().map(|p| json!({
        "address": (!crate::device::kept_list(&p.banks).is_empty()).then(|| format!("{prefix}{} <bank> <number> [channel]", crate::programs::RECALL)),
        "dump_address": crate::device::kept(&p.dump).filter(|d| d.request.is_some() || d.script.is_some())
            .map(|_| format!("{prefix}{} [<bank> <number>] [channel]", crate::programs::DUMP)),
        "selects": crate::device::kept(&p.selects),
        "banks": crate::device::kept_list(&p.banks).iter().map(bank_json).collect::<Vec<_>>(),
        "requires": crate::device::kept_list(&p.requires),
        "dump": crate::device::kept(&p.dump).map(|d| crate::device::dump_kind_name(d.kind)),
    }));
    // The playing addresses the driver does not write in full.
    let playing: Vec<&crate::runtime::PerformanceRoute> = crate::runtime::PERFORMANCE_ROUTES
        .iter()
        .filter(|r| !crate::runtime::writes_in_full(&dev, &format!("{prefix}{}", r.path)))
        .collect();
    let performance: Vec<Value> = dev.midi_out.as_ref().map(|mo| playing.iter().map(|r| {
        let last = r.args.len() - 1;
        let args: Vec<Value> = r.args.iter().enumerate().map(|(i, a)| {
            let default = if i == last { Some(mo.default_channel.map_or(0, i64::from)) } else { a.default };
            let mut v = json!({ "name": a.name, "min": a.min, "max": a.max, "optional": default.is_some() });
            if let Some(d) = default { v["default"] = json!(d); }
            v
        }).collect();
        json!({ "address": format!("{prefix}{}", r.path), "args": args, "title": r.title })
    }).collect()).unwrap_or_default();
    let texts: [Vec<String>; 5] = [
        dev.commands
            .iter()
            .flatten()
            .map(|c| {
                let mut text = vec![crate::device::address_text(&c.osc)];
                text.extend(c.args.iter().flatten().map(|a| a.name.clone()));
                text.join(" ").to_lowercase()
            })
            .collect(),
        written["cc_params"]["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .map(setting_text)
            .collect(),
        written["params"]["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .map(setting_text)
            .collect(),
        dev.triggers
            .iter()
            .flat_map(|t| &t.entries)
            .map(|e| {
                format!(
                    "{} {} {}",
                    e.osc,
                    e.sound,
                    e.section.as_deref().unwrap_or_default()
                )
                .to_lowercase()
            })
            .collect(),
        playing
            .iter()
            .map(|r| {
                let names: Vec<&str> = r.args.iter().map(|a| a.name).collect();
                format!("{} {} {}", r.path, r.title, names.join(" ")).to_lowercase()
            })
            .collect(),
    ];
    let most = limit
        .or(filter.as_ref().map(|_| FILTERED_LIMIT))
        .unwrap_or(usize::MAX);
    let mut remaining = serde_json::Map::new();
    let mut lists = [cmds, cc_params, params, triggers, performance];
    for ((name, list), texts) in ["commands", "cc_params", "params", "triggers", "performance"]
        .iter()
        .zip(&mut lists)
        .zip(&texts)
    {
        let mut kept: Vec<Value> = std::mem::take(list)
            .into_iter()
            .zip(texts)
            .filter(|(_, text)| filter.as_ref().is_none_or(|f| text.contains(f.as_str())))
            .map(|(route, _)| route)
            .collect();
        remaining.insert(name.to_string(), json!(kept.len().saturating_sub(most)));
        kept.truncate(most);
        *list = kept;
    }
    let [cmds, cc_params, params, triggers, performance] = lists;
    let payload = json!({
        "device": dev.device.name,
        "vendor": dev.device.vendor.clone().unwrap_or_default(),
        "osc_prefix": prefix,
        "kind": dev.device.kind.map(|k| crate::device::kind_name(Some(k))),
        "identity": identity,
        "programs": programs,
        "commands": cmds,
        "cc_params": cc_params,
        "params": params,
        "triggers": triggers,
        "performance": performance,
        "replies": replies,
        "remaining": remaining,
    });
    let text = serde_json::to_string_pretty(&payload).unwrap_or_default();
    Ok(content_structured(&text, payload))
}

/// How long `send` waits for osc-bridge to answer before saying it does not: a guard for a
/// bridge that is not there, never the time of a message.
const SEND_ANSWER_GUARD: Duration = Duration::from_secs(3);

/// The bridge's address that sends nothing of a message that needs the person's consent.
const UNCONFIRMED: &str = crate::runtime::unconfirmed::UNCONFIRMED;

/// What a bridge that does not know `UNCONFIRMED` is answered with.
fn too_old(target: SocketAddr) -> String {
    format!(
        "the osc-bridge at {target} did not take the request: it does not answer or is older than this server. \
         Update osc-bridge and restart it, then try again."
    )
}

/// Send one message in a packet with a `/bridge/sync <id>` and hand back at the first answer:
/// `/bridge/fault <address> <reason>` is an error result, `/bridge/done <id>` is `sent: true`.
/// Without the person's agreement the message goes by `/bridge/unconfirmed`, which the bridge
/// acknowledges too: a bridge that does not is too old to be asked.
fn send_osc_message(
    addr: &str,
    args: &Value,
    target: SocketAddr,
    agreed: bool,
) -> Result<Value, String> {
    use rosc::{encoder, OscBundle, OscMessage, OscPacket, OscTime, OscType};
    let osc_args: Vec<OscType> = args
        .as_array()
        .map(|a| a.iter().map(json_to_osc).collect())
        .unwrap_or_default();
    let message = if agreed {
        OscMessage {
            addr: addr.to_string(),
            args: osc_args,
        }
    } else {
        let carried = std::iter::once(OscType::String(addr.to_string())).chain(osc_args);
        OscMessage {
            addr: UNCONFIRMED.into(),
            args: carried.collect(),
        }
    };
    let id = format!(
        "send-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let pkt = OscPacket::Bundle(OscBundle {
        timetag: OscTime {
            seconds: 0,
            fractional: 1,
        },
        content: vec![
            OscPacket::Message(message),
            OscPacket::Message(OscMessage {
                addr: "/bridge/sync".into(),
                args: vec![OscType::String(id.clone())],
            }),
        ],
    });
    let bytes = encoder::encode(&pkt).map_err(|e| format!("osc encode: {e:?}"))?;
    let sock = open_to(target)?;
    sock.send(&bytes).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + SEND_ANSWER_GUARD;
    let mut buf = [0u8; 65536];
    let mut judged = agreed;
    loop {
        let Some(n) = receive_by(&sock, &mut buf, deadline)? else {
            return Err(format!(
            "osc-bridge does not answer at {target}: {addr} may not have been handled. Is osc-bridge running on that address?"));
        };
        let Ok((_, pkt)) = rosc::decoder::decode_udp(&buf[..n]) else {
            continue;
        };
        let mut answers = Vec::new();
        flatten_messages(pkt, &mut answers);
        for m in answers {
            let strings: Vec<String> = m
                .args
                .iter()
                .filter_map(|a| match a {
                    OscType::String(s) => Some(s.clone()),
                    _ => None,
                })
                .collect();
            judged |= m.addr == crate::runtime::unconfirmed::DONE;
            if m.addr == "/bridge/fault" && strings.len() == 2 {
                if !agreed && strings[0] == UNCONFIRMED {
                    return Err(too_old(target));
                }
                let structured = json!({
                    "sent": false,
                    "address": strings[0],
                    "reason": strings[1],
                    "bytes": bytes.len(),
                    "target": target.to_string(),
                });
                let mut res = content_structured(
                    &format!("Not sent: {} — {}", strings[0], strings[1]),
                    structured,
                );
                res["isError"] = json!(true);
                return Ok(res);
            }
            if m.addr == "/bridge/done" && m.args.first() == Some(&OscType::String(id.clone())) {
                if !judged {
                    return Err(too_old(target));
                }
                let structured = json!({
                    "sent": true,
                    "address": addr,
                    "bytes": bytes.len(),
                    "target": target.to_string(),
                });
                return Ok(content_structured(
                    &format!("Sent {addr} ({} bytes) to {target}.", bytes.len()),
                    structured,
                ));
            }
        }
    }
}

/// The socket of a tool towards the bridge it asks: connected, so the system hands it the
/// datagrams of that address alone.
fn open_to(target: SocketAddr) -> Result<UdpSocket, String> {
    let sock = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
    sock.connect(target).map_err(|e| e.to_string())?;
    Ok(sock)
}

/// The next datagram of the bridge before `deadline`, or `None`. A port nobody listens on is
/// reported to a connected socket as an error: it is waited out like silence.
fn receive_by(
    sock: &UdpSocket,
    buf: &mut [u8],
    deadline: Instant,
) -> Result<Option<usize>, String> {
    use std::io::ErrorKind::{ConnectionRefused, ConnectionReset};
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        sock.set_read_timeout(Some(left))
            .map_err(|e| e.to_string())?;
        match sock.recv(buf) {
            Ok(n) => return Ok(Some(n)),
            Err(e) if matches!(e.kind(), ConnectionRefused | ConnectionReset) => {}
            Err(_) => return Ok(None),
        }
    }
}

fn flatten_messages(pkt: rosc::OscPacket, out: &mut Vec<rosc::OscMessage>) {
    match pkt {
        rosc::OscPacket::Message(m) => out.push(m),
        rosc::OscPacket::Bundle(b) => {
            for p in b.content {
                flatten_messages(p, out);
            }
        }
    }
}

fn get_status(target: SocketAddr) -> Result<Value, String> {
    ask_orchestrator("/bridge/status", vec![], target)
}

/// `add_link`, `remove_link`, `list_links`: one control address of the running
/// orchestrator, asked like `/bridge/status`.
fn link_tool(name: &str, args: &Value, target: SocketAddr) -> Result<Value, String> {
    use rosc::OscType;
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| format!("missing {key}"))
    };
    match name {
        "list_links" => ask_orchestrator("/bridge/link/list", vec![], target),
        "remove_link" => {
            let osc_args = vec![OscType::String(text("from")?), OscType::String(text("to")?)];
            ask_orchestrator("/bridge/link/remove", osc_args, target)
        }
        _ => {
            let mut osc_args = vec![OscType::String(text("from")?), OscType::String(text("to")?)];
            if let Some(map) = args.get("map") {
                let range = |key: &str| -> Result<[f32; 2], String> {
                    let a = map
                        .get(key)
                        .and_then(Value::as_array)
                        .filter(|a| a.len() == 2)
                        .ok_or_else(|| format!("map.{key} must be [lo, hi]"))?;
                    let n = |i: usize| {
                        a[i].as_f64()
                            .map(|x| x as f32)
                            .ok_or_else(|| format!("map.{key} must be numbers"))
                    };
                    Ok([n(0)?, n(1)?])
                };
                let (from, to) = (range("from")?, range("to")?);
                osc_args.extend(from.iter().chain(to.iter()).map(|x| OscType::Float(*x)));
            }
            if args.get("confirm_overwrite").and_then(Value::as_bool) == Some(true) {
                ask_orchestrator("/bridge/link/add", osc_args, target)
            } else {
                add_unconfirmed_link(osc_args, target)
            }
        }
    }
}

/// How long the replies of an orchestrator are waited for, in all.
const REPLY_DELAY: Duration = Duration::from_millis(500);

/// Send one control message to a running orchestrator and give every reply
/// that arrives within `REPLY_DELAY`, or say that none did.
fn ask_orchestrator(
    addr: &str,
    osc_args: Vec<rosc::OscType>,
    target: SocketAddr,
) -> Result<Value, String> {
    Ok(replies_result(target, replies_of(addr, osc_args, target)?))
}

/// `/bridge/link/add` by `/bridge/unconfirmed`: the running orchestrator judges the link.
fn add_unconfirmed_link(osc_args: Vec<rosc::OscType>, target: SocketAddr) -> Result<Value, String> {
    let add = rosc::OscType::String("/bridge/link/add".into());
    let mut replies = replies_of(
        UNCONFIRMED,
        std::iter::once(add).chain(osc_args).collect(),
        target,
    )?;
    let refused = replies
        .iter()
        .any(|r| r["addr"] == "/bridge/fault" && r["args"][0] != UNCONFIRMED);
    let done = crate::runtime::unconfirmed::DONE;
    if !refused && !replies.iter().any(|r| r["addr"] == done) {
        return Err(too_old(target));
    }
    replies.retain(|r| r["addr"] != done);
    let mut result = replies_result(target, replies);
    if refused {
        result["isError"] = json!(true);
    }
    Ok(result)
}

fn replies_of(
    addr: &str,
    osc_args: Vec<rosc::OscType>,
    target: SocketAddr,
) -> Result<Vec<Value>, String> {
    use rosc::{encoder, OscMessage, OscPacket};
    let sock = open_to(target)?;
    let pkt = OscPacket::Message(OscMessage {
        addr: addr.into(),
        args: osc_args,
    });
    let bytes = encoder::encode(&pkt).map_err(|e| format!("osc encode: {e:?}"))?;
    sock.send(&bytes).map_err(|e| e.to_string())?;
    let mut buf = [0u8; 65536];
    let mut replies: Vec<Value> = Vec::new();
    let end = Instant::now() + REPLY_DELAY;
    while let Some(n) = receive_by(&sock, &mut buf, end)? {
        if let Ok((_, pkt)) = rosc::decoder::decode_udp(&buf[..n]) {
            collect_messages(pkt, &mut replies);
        }
    }
    Ok(replies)
}

fn replies_result(target: SocketAddr, replies: Vec<Value>) -> Value {
    let replied = !replies.is_empty();
    let text = if replied {
        serde_json::to_string_pretty(&replies).unwrap_or_default()
    } else {
        format!(
            "No reply from {target} within {} ms. Is osc-bridge running on that port?",
            REPLY_DELAY.as_millis()
        )
    };
    let structured =
        json!({ "target": target.to_string(), "replied": replied, "replies": replies });
    content_structured(&text, structured)
}

fn collect_messages(pkt: rosc::OscPacket, out: &mut Vec<Value>) {
    use rosc::OscPacket;
    match pkt {
        OscPacket::Message(m) => out.push(json!({
            "addr": m.addr,
            "args": m.args.iter().map(osc_to_json).collect::<Vec<_>>(),
        })),
        OscPacket::Bundle(b) => {
            for p in b.content {
                collect_messages(p, out);
            }
        }
    }
}

pub fn json_to_osc(v: &Value) -> rosc::OscType {
    use rosc::OscType;
    match v {
        Value::Bool(b) => OscType::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                if i32::MIN as i64 <= i && i <= i32::MAX as i64 {
                    OscType::Int(i as i32)
                } else {
                    OscType::Long(i)
                }
            } else if let Some(f) = n.as_f64() {
                OscType::Float(f as f32)
            } else {
                OscType::Nil
            }
        }
        Value::String(s) => OscType::String(s.clone()),
        // A typed argument, as the tool describes it: {"int": 64}, {"string": "F0 .."}.
        Value::Object(o) if o.len() == 1 => match o.iter().next() {
            Some((k, v)) if matches!(k.as_str(), "int" | "float" | "string" | "bool") => {
                json_to_osc(v)
            }
            _ => OscType::Nil,
        },
        _ => OscType::Nil,
    }
}

fn osc_to_json(v: &rosc::OscType) -> Value {
    use rosc::OscType;
    match v {
        OscType::Int(i) => json!(i),
        OscType::Long(i) => json!(i),
        OscType::Float(f) => json!(f),
        OscType::Double(d) => json!(d),
        OscType::Bool(b) => json!(b),
        OscType::String(s) => json!(s),
        other => json!(format!("{other:?}")),
    }
}

/// A tool result carrying both a human-readable text block and the
/// machine-readable `structuredContent` its `outputSchema` describes. The
/// text block is the spec-recommended fallback for clients that don't read
/// `structuredContent`.
pub fn content_structured(text: &str, structured: Value) -> Value {
    json!({
        "content": [ { "type": "text", "text": text } ],
        "structuredContent": structured,
    })
}

/// Every `.json` file under `dir` (or `dir` itself when it is one), each folder walked once:
/// the folders of the tree first, then those its links lead to, so that a loop of links ends and
/// a file is told under its own path. Gives the folders that could not be read, each with its
/// cause; one that does not exist is not among them.
fn walk_json<F: FnMut(&Path)>(dir: &Path, f: &mut F) -> Vec<(PathBuf, String)> {
    let is_json = |path: &Path| path.extension().and_then(|s| s.to_str()) == Some("json");
    let mut unread = Vec::new();
    if dir.is_file() {
        if is_json(dir) {
            f(dir);
        }
        return unread;
    }
    let mut folders = vec![dir.to_path_buf()];
    let mut links = VecDeque::new();
    let mut walked = HashSet::new();
    while let Some(folder) = folders.pop().or_else(|| links.pop_front()) {
        if !walked.insert(std::fs::canonicalize(&folder).unwrap_or_else(|_| folder.clone())) {
            continue;
        }
        let listed = std::fs::read_dir(&folder).and_then(|entries| {
            entries
                .map(|entry| entry.and_then(|e| Ok((e.path(), e.file_type()?))))
                .collect::<std::io::Result<Vec<_>>>()
        });
        let mut entries = match listed {
            Ok(entries) => entries,
            Err(e) => {
                if e.kind() != std::io::ErrorKind::NotFound {
                    unread.push((folder, e.to_string()));
                }
                continue;
            }
        };
        // Of two links to one folder, the first by name gives the path.
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        for (path, kind) in entries {
            if kind.is_dir() {
                folders.push(path);
                continue;
            }
            if kind.is_symlink() {
                match std::fs::metadata(&path) {
                    Ok(target) if target.is_dir() => {
                        links.push_back(path);
                        continue;
                    }
                    Err(e)
                        if e.kind() == std::io::ErrorKind::PermissionDenied && !is_json(&path) =>
                    {
                        unread.push((path, e.to_string()));
                        continue;
                    }
                    _ => {}
                }
            }
            if is_json(&path) {
                f(&path);
            }
        }
    }
    unread
}

/// The command that runs `driver` (an id or a file) on these ports, as the shell of the system
/// reads it: POSIX single quotes, or, for `windows`, the double quotes cmd and PowerShell both
/// read. A driver with no character to protect is written bare.
pub fn run_command(driver: &str, out_port: usize, in_port: Option<usize>, windows: bool) -> String {
    let bare = |c: char| c.is_alphanumeric() || "_-./:".contains(c) || (windows && c == '\\');
    let driver = if driver.chars().all(bare) {
        driver.to_string()
    } else if windows {
        format!("\"{driver}\"")
    } else {
        format!("'{}'", driver.replace('\'', r"'\''"))
    };
    let in_port = in_port
        .map(|n| format!(" --in-port {n}"))
        .unwrap_or_default();
    format!("osc-bridge run --device {driver} --out-port {out_port}{in_port}")
}

mod roles;

#[cfg(test)]
mod tests;
