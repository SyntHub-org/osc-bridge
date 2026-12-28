//! SysEx frame assembly and matching.

use anyhow::{anyhow, bail, Result};
use osd::{Algorithm, Device, Encoding, FramePart, FrameToken, IdentityPart};
use std::collections::HashMap;

/// A set of named values (int or bytes) bound during a command build.
#[derive(Debug, Clone, Default)]
pub struct Bindings(pub HashMap<String, Value>);

#[derive(Debug, Clone)]
pub enum Value {
    /// 7-bit value (0..=127)
    U7(u8),
    /// 14-bit value (0..=16383)
    U14(u16),
    /// Signed 32-bit value, sent as five 7-bit groups (Korg M3 and later)
    S32(i32),
    /// Raw byte sequence inserted at a placeholder position
    Bytes(Vec<u8>),
}

impl Bindings {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn set_u7(&mut self, k: &str, v: u8) {
        self.0.insert(k.into(), Value::U7(v & 0x7F));
    }
    pub fn set_u14(&mut self, k: &str, v: u16) {
        self.0.insert(k.into(), Value::U14(v & 0x3FFF));
    }
    pub fn set_s32(&mut self, k: &str, v: i32) {
        self.0.insert(k.into(), Value::S32(v));
    }
    pub fn set_bytes(&mut self, k: &str, v: Vec<u8>) {
        self.0.insert(k.into(), Value::Bytes(v));
    }
    pub fn get(&self, k: &str) -> Option<&Value> {
        self.0.get(k)
    }
}

/// A checksum element of a frame: its algorithm, the offset it starts at
/// (F0 = 0) and, optionally, how many bytes it covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Checksum {
    pub algorithm: Algorithm,
    pub from: usize,
    pub length: Option<usize>,
}

impl Checksum {
    /// The checksum a frame element stands for, if it is one.
    pub fn of_token(tok: &FrameToken) -> Option<Checksum> {
        match tok {
            FrameToken::Part(FramePart::Checksum {
                algorithm,
                from,
                length,
            }) => Some(Checksum {
                algorithm: *algorithm,
                from: *from as usize,
                length: length.map(|l| l as usize),
            }),
            _ => None,
        }
    }

    /// How the checksum reads in a message: `checksum twos7 from 5 length 3`.
    pub fn describe(&self) -> String {
        let name = algorithm_name(self.algorithm);
        match self.length {
            Some(l) => format!("checksum {name} from {} length {l}", self.from),
            None => format!("checksum {name} from {}", self.from),
        }
    }

    /// The checksum byte of `written`, the message so far (nothing after the
    /// checksum, never the closing F7). Refused when it does not fit in the 7
    /// bits of a MIDI data byte (`sum8`), or holds two bytes (`sum14`).
    pub fn compute(&self, written: &[u8]) -> Result<u8> {
        let byte = self.sum(written)?;
        if byte > 0x7F {
            bail!(
                "{}: the checksum is {byte}, which does not fit in the 7 bits of a MIDI data byte",
                self.describe()
            );
        }
        Ok(byte)
    }

    /// The sum of the bytes covered, whether or not a data byte holds it.
    fn sum(&self, written: &[u8]) -> Result<u8> {
        let end = match self.length {
            Some(l) => self
                .from
                .checked_add(l)
                .filter(|e| *e <= written.len())
                .ok_or_else(|| {
                    anyhow!(
                        "{}: {} bytes from offset {} run past the {} bytes written",
                        self.describe(),
                        l,
                        self.from,
                        written.len()
                    )
                })?,
            None => written.len(),
        };
        let covered = written
            .get(self.from..end)
            .filter(|c| !c.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "{}: offset {} is past the {} bytes written",
                    self.describe(),
                    self.from,
                    written.len()
                )
            })?;
        let Some(byte) = checksum_byte(self.algorithm, covered) else {
            bail!(
                "{}: the checksum holds two bytes, a frame takes one",
                self.describe()
            );
        };
        Ok(byte)
    }
}

/// Assemble a full SysEx frame: the device's header, then the body produced by
/// substituting bindings into `tokens`, closed by `close_sysex`.
pub fn build_frame(device: &Device, tokens: &[FrameToken], bindings: &Bindings) -> Result<Vec<u8>> {
    let (mut out, slots) = build_frame_deferred(device, tokens, bindings)?;
    finish_checksums(&mut out, &slots)?;
    Ok(out)
}

