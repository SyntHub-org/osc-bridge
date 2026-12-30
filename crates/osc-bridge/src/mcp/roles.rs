//! The tools that list, set and read a control by its role: `list_roles`, `list_controls`,
//! `set_by_role`, `get_by_role`. A role is named by its text in `list_roles` (`filter/cutoff`) or by
//! the `paramPath` `osd` gives it (`/Filter/Cutoff`); it resolves to the control's address, and the value an agent gives, from 0 to 1, is scaled on the range and
//! steps `osd` gives for that control of that driver.

use super::{
    content_structured, open_to, receive_by, send_osc_message, DeviceIndex, SEND_ANSWER_GUARD,
};
use serde_json::{json, Value};
use std::net::SocketAddr;

/// One control that carries a role, as `osd` reads it.
struct Control {
    role: String,
    /// The `paramPath` of the role, as `list_controls` gives it.
    path: String,
    address: String,
    /// None when a way of unknown width leaves the scale unsaid.
    range: Option<[i64; 2]>,
    default: Option<i64>,
    step_count: Option<i64>,
    priority: u8,
    /// Another entry of `cc_params` answers the address, and it is not a twin.
    hidden: bool,
    /// A SysEx parameter: its message writes the device's memory.
    sysex: bool,
    /// The way a SysEx parameter is read by, and its `pr p c r` numbers; none without a way the
    /// engine sends.
    read_way: Option<ReadWay>,
    /// Whether the driver declares a read request and a reply pattern for this control.
    reads: bool,
}

/// How a SysEx parameter is asked for and its reported value read.
struct ReadWay {
    entry: osd::ParamEntry,
    way: osd::Way,
    /// The `pr`, `p`, `c` and `r` of the way.
    numbers: [i64; 4],
}

impl ReadWay {
    /// A value the device reports, in the reference scale of the control.
    fn reference(&self, reported: f64) -> f64 {
        if self.way.scale() == self.entry.reference_scale() {
            return reported;
        }
        // `from_way` refuses only a way the engine does not send, which is never `self.way`.
        self.entry
            .from_way(reported.round() as i64, &self.way)
            .map_or(reported, |v| v as f64)
    }
}

/// The text of a role: its parts (the number of a part as a segment after it), then its setting.
fn role_text(r: &osd::Role) -> String {
    let mut out: Vec<String> = Vec::new();
    for p in &r.parts {
        out.push(p.part.clone());
        if let Some(i) = p.index {
            out.push(i.to_string());
        }
    }
    out.push(r.setting.clone());
    out.join("/")
}

/// The `paramPath` of the role of each control of `cc_params`, then `params`, by the JSON pointer of
/// the control. The role of a possible meaning is not one.
fn control_paths(dev: &osd::Device) -> Vec<(String, String)> {
    osd::roles(&osd::Descriptor::Device(Box::new(dev.clone())))
        .into_iter()
        .filter(|r| {
            (r.pointer.starts_with("/cc_params/") || r.pointer.starts_with("/params/"))
                && !r.pointer.contains("/possible_meanings/")
        })
        .map(|r| {
            (
                r.pointer.trim_end_matches("/role").to_string(),
                r.param_path,
            )
        })
        .collect()
}

