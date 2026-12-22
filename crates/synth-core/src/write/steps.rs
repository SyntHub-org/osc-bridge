//! A write by steps: open, one write per chunk, close; the replies each step awaits.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use osd::{FileItem, FramePart, FrameToken, NumberAs, ReplyToken, SendToken, Step, StepKind};
use serde_json::Value;

use super::{Fault, FaultKind};

/// How long a reply is waited for when the step declares no delay.
const DEFAULT_REPLY_TIMEOUT_MS: i64 = 1000;

const ORDER: [StepKind; 3] = [StepKind::Open, StepKind::Write, StepKind::Close];

#[derive(Debug)]
enum State {
    /// The message of the step goes at this time, or at once.
    Ready(Option<Instant>),
    Waiting(Instant),
}

#[derive(Debug)]
pub(super) struct Run {
    steps: Vec<Step>,
    path: Option<String>,
    /// The step in `ORDER`, and the chunk of the write step.
    at: usize,
    chunk: usize,
    /// The times the current message was refused.
    refusals: i64,
    state: State,
    captured: HashMap<String, String>,
    /// Whether the open message went: the file may then be open.
    opened: bool,
    /// The last message given is the open one.
    opening: bool,
    pub(super) wrote: bool,
    pub(super) reached: usize,
}

pub(super) struct Advance {
    pub(super) message: Option<Vec<u8>>,
    pub(super) done: bool,
}

pub(super) enum Reply {
    Ignored,
    Taken,
}

/// The facts a message of a step is made of.
struct Facts<'a> {
    path: Option<&'a str>,
    size: usize,
    offset: usize,
    chunk: &'a [u8],
    captured: &'a HashMap<String, String>,
}

/// A message of no step, `enter.send`: it has the size of the file and no chunk.
pub(super) fn message(send: &[SendToken], size: usize) -> Result<Vec<u8>, String> {
    let captured = HashMap::new();
    build(
        send,
        None,
        &Facts {
            path: None,
            size,
            offset: 0,
            chunk: &[],
            captured: &captured,
        },
    )
}

impl Run {
    pub(super) fn new(steps: Vec<Step>, path: Option<String>) -> Run {
        Run {
            steps,
            path,
            at: 0,
            chunk: 0,
            refusals: 0,
            state: State::Ready(None),
            captured: HashMap::new(),
            opened: false,
            opening: false,
            wrote: false,
            reached: 0,
        }
    }

    pub(super) fn kind(&self) -> StepKind {
        ORDER[self.at.min(ORDER.len() - 1)]
    }

    pub(super) fn wake(&self) -> Option<Instant> {
        match self.state {
            State::Ready(at) => at,
            State::Waiting(deadline) => Some(deadline),
        }
    }

    pub(super) fn awaiting(&self) -> bool {
        matches!(self.state, State::Waiting(_))
    }

    fn step(&self) -> Result<&Step, String> {
        let kind = self.kind();
        self.steps
            .iter()
            .find(|s| s.step == kind)
            .ok_or_else(|| format!("no {} step is declared", format!("{kind:?}").to_lowercase()))
    }

    fn chunk_bytes(&self) -> usize {
        self.step()
            .ok()
            .and_then(|s| s.chunk_bytes)
            .unwrap_or(1)
            .max(1) as usize
    }

    fn build(&self, file: &[u8]) -> Result<Vec<u8>, String> {
        let step = self.step()?;
        let (offset, chunk) = if step.step == StepKind::Write {
            let size = self.chunk_bytes();
            let offset = self.chunk * size;
            (offset, &file[offset..file.len().min(offset + size)])
        } else {
            (0, &[][..])
        };
        build(
            &step.send,
            step.coding,
            &Facts {
                path: self.path.as_deref(),
                size: file.len(),
                offset,
                chunk,
                captured: &self.captured,
            },
        )
    }