/// The device's SysEx header, empty when it declares none.
pub(crate) fn sysex_header(device: &Device) -> &[u8] {
    device
        .sysex
        .as_ref()
        .and_then(|s| s.header.as_deref())
        .unwrap_or_default()
}

/// Close a message the device's header opens with F0: F7 is added unless it
/// already ends with it.
fn close_sysex(device: &Device, message: &mut Vec<u8>) {
    if sysex_header(device).first() == Some(&0xF0) && message.last() != Some(&0xF7) {
        message.push(0xF7);
    }
}

/// `body` after the device's SysEx header, the message closed.
pub fn wrap_sysex(device: &Device, body: &[u8]) -> Vec<u8> {
    let mut buf = [sysex_header(device), body].concat();
    close_sysex(device, &mut buf);
    buf
}

/// Where a command's frame holds a checksum, left for after the command's script.
#[derive(Debug, Clone)]
pub struct ChecksumSlot {
    pub pos: usize,
    pub checksum: Checksum,
}

/// Like `build_frame`, but each checksum is checked as covering bytes of the
/// frame (its value is judged on the final bytes) then written as 0x00, and its place returned: the checksums are computed by
/// `finish_checksums` once the command's script has run.
pub fn build_frame_deferred(
    device: &Device,
    tokens: &[FrameToken],
    bindings: &Bindings,
) -> Result<(Vec<u8>, Vec<ChecksumSlot>)> {
    let mut out = Vec::with_capacity(32);
    let mut slots = Vec::new();
    out.extend_from_slice(sysex_header(device));
    for tok in tokens {
        match Checksum::of_token(tok) {
            Some(c) => {
                c.sum(&out)?;
                slots.push(ChecksumSlot {
                    pos: out.len(),
                    checksum: c,
                });
                out.push(0);
            }
            None => emit_token(tok, bindings, &mut out)?,
        }
    }
    close_sysex(device, &mut out);
    Ok((out, slots))
}

/// Write each slot's checksum, left to right, over the final bytes of `frame`
/// (a checksum covering an earlier slot sees its final value).
pub fn finish_checksums(frame: &mut [u8], slots: &[ChecksumSlot]) -> Result<()> {
    for s in slots {
        let b = s.checksum.compute(&frame[..s.pos])?;
        frame[s.pos] = b;
    }
    Ok(())
}

/// A whole message from `tokens` (F0 to F7 written in them, nothing added);
/// its checksums are computed by `Checksum`.
pub fn build_message(tokens: &[FrameToken], bindings: &Bindings) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(tokens.len());
    for tok in tokens {
        match Checksum::of_token(tok) {
            Some(c) => {
                let b = c.compute(&out)?;
                out.push(b);
            }
            None => emit_token(tok, bindings, &mut out)?,
        }
    }
    Ok(out)
}

/// The word that names an algorithm in a driver.
fn algorithm_name(a: Algorithm) -> &'static str {
    match a {
        Algorithm::Twos7 => "twos7",
        Algorithm::Sum7 => "sum7",
        Algorithm::Xor7 => "xor7",
        Algorithm::Sum8 => "sum8",
        Algorithm::Sum14 => "sum14",
    }
}

/// The checksum byte of `bytes`, as the `osd` reader computes it: on 7 bits,
/// except `sum8`, on 8 bits. None for an algorithm whose sum holds more than one
/// byte (`sum14`).
pub fn checksum_byte(algorithm: Algorithm, bytes: &[u8]) -> Option<u8> {
    match algorithm.of(bytes)[..] {
        [byte] => Some(byte),
        _ => None,
    }
}

/// The checksums no frame could compute, one line each (nothing refuses a
/// driver). `base` is the number of bytes written before the first token (the
/// header). A `from` at or past the token's smallest position is a problem
/// always; a length past it only when every earlier token has a fixed size,
/// else the build decides.
pub fn checksum_problems(tokens: &[FrameToken], base: usize) -> Vec<String> {
    let mut problems = Vec::new();
    let (mut min, mut fixed) = (base, true);
    for tok in tokens {
        if let Some(c) = Checksum::of_token(tok) {
            let what = c.describe();
            if c.from >= min {
                problems.push(format!(
                    "{what}: offset {} is not before the checksum, written at offset {min}",
                    c.from
                ));
            } else if let Some(l) = c
                .length
                .filter(|l| fixed && c.from.saturating_add(*l) > min)
            {
                problems.push(format!(
                    "{what}: {l} bytes from offset {} run past the {min} bytes written",
                    c.from
                ));
            }
            min += 1;
            continue;
        }
        match tok {
            FrameToken::Part(FramePart::Identity { part, index: None }) => {
                fixed = false;
                if *part == IdentityPart::Family {
                    min += 1;
                }
            }
            FrameToken::Part(FramePart::Arg {
                encoding: Some(Encoding::Ascii | Encoding::Bytes),
                ..
            }) => fixed = false,
            FrameToken::Part(FramePart::Arg {
                encoding: Some(Encoding::S32),
                ..
            }) => min += 5,
            _ => min += 1,
        }
    }
    problems
}

