//! Runtime wiring: OSC server ↔ MIDI ports ↔ rate limiter ↔ device spec.

use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{bounded, Receiver, Sender};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use rosc::{OscMessage, OscPacket, OscType};
use std::collections::{HashMap, VecDeque};
use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::args;
use crate::device::{
    address_text, attached_docs, emitted, full_osc_path, osc_arg_played, prefixed, sendable_way,
    sent_message, under_prefix, Carried,
};
use crate::frame::{self, Bindings, Value};
use crate::midi_codec;
use crate::programs::{Clock, Paced, SystemClock};
use crate::routing::{self, DynamicRoutes};
use crate::scripting::{EmitBlock, EmitOsc, EmitOscArg, ScriptContext, ScriptEngine};
use osd::{Address, CcEntry, Command, CustomCommand, Device, ParamEntry, Scalar, Way};

pub struct RuntimeOptions {
    pub device: Device,
    pub midi_out_port_idx: usize,
    pub midi_in_port_idx: Option<usize>,
    pub osc_bind: String,
    /// Zero, one, or more outbound OSC destinations. Every MIDI-in event,
    /// SysEx reply, and `/bridge/status` response is broadcast to all of them.
    pub osc_clients: Vec<SocketAddr>,
    /// Optional WebSocket listen address (e.g. `127.0.0.1:7890`). When set,
    /// browser clients can connect; each one behaves like a dynamic
    /// `--osc-client` (binary WS frames = raw OSC packets, both directions).
    pub ws_bind: Option<String>,
    /// Extra browser origins allowed on the WebSocket (`*` for any). Local
    /// pages and non-browser clients are always accepted.
    pub ws_allow_origins: Vec<String>,
    /// Optional HTTP listen address (e.g. `127.0.0.1:7891`) answering
    /// OSCQuery requests with the device's OSC namespace (`crate::oscquery`).
    pub oscquery_bind: Option<String>,
}

pub struct Runtime;

/// A bridge whose sockets are bound: the client-facing OSC socket (and the
/// reply, WebSocket and OSCQuery listeners) are open, so a client may send as
/// soon as `Runtime::bind` returns; datagrams queue until `serve` reads them.
pub struct BoundRuntime {
    osc_addr: SocketAddr,
    serve: Box<dyn FnOnce() -> Result<()> + Send>,
}

impl BoundRuntime {
    /// Resolved address of the client-facing OSC socket (the real port when
    /// `osc_bind` asked for port 0).
    pub fn osc_addr(&self) -> SocketAddr {
        self.osc_addr
    }

    /// The receive loop: dispatches each incoming packet. Returns only on error.
    pub fn serve(self) -> Result<()> {
        (self.serve)()
    }
}

impl Runtime {
    /// Bind then serve: the blocking entry point of the application.
    pub fn run(opts: RuntimeOptions) -> Result<()> {
        Self::bind(opts)?.serve()
    }

    /// Open every socket the bridge needs and return it ready to `serve`.
    pub fn bind(opts: RuntimeOptions) -> Result<BoundRuntime> {
        // Software (OSC-out) drivers bypass midir entirely. Branch early so
        // the rest of run() stays unchanged for hardware (MIDI) drivers.
        if opts.device.device.transport.as_ref().map(|t| t.kind) == Some(osd::TransportKind::Osc) {
            return bind_osc(opts);
        }

        let dev = Arc::new(opts.device);

        // MIDI OUT
        let output = MidiOutput::new("osc-bridge-out")?;
        let out_ports = output.ports();
        let out_port = out_ports
            .get(opts.midi_out_port_idx)
            .ok_or_else(|| anyhow!("no MIDI output at index {}", opts.midi_out_port_idx))?
            .clone();
        let out_name = output.port_name(&out_port).unwrap_or_else(|_| "?".into());
        let out_conn = output
            .connect(&out_port, "osc-bridge-out-conn")
            .map_err(|e| anyhow!("midi out: {e}"))?;

        let (tx, rx): (Sender<Paced>, Receiver<Paced>) = bounded(1024);
        let rate = dev.device.rate_limit_hz.unwrap_or(0).max(0) as u32;

        // Outbound OSC — broadcast to every configured client (UDP and WS).
        let ws_clients = opts.ws_bind.as_ref().map(|_| crate::ws::WsClients::new());
        let osc_sock = Arc::new(UdpSocket::bind("0.0.0.0:0")?);
        let clients = opts.osc_clients.clone();
        let sock_cb = osc_sock.clone();
        let ws_cb = ws_clients.clone();
        let send_osc: Arc<dyn Fn(OscMessage) + Send + Sync> = Arc::new(move |msg| {
            let ws_active = ws_cb.as_ref().is_some_and(|w| w.has_clients());
            if clients.is_empty() && !ws_active {
                return;
            }
            if let Ok(bytes) = rosc::encoder::encode(&OscPacket::Message(msg)) {
                for tgt in &clients {
                    let _ = sock_cb.send_to(&bytes, tgt);
                }
                if let Some(w) = &ws_cb {
                    w.broadcast(&bytes);
                }
            }
        });
        let fault_send = send_osc.clone();
        spawn_out_queue(out_conn, rx, rate, fault_send);

        // Dynamic routes — shared between the Lua engine (scripts register
        // routes after preset ingest) and the dispatch paths (MIDI-in / OSC-in
        // consult them ahead of the static spec).
        let routes = DynamicRoutes::handle();

        // Lua engine — created early so the MIDI-in callback can invoke
        // reply.script (e.g. Electra's /page/switched updating current_page).
        let script_engine: ScriptCell = Arc::new(OnceLock::new());
        if device_uses_scripting(&dev) {
            match ScriptEngine::new_with_routes_for_device(routes.clone(), &dev) {
                Ok(e) => {
                    let _ = script_engine.set(Mutex::new(e));
                    eprintln!("Lua scripting: enabled (device uses transform/script fields)");
                }
                Err(e) => eprintln!("Lua scripting: init failed — scripts will be ignored: {e}"),
            }
        }

        // MIDI IN
        let _in_conn = if let Some(in_idx) = opts.midi_in_port_idx {
            let mut input = MidiInput::new("osc-bridge-in")?;
            input.ignore(Ignore::None);
            let in_ports = input.ports();
            let in_port = in_ports
                .get(in_idx)
                .ok_or_else(|| anyhow!("no MIDI input at index {in_idx}"))?
                .clone();
            let in_name = input.port_name(&in_port).unwrap_or_else(|_| "?".into());
            eprintln!("MIDI IN  [{in_idx}] {in_name}");
            let send_osc_cb = send_osc.clone();
            let dev_cb = dev.clone();
            let routes_cb = routes.clone();
            let scripts_cb = script_engine.clone();
            let conn: MidiInputConnection<()> = input
                .connect(
                    &in_port,
                    "osc-bridge-in-conn",
                    move |_stamp, msg, _| {
                        handle_midi_in(msg, &dev_cb, &send_osc_cb, &routes_cb, &scripts_cb)
                    },
                    (),
                )
                .map_err(|e| anyhow!("midi in: {e}"))?;
            Some(conn)
        } else {
            None
        };

        eprintln!("Device:  {}", dev.device.name);
        for line in fault_lines(&dev) {
            eprintln!("{line}");
        }
        eprintln!("MIDI OUT [{}] {out_name}", opts.midi_out_port_idx);
        eprintln!("OSC IN   {}", opts.osc_bind);
        for c in &opts.osc_clients {
            eprintln!("OSC OUT  {c}");
        }

        // Build dispatcher maps (Arc so WS connection threads share them).
        let state = Arc::new(DeviceDispatch {
            device: dev.clone(),
            cmds: build_command_map(&dev),
            params: build_param_map(&dev),
            cc_params: build_cc_param_map(&dev),
            routes: routes.clone(),
            scripts: script_engine.clone(),
            tx: tx.clone(),
        });

        // WebSocket transport — every connected browser client goes through
        // the exact same dispatch as the UDP loop below.
        let mut ws_local = None;
        if let (Some(bind), Some(wsc)) = (&opts.ws_bind, &ws_clients) {
            let dispatch_cb: crate::ws::WsDispatch = {
                let state = state.clone();
                let send_osc = send_osc.clone();
                let reply_to = ws_reply_to(ws_clients.clone());
                Arc::new(move |pkt, from| {
                    dispatch_packet_to_device(&state, pkt, &send_osc, &reply_to, from)
                })
            };
            let local = crate::ws::serve(
                bind,
                wsc.clone(),
                dispatch_cb,
                opts.ws_allow_origins.clone(),
            )?;
            eprintln!("WS IN    {local}");
            ws_local = Some(local);
        }

        let sock =
            UdpSocket::bind(&opts.osc_bind).with_context(|| format!("bind {}", opts.osc_bind))?;
        let osc_addr = sock.local_addr()?;
        serve_oscquery(
            &opts.oscquery_bind,
            std::slice::from_ref(dev.as_ref()),
            &sock,
            ws_local,
        )?;
        let osc_clients = opts.osc_clients;
        let udp_reply = udp_reply_to(sock.try_clone()?, osc_clients.clone());

        let serve = move || -> Result<()> {
            // Keep the MIDI input connection alive for the life of the loop.
            let _in_conn = _in_conn;
            eprintln!("Ready. Ctrl-C to stop.");
            let mut buf = [0u8; 65536];
            loop {
                let (n, from) = match sock.recv_from(&mut buf) {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("recv: {e}");
                        continue;
                    }
                };
                match rosc::decoder::decode_udp(&buf[..n]) {
                    Ok((_, pkt)) => {
                        answer_query(
                            &sock,
                            &pkt,
                            from,
                            std::slice::from_ref(dev.as_ref()),
                            &osc_clients,
                        );
                        dispatch_packet_to_device(&state, pkt, &send_osc, &udp_reply, from)
                    }
                    Err(e) => eprintln!("OSC decode err from {from}: {e}"),
                }
            }
        };
        Ok(BoundRuntime {
            osc_addr,
            serve: Box::new(serve),
        })
    }
}

pub(crate) mod unconfirmed;

pub type ScriptCell = Arc<OnceLock<Mutex<ScriptEngine>>>;

/// One start-up line per fault the loaded driver carries: the driver, the field, the cause.
pub fn fault_lines(dev: &Device) -> Vec<String> {
    let not_played = crate::device::not_played_lines(dev);
    crate::device::faults(dev)
        .into_iter()
        .map(|f| {
            format!(
                "Fault:   {}: {}: {} — detection answers with the Universal Identity Request",
                f.device, f.field, f.cause
            )
        })
        .chain(not_played)
        .collect()
}

/// Start the OSCQuery listener when `bind` is set, describing `devices` as
/// reached on `sock` (UDP) and the WebSocket at `ws`.
pub fn serve_oscquery(
    bind: &Option<String>,
    devices: &[Device],
    sock: &UdpSocket,
    ws: Option<SocketAddr>,
) -> Result<()> {
    if let Some(bind) = bind {
        let local = crate::oscquery::serve(bind, devices, sock.local_addr()?, ws)?;
        eprintln!("OSCQuery http://{local}/");
    }
    Ok(())
}

/// Build the `/bridge/status/device` replies for every device currently
/// served by this runtime. In single-device mode returns one entry;
/// the orchestrator (phase 4) will feed it the full device list.
pub fn bridge_status_replies(devices: &[Device]) -> Vec<OscMessage> {
    devices
        .iter()
        .map(|d| {
            let slug = d.device.osc_prefix.trim_start_matches('/').to_string();
            OscMessage {
                addr: "/bridge/status/device".into(),
                args: vec![OscType::String(slug), OscType::String("ok".into())],
            }
        })
        .collect()
}

/// Build `/bridge/docs/device <slug> <markdown>` replies for every device
/// that has a companion `.md` (each device with its note). Devices without
/// docs are silently skipped — the client can fall back to introspection
/// endpoints.
pub fn bridge_docs_replies(devices: &[(Device, Option<String>)]) -> Vec<OscMessage> {
    devices
        .iter()
        .filter_map(|(d, docs)| docs_reply(d, docs.as_deref()))
        .collect()
}

/// The `/bridge/docs/device` reply of one device and its note.
fn docs_reply(d: &Device, docs: Option<&str>) -> Option<OscMessage> {
    let docs = docs?;
    let slug = d.device.osc_prefix.trim_start_matches('/').to_string();
    Some(OscMessage {
        addr: "/bridge/docs/device".into(),
        args: vec![OscType::String(slug), OscType::String(docs.to_string())],
    })
}

/// The `/bridge/docs` replies for devices loaded with their notes.
fn loaded_docs_replies(devices: &[Device]) -> Vec<OscMessage> {
    devices
        .iter()
        .filter_map(|d| docs_reply(d, attached_docs(d).as_deref()))
        .collect()
}

/// Replies to a `/bridge/status` or `/bridge/docs` query, None for any other
/// address.
pub fn bridge_query_replies(addr: &str, devices: &[Device]) -> Option<Vec<OscMessage>> {
    match addr {
        "/bridge/status" => Some(bridge_status_replies(devices)),
        "/bridge/docs" => Some(loaded_docs_replies(devices)),
        _ => None,
    }
}

/// Send the answer to a `/bridge/*` query straight back to whoever asked —
/// a one-off caller such as the MCP `get_status` tool is not an
/// `--osc-client`. Configured clients already get it through the broadcast.
pub fn answer_query(
    sock: &UdpSocket,
    pkt: &OscPacket,
    from: SocketAddr,
    devices: &[Device],
    clients: &[SocketAddr],
) {
    let OscPacket::Message(m) = pkt else { return };
    if clients.contains(&from) {
        return;
    }
    let Some(replies) = bridge_query_replies(&m.addr, devices) else {
        return;
    };
    for r in replies {
        if let Ok(bytes) = rosc::encoder::encode(&OscPacket::Message(r)) {
            let _ = sock.send_to(&bytes, from);
        }
    }
}

