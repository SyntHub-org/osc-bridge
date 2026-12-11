//! The MIDI ports a command opens: the type the bridge puts MIDI through.
//!
//! `Midi` is how the ports are reached (the hardware, a relay, or a test synth), `Opener` what a
//! command takes its MIDI from, `guarded_open` the single guard of every opening of the MIDI
//! system, and `Hardware` the machine's own ports. `install`, `detect` and `mcp` read this module;
//! the link to the service reads it too, never the reverse.

use anyhow::{anyhow, Result};
use crate::detect::ClientKind;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort, MidiOutput, MidiOutputConnection, MidiOutputPort};
use std::sync::mpsc::{channel, Receiver};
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
    fn searches_everywhere(&self) -> bool { true }
    /// What a detection observes through these ports, raw: the ports, the system's listings of
    /// its cards and clients, and, when `probe` is true, the requests sent (the Identity Request,
    /// then each of `probes` to its ports, held back where `consent` is wanted) with the SysEx
    /// received for `wait`. The hardware reads the machine; a fake device carries its own listings.
    fn capture(&mut self, _probe: bool, _wait: Duration, _probes: &[crate::recognition::Probe], _consent: &[String]) -> Result<crate::capture::Capture> {
        Err(anyhow!("these MIDI ports cannot be observed"))
    }
    /// The wire of one device (its inputs listened to, its outputs asked) for the learn mode.
    fn open_wire(&mut self, _device: &Unit) -> Result<Box<dyn Wire + Send>> {
        Err(anyhow!("these MIDI ports cannot be listened to"))
    }
}

/// The MIDI ports of this machine: every output, and the input of the same
/// device (paired by name, as `detect_hardware` does) listened to.
pub struct Hardware {
    outputs: Vec<(String, MidiOutputConnection)>,
    _inputs: Vec<MidiInputConnection<()>>,
    incoming: Receiver<(String, Vec<u8>)>,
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
        names.iter().map(|n| {
            let rank = seen.entry(n.as_str()).or_insert(0);
            let id = PortId { name: n.clone(), rank: *rank };
            *rank += 1;
            id
        }).collect()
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
const PROGRAM_CLIENTS: [&str; 4] = ["osc-bridge-take", "osc-bridge-learn", "osc-bridge-detect", "osc-bridge-connect"];

/// Whether a port is one the program created itself (`osc-bridge-take`, `-take-in`, `-learn-in`,
/// `-learn-out`, `-detect*`, `-connect`): the one filter every listing of ports applies.
pub fn is_program_port(name: &str) -> bool {
    PROGRAM_CLIENTS.iter().any(|c| name.starts_with(c))
}

/// The survey of the ports: each port of the program left out, every other one opened through
/// `open_port` and named with its identity and what opening gave, the outputs first, then the
/// inputs. A port that fails does not stop the others.
pub fn survey(outputs: &[String], inputs: &[String], open_port: &dyn Fn(&PortId) -> Result<(), String>) -> Vec<(PortId, PortState)> {
    let kept = |names: &[String]| PortId::list(&names.iter().filter(|n| !is_program_port(n)).cloned().collect::<Vec<_>>());
    kept(outputs).into_iter().chain(kept(inputs)).map(|id| {
        let state = match open_port(&id) { Ok(()) => PortState::Opened, Err(cause) => PortState::Failed { cause } };
        (id, state)
    }).collect()
}

/// Says on the error output each port of `survey` that did not open, with its cause.
pub(crate) fn report_failed(kind: &str, survey: &[(PortId, PortState)]) {
    for (id, state) in survey {
        if let PortState::Failed { cause } = state { eprintln!("  {kind} {}: {cause}", id); }
    }
}

/// A port as a person reads it: its name, and its rank when others carry the same name.
impl std::fmt::Display for PortId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.rank == 0 { write!(f, "{}", self.name) } else { write!(f, "{} (#{})", self.name, self.rank + 1) }
    }
}

/// The output ports the system lists now, the program's own left out, each with its name.
pub(crate) fn output_ports(m: &MidiOutput) -> Vec<(String, MidiOutputPort)> {
    m.ports().into_iter().map(|p| (m.port_name(&p).unwrap_or_else(|_| "?".into()), p)).filter(|(n, _)| !is_program_port(n)).collect()
}

/// The input ports the system lists now, the program's own left out, each with its name.
pub(crate) fn input_ports(m: &MidiInput) -> Vec<(String, MidiInputPort)> {
    m.ports().into_iter().map(|p| (m.port_name(&p).unwrap_or_else(|_| "?".into()), p)).filter(|(n, _)| !is_program_port(n)).collect()
}

