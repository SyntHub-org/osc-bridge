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
//! With `--test-synth`, the door also offers a virtual device, the catalogue's
//! `examples/test_synth` driver (`TestSynth`), so everything can be tried
//! without hardware.

use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{unbounded, Sender};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};
use crate::synthub::relay_protocol::{
    confirm_reply_frame, midi_in_frame, needs_confirmation, parse_door_frame, ports_frame, share_frame, ServerFrame,
};
use crate::midi_port::{input_ports, output_ports, port_for, report_failed, survey, PortId};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::TcpStream;
use std::time::{Duration, Instant};
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Message, WebSocket};

pub const DEFAULT_RELAY: &str = concat!("wss://", crate::synthub::online::service_host!(), "/relay");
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
    Ok((output_ports(&out).into_iter().map(|(n, _)| n).collect(), input_ports(&inp).into_iter().map(|(n, _)| n).collect()))
}

/// Open every port, each on its own; one that fails is said once, here, and the others go on.
/// Each input forwards what it receives to `incoming`.
fn open_ports(incoming: &Sender<(String, Vec<u8>)>) -> Result<Ports> {
    let mut ports = Ports::default();
    let probe_out = MidiOutput::new(CLIENT)?;
    let outs = output_ports(&probe_out);
    let out_names: Vec<String> = outs.iter().map(|(n, _)| n.clone()).collect();
    let opened = RefCell::new(Vec::new());
    let states = survey(&out_names, &[], &|id| {
        let port = port_for(&outs, id).ok_or("the port is gone")?;
        let conn = MidiOutput::new(CLIENT).map_err(|e| e.to_string())?.connect(port, CLIENT).map_err(|e| e.to_string())?;
        opened.borrow_mut().push((id.name.clone(), conn));
        Ok(())
    });
    report_failed("output", &states);
    for (name, conn) in opened.into_inner() {
        if !ports.outputs.contains_key(&name) { ports.outputs.insert(name.clone(), conn); ports.names.0.push(name); }
    }
    ports.ids.0 = states.into_iter().map(|(id, _)| id).collect();
    let probe_in = MidiInput::new(CLIENT)?;
    let ins = input_ports(&probe_in);
    let in_names: Vec<String> = ins.iter().map(|(n, _)| n.clone()).collect();
    let opened_in = RefCell::new(Vec::new());
    let states = survey(&[], &in_names, &|id| {
        let port = port_for(&ins, id).ok_or("the port is gone")?;
        let mut inp = MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
        inp.ignore(Ignore::None);
        let (tx, label) = (incoming.clone(), id.name.clone());
        let conn = inp.connect(port, CLIENT, move |_, msg, _| {
            if msg.first() != Some(&0xF8) && msg.first() != Some(&0xFE) {
                let _ = tx.send((label.clone(), msg.to_vec()));
            }
        }, ()).map_err(|e| e.to_string())?;
        opened_in.borrow_mut().push((id.name.clone(), conn));
        Ok(())
    });
    for (name, conn) in opened_in.into_inner() { ports.inputs.push(conn); ports.names.1.push(name); }
    report_failed("input", &states);
    ports.ids.1 = states.into_iter().map(|(id, _)| id).collect();
    Ok(ports)
}

pub use crate::midi_port::TEST_SYNTH_PORT;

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
        Self { sound: [64, 0, 0, 40, 0] }
    }
}

impl TestSynth {
    pub const IDENTITY_REPLY: [u8; 15] = [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x7D, 0x01, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0xF7];
    pub const DUMP_REQUEST: [u8; 5] = [0xF0, 0x7D, 0x01, 0x10, 0xF7];
    /// The patch message's header; the five values and F7 follow.
    pub const PATCH: [u8; 4] = [0xF0, 0x7D, 0x01, 0x20];
    /// The CC of each value of the sound, in order.
    const SOUND_CC: [u8; 5] = [74, 71, 73, 72, 70];

    /// What the synth sends in answer to `msg`.
    pub fn answer(&mut self, msg: &[u8]) -> Option<Vec<u8>> {
        match msg.first()? {
            0xF0 if msg == crate::recognition::IDENTITY_REQUEST => Some(Self::IDENTITY_REPLY.to_vec()),
            0xF0 if msg == Self::DUMP_REQUEST => Some([&Self::PATCH[..], &self.sound, &[0xF7]].concat()),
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
    data.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

/// Play one message on `port`: a real output, or the test synth, whose
/// answer goes back as if received.
fn deliver(ports: &mut Ports, incoming: &Sender<(String, Vec<u8>)>, synth: &mut Option<TestSynth>, port: &str, data: &[u8]) {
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
    let (tx, rx) = unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            if tx.send(line.ok()).is_err() { return; }
        }
        let _ = tx.send(None);
    });
    rx
}