/// Test helper — given a Device and an OscMessage, return the MIDI bytes that
/// the performance-MIDI route would emit (or None if `midi_out` is not enabled
/// or the path isn't a performance route). Used by `tests/midi_out.rs`.
pub fn midi_out_for_msg(dev: &Device, msg: &OscMessage) -> Option<Vec<u8>> {
    let mo = dev.midi_out.as_ref()?;
    try_midi_out(msg, mo, &dev.device.osc_prefix)?.ok()
}

/// Named note trigger: `/<prefix><trigger.osc> [velocity] [note] [channel]`
/// becomes a Note On. None when `msg.addr` is not a trigger of `dev`.
/// Velocity defaults to 100; the note defaults to the trigger's natural note
/// and must stay inside its range; the channel defaults to the trigger's
/// fixed channel, else `midi_out.default_channel`.
pub fn trigger_note_on(dev: &Device, msg: &OscMessage) -> Option<Result<Vec<u8>, String>> {
    let table = dev.triggers.as_ref()?;
    let t = table
        .entries
        .iter()
        .find(|t| full_osc_path(dev, &t.osc) == msg.addr)?;
    let note_on = || -> Result<Vec<u8>, String> {
        if t.held_in.is_some() {
            return Err(format!(
                "{} holds in some contexts (`in`): it is not played",
                t.sound
            ));
        }
        let velocity = match msg.args.first() {
            // A boolean is no velocity: only a number is read here.
            Some(a) => args::number(a, [1, 127], "velocity")?,
            None => 100,
        };
        let [lo, hi] = t.note_range;
        let note = match msg.args.get(1) {
            Some(a) => args::index(a, [lo, hi], &format!("note of {}", t.sound))?,
            None => match t.note {
                Some(n) => args::within(n.into(), [lo, hi], &format!("note of {}", t.sound))?,
                None => {
                    return Err(format!(
                        "{} plays notes {lo}..={hi}: pass the note as 2nd arg",
                        t.sound
                    ))
                }
            },
        };
        let channel = match msg.args.get(2) {
            Some(a) => args::index(a, [0, 15], "channel")? as u8,
            None => t.channel.unwrap_or_else(|| {
                dev.midi_out
                    .as_ref()
                    .and_then(|m| m.default_channel)
                    .unwrap_or(0)
            }),
        };
        Ok(vec![0x90 | (channel & 0x0F), note as u8, velocity as u8])
    };
    Some(note_on())
}

/// Dynamic-route CC in: given raw MIDI bytes, return the semantic OSC message
/// if a route is registered. None means "no dynamic route — fall through to
/// the declarative pipeline".
pub fn try_dynamic_cc_in(routes: &Arc<Mutex<DynamicRoutes>>, msg: &[u8]) -> Option<OscMessage> {
    if msg.len() != 3 {
        return None;
    }
    if msg[0] & 0xF0 != 0xB0 {
        return None;
    }
    let channel = msg[0] & 0x0F;
    let cc = msg[1] & 0x7F;
    let raw = msg[2] & 0x7F;
    let g = routes.lock().ok()?;
    let route = g.lookup_cc(channel, cc)?;
    let norm = routing::cc_in_to_norm(raw, route.min, route.max);
    Some(OscMessage {
        addr: route.osc_addr.clone(),
        args: vec![OscType::Float(norm)],
    })
}

/// Dynamic-route OSC in: given an OSC message on a semantic addr, assemble
/// the corresponding MIDI CC bytes. None means "no dynamic route for this
/// addr — fall through to declarative command/param matching", or a value the
/// route refuses.
pub fn try_dynamic_osc_out(
    routes: &Arc<Mutex<DynamicRoutes>>,
    msg: &OscMessage,
) -> Option<Vec<u8>> {
    dynamic_out(routes, msg)?.ok()
}

/// The CC of the route at `msg.addr`: a float from 0 to 1, or an int from 0 to 127.
fn dynamic_out(
    routes: &Arc<Mutex<DynamicRoutes>>,
    msg: &OscMessage,
) -> Option<Result<Vec<u8>, String>> {
    let g = routes.lock().ok()?;
    let route = g.lookup_osc(&msg.addr)?;
    let normal = |f: f64, received: &dyn std::fmt::Display| {
        if (0.0..=1.0).contains(&f) {
            Ok(routing::norm_to_u7(f as f32))
        } else {
            Err(format!("value: {received} is outside 0 to 1"))
        }
    };
    let u7 = match msg.args.first() {
        None => Err("this address needs a value".to_string()),
        Some(OscType::Float(f)) => normal(f64::from(*f), f),
        Some(OscType::Double(f)) => normal(*f, f),
        Some(a) => args::number(a, [0, 127], "value").map(|v| v as u8),
    };
    Some(u7.map(|u7| vec![0xB0 | (route.channel & 0x0F), route.cc & 0x7F, u7]))
}

/// An argument of a performance route as `list_routes` says it.
pub struct PerformanceArg {
    pub name: &'static str,
    pub min: i64,
    pub max: i64,
    /// The value taken when the argument is left out; none when it is required.
    pub default: Option<i64>,
}

/// A performance route `midi_out` opens: its address under the prefix (`<controller>` for the
/// number of a `cc`), its arguments in sending order (the controller of a `cc` first, in the
/// path), and its title. `try_midi_out` accepts these addresses and no others.
pub struct PerformanceRoute {
    pub path: &'static str,
    pub title: &'static str,
    pub args: &'static [PerformanceArg],
}

const fn req(name: &'static str, max: i64) -> PerformanceArg {
    PerformanceArg {
        name,
        min: 0,
        max,
        default: None,
    }
}
const fn opt(name: &'static str, max: i64, default: i64) -> PerformanceArg {
    PerformanceArg {
        name,
        min: 0,
        max,
        default: Some(default),
    }
}

/// The performance routes, the channel last in each (its default is the `midi_out` one).
pub const PERFORMANCE_ROUTES: [PerformanceRoute; 7] = [
    PerformanceRoute {
        path: "/note/on",
        title: "Start a note",
        args: &[
            req("note", 127),
            req("velocity", 127),
            opt("channel", 15, 0),
        ],
    },
    PerformanceRoute {
        path: "/note/off",
        title: "Release a note",
        args: &[
            req("note", 127),
            opt("velocity", 127, 0),
            opt("channel", 15, 0),
        ],
    },
    PerformanceRoute {
        path: "/pitchbend",
        title: "Bend the pitch, 8192 is the centre",
        args: &[req("value", 16383), opt("channel", 15, 0)],
    },
    PerformanceRoute {
        path: "/aftertouch",
        title: "Press on the whole channel",
        args: &[req("pressure", 127), opt("channel", 15, 0)],
    },
    PerformanceRoute {
        path: "/poly_aftertouch",
        title: "Press on one note",
        args: &[
            req("note", 127),
            req("pressure", 127),
            opt("channel", 15, 0),
        ],
    },
    PerformanceRoute {
        path: "/program_change",
        title: "Select a program",
        args: &[req("program", 127), opt("channel", 15, 0)],
    },
    PerformanceRoute {
        path: "/cc/<controller>",
        title: "Send a control change",
        args: &[
            req("controller", 127),
            req("value", 127),
            opt("channel", 15, 0),
        ],
    },
];

/// Whether `dev` writes `addr` in full: a trigger, a setting of `cc_params`, a parameter, or a
/// command or custom command without a capture. Such an address is more precise than a
/// performance route: the driver's entry takes it.
pub(crate) fn writes_in_full(dev: &Device, addr: &str) -> bool {
    let is = |osc: &str| full_osc_path(dev, osc) == addr;
    dev.triggers
        .iter()
        .flat_map(|t| &t.entries)
        .any(|e| is(&e.osc))
        || dev
            .cc_params
            .iter()
            .flat_map(|t| &t.entries)
            .any(|e| is(&e.osc))
        || dev
            .params
            .iter()
            .flat_map(|t| &t.entries)
            .any(|e| is(&e.osc))
        || dev.custom_commands.iter().flatten().any(|c| is(&c.osc))
        || dev.commands.iter().flatten().any(|c| {
            let full = full_osc_path(dev, &address_text(&c.osc));
            full == addr
                && parse_osc_tpl(&full)
                    .iter()
                    .all(|p| matches!(p, Part::Literal(_)))
        })
}

/// Handle the standard performance-MIDI OSC routes enabled by `midi_out`.
/// Returns the assembled MIDI bytes or the reason an argument is refused, or
/// None if `msg.addr` is not a performance route for this device or lacks an
/// argument it needs.
fn try_midi_out(
    msg: &OscMessage,
    mo: &osd::MidiOut,
    prefix: &str,
) -> Option<Result<Vec<u8>, String>> {
    /// The 7 bits of a value, a note or a number.
    const U7: [i64; 2] = [0, 127];
    /// The read argument, or the refusal that ends the route.
    macro_rules! read {
        ($e:expr) => {
            match $e {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            }
        };
    }
    let rel = under_prefix(&msg.addr, prefix)?;
    let a = &msg.args;
    let channel = |i: usize| -> Result<u8, String> {
        match a.get(i) {
            Some(c) => args::index(c, [0, 15], "channel").map(|c| c as u8),
            None => Ok(mo.default_channel.unwrap_or(0) & 0x0F),
        }
    };
    let value = |v: &OscType, what: &str| args::value(v, U7, what).map(|v| v as u8);
    let index = |v: &OscType, what: &str| args::index(v, U7, what).map(|v| v as u8);

    let bytes = match rel {
        "/note/on" => {
            let (note, vel) = (a.first()?, a.get(1)?);
            let (note, vel) = (read!(index(note, "note")), read!(value(vel, "velocity")));
            vec![0x90 | read!(channel(2)), note, vel]
        }
        "/note/off" => {
            let note = read!(index(a.first()?, "note"));
            let vel = match a.get(1) {
                Some(v) => read!(value(v, "velocity")),
                None => 0,
            };
            vec![0x80 | read!(channel(2)), note, vel]
        }
        "/pitchbend" => {
            // value_u14: 0..16383, centre 8192
            let v = read!(args::value(a.first()?, [0, 16383], "pitchbend")) as u16;
            pitch_bend(read!(channel(1)), v)
        }
        "/aftertouch" => {
            let v = read!(value(a.first()?, "pressure"));
            channel_pressure(read!(channel(1)), v)
        }
        "/poly_aftertouch" => {
            let (note, v) = (a.first()?, a.get(1)?);
            let (note, v) = (read!(index(note, "note")), read!(value(v, "pressure")));
            vec![0xA0 | read!(channel(2)), note, v]
        }
        "/program_change" => {
            let p = read!(index(a.first()?, "program"));
            vec![0xC0 | read!(channel(1)), p]
        }
        path => {
            let cc = path.strip_prefix("/cc/")?.parse::<i64>().ok()?;
            let cc = read!(args::within(cc, U7, "controller")) as u8;
            let v = read!(value(a.first()?, "value"));
            vec![0xB0 | read!(channel(1)), cc, v]
        }
    };
    Some(Ok(bytes))
}

/// The Pitch Bend message of `value` (14 bits, low byte first) on channel `ch`.
fn pitch_bend(ch: u8, value: u16) -> Vec<u8> {
    vec![0xE0 | ch, (value & 0x7F) as u8, ((value >> 7) & 0x7F) as u8]
}

/// The Channel Pressure message of `value` on channel `ch`.
fn channel_pressure(ch: u8, value: u8) -> Vec<u8> {
    vec![0xD0 | ch, value & 0x7F]
}

/// Whether the driver holds Lua: what `osd` says the reader needs.
fn device_uses_scripting(dev: &Device) -> bool {
    !dev.derived_capabilities().is_empty()
}

/// Hand the engine the value a command just sent (its last numeric OSC
/// argument), for `parameterMap.get`.
fn record_sent_value(cell: &ScriptCell, cmd: &Command, args: &[OscType]) {
    if !crate::scripting::is_electra_parameter(cmd) {
        return;
    }
    let Some(m) = cell.get() else { return };
    let v = args.iter().rev().find_map(|a| match a {
        OscType::Int(i) => Some(*i as i64),
        OscType::Long(i) => Some(*i),
        OscType::Float(f) => Some(*f as i64),
        OscType::Double(f) => Some(*f as i64),
        _ => None,
    });
    if let (Some(v), Ok(e)) = (v, m.lock()) {
        let osc = address_text(&cmd.osc);
        let before = e.swap_value(&osc, Some(v));
        if unconfirmed::holding() {
            let cell = cell.clone();
            unconfirmed::on_refusal(move || {
                if let Some(Ok(e)) = cell.get().map(|m| m.lock()) {
                    e.swap_value(&osc, before);
                }
            });
        }
    }
}

/// Hand the engine the value a device reply carries (its last numeric OSC
/// argument) when the reply's address is that of a command Electra One numbers,
/// for `parameterMap.get`.
fn record_received_value(cell: &ScriptCell, dev: &Device, m: &OscMessage) {
    let Some(rel) = under_prefix(&m.addr, &dev.device.osc_prefix) else {
        return;
    };
    let Some(cmd) = dev
        .commands
        .iter()
        .flatten()
        .find(|c| crate::scripting::is_electra_parameter(c) && address_text(&c.osc) == rel)
    else {
        return;
    };
    record_sent_value(cell, cmd, &m.args);
}

