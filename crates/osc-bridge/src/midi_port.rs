//! The MIDI ports a command opens: the type the bridge puts MIDI through.
//!
//! `Midi` is how the ports are reached (the hardware, a relay, or a test synth), `Opener` what a
//! command takes its MIDI from, `guarded_open` the single guard of every opening of the MIDI
//! system, and `Hardware` the machine's own ports. `install`, `detect` and `mcp` read this module;
//! the link to the service reads it too, never the reverse.

use crate::detect::ClientKind;
use anyhow::{anyhow, Result};
use midir::{Ignore, MidiInput, MidiInputPort, MidiOutput, MidiOutputConnection, MidiOutputPort};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How the MIDI ports are reached: the hardware, a relay, or a test synth.
pub trait Midi {
    /// The output ports, by name.
    fn outputs(&self) -> Vec<String>;
    /// Send `messages` on `port`, in one go: a relay asks its person to
    /// accept them all at once, told `why`.
    fn send(&mut self, port: &str, messages: &[Vec<u8>], why: &str) -> Result<(), String>;
    /// The SysEx messages received within `wait`, each with the output port
    /// of the device that sent it.
    fn received(&mut self, wait: Duration) -> Vec<(String, Vec<u8>)>;
    /// Whether every synth's detect messages may go to every port when the
    /// synths the ports' names point at did not answer. A relay asks before
    /// each port's batch, so there the user names the port instead.
    fn searches_everywhere(&self) -> bool {
        true
    }
    /// What a detection observes through these ports, raw: the ports, the system's listings of
    /// its cards and clients, and, when `probe` is true, the requests sent (the Identity Request,
    /// then each of `probes` to its ports, held back where `consent` is wanted) with the SysEx
    /// received for `wait`. The hardware reads the machine; a fake device carries its own listings.
    fn capture(
        &mut self,
        _probe: bool,
        _wait: Duration,
        _probes: &[crate::recognition::Probe],
        _consent: &[String],
    ) -> Result<crate::capture::Capture> {
        Err(anyhow!("these MIDI ports cannot be observed"))
    }
    /// The wire of one device (its inputs listened to, its outputs asked) for the learn mode.
    fn open_wire(&mut self, _device: &Unit) -> Result<Box<dyn Wire + Send>> {
        Err(anyhow!("these MIDI ports cannot be listened to"))
    }
}

/// What an input calls with each message it hears.
pub type OnMessage = Box<dyn FnMut(&[u8]) + Send>;

/// The ports of a MIDI system: what is listed, and the opening of each.
pub trait PortSystem: Send {
    fn outputs(&self) -> Vec<String>;
    fn inputs(&self) -> Vec<String>;
    fn open_output(&self, port: &PortId) -> Result<Box<dyn OutputPort>, String>;
    /// The input stays open as long as the value returned lives.
    fn open_input(&self, port: &PortId, on_message: OnMessage) -> Result<Box<dyn Send>, String>;
}

/// An output port, open.
pub trait OutputPort: Send {
    fn send(&mut self, message: &[u8]) -> Result<(), String>;
}

type SharedOutput = Arc<Mutex<Box<dyn OutputPort>>>;

/// One message an input heard, dated at its arrival.
#[derive(Clone)]
struct Event {
    port: PortId,
    at: Instant,
    bytes: Vec<u8>,
}

type Taps = Arc<Mutex<Vec<Sender<Event>>>>;

/// The MIDI ports of a system, each opened once for the whole session: every output, and every
/// input listened to. An observation, a send, a listening and the learn mode's wire all share
/// these openings.
pub struct Hardware {
    asound: crate::capture::Asound,
    out_ids: Vec<PortId>,
    in_ids: Vec<PortId>,
    states: Vec<(PortId, PortState)>,
    outputs: Vec<(PortId, SharedOutput)>,
    _inputs: Vec<Box<dyn Send>>,
    taps: Taps,
    incoming: Receiver<Event>,
    heard_as: HashMap<PortId, String>,
}