/// Every control of the driver that carries a role, most important first (priority 1 is the most
/// important; a control without priority comes last; equal priorities keep the driver's order).
fn controls(dev: &osd::Device) -> Vec<Control> {
    let prefix = &dev.device.osc_prefix;
    let mut out = Vec::new();
    let paths = control_paths(dev);
    let path_of = |table: &str, n: usize| {
        let pointer = format!("/{table}/entries/{n}");
        paths
            .iter()
            .find(|(p, _)| *p == pointer)
            .map(|(_, path)| path.clone())
            .unwrap_or_default()
    };
    let answering = crate::device::answering_controls(dev);
    for (n, e) in dev
        .cc_params
        .iter()
        .flat_map(|t| t.entries.iter().enumerate())
    {
        let Some(role) = &e.role else { continue };
        let address = crate::device::full_osc_path(dev, &e.osc);
        let hidden = dev.cc_params.as_ref().is_some_and(|t| {
            answering.get(&address).is_some_and(|&last| {
                last != n && !crate::device::twin_controls(dev, e, &t.entries[last])
            })
        });
        out.push(Control {
            role: role_text(role),
            path: path_of("cc_params", n),
            address,
            hidden,
            range: e.reference_scale(),
            default: e.default,
            step_count: e.step_count,
            priority: e.priority.unwrap_or(u8::MAX),
            sysex: false,
            read_way: None,
            reads: false,
        });
    }
    if let Some(t) = &dev.params {
        for (n, e) in t.entries.iter().enumerate() {
            let Some(role) = &e.role else { continue };
            let address = format!("{prefix}{}", e.osc);
            let reads = t.get_frame.as_ref().is_some_and(|f| !f.is_empty())
                && dev.replies.iter().flatten().any(|r| {
                    crate::device::emitted(r)
                        .is_some_and(|(a, _)| crate::device::address_text(&a) == address)
                });
            out.push(Control {
                role: role_text(role),
                path: path_of("params", n),
                address,
                range: e.reference_scale(),
                default: e.default,
                step_count: e.step_count,
                priority: e.priority.unwrap_or(u8::MAX),
                hidden: false,
                sysex: true,
                read_way: crate::device::sendable_way(&e.ways, &["sysex"], None)
                    .ok()
                    .map(|way| ReadWay {
                        entry: e.clone(),
                        way: way.clone(),
                        numbers: crate::frame::sysex_numbers(way),
                    }),
                reads,
            });
        }
    }
    out.sort_by_key(|c| c.priority);
    out
}

/// The id of the driver an agent named, its OSC prefix and its controls with a role.
fn device_controls(
    index: &DeviceIndex,
    args: &Value,
) -> Result<(String, String, Vec<Control>), String> {
    let wanted = args
        .get("device")
        .and_then(Value::as_str)
        .ok_or("missing device")?;
    let entry = index.driver(wanted, || {
        format!("no driver '{wanted}' (see list_devices)")
    })?;
    let dev = crate::device::load(&entry.path)
        .map_err(|e| format!("load {}: {e}", entry.path.display()))?;
    Ok((
        entry.id.clone(),
        dev.device.osc_prefix.clone(),
        controls(&dev),
    ))
}

/// The controls of a device by role, in the form of the service's `list_controls`.
pub(super) fn list_controls(index: &DeviceIndex, args: &Value) -> Result<Value, String> {
    let wanted = super::device_arg(args)?;
    let entry = index.driver(wanted, || {
        format!("no driver '{wanted}' (see list_devices)")
    })?;
    let dev = crate::device::load(&entry.path)
        .map_err(|e| format!("load {}: {e}", entry.path.display()))?;
    // The credit of the MIDI taken from other drivers stands beside the driver's own.
    let mut credited = dev.clone();
    if let Some(shared) = &dev.midi_of_sources {
        credited
            .sources
            .get_or_insert_with(Vec::new)
            .extend(shared.iter().cloned());
    }
    let written: Value =
        serde_json::from_str(&osd::write(&osd::Descriptor::Device(Box::new(credited))))
            .map_err(|e| format!("{wanted}: {e}"))?;
    let prefix = &dev.device.osc_prefix;
    let mut controls: Vec<Value> = control_paths(&dev).into_iter().filter_map(|(pointer, role)| {
        let control = written.pointer(&pointer)?;
        let n: usize = pointer.rsplit('/').next()?.parse().ok()?;
        let range = if pointer.starts_with("/cc_params/") {
            dev.cc_params.as_ref()?.entries.get(n)?.reference_scale()
        } else {
            dev.params.as_ref()?.entries.get(n)?.reference_scale()
        };
        let mut out = json!({ "role": role, "range": range });
        for key in ["title", "priority"] {
            if let Some(v) = control.get(key).filter(|v| !v.is_null()) { out[key] = v.clone(); }
        }
        let mut command = json!({ "address": format!("{prefix}{}", control["osc"].as_str().unwrap_or_default()) });
        for key in ["ways", "channel"] {
            if let Some(v) = control.get(key).filter(|v| !v.is_null()) { command[key] = v.clone(); }
        }
        out["command"] = command;
        Some(out)
    }).collect();
    controls.sort_by_key(|c| c["priority"].as_i64().unwrap_or(i64::MAX));
    let credit = written.get("sources").cloned().unwrap_or(json!([]));
    let structured = json!({ "device": entry.id, "controls": controls, "credit": credit });
    let text = serde_json::to_string_pretty(&structured).unwrap_or_default();
    Ok(content_structured(&text, structured))
}