/// The port of `listed` that `id` names: the `rank`-th of its name.
pub(crate) fn port_for<'a, P>(listed: &'a [(String, P)], id: &PortId) -> Option<&'a P> {
    listed.iter().filter(|(n, _)| *n == id.name).nth(id.rank).map(|(_, p)| p)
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
            let cause = p.downcast_ref::<&str>().map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "the MIDI library panicked".into());
            Err(anyhow!("MIDI system cannot be opened: {cause}"))
        }
    }
}

/// The default opener: the machine's MIDI hardware, through the guard.
pub fn open_hardware() -> Result<Box<dyn Midi>> {
    Ok(Box::new(Hardware::open()?))
}

impl Hardware {
    pub fn open() -> Result<Self> {
        guarded_open(Self::open_unguarded)
    }

    fn open_unguarded() -> Result<Self> {
        let probe_out = MidiOutput::new("osc-bridge-take")?;
        let probe_in = MidiInput::new("osc-bridge-take")?;
        let (outs, ins) = (output_ports(&probe_out), input_ports(&probe_in));
        let (out_names, in_names): (Vec<String>, Vec<String>) =
            (outs.iter().map(|(n, _)| n.clone()).collect(), ins.iter().map(|(n, _)| n.clone()).collect());
        let pairs = crate::detect::replay(&crate::capture::Capture::new(out_names.clone(), in_names.clone(), crate::capture::Asound::default()));
        // The output each input is paired with: what it hears is told under that output's name.
        let in_ids = PortId::list(&in_names);
        let mut heard_as: HashMap<PortId, String> = HashMap::new();
        for p in &pairs {
            if let (Some(oi), Some(ii)) = (p.out_index, p.in_index) { heard_as.insert(in_ids[ii].clone(), out_names[oi].clone()); }
        }
        let (tx, incoming) = channel();
        let out_conns = RefCell::new(Vec::new());
        let out_states = survey(&out_names, &[], &|id| {
            let port = port_for(&outs, id).ok_or("the port is gone")?;
            let conn = MidiOutput::new("osc-bridge-take").map_err(|e| e.to_string())?
                .connect(port, "osc-bridge-take").map_err(|e| e.to_string())?;
            out_conns.borrow_mut().push((id.clone(), conn));
            Ok(())
        });
        let in_conns = RefCell::new(Vec::new());
        let in_states = survey(&[], &in_names, &|id| {
            let (Some(label), Some(port)) = (heard_as.get(id), port_for(&ins, id)) else { return Ok(()) };
            let mut input = MidiInput::new("osc-bridge-take-in").map_err(|e| e.to_string())?;
            input.ignore(Ignore::None);
            let (tx, label) = (tx.clone(), label.clone());
            let conn = input.connect(port, "osc-bridge-take-in", move |_, msg, _| {
                for m in crate::librarian::split_sysex(msg) { let _ = tx.send((label.clone(), m)); }
            }, ()).map_err(|e| e.to_string())?;
            in_conns.borrow_mut().push(conn);
            Ok(())
        });
        report_failed("output", &out_states);
        report_failed("input", &in_states);
        let outputs = out_conns.into_inner().into_iter().map(|(id, c)| (id.name, c)).collect();
        Ok(Self { outputs, _inputs: in_conns.into_inner(), incoming })
    }
}

impl Midi for Hardware {
    fn outputs(&self) -> Vec<String> {
        self.outputs.iter().map(|(n, _)| n.clone()).collect()
    }
    fn send(&mut self, port: &str, messages: &[Vec<u8>], _why: &str) -> Result<(), String> {
        let (_, conn) = self.outputs.iter_mut().find(|(n, _)| n == port).ok_or_else(|| format!("no MIDI output {port:?}"))?;
        for m in messages {
            conn.send(m).map_err(|e| format!("send on {port}: {e}"))?;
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
                Ok(m) => got.push(m),
                Err(_) => break,
            }
        }
        got
    }
    fn capture(&mut self, probe: bool, wait: Duration, probes: &[crate::recognition::Probe], consent: &[String]) -> Result<crate::capture::Capture> {
        guarded_open(|| crate::detect::observe_hardware(probe, wait, probes, consent))
    }
    fn open_wire(&mut self, device: &Unit) -> Result<Box<dyn Wire + Send>> {
        Ok(Box::new(MidiWire::open(device)?))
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
}