    /// Gives the message due at `now`, one at most.
    pub(super) fn advance(&mut self, file: &[u8], now: Instant) -> Result<Advance, Fault> {
        let nothing = Advance {
            message: None,
            done: false,
        };
        match self.state {
            State::Waiting(deadline) if now >= deadline => {
                let step = self.step().map_err(Fault::refused)?;
                let ms = step.reply_timeout_ms.unwrap_or(DEFAULT_REPLY_TIMEOUT_MS);
                Err(Fault::new(
                    FaultKind::WriteTimeout,
                    Some(format!("a reply within {ms} ms")),
                    Some(format!("no reply within {ms} ms")),
                ))
            }
            State::Waiting(_) => Ok(nothing),
            State::Ready(Some(at)) if now < at => Ok(nothing),
            State::Ready(_) => {
                // A write step over an empty file sends nothing.
                if self.kind() == StepKind::Write && file.is_empty() {
                    self.at += 1;
                }
                if self.at >= ORDER.len() {
                    return Ok(Advance {
                        message: None,
                        done: true,
                    });
                }
                let message = self.build(file).map_err(Fault::refused)?;
                let step = self.step().map_err(Fault::refused)?;
                let kind = step.step;
                let reply = step.reply.is_some();
                let timeout = step
                    .reply_timeout_ms
                    .unwrap_or(DEFAULT_REPLY_TIMEOUT_MS)
                    .max(0) as u64;
                self.opening = kind == StepKind::Open;
                self.opened |= self.opening;
                if kind == StepKind::Write {
                    self.wrote = true;
                    self.reached = file.len().min((self.chunk + 1) * self.chunk_bytes());
                }
                if reply {
                    self.state = State::Waiting(now + Duration::from_millis(timeout));
                } else {
                    self.complete(file, now);
                }
                let done = self.at >= ORDER.len()
                    && matches!(self.state, State::Ready(Some(at)) if at <= now);
                Ok(Advance {
                    message: Some(message),
                    done,
                })
            }
        }
    }

    /// The current message is done: the next one, after the pause of the step.
    fn complete(&mut self, file: &[u8], now: Instant) {
        let delay = self.delay();
        self.refusals = 0;
        if self.kind() == StepKind::Write && (self.chunk + 1) * self.chunk_bytes() < file.len() {
            self.chunk += 1;
        } else {
            self.at += 1;
        }
        self.state = State::Ready(Some(now + delay));
    }

    fn delay(&self) -> Duration {
        let ms = self.step().ok().and_then(|s| s.delay_ms).unwrap_or(0);
        Duration::from_millis(ms.max(0) as u64)
    }

    pub(super) fn receive(
        &mut self,
        message: &[u8],
        file: &[u8],
        now: Instant,
    ) -> Result<Reply, Fault> {
        if !self.awaiting() {
            return Ok(Reply::Ignored);
        }
        let step = self.step().map_err(Fault::refused)?.clone();
        let fits = |reply: &Option<Vec<ReplyToken>>| match reply {
            Some(reply) => recognise(reply, message).map_err(Fault::refused),
            None => Ok(None),
        };
        if fits(&step.reply_cancel)?.is_some() {
            return Err(Fault::refused("the device abandoned the write"));
        }
        if fits(&step.reply_nak)?.is_some() {
            self.refusals += 1;
            let tries = step.retries.unwrap_or(1);
            if self.refusals >= tries {
                return Err(Fault::refused(format!(
                    "the device refused the message {tries} time(s)"
                )));
            }
            self.state = State::Ready(Some(now + self.delay()));
            return Ok(Reply::Taken);
        }
        if fits(&step.reply_wait)?.is_some() {
            let ms = step.reply_timeout_ms.unwrap_or(DEFAULT_REPLY_TIMEOUT_MS);
            self.state = State::Waiting(now + Duration::from_millis(ms.max(0) as u64));
            return Ok(Reply::Taken);
        }
        let Some(captured) = fits(&step.reply)? else {
            return Ok(Reply::Ignored);
        };
        self.captured.extend(captured);
        self.complete(file, now);
        Ok(Reply::Taken)
    }

    /// The last message given did not go.
    pub(super) fn send_failed(&mut self) {
        if self.opening {
            self.opened = false;
        }
    }

    /// The write failed: the close message, when the file may be open and the failure is not the
    /// close itself; an error when it cannot be built.
    pub(super) fn give_up(&mut self, file: &[u8]) -> Option<Result<Vec<u8>, String>> {
        if !self.opened || self.kind() == StepKind::Close {
            return None;
        }
        let at = self.at;
        self.at = ORDER.len() - 1;
        let close = self.build(file);
        self.at = at;
        Some(close)
    }
}