fn control_json(c: &Control) -> Value {
    let mut o =
        json!({ "role": c.role, "address": c.address, "range": c.range, "priority": c.priority });
    if let Some(d) = c.default {
        o["default"] = json!(d);
    }
    if let Some(s) = c.step_count {
        o["step_count"] = json!(s);
    }
    o
}

pub(super) fn list_roles(index: &DeviceIndex, args: &Value) -> Result<Value, String> {
    let (id, _, all) = device_controls(index, args)?;
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map_or(usize::MAX, |l| l as usize);
    let roles: Vec<Value> = all.iter().take(limit).map(control_json).collect();
    let structured = json!({ "device": id, "roles": roles });
    let text = if roles.is_empty() {
        format!("{id} declares no role.")
    } else {
        serde_json::to_string_pretty(&structured).unwrap_or_default()
    };
    Ok(content_structured(&text, structured))
}

/// The control of `role`: the one, or an error result that names the role and its nearest roles
/// (the longest common path first, then the priority), or the two addresses that carry it.
fn find<'a>(
    id: &str,
    all: &'a [Control],
    role: &str,
) -> Result<&'a Control, Result<Value, String>> {
    // A role that starts with `/` is a `paramPath`.
    let name = |c: &Control| {
        if role.starts_with('/') {
            c.path.clone()
        } else {
            c.role.clone()
        }
    };
    let hits: Vec<&Control> = all.iter().filter(|c| name(c) == role).collect();
    match hits.as_slice() {
        [one] => Ok(one),
        [] => {
            let wanted: Vec<&str> = role.split('/').collect();
            let common = |c: &Control| {
                name(c)
                    .split('/')
                    .zip(&wanted)
                    .take_while(|(a, b)| a == *b)
                    .count()
            };
            let mut near: Vec<&Control> = all.iter().collect();
            near.sort_by_key(|c| std::cmp::Reverse(common(c)));
            let nearest: Vec<String> = near.iter().take(8).map(|c| name(c)).collect();
            let text = format!(
                "{id} has no role '{role}'. Nearest roles: {}.",
                nearest.join(", ")
            );
            let mut res = content_structured(&text, json!({ "role": role, "nearest": nearest }));
            res["isError"] = json!(true);
            Err(Ok(res))
        }
        many => Err(Err(format!(
            "{id}: the role '{role}' is carried by {} controls: {}. Nothing sent.",
            many.len(),
            many.iter()
                .map(|c| c.address.as_str())
                .collect::<Vec<_>>()
                .join(" and ")
        ))),
    }
}

/// Why a value from 0 to 1 has no range to be scaled on.
fn no_range(id: &str, role: &str) -> String {
    format!(
        "{id} gives no range for '{role}' (a way of unknown width, `value_bits` \"unknown\"): nothing sent."
    )
}

/// The raw value of `value` (0 to 1) on the range of the control, snapped to its steps.
fn scale([lo, hi]: [i64; 2], step_count: Option<i64>, value: f64) -> i64 {
    let span = (hi - lo) as f64;
    match step_count {
        Some(n) if n >= 2 => {
            let k = (value * (n - 1) as f64).round();
            lo + (k * span / (n - 1) as f64).round() as i64
        }
        _ => lo + (value * span).round() as i64,
    }
}