impl Unit {
    /// A name for the device: its first output, else its first input.
    pub fn label(&self) -> &str {
        self.outputs.first().or(self.inputs.first()).map(String::as_str).unwrap_or("?")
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

/// A device's ports on the machine: every input listened to, every output asked.
pub struct MidiWire {
    outs: Vec<(String, midir::MidiOutputConnection)>,
    _inputs: Vec<MidiInputConnection<()>>,
    got: Arc<Mutex<Vec<Heard>>>,
    since: Arc<Mutex<Option<std::time::Instant>>>,
}

impl MidiWire {
    pub fn open(device: &Unit) -> Result<Self> {
        crate::midi_port::guarded_open(|| Self::open_unguarded(device))
    }

    fn open_unguarded(device: &Unit) -> Result<Self> {
        let got: Arc<Mutex<Vec<Heard>>> = Arc::new(Mutex::new(Vec::new()));
        // A device with no output has no request to count the time from: it counts from here.
        let since: Arc<Mutex<Option<std::time::Instant>>> = Arc::new(Mutex::new(device.outputs.is_empty().then(std::time::Instant::now)));
        let probe_in = MidiInput::new("osc-bridge-learn-in")?;
        let probe_out = MidiOutput::new("osc-bridge-learn-out")?;
        let (ins, outs) = (input_ports(&probe_in), output_ports(&probe_out));
        let (in_names, out_names): (Vec<String>, Vec<String>) =
            (ins.iter().map(|(n, _)| n.clone()).collect(), outs.iter().map(|(n, _)| n.clone()).collect());
        let (in_ids, out_ids) = (PortId::list(&in_names), PortId::list(&out_names));
        // The ports of this device, by identity: the indexes of its capture, checked against the names.
        let own = |ids: &[PortId], names: &[String], indexes: &[usize], wanted: &[String]| -> Vec<PortId> {
            indexes.iter().zip(wanted).filter_map(|(i, w)| ids.get(*i).filter(|id| id.name == *w && names.get(*i) == Some(w)).cloned()).collect()
        };
        let (own_in, own_out) = (own(&in_ids, &in_names, &device.in_indexes, &device.inputs), own(&out_ids, &out_names, &device.out_indexes, &device.outputs));
        let in_conns = RefCell::new(Vec::new());
        let in_states = survey(&[], &in_names, &|id| {
            if !own_in.contains(id) { return Ok(()); }
            let port = port_for(&ins, id).ok_or("the port is gone")?;
            let mut inp = MidiInput::new("osc-bridge-learn-in").map_err(|e| e.to_string())?;
            inp.ignore(Ignore::None);
            let (sink, t0, port_name) = (got.clone(), since.clone(), id.name.clone());
            let conn = inp.connect(port, "osc-bridge-learn-in", move |_, msg, _| {
                let at = t0.lock().ok().and_then(|t| t.map(|t| t.elapsed())).unwrap_or_default();
                if let Ok(mut g) = sink.lock() { g.push(Heard { port: port_name.clone(), at, msg: msg.to_vec() }); }
            }, ()).map_err(|e| e.to_string())?;
            in_conns.borrow_mut().push(conn);
            Ok(())
        });
        let out_conns = RefCell::new(Vec::new());
        let out_states = survey(&out_names, &[], &|id| {
            if !own_out.contains(id) { return Ok(()); }
            let port = port_for(&outs, id).ok_or("the port is gone")?;
            let conn = MidiOutput::new("osc-bridge-learn-out").map_err(|e| e.to_string())?
                .connect(port, "osc-bridge-learn-out").map_err(|e| e.to_string())?;
            out_conns.borrow_mut().push((id.name.clone(), conn));
            Ok(())
        });
        let of_device: Vec<(PortId, PortState)> = in_states.into_iter().filter(|(id, _)| own_in.contains(id))
            .chain(out_states.into_iter().filter(|(id, _)| own_out.contains(id))).collect();
        if of_device.iter().any(|(_, s)| matches!(s, PortState::Failed { .. })) { return Err(OpenSurvey(of_device).into()); }
        Ok(MidiWire { outs: out_conns.into_inner(), _inputs: in_conns.into_inner(), got, since })
    }
}

impl Wire for MidiWire {
    fn send(&mut self, port: &str, msg: &[u8]) {
        if let Ok(mut t) = self.since.lock() { t.get_or_insert_with(std::time::Instant::now); }
        if let Some((_, out)) = self.outs.iter_mut().find(|(n, _)| n == port) { let _ = out.send(msg); }
    }
    fn heard(&mut self, listen: Duration) -> Vec<Heard> {
        std::thread::sleep(listen);
        self.got.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default()
    }
}

/// What a device's open found when a port of it failed: the state of each of its ports.
#[derive(Debug)]
pub(crate) struct OpenSurvey(pub Vec<(PortId, PortState)>);

impl std::fmt::Display for OpenSurvey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let failed: Vec<String> = self.0.iter().filter_map(|(id, s)| match s { PortState::Failed { cause } => Some(format!("{id}: {cause}")), _ => None }).collect();
        write!(f, "MIDI port could not be opened: {}", failed.join("; "))
    }
}

impl std::error::Error for OpenSurvey {}

/// The port name of the virtual test synth.
pub const TEST_SYNTH_PORT: &str = "osc-bridge Test Synth";

#[cfg(test)]
mod tests;
