//! SysEx librarian: back up and restore a device's presets as `.syx` files.
//!
//! Generic on purpose. Almost every synth can send its memory as SysEx
//! ("bulk dump", triggered from its menu or by a dump-request message) and
//! reload it the same way. A `.syx` file is just those messages back to back,
//! the format every editor and librarian reads.
//!
//! Restoring overwrites the device's memory: callers must make that explicit
//! to the user.

use anyhow::{anyhow, bail, Context, Result};
use midir::{Ignore, MidiInput, MidiOutput};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// One piece of a MIDI byte stream, cut as the MIDI 1.0 specification does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MidiPart {
    /// A complete message (status byte and its data; real-time bytes left out).
    Message(Vec<u8>),
    /// Bytes that form no complete message: a SysEx left open or broken by a
    /// status byte, a truncated message, an undefined status byte.
    Dropped,
}

fn data_len(status: u8) -> Option<usize> {
    match status {
        0xC0..=0xDF | 0xF1 | 0xF3 => Some(1),
        0x80..=0xBF | 0xE0..=0xEF | 0xF2 => Some(2),
        0xF6 => Some(0),
        _ => None,
    }
}

/// Cut a byte stream into MIDI messages: status bytes, running status,
/// real-time bytes (F8–FF) that may sit anywhere and are left out, and SysEx
/// `F0 … F7`.
pub fn split_midi(bytes: &[u8]) -> Vec<MidiPart> {
    let mut out = Vec::new();
    let mut sysex: Option<Vec<u8>> = None;
    let mut running: Option<u8> = None;
    let mut cur: Vec<u8> = Vec::new();
    for &b in bytes {
        if b >= 0xF8 {
            continue;
        }
        if let Some(m) = sysex.as_mut() {
            if b < 0x80 {
                m.push(b);
                continue;
            }
            if b == 0xF7 {
                m.push(b);
                out.push(MidiPart::Message(sysex.take().unwrap()));
                continue;
            }
            sysex = None;
            out.push(MidiPart::Dropped);
        }
        if b < 0x80 {
            if cur.is_empty() {
                match running {
                    Some(r) => cur.push(r),
                    // A data byte with no status to follow carries nothing: skipped.
                    None => continue,
                }
            }
            cur.push(b);
        } else {
            if !cur.is_empty() {
                out.push(MidiPart::Dropped);
                cur.clear();
            }
            if b == 0xF0 {
                running = None;
                sysex = Some(vec![0xF0]);
                continue;
            }
            match data_len(b) {
                Some(0) => {
                    running = None;
                    out.push(MidiPart::Message(vec![b]));
                    continue;
                }
                Some(_) => {
                    running = if b < 0xF0 { Some(b) } else { None };
                    cur.push(b);
                }
                None => {
                    running = None;
                    out.push(MidiPart::Dropped);
                    continue;
                }
            }
        }
        if cur.len() > data_len(cur[0]).unwrap_or(0) {
            out.push(MidiPart::Message(std::mem::take(&mut cur)));
        }
    }
    if sysex.is_some() || !cur.is_empty() {
        out.push(MidiPart::Dropped);
    }
    out
}

/// Split a byte stream into complete `F0 … F7` messages. Everything else is
/// dropped; a real-time byte inside a SysEx does not interrupt it.
pub fn split_sysex(bytes: &[u8]) -> Vec<Vec<u8>> {
    split_midi(bytes)
        .into_iter()
        .filter_map(|p| match p {
            MidiPart::Message(m) if m.first() == Some(&0xF0) => Some(m),
            _ => None,
        })
        .collect()
}

/// Parse `"F0 43 20 00 F7"`, token by token: blanks between tokens, an optional
/// `0x`/`0X` prefix, any case; a token holds an even number of hex digits,
/// each pair one byte (`"F043"` is two bytes). A token that is not so, or a
/// data byte above 0x7F between an F0 and its F7, is an error naming it.
pub fn parse_hex(s: &str) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for tok in s.split_whitespace() {
        let digits = tok
            .strip_prefix("0x")
            .or_else(|| tok.strip_prefix("0X"))
            .unwrap_or(tok);
        if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
            bail!("{tok:?} is not a hex byte");
        }
        if !digits.len().is_multiple_of(2) {
            bail!("{tok:?} has an odd number of hex digits");
        }
        for i in (0..digits.len()).step_by(2) {
            out.push(
                u8::from_str_radix(&digits[i..i + 2], 16).map_err(|e| anyhow!("{tok:?}: {e}"))?,
            );
        }
    }
    let mut in_sysex = false;
    for (i, &b) in out.iter().enumerate() {
        if in_sysex {
            match b {
                0xF7 => in_sysex = false,
                0x80..=0xFF => bail!("byte {b:02X} at position {} is not a data byte (above 7F) inside a SysEx F0 … F7", i + 1),
                _ => {}
            }
        } else if b == 0xF0 {
            in_sysex = true;
        }
    }
    Ok(out)
}

