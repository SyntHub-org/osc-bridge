//! A driver as the engine holds it: the `osd::Device` that `osd` resolves from
//! a catalogue folder, plus what only the engine knows (the companion note, the
//! rules its blocks must meet to be used, the way it sends a control). The
//! format, its types, its conversion and the resolution of shared MIDI and maker
//! profiles belong to `osd`: a document of 0.4 to 0.7 is converted to `VERSION`
//! before it is read and resolved, one of 0.8 is read as written, and `osd`
//! carries a set that mixes them to 0.8.

use anyhow::{anyhow, bail, Context, Result};
use osd::{Device, FramePart, FrameToken, IdentityPart, ValueBits, Way};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The version of OSD an earlier document is converted to.
pub(crate) const VERSION: osd::Version = osd::Version::V0_7;

/// The latest version of OSD the engine reads.
const LATEST: osd::Version = osd::Version::V0_8;

/// Whether `text` states the version `LATEST` in its `$schema`.
fn states_latest(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text).is_ok_and(|doc| {
        doc.get("$schema")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|s| s.contains(&format!("/{}/", LATEST.name())))
    })
}

/// The fault of `osd` for the version `text` states, when it does not read it:
/// its `$schema` is asked about alone, in a document that says nothing else.
fn unread_version(text: &str, kind: osd::Kind) -> Option<osd::Fault> {
    let written: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut probe = match kind {
        osd::Kind::Device => serde_json::json!({ "device": { "name": "x", "osc_prefix": "/x" } }),
        _ => serde_json::json!({}),
    };
    probe["$schema"] = written.get("$schema")?.clone();
    osd::read(&probe.to_string(), kind)
        .err()
        .filter(|f| f.kind == osd::FaultKind::UnreadVersion)
}

/// The text of file `id` (a driver, or a maker profile `maker/_profile….`) as
/// it is read: in `LATEST` when it states it, else in `VERSION`; the fault of
/// `osd`, in that file, when it refuses the text.
fn converted(id: &str, text: &str) -> Result<String, osd::Fault> {
    let profile = id
        .split_once('/')
        .is_some_and(|(_, name)| name.starts_with("_profile"));
    let kind = if profile {
        osd::Kind::Profile
    } else {
        osd::Kind::Device
    };
    let target = if states_latest(text) { LATEST } else { VERSION };
    osd::convert_to(text, kind, target).map_err(|fault| {
        // `osd` may name a field of an unread version first: the version is the fault.
        let mut fault = unread_version(text, kind).unwrap_or(fault);
        fault.file.get_or_insert_with(|| id.to_string());
        if fault.kind == osd::FaultKind::UnreadVersion {
            fault
                .rule
                .push_str(&format!(". osc-bridge reads OSD up to {}", LATEST.name()));
        }
        fault
    })
}

/// The key marking, in the converted text of a driver that cannot say the width of its values
/// (0.4 or 0.5), each entry of `cc_params`. A `_` key is a note `osd` keeps as written, so the mark
/// follows its entry through `midi_of` to the resolved device.
const WIDTH_UNSAID: &str = "_osc_bridge_width_unsaid";

/// `converted` (the text `written` as it is read) with its entries of `cc_params` marked
/// `WIDTH_UNSAID` when `written` is of a version that does not say the width.
fn marked(written: &str, converted: String) -> String {
    let parse = |text: &str| serde_json::from_str::<serde_json::Value>(text).ok();
    let unsaid = parse(written).is_some_and(|doc| {
        doc.get("$schema")
            .and_then(serde_json::Value::as_str)
            .is_none_or(|s| s.contains("/0.4/") || s.contains("/0.5/"))
    });
    let Some(mut doc) = unsaid.then(|| parse(&converted)).flatten() else {
        return converted;
    };
    let entries = doc
        .pointer_mut("/cc_params/entries")
        .and_then(serde_json::Value::as_array_mut);
    for entry in entries
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_object_mut)
    {
        entry.insert(WIDTH_UNSAID.into(), true.into());
    }
    doc.to_string()
}

/// Gives each way of a marked entry the width its driver is played with, since the `value_bits` 14
/// the conversion writes on every NRPN and RPN says nothing of it: two data bytes when the way's
/// maximum is above 127, else one, a CC of two numbers keeping then its first number alone.
fn say_widths(device: &mut Device) {
    for entry in device.cc_params.iter_mut().flat_map(|t| &mut t.entries) {
        if entry.remarks.remove(WIDTH_UNSAID).is_none() {
            continue;
        }
        let meanings = entry.possible_meanings.iter_mut().flatten();
        let meanings_ways = meanings.filter_map(|m| m.ways.as_mut()).flatten();
        for way in entry.ways.iter_mut().chain(meanings_ways) {
            let wide = way.scale().is_some_and(|s| s[1] > 127);
            match way.ctrl_type.as_str() {
                "nrpn" | "rpn" => {
                    way.value_bits = Some(if wide {
                        ValueBits::Fourteen
                    } else {
                        ValueBits::Seven
                    })
                }
                "cc" if !wide => {
                    if let Some(numbers) = way.ctrl_index.as_mut().filter(|n| n.len() == 2) {
                        numbers.truncate(1);
                        way.value_bits = None;
                    }
                }
                _ => {}
            }
        }
    }
}