/// `tokens` with the identity elements (`{"identity": "family"}`, `member`,
/// with their `index`) written out as the model's bytes. A list the model
/// does not give, or gives empty, and an `index` outside the list are refused:
/// no pattern is shortened.
pub fn expand_identity(identity: &osd::Identity, tokens: &[FrameToken]) -> Result<Vec<FrameToken>> {
    let mut out = Vec::with_capacity(tokens.len());
    for t in tokens {
        let FrameToken::Part(FramePart::Identity { part, index }) = t else {
            out.push(t.clone());
            continue;
        };
        let bytes = match part {
            IdentityPart::Family => crate::device::kept_list(&identity.family),
            IdentityPart::Member => crate::device::kept_list(&identity.member),
        };
        match index {
            None if bytes.is_empty() => bail!(
                "identity {}: the model lists no bytes",
                format!("{part:?}").to_lowercase()
            ),
            Some(i) => {
                let byte = bytes.get(*i as usize).ok_or_else(|| {
                    anyhow!(
                        "identity {}: index {i} is outside its {} bytes",
                        format!("{part:?}").to_lowercase(),
                        bytes.len()
                    )
                })?;
                out.push(FrameToken::Byte(*byte));
            }
            None => out.extend(bytes.iter().map(|b| FrameToken::Byte(*b))),
        }
    }
    Ok(out)
}

/// Append the bytes of one frame element to `out`, a checksum computed over
/// what `out` already holds: for a message put together piece by piece.
pub fn append_token(tok: &FrameToken, bindings: &Bindings, out: &mut Vec<u8>) -> Result<()> {
    match Checksum::of_token(tok) {
        Some(c) => {
            let b = c.compute(out)?;
            out.push(b);
            Ok(())
        }
        None => emit_token(tok, bindings, out),
    }
}

/// Write the bytes of one frame element other than a checksum.
fn emit_token(tok: &FrameToken, b: &Bindings, out: &mut Vec<u8>) -> Result<()> {
    match tok {
        FrameToken::Byte(v) => out.push(*v),
        FrameToken::Placeholder(s) => {
            bail!("'{s}' is a placeholder written as text, which the engine does not read")
        }
        FrameToken::Part(FramePart::DeviceId) => emit_arg("dev", None, None, b, out)?,
        FrameToken::Part(FramePart::Arg {
            name,
            encoding,
            add,
        }) => emit_arg(name, *encoding, *add, b, out)?,
        FrameToken::Part(FramePart::Identity { part, .. }) => {
            bail!("the {part:?} bytes of the model are not expanded in this frame")
        }
        FrameToken::Part(FramePart::Capture(n)) => {
            bail!("a capture ({n}) is for a message recognised, not one sent")
        }
        FrameToken::Part(FramePart::Any) => {
            bail!("`any` is for a message recognised, not one sent")
        }
        FrameToken::Part(FramePart::Checksum { .. }) => {
            unreachable!("checksums are written by the callers")
        }
    }
    Ok(())
}