/// Run a command's `script` field (if any) against the assembled frame.
/// Returns the (possibly mutated) frame, or None to drop the message.
fn maybe_run_cmd_script(
    cell: &ScriptCell,
    cmd: &Command,
    frame: Vec<u8>,
    device: &str,
    msg_addr: &str,
    ans: &Answer,
) -> Option<Vec<u8>> {
    let Some(code) = &cmd.script else {
        return Some(frame);
    };
    let osc = address_text(&cmd.osc);
    let Some(m) = cell.get() else {
        ans.fault(msg_addr, "command not sent: script engine unavailable");
        return None;
    };
    let ctx = ScriptContext {
        payload: frame,
        direction: "osc_to_midi".into(),
        device: device.into(),
        command: osc.clone(),
        ..Default::default()
    };
    match m.lock() {
        Ok(g) => match g.run_script(code, ctx) {
            Ok(Some(out)) => Some(out.payload),
            Ok(None) => {
                eprintln!("  command {osc} script dropped message");
                None
            }
            Err(e) => {
                ans.fault(msg_addr, format!("command script failed: {e:#}"));
                None
            }
        },
        Err(_) => {
            ans.fault(msg_addr, "script engine lock poisoned");
            None
        }
    }
}

/// Dispatch a `custom_commands` entry. Build a ScriptContext populated with
/// numeric and string OSC args, run the script under the requested profile,
/// and — if the script filled `ctx.payload` — enqueue those bytes as SysEx
/// (wrapped with the SysEx header, and closed, when `wrap_sysex` is true).
fn run_custom_command(
    cc: &CustomCommand,
    msg: &OscMessage,
    dev: &Arc<Device>,
    cell: &ScriptCell,
    tx: &Sender<Paced>,
    ans: &Answer,
) {
    let Some(m) = cell.get() else {
        ans.fault(
            &msg.addr,
            "custom command skipped: script engine unavailable",
        );
        return;
    };

    let mut args_i: Vec<i64> = Vec::new();
    let mut args_s: Vec<String> = Vec::new();
    for a in &msg.args {
        match a {
            OscType::String(s) => args_s.push(s.clone()),
            // No range is declared: any finite number, or a boolean.
            a => match args::value(a, [i64::MIN, i64::MAX], "argument") {
                Ok(v) => args_i.push(v),
                Err(e) => return ans.fault(&msg.addr, e),
            },
        }
    }

    let profile = match cc.profile {
        Some(osd::ScriptProfile::PresetIngest) => crate::scripting::Profile::PresetIngest,
        _ => crate::scripting::Profile::Default,
    };

    let ctx = ScriptContext {
        args: args_i,
        args_str: args_s,
        direction: "osc_to_midi".into(),
        device: dev.device.name.clone(),
        command: cc.osc.clone(),
        ..Default::default()
    };

    let (result, emits, osc_emits) = match m.lock() {
        Ok(g) => {
            let r = g.run_script_with(profile, &cc.script, ctx);
            let e = g.drain_emits();
            let o = g.drain_osc_emits();
            (r, e, o)
        }
        Err(_) => {
            ans.fault(&msg.addr, "script engine lock poisoned");
            return;
        }
    };

    // Emit any OSC messages the script requested via ob.emit_osc (introspection).
    send_script_osc(ans.send_osc, &osc_emits);

    // The SysEx blocks the script requested via ob.emit_sysex leave, in order, only once it
    // succeeded: a script that fails sends none of them.
    if result.is_ok() {
        enqueue_emits(tx, &emits, dev, &msg.addr, ans);
    }
    match result {
        Ok(Some(out)) if !out.payload.is_empty() => {
            let bytes = if cc.wrap_sysex.unwrap_or(true) {
                frame::wrap_sysex(dev, &out.payload)
            } else {
                out.payload
            };
            enqueue(tx, bytes, &msg.addr, ans);
        }
        Ok(_) => {
            // Script returned no payload — pure side-effects (registered
            // routes, logged, etc.). Nothing to send.
        }
        Err(e) => ans.fault(&msg.addr, format!("custom command script failed: {e:#}")),
    }
}

/// Run a reply.script with the matched bindings exposed as `ctx.bindings`.
/// Returns true if the OSC emission should proceed, false to drop it.
fn run_reply_script(
    rp: &osd::Reply,
    bindings: &Bindings,
    dev: &Arc<Device>,
    cell: &ScriptCell,
    ans: &Answer,
) -> bool {
    let Some(code) = &rp.script else {
        return true;
    };
    let emit = emitted(rp).map_or_else(String::new, |(a, _)| address_text(&a));
    let Some(m) = cell.get() else {
        ans.fault(&emit, "reply script skipped: script engine unavailable");
        return true;
    };
    let mut binds: std::collections::HashMap<String, i64> = Default::default();
    for (k, v) in &bindings.0 {
        let iv = match v {
            Value::U7(n) => *n as i64,
            Value::U14(n) => *n as i64,
            Value::S32(n) => *n as i64,
            Value::Bytes(_) => continue,
        };
        binds.insert(k.clone(), iv);
    }
    let ctx = ScriptContext {
        bindings: binds,
        direction: "midi_to_osc".into(),
        device: dev.device.name.clone(),
        command: emit.clone(),
        ..Default::default()
    };
    let (outcome, emits) = match m.lock() {
        Ok(g) => {
            let r = g.run_script(code, ctx);
            let e = g.drain_emits();
            (r, e)
        }
        Err(_) => {
            ans.fault(&emit, "reply script skipped: script engine lock poisoned");
            return true;
        }
    };

    // Reply scripts rarely emit SysEx but the capability is symmetric; drain
    // anyway so a reply can trigger a follow-up command on the device.
    // We don't have tx/from here — plumb them if a real need arises; for now
    // dropping with a warning is acceptable (reply scripts in practice only
    // update state via ob.set_current_page / ob.state).
    if !emits.is_empty() {
        eprintln!(
            "  reply.script {emit} emitted {} SysEx block(s) but emits \
                   from reply scripts are not yet plumbed to MIDI out",
            emits.len()
        );
    }

    match outcome {
        Ok(None) => false, // script dropped the event
        Ok(Some(_)) => true,
        Err(e) => {
            ans.fault(
                &emit,
                format!("reply script failed, OSC emitted anyway: {e:#}"),
            );
            true
        }
    }
}

/// Fan out script-emitted OSC messages through the runtime's send_osc.
fn send_script_osc(send_osc: &SendOsc, emits: &[EmitOsc]) {
    for em in emits {
        let args = em
            .args
            .iter()
            .map(|a| match a {
                EmitOscArg::Int(i) => OscType::Long(*i),
                EmitOscArg::Float(f) => OscType::Float(*f as f32),
                EmitOscArg::Str(s) => OscType::String(s.clone()),
                EmitOscArg::Bool(b) => OscType::Bool(*b),
            })
            .collect();
        send_osc(OscMessage {
            addr: em.addr.clone(),
            args,
        });
    }
}

/// Wrap (if requested) and enqueue every script-emitted SysEx block.
fn enqueue_emits(
    tx: &Sender<Paced>,
    emits: &[EmitBlock],
    dev: &Arc<Device>,
    addr: &str,
    ans: &Answer,
) {
    for block in emits {
        let bytes = if block.wrap {
            frame::wrap_sysex(dev, &block.bytes)
        } else {
            block.bytes.clone()
        };
        enqueue(tx, bytes, addr, ans);
    }
}

fn apply_transform(
    cell: &ScriptCell,
    expr: Option<&String>,
    value: i64,
    addr: &str,
    ans: &Answer,
) -> i64 {
    let Some(code) = expr else {
        return value;
    };
    let Some(m) = cell.get() else {
        ans.fault(
            addr,
            "transform ignored, raw value used: script engine unavailable",
        );
        return value;
    };
    let Ok(g) = m.lock() else {
        ans.fault(
            addr,
            "transform ignored, raw value used: script engine lock poisoned",
        );
        return value;
    };
    match g.eval_transform(code, value) {
        Ok(v) => v,
        Err(e) => {
            ans.fault(addr, format!("transform failed, raw value used: {e:#}"));
            value
        }
    }
}

/// How long the author of a read is owed the device's replies.
const READ_WINDOW: Duration = Duration::from_secs(3);
/// The reads in progress one bridge keeps; the oldest gives way to a newer one.
const READS_IN_PROGRESS: usize = 64;

/// A read (`{prefix}/param/get`) asked of a bridge: whom the device's replies are owed to.
struct PendingRead {
    bridge: usize,
    from: SocketAddr,
    reply_to: ReplyTo,
    at: Instant,
}

/// The reads in progress of every bridge of the process, each tagged by its bridge (the identity
/// of its `send_osc`): the device's reply carries no request identifier, so the window of the
/// read is the only link between a reply and its author.
static READS: Mutex<Vec<PendingRead>> = Mutex::new(Vec::new());

fn bridge_key(send_osc: &SendOsc) -> usize {
    Arc::as_ptr(send_osc) as *const () as usize
}

/// Notes that `from` asked a read of this bridge: it receives what the device says for 3 s.
/// A second read of the same sender renews its window.
fn note_read(send_osc: &SendOsc, reply_to: &ReplyTo, from: SocketAddr) {
    if from.ip().is_unspecified() {
        return;
    }
    let bridge = unconfirmed::held_bridge().unwrap_or_else(|| bridge_key(send_osc));
    let reply_to = reply_to.clone();
    unconfirmed::defer(move || keep_read(bridge, reply_to, from));
}

fn keep_read(bridge: usize, reply_to: ReplyTo, from: SocketAddr) {
    let Ok(mut reads) = READS.lock() else { return };
    let now = Instant::now();
    reads.retain(|r| {
        now.duration_since(r.at) < READ_WINDOW && !(r.bridge == bridge && r.from == from)
    });
    let mine: Vec<usize> = reads
        .iter()
        .enumerate()
        .filter(|(_, r)| r.bridge == bridge)
        .map(|(i, _)| i)
        .collect();
    if mine.len() >= READS_IN_PROGRESS {
        let oldest = mine.len() + 1 - READS_IN_PROGRESS;
        let drop: Vec<usize> = mine[..oldest].to_vec();
        let mut i = 0;
        reads.retain(|_| {
            let keep = !drop.contains(&i);
            i += 1;
            keep
        });
    }
    reads.push(PendingRead {
        bridge,
        from,
        reply_to,
        at: now,
    });
}