/// A port of the system, identified by its name and its rank among the ports of the same name
/// (the n-th "USB MIDI Interface"), never by its position in the system's list. A port as old
/// captures wrote it, a bare name, reads as rank 0.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "PortIdRepr")]
pub struct PortId {
    pub name: String,
    pub rank: usize,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PortIdRepr {
    Name(String),
    Full { name: String, rank: usize },
}

impl From<PortIdRepr> for PortId {
    fn from(r: PortIdRepr) -> Self {
        match r {
            PortIdRepr::Name(name) => PortId { name, rank: 0 },
            PortIdRepr::Full { name, rank } => PortId { name, rank },
        }
    }
}

impl PortId {
    /// The identities of the ports `names` lists, in the same order.
    pub fn list(names: &[String]) -> Vec<PortId> {
        let mut seen: HashMap<&str, usize> = HashMap::new();
        names
            .iter()
            .map(|n| {
                let rank = seen.entry(n.as_str()).or_insert(0);
                let id = PortId {
                    name: n.clone(),
                    rank: *rank,
                };
                *rank += 1;
                id
            })
            .collect()
    }
}

/// What opening one port gave.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortState {
    Opened,
    Failed { cause: String },
}

/// The client names the program gives its own connections. Some systems (ALSA) list each open
/// connection as a port of its own; those are not devices.
const PROGRAM_CLIENTS: [&str; 4] = [
    "osc-bridge-take",
    "osc-bridge-learn",
    "osc-bridge-detect",
    "osc-bridge-connect",
];

/// Whether a port is one the program created itself (`osc-bridge-take`, `-take-in`, `-learn-in`,
/// `-learn-out`, `-detect*`, `-connect`): the one filter every listing of ports applies.
pub fn is_program_port(name: &str) -> bool {
    PROGRAM_CLIENTS.iter().any(|c| name.starts_with(c))
}

/// The survey of the ports: each port of the program left out, every other one opened through
/// `open_port` and named with its identity and what opening gave, the outputs first, then the
/// inputs. A port that fails does not stop the others.
pub fn survey(
    outputs: &[String],
    inputs: &[String],
    open_port: &dyn Fn(&PortId) -> Result<(), String>,
) -> Vec<(PortId, PortState)> {
    let kept = |names: &[String]| {
        PortId::list(
            &names
                .iter()
                .filter(|n| !is_program_port(n))
                .cloned()
                .collect::<Vec<_>>(),
        )
    };
    kept(outputs)
        .into_iter()
        .chain(kept(inputs))
        .map(|id| {
            let state = match open_port(&id) {
                Ok(()) => PortState::Opened,
                Err(cause) => PortState::Failed { cause },
            };
            (id, state)
        })
        .collect()
}

/// Says on the error output each port of `survey` that did not open, with its cause.
pub(crate) fn report_failed(kind: &str, survey: &[(PortId, PortState)]) {
    for (id, state) in survey {
        if let PortState::Failed { cause } = state {
            eprintln!("  {kind} {}: {cause}", id);
        }
    }
}

/// A port as a person reads it: its name, and its rank when others carry the same name.
impl std::fmt::Display for PortId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.rank == 0 {
            write!(f, "{}", self.name)
        } else {
            write!(f, "{} (#{})", self.name, self.rank + 1)
        }
    }
}

/// The output ports the system lists now, the program's own left out, each with its name.
pub(crate) fn output_ports(m: &MidiOutput) -> Vec<(String, MidiOutputPort)> {
    m.ports()
        .into_iter()
        .map(|p| (m.port_name(&p).unwrap_or_else(|_| "?".into()), p))
        .filter(|(n, _)| !is_program_port(n))
        .collect()
}

