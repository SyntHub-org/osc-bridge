//! `osc-bridge connect`: a relay door on this machine's MIDI ports.
//!
//! The command-line twin of the SyntHub service's browser door
//! (https://synthub.org/connect), for Safari users,
//! servers without a browser, and agents that run next to the hardware. It
//! opens a WebSocket to the hosted relay (protocol in `crate::synthub::relay_protocol`), shows
//! the pairing code, and moves bytes: `midi_out` frames to the named output
//! port, every message of every input to the server. Ports are rescanned
//! every few seconds, so a device plugged in later appears without restart.
//!
//! The account the server issues is kept in `<config>/osc-bridge/user`, so
//! the user stays the same from one run to the next.
//!
//! A message that may overwrite the device's memory (any SysEx but the
//! Identity Request) arrives as a `confirm` request: the door asks in the
//! terminal and sends it only if the person accepts.
//!
//! A device of the `private` list of the settings is recognised on this machine before anything is
//! said of its port (`private` module); in doubt the port stays private.
//!
//! With `--test-synth`, the door also offers a virtual device, the catalogue's
//! `examples/test_synth` driver (`TestSynth`), so everything can be tried
//! without hardware.

use crate::midi_port::{input_ports, output_ports, port_for, report_failed, survey, PortId};
use crate::synthub::relay_protocol::{
    confirm_reply_frame, midi_in_frame, needs_confirmation, parse_door_frame, ports_frame,
    ready_frame, share_frame, ServerFrame,
};
use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{unbounded, Sender};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::BufRead;
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

pub const DEFAULT_RELAY: &str =
    concat!("wss://", crate::synthub::online::service_host!(), "/relay");
const RESCAN: Duration = Duration::from_secs(3);
const READ_TIMEOUT: Duration = Duration::from_millis(5);

/// The client name of our own MIDI connections (`midi_port::is_program_port` leaves its ports out).
const CLIENT: &str = "osc-bridge-connect";

/// The open MIDI ports, by name, the names last sent to the server and the identities of every
/// port seen then, those that failed to open too.
#[derive(Default)]
struct Ports {
    outputs: HashMap<String, MidiOutputConnection>,
    inputs: Vec<MidiInputConnection<()>>,
    names: (Vec<String>, Vec<String>),
    ids: (Vec<PortId>, Vec<PortId>),
}

/// Whether the ports the system offers now are other than those `seen`: compared as sets of
/// identities, so two ports of one name left alone change nothing and a port that fails to open,
/// listed all the same, is not tried again until the set changes.
pub(crate) fn ports_changed(old: &[PortId], new: &[PortId]) -> bool {
    old.iter().collect::<HashSet<_>>() != new.iter().collect::<HashSet<_>>()
}

/// The names of the ports the system offers now.
fn port_names() -> Result<(Vec<String>, Vec<String>)> {
    let out = MidiOutput::new(CLIENT)?;
    let inp = MidiInput::new(CLIENT)?;
    Ok((
        output_ports(&out).into_iter().map(|(n, _)| n).collect(),
        input_ports(&inp).into_iter().map(|(n, _)| n).collect(),
    ))
}

/// Keep of `listed` the names that are there as many times as in `seen`.
fn retain_seen<P>(listed: &mut Vec<(String, P)>, seen: &[String]) {
    let names: Vec<String> = listed.iter().map(|(n, _)| n.clone()).collect();
    let count = |all: &[String], name: &String| all.iter().filter(|n| *n == name).count();
    listed.retain(|(name, _)| count(&names, name) == count(seen, name));
}

/// Open the ports the door may listen to: with a `private` list, recognise them first and keep
/// from the service those the list covers or that cannot be told apart from them.
fn open_recognised(
    private: &[String],
    test_synth: bool,
    door: &mut Door,
    incoming: &Sender<(String, Vec<u8>)>,
) -> Result<Ports> {
    if private.is_empty() {
        return open_ports(incoming, None);
    }
    let drivers = crate::synthub::online::cache_dir();
    let found = private::recognise_ports(
        private,
        drivers.as_deref(),
        test_synth,
        &crate::midi_port::open_hardware,
    )?;
    for line in &found.kept.notices {
        println!("{line}");
    }
    door.keep_private(&found.kept.ports);
    open_ports(incoming, Some(&found.seen))
}