thread_local! {
    /// Set while `tell_askers` runs: its message goes to every WebSocket client by the broadcast
    /// that follows, so the route back to one of them stays silent.
    static TELLING_ASKERS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Sends `m` to the author of each read still in progress on this bridge.
fn tell_askers(send_osc: &SendOsc, m: &OscMessage) {
    let bridge = bridge_key(send_osc);
    let askers: Vec<(SocketAddr, ReplyTo)> = {
        let Ok(mut reads) = READS.lock() else { return };
        let now = Instant::now();
        reads.retain(|r| now.duration_since(r.at) < READ_WINDOW);
        reads
            .iter()
            .filter(|r| r.bridge == bridge)
            .map(|r| (r.from, r.reply_to.clone()))
            .collect()
    };
    TELLING_ASKERS.set(true);
    for (from, reply_to) in askers {
        reply_to(from, m.clone());
    }
    TELLING_ASKERS.set(false);
}

/// A MIDI port that refuses a frame: the frame has left its sender's message, so the fault
/// goes to the declared clients and to the authors of the reads in progress.
pub(crate) fn midi_send_fault(send_osc: &SendOsc, e: impl std::fmt::Display) {
    Answer::broadcast(send_osc).fault("midi out", format!("MIDI send refused: {e}"));
}

/// The output queue of a device: messages wait here with the pause that precedes each, so the
/// thread that receives never sleeps. Two consecutive messages leave separated by the longer of
/// the pause of the second and the interval of `rate_limit_hz`: they do not add.
pub struct OutQueue<F: FnMut(&[u8])> {
    interval: Duration,
    sink: F,
    waiting: VecDeque<Paced>,
    last: Option<Instant>,
}

impl<F: FnMut(&[u8])> OutQueue<F> {
    pub fn new(rate_hz: u32, sink: F) -> Self {
        let interval = if rate_hz > 0 {
            Duration::from_micros(1_000_000 / rate_hz as u64)
        } else {
            Duration::ZERO
        };
        Self {
            interval,
            sink,
            waiting: VecDeque::new(),
            last: None,
        }
    }

    pub fn push(&mut self, message: Paced) {
        self.waiting.push_back(message);
    }

    /// Send what waits, in order, each after the wait it owes since the message before.
    pub fn drain(&mut self, clock: &mut dyn Clock) {
        while let Some(m) = self.waiting.pop_front() {
            let owed = m
                .pause
                .unwrap_or(Duration::ZERO)
                .max(if self.last.is_some() {
                    self.interval
                } else {
                    Duration::ZERO
                });
            if let Some(last) = self.last {
                let wait = owed.saturating_sub(last.elapsed());
                if !wait.is_zero() {
                    clock.sleep(wait);
                }
            } else if !owed.is_zero() {
                clock.sleep(owed);
            }
            (self.sink)(&m.bytes);
            self.last = Some(Instant::now());
        }
    }
}

/// Serve `rx` on a thread: every message that arrives goes through an `OutQueue` to `conn`.
pub(crate) fn spawn_out_queue(
    mut conn: MidiOutputConnection,
    rx: Receiver<Paced>,
    rate_hz: u32,
    send_osc: SendOsc,
) {
    std::thread::spawn(move || {
        let mut queue = OutQueue::new(rate_hz, move |b: &[u8]| {
            if let Err(e) = conn.send(b) {
                midi_send_fault(&send_osc, e);
            }
        });
        while let Ok(first) = rx.recv() {
            queue.push(first);
            while let Ok(m) = rx.try_recv() {
                queue.push(m);
            }
            queue.drain(&mut SystemClock);
        }
    });
}

pub fn handle_midi_in(
    msg: &[u8],
    dev: &Arc<Device>,
    send: &Arc<dyn Fn(OscMessage) + Send + Sync>,
    routes: &Arc<Mutex<DynamicRoutes>>,
    scripts: &ScriptCell,
) {
    // What the device says goes to the declared clients and to the authors of the reads in progress.
    let emit = |m: OscMessage| {
        tell_askers(send, &m);
        send(m);
    };
    // Dynamic-route fast path: reconfigurable controllers (Electra).
    if let Some(osc_msg) = try_dynamic_cc_in(routes, msg) {
        emit(osc_msg);
        return;
    }

    if msg.first() == Some(&0xF0) {
        // The device's identity reply, the same address whatever its maker.
        if let Some(m) = crate::programs::identity_reply(dev, msg) {
            emit(m);
            return;
        }
        // Attempt to match one of the reply patterns
        for rp in dev.replies.iter().flatten() {
            if let Some(bindings) =
                match_reply(msg, dev, rp.match_frame.as_deref().unwrap_or_default())
            {
                // Optional reply.script: lets drivers update state (e.g.
                // ob.set_current_page) in response to device-initiated events.
                // Returning nil from the script drops the OSC emission.
                if rp.script.is_some()
                    && !run_reply_script(rp, &bindings, dev, scripts, &Answer::broadcast(send))
                {
                    return;
                }
                let m = match (&rp.emit, &rp.emit_osc) {
                    (None, Some(address)) => emit_reply_osc(
                        address,
                        rp.emit_args.as_deref(),
                        &dev.device.osc_prefix,
                        &bindings,
                    ),
                    // An `emit` (0.8) says every argument, constants included.
                    _ => {
                        let Some((address, args)) = emitted(rp) else {
                            return;
                        };
                        emit_osc_reply_typed(
                            &address,
                            Some(&args),
                            &dev.device.osc_prefix,
                            &numbers(&bindings),
                        )
                    }
                };
                record_received_value(scripts, dev, &m);
                emit(m);
                return;
            }
        }
        // Fallback: emit raw hex for power users
        let hex = msg
            .iter()
            .map(|b| format!("{:02X}", b))
            .collect::<Vec<_>>()
            .join(" ");
        emit(OscMessage {
            addr: format!("{}/sysex/raw", dev.device.osc_prefix),
            args: vec![OscType::String(hex)],
        });
        return;
    }
    if let Some(m) = midi_codec::midi_to_osc(msg, dev.midi_in.as_ref(), &dev.device.osc_prefix) {
        emit(m);
    }
}

/// Try to match `msg` against the device's header then `pattern`, closed by F7
/// when the header opens with F0 and the pattern does not write it. Returns the
/// captured bindings if matched.
fn match_reply(msg: &[u8], dev: &Device, pattern: &[osd::FrameToken]) -> Option<Bindings> {
    let mut body = msg.strip_prefix(frame::sysex_header(dev))?;
    if frame::sysex_header(dev).first() == Some(&0xF0)
        && pattern.last() != Some(&osd::FrameToken::Byte(0xF7))
    {
        body = body.strip_suffix(&[0xF7])?;
    }
    if body.len() != pattern.len() {
        return None;
    }
    let mut b = Bindings::new();
    for (pat, byte) in pattern.iter().zip(body.iter()) {
        match pat {
            osd::FrameToken::Byte(l) => {
                if l != byte {
                    return None;
                }
            }
            osd::FrameToken::Part(osd::FramePart::Capture(name)) => b.set_u7(name, *byte),
            osd::FrameToken::Part(osd::FramePart::Any) => {}
            // A checksum is not verified on what the device sends: any byte stands for it.
            osd::FrameToken::Part(osd::FramePart::Checksum { .. }) => {}
            // 0.4 names the byte in a `{name}` string.
            osd::FrameToken::Placeholder(ph) => {
                let inner = ph.trim_matches(|c| c == '{' || c == '}');
                b.set_u7(inner.split(':').next().unwrap_or("").trim(), *byte);
            }
            // Any other element names no byte to match.
            _ => return None,
        }
    }
    Some(b)
}

/// The numbers a SysEx reply captured, as OSC values.
fn numbers(bindings: &Bindings) -> HashMap<String, OscType> {
    bindings
        .0
        .iter()
        .filter_map(|(name, v)| {
            let n = match v {
                Value::U7(n) => i32::from(*n),
                Value::U14(n) => i32::from(*n),
                Value::S32(n) => *n,
                Value::Bytes(_) => return None,
            };
            Some((name.clone(), OscType::Int(n)))
        })
        .collect()
}

fn emit_reply_osc(
    tpl: &Address,
    emit_args: Option<&[Scalar]>,
    prefix: &str,
    bindings: &Bindings,
) -> OscMessage {
    let (tpl, emit_args) = reply_parts(tpl, emit_args);
    let addr = prefixed(prefix, &address_text(&tpl));
    let mut args = Vec::new();
    for a in &emit_args {
        let (Scalar::Capture(key) | Scalar::Arg(key)) = a else {
            continue;
        };
        if let Some(Value::U7(v)) = bindings.get(key) {
            args.push(OscType::Int(*v as i32));
        } else if let Some(Value::U14(v)) = bindings.get(key) {
            args.push(OscType::Int(*v as i32));
        }
    }
    OscMessage { addr, args }
}

// ---- Command dispatch ----

pub struct CommandHandler {
    pub cmd: Command,
    pub pattern_parts: Vec<Part>,
}

pub enum Part {
    Literal(String),
    Capture(String),
}

pub fn parse_osc_tpl(tpl: &str) -> Vec<Part> {
    let mut out = Vec::new();
    let mut rest = tpl;
    while let Some(open) = rest.find('{') {
        if open > 0 {
            out.push(Part::Literal(rest[..open].to_string()));
        }
        if let Some(close) = rest[open..].find('}') {
            let name = rest[open + 1..open + close].to_string();
            out.push(Part::Capture(name));
            rest = &rest[open + close + 1..];
        } else {
            out.push(Part::Literal(rest[open..].to_string()));
            break;
        }
    }
    if !rest.is_empty() {
        out.push(Part::Literal(rest.to_string()));
    }
    out
}

pub fn match_osc_path(parts: &[Part], addr: &str) -> Option<HashMap<String, String>> {
    let mut captures = HashMap::new();
    let mut idx = 0;
    let bytes = addr.as_bytes();
    for (i, p) in parts.iter().enumerate() {
        match p {
            Part::Literal(s) => {
                let lb = s.as_bytes();
                if idx + lb.len() > bytes.len() {
                    return None;
                }
                if &bytes[idx..idx + lb.len()] != lb {
                    return None;
                }
                idx += lb.len();
            }
            Part::Capture(name) => {
                // Capture up to the next literal (or end of string)
                let next_literal = parts.get(i + 1).and_then(|p| {
                    if let Part::Literal(s) = p {
                        Some(s.as_str())
                    } else {
                        None
                    }
                });
                let end = if let Some(lit) = next_literal {
                    let needle = lit.as_bytes();
                    let search = &bytes[idx..];
                    let pos = search.windows(needle.len()).position(|w| w == needle);
                    pos.map(|p| idx + p).unwrap_or(bytes.len())
                } else {
                    bytes.len()
                };
                let captured = std::str::from_utf8(&bytes[idx..end]).ok()?.to_string();
                captures.insert(name.clone(), captured);
                idx = end;
            }
        }
    }
    if idx == bytes.len() {
        Some(captures)
    } else {
        None
    }
}

/// The first handler matching an address wins, so the ones with fewer
/// captures come first: a script's `/param/cutoff` before the norns'
/// `/param/{id}`. Ties keep the driver's order.
pub fn build_command_map(dev: &Device) -> Vec<CommandHandler> {
    let mut cmds: Vec<CommandHandler> = dev
        .commands
        .iter()
        .flatten()
        .map(|c| {
            let full = full_osc_path(dev, &address_text(&c.osc));
            let pattern_parts = parse_osc_tpl(&full);
            CommandHandler {
                cmd: c.clone(),
                pattern_parts,
            }
        })
        .collect();
    cmds.sort_by_key(|h| {
        h.pattern_parts
            .iter()
            .filter(|p| matches!(p, Part::Capture(_)))
            .count()
    });
    cmds
}

pub fn build_param_map(dev: &Device) -> HashMap<String, ParamEntry> {
    let mut m = HashMap::new();
    if let Some(pt) = &dev.params {
        for e in &pt.entries {
            m.insert(full_osc_path(dev, &e.osc), e.clone());
        }
    }
    m
}

pub fn build_cc_param_map(dev: &Device) -> HashMap<String, (CcEntry, u8)> {
    let mut m = HashMap::new();
    if let Some(cct) = &dev.cc_params {
        let default_ch = cct.channel.unwrap_or(0);
        for e in &cct.entries {
            let ch = e.channel.unwrap_or(default_ch);
            m.insert(full_osc_path(dev, &e.osc), (e.clone(), ch));
        }
    }
    m
}

pub type SendOsc = Arc<dyn Fn(OscMessage) + Send + Sync>;

/// Answers one OSC message to the address it came from (not to every client).
pub type ReplyTo = Arc<dyn Fn(SocketAddr, OscMessage) + Send + Sync>;

/// The route back to a UDP sender: the bridge's own OSC socket.
/// A declared client (`--osc-client`) already hears what the bridge broadcasts, so it is not answered twice.
pub(crate) fn udp_reply_to(sock: UdpSocket, declared: Vec<SocketAddr>) -> ReplyTo {
    Arc::new(move |to, m| {
        if declared.contains(&to) {
            return;
        }
        if let Ok(bytes) = rosc::encoder::encode(&OscPacket::Message(m)) {
            let _ = sock.send_to(&bytes, to);
        }
    })
}

/// The route back to a WebSocket peer: its own connection.
pub(crate) fn ws_reply_to(clients: Option<crate::ws::WsClients>) -> ReplyTo {
    Arc::new(move |to, m| {
        // What the askers of a read are told is broadcast too: a WebSocket client has it there.
        if TELLING_ASKERS.get() {
            return;
        }
        if let (Some(w), Ok(bytes)) = (&clients, rosc::encoder::encode(&OscPacket::Message(m))) {
            w.send_to(to, &bytes);
        }
    })
}

/// Where the faults of one message go: to its sender when it has a real one, else to the
/// declared clients through `send_osc` (as `/bridge/status` is).
pub(crate) struct Answer<'a> {
    send_osc: &'a SendOsc,
    reply_to: Option<&'a ReplyTo>,
    from: SocketAddr,
}

impl<'a> Answer<'a> {
    pub(crate) fn new(send_osc: &'a SendOsc, reply_to: &'a ReplyTo, from: SocketAddr) -> Self {
        Self {
            send_osc,
            reply_to: Some(reply_to),
            from,
        }
    }

    /// A message with no sender (an incoming MIDI message): faults are broadcast.
    fn broadcast(send_osc: &'a SendOsc) -> Self {
        Self {
            send_osc,
            reply_to: None,
            from: SocketAddr::from(([0, 0, 0, 0], 0)),
        }
    }

    /// `/bridge/fault <address> <reason>`; the standard error repeats it.
    pub(crate) fn fault(&self, addr: &str, reason: impl std::fmt::Display) {
        let reason = reason.to_string();
        eprintln!("  [{}] {addr}: {reason}", self.from);
        let m = OscMessage {
            addr: "/bridge/fault".into(),
            args: vec![OscType::String(addr.to_string()), OscType::String(reason)],
        };
        match self.reply_to {
            Some(reply_to) if !self.from.ip().is_unspecified() => reply_to(self.from, m),
            _ => {
                if self.reply_to.is_none() {
                    tell_askers(self.send_osc, &m);
                }
                (self.send_osc)(m);
            }
        }
    }
}

/// Handle each message of `pkt` in order with `handle`; a `/bridge/sync <id…>` is not handled
/// but, once the whole packet is, answered `/bridge/done <id…>` to the sender (never to a
/// message with no real sender). The acknowledgement is asked for, never sent unasked.
pub(crate) fn each_message_then_sync(
    pkt: OscPacket,
    reply_to: &ReplyTo,
    from: SocketAddr,
    mut handle: impl FnMut(OscMessage),
) {
    fn walk(pkt: OscPacket, handle: &mut dyn FnMut(OscMessage), syncs: &mut Vec<Vec<OscType>>) {
        match pkt {
            OscPacket::Message(m) if m.addr == "/bridge/sync" => syncs.push(m.args),
            OscPacket::Message(m) => handle(m),
            OscPacket::Bundle(b) => {
                for p in b.content {
                    walk(p, handle, syncs);
                }
            }
        }
    }
    let mut syncs = Vec::new();
    walk(pkt, &mut handle, &mut syncs);
    if from.ip().is_unspecified() {
        return;
    }
    for args in syncs {
        reply_to(
            from,
            OscMessage {
                addr: "/bridge/done".into(),
                args,
            },
        );
    }
}

/// Per-device dispatch state shared between the single-device runtime and
/// the orchestrator (multi-device). Lets the orchestrator reuse the full
/// dispatch pipeline (commands, params, cc_params, custom_commands) instead
/// of the previous perf-MIDI-only subset.
pub struct DeviceDispatch {
    pub device: Arc<Device>,
    pub cmds: Vec<CommandHandler>,
    pub params: HashMap<String, ParamEntry>,
    pub cc_params: HashMap<String, (CcEntry, u8)>,
    pub routes: Arc<Mutex<DynamicRoutes>>,
    pub scripts: ScriptCell,
    pub tx: Sender<Paced>,
}

impl DeviceDispatch {
    pub fn build(device: Device, tx: Sender<Paced>) -> Self {
        let dev = Arc::new(device);
        let cmds = build_command_map(&dev);
        let params = build_param_map(&dev);
        let cc_params = build_cc_param_map(&dev);
        let routes = DynamicRoutes::handle();
        let scripts: ScriptCell = Arc::new(OnceLock::new());
        if device_uses_scripting(&dev) {
            if let Ok(e) = ScriptEngine::new_with_routes_for_device(routes.clone(), &dev) {
                let _ = scripts.set(Mutex::new(e));
            }
        }
        Self {
            device: dev,
            cmds,
            params,
            cc_params,
            routes,
            scripts,
            tx,
        }
    }
}

