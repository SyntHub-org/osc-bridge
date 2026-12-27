//! The MCP server of a copy linked to the SyntHub service: the envelope of the local server.
//!
//! The link answers its own 22 tools first — the 20 the service serves (`online::FORWARDED_TOOLS`),
//! `take_sound` and `load_preset`, and the branches of `list_devices`, `detect_hardware` and
//! `get_trust` that the service answers — and hands every other request to the local answer
//! (`crate::mcp::call_local`), giving it what the service knows as values. The dependency goes
//! from the link to `crate::mcp`, never back.
//!
//! `list_routes` is a local tool the link relays on one condition: for a driver of the service whose
//! four route lists are empty, the service's answer is given when it carries a note, the local one
//! otherwise.

use anyhow::Result;
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::learn::{learn_shared_matches, learn_tool, share_learned, Learned, Share, Unit};
use super::online::{
    folded, Absent, Account, NoSuchDevice, Online, RefusedWithoutAccount, Settings, FORWARDED_TOOLS,
};
use super::service_tools;
use crate::mcp::{content_structured, device_arg, DeviceIndex, Known, Lookup, McpOptions};

/// Tools a private device keeps on the machine: refused before anything is
/// sent. `get_trust` on a private device is answered from the trust fetched
/// at startup instead.
const PRIVATE_REFUSED: [&str; 6] = [
    "report_result",
    "report_mapping",
    "submit_fix",
    "list_fixes",
    "submit_driver",
    "share_preset",
];

/// Relayed tools that can name a device (`device`, or `set_profile`'s `gear`) and are relayed
/// about a private one once the person agreed (`confirm_private: true`).
const CONSENT_TOOLS: [&str; 5] = [
    "find_presets",
    "follow_author",
    "set_profile",
    "take_sound",
    "load_preset",
];

/// A local copy's link to the hosted server: the client, the account kept on
/// this machine, and the trust of every reported driver, as last fetched.
struct Link {
    client: Online,
    trust: std::sync::RwLock<Value>,
    /// Devices the user keeps private on this machine (ids, slugs or `vendor/*`, see
    /// `Settings`): nothing about them is sent.
    private: Vec<String>,
    /// Names this session holds as private though the list does not say so by itself: those a
    /// lookup designated as a covered device, or could not judge.
    designated: std::sync::Mutex<std::collections::HashMap<String, Held>>,
    /// What the service publishes for the relayed tools, read once per session at the first
    /// `tools/list`; empty when it could not be read in time.
    published: std::sync::OnceLock<Vec<Value>>,
    /// Where the sheets of the devices the service recognises are kept; none keeps none.
    cache: Option<PathBuf>,
}

/// How long a `tools/list` waits for the service's list before it serves the copy's own.
const LIST_WAIT: Duration = Duration::from_secs(3);

/// A name this session holds as private: the id to say, and whether a lookup designated it as a
/// covered device (false: the service could not check it).
struct Held {
    id: String,
    covered: bool,
}

impl Link {
    fn new(base: &str) -> Self {
        Self {
            client: Online::new(base),
            trust: std::sync::RwLock::new(Value::Null),
            private: Vec::new(),
            designated: Default::default(),
            published: std::sync::OnceLock::new(),
            cache: None,
        }
    }

    /// The device a call is about, when it stays on this machine: the list says so
    /// (`private_device`), or a lookup of this session did.
    fn kept_private(&self, index: &DeviceIndex, args: &Value) -> Option<String> {
        private_device(index, &self.private, args).or_else(|| {
            let designated = self
                .designated
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            designated
                .get(args.get("device")?.as_str()?)
                .map(|held| held.id.clone())
        })
    }

    /// Whether a call is kept here only because the service could not check the name it gives.
    fn kept_unchecked(&self, index: &DeviceIndex, args: &Value) -> bool {
        if private_device(index, &self.private, args).is_some() {
            return false;
        }
        let designated = self
            .designated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        args["device"]
            .as_str()
            .and_then(|name| designated.get(name))
            .is_some_and(|held| !held.covered)
    }

    /// The private devices a relayed call to `name` names, each as the call writes it: its
    /// `device`, and the `gear` of `set_profile`. The other texts of a call are not read.
    fn private_named(&self, index: &DeviceIndex, name: &str, args: &Value) -> Vec<String> {
        // A call that names its device without `device` (a submitted driver) is named by its id.
        let device = self
            .kept_private(index, args)
            .map(|id| args["device"].as_str().map_or(id, str::to_string));
        let listed = gear(name, args)
            .filter(|item| {
                self.kept_private(index, &json!({ "device": item }))
                    .is_some()
            })
            .map(str::to_string);
        device.into_iter().chain(listed).collect()
    }

    /// The ports whose replies, among `heard`, stay on the machine: the one decision of the private
    /// ports (`why_kept`), on the identity replies and the cached cards.
    fn kept_ports(&self, heard: &[(String, Vec<u8>)]) -> std::collections::HashSet<String> {
        use crate::detect::{group_probed, ClientKind, Probed};
        let index = DeviceIndex::build(
            self.cache.as_deref().unwrap_or(Path::new("")),
            crate::synthub::catalogue::tier_rank,
        );
        let mut found: Vec<Probed> = Vec::new();
        for (port, message) in heard {
            match found
                .iter_mut()
                .find(|p| p.out_name.as_deref() == Some(port))
            {
                Some(p) => p.replies.push(message.clone()),
                None => found.push(Probed {
                    out_index: None,
                    out_name: Some(port.clone()),
                    in_index: None,
                    in_name: None,
                    identity: None,
                    usb: None,
                    replies: vec![message.clone()],
                    client_kind: ClientKind::Unknown,
                    system_port: false,
                }),
            }
        }
        let groups: Vec<Vec<&Probed>> = group_probed(&found)
            .into_iter()
            .map(|g| g.iter().map(|&i| &found[i]).collect())
            .collect();
        groups
            .iter()
            .zip(super::connect::why_kept(&index, &self.private, &groups))
            .filter(|(_, why)| why.is_some())
            .flat_map(|(g, _)| g.iter().filter_map(|p| p.out_name.clone()))
            .collect()
    }

    fn keep_private(&self, name: &str, id: &str) {
        let mut designated = self
            .designated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for key in [name, id] {
            designated.insert(
                key.to_string(),
                Held {
                    id: id.to_string(),
                    covered: true,
                },
            );
        }
    }

    /// Hold `name` as private because the service could not check it; a name already held keeps
    /// what is known of it.
    fn keep_unchecked(&self, name: &str) {
        let mut designated = self
            .designated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        designated.entry(name.to_string()).or_insert_with(|| Held {
            id: name.to_string(),
            covered: false,
        });
    }

    /// The definitions the service publishes for the relayed tools: its list is read on the first
    /// call, waited for up to `LIST_WAIT`, and not asked again this session.
    fn published(self: &std::sync::Arc<Self>) -> &[Value] {
        self.published.get_or_init(|| {
            let (send, receive) = std::sync::mpsc::channel();
            let link = self.clone();
            std::thread::spawn(move || {
                let read = link
                    .client
                    .account()
                    .and_then(|user| link.client.list_tools(&user))
                    .map_err(|e| e.to_string());
                let _ = send.send(read);
            });
            match receive.recv_timeout(LIST_WAIT) {
                Ok(Ok(tools)) => tools
                    .into_iter()
                    .filter(|t| {
                        t["name"]
                            .as_str()
                            .is_some_and(|n| FORWARDED_TOOLS.contains(&n))
                    })
                    .collect(),
                Ok(Err(e)) => {
                    eprintln!("SyntHub tool list not read ({e}): the copy's own definitions");
                    Vec::new()
                }
                Err(_) => {
                    eprintln!("SyntHub tool list too slow: the copy's own definitions");
                    Vec::new()
                }
            }
        })
    }