/// The files of a catalogue as `osd` resolves them: each one
/// converted as it is asked for, the file it comes from left as it is. A file
/// the converter refuses is handed over as written and its fault kept.
struct Converted<'a> {
    files: &'a dyn osd::Files,
    refused: RefCell<Vec<(String, osd::Fault)>>,
}

impl osd::Files for Converted<'_> {
    fn get(&self, id: &str) -> Option<String> {
        let text = self.files.get(id)?;
        match converted(id, &text) {
            Ok(converted) => Some(marked(&text, converted)),
            Err(fault) => {
                self.refused.borrow_mut().push((id.to_string(), fault));
                Some(text)
            }
        }
    }
}

/// The driver `id` of `files` as its firmware runs it, every file it is built
/// from converted as `converted` says first: the one way the engine resolves a driver,
/// wherever its files come from.
pub(crate) fn resolve(id: &str, files: &dyn osd::Files) -> Result<osd::Resolved, osd::Fault> {
    let files = Converted {
        files,
        refused: RefCell::default(),
    };
    let resolved = osd::resolve(id, &files);
    // A file only looked up (the device a virtual instrument stands for) is not read.
    let read = |file: &str| {
        resolved
            .as_ref()
            .map_or(true, |r| r.files.iter().any(|f| f == file))
    };
    match files
        .refused
        .into_inner()
        .into_iter()
        .find(|(file, _)| read(file))
    {
        Some((_, fault)) => Err(fault),
        None => resolved.map(|mut r| {
            say_widths(&mut r.device);
            r
        }),
    }
}

/// The key under which the companion note travels in a device's remarks
/// (`_` keys are notes for people that `osd` keeps as written).
const DOCS_KEY: &str = "_docs";

/// A catalogue folder read by `osd`: the file of id `maker/name` is
/// `<root>/maker/name.json`, a profile `maker/family` the file
/// `<root>/maker/_profile.family.json`.
pub struct Folder(pub PathBuf);

impl osd::Files for Folder {
    fn get(&self, id: &str) -> Option<String> {
        let (maker, name) = id.split_once('/')?;
        let ok = |s: &str| !s.is_empty() && !s.starts_with('.') && !s.contains(['/', '\\']);
        if !ok(maker) || !ok(name) {
            return None;
        }
        std::fs::read_to_string(self.0.join(maker).join(format!("{name}.json"))).ok()
    }
}

/// Where a driver file sits in its catalogue: the folder holding the maker
/// folders, and the file's catalogue id (`maker/name`).
fn place(path: &Path) -> Result<(PathBuf, String)> {
    let abs = std::path::absolute(path).with_context(|| format!("{}", path.display()))?;
    let stem = abs
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("{}: not a driver file", path.display()))?;
    let maker_dir = abs
        .parent()
        .ok_or_else(|| anyhow!("{}: no catalogue folder", path.display()))?;
    let maker = maker_dir
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("{}: no catalogue folder", path.display()))?;
    let root = maker_dir
        .parent()
        .ok_or_else(|| anyhow!("{}: no catalogue folder", path.display()))?;
    Ok((root.to_path_buf(), format!("{maker}/{stem}")))
}

/// The files a driver given by its path is built from: itself, read where it is (a folder
/// the catalogue would not list included), the others from the catalogue folder around it.
struct Around<'a> {
    id: &'a str,
    file: &'a Path,
    folder: Folder,
}

impl osd::Files for Around<'_> {
    fn get(&self, id: &str) -> Option<String> {
        if id == self.id {
            std::fs::read_to_string(self.file).ok()
        } else {
            self.folder.get(id)
        }
    }
}

/// The driver at `path` as its firmware runs it: `osd` reads it, follows its
/// shared MIDI and completes its blocks from the maker's profiles, in the
/// catalogue folder around it. A driver `osd` refuses fails with `osd`'s
/// fault; one the engine cannot use fails naming the defect.
pub fn load<P: AsRef<Path>>(path: P) -> Result<Device> {
    let p = path.as_ref();
    let (root, id) = place(p)?;
    if !p.is_file() {
        bail!("reading {}: no such file", p.display());
    }
    let resolved = resolve(
        &id,
        &Around {
            id: &id,
            file: p,
            folder: Folder(root),
        },
    )
    .map_err(anyhow::Error::from)
    .with_context(|| p.display().to_string())?;
    check_blocks(&resolved.device).map_err(|e| anyhow!("{}: {e}", p.display()))?;
    Ok(resolved.device)
}