/// The MIDI messages `msg` would send to `device`, without opening a port:
/// the full dispatch pipeline (commands, params, CC/NRPN, triggers, scripts)
/// writing into a queue that is read back. Used by the relay, where the
/// hardware is on another machine.
pub fn encode(device: Device, msg: OscMessage) -> Vec<Vec<u8>> {
    let (tx, rx): (Sender<Paced>, Receiver<Paced>) = bounded(1024);
    let state = DeviceDispatch::build(device, tx);
    let discard: SendOsc = Arc::new(|_| {});
    let nobody: ReplyTo = Arc::new(|_, _| {});
    dispatch_to_device(
        &state,
        msg,
        &discard,
        &nobody,
        SocketAddr::from(([0, 0, 0, 0], 0)),
    );
    rx.try_iter().map(|p| p.bytes).collect()
}

/// Public dispatch entry point used by the orchestrator. For MIDI/SysEx
/// devices: runs the full command / param / cc_param / midi_out pipeline
/// just like the single-device runtime. A fault goes to `from` through
/// `reply_to` (to the clients through `send_osc` when `from` is no real sender).
pub fn dispatch_to_device(
    state: &DeviceDispatch,
    msg: OscMessage,
    send_osc: &SendOsc,
    reply_to: &ReplyTo,
    from: SocketAddr,
) {
    handle_message(msg, state, send_osc, reply_to, from);
}

/// One packet (a message or a bundle) for a device: each message in order, then the
/// `/bridge/done` of each `/bridge/sync` the packet carried, after the faults.
pub fn dispatch_packet_to_device(
    state: &DeviceDispatch,
    pkt: OscPacket,
    send_osc: &SendOsc,
    reply_to: &ReplyTo,
    from: SocketAddr,
) {
    each_message_then_sync(pkt, reply_to, from, |m| {
        if m.addr == unconfirmed::UNCONFIRMED {
            let held = unconfirmed::deferring(send_osc);
            unconfirmed::run(m, send_osc, reply_to, from, |m| {
                handle_message(m, state, &held, reply_to, from)
            });
        } else {
            handle_message(m, state, send_osc, reply_to, from);
        }
    });
}

/// Per-device dispatch state for an OSC-transport (software) device — the
/// orchestrator equivalent of what the single-device OSC runtime keeps. Lets the
/// orchestrator host hardware (MIDI) and software (OSC) devices side by side.
pub struct OscDeviceHandle {
    pub device: Arc<Device>,
    pub cmds: Vec<CommandHandler>,
    pub target_sock: Arc<UdpSocket>,
    pub target_addr: SocketAddr,
}

impl OscDeviceHandle {
    /// Build the handle: resolve the OSC target from `device.transport`,
    /// open the send socket, pre-compute the command map. Does NOT open the
    /// reply listener or fire subscriptions — the caller owns those so it
    /// can pass its own (route-aware) `send_osc`.
    pub fn build(device: Device) -> Result<Self> {
        let dev = Arc::new(device);
        let transport = dev
            .device
            .transport
            .as_ref()
            .ok_or_else(|| anyhow!("OSC device requires device.transport block"))?;
        let host = transport.host.as_deref().unwrap_or("127.0.0.1");
        let port = transport
            .port
            .ok_or_else(|| anyhow!("OSC device requires device.transport.port"))?;
        let target_addr: SocketAddr = format!("{host}:{port}")
            .parse()
            .with_context(|| format!("invalid OSC target {host}:{port}"))?;
        let target_sock = Arc::new(UdpSocket::bind("0.0.0.0:0")?);
        let cmds = build_command_map(&dev);
        Ok(Self {
            device: dev,
            cmds,
            target_sock,
            target_addr,
        })
    }
}

/// Public dispatch entry point for OSC-transport devices in the orchestrator.
pub fn dispatch_osc_to_device(
    handle: &OscDeviceHandle,
    msg: OscMessage,
    send_osc: &SendOsc,
    reply_to: &ReplyTo,
    from: SocketAddr,
) {
    handle_osc_message(
        msg,
        &handle.device,
        &handle.cmds,
        (&handle.target_sock, handle.target_addr),
        send_osc,
        reply_to,
        from,
    );
}

fn handle_message(
    msg: OscMessage,
    state: &DeviceDispatch,
    send_osc: &SendOsc,
    reply_to: &ReplyTo,
    from: SocketAddr,
) {
    let DeviceDispatch {
        device: dev,
        cmds,
        params,
        cc_params,
        routes,
        scripts,
        tx,
    } = state;
    let ans = &Answer::new(send_osc, reply_to, from);
    // /bridge/status — RPC-style health check; emit one reply per device.
    if msg.addr == "/bridge/status" {
        for reply in bridge_status_replies(std::slice::from_ref(dev.as_ref())) {
            send_osc(reply);
        }
        return;
    }

    // /bridge/docs — integration guide fetch. Returns one reply per device
    // that has a companion .md loaded. The full markdown text is carried
    // in a single string arg — clients (Kanopi, LLM agents) can parse it.
    if msg.addr == "/bridge/docs" {
        for reply in loaded_docs_replies(std::slice::from_ref(dev.as_ref())) {
            send_osc(reply);
        }
        return;
    }

    // Scripted custom_commands (preset upload, dynamic-route init,
    // introspection). Matched on exact full OSC path.
    for cc in dev.custom_commands.iter().flatten() {
        let full = full_osc_path(dev, &cc.osc);
        if msg.addr == full {
            run_custom_command(cc, &msg, dev, scripts, tx, ans);
            return;
        }
    }

    // Dynamic routes (reconfigurable controllers): semantic OSC addr → CC.
    match dynamic_out(routes, &msg) {
        Some(Ok(bytes)) => return enqueue(tx, bytes, &msg.addr, ans),
        Some(Err(e)) => return ans.fault(&msg.addr, e),
        None => {}
    }

    // The same addresses on every device: identity, program recall and dump.
    match crate::programs::uniform_osc(dev, &msg.addr, &msg.args) {
        Some(Ok(frames)) => {
            for f in frames {
                enqueue_paced(tx, f, &msg.addr, ans);
            }
            return;
        }
        Some(Err(e)) => {
            ans.fault(&msg.addr, e);
            return;
        }
        None => {}
    }

    // Performance MIDI out (midi_out section enables these routes), for the addresses the
    // driver does not write in full.
    if let Some(mo) = dev
        .midi_out
        .as_ref()
        .filter(|_| !writes_in_full(dev, &msg.addr))
    {
        match try_midi_out(&msg, mo, &dev.device.osc_prefix) {
            Some(Ok(bytes)) => return enqueue(tx, bytes, &msg.addr, ans),
            Some(Err(e)) => return ans.fault(&msg.addr, e),
            None => {}
        }
    }

    // Named note triggers (drum machines, samplers).
    match trigger_note_on(dev, &msg) {
        Some(Ok(bytes)) => {
            enqueue(tx, bytes, &msg.addr, ans);
            return;
        }
        Some(Err(e)) => {
            ans.fault(&msg.addr, format!("trigger: {e}"));
            return;
        }
        None => {}
    }

    // Try CC-param match (pure MIDI, no SysEx)
    if let Some((entry, default_ch)) = cc_params.get(&msg.addr) {
        let sent = || -> Result<Vec<Vec<u8>>, String> {
            let v = msg.args.first().ok_or("this address needs a value")?;
            // The value in the reference scale, read once: a transform runs once.
            let mut referenced = None;
            let mut on = |way: &Way| -> Result<i64, String> {
                let val = match referenced {
                    Some(val) => val,
                    None => {
                        let Some(scale) = entry.reference_scale() else {
                            // `osd` says why the scale is unknown.
                            return Err(entry
                                .in_way(0, way)
                                .err()
                                .map_or_else(|| "no known scale".into(), |e| e.to_string()));
                        };
                        let transform = entry.transform.as_ref();
                        *referenced
                            .insert(entry_value(scripts, transform, v, scale, &msg.addr, ans)?)
                    }
                };
                entry.in_way(val, way).map_err(|e| e.to_string())
            };
            let value = Carried {
                received: osc_to_string(v),
                on: &mut on,
            };
            let way = sendable_way(&entry.ways, &CONTROL_KINDS, Some(value))?;
            control_messages(way, *default_ch, on(way)?, &msg.args)
        };
        match sent() {
            Ok(frames) => {
                for f in frames {
                    enqueue(tx, f, &msg.addr, ans);
                }
            }
            Err(e) => ans.fault(&msg.addr, e),
        }
        return;
    }

    // Try direct param match
    if let Some(entry) = params.get(&msg.addr) {
        let Some(v) = msg.args.first() else {
            return ans.fault(&msg.addr, "this address needs a value");
        };
        let Some(pt) = &dev.params else { return };
        let way = match sendable_way(&entry.ways, &["sysex"], None) {
            Ok(way) => way,
            Err(e) => return ans.fault(&msg.addr, e),
        };
        let Some(scale) = entry.reference_scale() else {
            return ans.fault(&msg.addr, "no known scale");
        };
        // A transform takes the number received; the scale judges what it gives.
        let v = match &entry.transform {
            Some(_) => {
                match entry_value(scripts, entry.transform.as_ref(), v, scale, &msg.addr, ans) {
                    Ok(t) => OscType::Long(t),
                    Err(e) => return ans.fault(&msg.addr, e),
                }
            }
            None => v.clone(),
        };
        match frame::bindings_for_param_set(pt, entry, way, &v) {
            Ok(b) => match param_frame(dev, pt.set_frame.as_deref(), "set_frame", &b) {
                Ok(frm) => enqueue(tx, frm, &msg.addr, ans),
                Err(e) => ans.fault(&msg.addr, format!("build_frame: {}: {e}", dev.device.name)),
            },
            Err(e) => ans.fault(&msg.addr, format!("coerce: {e}")),
        }
        return;
    }

    // Try command match
    for h in cmds {
        if let Some(caps) = match_osc_path(&h.pattern_parts, &msg.addr) {
            match dispatch_command(&h.cmd, &caps, &msg.args, dev) {
                Ok((frm, slots)) => {
                    record_sent_value(scripts, &h.cmd, &msg.args);
                    let built_len = frm.len();
                    if let Some(post) =
                        maybe_run_cmd_script(scripts, &h.cmd, frm, &dev.device.name, &msg.addr, ans)
                    {
                        match finish_cmd_checksums(dev, &h.cmd, built_len, post, &slots) {
                            Ok(post) => enqueue(tx, post, &msg.addr, ans),
                            Err(e) => ans.fault(&msg.addr, e),
                        }
                    }
                }
                Err(e) => ans.fault(&msg.addr, e),
            }
            return;
        }
    }

    // Special: raw sysex passthrough
    let raw = full_osc_path(dev, "/raw/syx");
    if msg.addr == raw {
        if let Some(OscType::String(s)) = msg.args.first() {
            match crate::librarian::parse_one_sysex(s) {
                Ok(bytes) => enqueue(tx, bytes, &msg.addr, ans),
                Err(e) => ans.fault(&msg.addr, e.to_string()),
            }
            return;
        }
    }

    // Param-value GET convenience: `/xxx/param/get` with 4 u7 args
    let get_addr = full_osc_path(dev, "/param/get");
    if msg.addr == get_addr && msg.args.len() >= 4 {
        if let Some(pt) = &dev.params {
            let mut b = Bindings::new();
            for (name, a) in ["pr", "p", "c", "r"].into_iter().zip(&msg.args) {
                match args::index(a, [0, 127], name) {
                    Ok(n) => b.set_u7(name, n as u8),
                    Err(e) => return ans.fault(&msg.addr, e),
                }
            }
            match param_frame(dev, pt.get_frame.as_deref(), "get_frame", &b) {
                Ok(frm) => {
                    note_read(send_osc, reply_to, from);
                    enqueue(tx, frm, &msg.addr, ans);
                    return;
                }
                Err(e) => {
                    ans.fault(&msg.addr, format!("build_frame: {}: {e}", dev.device.name));
                    return;
                }
            }
        }
    }

    ans.fault(&msg.addr, "unknown address");
}

/// Whether playing `addr` on this device may change what it keeps in memory: anything but channel
/// messages (note, controller, NRPN, RPN, program, bend, pressure). Judged on the way the address
/// takes in `handle_message`, before any byte exists; what it cannot tell, it counts as writing.
pub(crate) fn may_overwrite(state: &DeviceDispatch, addr: &str) -> bool {
    let dev = state.device.as_ref();
    let is = |osc: &str| full_osc_path(dev, osc) == addr;
    if dev.custom_commands.iter().flatten().any(|c| is(&c.osc)) {
        return true;
    }
    if state
        .routes
        .lock()
        .is_ok_and(|r| r.lookup_osc(addr).is_some())
    {
        return false;
    }
    if is(crate::programs::IDENTITY) {
        return false;
    }
    if let Some(p) = &dev.programs {
        if is(crate::programs::RECALL) {
            let channel_only = |frames: &[Vec<osd::FrameToken>]| {
                frames.iter().all(|f| {
                    matches!(f.first(), Some(osd::FrameToken::Byte(b)) if *b < 0xF0)
                        && !f.iter().any(|t| matches!(t, osd::FrameToken::Byte(0xF0)))
                })
            };
            return crate::device::kept(&p.recall_script).is_some()
                || !channel_only(crate::device::kept_list(&p.before))
                || !channel_only(crate::device::kept_list(&p.after));
        }
    }
    let performance = dev.midi_out.is_some()
        && !writes_in_full(dev, addr)
        && under_prefix(addr, &dev.device.osc_prefix).is_some_and(|rel| {
            rel.starts_with("/cc/") || PERFORMANCE_ROUTES.iter().any(|r| r.path == rel)
        });
    if performance
        || dev
            .triggers
            .iter()
            .flat_map(|t| &t.entries)
            .any(|t| is(&t.osc))
        || state.cc_params.contains_key(addr)
    {
        return false;
    }
    if state.params.contains_key(addr) {
        return true;
    }
    state
        .cmds
        .iter()
        .find(|h| match_osc_path(&h.pattern_parts, addr).is_some())
        .is_none_or(|h| {
            h.cmd.script.is_some()
                || frame::sysex_header(dev).contains(&0xF0)
                || h.cmd
                    .frame
                    .iter()
                    .flatten()
                    .any(|t| matches!(t, osd::FrameToken::Byte(0xF0)))
                || h.cmd
                    .args
                    .iter()
                    .flatten()
                    .any(|a| a.ty == osd::ArgType::String)
        })
}