pub(super) fn set_by_role(
    index: &DeviceIndex,
    args: &Value,
    target: SocketAddr,
) -> Result<Value, String> {
    let role = args
        .get("role")
        .and_then(Value::as_str)
        .ok_or("missing role")?;
    let value = args
        .get("value")
        .and_then(Value::as_f64)
        .ok_or("missing value (a number from 0 to 1)")?;
    if !(0.0..=1.0).contains(&value) {
        return Err(format!(
            "value {value} is outside 0 to 1: give the value normalised on the range of the role."
        ));
    }
    let (id, _, all) = device_controls(index, args)?;
    let c = match find(&id, &all, role) {
        Ok(c) => c,
        Err(done) => return done,
    };
    if c.sysex {
        return Err(format!("the role '{role}' of {id} resolves to {}, a message that writes the device's memory: \
            set_by_role never does. Use restore_presets, which asks the person's consent (confirm_overwrite).", c.address));
    }
    if c.hidden {
        return Err(format!(
            "{id}: the role '{role}' is at {}, where another setting answers: it cannot be played. Nothing sent.",
            c.address
        ));
    }
    let range = c.range.ok_or_else(|| no_range(&id, role))?;
    send_osc_message(
        &c.address,
        &json!([scale(range, c.step_count, value)]),
        target,
        false,
    )
}

pub(super) fn get_by_role(
    index: &DeviceIndex,
    args: &Value,
    target: SocketAddr,
) -> Result<Value, String> {
    let role = args
        .get("role")
        .and_then(Value::as_str)
        .ok_or("missing role")?;
    let (id, prefix, all) = device_controls(index, args)?;
    let c = match find(&id, &all, role) {
        Ok(c) => c,
        Err(done) => return done,
    };
    let Some(read) = c.read_way.as_ref().filter(|_| c.reads) else {
        return Err(format!(
            "{id} does not report the value of '{role}': its driver declares no read request \
            and reply pattern for it."
        ));
    };
    // `/param/get` takes four numbers of seven bits: a larger one is refused, never truncated.
    if let Some((name, n)) = ["pr", "p", "c", "r"]
        .iter()
        .zip(read.numbers)
        .find(|(_, n)| !(0..=0x7F).contains(n))
    {
        return Err(format!(
            "{id} cannot be asked for '{role}': its way gives {name} = {n}, and /param/get takes \
            0 to 127. Nothing sent."
        ));
    }
    let request = format!("{prefix}/param/get");
    use rosc::{decoder, encoder, OscMessage, OscPacket, OscType};
    let msg = OscPacket::Message(OscMessage {
        addr: request.clone(),
        args: read
            .numbers
            .iter()
            .map(|n| OscType::Int(*n as i32))
            .collect(),
    });
    let bytes = encoder::encode(&msg).map_err(|e| format!("osc encode: {e:?}"))?;
    let sock = open_to(target)?;
    sock.send(&bytes).map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + SEND_ANSWER_GUARD;
    let mut buf = [0u8; 65536];
    loop {
        let Some(n) = receive_by(&sock, &mut buf, deadline)? else {
            return Err(format!(
                "{id} did not report '{role}' ({} asked at {target}).",
                request
            ));
        };
        let Ok((_, pkt)) = decoder::decode_udp(&buf[..n]) else {
            continue;
        };
        let mut got = Vec::new();
        super::flatten_messages(pkt, &mut got);
        // A fault of the read itself (its address) or of the MIDI port ends the wait with its reason.
        let refused = got.iter().find_map(|m| {
            if m.addr != "/bridge/fault" {
                return None;
            }
            let (OscType::String(at), OscType::String(why)) = (m.args.first()?, m.args.get(1)?)
            else {
                return None;
            };
            (at == &request || at == "midi out").then(|| why.clone())
        });
        if let Some(why) = refused {
            return Err(format!(
                "{id} could not be read for '{role}': the bridge refused {request}: {why}"
            ));
        }
        for m in got.into_iter().filter(|m| m.addr == c.address) {
            let raw = m.args.iter().find_map(|a| match a {
                OscType::Int(i) => Some(*i as f64),
                OscType::Long(i) => Some(*i as f64),
                OscType::Float(f) => Some(*f as f64),
                OscType::Double(d) => Some(*d),
                _ => None,
            });
            let Some(raw) = raw.map(|v| read.reference(v)) else {
                continue;
            };
            let [lo, hi] = c.range.ok_or_else(|| no_range(&id, role))?;
            let value = if hi == lo {
                0.0
            } else {
                ((raw - lo as f64) / (hi - lo) as f64).clamp(0.0, 1.0)
            };
            let structured = json!({ "device": id, "role": role, "address": c.address, "value": value, "raw": raw });
            return Ok(content_structured(
                &format!("{role} of {id} is {value:.4} (raw {raw})."),
                structured,
            ));
        }
    }
}