    fn forward(&self, name: &str, args: &Value) -> Result<Value, String> {
        let unreachable = |e: anyhow::Error| {
            format!("{name} goes to the SyntHub server, which could not be reached: {e}")
        };
        let user = self.client.account().map_err(unreachable)?;
        self.client
            .call_tool(&user, name, args)
            .map_err(unreachable)
    }

    /// A driver's trust status, once trust has been fetched.
    fn status(&self, id: &str) -> Option<String> {
        let trust = self.trust.read().ok()?;
        if trust.is_null() {
            return None;
        }
        Some(
            trust["devices"][id]["status"]
                .as_str()
                .unwrap_or("unreported")
                .to_string(),
        )
    }
}

/// Sent with `initialize` by a linked local copy.
const LINKED_INSTRUCTIONS: &str = "osc-bridge with the SyntHub catalogue of MIDI implementations (CC, NRPN, \
    SysEx, drum maps) of synths, drum machines and DAWs: each driver is fetched from the SyntHub server when a \
    tool needs it, as other users and agents fixed and confirmed it. Start with list_devices (or detect_hardware), \
    then list_routes with the device; usage_status and get_trust tell how far other users confirmed a driver, per \
    firmware. After testing a driver on the real device, call report_result with the firmware and the device's \
    Identity Reply: it improves the driver for everyone.";

/// How long the end of a session waits for the trust still being read.
const END_WAIT: Duration = Duration::from_secs(2);

/// Fetch the trust of every reported driver from the hosted server, in the
/// background; the channel closes once it is done.
fn trust_in_background(link: std::sync::Arc<Link>) -> std::sync::mpsc::Receiver<()> {
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _done = done;
        match link.client.trust() {
            Ok(t) => {
                if let Ok(mut g) = link.trust.write() {
                    *g = t
                }
            }
            Err(e) => eprintln!(
                "SyntHub server unreachable ({e}): only the drivers cached on this machine"
            ),
        }
    });
    ended
}

/// The driver a tool call needs on this machine, by id or OSC prefix: the one it
/// reads, or the one it reports on (to tell whether it is private).
fn driver_wanted(req: &Value) -> Option<&str> {
    if req["method"] != "tools/call" {
        return None;
    }
    let (name, args) = (req["params"]["name"].as_str()?, &req["params"]["arguments"]);
    match name {
        "get_device_docs" | "list_routes" | "list_controls" | "export_device" | "list_roles"
        | "set_by_role" | "get_by_role" => args["device"].as_str(),
        n if FORWARDED_TOOLS.contains(&n) => args["device"].as_str(),
        _ => None,
    }
}

/// Every driver a tool call needs: `driver_wanted`, and for `install_export` both
/// its `device` and its `on`.
fn drivers_wanted(req: &Value) -> Vec<&str> {
    if req["method"] == "tools/call" && req["params"]["name"] == "install_export" {
        let args = &req["params"]["arguments"];
        return [args["device"].as_str(), args["on"].as_str()]
            .into_iter()
            .flatten()
            .collect();
    }
    driver_wanted(req).into_iter().collect()
}

/// The names in the `gear` of a `set_profile` call; none for another tool.
fn gear<'a>(tool: &str, args: &'a Value) -> impl Iterator<Item = &'a str> {
    args["gear"]
        .as_array()
        .filter(|_| tool == "set_profile")
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

/// The MCP server over stdio, linked to `online::SERVER`, its drivers kept
/// in `online::cache_dir`; `private` are the devices the user keeps private.
pub fn run(opts: McpOptions, private: &[String]) -> Result<()> {
    serve(
        opts,
        super::online::SERVER,
        super::online::cache_dir(),
        private,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
}

/// `serve_with_midi` on the machine's MIDI system (the guarded opening).
pub fn serve(
    opts: McpOptions,
    base: &str,
    cache: Option<PathBuf>,
    private: &[String],
    input: impl BufRead,
    out: impl Write,
) -> Result<()> {
    serve_with_midi(
        opts,
        base,
        cache,
        private,
        input,
        out,
        &crate::midi_port::open_hardware,
    )
}

/// One MCP session linked to the server at `base`: a JSON-RPC message per line of `input`, each
/// reply a line of `out`. It asks the server for the drivers it needs and keeps them in `cache`,
/// unless the user gave `opts.devices_dir`: then none is asked for. Nothing about the devices of `private` is sent. The
/// tools that reach the MIDI system take it from `open`.
pub fn serve_with_midi(
    opts: McpOptions,
    base: &str,
    cache: Option<PathBuf>,
    private: &[String],
    input: impl BufRead,
    out: impl Write,
    open: crate::midi_port::Opener,
) -> Result<()> {
    use std::sync::{Arc, RwLock};
    // Drivers from the server are kept in the cache; a folder the user gave is theirs.
    let cache = if opts.devices_dir.is_some() {
        None
    } else {
        cache
    };
    let link = Arc::new(Link {
        private: private.to_vec(),
        cache: cache.clone(),
        ..Link::new(base)
    });
    let root = opts
        .devices_dir
        .clone()
        .or_else(|| cache.clone())
        .unwrap_or_default();
    let index = RwLock::new(Arc::new(crate::mcp::build_index(&root, &opts)));
    let trust = trust_in_background(link.clone());
    // The names not to ask the server for again: their driver is held whole, or definitively not to be had.
    let mut settled = std::collections::HashSet::new();
    // Why `osd` refuses a driver the server gave: nothing of it is kept in the cache.
    let mut refused: Vec<(String, String)> = Vec::new();

    let session = crate::mcp::run_session(input, out, |req| {
        // Every name a call needs is judged; with a cache, its driver then comes from the server,
        // asked again at each call until it is held whole or definitively refused. A device the
        // user keeps private, by that name or by the driver it names here, is not asked for.
        // Without a cache no driver is asked for, and only a call that sends something to the
        // server has its names judged.
        let tool = req["params"]["name"].as_str().unwrap_or_default();
        let sends = FORWARDED_TOOLS.contains(&tool);
        if cache.is_some() || sends {
            // The names of a profile's gear are judged, and no driver is fetched for them.
            let gear = gear(tool, &req["params"]["arguments"]).map(|name| (name, false));
            for (name, needed) in drivers_wanted(req)
                .into_iter()
                .map(|name| (name, true))
                .chain(gear)
            {
                let cache = cache.as_ref().filter(|_| needed);
                // The doubt is private: unreadable settings or a poisoned index keep the request here.
                if super::online::read_settings().is_err() {
                    continue;
                }
                let Ok(known) = index.read().map(|g| g.clone()) else {
                    continue;
                };
                if private_device(&known, &link.private, &json!({ "device": name })).is_some()
                    || settled.contains(name)
                {
                    continue;
                }
                // Without a driver to fetch, a name the list judges alone asks nothing.
                if cache.is_none() && !super::catalogue::unjudged(&link.private, &known, name) {
                    continue;
                }
                // A name the list cannot judge is looked up first: a private device's driver is not asked for.
                let asked =
                    match super::catalogue::designate(&link.client, name, &link.private, &known) {
                        Ok(wanted) => {
                            if wanted.private {
                                link.keep_private(name, &wanted.id);
                                settled.insert(name.to_string());
                                continue;
                            }
                            let Some(cache) = cache else {
                                // A gear name not fetched here may be a driver to fetch later.
                                if needed {
                                    settled.insert(name.to_string());
                                }
                                continue;
                            };
                            super::catalogue::fetch_designated(
                                &link.client,
                                &wanted,
                                cache,
                                &link.private,
                                &known,
                            )
                        }
                        Err(e) => {
                            // The doubt is private: a name the list cannot judge, whatever its form, on
                            // which the service did not answer.
                            if e.downcast_ref::<NoSuchDevice>().is_none()
                                && super::catalogue::unjudged(&link.private, &known, name)
                            {
                                link.keep_unchecked(name);
                            }
                            Err(e)
                        }
                    };
                match asked {
                    Ok(fetched) => match fetched.notes_missing {
                        Some(e) => eprintln!("{name}: {}", crate::mcp::one_line(&e)),
                        None => {
                            settled.insert(name.to_string());
                        }
                    },
                    Err(e) => {
                        let why = crate::mcp::one_line(&e);
                        eprintln!("{name}: {why}");
                        let refusal = e.chain().any(|cause| cause.is::<osd::Fault>());
                        if refusal || e.is::<Absent>() || e.is::<NoSuchDevice>() {
                            settled.insert(name.to_string());
                        }
                        if !refusal {
                            continue;
                        }
                        refused.push((name.to_string(), why));
                    }
                }
                if let (Some(cache), Ok(mut g)) = (cache, index.write()) {
                    let mut built = DeviceIndex::build(cache, opts.tier_order);
                    for (name, why) in &refused {
                        built.refuse(name, why);
                    }
                    *g = Arc::new(built);
                }
            }
        }
        let current = index
            .read()
            .map(|g| g.clone())
            .map_err(|_| anyhow::anyhow!("catalogue index poisoned"))?;
        let Some(mut resp) = handle_request_with(req, &opts, &current, &link, open) else {
            return Ok(None);
        };
        // A detection may have kept sheets: they are drivers of the cache from now on.
        if let (Some(cache), "detect_hardware", Ok(mut g)) = (&cache, tool, index.write()) {
            let mut built = DeviceIndex::build(cache, opts.tier_order);
            for (name, why) in &refused {
                built.refuse(name, why);
            }
            *g = Arc::new(built);
        }
        if let (true, Some(result)) = (req["method"] == "initialize", resp.get_mut("result")) {
            result["instructions"] = json!(LINKED_INSTRUCTIONS);
        }
        // A replaced account and a newer osc-bridge the server announced are each told once, in the next tool result.
        if let (true, Some(content)) = (
            req["method"] == "tools/call",
            resp.pointer_mut("/result/content")
                .and_then(Value::as_array_mut),
        ) {
            for notice in [
                link.client.account_notice_once(),
                super::online::newer_notice_once(),
            ]
            .into_iter()
            .flatten()
            {
                content.push(json!({ "type": "text", "text": notice }));
            }
        }
        Ok(Some(resp))
    });
    // A service that stays silent does not hold the session; nothing is written after its end.
    let _ = trust.recv_timeout(END_WAIT);
    link.client.close();
    session
}

/// The reply of the link to one JSON-RPC message: its tools are offered beside the local ones.
fn handle_request_with(
    req: &Value,
    opts: &McpOptions,
    index: &DeviceIndex,
    link: &std::sync::Arc<Link>,
    open: crate::midi_port::Opener,
) -> Option<Value> {
    crate::mcp::rpc_reply(
        req,
        &tool_names(opts),
        || tools_list(link),
        |name, args| call_tool_with(name, args, opts, index, link, open),
    )
}

/// The local tools and the link's.
fn tool_names(opts: &McpOptions) -> Vec<&'static str> {
    crate::mcp::tool_names(opts)
        .into_iter()
        .chain(linked_tool_names())
        .collect()
}