/// The input ports the system lists now, the program's own left out, each with its name.
pub(crate) fn input_ports(m: &MidiInput) -> Vec<(String, MidiInputPort)> {
    m.ports()
        .into_iter()
        .map(|p| (m.port_name(&p).unwrap_or_else(|_| "?".into()), p))
        .filter(|(n, _)| !is_program_port(n))
        .collect()
}

/// The port of `listed` that `id` names: the `rank`-th of its name.
pub(crate) fn port_for<'a, P>(listed: &'a [(String, P)], id: &PortId) -> Option<&'a P> {
    listed
        .iter()
        .filter(|(n, _)| *n == id.name)
        .nth(id.rank)
        .map(|(_, p)| p)
}

/// What a command takes its MIDI from: opens the MIDI system, or says why it cannot. Tests give
/// the shared fake hardware; the program gives `open_hardware`.
pub type Opener<'a> = &'a dyn Fn() -> Result<Box<dyn Midi>>;

/// The single guard of every opening of the MIDI system: a failure keeps its cause, and a panic
/// inside the MIDI library (midir panics when ALSA cannot allocate a queue, a failure the
/// application cannot prevent) comes back as an error too. Both name the MIDI system and the cause.
pub fn guarded_open<T>(open: impl FnOnce() -> Result<T>) -> Result<T> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(open)) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(anyhow!("MIDI system cannot be opened: {e}")),
        Err(p) => {
            let cause = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "the MIDI library panicked".into());
            Err(anyhow!("MIDI system cannot be opened: {cause}"))
        }
    }
}

/// The default opener: the machine's MIDI hardware, through the guard.
pub fn open_hardware() -> Result<Box<dyn Midi>> {
    let hardware = guarded_open(|| {
        Hardware::over(
            Box::new(MidirSystem::new()?),
            crate::capture::Asound::machine(),
        )
    })?;
    Ok(Box::new(hardware))
}

/// The machine's MIDI system, through midir: the one implementation of `PortSystem` of the product.
struct MidirSystem;

impl MidirSystem {
    fn new() -> Result<Self> {
        MidiOutput::new("osc-bridge-take")?;
        MidiInput::new("osc-bridge-take")?;
        Ok(Self)
    }
}

struct MidirOutput(MidiOutputConnection);

impl OutputPort for MidirOutput {
    fn send(&mut self, message: &[u8]) -> Result<(), String> {
        self.0.send(message).map_err(|e| e.to_string())
    }
}

impl PortSystem for MidirSystem {
    fn outputs(&self) -> Vec<String> {
        MidiOutput::new("osc-bridge-take")
            .map(|m| output_ports(&m).into_iter().map(|(n, _)| n).collect())
            .unwrap_or_default()
    }
    fn inputs(&self) -> Vec<String> {
        MidiInput::new("osc-bridge-take")
            .map(|m| input_ports(&m).into_iter().map(|(n, _)| n).collect())
            .unwrap_or_default()
    }
    fn open_output(&self, port: &PortId) -> Result<Box<dyn OutputPort>, String> {
        let output = MidiOutput::new("osc-bridge-take").map_err(|e| e.to_string())?;
        let listed = output_ports(&output);
        let found = port_for(&listed, port).ok_or("the port is gone")?;
        let conn = output
            .connect(found, "osc-bridge-take")
            .map_err(|e| e.to_string())?;
        Ok(Box::new(MidirOutput(conn)))
    }
    fn open_input(&self, port: &PortId, on_message: OnMessage) -> Result<Box<dyn Send>, String> {
        let mut input = MidiInput::new("osc-bridge-take-in").map_err(|e| e.to_string())?;
        input.ignore(Ignore::None);
        let listed = input_ports(&input);
        let found = port_for(&listed, port).ok_or("the port is gone")?;
        let mut on_message = on_message;
        let conn = input
            .connect(
                found,
                "osc-bridge-take-in",
                move |_, msg, _| on_message(msg),
                (),
            )
            .map_err(|e| e.to_string())?;
        Ok(Box::new(conn))
    }
}