fn emit_arg(
    name: &str,
    encoding: Option<Encoding>,
    add: Option<u8>,
    b: &Bindings,
    out: &mut Vec<u8>,
) -> Result<()> {
    let val = b
        .get(name)
        .ok_or_else(|| anyhow!("unbound placeholder '{name}'"))?;
    // `add`: the value plus N on seven bits, a channel in a status nibble (Korg `3g`).
    if let Some(n) = add {
        return match val {
            Value::U7(v) => {
                out.push(seven_bits(name, u16::from(*v) + u16::from(n))?);
                Ok(())
            }
            _ => bail!("expected u7 for '{name}'"),
        };
    }
    match encoding {
        None => match val {
            Value::U7(v) => out.push(*v & 0x7F),
            Value::U14(v) => out.push(seven_bits(name, *v)?),
            Value::S32(_) | Value::Bytes(_) => bail!("expected u7 for '{name}'"),
        },
        Some(Encoding::U14Msb) => match val {
            Value::U14(v) => out.push(((*v >> 7) & 0x7F) as u8),
            Value::U7(v) => out.push((*v >> 7) & 0x7F), // almost always 0 but handle
            Value::S32(_) | Value::Bytes(_) => bail!("expected u14_msb for '{name}'"),
        },
        Some(Encoding::U14Lsb) => match val {
            Value::U14(v) => out.push((*v & 0x7F) as u8),
            Value::U7(v) => out.push(*v & 0x7F),
            Value::S32(_) | Value::Bytes(_) => bail!("expected u14_lsb for '{name}'"),
        },
        // Two's complement, bits 28-31 then 21-27, 14-20, 7-13, 0-6.
        Some(Encoding::S32) => match val {
            Value::S32(v) => {
                let u = *v as u32;
                out.extend([28, 21, 14, 7, 0].map(|sh| ((u >> sh) & 0x7F) as u8));
            }
            Value::U7(v) => out.extend([0, 0, 0, 0, *v & 0x7F]),
            Value::U14(v) => out.extend([0, 0, 0, ((*v >> 7) & 0x7F) as u8, (*v & 0x7F) as u8]),
            Value::Bytes(_) => bail!("expected s32 for '{name}', got bytes"),
        },
        Some(Encoding::Ascii) => match val {
            Value::Bytes(bs) => out.extend(ascii(name, bs)?.iter().filter(|b| **b > 0)),
            _ => bail!("expected ascii bytes for '{name}'"),
        },
        Some(Encoding::Bytes) => match val {
            Value::Bytes(bs) => out.extend_from_slice(ascii(name, bs)?),
            _ => bail!("expected bytes for '{name}'"),
        },
    }
    Ok(())
}

/// The data byte of `n`, refused when 7 bits cannot hold it.
fn seven_bits(name: &str, n: u16) -> Result<u8> {
    u8::try_from(n)
        .ok()
        .filter(|b| *b <= 0x7F)
        .ok_or_else(|| anyhow!("'{name}': {n} does not fit in the 7 bits of a MIDI data byte"))
}

/// `bytes` when a SysEx can carry them: a non-ASCII character is refused.
fn ascii<'a>(name: &str, bytes: &'a [u8]) -> Result<&'a [u8]> {
    if !bytes.is_ascii() {
        bail!("'{name}': a non-ASCII character does not fit in the 7 bits of a MIDI data byte");
    }
    Ok(bytes)
}

/// Convert an incoming OSC argument into a `Value` of its spec: a number outside
/// the `range` of the argument, else outside the width of its type, is refused.
pub fn coerce_arg(spec: &osd::Arg, osc_arg: &rosc::OscType) -> Result<Value> {
    use osd::ArgType;
    use rosc::OscType::*;
    let number = |width: [i64; 2]| -> Result<i64> {
        let [lo, hi] = spec.range.unwrap_or(width);
        let range = [lo.max(width[0]), hi.min(width[1])];
        crate::args::value(osc_arg, range, &format!("arg '{}'", spec.name))
            .map_err(anyhow::Error::msg)
    };
    match spec.ty {
        ArgType::U7 => Ok(Value::U7(number([0, 127])? as u8)),
        ArgType::U14 => Ok(Value::U14(number([0, 16383])? as u16)),
        ArgType::S32 => Ok(Value::S32(
            number([i32::MIN.into(), i32::MAX.into()])? as i32
        )),
        ArgType::Bool => Ok(Value::U7(number([0, 1])? as u8)),
        ArgType::Enum => {
            let values = spec
                .values
                .as_ref()
                .ok_or_else(|| anyhow!("enum arg '{}' missing values map", spec.name))?;
            let key = match osc_arg {
                String(s) => s.clone(),
                Int(i) => i.to_string(),
                Long(i) => i.to_string(),
                Float(f) => f.to_string(),
                Double(f) => f.to_string(),
                _ => bail!("enum arg '{}' expects string or int", spec.name),
            };
            let byte = match values.get(&key) {
                Some(v) => *v,
                None => key
                    .parse::<i64>()
                    .map_err(|_| anyhow!("enum arg '{}' has no value for '{key}'", spec.name))?,
            };
            let byte = crate::args::within(byte, [0, 127], &format!("enum arg '{}'", spec.name))
                .map_err(anyhow::Error::msg)?;
            Ok(Value::U7(byte as u8))
        }
        ArgType::String => match osc_arg {
            String(s) => Ok(Value::Bytes(s.as_bytes().to_vec())),
            _ => bail!("arg '{}' expects string", spec.name),
        },
        ArgType::S7 | ArgType::S14 => bail!(
            "arg '{}' is of type `{}`, which is not played over MIDI",
            spec.name,
            crate::device::arg_type_name(spec.ty)
        ),
        other => bail!("unsupported arg type '{other:?}' for '{}'", spec.name),
    }
}