/// Read the one SysEx message `F0 … F7` a string must hold, and nothing else.
pub fn parse_one_sysex(s: &str) -> Result<Vec<u8>> {
    let bytes = parse_hex(s)?;
    if bytes.first() != Some(&0xF0) {
        bail!("a SysEx message starts with F0");
    }
    if bytes.last() != Some(&0xF7) {
        bail!("a SysEx message ends with F7");
    }
    if bytes.iter().filter(|&&b| b == 0xF0).count() > 1 {
        bail!("exactly one SysEx message F0 … F7 is expected, the string holds several");
    }
    Ok(bytes)
}

/// Resolve a port given as an index (`"3"`) or a name fragment
/// (`"minilab"`, case-insensitive).
fn resolve_port<T>(ports: &[T], names: &[String], wanted: &str) -> Result<usize> {
    if let Ok(i) = wanted.parse::<usize>() {
        if i < ports.len() {
            return Ok(i);
        }
        bail!("no MIDI port at index {i} ({} available)", ports.len());
    }
    let w = wanted.to_lowercase();
    let hits: Vec<usize> = names
        .iter()
        .enumerate()
        .filter(|(_, n)| n.to_lowercase().contains(&w))
        .map(|(i, _)| i)
        .collect();
    match hits.as_slice() {
        [i] => Ok(*i),
        [] => bail!("no MIDI port named like {wanted:?}; ports: {names:?}"),
        _ => bail!(
            "{wanted:?} matches several ports: {:?}",
            hits.iter().map(|&i| &names[i]).collect::<Vec<_>>()
        ),
    }
}

/// What a capture brought back.
#[derive(Debug)]
pub struct Capture {
    pub messages: Vec<Vec<u8>>,
    pub bytes: usize,
}

/// The waits of a capture: the first reply, then the silence that ends it, and the longest it lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    /// How long the device has to send its first message (the driver's `dump.reply_timeout_ms`).
    pub first_reply: Duration,
    /// The silence after a message that ends the capture.
    pub idle: Duration,
    /// The longest the capture lasts, from its start.
    pub max: Duration,
}

/// Where the SysEx messages of a capture come from, and the clock that dates them.
pub trait Source {
    /// Waits at most `within` for the next SysEx message; None when `within` passes in silence.
    fn next(&mut self, within: Duration) -> Option<Vec<u8>>;
    /// Time elapsed since the capture began.
    fn elapsed(&self) -> Duration;
}

/// Collects the messages of `source`: the first within `window.first_reply` (else an error naming that
/// delay), then every one until `window.idle` of silence or `window.max` since the start, as a dump is
/// waited for (KnobKraft Orm).
pub fn collect(source: &mut impl Source, window: Window) -> Result<Vec<Vec<u8>>, String> {
    let mut messages = Vec::new();
    match source.next(window.first_reply) {
        Some(m) => messages.push(m),
        None => {
            return Err(format!(
                "no reply from the device within the driver's reply timeout ({} ms)",
                window.first_reply.as_millis()
            ))
        }
    }
    loop {
        let left = window.max.saturating_sub(source.elapsed());
        if left.is_zero() {
            break;
        }
        match source.next(window.idle.min(left)) {
            Some(m) => messages.push(m),
            None => break,
        }
    }
    Ok(messages)
}

/// The SysEx messages a MIDI input port delivers.
struct MidiSource {
    received: std::sync::mpsc::Receiver<Vec<u8>>,
    start: Instant,
}

impl Source for MidiSource {
    fn next(&mut self, within: Duration) -> Option<Vec<u8>> {
        self.received.recv_timeout(within).ok()
    }
    fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }
}