impl Hardware {
    /// Opens every port of `system` once: each output, and each input, listened to from now on.
    /// A port that fails to open is said with its cause and left out; the others go on.
    pub fn over(system: Box<dyn PortSystem>, asound: crate::capture::Asound) -> Result<Self> {
        let out_names: Vec<String> = system
            .outputs()
            .into_iter()
            .filter(|n| !is_program_port(n))
            .collect();
        let in_names: Vec<String> = system
            .inputs()
            .into_iter()
            .filter(|n| !is_program_port(n))
            .collect();
        let (out_ids, in_ids) = (PortId::list(&out_names), PortId::list(&in_names));
        let pairs = crate::detect::replay(&crate::capture::Capture::new(
            out_names.clone(),
            in_names.clone(),
            crate::capture::Asound::default(),
        ));
        // The output each input is paired with: what it hears is told under that output's name.
        let mut heard_as: HashMap<PortId, String> = HashMap::new();
        for p in &pairs {
            if let (Some(oi), Some(ii)) = (p.out_index, p.in_index) {
                heard_as.insert(in_ids[ii].clone(), out_names[oi].clone());
            }
        }
        let taps: Taps = Arc::new(Mutex::new(Vec::new()));
        // The reserve `received` reads keeps only what it returns: the SysEx.
        let (reserve, incoming) = channel();
        let outputs = RefCell::new(Vec::new());
        let out_states = survey(&out_names, &[], &|id| {
            let port = system.open_output(id)?;
            outputs
                .borrow_mut()
                .push((id.clone(), Arc::new(Mutex::new(port))));
            Ok(())
        });
        let listeners = RefCell::new(Vec::new());
        let in_states = survey(&[], &in_names, &|id| {
            let (sink, own, reserve) = (taps.clone(), id.clone(), reserve.clone());
            let on_message = move |msg: &[u8]| {
                let at = Instant::now();
                if !crate::librarian::split_sysex(msg).is_empty() {
                    let _ = reserve.send(Event {
                        port: own.clone(),
                        at,
                        bytes: msg.to_vec(),
                    });
                }
                if let Ok(mut taps) = sink.lock() {
                    taps.retain(|t| {
                        t.send(Event {
                            port: own.clone(),
                            at,
                            bytes: msg.to_vec(),
                        })
                        .is_ok()
                    });
                }
            };
            listeners
                .borrow_mut()
                .push(system.open_input(id, Box::new(on_message))?);
            Ok(())
        });
        report_failed("output", &out_states);
        report_failed("input", &in_states);
        let states = out_states.into_iter().chain(in_states).collect();
        Ok(Self {
            asound,
            out_ids,
            in_ids,
            states,
            outputs: outputs.into_inner(),
            _inputs: listeners.into_inner(),
            taps,
            incoming,
            heard_as,
        })
    }

    /// A receiver of the messages the inputs hear from now on.
    fn listen(&self) -> Result<Receiver<Event>> {
        let (tx, rx) = channel();
        self.taps
            .lock()
            .map_err(|_| anyhow!("MIDI taps lock poisoned"))?
            .push(tx);
        Ok(rx)
    }