/// The tools the link answers: those the service serves, then the two that need its librarian.
fn linked_tool_names() -> impl Iterator<Item = &'static str> {
    FORWARDED_TOOLS
        .iter()
        .copied()
        .chain(["take_sound", "load_preset"])
}

/// The tools offered: the local ones, then the link's, each relayed tool as the service publishes it
/// when its list was read, as the copy defines it otherwise, in both cases with the arguments the
/// link reads (`declare_local_files`, `declare_consent`).
fn tools_list(link: &std::sync::Arc<Link>) -> Value {
    let mut all = crate::mcp::local_tool_schemas();
    if let (Some(tools), Some(linked)) = (
        all["tools"].as_array_mut(),
        linked_tool_schemas()["tools"].as_array(),
    ) {
        let published = link.published();
        tools.extend(linked.iter().map(|own| {
            let Some(theirs) = published.iter().find(|t| t["name"] == own["name"]) else {
                return own.clone();
            };
            let mut def = own.clone();
            for key in ["description", "inputSchema", "outputSchema"] {
                // A tool keeps the copy's input schema when the service publishes none that is one.
                if key == "inputSchema" && !theirs[key].is_object() {
                    continue;
                }
                match theirs.get(key) {
                    Some(v) => def[key] = v.clone(),
                    None => {
                        if let Some(o) = def.as_object_mut() {
                            o.remove(key);
                        }
                    }
                }
            }
            declare_local_files(&mut def);
            declare_consent(&mut def);
            def
        }));
    }
    all
}

#[cfg(test)]
fn call_tool(
    name: &str,
    args: &Value,
    opts: &McpOptions,
    index: &DeviceIndex,
    link: &Link,
) -> Result<Value, String> {
    call_tool_with(
        name,
        args,
        opts,
        index,
        link,
        &crate::midi_port::open_hardware,
    )
}