/// Listen on `in_port` and collect every SysEx message (`collect` over the port). If `request` is
/// given, send it on `out_port` first (a dump request). Without a request the person starts the dump
/// by hand: nothing received within `window.first_reply` is an empty capture.
pub fn capture(in_port: &str, request: Option<(&str, &[u8])>, window: Window) -> Result<Capture> {
    let mut input = MidiInput::new("osc-bridge-librarian-in")?;
    input.ignore(Ignore::None);
    let ports = input.ports();
    let names: Vec<String> = ports
        .iter()
        .map(|p| input.port_name(p).unwrap_or_default())
        .collect();
    let idx = resolve_port(&ports, &names, in_port)?;
    let (tx, received) = std::sync::mpsc::channel();
    let _conn = input
        .connect(
            &ports[idx],
            "osc-bridge-librarian-in",
            move |_, msg, _| {
                if msg.first() == Some(&0xF0) {
                    for m in split_sysex(msg) {
                        let _ = tx.send(m);
                    }
                }
            },
            (),
        )
        .map_err(|e| anyhow!("open MIDI in {:?}: {e}", names[idx]))?;

    let mut source = MidiSource {
        received,
        start: Instant::now(),
    };
    if let Some((out_port, bytes)) = request {
        send_messages(out_port, &split_sysex(bytes), Duration::ZERO)?;
    }
    let messages = match collect(&mut source, window) {
        Ok(m) => m,
        Err(_) if request.is_none() => Vec::new(),
        Err(e) => bail!(e),
    };
    let bytes = messages.iter().map(Vec::len).sum();
    Ok(Capture { messages, bytes })
}

/// The MIDI Identity Request, whatever device id it addresses.
pub fn is_identity_request(msg: &[u8]) -> bool {
    matches!(msg, [0xF0, 0x7E, _, 0x06, 0x01, 0xF7])
}

/// Whether a frame may change what the device keeps in memory: it is cut into
/// MIDI messages, and it waits for the person as soon as one is a SysEx other
/// than the Identity Request, or a part forms no complete message. A frame
/// without any F0 byte holds no SysEx and goes.
pub fn needs_confirmation(frame: &[u8]) -> bool {
    frame.contains(&0xF0)
        && split_midi(frame).iter().any(|p| match p {
            MidiPart::Dropped => true,
            MidiPart::Message(m) => m.first() == Some(&0xF0) && !is_identity_request(m),
        })
}

/// Send each message on `out_port`, waiting `gap` between messages — older
/// devices drop data when a dump arrives faster than they can write it.
pub fn send_messages(out_port: &str, messages: &[Vec<u8>], gap: Duration) -> Result<()> {
    let output = MidiOutput::new("osc-bridge-librarian-out")?;
    let ports = output.ports();
    let names: Vec<String> = ports
        .iter()
        .map(|p| output.port_name(p).unwrap_or_default())
        .collect();
    let idx = resolve_port(&ports, &names, out_port)?;
    let mut conn = output
        .connect(&ports[idx], "osc-bridge-librarian-out")
        .map_err(|e| anyhow!("open MIDI out {:?}: {e}", names[idx]))?;
    for (i, m) in messages.iter().enumerate() {
        conn.send(m)
            .map_err(|e| anyhow!("send message {}: {e}", i + 1))?;
        if !gap.is_zero() && i + 1 < messages.len() {
            std::thread::sleep(gap);
        }
    }
    Ok(())
}

/// Writes the `.syx` file `file` to `dev` on `out_port`, as its driver says
/// (`programs::restore`): `target` is a bank and number for a sound that
/// carries no place. A bank the driver says cannot be written is refused
/// before the port is opened. The number of messages sent.
pub fn restore_to_device(
    dev: &osd::Device,
    out_port: &str,
    file: &Path,
    target: Option<(&str, i64)>,
) -> Result<usize> {
    let msgs = read_syx(file)?;
    let channel = dev
        .midi_out
        .as_ref()
        .and_then(|m| m.default_channel)
        .unwrap_or(0)
        & 0x0F;
    let number = dev
        .identity
        .as_ref()
        .and_then(|i| crate::device::kept(&i.device_id))
        .and_then(|d| d.default)
        .map(|d| d as u8);
    if let Some((bank, n)) = target {
        crate::programs::store(dev, bank, n, Some(channel)).map_err(|e| anyhow!(e))?;
    }
    let output = MidiOutput::new("osc-bridge-librarian-out")?;
    let ports = output.ports();
    let names: Vec<String> = ports
        .iter()
        .map(|p| output.port_name(p).unwrap_or_default())
        .collect();
    let idx = resolve_port(&ports, &names, out_port)?;
    let mut conn = output
        .connect(&ports[idx], "osc-bridge-librarian-out")
        .map_err(|e| anyhow!("open MIDI out {:?}: {e}", names[idx]))?;
    crate::programs::restore(
        dev,
        &msgs,
        target,
        channel,
        number,
        &mut crate::programs::SystemClock,
        &mut |m: &[u8]| conn.send(m).map_err(|e| e.to_string()),
    )
    .map_err(|e| anyhow!(e))
}