    /// What a detection observes through these ports (see `Midi::capture`), with no port opened.
    fn observe(
        &mut self,
        probe: bool,
        wait: Duration,
        probes: &[crate::recognition::Probe],
        consent: &[String],
    ) -> Result<crate::capture::Capture> {
        use crate::capture::{Capture, Received, Request};
        let out_names: Vec<String> = self.out_ids.iter().map(|i| i.name.clone()).collect();
        let in_names: Vec<String> = self.in_ids.iter().map(|i| i.name.clone()).collect();
        let mut capture = Capture::new(out_names.clone(), in_names.clone(), self.asound.clone());
        capture.system_usb = crate::detect::read_system_usb(&out_names, &in_names);
        capture.system_ports = crate::detect::read_system_ports(&out_names, &in_names);
        if !probe {
            return Ok(capture);
        }
        // The split of the requests per port, before anything is sent: a bad consent stops here.
        let consent_at =
            crate::detect::consent_indexes(&out_names, consent).map_err(|e| anyhow!(e))?;
        let plan = crate::detect::plan_sends(&capture, probes, &consent_at);
        let heard = self.listen()?;
        let start = Instant::now();
        let rounds = plan.iter().map(|p| p.sent.len()).max().unwrap_or(0);
        for round in 0..rounds {
            for (id, out) in &self.outputs {
                let Some(oi) = self.out_ids.iter().position(|o| o == id) else {
                    continue;
                };
                if let Some(bytes) = plan[oi].sent.get(round) {
                    if out
                        .lock()
                        .map(|mut o| o.send(bytes).is_ok())
                        .unwrap_or(false)
                    {
                        capture.requests.push(Request {
                            port: out_names[oi].clone(),
                            bytes: bytes.clone(),
                        });
                    }
                }
            }
            std::thread::sleep(crate::detect::PROBE_GAP);
        }
        std::thread::sleep(wait);
        while let Ok(ev) = heard.try_recv() {
            if ev.bytes.first() == Some(&0xF0)
                && capture
                    .received
                    .iter()
                    .filter(|r| r.port == ev.port)
                    .count()
                    < crate::detect::REPLIES_KEPT
            {
                capture.received.push(Received {
                    port: ev.port,
                    bytes: ev.bytes,
                    ms: ev.at.saturating_duration_since(start).as_millis() as u64,
                });
            }
        }
        Ok(capture)
    }

    /// The wire of one device over the ports already open.
    fn wire(&self, device: &Unit) -> Result<MidiWire> {
        // The ports of this device, by identity: the indexes of its capture, checked against the names.
        let own = |ids: &[PortId], indexes: &[usize], wanted: &[String]| -> Vec<PortId> {
            indexes
                .iter()
                .zip(wanted)
                .filter_map(|(i, w)| ids.get(*i).filter(|id| id.name == *w).cloned())
                .collect()
        };
        let (own_in, own_out) = (
            own(&self.in_ids, &device.in_indexes, &device.inputs),
            own(&self.out_ids, &device.out_indexes, &device.outputs),
        );
        let of_device: Vec<(PortId, PortState)> = self
            .states
            .iter()
            .filter(|(id, _)| own_in.contains(id) || own_out.contains(id))
            .cloned()
            .collect();
        if of_device
            .iter()
            .any(|(_, s)| matches!(s, PortState::Failed { .. }))
        {
            return Err(OpenSurvey(of_device).into());
        }
        let outs = self
            .outputs
            .iter()
            .filter(|(id, _)| own_out.contains(id))
            .map(|(id, o)| (id.name.clone(), o.clone()))
            .collect();
        // A device with no output has no request to count the time from: it counts from here.
        let since = device.outputs.is_empty().then(Instant::now);
        Ok(MidiWire {
            outs,
            inputs: own_in,
            rx: self.listen()?,
            since,
        })
    }
}