/// Whether `text`, as the driver `id` of the catalogue folder `root`, is a driver the engine can
/// use: `osd` resolves it and its blocks meet the engine's rules.
pub(crate) fn check_text(id: &str, text: &str, root: &Path) -> Result<()> {
    struct WithText<'a> {
        id: &'a str,
        text: &'a str,
        folder: Folder,
    }
    impl osd::Files for WithText<'_> {
        fn get(&self, id: &str) -> Option<String> {
            if id == self.id {
                Some(self.text.to_string())
            } else {
                self.folder.get(id)
            }
        }
    }
    let resolved = resolve(
        id,
        &WithText {
            id,
            text,
            folder: Folder(root.to_path_buf()),
        },
    )?;
    check_blocks(&resolved.device).map_err(|e| anyhow!("{id}: {e}"))
}

/// The driver file at `path` converted as `converted` says, none of its links followed:
/// what the file says of itself. It fails with `osd`'s fault when `osd` does not
/// read it as a driver.
pub fn read_own<P: AsRef<Path>>(path: P) -> Result<Device> {
    let p = path.as_ref();
    let (_, id) = place(p)?;
    let text = std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display()))?;
    let read = converted(&id, &text).and_then(|text| osd::read(&text, osd::Kind::Device));
    match read.map_err(|mut fault| {
        fault.file.get_or_insert(id);
        anyhow::Error::from(fault).context(p.display().to_string())
    })? {
        osd::Descriptor::Device(d) => Ok(*d),
        _ => bail!("{}: not a driver", p.display()),
    }
}

/// Whether the width of `way` is one the source does not say.
fn unknown_width(way: &Way) -> bool {
    way.value_bits == Some(ValueBits::Unknown)
}

/// The value a call asks for, as a way of `cc_params` would carry it: what a
/// `slice` is judged against.
pub(crate) struct Carried<'a> {
    /// The value as received.
    pub received: String,
    /// The value in the scale of a way.
    pub on: &'a mut dyn FnMut(&Way) -> Result<i64, String>,
}

/// The way the engine sends a control reached by `ways`: the first one written
/// whose kind is among `kinds`, that the device recognises, that holds in every
/// context, whose width and byte order the engine can write, and whose `slice`,
/// if it has one, holds the value the way would carry. Without `value`, a way
/// with a `slice` is not chosen. Without a way, why.
pub(crate) fn sendable_way<'a>(
    ways: &'a [Way],
    kinds: &[&str],
    mut value: Option<Carried>,
) -> Result<&'a Way, String> {
    let candidates = || {
        ways.iter().filter(|w| {
            kinds.contains(&w.ctrl_type.as_str()) && w.recognize != Some(osd::Direction::None)
        })
    };
    // Each way its `slice` sets aside, with what it would carry.
    let mut outside = Vec::new();
    for way in
        candidates().filter(|w| w.held_in.is_none() && w.byte_order.is_none() && !unknown_width(w))
    {
        let Some([low, high]) = way.slice else {
            return Ok(way);
        };
        let Some(value) = &mut value else {
            continue;
        };
        let carried = (value.on)(way)?;
        if (low..=high).contains(&carried) {
            return Ok(way);
        }
        let numbers: Vec<String> = way
            .ctrl_index
            .iter()
            .flatten()
            .map(ToString::to_string)
            .collect();
        outside.push(format!(
            "{} {} would carry {carried}, outside its slice {low} to {high}",
            way.ctrl_type,
            numbers.join(":")
        ));
    }
    if ways.is_empty() {
        return Err("the driver does not give the message of this control yet (no way)".into());
    }
    if candidates().any(unknown_width) {
        return Err(
            "the width of this way is unknown (`value_bits` \"unknown\"): it is not sent".into(),
        );
    }
    if candidates().any(|w| w.byte_order.is_some()) {
        return Err("the way of this control gives a byte order (`byte_order`), which is not played: it is not sent".into());
    }
    let mut held = Vec::new();
    if candidates().any(|w| w.held_in.is_some()) {
        held.push("the ways that hold only in some contexts (`in`) are not sent".to_string());
    }
    if let Some(value) = value.filter(|_| !outside.is_empty()) {
        held.push(format!(
            "no slice (`slice`) holds the value {} received: {}",
            value.received,
            outside.join("; ")
        ));
    }
    if held.is_empty() {
        Err(format!(
            "no way of this control that the device recognises can be sent ({})",
            kinds.join(", ")
        ))
    } else {
        Err(held.join("; "))
    }
}

/// The word a device kind is written with (`hardware` when none is stated).
pub fn kind_name(kind: Option<osd::DeviceKind>) -> &'static str {
    match kind {
        None | Some(osd::DeviceKind::Hardware) => "hardware",
        Some(osd::DeviceKind::Software) => "software",
    }
}

/// The word a command argument's type is written with.
pub fn arg_type_name(ty: osd::ArgType) -> &'static str {
    use osd::ArgType::*;
    match ty {
        U7 => "u7",
        U14 => "u14",
        S7 => "s7",
        S14 => "s14",
        S32 => "s32",
        Int => "int",
        Float => "float",
        Bool => "bool",
        String => "string",
        Enum => "enum",
    }
}