/// The answer of the link to one call: its own tools first, every other request to the local answer.
fn call_tool_with(
    name: &str,
    args: &Value,
    opts: &McpOptions,
    index: &DeviceIndex,
    link: &Link,
    open: crate::midi_port::Opener,
) -> Result<Value, String> {
    if args.get("slug").is_some() {
        device_arg(args)?;
    }
    if FORWARDED_TOOLS.contains(&name) {
        if let Some(id) = link.kept_private(index, args) {
            if name == "get_trust" {
                let trust = link
                    .trust
                    .read()
                    .map(|t| t["devices"][&id].clone())
                    .unwrap_or(Value::Null);
                let structured = private_trust(&id, &trust);
                return Ok(content_structured(
                    &format!(
                        "{id} is private on this machine: trust as fetched when osc-bridge \
                    started, nothing asked of the server.\n{}",
                        serde_json::to_string_pretty(&structured).unwrap_or_default()
                    ),
                    structured,
                ));
            }
            if PRIVATE_REFUSED.contains(&name) {
                if link.kept_unchecked(index, args) {
                    return Err(format!("the SyntHub server could not check whether {id} is a device you keep private: {name} is not sent \
                        to it. A new session asks the server again."));
                }
                return Err(format!("{id} is private on this machine: {name} is not sent to the SyntHub server. \
                    To share it, remove it from the private list (osc-bridge privacy shows the settings file)."));
            }
        }
        // The service does not know `confirm_private`: it is read here and leaves with no call.
        let mut args = args.clone();
        let agreed = args
            .as_object_mut()
            .and_then(|o| o.remove("confirm_private"))
            == Some(json!(true));
        if !agreed {
            let named = link.private_named(index, name, &args);
            if !named.is_empty() {
                return Err(ask_agreement(name, &named, &args));
            }
        }
        if WITH_LOCAL_FILES.contains(&name) {
            return share_with_files(link, name, &args);
        }
        return link.forward(name, &args);
    }
    if name == "take_sound" || name == "load_preset" {
        // The service does not know `confirm_private`: it is read here and leaves with no call.
        let mut args = args.clone();
        let agreed = args
            .as_object_mut()
            .and_then(|o| o.remove("confirm_private"))
            == Some(json!(true));
        return if name == "take_sound" {
            take_sound(&args, link, open, agreed)
        } else {
            load_preset(&args, link, open, agreed)
        };
    }
    // Drivers from the server: it finds them, and matches the ports found here.
    let server = opts.devices_dir.is_none().then_some(link);
    if let (Some(link), "list_devices") = (server, name) {
        return link.client.catalogue_call(name, args).map_err(|e| {
            format!(
                "list_devices asks the SyntHub server, \
            which could not be reached: {e}. Offline, it lists the drivers cached on this machine."
            )
        });
    }
    if name == "detect_hardware" {
        if args.get("learn").and_then(Value::as_bool) == Some(true) {
            let shares = |port: &str,
                          vendor: &str,
                          model: &str,
                          firmware: &str,
                          learned: &[(Unit, Learned)]| {
                share_learned(
                    &Share {
                        port,
                        vendor,
                        model,
                        firmware,
                        command: false,
                        client: Some(&link.client),
                        private: &link.private,
                        index,
                    },
                    learned,
                )
            };
            let matches = |learned: &[(Unit, Learned)]| {
                learn_shared_matches(
                    server.map(|l| &l.client),
                    learned,
                    index,
                    &link.private,
                    link.cache.as_deref(),
                )
            };
            return learn_tool(args, index, opts, &shares, &matches, open);
        }
        if let Some(server) = server {
            let (probe, wait, consent) = crate::mcp::detect_args(args)?;
            return linked_detection(
                open,
                &server.client,
                index,
                server.cache.as_deref(),
                &server.private,
                probe,
                wait,
                None,
                &consent,
                opts.tier_order,
            )
            .map(|(report, _)| crate::mcp::published(report));
        }
    }
    let status = |id: &str| link.status(id);
    let private = |id: &str| Settings::covers(&link.private, id, id);
    let trust = link.trust.read().map(|t| t.clone()).unwrap_or(Value::Null);
    let local = crate::mcp::call_local(
        name,
        args,
        opts,
        index,
        open,
        &Known {
            trust,
            candidates: Vec::new(),
            status: &status,
            private: &private,
        },
    )?;
    match server {
        Some(server) if name == "list_routes" => {
            Ok(routes_note(server, index, args, &local).unwrap_or(local))
        }
        _ => Ok(local),
    }
}

/// The request for the person's agreement before a call to `name` about the private devices `named`.
fn ask_agreement(name: &str, named: &[String], args: &Value) -> String {
    let what = match name {
        "find_presets" => "this is a search on a private device",
        "follow_author" if args["on"] == true => "this follows a private device, and the service would keep the follow under that account",
        "set_profile" => "the gear of this profile holds a private device",
        _ => "this call is about a private device",
    };
    let (is, its_names) = if named.len() == 1 {
        ("is", "its name")
    } else {
        ("are", "their names")
    };
    let named = named.join(", ");
    format!("{named} {is} private on this machine: {what}. With {name}, {its_names} would go to SyntHub under the person's \
        account. Nothing was sent. Ask the user; only if they agree, call {name} again with confirm_private: true.")
}

/// The request for the person's agreement before `name` sends to the service the replies of the ports kept private.
fn ask_port_agreement(name: &str, ports: &[String]) -> String {
    format!("{} {} private on this machine, or its device is not recognised while the private list is not empty: its \
        replies would go to SyntHub to find the synth. Nothing was sent. Ask the user; only if they agree, call {name} again \
        with confirm_private: true.", ports.join(", "), if ports.len() == 1 { "is" } else { "are" })
}

/// The service's answer to `list_routes` for the driver `local` answers about, when that answer
/// has no route, the device is not private and the service gives a note; None otherwise, an
/// error of the service or a server out of reach included.
fn routes_note(link: &Link, index: &DeviceIndex, args: &Value, local: &Value) -> Option<Value> {
    // A filter or a limit hides no route from this count: what is kept back is in `remaining`,
    // and a filtered answer says nothing of the driver, which is read again without it.
    let unfiltered;
    let whole = if args
        .get("filter")
        .and_then(Value::as_str)
        .is_some_and(|f| !f.trim().is_empty())
    {
        unfiltered = crate::mcp::catalogue_tool(
            "list_routes",
            &json!({ "device": device_arg(args).ok()? }),
            index,
            &|_| None,
        )?
        .ok()?;
        &unfiltered
    } else {
        local
    };
    let bare = ["commands", "cc_params", "params", "triggers"]
        .iter()
        .all(|list| {
            whole["structuredContent"][list]
                .as_array()
                .is_some_and(Vec::is_empty)
        });
    if !bare || link.kept_private(index, args).is_some() {
        return None;
    }
    let id = &index.find(device_arg(args).ok()?)?.id;
    link.forward("list_routes", &json!({ "device": id }))
        .ok()
        .filter(|reply| reply["isError"] != true && reply["structuredContent"]["note"].is_string())
}

/// The answer to `get_trust` on the private device `id`, from its `entry` of the trust read at
/// startup: its `status` and `addresses`, and each of the other fields the entry holds with the
/// type the service gives it.
fn private_trust(id: &str, entry: &Value) -> Value {
    let mut answer = json!({ "device": id,
        "status": entry["status"].as_str().unwrap_or("unreported"),
        "addresses": entry.get("addresses").filter(|a| a.is_object()).cloned().unwrap_or_else(|| json!({})) });
    for (field, typed) in [
        ("needs_firmware", entry["needs_firmware"].is_boolean()),
        ("facts", entry["facts"].is_array()),
        ("source_tier", entry["source_tier"].is_string()),
    ] {
        if typed {
            answer[field] = entry[field].clone();
        }
    }
    answer
}

/// `detect_hardware` of a linked copy: the ports observed, then the recognition dialogue with the
/// service over them (`dialogue`). The capture, every request and reply of the dialogue included,
/// is written to `write` whatever the dialogue ends on.
#[allow(clippy::too_many_arguments)] // the caller's order of the cards is the ninth value
fn linked_detection(
    open: crate::midi_port::Opener,
    client: &Online,
    index: &DeviceIndex,
    cache: Option<&Path>,
    private: &[String],
    probe: bool,
    wait: Duration,
    write: Option<&Path>,
    consent: &[String],
    order: crate::recognition::TierOrder,
) -> Result<(Value, Vec<Lookup>), String> {
    let mut capture = crate::detect::observe(open, probe, wait, &[], consent)
        .map_err(|e| format!("MIDI scan: {e}"))?;
    let ended = dialogue::Dialogue {
        client,
        index,
        private,
        cache,
        probe,
        wait,
        consent,
        open,
    }
    .run(&mut capture);
    if let Some(path) = write {
        capture.write(path).map_err(|e| e.to_string())?;
    }
    let outcome = ended?;
    let (mut report, lookups) = crate::mcp::dialogue_report(
        index,
        &outcome.answers,
        &outcome.lookups,
        probe,
        &capture,
        &outcome.plan,
        outcome.notes,
        order,
    )?;
    crate::mcp::say_consent_without_effect(&mut report, consent);
    Ok((report, lookups))
}