impl Midi for Hardware {
    fn outputs(&self) -> Vec<String> {
        self.outputs.iter().map(|(id, _)| id.name.clone()).collect()
    }
    fn send(&mut self, port: &str, messages: &[Vec<u8>], _why: &str) -> Result<(), String> {
        let (_, out) = self
            .outputs
            .iter()
            .find(|(id, _)| id.name == port)
            .ok_or_else(|| format!("no MIDI output {port:?}"))?;
        for m in messages {
            out.lock()
                .map_err(|_| "output lock poisoned".to_string())?
                .send(m)
                .map_err(|e| format!("send on {port}: {e}"))?;
            // Some synths drop messages that arrive back to back.
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
    fn received(&mut self, wait: Duration) -> Vec<(String, Vec<u8>)> {
        let end = Instant::now() + wait;
        let mut got = Vec::new();
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match self.incoming.recv_timeout(left) {
                Ok(ev) => {
                    let Some(label) = self.heard_as.get(&ev.port) else {
                        continue;
                    };
                    for m in crate::librarian::split_sysex(&ev.bytes) {
                        got.push((label.clone(), m));
                    }
                }
                Err(_) => break,
            }
        }
        got
    }
    fn capture(
        &mut self,
        probe: bool,
        wait: Duration,
        probes: &[crate::recognition::Probe],
        consent: &[String],
    ) -> Result<crate::capture::Capture> {
        self.observe(probe, wait, probes, consent)
    }
    fn open_wire(&mut self, device: &Unit) -> Result<Box<dyn Wire + Send>> {
        Ok(Box::new(self.wire(device)?))
    }
}

/// One physical device as its ports show it: all its inputs and outputs (raw names, with their
/// indexes in the capture) and the USB ids of its card, when it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub in_indexes: Vec<usize>,
    pub out_indexes: Vec<usize>,
    pub usb: Option<(u16, u16)>,
    /// Whether its client is a device of the system or a program, as the list of clients says.
    pub client_kind: ClientKind,
    /// Whether it is a port of the system and no device (`detect::is_system_port`).
    pub system_port: bool,
}

impl Unit {
    /// A name for the device: its first output, else its first input.
    pub fn label(&self) -> &str {
        self.outputs
            .first()
            .or(self.inputs.first())
            .map(String::as_str)
            .unwrap_or("?")
    }
}

/// One message a device sent on one of its inputs, with the time since the request went out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub port: String,
    pub at: Duration,
    pub msg: Vec<u8>,
}

/// What the learn mode reads and writes of one device: the universal identity request goes
/// out on each output, then everything every input sends is heard for the time given.
pub trait Wire {
    fn send(&mut self, port: &str, msg: &[u8]);
    fn heard(&mut self, listen: Duration) -> Vec<Heard>;
}

/// A device's ports on the machine: every input listened to, every output asked, over the
/// openings of the `Hardware` it came from.
pub struct MidiWire {
    outs: Vec<(String, SharedOutput)>,
    inputs: Vec<PortId>,
    rx: Receiver<Event>,
    since: Option<Instant>,
}

impl Wire for MidiWire {
    fn send(&mut self, port: &str, msg: &[u8]) {
        self.since.get_or_insert_with(Instant::now);
        if let Some((_, out)) = self.outs.iter().find(|(n, _)| n == port) {
            if let Ok(mut out) = out.lock() {
                let _ = out.send(msg);
            }
        }
    }
    fn heard(&mut self, listen: Duration) -> Vec<Heard> {
        std::thread::sleep(listen);
        let mut got = Vec::new();
        while let Ok(ev) = self.rx.try_recv() {
            if !self.inputs.contains(&ev.port) {
                continue;
            }
            let at = self
                .since
                .map(|t| ev.at.saturating_duration_since(t))
                .unwrap_or_default();
            got.push(Heard {
                port: ev.port.name,
                at,
                msg: ev.bytes,
            });
        }
        got
    }
}

/// What a device's open found when a port of it failed: the state of each of its ports.
#[derive(Debug)]
pub(crate) struct OpenSurvey(pub Vec<(PortId, PortState)>);

impl std::fmt::Display for OpenSurvey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let failed: Vec<String> = self
            .0
            .iter()
            .filter_map(|(id, s)| match s {
                PortState::Failed { cause } => Some(format!("{id}: {cause}")),
                _ => None,
            })
            .collect();
        write!(f, "MIDI port could not be opened: {}", failed.join("; "))
    }
}

impl std::error::Error for OpenSurvey {}

/// The port name of the virtual test synth.
pub const TEST_SYNTH_PORT: &str = "osc-bridge Test Synth";

#[cfg(test)]
mod tests;