/// The port names that contain one of the `--private-port` fragments.
fn private_port_names<'a>(names: impl Iterator<Item = &'a String>, fragments: &[String]) -> Vec<String> {
    let mut out: Vec<String> = names.filter(|n| fragments.iter().any(|f| n.to_lowercase().contains(&f.to_lowercase())))
        .cloned().collect();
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
    // One TLS crypto provider for the process (several may be compiled in).
    let _ = rustls::crypto::ring::default_provider().install_default();
    let file = crate::synthub::online::account_file();
    let known = file.as_ref().and_then(|f| std::fs::read_to_string(f).ok()).map(|s| s.trim().to_string());
    let url = match &known {
        Some(id) if !id.is_empty() => format!("{server}?user={id}"),
        _ => server.to_string(),
    };
    let (mut ws, _) = tungstenite::connect(url.as_str()).with_context(|| format!("connect to {server}"))?;
    let hello = loop {
        match ws.read()? {
            Message::Text(t) => break parse_door_frame(&t),
            Message::Close(_) => return Err(anyhow!("the relay closed the connection")),
            _ => {}
        }
    };
    let (code, user) = match hello {
        Some(ServerFrame::Error { error }) => return Err(anyhow!("relay: {error}")),
        Some(ServerFrame::Hello { code, user }) => (code, user),
        _ => ("?".to_string(), String::new()),
    };
    let (code, user) = (code.as_str(), user.as_str());
    if let Some(f) = &file {
        if known.as_deref() != Some(user) {
            if let Some(dir) = f.parent() { let _ = std::fs::create_dir_all(dir); }
            let _ = std::fs::write(f, user);
        }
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
    let mut ports = open_ports(&in_tx)?;
    let typed = answers();
    let mut asking: VecDeque<ServerFrame> = VecDeque::new();
    let mut asked = false;
    let (mut always, mut nobody) = (false, false);
    let mut announce = true;
    let mut synth = test_synth.then(TestSynth::default);
    let mut last_scan = Instant::now();
    loop {
        if last_scan.elapsed() >= RESCAN {
            last_scan = Instant::now();
            if let Ok((o, i)) = port_names() {
                if ports_changed(&ports.ids.0, &PortId::list(&o)) || ports_changed(&ports.ids.1, &PortId::list(&i)) {
                    drop(ports);
                    ports = open_ports(&in_tx)?;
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
            println!("Devices: outputs [{}], inputs [{}]", outs.join(", "), ins.join(", "));
            ws.send(Message::Text(ports_frame(&outs, &ins).to_string().into()))?;
            let private = private_port_names(outs.iter().chain(&ins), private_ports);
            if !private.is_empty() {
                println!("Private (identity never recorded): {}", private.join(", "));
            }
            ws.send(Message::Text(share_frame(share, &private).to_string().into()))?;
        }
        while let Ok(line) = typed.try_recv() {
            let word = line.as_deref().map(|l| l.trim().to_lowercase());
            if word.is_none() { nobody = true; }
            if !asked { continue; }
            let accepted = matches!(word.as_deref(), Some("y" | "yes" | "a" | "always"));
            always |= matches!(word.as_deref(), Some("a" | "always"));
            if let Some(req) = asking.pop_front() {
                asked = false;
                answer(&mut ws, &mut ports, &in_tx, &mut synth, &req, accepted)?;
            }
        }
        if let Some(ServerFrame::Confirm { port, messages, bytes, why, .. }) = asking.front() {
            if always || nobody {
                let req = asking.pop_front().expect("front");
                if nobody && !always { println!("  x  refused (no terminal to ask)"); }
                answer(&mut ws, &mut ports, &in_tx, &mut synth, &req, always)?;
            } else if !asked {
                asked = true;
                let n = messages.len();
                println!();
                let port = if port.is_empty() { "?" } else { port.as_str() };
                match why {
                    Some(why) => {
                        println!("Your agent wants to {why}: {n} SysEx message(s) ({bytes} bytes) to {port}.");
                        println!("Accept only if you expect it: this program cannot check what they do.");
                    }
                    None => {
                        println!("Your agent wants to send {n} SysEx message(s) ({bytes} bytes) to {port}.");
                        println!("This can replace sounds or settings stored in the device.");
                    }
                }
                println!("Accept? [y]es / [n]o / [a]lways until this program stops");
            }
        }
        while let Ok((port, data)) = in_rx.try_recv() {
            println!("  <- {port}  {}", hex(&data));
            ws.send(Message::Text(midi_in_frame(&port, &data).to_string().into()))?;
        }
        match ws.read() {
            Ok(Message::Text(t)) => {
                let Some(frame) = parse_door_frame(&t) else { continue };
                match frame {
                    ServerFrame::MidiOut { port, data } => {
                        if needs_confirmation(&data) {
                            println!("  x  {port}  {}  (not confirmed)", hex(&data));
                            continue;
                        }
                        deliver(&mut ports, &in_tx, &mut synth, &port, &data);
                    }
                    ServerFrame::Confirm { .. } => asking.push_back(frame),
                    ServerFrame::ConfirmCancel { id } => {
                        if let Some(i) = asking.iter().position(|r| matches!(r, ServerFrame::Confirm { id: i, .. } if *i == id)) {
                            asking.remove(i);
                            if i == 0 && asked { asked = false; println!("  (the agent withdrew its request)"); }
                        }
                    }
                    ServerFrame::Paired => println!("An agent is connected. Only it can use this code; restart for a new one."),
                    ServerFrame::Error { error } => println!("relay error: {error}"),
                    ServerFrame::Hello { .. } => {}
                }
            }
            Ok(Message::Close(_)) => { println!("The relay closed the session."); return Ok(()); }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                println!("The relay closed the session.");
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Send an accepted batch, spaced by its `gap_ms`, then tell the server.
fn answer(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, ports: &mut Ports, incoming: &Sender<(String, Vec<u8>)>,
          synth: &mut Option<TestSynth>, req: &ServerFrame, accepted: bool) -> Result<()> {
    let ServerFrame::Confirm { id, port, messages, gap_ms, .. } = req else { return Ok(()) };
    if accepted {
        let gap = Duration::from_millis((*gap_ms).min(2000));
        for (i, m) in messages.iter().enumerate() {
            if i > 0 { std::thread::sleep(gap); }
            deliver(ports, incoming, synth, port, m);
        }
    } else {
        println!("  x  refused: nothing sent");
    }
    ws.send(Message::Text(confirm_reply_frame(id, accepted).to_string().into()))?;
    Ok(())
}

#[cfg(test)]
mod tests;