/// The message of a parameter, from the frame `name` of `params`; an empty one
/// gives none.
fn param_frame(
    dev: &Device,
    tokens: Option<&[osd::FrameToken]>,
    name: &str,
    b: &Bindings,
) -> Result<Vec<u8>> {
    let Some(tokens) = tokens.filter(|t| !t.is_empty()) else {
        anyhow::bail!("the sheet gives no message: `{name}` is empty");
    };
    frame::build_frame(dev, tokens, b)
}

fn dispatch_command(
    cmd: &Command,
    caps: &HashMap<String, String>,
    args: &[OscType],
    dev: &Device,
) -> Result<(Vec<u8>, Vec<frame::ChecksumSlot>)> {
    let origin = |e: anyhow::Error| {
        anyhow::anyhow!(
            "{}: {}: {e}",
            dev.device.name,
            full_osc_path(dev, &address_text(&cmd.osc))
        )
    };
    if let Some(why) = crate::device::no_message(dev, cmd) {
        return Err(origin(anyhow::anyhow!(
            "the sheet gives this command no message: {why}"
        )));
    }
    let mut b = Bindings::new();

    // Bind captured path parts: a number in the range of the argument of its name,
    // else 0 to 127; any other text as it is.
    for (k, v) in caps {
        let spec = cmd.args.iter().flatten().find(|a| &a.name == k);
        match v.parse::<i64>() {
            Ok(n) if spec.is_none_or(|s| s.ty != osd::ArgType::String) => {
                let value = match spec {
                    Some(spec) => frame::coerce_arg(spec, &OscType::Long(n))?,
                    None => {
                        Value::U7(args::within(n, [0, 127], k).map_err(anyhow::Error::msg)? as u8)
                    }
                };
                b.0.insert(k.clone(), value);
            }
            _ => b.set_bytes(k, v.as_bytes().to_vec()),
        }
    }

    // Bind declared args — maintain a separate counter for OSC args because
    // some arg names are pre-bound from URL path captures.
    let mut osc_idx = 0usize;
    for spec in cmd.args.iter().flatten() {
        if b.get(&spec.name).is_some() {
            continue;
        } // already bound by URL capture
        match args.get(osc_idx) {
            Some(a) => {
                let v = frame::coerce_arg(spec, a)?;
                b.0.insert(spec.name.clone(), v);
                osc_idx += 1;
            }
            None => {
                // Apply default if present
                if let Some(default) = &spec.default {
                    let default_osc = match default {
                        serde_json::Value::String(s) => OscType::String(s.clone()),
                        serde_json::Value::Number(n) => {
                            OscType::Int(n.as_i64().unwrap_or(0) as i32)
                        }
                        serde_json::Value::Bool(b) => OscType::Bool(*b),
                        _ => OscType::Int(0),
                    };
                    let v = frame::coerce_arg(spec, &default_osc)?;
                    b.0.insert(spec.name.clone(), v);
                } else {
                    anyhow::bail!("missing arg {} for {}", spec.name, address_text(&cmd.osc));
                }
            }
        }
    }

    // Evaluate pre-bindings (simple expression engine)
    for pb in cmd.pre.iter().flatten() {
        let v = eval_pre(&pb.expr, &b)?;
        b.set_u7(&pb.bind, v);
    }

    let frame_tokens = cmd.frame.as_deref().unwrap_or_default();
    if cmd.script.is_some() {
        return frame::build_frame_deferred(dev, frame_tokens, &b).map_err(origin);
    }
    frame::build_frame(dev, frame_tokens, &b)
        .map(|f| (f, Vec::new()))
        .map_err(origin)
}

/// Compute the checksums a command's frame left for after its script, over the
/// script's final bytes; a script that changed the frame's length is refused.
fn finish_cmd_checksums(
    dev: &Device,
    cmd: &Command,
    built_len: usize,
    mut frame: Vec<u8>,
    slots: &[frame::ChecksumSlot],
) -> Result<Vec<u8>> {
    if slots.is_empty() {
        return Ok(frame);
    }
    let origin = || {
        format!(
            "{}: {}",
            dev.device.name,
            full_osc_path(dev, &address_text(&cmd.osc))
        )
    };
    if frame.len() != built_len {
        anyhow::bail!("{}: script changed the frame from {built_len} to {} bytes; a command with a checksum keeps its length", origin(), frame.len());
    }
    frame::finish_checksums(&mut frame, slots).map_err(|e| anyhow::anyhow!("{}: {e}", origin()))?;
    Ok(frame)
}

/// The value of a `pre` expression: a tree of OSD 0.5 (`add`, `sub` and
/// `mul` bounded to 0..127, comparisons 0 or 1, `if` on a condition not 0), or
/// a 0.4 expression string.
fn eval_pre(expr: &osd::Expr, b: &Bindings) -> Result<u8> {
    use osd::{BinOp, Expr};
    Ok(match expr {
        Expr::Text(s) => eval_expr(s, b)?,
        Expr::Literal(n) => *n,
        Expr::Arg(name) => match b.get(name) {
            Some(Value::U7(v)) => *v,
            Some(Value::U14(v)) => (*v & 0x7F) as u8,
            _ => anyhow::bail!("unknown identifier in expr: '{name}'"),
        },
        Expr::Binary(op, l, r) => {
            let (l, r) = (eval_pre(l, b)? as i64, eval_pre(r, b)? as i64);
            match op {
                BinOp::Add => (l + r).clamp(0, 127) as u8,
                BinOp::Sub => (l - r).clamp(0, 127) as u8,
                BinOp::Mul => (l * r).clamp(0, 127) as u8,
                BinOp::Gt => (l > r) as u8,
                BinOp::Lt => (l < r) as u8,
                BinOp::Eq => (l == r) as u8,
                BinOp::Ne => (l != r) as u8,
            }
        }
        Expr::If(c, t, e) => {
            if eval_pre(c, b)? != 0 {
                eval_pre(t, b)?
            } else {
                eval_pre(e, b)?
            }
        }
    })
}

/// Extremely limited expression evaluator supporting `name + N`, `name - N`,
/// `name * N`, `name > N ? X : Y` — enough for our declared pre-binds.
fn eval_expr(expr: &str, b: &Bindings) -> Result<u8> {
    let expr = expr.trim();
    // ternary: `cond ? a : b`
    if let Some(q) = expr.find('?') {
        if let Some(c) = expr.find(':') {
            let cond = expr[..q].trim();
            let t = expr[q + 1..c].trim();
            let f = expr[c + 1..].trim();
            let cv = eval_expr(cond, b)?;
            return if cv != 0 {
                eval_expr(t, b)
            } else {
                eval_expr(f, b)
            };
        }
    }
    // compare: `X > Y`, `X == Y` -> 0 or 1
    for op in [" > ", " < ", " == ", " != "] {
        if let Some(idx) = expr.find(op) {
            let l = eval_expr(expr[..idx].trim(), b)? as i64;
            let r = eval_expr(expr[idx + op.len()..].trim(), b)? as i64;
            let v = match op.trim() {
                ">" => (l > r) as u8,
                "<" => (l < r) as u8,
                "==" => (l == r) as u8,
                "!=" => (l != r) as u8,
                _ => 0,
            };
            return Ok(v);
        }
    }
    // additive: a+b / a-b, split at the last operator so a chain reads from the left
    let binary = |(i, c): &(usize, char)| {
        matches!(c, '+' | '-')
            && expr[..*i]
                .trim_end()
                .chars()
                .next_back()
                .is_some_and(|p| !"+-*".contains(p))
    };
    if let Some((idx, op)) = expr.char_indices().rev().find(binary) {
        let l = eval_expr(expr[..idx].trim(), b)? as i64;
        let r = eval_expr(expr[idx + 1..].trim(), b)? as i64;
        let v = if op == '+' { l + r } else { l - r };
        return Ok(v.clamp(0, 127) as u8);
    }
    // multiplicative
    if let Some(idx) = expr.find('*') {
        let l = eval_expr(expr[..idx].trim(), b)? as i64;
        let r = eval_expr(expr[idx + 1..].trim(), b)? as i64;
        return Ok((l * r).clamp(0, 127) as u8);
    }
    // numeric literal?
    if let Ok(n) = expr.parse::<i64>() {
        return Ok(n.clamp(0, 127) as u8);
    }
    // otherwise a binding name
    match b.get(expr) {
        Some(Value::U7(v)) => Ok(*v),
        Some(Value::U14(v)) => Ok((*v & 0x7F) as u8),
        _ => anyhow::bail!("unknown identifier in expr: '{expr}'"),
    }
}

/// The value of an entry: the number received, through its transform when it
/// has one, within `scale`.
fn entry_value(
    cell: &ScriptCell,
    transform: Option<&String>,
    v: &OscType,
    scale: [i64; 2],
    addr: &str,
    ans: &Answer,
) -> Result<i64, String> {
    if transform.is_none() {
        return args::value(v, scale, "value");
    }
    let received = args::value(v, [i64::MIN, i64::MAX], "value")?;
    args::within(
        apply_transform(cell, transform, received, addr, ans),
        scale,
        "transformed value",
    )
}

/// The kinds of way a control of `cc_params` is sent by.
const CONTROL_KINDS: [&str; 5] = ["cc", "nrpn", "rpn", "pBend", "chPress"];

/// The messages that send `value` (already in the scale of
/// `way`) by a way of `CONTROL_KINDS`: a Pitch Bend, a Channel Pressure, a CC
/// (+ its second CC), or a parameter number (NRPN 99/98 or RPN 101/100) then data
/// entry 6 (+38). A Pitch Bend is 14 bits, a Channel Pressure 7; a CC of two numbers
/// and an NRPN or RPN of `value_bits` 14 send two data bytes, any other way one. A value the
/// width does not hold is refused. A value of a range with a negative minimum goes
/// in two's complement on that width; a Pitch Bend and a Channel Pressure refuse
/// such a range. `args` is the OSC call: value,
/// then the NRPN LSB for a way with `nrpn_lsb_range`, then an optional channel.
fn control_messages(
    way: &Way,
    default_ch: u8,
    value: i64,
    args: &[OscType],
) -> Result<Vec<Vec<u8>>, String> {
    let block = way.nrpn_lsb_range;
    let ch = match args.get(if block.is_some() { 2 } else { 1 }) {
        Some(a) => args::index(a, [0, 15], "channel")? as u8,
        None => default_ch,
    };
    let ch = ch & 0x0F;
    let status = 0xB0 | ch;
    let [min, max] = way
        .scale()
        .ok_or("the width of this way is unknown: it is not sent")?;
    let signed = min < 0;
    if signed && matches!(way.ctrl_type.as_str(), "pBend" | "chPress") {
        return Err(format!(
            "the driver gives no coding for the signed range {min} to {max} of this way"
        ));
    }
    let numbers: Vec<u8> = way
        .ctrl_index
        .iter()
        .flatten()
        .map(|n| (*n & 0x7F) as u8)
        .collect();
    let wide = match way.ctrl_type.as_str() {
        "pBend" => true,
        "chPress" => false,
        "cc" => numbers.len() == 2,
        _ => way.value_bits == Some(osd::ValueBits::Fourteen),
    };
    let bits: u8 = if wide { 14 } else { 7 };
    let held = if signed {
        -(1 << (bits - 1))..=(1 << (bits - 1)) - 1
    } else {
        0..=(1 << bits) - 1
    };
    if !held.contains(&value) {
        let asked = args.first().map(osc_to_string).unwrap_or_default();
        let (low, high) = held.into_inner();
        return Err(format!(
            "{asked} does not fit this way: {value} on it, outside the {low} to {high} its {bits} bits hold"
        ));
    }
    match way.ctrl_type.as_str() {
        "pBend" => return Ok(vec![pitch_bend(ch, value as u16)]),
        "chPress" => return Ok(vec![channel_pressure(ch, value as u8)]),
        _ => {}
    }
    let msb = if wide {
        ((value >> 7) & 0x7F) as u8
    } else {
        (value as u8) & 0x7F
    };
    let lsb = (value as u8) & 0x7F;
    let (select, number) = match (way.ctrl_type.as_str(), numbers.as_slice()) {
        ("cc", [cc]) => return Ok(vec![vec![status, *cc, msb]]),
        ("cc", [cc, second]) => {
            let mut out = vec![vec![status, *cc, msb]];
            if wide {
                out.push(vec![status, *second, lsb]);
            }
            return Ok(out);
        }
        ("nrpn", [m, l]) => {
            let l = match block {
                Some([lo, hi]) => {
                    let asked = args
                        .get(1)
                        .ok_or(format!("needs its NRPN LSB ({lo}-{hi}) after the value"))?;
                    args::index(asked, [lo, hi], "NRPN LSB")? as u8
                }
                None => *l,
            };
            ((99, 98), (*m, l))
        }
        ("rpn", [m, l]) => ((101, 100), (*m, *l)),
        (kind, _) => return Err(format!("a {kind} way with these numbers cannot be sent")),
    };
    let mut out = vec![
        vec![status, select.0, number.0],
        vec![status, select.1, number.1],
        vec![status, 6, msb],
    ];
    if wide {
        out.push(vec![status, 38, lsb]);
    }
    Ok(out)
}