/// Open every port, each on its own; one that fails is said once, here, and the others go on.
/// Each input forwards what it receives to `incoming`. With `seen`, the names of the outputs and
/// of the inputs recognised, only those are opened: a name the system now lists another number of
/// times is left for the next recognition.
fn open_ports(
    incoming: &Sender<(String, Vec<u8>)>,
    seen: Option<&(Vec<String>, Vec<String>)>,
) -> Result<Ports> {
    let mut ports = Ports::default();
    let probe_out = MidiOutput::new(CLIENT)?;
    let mut outs = output_ports(&probe_out);
    if let Some((seen, _)) = seen {
        retain_seen(&mut outs, seen);
    }
    let out_names: Vec<String> = outs.iter().map(|(n, _)| n.clone()).collect();
    let opened = RefCell::new(Vec::new());
    let states = survey(&out_names, &[], &|id| {
        let port = port_for(&outs, id).ok_or("the port is gone")?;
        let conn = MidiOutput::new(CLIENT)
            .map_err(|e| e.to_string())?
            .connect(port, CLIENT)
            .map_err(|e| e.to_string())?;
        opened.borrow_mut().push((id.name.clone(), conn));
        Ok(())
    });
    report_failed("output", &states);
    for (name, conn) in opened.into_inner() {
        if !ports.outputs.contains_key(&name) {
            ports.outputs.insert(name.clone(), conn);
            ports.names.0.push(name);
        }
    }
    ports.ids.0 = states.into_iter().map(|(id, _)| id).collect();
    let probe_in = MidiInput::new(CLIENT)?;
    let mut ins = input_ports(&probe_in);
    if let Some((_, seen)) = seen {
        retain_seen(&mut ins, seen);
    }
    let in_names: Vec<String> = ins.iter().map(|(n, _)| n.clone()).collect();
    let opened_in = RefCell::new(Vec::new());
    let states = survey(&[], &in_names, &|id| {
        let port = port_for(&ins, id).ok_or("the port is gone")?;
        let mut inp = MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
        inp.ignore(Ignore::None);
        let (tx, label) = (incoming.clone(), id.name.clone());
        let conn = inp
            .connect(
                port,
                CLIENT,
                move |_, msg, _| {
                    if msg.first() != Some(&0xF8) && msg.first() != Some(&0xFE) {
                        let _ = tx.send((label.clone(), msg.to_vec()));
                    }
                },
                (),
            )
            .map_err(|e| e.to_string())?;
        opened_in.borrow_mut().push((id.name.clone(), conn));
        Ok(())
    });
    for (name, conn) in opened_in.into_inner() {
        ports.inputs.push(conn);
        ports.names.1.push(name);
    }
    report_failed("input", &states);
    ports.ids.1 = states.into_iter().map(|(id, _)| id).collect();
    Ok(ports)
}

mod private;

pub use crate::midi_port::TEST_SYNTH_PORT;
pub use private::{kept_private, Kept};
pub(crate) use private::{kept_said, why_kept, Why};

/// A virtual synth for tests: answers the MIDI Identity Request as
/// manufacturer 7D (reserved for non-commercial use), family 1, model 1,
/// firmware 1.0, and sends every channel message it receives back, as if the
/// control had been moved on the device. It keeps one sound — cutoff,
/// resonance, attack, release, waveform, set by their CC — which it sends as
/// a patch dump when asked (`DUMP_REQUEST`) and replaces when it receives a
/// patch (`PATCH` followed by the five values), like a real synth's edit
/// buffer.
pub struct TestSynth {
    sound: [u8; 5],
}

impl Default for TestSynth {
    fn default() -> Self {
        Self {
            sound: [64, 0, 0, 40, 0],
        }
    }
}