/// The word a program dump kind is written with.
pub fn dump_kind_name(kind: osd::DumpKind) -> &'static str {
    match kind {
        osd::DumpKind::None => "none",
        osd::DumpKind::Request => "request",
        osd::DumpKind::EditBuffer => "edit_buffer",
        osd::DumpKind::Manual => "manual",
    }
}

/// The word a trigger's channel mode is written with (`fixed` when none is stated).
pub fn channel_mode_name(mode: Option<osd::ChannelMode>) -> &'static str {
    match mode {
        None | Some(osd::ChannelMode::Fixed) => "fixed",
        Some(osd::ChannelMode::Basic) => "basic",
        Some(osd::ChannelMode::Omni) => "omni",
        Some(osd::ChannelMode::Auto) => "auto",
    }
}

/// What a reply is reported with, as one text: the address, then each
/// argument (`{name}` for an argument of the message or a capture).
pub fn emit_text(r: &osd::Reply) -> String {
    let Some((address, args)) = emitted(r) else {
        return String::new();
    };
    let mut out = address_text(&address);
    for a in &args {
        out.push(' ');
        match a {
            osd::Scalar::Arg(n) | osd::Scalar::Capture(n) => out.push_str(&format!("{{{n}}}")),
            osd::Scalar::Number(n) => out.push_str(&n.to_string()),
            osd::Scalar::Bool(b) => out.push_str(&b.to_string()),
            osd::Scalar::String(s) => out.push_str(s),
        }
    }
    out
}

/// The message a reply is reported with, its address and arguments: `emit` (0.8),
/// else `emit_osc` and `emit_args`. None when it gives none the engine sends.
pub(crate) fn emitted(r: &osd::Reply) -> Option<(osd::Address, Vec<osd::Scalar>)> {
    match (&r.emit, &r.emit_osc) {
        (Some(m), _) => as_forward(m).map(|f| (f.path, f.args.unwrap_or_default())),
        (None, Some(path)) => Some((path.clone(), r.emit_args.clone().unwrap_or_default())),
        (None, None) => None,
    }
}

/// The OSC message a command or a subscription sends: its `forward`, else the
/// first of its `ways` (0.8) the engine can write.
pub(crate) fn sent_message(
    forward: Option<&osd::Forward>,
    ways: Option<&[osd::OscMessage]>,
) -> Option<osd::Forward> {
    forward
        .cloned()
        .or_else(|| ways?.iter().find_map(as_forward))
}

/// Whether the engine can write or read the argument of an `osc` message: a
/// blob and a repeated argument are not played.
pub(crate) fn osc_arg_played(a: &osd::OscArg) -> bool {
    a.ty != osd::OscType::Blob && a.count.is_none()
}

/// An `osc` message of 0.8 in the form of a `forward`, its constants typed as
/// the message says and its free arguments taken by name. None when an argument
/// is not played.
fn as_forward(m: &osd::OscMessage) -> Option<osd::Forward> {
    let args = m
        .args
        .iter()
        .map(|a| {
            if !osc_arg_played(a) {
                return None;
            }
            match &a.value {
                osd::OscValue::Name(n) => Some(osd::Scalar::Arg(n.clone())),
                osd::OscValue::Const(v) => match (a.ty, v) {
                    (osd::OscType::Float32, _) => {
                        serde_json::Number::from_f64(v.as_f64()?).map(osd::Scalar::Number)
                    }
                    (_, serde_json::Value::Number(n)) => Some(osd::Scalar::Number(n.clone())),
                    (_, serde_json::Value::Bool(b)) => Some(osd::Scalar::Bool(*b)),
                    (_, serde_json::Value::String(s)) => Some(osd::Scalar::String(s.clone())),
                    _ => None,
                },
                osd::OscValue::ControlValue => None,
            }
        })
        .collect::<Option<Vec<_>>>()?;
    Some(osd::Forward {
        path: m.path.clone(),
        args: Some(args),
        remarks: Default::default(),
    })
}

/// The keys of a step of a file write (0.8) the engine does not play.
pub(crate) fn unplayed_step_keys(step: &osd::Step) -> Vec<&'static str> {
    [
        ("reply_nak", step.reply_nak.is_some()),
        ("reply_wait", step.reply_wait.is_some()),
        ("reply_cancel", step.reply_cancel.is_some()),
        ("retries", step.retries.is_some()),
    ]
    .into_iter()
    .filter_map(|(key, given)| given.then_some(key))
    .collect()
}

/// Whether `dev` is reached by MIDI.
fn is_midi(dev: &Device) -> bool {
    dev.device.transport.as_ref().map(|t| t.kind) != Some(osd::TransportKind::Osc)
}