fn enqueue(tx: &Sender<Paced>, frm: Vec<u8>, addr: &str, ans: &Answer) {
    enqueue_paced(tx, Paced::now(frm), addr, ans);
}

/// What the log calls a frame it sent: SysEx when it opens with 0xF0, else plain MIDI.
pub fn midi_label(bytes: &[u8]) -> &'static str {
    if bytes.first() == Some(&0xF0) {
        "SysEx"
    } else {
        "MIDI"
    }
}

fn enqueue_paced(tx: &Sender<Paced>, frm: Paced, addr: &str, ans: &Answer) {
    if !unconfirmed::holding() {
        return send_frame(tx, frm, addr, ans);
    }
    unconfirmed::judge(&frm.bytes);
    let (tx, addr) = (tx.clone(), addr.to_string());
    let (send_osc, reply_to, from) = (ans.send_osc.clone(), ans.reply_to.cloned(), ans.from);
    unconfirmed::defer(move || {
        let ans = Answer {
            send_osc: &send_osc,
            reply_to: reply_to.as_ref(),
            from,
        };
        send_frame(&tx, frm, &addr, &ans);
    });
}

fn send_frame(tx: &Sender<Paced>, frm: Paced, addr: &str, ans: &Answer) {
    let len = frm.bytes.len();
    let sent = frm.bytes.clone();
    if let Err(e) = tx.try_send(frm) {
        ans.fault(addr, format!("emission queue refused the frame: {e}"));
    } else {
        eprintln!(
            "  [{}] {addr} -> {len} bytes {}",
            ans.from,
            midi_label(&sent)
        );
    }
}

// ---- OSC transport (software drivers: DAW, live coding) ----

/// Drives drivers declared with `device.transport.kind = "osc"`. Skips midir
/// entirely, opens UDP sockets toward the OSC target and (optionally) a reply
/// listener, fires startup `subscriptions`, then loops on the client-facing
/// OSC bind dispatching each incoming command through `Command.forward`.
fn bind_osc(opts: RuntimeOptions) -> Result<BoundRuntime> {
    let dev = Arc::new(opts.device);
    let transport = dev
        .device
        .transport
        .as_ref()
        .ok_or_else(|| anyhow!("OSC driver requires `device.transport` block"))?;
    let host = transport.host.as_deref().unwrap_or("127.0.0.1");
    let port = transport
        .port
        .ok_or_else(|| anyhow!("OSC driver requires `device.transport.port`"))?;
    let target_addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .with_context(|| format!("invalid OSC target {host}:{port}"))?;

    // Bridge → OSC target (commands and subscriptions).
    let target_sock = Arc::new(UdpSocket::bind("0.0.0.0:0")?);

    // Bridge → OSC clients (replies/events fanned out over UDP and WS).
    let ws_clients = opts.ws_bind.as_ref().map(|_| crate::ws::WsClients::new());
    let osc_sock = Arc::new(UdpSocket::bind("0.0.0.0:0")?);
    let clients = opts.osc_clients.clone();
    let sock_cb = osc_sock.clone();
    let ws_cb = ws_clients.clone();
    let send_osc: SendOsc = Arc::new(move |msg| {
        let ws_active = ws_cb.as_ref().is_some_and(|w| w.has_clients());
        if clients.is_empty() && !ws_active {
            return;
        }
        if let Ok(bytes) = rosc::encoder::encode(&OscPacket::Message(msg)) {
            for tgt in &clients {
                let _ = sock_cb.send_to(&bytes, tgt);
            }
            if let Some(w) = &ws_cb {
                w.broadcast(&bytes);
            }
        }
    });

    // Reply listener (OSC target → bridge → clients), if configured.
    if let Some(reply_port) = transport.reply_port {
        let bind = format!("0.0.0.0:{reply_port}");
        let reply_sock =
            UdpSocket::bind(&bind).with_context(|| format!("bind OSC reply socket {bind}"))?;
        let dev_cb = dev.clone();
        let send_osc_cb = send_osc.clone();
        eprintln!("OSC REPLY {bind}");
        std::thread::spawn(move || run_osc_reply_loop(reply_sock, dev_cb, send_osc_cb));
    } else if dev
        .replies
        .iter()
        .flatten()
        .any(|r| r.match_osc.is_some() || r.ways.is_some())
    {
        eprintln!(
            "WARN: device declares OSC replies but no transport.reply_port — they will never fire"
        );
    }

    // One-shot startup subscriptions (e.g. /live/song/start_listen/tempo).
    let empty_bindings: HashMap<String, OscType> = HashMap::new();
    for sub in dev.subscriptions.iter().flatten() {
        if sub.on.is_some_and(|on| on != osd::SubscriptionOn::Startup) {
            continue;
        }
        if let Some(out_msg) = sent_message(sub.forward.as_ref(), sub.ways.as_deref())
            .and_then(|f| build_forward_msg(&f, &empty_bindings))
        {
            send_osc_to_target(&target_sock, target_addr, &out_msg);
            eprintln!("OSC SUB  {} -> {target_addr}", out_msg.addr);
        }
    }

    eprintln!("Device:  {}", dev.device.name);
    for line in crate::device::not_played_lines(&dev) {
        eprintln!("{line}");
    }
    eprintln!("OSC TGT  {target_addr}");
    eprintln!("OSC IN   {}", opts.osc_bind);
    for c in &opts.osc_clients {
        eprintln!("OSC CLI  {c}");
    }

    let cmds = Arc::new(build_command_map(&dev));

    // WebSocket transport — same dispatch as the UDP loop below.
    let mut ws_local = None;
    if let (Some(bind), Some(wsc)) = (&opts.ws_bind, &ws_clients) {
        let dispatch_cb: crate::ws::WsDispatch = {
            let dev = dev.clone();
            let cmds = cmds.clone();
            let target_sock = target_sock.clone();
            let send_osc = send_osc.clone();
            let reply_to = ws_reply_to(ws_clients.clone());
            Arc::new(move |pkt, from| {
                dispatch_osc(
                    pkt,
                    &dev,
                    &cmds,
                    (&target_sock, target_addr),
                    &send_osc,
                    &reply_to,
                    from,
                );
            })
        };
        let local = crate::ws::serve(
            bind,
            wsc.clone(),
            dispatch_cb,
            opts.ws_allow_origins.clone(),
        )?;
        eprintln!("WS IN    {local}");
        ws_local = Some(local);
    }

    let sock =
        UdpSocket::bind(&opts.osc_bind).with_context(|| format!("bind {}", opts.osc_bind))?;
    let osc_addr = sock.local_addr()?;
    serve_oscquery(
        &opts.oscquery_bind,
        std::slice::from_ref(dev.as_ref()),
        &sock,
        ws_local,
    )?;
    let osc_clients = opts.osc_clients;
    let udp_reply = udp_reply_to(sock.try_clone()?, osc_clients.clone());

    let serve = move || -> Result<()> {
        eprintln!("Ready. Ctrl-C to stop.");
        let mut buf = [0u8; 65536];
        loop {
            let (n, from) = match sock.recv_from(&mut buf) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("recv: {e}");
                    continue;
                }
            };
            match rosc::decoder::decode_udp(&buf[..n]) {
                Ok((_, pkt)) => {
                    answer_query(
                        &sock,
                        &pkt,
                        from,
                        std::slice::from_ref(dev.as_ref()),
                        &osc_clients,
                    );
                    dispatch_osc(
                        pkt,
                        &dev,
                        &cmds,
                        (&target_sock, target_addr),
                        &send_osc,
                        &udp_reply,
                        from,
                    )
                }
                Err(e) => eprintln!("OSC decode err from {from}: {e}"),
            }
        }
    };
    Ok(BoundRuntime {
        osc_addr,
        serve: Box::new(serve),
    })
}

fn dispatch_osc(
    pkt: OscPacket,
    dev: &Arc<Device>,
    cmds: &[CommandHandler],
    target: (&Arc<UdpSocket>, SocketAddr),
    send_osc: &SendOsc,
    reply_to: &ReplyTo,
    from: SocketAddr,
) {
    each_message_then_sync(pkt, reply_to, from, |m| {
        if m.addr == unconfirmed::UNCONFIRMED {
            let held = unconfirmed::deferring(send_osc);
            unconfirmed::run(m, send_osc, reply_to, from, |m| {
                handle_osc_message(m, dev, cmds, target, &held, reply_to, from)
            });
        } else {
            handle_osc_message(m, dev, cmds, target, send_osc, reply_to, from);
        }
    });
}

pub fn handle_osc_message(
    msg: OscMessage,
    dev: &Arc<Device>,
    cmds: &[CommandHandler],
    (target_sock, target): (&Arc<UdpSocket>, SocketAddr),
    send_osc: &SendOsc,
    reply_to: &ReplyTo,
    from: SocketAddr,
) {
    let ans = &Answer::new(send_osc, reply_to, from);
    // /bridge/status, /bridge/docs — same surface as MIDI flow.
    if msg.addr == "/bridge/status" {
        for r in bridge_status_replies(std::slice::from_ref(dev.as_ref())) {
            send_osc(r);
        }
        return;
    }
    if msg.addr == "/bridge/docs" {
        for r in loaded_docs_replies(std::slice::from_ref(dev.as_ref())) {
            send_osc(r);
        }
        return;
    }

    // Passthrough: forward any /<osc_prefix>/... as /<passthrough_prefix>/...
    // verbatim. No command dispatch.
    if let Some(pt) = dev
        .device
        .transport
        .as_ref()
        .and_then(|t| t.passthrough_prefix.as_deref())
    {
        if let Some(rest) = under_prefix(&msg.addr, &dev.device.osc_prefix) {
            let new_addr = if pt.is_empty() {
                // Strip the prefix entirely.
                rest.to_string()
            } else {
                format!("{pt}{rest}")
            };
            let out = OscMessage {
                addr: new_addr,
                args: msg.args.clone(),
            };
            send_osc_to_target(target_sock, target, &out);
            eprintln!("  [{from}] passthrough {} -> {}", msg.addr, out.addr);
        } else {
            ans.fault(&msg.addr, "passthrough miss: prefix not matched");
        }
        return;
    }

    for handler in cmds {
        if let Some(caps) = match_osc_path(&handler.pattern_parts, &msg.addr) {
            let cmd = &handler.cmd;
            let Some(forward) = sent_message(cmd.forward.as_ref(), cmd.ways.as_deref()) else {
                ans.fault(
                    &msg.addr,
                    "command matched but has no `forward` block nor `ways` to send",
                );
                return;
            };
            if let Err(e) = judge_forward(cmd, &caps, &msg.args) {
                ans.fault(&msg.addr, e);
                return;
            }
            let bindings = build_forward_bindings(cmd, &caps, &msg.args);
            if let Some(out_msg) = build_forward_msg(&forward, &bindings) {
                send_osc_to_target(target_sock, target, &out_msg);
                eprintln!(
                    "  [{from}] {} -> {} {:?}",
                    msg.addr, out_msg.addr, out_msg.args
                );
            } else {
                ans.fault(&msg.addr, "forward build failed (missing binding?)");
            }
            return;
        }
    }
    ans.fault(&msg.addr, "no command for this address");
}

/// Refuse a number of a forwarded command outside the range its argument
/// declares, else the width of its type, captures of the path included.
fn judge_forward(
    cmd: &Command,
    path_caps: &HashMap<String, String>,
    incoming: &[OscType],
) -> Result<(), String> {
    use osd::ArgType;
    let mut incoming = incoming.iter();
    for spec in cmd.args.iter().flatten() {
        let captured = path_caps.get(&spec.name);
        let number = captured
            .and_then(|c| c.parse::<f64>().ok())
            .map(OscType::Double);
        let Some(arg) = (match captured {
            Some(_) => number.as_ref(),
            None => incoming.next(),
        }) else {
            continue;
        };
        let width = match spec.ty {
            ArgType::U7 => [0, 127],
            ArgType::U14 => [0, 16383],
            ArgType::S7 => [-64, 63],
            ArgType::S14 => [-8192, 8191],
            ArgType::Bool => [0, 1],
            ArgType::Int | ArgType::S32 | ArgType::Float => [i32::MIN.into(), i32::MAX.into()],
            _ => continue,
        };
        args::value(
            arg,
            spec.range.unwrap_or(width),
            &format!("arg '{}'", spec.name),
        )?;
    }
    Ok(())
}

/// Compose the bindings that interpolate into a `ForwardSpec`. Path captures
/// (e.g. `{n}` in `/track/{n}/volume`) are typed using the command's `args`
/// table; remaining positional OSC args from the incoming message bind by
/// order to the next un-captured `args` entry.
fn build_forward_bindings(
    cmd: &Command,
    path_caps: &HashMap<String, String>,
    incoming_args: &[OscType],
) -> HashMap<String, OscType> {
    let mut out: HashMap<String, OscType> = HashMap::new();
    let arg_ty: HashMap<&str, osd::ArgType> = cmd
        .args
        .iter()
        .flatten()
        .map(|a| (a.name.as_str(), a.ty))
        .collect();
    for (k, v) in path_caps {
        let ty = arg_ty
            .get(k.as_str())
            .copied()
            .unwrap_or(osd::ArgType::String);
        if let Some(osc) = coerce_str_to_osc(v, ty) {
            out.insert(k.clone(), osc);
        }
    }
    let mut osc_iter = incoming_args.iter();
    for spec in cmd.args.iter().flatten() {
        if path_caps.contains_key(&spec.name) {
            continue;
        }
        match osc_iter.next() {
            Some(v) => {
                out.insert(spec.name.clone(), coerce_osc_to_type(v, spec.ty));
            }
            None => break,
        }
    }
    out
}