impl TestSynth {
    pub const IDENTITY_REPLY: [u8; 15] = [
        0xF0, 0x7E, 0x00, 0x06, 0x02, 0x7D, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0xF7,
    ];
    pub const DUMP_REQUEST: [u8; 5] = [0xF0, 0x7D, 0x01, 0x10, 0xF7];
    /// The patch message's header; the five values and F7 follow.
    pub const PATCH: [u8; 4] = [0xF0, 0x7D, 0x01, 0x20];
    /// The CC of each value of the sound, in order.
    const SOUND_CC: [u8; 5] = [74, 71, 73, 72, 70];

    /// What the synth sends in answer to `msg`.
    pub fn answer(&mut self, msg: &[u8]) -> Option<Vec<u8>> {
        match msg.first()? {
            0xF0 if msg == crate::recognition::IDENTITY_REQUEST => {
                Some(Self::IDENTITY_REPLY.to_vec())
            }
            0xF0 if msg == Self::DUMP_REQUEST => {
                Some([&Self::PATCH[..], &self.sound, &[0xF7]].concat())
            }
            0xF0 if msg.len() == 10 && msg.starts_with(&Self::PATCH) && msg[9] == 0xF7 => {
                self.sound.copy_from_slice(&msg[4..9]);
                None
            }
            0xB0..=0xBF if msg.len() == 3 => {
                if let Some(i) = Self::SOUND_CC.iter().position(|&cc| cc == msg[1]) {
                    self.sound[i] = msg[2];
                }
                Some(msg.to_vec())
            }
            0x80..=0xEF => Some(msg.to_vec()),
            _ => None,
        }
    }
}

fn hex(data: &[u8]) -> String {
    data.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Play one message on `port`: a real output, or the test synth, whose
/// answer goes back as if received.
fn deliver(
    ports: &mut Ports,
    incoming: &Sender<(String, Vec<u8>)>,
    synth: &mut Option<TestSynth>,
    port: &str,
    data: &[u8],
) {
    if let Some(synth) = synth.as_mut().filter(|_| port == TEST_SYNTH_PORT) {
        println!("  -> {port}  {}", hex(data));
        if let Some(reply) = synth.answer(data) {
            let _ = incoming.send((TEST_SYNTH_PORT.to_string(), reply));
        }
        return;
    }
    match ports.outputs.get_mut(port) {
        Some(conn) => match conn.send(data) {
            Ok(()) => println!("  -> {port}  {}", hex(data)),
            Err(e) => println!("  x  {port}  {}  ({e})", hex(data)),
        },
        None => println!("  x  {port} (no such output)  {}", hex(data)),
    }
}

/// The person's answers, one line each; `None` once the terminal is closed
/// (nobody left to ask: every request is refused).
fn answers() -> crossbeam_channel::Receiver<Option<String>> {
    answers_from(std::io::BufReader::new(std::io::stdin()))
}

/// `answers` read from `input`. A line that is not UTF-8 is no answer: it is passed over.
fn answers_from(
    input: impl BufRead + Send + 'static,
) -> crossbeam_channel::Receiver<Option<String>> {
    let (tx, rx) = unbounded();
    std::thread::spawn(move || {
        for line in input.lines() {
            let line = match line {
                Ok(line) => line,
                Err(e) if e.kind() == std::io::ErrorKind::InvalidData => continue,
                Err(_) => break,
            };
            if tx.send(Some(line)).is_err() {
                return;
            }
        }
        let _ = tx.send(None);
    });
    rx
}

/// Whether `--private-port` keeps this port private: its name contains one of the fragments,
/// case ignored. Read at the moment of each use, so a port plugged in later is private at once.
fn is_private(name: &str, fragments: &[String]) -> bool {
    fragments
        .iter()
        .any(|f| name.to_lowercase().contains(&f.to_lowercase()))
}

/// The private ones among these port names, for the person's terminal.
fn private_port_names<'a>(
    names: impl Iterator<Item = &'a String>,
    fragments: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = names
        .filter(|n| is_private(n, fragments))
        .cloned()
        .collect();
    out.sort();
    out.dedup();
    out
}