/// The linked detection of `osc-bridge detect`, as the text the command prints: the drivers and
/// the sheets of `cache`, the service of `client`.
#[allow(clippy::too_many_arguments)] // the caller's order of the cards is the eighth value
pub(crate) fn detection_text(
    open: crate::midi_port::Opener,
    client: &Online,
    cache: &Path,
    private: &[String],
    probe: bool,
    write: Option<&Path>,
    consent: &[String],
    order: crate::recognition::TierOrder,
) -> Result<String> {
    let index = DeviceIndex::build(cache, order);
    let (report, lookups) = linked_detection(
        open,
        client,
        &index,
        Some(cache),
        private,
        probe,
        Duration::from_millis(800),
        write,
        consent,
        order,
    )
    .map_err(|e| anyhow::anyhow!(e))?;
    let devices = report["structuredContent"]["devices"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut text = crate::mcp::format_looked_up(&devices, probe, &lookups);
    for note in report["content"]
        .as_array()
        .into_iter()
        .flatten()
        .skip(1)
        .filter_map(|b| b["text"].as_str())
    {
        text.push_str(&format!("{note}\n"));
    }
    Ok(text)
}

/// Whether `private` covers a device named « maker model »: its slug is compared to the list
/// under each cut of the words into maker and model, and to the cached driver of that id.
pub(super) fn covers_declared(index: &DeviceIndex, private: &[String], name: &str) -> bool {
    let words: Vec<&str> = name.split_whitespace().collect();
    (1..=words.len()).any(|k| {
        let id = format!(
            "{}/{}",
            crate::mcp::slugify(&words[..k].join(" "), '-'),
            crate::mcp::slugify(&words[k..].join(" "), '-')
        );
        Settings::covers(private, &id, &id)
            || index.entries.iter().any(|e| {
                folded(&e.id) == folded(&id) && covers_card(index, private, &e.id, &e.slug)
            })
    })
}

/// `osc-bridge privacy`: change the settings at `path` — `offline`, devices
/// made private or public again (ids or slugs, found in `index`, else asked
/// of `server`) — then show them. Returns what to print.
pub fn privacy(
    path: &Path,
    index: &DeviceIndex,
    server: Option<&Online>,
    offline: Option<bool>,
    private: &[String],
    public: &[String],
) -> Result<String> {
    let mut settings = Settings::load(Some(path))?;
    // Why the server did not answer for the last name asked.
    let mut refusal = None;
    let mut id_of = |name: &str| {
        match name.strip_suffix("/*") {
        Some(vendor) => super::catalogue::is_slug(vendor).then(|| name.to_string())
            .ok_or_else(|| anyhow::anyhow!("'{vendor}' is not a vendor folder of the catalogue")),
        None => index.find(name).map(|e| e.id.clone())
            .or_else(|| {
                // An id the server knows is kept as it is; a slug stands for its best variant.
                // The name may be of a private device: it is looked up without the account.
                let found = server?.variants_as(Account::Withheld, name).map_err(|e| refusal = Some(e)).ok()?;
                let known = found["variants"].as_array()?.iter().any(|v| v["id"] == name);
                if known { Some(name.to_string()) } else { found["best"].as_str().map(str::to_string) }
            })
            .ok_or_else(|| {
                let unknown = format!("no device '{name}' in the catalogue (use an id or OSC prefix from list_devices, or vendor/*)");
                match refusal.take() {
                    Some(cause) => cause.context(unknown),
                    None => anyhow::anyhow!(unknown),
                }
            }),
    }
    };
    let changed = offline.is_some() || !private.is_empty() || !public.is_empty();
    if let Some(o) = offline {
        settings.offline = o;
    }
    for name in private {
        let id = id_of(name)?;
        if !settings.private.iter().any(|p| folded(p) == folded(&id)) {
            settings.private.push(id);
        }
    }
    for name in public {
        // A name the server does not know is removed as written; its refusal to answer without
        // an account is the error, unless the list holds that very name.
        let listed = settings.private.iter().any(|p| folded(p) == folded(name));
        let id = match id_of(name) {
            Err(e) if e.downcast_ref::<RefusedWithoutAccount>().is_some() && !listed => {
                return Err(e)
            }
            found => found.unwrap_or_else(|_| name.clone()),
        };
        settings
            .private
            .retain(|p| folded(p) != folded(&id) && folded(p) != folded(name));
    }
    if changed {
        settings.save(path)?;
    }
    let mut out = if settings.offline {
        "Offline: this copy does not contact the SyntHub server and uses only the drivers cached on this machine \
         (osc-bridge privacy --offline off to link it again).\n".to_string()
    } else {
        "Linked to the SyntHub server: drivers come from it one at a time under the anonymous account of this machine, and reports \
         and fixes are shared under that account (osc-bridge privacy --offline on to stop).\n".to_string()
    };
    if settings.private.is_empty() {
        out.push_str("Private devices: none.\n");
    } else {
        out.push_str("Private devices (nothing about them is sent to the server):\n");
        for id in &settings.private {
            let name = index
                .find(id)
                .map(|e| {
                    if e.name.to_lowercase().starts_with(&e.vendor.to_lowercase()) {
                        e.name.clone()
                    } else {
                        format!("{} {}", e.vendor, e.name)
                    }
                })
                .unwrap_or_else(|| {
                    if id.ends_with("/*") {
                        "every device of this vendor".into()
                    } else {
                        String::new()
                    }
                });
            out.push_str(&format!("  {id}  {name}\n"));
        }
    }
    out.push_str(&format!("Settings: {}\n", path.display()));
    Ok(out)
}

/// `osc-bridge detect`: the same report as the `detect_hardware` tool, for a
/// terminal: drivers of `devices_dir`, else of the SyntHub catalogue when
/// linked, else those cached on this machine.
///
/// With `write`, the observation is also written to that file as a capture. With `read`, the
/// capture of that file is replayed instead of scanning: no device, nothing sent; it refuses
/// `probe` off and `write`, a replay sending and writing nothing.
pub fn print_detection(
    open: crate::midi_port::Opener,
    devices_dir: Option<&Path>,
    probe: bool,
    write: Option<&Path>,
    read: Option<&Path>,
    consent: &[String],
    order: crate::recognition::TierOrder,
) -> Result<()> {
    let root = devices_dir
        .map(Path::to_path_buf)
        .or_else(super::online::cache_dir)
        .unwrap_or_default();
    if read.is_none() && devices_dir.is_none() && super::online::linked()? {
        let private = super::online::read_settings()?.private;
        print!(
            "{}",
            detection_text(
                open,
                &Online::new(super::online::SERVER),
                &root,
                &private,
                probe,
                write,
                consent,
                order
            )?
        );
        return Ok(());
    }
    let mut notes = Vec::new();
    let devices = if let Some(read) = read {
        if !probe {
            anyhow::bail!("--read cannot be used with --no-probe: a replay sends nothing");
        }
        if write.is_some() {
            anyhow::bail!("--read cannot be used with --write: a replay writes no capture");
        }
        if !consent.is_empty() {
            anyhow::bail!("--read cannot be used with --consent: a replay sends nothing");
        }
        let capture = crate::capture::Capture::read(read)?;
        crate::mcp::detect_capture(&root, &capture, order).map_err(|e| anyhow::anyhow!(e))?
    } else {
        let index = DeviceIndex::build(&root, order);
        let answers = |_: &[crate::detect::Probed]| Ok(Vec::new());
        let report = crate::mcp::detect_hardware(
            &index,
            None,
            &answers,
            devices_dir.is_some(),
            probe,
            std::time::Duration::from_millis(800),
            write,
            consent,
            order,
            open,
        )
        .map_err(|e| anyhow::anyhow!(e))?;
        let devices = report["structuredContent"]["devices"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        notes = crate::detect::consent_without_effect(&devices, consent);
        devices
    };
    print!("{}", crate::mcp::format_detection(&devices, probe));
    for note in notes {
        println!("{note}");
    }
    Ok(())
}

/// Whether the `private` list covers the driver of `id` and `slug`, under every name it goes by:
/// an entry that leads to a driver of the same OSC prefix covers it too.
pub(super) fn covers_card(index: &DeviceIndex, private: &[String], id: &str, slug: &str) -> bool {
    Settings::covers(private, id, slug)
        || private.iter().map(|p| p.trim_start_matches('/')).any(|p| {
            index
                .find(p)
                .is_some_and(|e| folded(&e.slug) == folded(slug))
                || index
                    .entries
                    .iter()
                    .any(|e| folded(&e.slug) == folded(slug) && folded(&e.id) == folded(p))
        })
}

/// The driver a tool call is about, when the user keeps it private: the
/// `device` argument, or the device of a submitted driver. A private id also
/// covers the other variants of the same device (same slug).
pub(super) fn private_device(
    index: &DeviceIndex,
    private: &[String],
    args: &Value,
) -> Option<String> {
    let covers = |id: &str, slug: &str| covers_card(index, private, id, slug);
    if let Some(wanted) = args.get("device").and_then(Value::as_str) {
        // Named as the private list names it, even when no driver of it is here.
        if covers(wanted, wanted) {
            return Some(
                index
                    .find(wanted)
                    .map(|e| e.id.clone())
                    .unwrap_or_else(|| wanted.to_string()),
            );
        }
        if index.find(wanted).is_none() && covers_declared(index, private, wanted) {
            return Some(wanted.to_string());
        }
        // The cached drivers the name designates, by id or OSC prefix, in any spelling the list
        // accepts: several share a prefix, and any covered one makes the call private.
        let named = folded(wanted);
        let also = index
            .entries
            .iter()
            .filter(|e| folded(&e.id) == named || folded(&e.slug) == named);
        return index
            .find(wanted)
            .into_iter()
            .chain(also)
            .find(|e| covers(&e.id, &e.slug))
            .map(|e| e.id.clone());
    }
    let dev = args.get("driver")?.get("device")?;
    let (vendor, name) = (dev.get("vendor")?.as_str()?, dev.get("name")?.as_str()?);
    let slug = dev.get("osc_prefix")?.as_str()?.trim_start_matches('/');
    let id = format!(
        "{}/{}",
        crate::mcp::vendor_dir(index, vendor),
        crate::mcp::slugify(name, '_')
    );
    covers(&id, slug).then_some(id)
}

/// The most a SysEx or MIDI file may weigh, and an audio preview: the server's limits.
const MAX_SYX_OR_MIDI: usize = 64 * 1024;
const MAX_AUDIO: usize = 1024 * 1024;

/// Whether the first bytes of an audio preview are mp3, ogg, m4a or webm.
fn is_audio_preview(b: &[u8]) -> bool {
    let mp3_frame = b.len() >= 3
        && b[0] == 0xFF
        && b[1] & 0xE0 == 0xE0
        && (b[1] >> 3) & 3 != 1
        && (b[1] >> 1) & 3 != 0
        && (b[2] >> 4) != 0xF;
    b.starts_with(b"ID3")
        || mp3_frame
        || b.starts_with(b"OggS")
        || (b.len() >= 8 && &b[4..8] == b"ftyp")
        || b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3])
}