/// Produce bindings for a parameter SET: the numbers of the SysEx `way` it is
/// sent by, and the value, refused outside the reference scale of the entry then
/// scaled to the way. A number of the way that an argument of `set_frame` cannot
/// hold whole is refused.
pub fn bindings_for_param_set(
    pt: &osd::Params,
    entry: &osd::ParamEntry,
    way: &osd::Way,
    val: &rosc::OscType,
) -> Result<Bindings> {
    check_numbers_fit(pt.set_frame.as_deref().unwrap_or_default(), way)?;
    let mut b = bindings_for_param_get(way);
    let scale = match entry.reference_scale() {
        Some(scale) => scale,
        // `osd` says why the scale is unknown.
        None => {
            return Err(entry.in_way(0, way).err().map_or_else(
                || anyhow!("param value: no known scale"),
                anyhow::Error::from,
            ))
        }
    };
    let val_int = crate::args::value(val, scale, "param value").map_err(anyhow::Error::msg)?;
    let sent = entry.in_way(val_int, way)?;
    match pt.value_type {
        Some(osd::ValueType::U7) => b.set_u7("val", sent as u8),
        Some(osd::ValueType::U14) => b.set_u14("val", sent as u16),
        Some(osd::ValueType::S32) => b.set_s32("val", sent as i32),
        Some(osd::ValueType::S7) => {
            bail!("the parameters are of `value_type` `s7`, which is not played")
        }
        Some(osd::ValueType::S14) => {
            bail!("the parameters are of `value_type` `s14`, which is not played")
        }
        None => bail!("the parameters declare no value_type: no SysEx value to set"),
    }
    Ok(b)
}

/// The values of the arguments `pr`, `p`, `c` and `r` for a SysEx way, each the
/// number of the same name; an absent one is 0.
pub(crate) fn sysex_numbers(way: &osd::Way) -> [i64; 4] {
    [way.pr, way.p, way.c, way.r].map(Option::unwrap_or_default)
}

/// The numbers of a SysEx way under the names of the arguments they fill.
fn named_numbers(way: &osd::Way) -> impl Iterator<Item = (&'static str, i64)> {
    let [pr, p, c, r] = sysex_numbers(way);
    [("pr", pr), ("p", p), ("c", c), ("r", r)]
        .into_iter()
        .chain(way.id.map(|id| ("id", id)))
}

/// Refuse a number of `way` outside 0 to 127 that an argument of `frame` would
/// truncate: one with no `encoding`, or with `add`, holds seven bits.
fn check_numbers_fit(frame: &[FrameToken], way: &osd::Way) -> Result<()> {
    for token in frame {
        let FrameToken::Part(FramePart::Arg {
            name,
            encoding,
            add,
        }) = token
        else {
            continue;
        };
        if encoding.is_some() && add.is_none() {
            continue;
        }
        if let Some((_, number)) =
            named_numbers(way).find(|(n, v)| n == name && !(0..=0x7F).contains(v))
        {
            bail!("the way gives {name} = {number}: the argument '{name}' of the frame holds 0 to 127");
        }
    }
    Ok(())
}

/// The numbers of a SysEx way as the parameter frames take them, each as wide as
/// it is; `id` stays unbound when the way gives none.
pub fn bindings_for_param_get(way: &osd::Way) -> Bindings {
    let mut b = Bindings::new();
    for (name, number) in named_numbers(way) {
        match number {
            0..=0x7F => b.set_u7(name, number as u8),
            0x80..=0x3FFF => b.set_u14(name, number as u16),
            // A number past 32 bits has no coding in a frame: its argument stays unbound.
            _ => {
                if let Ok(number) = i32::try_from(number) {
                    b.set_s32(name, number)
                }
            }
        }
    }
    b
}

#[cfg(test)]
mod tests;