/// Why the sheet gives `cmd` no MIDI message, if it gives none: no frame and no
/// script, or an empty frame where the value asked (an argument, a capture of
/// the address) would not leave, or with no header to send. Never for an OSC
/// device, whose messages are its `forward` and `ways`.
pub(crate) fn no_message(dev: &Device, cmd: &osd::Command) -> Option<&'static str> {
    if !is_midi(dev) || cmd.script.is_some() {
        return None;
    }
    let Some(frame) = &cmd.frame else {
        return Some("no `frame` and no `script`");
    };
    if !frame.is_empty() {
        return None;
    }
    if cmd.args.iter().flatten().next().is_some() || address_text(&cmd.osc).contains('{') {
        return Some("an empty `frame` and a value to send");
    }
    crate::frame::sysex_header(dev)
        .is_empty()
        .then_some("an empty `frame` and no SysEx header")
}

/// The kinds of way a control of `cc_params` is sent by.
pub(crate) const CONTROL_KINDS: [&str; 5] = ["cc", "nrpn", "rpn", "pBend", "chPress"];

/// The index of the entry of `cc_params` that answers each full address: the
/// last one written there, which hides the others.
pub(crate) fn answering_controls(dev: &Device) -> HashMap<String, usize> {
    dev.cc_params
        .iter()
        .flat_map(|t| t.entries.iter().enumerate())
        .map(|(n, e)| (full_osc_path(dev, &e.osc), n))
        .collect()
}

/// Whether two entries of `cc_params` are twins: whatever the value asked, the
/// engine sends the same bytes for both. Same channel, reference scale and
/// `transform`, and same ways it can send, in order, up to the first without a
/// `slice`.
pub(crate) fn twin_controls(dev: &Device, a: &osd::CcEntry, b: &osd::CcEntry) -> bool {
    let default = dev.cc_params.as_ref().and_then(|t| t.channel).unwrap_or(0);
    let channel = |e: &osd::CcEntry| e.channel.unwrap_or(default) & 0x0F;
    channel(a) == channel(b)
        && a.reference_scale() == b.reference_scale()
        && a.transform == b.transform
        && sent_ways(&a.ways) == sent_ways(&b.ways)
}

/// What makes the bytes of each way of a control the engine can send, up to the
/// first without a `slice`, which no later way is chosen after.
fn sent_ways(ways: &[Way]) -> Vec<impl PartialEq + '_> {
    let mut out = Vec::new();
    for w in ways.iter().filter(|w| {
        CONTROL_KINDS.contains(&w.ctrl_type.as_str())
            && w.recognize != Some(osd::Direction::None)
            && w.held_in.is_none()
            && w.byte_order.is_none()
            && !unknown_width(w)
    }) {
        out.push((
            &w.ctrl_type,
            &w.ctrl_index,
            w.scale(),
            w.value_bits == Some(ValueBits::Fourteen),
            w.sign_mode,
            w.slice,
            w.nrpn_lsb_range,
        ));
        if w.slice.is_none() {
            break;
        }
    }
    out
}