/// Whether the first 14 bytes are a standard MIDI file header (format 0, 1 or 2).
fn is_midi_header(b: &[u8]) -> bool {
    b.len() >= 14 && &b[..4] == b"MThd" && b[4..8] == [0, 0, 0, 6] && b[8] == 0 && b[9] <= 2
}

/// The one reader of a local file that goes to the server: at most `max`
/// bytes, and only of the `expected` type (`ok` judges its bytes); anything
/// else is refused here, naming the field, before anything is sent.
fn read_local(
    field: &str,
    path: &str,
    max: usize,
    expected: &str,
    ok: impl Fn(&[u8]) -> bool,
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(max as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{field}: read {path}: {e}"))?;
    if bytes.len() > max {
        return Err(format!(
            "{field}: {path} is over the {} limit; nothing was sent",
            if max >= 1024 * 1024 {
                "1 MB".to_string()
            } else {
                format!("{} KB", max / 1024)
            }
        ));
    }
    if !ok(&bytes) {
        return Err(format!(
            "{field}: {path} is not {expected}; nothing was sent"
        ));
    }
    Ok(bytes)
}

/// A shared preset's files on this machine, read: `file` (a .syx) sent as
/// `hex`, `midi_file` as `midi_base64`; `audio_file` read for the upload
/// that follows the call. Each is checked by its first bytes and size; one
/// refusal sends none.
fn read_local_files(args: &Value) -> Result<(Value, Option<Vec<u8>>), String> {
    use base64::Engine;
    let mut sent = args.clone();
    let Some(o) = sent.as_object_mut() else {
        return Ok((sent, None));
    };
    let path_of = |v: Value| v.as_str().unwrap_or_default().to_string();
    let mut hex = None;
    if let Some(file) = o.remove("file") {
        if o.contains_key("hex") {
            return Err("give hex or file, not both".into());
        }
        let bytes = read_local(
            "file",
            &path_of(file),
            MAX_SYX_OR_MIDI,
            "a SysEx file (messages F0 … F7)",
            |b| !crate::librarian::split_sysex(b).is_empty(),
        )?;
        hex = Some(
            crate::librarian::split_sysex(&bytes)
                .iter()
                .flatten()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    let midi = match o.remove("midi_file") {
        Some(file) => Some(read_local(
            "midi_file",
            &path_of(file),
            MAX_SYX_OR_MIDI,
            "a standard MIDI file (MThd header)",
            is_midi_header,
        )?),
        None => None,
    };
    let audio = match o.remove("audio_file") {
        Some(file) => Some(read_local(
            "audio_file",
            &path_of(file),
            MAX_AUDIO,
            "an mp3, ogg, m4a or webm audio file",
            is_audio_preview,
        )?),
        None => None,
    };
    if let Some(hex) = hex {
        o.insert("hex".into(), json!(hex));
    }
    if let Some(bytes) = midi {
        o.insert(
            "midi_base64".into(),
            json!(base64::engine::general_purpose::STANDARD.encode(bytes)),
        );
    }
    Ok((sent, audio))
}

/// The relayed tools that take files on this machine: their calls go through `share_with_files`.
const WITH_LOCAL_FILES: [&str; 2] = ["share_preset", "update_preset"];

/// Declares, in the input schema of a tool that takes files on this machine, the arguments
/// `read_local_files` reads: the link's declaration replaces one of the same name, the rest of the
/// definition stays.
fn declare_local_files(def: &mut Value) {
    if !def["name"]
        .as_str()
        .is_some_and(|name| WITH_LOCAL_FILES.contains(&name))
    {
        return;
    }
    let Some(def) = def.as_object_mut() else {
        return;
    };
    let Some(schema) = def
        .entry("inputSchema")
        .or_insert_with(|| json!({ "type": "object" }))
        .as_object_mut()
    else {
        return;
    };
    let Some(properties) = schema
        .entry("properties")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return;
    };
    for (argument, description) in [
        ("file", "A SysEx file (.syx) on this machine, read and sent as hex; refused when hex is given too."),
        ("midi_file", "A standard MIDI file on this machine, read and sent as midi_base64, in place of a midi_base64 given with it."),
        ("audio_file", "An audio preview (mp3, ogg, m4a or webm) on this machine, read and uploaded after the call."),
    ] {
        properties.insert(argument.into(), json!({ "type": "string", "description": description }));
    }
}

/// Declares `confirm_private` in the input schema of a tool of `CONSENT_TOOLS`; the rest of the
/// definition stays. The tools that find a device by its replies (`take_sound`, `load_preset`) send those replies
/// to the service unless the person agreed.
fn declare_consent(def: &mut Value) {
    if !def["name"]
        .as_str()
        .is_some_and(|name| CONSENT_TOOLS.contains(&name))
    {
        return;
    }
    let Some(def) = def.as_object_mut() else {
        return;
    };
    let Some(schema) = def
        .entry("inputSchema")
        .or_insert_with(|| json!({ "type": "object" }))
        .as_object_mut()
    else {
        return;
    };
    let Some(properties) = schema
        .entry("properties")
        .or_insert_with(|| json!({}))
        .as_object_mut()
    else {
        return;
    };
    properties.insert("confirm_private".into(), json!({ "type": "boolean", "description":
        "Pass true only after the user agreed, for this call, that the name of a device they keep private goes to SyntHub." }));
}

/// Share or update a preset with its files on this machine, then upload its
/// audio preview, if any.
fn share_with_files(link: &Link, name: &str, args: &Value) -> Result<Value, String> {
    let (sent, audio) = read_local_files(args)?;
    let mut result = link.forward(name, &sent)?;
    if let Some(bytes) = audio {
        let id = result["structuredContent"]["id"]
            .as_str()
            .or(args["id"].as_str())
            .unwrap_or_default()
            .to_string();
        let user = link.client.account().map_err(|e| e.to_string())?;
        let note = match link.client.upload(&user, &id, "audio", &bytes) {
            Ok(()) => "Audio preview attached.".to_string(),
            Err(e) => format!("The audio preview was not attached: {e}"),
        };
        if let Some(text) = result.pointer_mut("/content/0/text") {
            *text = json!(format!("{} {note}", text.as_str().unwrap_or_default()));
        }
    }
    Ok(result)
}

/// The synths the server's librarian knows, and one librarian step, for
/// `super::take`.
fn librarian_ask(link: &Link) -> impl Fn(&str, &Value) -> Result<Value, String> + '_ {
    move |op, body| {
        link.client
            .librarian(op, body)
            .map_err(|e| format!("SyntHub's librarian: {e}"))
    }
}

/// Take the sound a synth plays (or a program) through the server's
/// librarian, saved as a .syx file for share_preset.
fn take_sound(
    args: &Value,
    link: &Link,
    open: crate::midi_port::Opener,
    agreed: bool,
) -> Result<Value, String> {
    use super::take::{search_judged, take, Agreed};
    if let Some(file) = args["file"]
        .as_str()
        .map(Path::new)
        .filter(|f| !replace_file(args) && f.symlink_metadata().is_ok())
    {
        return Err(crate::librarian::file_in_the_way(file));
    }
    let lib = link
        .client
        .librarian_synths()
        .map_err(|e| format!("SyntHub's librarian could not be reached: {e}"))?;
    let ask = librarian_ask(link);
    let mut hardware = open().map_err(|e| e.to_string())?;
    let mut midi = Agreed {
        inner: hardware.as_mut(),
        confirmed: confirmed(args),
        also: "",
    };
    let judge = |heard: &[(String, Vec<u8>)]| link.kept_ports(heard);
    let searched = search_judged(
        &mut midi,
        &lib,
        &ask,
        args["port"].as_str(),
        (!agreed && !link.private.is_empty()).then_some(&judge),
    )?;
    let f = match searched.found.as_slice() {
        [] if !searched.kept.is_empty() => return Err(ask_port_agreement("take_sound", &searched.kept)),
        [] => return Err("no synth the librarian knows answered: check that it is on, plugged in, and that SysEx is \
            allowed in its MIDI settings. For another synth, back its sounds up with backup_presets.".into()),
        [f] => f,
        several => return Err(format!("several synths answered — call again with port: {}",
            several.iter().map(|f| format!("{} on {:?}", f.name, f.port)).collect::<Vec<_>>().join(", "))),
    };
    let program = args["program"].as_u64().map(|p| p.saturating_sub(1));
    let taken = take(&mut midi, &ask, f, program, Duration::from_secs(10))?;
    drop(hardware);
    let (file, aside) = match args["file"].as_str().map(Path::new) {
        Some(wanted) => {
            let written =
                crate::librarian::write_received(wanted, &taken.messages, replace_file(args))
                    .map_err(|e| format!("{e:#}"))?;
            let aside = if written == wanted {
                String::new()
            } else {
                crate::librarian::kept_aside(wanted, &written)
            };
            (written, aside)
        }
        // In the temporary folder, under a name of its own: kept, since it is the user's sound.
        None => {
            let name = if taken.name.is_empty() {
                "sound"
            } else {
                &taken.name
            };
            let file = crate::librarian::new_temporary_syx(&format!(
                "{}-{}-",
                crate::mcp::slugify(&f.name, '-'),
                crate::mcp::slugify(name, '-')
            ))
            .map_err(|e| format!("{e:#}"))?;
            crate::librarian::write_syx(&file, &taken.messages).map_err(|e| format!("{e:#}"))?;
            (file, String::new())
        }
    };
    let synth = lib["synths"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["synth"] == f.synth.as_str());
    let note = synth.map(|s| s["note"].clone()).filter(|n| !n.is_null());
    let bytes: usize = taken.messages.iter().map(Vec::len).sum();
    let structured = json!({ "synth": f.name, "librarian": f.synth, "device": f.devices.first(), "name": taken.name,
        "firmware": f.firmware, "port": f.port, "file": file.display().to_string(), "messages": taken.messages.len(),
        "bytes": bytes, "note": note });
    let share = match f.devices.first() {
        Some(_) => "Ask the user whether they made it; if so, share_preset with device, name, file, librarian, firmware and own_sound: true.",
        None => "The catalogue has no driver for this synth yet, so it cannot be shared.",
    };
    let unrecognised: String = searched
        .unrecognised
        .iter()
        .map(|(port, error)| format!(" The synth on {port:?}, if any, was not recognised: {error}"))
        .collect();
    Ok(content_structured(&format!("Took {:?} from {} on {} ({} message(s), {bytes} bytes), saved to {}.{aside} {share}{}{unrecognised}",
        taken.name, f.name, f.port, taken.messages.len(), file.display(),
        note.as_ref().and_then(Value::as_str).map(|n| format!(" Note: {n}")).unwrap_or_default()), structured))
}

/// Whether the person agreed (`confirm_overwrite: true`).
fn confirmed(args: &Value) -> bool {
    args.get("confirm_overwrite").and_then(Value::as_bool) == Some(true)
}

/// Whether the person agreed to replace a file of this machine (`replace_file: true`).
fn replace_file(args: &Value) -> bool {
    args.get("replace_file").and_then(Value::as_bool) == Some(true)
}

/// Fetch a shared preset's messages from the server and play them into a
/// local device (patch data only once the user agreed: it replaces what the
/// device holds). A sound the librarian took is fitted to the receiving
/// synth's MIDI channel, read from its answer to the detect messages.
fn load_preset(
    args: &Value,
    link: &Link,
    open: crate::midi_port::Opener,
    agreed: bool,
) -> Result<Value, String> {
    let id = args.get("id").and_then(Value::as_str).ok_or("missing id")?;
    let out_port = args
        .get("out_port")
        .and_then(Value::as_str)
        .ok_or("missing out_port")?;
    let gap = Duration::from_millis(
        args.get("gap_ms")
            .and_then(Value::as_u64)
            .unwrap_or(50)
            .min(2000),
    );
    let preset = link.forward("get_preset", &json!({ "id": id }))?["structuredContent"].clone();
    let mut note = None;
    let channel = match preset["librarian"]
        .as_str()
        .and_then(|l| l.split('@').next())
    {
        Some(synth) => {
            let mut lib = link
                .client
                .librarian_synths()
                .map_err(|e| format!("SyntHub's librarian could not be reached: {e}"))?;
            if let Some(all) = lib["synths"].as_array_mut() {
                all.retain(|s| s["synth"] == synth);
            }
            note = lib["synths"][0]["note"].as_str().map(str::to_string);
            let mut hardware = open().map_err(|e| e.to_string())?;
            let mut midi = super::take::Agreed {
                inner: hardware.as_mut(),
                confirmed: confirmed(args),
                also: ", which agrees both to these requests and to replacing the sound the device holds",
            };
            let judge = |heard: &[(String, Vec<u8>)]| link.kept_ports(heard);
            let searched = super::take::search_judged(
                &mut midi,
                &lib,
                &librarian_ask(link),
                Some(out_port),
                (!agreed && !link.private.is_empty()).then_some(&judge),
            )?;
            if searched.found.is_empty() && !searched.kept.is_empty() {
                return Err(ask_port_agreement("load_preset", &searched.kept));
            }
            let found = searched.found;
            Some(found.iter().find(|f| f.synth == synth).map(|f| f.channel)
                .ok_or_else(|| format!("no {synth} answered on {out_port}: is it the synth this sound was taken from, on and plugged in?"))?)
        }
        None => None,
    };
    let r = link
        .client
        .preset_messages(id, channel)
        .map_err(|e| e.to_string())?;
    let messages: Vec<Vec<u8>> = r["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|h| crate::librarian::parse_hex(h).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    if messages.is_empty() {
        return Err(format!(
            "{id} is a MIDI clip: play its MIDI file from a sequencer (get_preset gives it)"
        ));
    }
    // The judgement is the relay's, on the bytes about to leave, whatever the service flags.
    if !confirmed(args)
        && messages
            .iter()
            .any(|m| super::relay_protocol::needs_confirmation(m))
    {
        return Err(format!(
            "{id} carries patch data, which replaces the sound the device holds: ask the user, \
            then pass confirm_overwrite: true, which agrees both to the SysEx requests that recognise the synth \
            and to replacing that sound"
        ));
    }
    let mut hardware = open().map_err(|e| e.to_string())?;
    let port = super::take::outputs_named(hardware.outputs(), Some(out_port))
        .into_iter()
        .next()
        .ok_or_else(|| {
            format!(
                "no MIDI output named like {out_port:?}; outputs: {:?}",
                hardware.outputs()
            )
        })?;
    for (i, m) in messages.iter().enumerate() {
        hardware.send(&port, std::slice::from_ref(m), &format!("load {id}"))?;
        if !gap.is_zero() && i + 1 < messages.len() {
            std::thread::sleep(gap);
        }
    }
    let structured = json!({ "id": id, "name": preset["name"], "device": preset["device"], "messages": messages.len(),
        "attribution": preset["attribution"], "note": note });
    Ok(content_structured(&format!("Loaded {} ({} message(s)) on {out_port}.{} Tell SyntHub how it went with report_preset.",
        preset["name"].as_str().unwrap_or(id), messages.len(), note.map(|n| format!(" Note: {n}")).unwrap_or_default()), structured))
}

/// The schema of the 22 tools the link answers: the 20 the service serves too
/// (`online::FORWARDED_TOOLS`), each as the embedded copy of the service's tool reference
/// defines it (`service_tools`) with the arguments the link reads (`declare_local_files`,
/// `declare_consent`),
/// then `take_sound` and `load_preset`.
pub fn linked_tool_schemas() -> Value {
    let relayed = service_tools::embedded();
    let tools: Vec<Value> = FORWARDED_TOOLS
        .iter()
        .filter_map(|name| relayed.iter().find(|t| t["name"] == *name).cloned())
        .map(|mut def| {
            declare_local_files(&mut def);
            declare_consent(&mut def);
            def
        })
        .chain(local_link_tools().map(|mut def| {
            declare_consent(&mut def);
            def
        }))
        .collect();
    json!({ "tools": tools })
}

/// The definitions of the two tools the link runs itself.
fn local_link_tools() -> [Value; 2] {
    [
        json!({
            "name": "take_sound",
            "description": "Take the sound a hardware synth is playing — or one of its stored programs — straight from the synth, with its name, and save it as a .syx file. The synth is found among those SyntHub's librarian can talk to (the KnobKraft Orm adaptations, about 90 synths): every MIDI port gets the identity and detect messages, which change nothing on the synth, then the found synth is asked for its sound. To share it: ask the user whether they made this sound themselves (never a factory preset, nor one bought or downloaded), then call share_preset with the device, name, file, librarian and firmware returned here, and own_sound: true. When several synths answer, call again with port.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "port": { "type": "string", "description": "MIDI port of the synth: index or name fragment (detect_hardware). Default: every port." },
                    "program": { "type": "integer", "minimum": 1, "description": "A stored program (from 1) instead of the sound being played." },
                    "file": { "type": "string", "description": "Where to save the .syx file (default: the system's temporary folder)." },
                    "confirm_overwrite": { "type": "boolean", "description": "True once the user agreed to the SysEx messages sent to the synth (the requests that read its sound); without it only the Identity Request is sent. It replaces no file." },
                    "replace_file": { "type": "boolean", "description": "True once the user agreed to replace the file when it exists; without it an existing file is left as it is and nothing is asked of the synth." }
                },
                "additionalProperties": false
            },
            "outputSchema": {
                "type": "object",
                "properties": {
                    "synth": { "type": "string" },
                    "librarian": { "type": "string" },
                    "device": { "type": ["string", "null"], "description": "The catalogue driver to share it under; null if the catalogue has none yet." },
                    "name": { "type": "string" },
                    "firmware": { "type": ["string", "null"] },
                    "port": { "type": "string" },
                    "file": { "type": "string" },
                    "messages": { "type": "integer" },
                    "bytes": { "type": "integer" },
                    "note": { "type": ["string", "null"], "description": "What the user should know about this synth's sounds." }
                },
                "required": ["synth", "librarian", "name", "port", "file", "messages", "bytes"]
            },
            "annotations": { "title": "Take a synth's sound", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": true }
        }),
        json!({
            "name": "load_preset",
            "description": "Load a shared preset (find_presets, get_preset) into a device plugged into this computer: its settings are sent by driver address, its patch data as SysEx. Patch data replaces the sound in the device's edit buffer or memory: ask the user, then pass confirm_overwrite: true, which agrees both to the SysEx requests that recognise the synth and to replacing the sound the device holds. Afterwards, tell SyntHub how it went with report_preset.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "out_port": { "type": "string", "description": "MIDI OUT port of the device: index or name fragment (detect_hardware)." },
                    "gap_ms": { "type": "integer", "description": "Pause between messages, 0-2000 ms (default 50)." },
                    "confirm_overwrite": { "type": "boolean", "description": "True once the user agreed to the SysEx requests sent to recognise the synth and to replacing the sound the device holds; needed for those requests and when the preset carries patch data." }
                },
                "required": ["id", "out_port"],
                "additionalProperties": false
            },
            "annotations": { "title": "Load a preset", "readOnlyHint": false, "destructiveHint": true, "idempotentHint": true, "openWorldHint": true }
        }),
    ]
}

mod dialogue;
pub(super) use dialogue::keep_sheets as keep_learned_sheets;
#[cfg(test)]
mod tests;