fn build(
    send: &[SendToken],
    coding: Option<osd::Coding>,
    facts: &Facts,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for token in send {
        match token {
            SendToken::Frame(t) => frame(t, &mut out)?,
            SendToken::Text(s) => out.extend_from_slice(s.as_bytes()),
            SendToken::File { item, as_ } => match item {
                FileItem::Path => out.extend_from_slice(
                    facts
                        .path
                        .ok_or("the path of the file is not known here")?
                        .as_bytes(),
                ),
                FileItem::Chunk => {
                    let coding = coding.ok_or("a chunk is sent by a step without a coding")?;
                    out.extend(osd::encode_chunk(coding, facts.chunk));
                }
                FileItem::Size => number(facts.size, *as_, &mut out)?,
                FileItem::Offset => number(facts.offset, *as_, &mut out)?,
                FileItem::ChunkSize => number(facts.chunk.len(), *as_, &mut out)?,
            },
            SendToken::Captured { name, .. } => {
                let value = facts.captured.get(name).ok_or_else(|| {
                    format!("'{name}' was not captured from the reply of the open step")
                })?;
                out.extend_from_slice(value.as_bytes());
            }
        }
    }
    Ok(out)
}

/// A byte of a frame, or the checksum of the bytes written so far.
fn frame(token: &FrameToken, out: &mut Vec<u8>) -> Result<(), String> {
    match token {
        FrameToken::Byte(b) => out.push(*b),
        FrameToken::Part(FramePart::Checksum {
            algorithm,
            from,
            length,
        }) => {
            let from = usize::from(*from);
            let end = length.map_or(out.len(), |l| from + usize::from(l));
            let covered = out
                .get(from..end)
                .ok_or("a checksum covers bytes past the ones written")?;
            match algorithm.of(covered)[..] {
                [byte] if byte <= 0x7F => out.push(byte),
                _ => return Err("a checksum does not fit in one MIDI data byte".into()),
            }
        }
        other => return Err(format!("{other:?} is not sent by a write")),
    }
    Ok(())
}

/// A number as ASCII digits, or else as four bytes of 7 bits, the most significant first.
fn number(n: usize, as_: Option<NumberAs>, out: &mut Vec<u8>) -> Result<(), String> {
    match as_ {
        Some(NumberAs::Decimal) => out.extend_from_slice(n.to_string().as_bytes()),
        None => {
            if n >= 1 << 28 {
                return Err(format!("{n} does not fit in four bytes of 7 bits"));
            }
            out.extend((0..4).rev().map(|i| ((n >> (7 * i)) & 0x7F) as u8));
        }
    }
    Ok(())
}

/// What `message` captures when it fits `reply` (a prefix of the message, its closing F7 left
/// out); None when it does not fit.
fn recognise(
    reply: &[ReplyToken],
    message: &[u8],
) -> Result<Option<HashMap<String, String>>, String> {
    let body = message.strip_suffix(&[0xF7]).unwrap_or(message);
    let mut at = 0usize;
    let mut got = HashMap::new();
    for token in reply {
        match token {
            ReplyToken::Frame(FrameToken::Byte(b)) => {
                if body.get(at) != Some(b) {
                    return Ok(None);
                }
                at += 1;
            }
            ReplyToken::Frame(FrameToken::Part(FramePart::Any | FramePart::Capture(_))) => {
                if at >= body.len() {
                    return Ok(None);
                }
                at += 1;
            }
            ReplyToken::Frame(_) => {
                return Err("a reply element the write does not recognise".into())
            }
            ReplyToken::CaptureJson(key) => {
                let Ok(json) = serde_json::from_slice::<Value>(&body[at.min(body.len())..]) else {
                    return Ok(None);
                };
                let text = match json.get(key) {
                    Some(Value::Number(n)) => n.to_string(),
                    Some(Value::String(s)) => s.clone(),
                    _ => return Ok(None),
                };
                got.insert(key.clone(), text);
                at = body.len();
            }
        }
    }
    Ok(Some(got))
}