/// What `dev` describes and the engine does not play, as `(place, what)`: the
/// place is an OSC address or a resource. The driver loads; `lint`, `inspect`
/// and the start of the bridge say it.
pub(crate) fn not_played(dev: &Device) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let full = |osc: &str| full_osc_path(dev, osc);
    let answering = answering_controls(dev);
    let mut hidden = 0;
    let mut shared = None;
    for (n, e) in dev
        .cc_params
        .iter()
        .flat_map(|t| t.entries.iter().enumerate())
    {
        let address = full(&e.osc);
        if answering.get(&address) != Some(&n) {
            hidden += 1;
            shared.get_or_insert(address);
        }
    }
    if let Some(address) = shared {
        out.push((
            address,
            format!("each control hidden by a later entry at its address ({hidden} in `cc_params`, this address among them)"),
        ));
    }
    for e in dev.cc_params.iter().flat_map(|t| &t.entries) {
        if e.ways.iter().any(|w| w.byte_order.is_some()) {
            out.push((
                full(&e.osc),
                "a way with a byte order (`byte_order`)".into(),
            ));
        }
        if e.ways.iter().any(unknown_width) {
            out.push((
                full(&e.osc),
                "a way of unknown width (`value_bits` \"unknown\")".into(),
            ));
        }
    }
    if let Some(pt) = &dev.params {
        if let Some(ty @ (osd::ValueType::S7 | osd::ValueType::S14)) = pt.value_type {
            let ty = if ty == osd::ValueType::S7 {
                "s7"
            } else {
                "s14"
            };
            out.push(("params".into(), format!("a value of type `{ty}`")));
        }
    }
    let midi = is_midi(dev);
    let empty_set_frame = dev
        .params
        .as_ref()
        .is_some_and(|pt| pt.set_frame.as_ref().is_none_or(Vec::is_empty));
    if midi && empty_set_frame {
        out.push((
            "params".into(),
            "writing a parameter through an empty `set_frame`".into(),
        ));
    }
    for c in dev.commands.iter().flatten() {
        let address = full(&address_text(&c.osc));
        if let Some(why) = no_message(dev, c) {
            out.push((address.clone(), format!("a command with {why}")));
        }
        for a in c.args.iter().flatten() {
            if midi && matches!(a.ty, osd::ArgType::S7 | osd::ArgType::S14) {
                out.push((
                    address.clone(),
                    format!("an argument of type `{}` over MIDI", arg_type_name(a.ty)),
                ));
            }
        }
        if c.ways.iter().flatten().any(|m| as_forward(m).is_none()) {
            out.push((
                address,
                "an OSC message with a blob or a repeated argument".into(),
            ));
        }
    }
    for t in dev.triggers.iter().flat_map(|t| &t.entries) {
        if t.held_in.is_some() {
            out.push((full(&t.osc), "a trigger held to a context (`in`)".into()));
        }
        if t.ways.is_some() {
            out.push((
                full(&t.osc),
                "the OSC messages of a trigger (`ways`)".into(),
            ));
        }
    }
    // A way the engine can read is one `as_forward` can take.
    const UNPLAYED_MESSAGE: &str = "an OSC message with a blob or a repeated argument";
    for r in dev.replies.iter().flatten() {
        let way = r.ways.iter().flatten().next();
        let emits = emitted(r).is_some();
        let recognised = r.match_frame.is_some()
            || r.match_osc.is_some()
            || r.ways.iter().flatten().any(|m| as_forward(m).is_some());
        if emits && recognised {
            continue;
        }
        // The address it reports at, else the one it reads; 0.8 keeps the
        // `emit_osc` of a scripted reply as a note.
        let place = r
            .emit
            .as_ref()
            .map(|m| address_text(&m.path))
            .or_else(|| r.emit_osc.as_ref().map(address_text))
            .or_else(|| Some(r.remarks.get("_emit_osc")?.as_str()?.to_string()))
            .map(|a| full(&a))
            .or_else(|| r.match_osc.as_ref().map(address_text))
            .or_else(|| way.map(|m| address_text(&m.path)))
            .unwrap_or_else(|| "replies".into());
        let blob = if emits { !recognised } else { r.emit.is_some() };
        let what = if blob {
            UNPLAYED_MESSAGE
        } else if !recognised {
            "a reply with no message it can be read from"
        } else {
            "what this reply reports (it gives no `emit`)"
        };
        out.push((place, what.into()));
    }
    for s in dev.subscriptions.iter().flatten() {
        let sendable = sent_message(s.forward.as_ref(), s.ways.as_deref())
            .and_then(|f| crate::runtime::build_forward_msg(&f, &Default::default()))
            .is_some();
        if sendable {
            continue;
        }
        let way = s.ways.iter().flatten().next();
        let place = way
            .map(|m| &m.path)
            .or(s.forward.as_ref().map(|f| &f.path))
            .map(address_text)
            .unwrap_or_else(|| "subscriptions".into());
        let what = if way.is_some_and(|m| as_forward(m).is_none()) {
            UNPLAYED_MESSAGE
        } else {
            "a subscription with no message that can be sent"
        };
        out.push((place, what.into()));
    }
    for r in dev.resources.iter().flatten() {
        let write = r.via.as_ref().and_then(|v| v.file_write.as_ref());
        let mut keys: Vec<&str> = write
            .and_then(|w| w.steps.as_deref())
            .unwrap_or_default()
            .iter()
            .flat_map(unplayed_step_keys)
            .collect();
        keys.dedup();
        if !keys.is_empty() {
            out.push((
                r.resource.clone(),
                format!("a file write with `{}`", keys.join("`, `")),
            ));
        }
    }
    out
}

/// One warning line per thing of `dev` the engine does not play.
pub(crate) fn not_played_lines(dev: &Device) -> Vec<String> {
    not_played(dev)
        .into_iter()
        .map(|(place, what)| format!("  WARN: {} {place}: {what} is not played.", dev.device.name))
        .collect()
}

/// The note `<stem>.md` beside the driver file, when there is one: an
/// integration guide for clients and agents, never read by `osd`.
pub fn docs_of<P: AsRef<Path>>(path: P) -> Option<String> {
    std::fs::read_to_string(path.as_ref().with_extension("md")).ok()
}

/// The driver at `path` carrying its companion note in its remarks, for the
/// runtime that serves it.
pub fn load_with_docs<P: AsRef<Path>>(path: P) -> Result<Device> {
    let mut dev = load(path.as_ref())?;
    if let Some(docs) = docs_of(path.as_ref()) {
        dev.remarks
            .insert(DOCS_KEY.into(), serde_json::Value::String(docs));
    }
    Ok(dev)
}

/// The companion note a device was loaded with.
pub fn attached_docs(dev: &Device) -> Option<String> {
    dev.remarks
        .get(DOCS_KEY)
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

/// What follows `prefix` in `addr` when the prefix is a whole segment of it:
/// `/ab/x` is not under `/a`. The one comparison of an address with a prefix.
pub(crate) fn under_prefix<'a>(addr: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = addr.strip_prefix(prefix)?;
    (rest.is_empty() || rest.starts_with('/') || prefix.ends_with('/')).then_some(rest)
}