/// Records the sounds `dev` sends on `in_port`, taking every message its
/// driver's sound transfers recognise whatever the channel. With `out_port`,
/// the driver's request is sent first (`programs.dump`).
pub fn backup_from_device(
    dev: &osd::Device,
    in_port: &str,
    out_port: Option<&str>,
    idle: Duration,
    max: Duration,
) -> Result<Capture> {
    /// Records the wait the driver asks instead of sleeping: it becomes the first-reply bound of `capture`.
    struct Asked(Duration);
    impl crate::programs::Clock for Asked {
        fn sleep(&mut self, d: Duration) {
            self.0 += d;
        }
    }
    let mut asked = Asked(Duration::ZERO);
    let request = match out_port {
        Some(port) => Some((
            port,
            crate::programs::dump_paced(dev, None, None, &mut asked)
                .map_err(|e| anyhow!(e))?
                .concat(),
        )),
        None => None,
    };
    // The reply timeout the description states bounds the wait for the first message only; without one,
    // or with no request sent, the first message has as long as the capture.
    let first_reply = if asked.0.is_zero() || request.is_none() {
        max
    } else {
        asked.0
    };
    let cap = capture(
        in_port,
        request.as_ref().map(|(p, b)| (*p, b.as_slice())),
        Window {
            first_reply,
            idle,
            max,
        },
    )?;
    let messages = crate::programs::backup_filter(dev, &cap.messages);
    let bytes = messages.iter().map(Vec::len).sum();
    Ok(Capture { messages, bytes })
}

pub fn write_syx(path: &Path, messages: &[Vec<u8>]) -> Result<()> {
    make_folder(path)?;
    std::fs::write(path, messages.concat()).with_context(|| format!("write {}", path.display()))
}

/// Writes what a device sent to `path`, and returns the path written. A file there is replaced
/// only when `replace` says so; otherwise, however late it came, it stays and what was received
/// goes to a new `.syx` file of the system's temporary folder, kept since it is the person's sound.
pub(crate) fn write_received(path: &Path, messages: &[Vec<u8>], replace: bool) -> Result<PathBuf> {
    use std::io::{ErrorKind, Write};
    if replace {
        write_syx(path, messages)?;
        return Ok(path.to_path_buf());
    }
    make_folder(path)?;
    let wrote = match std::fs::File::create_new(path) {
        Ok(mut file) => file
            .write_all(&messages.concat())
            .map(|()| path.to_path_buf()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let copy = new_temporary_syx(&format!("{stem}-"))?;
            write_syx(&copy, messages)?;
            Ok(copy)
        }
        Err(e) => Err(e),
    };
    wrote.with_context(|| format!("write {}", path.display()))
}

/// A new empty `.syx` file in the system's temporary folder, under a name of its own, kept.
pub(crate) fn new_temporary_syx(prefix: &str) -> Result<PathBuf> {
    let (_, path) = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(".syx")
        .tempfile()?
        .keep()?;
    Ok(path)
}

/// What a result says when `write_received` could not use the place asked for.
pub(crate) fn kept_aside(wanted: &Path, copy: &Path) -> String {
    format!(
        " A file appeared at {} while this was received and is left as it is: what was received is in a temporary file, \
         {}, which the system may purge. Move it where you want to keep it.",
        wanted.display(),
        copy.display()
    )
}

/// The refusal of a file in the way, which says how to give the agreement.
pub(crate) fn file_in_the_way(path: &Path) -> String {
    format!(
        "{} already exists: nothing was asked of the device. Ask the user, then call again with replace_file: true, \
         or give another path",
        path.display()
    )
}

fn make_folder(path: &Path) -> Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    Ok(())
}

pub fn read_syx(path: &Path) -> Result<Vec<Vec<u8>>> {
    let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let messages = split_sysex(&bytes);
    if messages.is_empty() {
        bail!("{} holds no complete SysEx message", path.display());
    }
    Ok(messages)
}

#[cfg(test)]
mod tests;