/// Build an outgoing OscMessage from a ForwardSpec template. Literal int /
/// float / bool args carry through; string args either literal-out, or strip
/// the surrounding `{}` and substitute from bindings.
pub fn build_forward_msg(
    forward: &osd::Forward,
    bindings: &HashMap<String, OscType>,
) -> Option<OscMessage> {
    let addr = interp_address(&forward.path, bindings)?;
    let mut args: Vec<OscType> = Vec::new();
    for fa in forward.args.iter().flatten() {
        match fa {
            Scalar::Number(n) => match n.as_i64() {
                Some(i) => args.push(OscType::Int(i as i32)),
                None => args.push(OscType::Float(n.as_f64().unwrap_or(0.0) as f32)),
            },
            Scalar::Bool(b) => args.push(OscType::Bool(*b)),
            // 0.4 writes an argument taken from the message as `{name}`; in 0.5 a string is a literal.
            Scalar::String(s) => match strip_placeholder(s) {
                Some(name) => args.push(bindings.get(name)?.clone()),
                None => args.push(OscType::String(s.clone())),
            },
            Scalar::Arg(name) | Scalar::Capture(name) => args.push(bindings.get(name)?.clone()),
        }
    }
    Some(OscMessage { addr, args })
}

/// `name` of a text written `{name}`: how 0.4 takes an argument.
fn strip_placeholder(s: &str) -> Option<&str> {
    s.strip_prefix('{').and_then(|r| r.strip_suffix('}'))
}

/// A 0.4 address template with each `{name}` replaced by its binding; None
/// when one is not bound.
fn interp_placeholders(tpl: &str, bindings: &HashMap<String, OscType>) -> Option<String> {
    let mut out = String::with_capacity(tpl.len());
    let mut rest = tpl;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = rest[open..].find('}')?;
        let name = &rest[open + 1..open + close];
        out.push_str(&osc_to_string(bindings.get(name)?));
        rest = &rest[open + close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// What a reply is reported at and with. In 0.4 the address and its arguments
/// are one text (`/cc/{num} {value}`); in 0.5 the address is its own value and
/// the arguments are `emit_args`.
fn reply_parts(tpl: &Address, emit_args: Option<&[Scalar]>) -> (Address, Vec<Scalar>) {
    match tpl {
        Address::Text(t) if t.contains(' ') => {
            let (addr, rest) = t.split_once(' ').unwrap_or((t, ""));
            let args = rest
                .split_whitespace()
                .map(|tok| match strip_placeholder(tok) {
                    Some(name) => Scalar::Arg(name.to_string()),
                    None => match tok.parse::<serde_json::Number>() {
                        Ok(n) => Scalar::Number(n),
                        Err(_) => Scalar::String(tok.to_string()),
                    },
                })
                .collect();
            (Address::Text(addr.to_string()), args)
        }
        _ => (tpl.clone(), emit_args.unwrap_or_default().to_vec()),
    }
}

/// The address with each capture replaced by its binding; None when one is
/// not bound.
fn interp_address(a: &Address, bindings: &HashMap<String, OscType>) -> Option<String> {
    match a {
        Address::Text(t) => interp_placeholders(t, bindings),
        Address::Segments(segments) => {
            let mut out = String::new();
            for s in segments {
                match s {
                    osd::Segment::Text(t) => out.push_str(t),
                    osd::Segment::Capture(name) => {
                        out.push_str(&osc_to_string(bindings.get(name)?))
                    }
                }
            }
            Some(out)
        }
    }
}

fn osc_to_string(v: &OscType) -> String {
    match v {
        OscType::Int(i) => i.to_string(),
        OscType::Long(i) => i.to_string(),
        OscType::Float(f) => f.to_string(),
        OscType::Double(d) => d.to_string(),
        OscType::Bool(b) => b.to_string(),
        OscType::String(s) => s.clone(),
        _ => String::new(),
    }
}

fn coerce_str_to_osc(s: &str, ty: osd::ArgType) -> Option<OscType> {
    use osd::ArgType;
    match ty {
        ArgType::Int | ArgType::U7 | ArgType::U14 | ArgType::S7 | ArgType::S14 => {
            s.parse::<i32>().ok().map(OscType::Int)
        }
        ArgType::Float => s.parse::<f32>().ok().map(OscType::Float),
        ArgType::Bool => match s {
            "0" | "false" => Some(OscType::Bool(false)),
            "1" | "true" => Some(OscType::Bool(true)),
            _ => None,
        },
        _ => Some(OscType::String(s.to_string())),
    }
}

/// Coerce an incoming OscType to the type declared in `cmd.args[i].ty`.
/// Best-effort: types that don't cross map straight (e.g. Int → "float")
/// are converted; mismatches that make no sense pass through.
fn coerce_osc_to_type(v: &OscType, ty: osd::ArgType) -> OscType {
    use osd::ArgType;
    match (v, ty) {
        (OscType::Int(_), ArgType::Int)
        | (OscType::Float(_), ArgType::Float)
        | (OscType::Bool(_), ArgType::Bool)
        | (OscType::String(_), ArgType::String) => v.clone(),
        (OscType::Int(i), ArgType::Float) => OscType::Float(*i as f32),
        (OscType::Long(i), ArgType::Float) => OscType::Float(*i as f32),
        (OscType::Float(f), ArgType::Int) => OscType::Int(*f as i32),
        (OscType::Double(f), ArgType::Int) => OscType::Int(*f as i32),
        (OscType::Long(i), ArgType::Int) => OscType::Int(*i as i32),
        (OscType::Double(f), ArgType::Float) => OscType::Float(*f as f32),
        _ => v.clone(),
    }
}

/// The type a reply's `match_args` entry names (`int`, `float`, `string`,
/// `bool`); none for any other word.
fn match_arg_type(word: &str) -> Option<osd::ArgType> {
    match word {
        "int" => Some(osd::ArgType::Int),
        "float" => Some(osd::ArgType::Float),
        "string" => Some(osd::ArgType::String),
        "bool" => Some(osd::ArgType::Bool),
        _ => None,
    }
}

pub fn send_osc_to_target(sock: &UdpSocket, target: SocketAddr, msg: &OscMessage) {
    if unconfirmed::holding() {
        match sock.try_clone() {
            Ok(sock) => {
                let msg = msg.clone();
                unconfirmed::defer(move || send_osc_to_target(&sock, target, &msg));
            }
            Err(e) => eprintln!("OSC send to {target}: {e}"),
        }
        return;
    }
    match rosc::encoder::encode(&OscPacket::Message(msg.clone())) {
        Ok(bytes) => {
            let _ = sock.send_to(&bytes, target);
        }
        Err(e) => eprintln!("OSC encode err for {}: {e}", msg.addr),
    }
}

/// Relays what the device of `dev` says on its reply port; a datagram from another address than
/// the device's `transport.host` is dropped. Its port is not judged: a device answers from one of its choosing.
pub fn run_osc_reply_loop(sock: UdpSocket, dev: Arc<Device>, send_osc: SendOsc) {
    let host = dev
        .device
        .transport
        .as_ref()
        .and_then(|t| t.host.as_deref())
        .unwrap_or("127.0.0.1");
    // The reading of the host that gives the address the bridge sends to.
    let Ok(device) = format!("{host}:0").parse::<SocketAddr>() else {
        eprintln!("OSC reply: {host} is not an address, no reply is relayed");
        return;
    };
    let mut buf = [0u8; 65536];
    loop {
        let (n, from) = match sock.recv_from(&mut buf) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("OSC reply recv: {e}");
                continue;
            }
        };
        if from.ip() != device.ip() {
            continue;
        }
        match rosc::decoder::decode_udp(&buf[..n]) {
            Ok((_, pkt)) => handle_osc_reply_packet(pkt, &dev, &send_osc),
            Err(e) => eprintln!("OSC reply decode err: {e}"),
        }
    }
}

fn handle_osc_reply_packet(pkt: OscPacket, dev: &Device, send_osc: &SendOsc) {
    match pkt {
        OscPacket::Message(m) => {
            // Passthrough: any incoming OSC re-emitted as
            // <osc_prefix>/<incoming_addr> to the bridge's clients.
            if let Some(pt) = dev
                .device
                .transport
                .as_ref()
                .and_then(|t| t.passthrough_prefix.as_deref())
            {
                let stripped = if pt.is_empty() {
                    m.addr.clone()
                } else {
                    under_prefix(&m.addr, pt).unwrap_or(&m.addr).to_string()
                };
                let addr = format!(
                    "{}{}",
                    dev.device.osc_prefix,
                    if stripped.starts_with('/') {
                        stripped
                    } else {
                        format!("/{stripped}")
                    }
                );
                send_osc(OscMessage { addr, args: m.args });
                return;
            }
            for r in dev.replies.iter().flatten() {
                let Some(typed) = recognised(r, &m) else {
                    continue;
                };
                let Some((address, args)) = emitted(r) else {
                    continue;
                };
                send_osc(emit_osc_reply_typed(
                    &address,
                    Some(&args),
                    &dev.device.osc_prefix,
                    &typed,
                ));
                return;
            }
        }
        OscPacket::Bundle(b) => {
            for p in b.content {
                handle_osc_reply_packet(p, dev, send_osc);
            }
        }
    }
}

/// What the reply `r` reads in `m`, typed, when `m` is one it recognises: its
/// `match_osc` and `match_args`, else one of its `ways` (0.8).
fn recognised(r: &osd::Reply, m: &OscMessage) -> Option<HashMap<String, OscType>> {
    if let Some(address) = &r.match_osc {
        let args = r
            .match_args
            .iter()
            .flatten()
            .map(|a| Some(ReplyArg::Named(&a.name, match_arg_type(&a.ty)?)))
            .collect::<Option<Vec<_>>>()?;
        return read_reply(address, &args, m);
    }
    r.ways.iter().flatten().find_map(|way| {
        let args = way
            .args
            .iter()
            .map(|a| {
                if !osc_arg_played(a) {
                    return None;
                }
                let ty = match a.ty {
                    osd::OscType::Int32 => osd::ArgType::Int,
                    osd::OscType::Float32 => osd::ArgType::Float,
                    osd::OscType::Bool => osd::ArgType::Bool,
                    _ => osd::ArgType::String,
                };
                match &a.value {
                    osd::OscValue::Name(n) => Some(ReplyArg::Named(n, ty)),
                    osd::OscValue::Const(v) => Some(ReplyArg::Constant(v, ty)),
                    osd::OscValue::ControlValue => None,
                }
            })
            .collect::<Option<Vec<_>>>()?;
        read_reply(&way.path, &args, m)
    })
}

/// An argument a reply expects: one it names, or a constant.
enum ReplyArg<'a> {
    Named(&'a str, osd::ArgType),
    Constant(&'a serde_json::Value, osd::ArgType),
}

/// The captures of `address` and the arguments of `expected` read in `m`.
fn read_reply(
    address: &Address,
    expected: &[ReplyArg],
    m: &OscMessage,
) -> Option<HashMap<String, OscType>> {
    let caps = match_osc_path(&parse_osc_tpl(&address_text(address)), &m.addr)?;
    if m.args.len() < expected.len() {
        return None;
    }
    let mut typed = HashMap::new();
    for (arg, expected) in m.args.iter().zip(expected) {
        let (ReplyArg::Named(_, ty) | ReplyArg::Constant(_, ty)) = expected;
        if !osc_type_matches(arg, *ty) {
            return None;
        }
        let value = coerce_osc_to_type(arg, *ty);
        match expected {
            ReplyArg::Named(name, _) => {
                typed.insert(name.to_string(), value);
            }
            ReplyArg::Constant(constant, _) => {
                let same = match &value {
                    OscType::Int(i) => constant.as_i64() == Some(i64::from(*i)),
                    OscType::Float(f) => constant.as_f64().map(|c| c as f32) == Some(*f),
                    OscType::Bool(b) => constant.as_bool() == Some(*b),
                    OscType::String(s) => constant.as_str() == Some(s),
                    _ => false,
                };
                if !same {
                    return None;
                }
            }
        }
    }
    // The captures of the address are bound too, as strings.
    for (k, v) in caps {
        typed.entry(k).or_insert(OscType::String(v));
    }
    Some(typed)
}

fn osc_type_matches(v: &OscType, ty: osd::ArgType) -> bool {
    use osd::ArgType;
    matches!(
        (v, ty),
        (OscType::Int(_), ArgType::Int)
            | (OscType::Long(_), ArgType::Int)
            | (OscType::Float(_), ArgType::Float)
            | (OscType::Double(_), ArgType::Float)
            | (OscType::Bool(_), ArgType::Bool)
            | (OscType::String(_), ArgType::String)
    )
}

/// Twin of `emit_reply_osc` for OSC-mode replies: bindings carry typed
/// `OscType` values rather than u7/u14 bytes. The address's captures and the
/// `emit_args` capture from the bindings; literal arguments pass as written.
fn emit_osc_reply_typed(
    tpl: &Address,
    emit_args: Option<&[Scalar]>,
    prefix: &str,
    bindings: &HashMap<String, OscType>,
) -> OscMessage {
    let (tpl, emit_args) = reply_parts(tpl, emit_args);
    // Interpolate the addr (may itself hold captures).
    let addr_interp = interp_address(&tpl, bindings).unwrap_or_else(|| address_text(&tpl));
    let addr = prefixed(prefix, &addr_interp);
    let mut args = Vec::new();
    for a in &emit_args {
        match a {
            Scalar::Capture(name) | Scalar::Arg(name) => {
                if let Some(v) = bindings.get(name) {
                    args.push(v.clone());
                }
            }
            Scalar::Number(n) => match n.as_i64() {
                Some(i) => args.push(OscType::Int(i as i32)),
                None => args.push(OscType::Float(n.as_f64().unwrap_or(0.0) as f32)),
            },
            Scalar::Bool(b) => args.push(OscType::Bool(*b)),
            Scalar::String(s) => args.push(OscType::String(s.clone())),
        }
    }
    OscMessage { addr, args }
}

#[cfg(test)]
mod tests;