/// Prepend the device `osc_prefix` to a relative OSC path (starting with `/`).
/// A path already under the prefix is returned unchanged.
pub fn full_osc_path(dev: &Device, rel: &str) -> String {
    prefixed(&dev.device.osc_prefix, rel)
}

/// `rel` under `prefix`, unchanged when the prefix already is a segment of it.
pub(crate) fn prefixed(prefix: &str, rel: &str) -> String {
    if under_prefix(rel, prefix).is_some() {
        rel.to_string()
    } else if rel.starts_with('/') {
        format!("{prefix}{rel}")
    } else {
        format!("{prefix}/{rel}")
    }
}

/// The text of an OSC address that holds no capture; a capture is written
/// `{name}`.
pub fn address_text(a: &osd::Address) -> String {
    match a {
        osd::Address::Text(t) => t.clone(),
        osd::Address::Segments(s) => s
            .iter()
            .map(|p| match p {
                osd::Segment::Text(t) => t.clone(),
                osd::Segment::Capture(n) => format!("{{{n}}}"),
            })
            .collect(),
    }
}

/// A thing a driver names that the engine cannot use: the driver, the
/// field, and the cause (the text of the error that refused it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceFault {
    pub device: String,
    pub field: String,
    pub cause: String,
}

/// The faults `dev` carries from loading: an `identity.request` that
/// `probe_of` cannot build. Nothing refuses the driver for them; `lint` and
/// `inspect` list them, and detection says when it fell back on the universal request.
pub fn faults(dev: &Device) -> Vec<DeviceFault> {
    dev.identity
        .as_ref()
        .and_then(|i| crate::recognition::probe_of(i).err())
        .map(|e| DeviceFault {
            device: dev.device.name.clone(),
            field: "identity.request".into(),
            cause: e.to_string(),
        })
        .into_iter()
        .collect()
}

/// The value a block key holds once resolved: `osd` reads an optional key of
/// `identity` or `programs` as absent, `null` (a key of the maker profile
/// dropped) or a value; the engine uses a value, so absent and `null` are one.
pub fn kept<T>(key: &Option<Option<T>>) -> Option<&T> {
    key.as_ref().and_then(Option::as_ref)
}

/// `kept` for a key that holds a list, read as a slice.
pub fn kept_list<T>(key: &Option<Option<Vec<T>>>) -> &[T] {
    kept(key).map_or(&[], Vec::as_slice)
}

/// The checksums the engine cannot compute, as `(place, problem)`: the place
/// is the OSC address of a command or parameter, or the block (`programs`,
/// `identity.request`). Nothing refuses a driver for them; `lint` and
/// `inspect` warn, the build of that frame fails.
pub fn checksum_problems(dev: &Device) -> Vec<(String, String)> {
    use crate::frame::checksum_problems as check;
    let mut out = Vec::new();
    let mut add = |place: String, frame: &[FrameToken], base: usize| {
        out.extend(check(frame, base).into_iter().map(|p| (place.clone(), p)));
    };
    // Commands and parameters sit after the header; identity and programs frames are whole messages.
    let head = dev
        .sysex
        .as_ref()
        .and_then(|s| s.header.as_ref())
        .map_or(0, Vec::len);
    for c in dev.commands.iter().flatten() {
        add(
            full_osc_path(dev, &address_text(&c.osc)),
            c.frame.as_deref().unwrap_or_default(),
            head,
        );
    }
    if let Some(pt) = &dev.params {
        let set = pt
            .entries
            .first()
            .map(|e| full_osc_path(dev, &e.osc))
            .unwrap_or_else(|| "param set".into());
        add(set, pt.set_frame.as_deref().unwrap_or_default(), head);
        add(
            full_osc_path(dev, "/param/get"),
            pt.get_frame.as_deref().unwrap_or_default(),
            head,
        );
    }
    if let Some(req) = dev.identity.as_ref().and_then(|i| kept(&i.request)) {
        add("identity.request".into(), req, 0);
    }
    if let Some(p) = &dev.programs {
        for f in program_frames(p) {
            add("programs".into(), f, 0);
        }
    }
    out
}

/// The frames a `programs` block sends: `before`, `after` and the dump request.
pub fn program_frames(p: &osd::Programs) -> impl Iterator<Item = &Vec<FrameToken>> {
    kept_list(&p.before)
        .iter()
        .chain(kept_list(&p.after))
        .chain(kept(&p.dump).and_then(|d| d.request.as_ref()))
}