fn set_read_timeout(ws: &WebSocket<MaybeTlsStream<TcpStream>>, t: Duration) -> Result<()> {
    match ws.get_ref() {
        MaybeTlsStream::Plain(s) => s.set_read_timeout(Some(t))?,
        MaybeTlsStream::Rustls(s) => s.get_ref().set_read_timeout(Some(t))?,
        _ => return Err(anyhow!("unsupported relay stream")),
    }
    Ok(())
}

/// Connect this machine's MIDI ports to the relay at `server` until the
/// connection closes or the process is stopped.
pub fn run(server: &str, share: bool, test_synth: bool, private_ports: &[String]) -> Result<()> {
    // Settings that cannot be read refuse the door before the relay hears of this machine.
    let private = crate::synthub::online::read_settings()?.private;
    // One TLS crypto provider for the process (several may be compiled in).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let file = crate::synthub::online::account_file();
    let known = file
        .as_deref()
        .and_then(crate::synthub::online::read_account);
    let url = match &known {
        Some(id) => format!("{server}?user={id}"),
        None => server.to_string(),
    };
    let (mut ws, _) =
        tungstenite::connect(url.as_str()).with_context(|| format!("connect to {server}"))?;
    let hello = loop {
        match ws.read()? {
            Message::Text(t) => break parse_door_frame(&t),
            Message::Close(_) => return Err(anyhow!("the relay closed the connection")),
            _ => {}
        }
    };
    let (code, user) = match hello {
        Some(ServerFrame::Error { error }) => return Err(anyhow!("relay: {error}")),
        Some(ServerFrame::Hello { code, user }) if crate::synthub::online::is_user_id(&user) => {
            (code, user)
        }
        _ => {
            return Err(anyhow!(
                "the relay's first message names no account: the door is not opened"
            ))
        }
    };
    let (code, user) = (code.as_str(), user.as_str());
    if let Some(replaced) = file
        .as_deref()
        .and_then(|f| crate::synthub::online::keep_account(f, user))
    {
        eprintln!("{replaced}");
    }
    println!("Relay code: {code}");
    println!();
    println!("1. In your AI assistant, add this remote MCP server once:");
    println!("   {}/u/{user}/mcp", crate::synthub::online::SERVER);
    println!("2. Tell the agent: \"My osc-bridge relay code is {code}\"");
    println!("3. Keep this running while you play (Ctrl-C to stop).");
    println!();
    set_read_timeout(&ws, READ_TIMEOUT)?;

    let (in_tx, in_rx) = unbounded::<(String, Vec<u8>)>();
    let mut door = Door::new(share, private_ports);
    let mut ports = open_recognised(&private, test_synth, &mut door, &in_tx)?;
    let typed = answers();
    let mut auto = Auto::default();
    let mut announce = true;
    let mut synth = test_synth.then(TestSynth::default);
    let mut last_scan = Instant::now();
    macro_rules! wiring {
        ($effects:expr) => {
            apply(
                $effects, &mut door, &mut auto, &mut ws, &mut ports, &in_tx, &mut synth,
            )?
        };
    }
    loop {
        // With a private list, a change of ports waits for the accepted request being sent.
        if last_scan.elapsed() >= RESCAN && (private.is_empty() || !door.sending()) {
            last_scan = Instant::now();
            if let Ok((o, i)) = port_names() {
                if ports_changed(&ports.ids.0, &PortId::list(&o))
                    || ports_changed(&ports.ids.1, &PortId::list(&i))
                {
                    drop(ports);
                    // What the closed ports left unread is dropped: their devices are to be recognised again.
                    if !private.is_empty() {
                        while in_rx.try_recv().is_ok() {}
                    }
                    ports = open_recognised(&private, test_synth, &mut door, &in_tx)?;
                    announce = true;
                }
            }
        }
        if announce {
            announce = false;
            let (mut outs, mut ins) = ports.names.clone();
            if test_synth {
                outs.push(TEST_SYNTH_PORT.into());
                ins.push(TEST_SYNTH_PORT.into());
            }
            println!(
                "Devices: outputs [{}], inputs [{}]",
                outs.join(", "),
                ins.join(", ")
            );
            let mut hidden = private_port_names(outs.iter().chain(&ins), private_ports);
            hidden.extend(outs.iter().chain(&ins).filter(|n| door.private(n)).cloned());
            hidden.sort();
            hidden.dedup();
            if !hidden.is_empty() {
                println!("Private (never sent to the service): {}", hidden.join(", "));
            }
            for frame in door.announce(&outs, &ins) {
                ws.send(Message::Text(frame.to_string().into()))?;
            }
        }
        while let Ok(line) = typed.try_recv() {
            let word = line.as_deref().map(|l| l.trim().to_lowercase());
            if word.is_none() {
                auto.nobody = true;
            }
            if !door.asked() {
                continue;
            }
            let accepted = matches!(word.as_deref(), Some("y" | "yes" | "a" | "always"));
            auto.always |= matches!(word.as_deref(), Some("a" | "always"));
            let effects = door.on_answer(accepted, Instant::now());
            wiring!(effects);
        }
        {
            let effects = door.tick(Instant::now());
            wiring!(effects);
        }
        while let Ok((port, data)) = in_rx.try_recv() {
            println!("  <- {port}  {}", hex(&data));
            if let Some(frame) = door.midi_in(&port, &data) {
                ws.send(Message::Text(frame.to_string().into()))?;
            }
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                let Some(frame) = parse_door_frame(&t) else {
                    continue;
                };
                match frame {
                    ServerFrame::Paired => println!(
                        "An agent is connected. Only it can use this code; restart for a new one."
                    ),
                    ServerFrame::Error { error } => println!("relay error: {error}"),
                    ServerFrame::Hello { .. } => {}
                    frame => {
                        let effects = door.on_frame(frame, Instant::now());
                        wiring!(effects);
                    }
                }
            }
            Ok(Message::Close(_)) => {
                println!("The relay closed the session.");
                return Ok(());
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                println!("The relay closed the session.");
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// What the door asks its wiring to do.
#[derive(Debug, Clone, PartialEq)]
enum Effect {
    /// Play `data` on the output `port`.
    Send { port: String, data: Vec<u8> },
    /// Answer the service's `listen` with this frame.
    Ready { frame: Value },
    /// Tell the service the person's answer to request `id`.
    Reply { id: Value, accepted: bool },
    /// Ask the person whether request `id` may send its `messages` (`bytes` in all) to `port`.
    Ask {
        id: Value,
        port: String,
        messages: usize,
        bytes: u64,
        why: Option<String>,
    },
    /// The agent withdrew the request being asked.
    Withdrawn,
    /// A message that needs the person's consent arrived as an ordinary one: nothing is sent.
    Unconfirmed { port: String, data: Vec<u8> },
    /// A message for a port the service was not told of: nothing is sent.
    NoOutput { port: String, data: Vec<u8> },
}

/// An accepted request being sent, one message after the other.
struct Batch {
    id: Value,
    port: String,
    messages: VecDeque<Vec<u8>>,
    gap: Duration,
    next_at: Instant,
}

/// The state of the relay's requests, with no I/O: frames, answers and the clock go in,
/// effects come out. A request waits its turn; the one accepted is sent a gap apart without
/// blocking, so the other frames go on being read.
///
/// The door also holds what the service may know of the ports: a private one is never named to
/// it nor heard by it, and only an output of the last announcement can be reached.
struct Door {
    share: bool,
    private_ports: Vec<String>,
    /// The port names the `private` list keeps, as the last recognition found them.
    kept: Vec<String>,
    /// The outputs of the last `ports` frame.
    outputs: Vec<String>,
    /// The inputs of the last `ports` frame.
    inputs: Vec<String>,
    waiting: VecDeque<ServerFrame>,
    asked: bool,
    batch: Option<Batch>,
}

impl Door {
    fn new(share: bool, private_ports: &[String]) -> Self {
        Self {
            share,
            private_ports: private_ports.to_vec(),
            kept: Vec::new(),
            outputs: Vec::new(),
            inputs: Vec::new(),
            waiting: VecDeque::new(),
            asked: false,
            batch: None,
        }
    }

    /// The ports the last recognition keeps private, whole names, beside `--private-port`.
    fn keep_private(&mut self, ports: &[String]) {
        self.kept = ports.to_vec();
    }

    /// Whether the service is to know nothing of this port.
    fn private(&self, name: &str) -> bool {
        is_private(name, &self.private_ports) || self.kept.iter().any(|k| k == name)
    }

    /// Whether an accepted request is being sent.
    fn sending(&self) -> bool {
        self.batch.is_some()
    }

    /// The frames telling the service of the ports the machine has now.
    fn announce(&mut self, outputs: &[String], inputs: &[String]) -> Vec<Value> {
        let shared = |names: &[String]| -> Vec<String> {
            names.iter().filter(|n| !self.private(n)).cloned().collect()
        };
        let (outputs, inputs) = (shared(outputs), shared(inputs));
        let frames = vec![ports_frame(&outputs, &inputs), share_frame(self.share)];
        self.outputs = outputs;
        self.inputs = inputs;
        frames
    }

    /// The frame for a message received on `port`; none for a private port.
    fn midi_in(&self, port: &str, data: &[u8]) -> Option<Value> {
        (!self.private(port)).then(|| midi_in_frame(port, data))
    }

    /// Whether a request is being asked of the person.
    fn asked(&self) -> bool {
        self.asked
    }

    fn on_frame(&mut self, frame: ServerFrame, _now: Instant) -> Vec<Effect> {
        match frame {
            ServerFrame::Listen { opened: Some(id) } => {
                vec![Effect::Ready {
                    frame: ready_frame(&self.outputs, &self.inputs, id),
                }]
            }
            ServerFrame::MidiOut { port, data } if !self.outputs.contains(&port) => {
                vec![Effect::NoOutput { port, data }]
            }
            ServerFrame::Confirm { id, port, .. } if !self.outputs.contains(&port) => {
                vec![Effect::Reply {
                    id,
                    accepted: false,
                }]
            }
            ServerFrame::MidiOut { port, data } if needs_confirmation(&data) => {
                vec![Effect::Unconfirmed { port, data }]
            }
            ServerFrame::MidiOut { port, data } => vec![Effect::Send { port, data }],
            ServerFrame::Confirm { .. } => {
                self.waiting.push_back(frame);
                self.advance()
            }
            ServerFrame::ConfirmCancel { id } => {
                let Some(i) = self
                    .waiting
                    .iter()
                    .position(|r| matches!(r, ServerFrame::Confirm { id: i, .. } if *i == id))
                else {
                    return Vec::new();
                };
                self.waiting.remove(i);
                let mut out = Vec::new();
                if i == 0 && self.asked {
                    self.asked = false;
                    out.push(Effect::Withdrawn);
                }
                out.extend(self.advance());
                out
            }
            _ => Vec::new(),
        }
    }

    /// The person's answer to the request asked.
    fn on_answer(&mut self, accepted: bool, now: Instant) -> Vec<Effect> {
        if !self.asked {
            return Vec::new();
        }
        self.asked = false;
        let Some(ServerFrame::Confirm {
            id,
            port,
            messages,
            gap_ms,
            ..
        }) = self.waiting.pop_front()
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        // A port that has become private since the question takes nothing.
        if accepted && self.outputs.contains(&port) {
            self.batch = Some(Batch {
                id,
                port,
                messages: messages.into(),
                gap: Duration::from_millis(gap_ms.min(2000)),
                next_at: now,
            });
            out.extend(self.tick(now));
        } else {
            out.push(Effect::Reply {
                id,
                accepted: false,
            });
            out.extend(self.advance());
        }
        out
    }

    /// What the clock brings: the next messages of the batch whose gap is over, and, once it
    /// ends, the next request.
    fn tick(&mut self, now: Instant) -> Vec<Effect> {
        let mut out = Vec::new();
        while let Some(b) = self.batch.as_mut() {
            if b.next_at > now {
                break;
            }
            let Some(data) = b.messages.pop_front() else {
                break;
            };
            out.push(Effect::Send {
                port: b.port.clone(),
                data,
            });
            b.next_at = now + b.gap;
            if b.messages.is_empty() {
                let done = self.batch.take().expect("batch");
                out.push(Effect::Reply {
                    id: done.id,
                    accepted: true,
                });
            }
        }
        out.extend(self.advance());
        out
    }

    /// Ask the request at the head of the line, when nothing is asked or being sent. A request
    /// whose port the last announcement no longer lists is refused, not asked.
    fn advance(&mut self) -> Vec<Effect> {
        let mut out = Vec::new();
        if self.asked || self.batch.is_some() {
            return out;
        }
        while let Some(ServerFrame::Confirm {
            id,
            port,
            messages,
            bytes,
            why,
            ..
        }) = self.waiting.front()
        {
            if self.outputs.contains(port) {
                self.asked = true;
                out.push(Effect::Ask {
                    id: id.clone(),
                    port: port.clone(),
                    messages: messages.len(),
                    bytes: *bytes,
                    why: why.clone(),
                });
                break;
            }
            out.push(Effect::Reply {
                id: id.clone(),
                accepted: false,
            });
            self.waiting.pop_front();
        }
        out
    }
}

/// Answers given for the rest of the run: `always` accepts, `nobody` (no terminal) refuses.
#[derive(Default)]
struct Auto {
    always: bool,
    nobody: bool,
}

/// Wire the effects of the door: ports, service and terminal. An answer given for the run
/// answers an `Ask` at once, its effects following.
fn apply(
    effects: Vec<Effect>,
    door: &mut Door,
    auto: &mut Auto,
    ws: &mut WebSocket<MaybeTlsStream<TcpStream>>,
    ports: &mut Ports,
    incoming: &Sender<(String, Vec<u8>)>,
    synth: &mut Option<TestSynth>,
) -> Result<()> {
    let mut todo: VecDeque<Effect> = effects.into();
    while let Some(effect) = todo.pop_front() {
        match effect {
            Effect::Send { port, data } => deliver(ports, incoming, synth, &port, &data),
            Effect::Ready { frame } => ws.send(Message::Text(frame.to_string().into()))?,
            Effect::Reply { id, accepted } => {
                if !accepted {
                    println!("  x  refused: nothing sent");
                }
                ws.send(Message::Text(
                    confirm_reply_frame(&id, accepted).to_string().into(),
                ))?;
            }
            Effect::Withdrawn => println!("  (the agent withdrew its request)"),
            Effect::Unconfirmed { port, data } => {
                println!("  x  {port}  {}  (not confirmed)", hex(&data))
            }
            Effect::NoOutput { port, data } => {
                println!("  x  {port} (no such output)  {}", hex(&data))
            }
            Effect::Ask {
                port,
                messages,
                bytes,
                why,
                ..
            } => {
                if auto.always || auto.nobody {
                    if auto.nobody && !auto.always {
                        println!("  x  refused (no terminal to ask)");
                    }
                    todo.extend(door.on_answer(auto.always, Instant::now()));
                    continue;
                }
                println!();
                let port = if port.is_empty() { "?" } else { port.as_str() };
                match why {
                    Some(why) => {
                        println!("Your agent wants to {why}: {messages} SysEx message(s) ({bytes} bytes) to {port}.");
                        println!(
                            "Accept only if you expect it: this program cannot check what they do."
                        );
                    }
                    None => {
                        println!("Your agent wants to send {messages} SysEx message(s) ({bytes} bytes) to {port}.");
                        println!("This can replace sounds or settings stored in the device.");
                    }
                }
                println!("Accept? [y]es / [n]o / [a]lways until this program stops");
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