/// Refuse an `identity` or `programs` block the engine could not use: what
/// depends on its own notions (the bytes it builds, the program changes it
/// sends). What the OSD specification says is `osd`'s refusal.
pub fn check_blocks(dev: &Device) -> Result<()> {
    let names = |frame: &[FrameToken]| -> Vec<String> {
        frame
            .iter()
            .filter_map(|t| match t {
                FrameToken::Part(FramePart::Arg { name, .. }) => Some(name.clone()),
                _ => None,
            })
            .collect()
    };
    let has = |frame: &[FrameToken], f: fn(&FramePart) -> bool| {
        frame
            .iter()
            .any(|t| matches!(t, FrameToken::Part(p) if f(p)))
    };
    let uses_dev = |frame: &[FrameToken]| has(frame, |p| matches!(p, FramePart::DeviceId));
    let uses_family = |frame: &[FrameToken]| {
        has(frame, |p| {
            matches!(
                p,
                FramePart::Identity {
                    part: IdentityPart::Family,
                    ..
                }
            )
        })
    };
    let uses_member = |frame: &[FrameToken]| {
        has(frame, |p| {
            matches!(
                p,
                FramePart::Identity {
                    part: IdentityPart::Member,
                    ..
                }
            )
        })
    };
    if let Some(id) = &dev.identity {
        let ports = !kept_list(&id.ports).is_empty();
        if kept(&id.to) == Some(&osd::IdentityTo::NamedPorts) && !ports {
            bail!("identity.to named_ports needs ports");
        }
        if let Some(req) = kept(&id.request) {
            if req.first() != Some(&FrameToken::Byte(0xF0))
                || req.last() != Some(&FrameToken::Byte(0xF7))
            {
                bail!("identity.request runs from F0 to F7");
            }
            if let Some(n) = names(req).into_iter().next() {
                bail!("identity.request names the argument {n}: only device_id, identity and checksum elements");
            }
            if uses_dev(req) && kept(&id.device_id).is_none() {
                bail!("identity.request holds {{\"device_id\": true}}: give identity.device_id");
            }
        }
        if let Some(fw) = kept(&id.firmware) {
            if fw.decode != "lua" {
                let want = match fw.decode.as_str() {
                    "korg_minor_major" => Some(4),
                    "yamaha_tenths" | "ascii" | "json" => Some(1),
                    _ => None,
                };
                if fw.at.is_empty() || want.is_some_and(|n| fw.at.len() != n) {
                    bail!(
                        "identity.firmware.at: wrong number of offsets for {}",
                        fw.decode
                    );
                }
            }
            if kept_list(&id.reply).is_empty() && kept(&id.script).is_none() {
                bail!("identity.firmware without a reply");
            }
        }
        let signs = !kept_list(&id.reply).is_empty()
            || kept(&id.script).is_some()
            || ports
            || !kept_list(&id.usb).is_empty()
            || kept(&id.endpoint_name).is_some();
        // A block may hold only the maker and what the programs use (family, member, device
        // number): it describes the device and recognises nothing.
        let describes = kept(&id.manufacturer_id).is_some()
            || kept(&id.family).is_some()
            || kept(&id.member).is_some()
            || kept(&id.device_id).is_some();
        let recognises = kept(&id.request).is_some()
            || kept(&id.to).is_some()
            || kept(&id.unpack).is_some()
            || kept(&id.reply_text).is_some()
            || kept(&id.firmware).is_some();
        if !signs && !(describes && !recognises) {
            bail!("identity: a reply, a script, ports, an endpoint name or USB ids");
        }
        let frames: Vec<FrameToken> = kept_list(&id.reply)
            .iter()
            .chain(kept_list(&id.request))
            .cloned()
            .collect();
        let family_empty = kept_list(&id.family).is_empty();
        let member_empty = kept_list(&id.member).is_empty();
        if uses_family(&frames) && family_empty {
            bail!("identity names the family: give identity.family");
        }
        if uses_member(&frames) && member_empty {
            bail!("identity names the member: give identity.member");
        }
    }
    if let Some(p) = &dev.programs {
        let identity = dev.identity.as_ref();
        for f in program_frames(p) {
            if uses_dev(f) && identity.and_then(|i| kept(&i.device_id)).is_none() {
                bail!("programs: a frame holds {{\"device_id\": true}}: give identity.device_id");
            }
            if uses_family(f) && identity.is_none_or(|i| kept_list(&i.family).is_empty()) {
                bail!("programs: a frame names the family: give identity.family");
            }
            if let Some(n) = names(f)
                .into_iter()
                .find(|n| !crate::programs::PLACEHOLDERS.contains(&n.as_str()))
            {
                bail!(
                    "programs: a frame names the argument {n}: one of {:?}",
                    crate::programs::PLACEHOLDERS
                );
            }
        }
        let program_change = kept(&p.program_change).copied().unwrap_or(true);
        let no_message = kept_list(&p.before).is_empty() && kept_list(&p.after).is_empty();
        if !program_change && no_message && kept(&p.recall_script).is_none() {
            bail!("programs: no program change and no message to recall");
        }
        let mut seen = std::collections::HashSet::new();
        for b in kept_list(&p.banks) {
            if !seen.insert(b.name.as_str()) {
                bail!("programs: bank {:?} twice", b.name);
            }
            if program_change
                && kept(&p.recall_script).is_none()
                && b.first_pc.unwrap_or(0) as i64 + b.size > 128
            {
                bail!("programs: bank {:?} runs past program change 127", b.name);
            }
        }
    }
    Ok(())
}
