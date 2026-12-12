//! The person's `private` list at the relay door: the list names devices, the door knows port
//! names, so each port's device is recognised on this machine, from the cached drivers alone,
//! before anything is said of the port. In doubt, the port stays private.

use super::TEST_SYNTH_PORT;
use crate::detect::{group_probed, observe, replay, Probed};
use crate::mcp::{hardware_candidates, DeviceIndex};
use crate::midi_port::Opener;
use crate::recognition::{rank, Candidate};
use crate::synthub::catalogue::tier_rank;
use crate::synthub::mcp::covers_card;
use anyhow::Result;
use std::path::Path;
use std::time::Duration;

/// How long the identity replies are listened for.
const LISTEN: Duration = Duration::from_millis(800);

/// What the door keeps from the service because of the `private` list.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Kept {
    /// The names of the ports kept private, inputs and outputs, the test synth included.
    pub ports: Vec<String>,
    /// The lines the person reads in the terminal.
    pub notices: Vec<String>,
}

/// One recognition of the machine's ports: what is kept, and the ports it looked at.
pub(super) struct Recognition {
    pub(super) kept: Kept,
    /// The names of the outputs and of the inputs recognition saw: no other port is opened.
    pub(super) seen: (Vec<String>, Vec<String>),
}

/// The ports the `private` list keeps from the service, recognised with the drivers cached in
/// `drivers`. An empty list keeps nothing and sends nothing to any device; else each output of
/// `open` gets the universal Identity Request, and nothing else.
pub fn kept_private(private: &[String], drivers: Option<&Path>, test_synth: bool, open: Opener) -> Result<Kept> {
    if private.is_empty() {
        return Ok(Kept::default());
    }
    Ok(recognise_ports(private, drivers, test_synth, open)?.kept)
}

pub(super) fn recognise_ports(private: &[String], drivers: Option<&Path>, test_synth: bool, open: Opener) -> Result<Recognition> {
    let index = DeviceIndex::build(drivers.unwrap_or(Path::new("")), tier_rank);
    let mut kept = Kept::default();
    // An entry no cached driver answers to may be the device of any port.
    for entry in private {
        let one = std::slice::from_ref(entry);
        if !index.entries.iter().any(|e| covers_card(&index, one, &e.id, &e.slug)) {
            kept.notices.push(format!(
                "'{entry}' in the private list covers no driver cached here: every port is kept private. Cache its driver \
                 (`osc-bridge inspect {entry}`, which asks the SyntHub service for that name), then restart `osc-bridge connect`."));
        }
    }
    let unknown_entry = !kept.notices.is_empty();
    let capture = observe(open, !unknown_entry, LISTEN, &[], &[])?;
    let found = replay(&capture);
    let candidates = hardware_candidates(&index);
    // The devices as their port names, and whether the list or the doubt keeps each one.
    let devices: Vec<(Vec<String>, Option<Why>)> = group_probed(&found).into_iter().map(|group| {
        let ports: Vec<&Probed> = group.iter().map(|&i| &found[i]).collect();
        let names = ports.iter().flat_map(|p| [&p.out_name, &p.in_name]).flatten().cloned().collect();
        let why = if unknown_entry { Some(Why::Entry) } else { why_private(&index, private, &candidates, &ports) };
        (names, why)
    }).collect();
    for (names, why) in &devices {
        if why.is_some() {
            for name in names {
                if !kept.ports.contains(name) {
                    kept.ports.push(name.clone());
                    if *why == Some(Why::Doubt) {
                        kept.notices.push(format!(
                            "{name}: kept private, its device is not recognised. To share it, cache its driver \
                             (`osc-bridge inspect <device>`), then restart `osc-bridge connect`."));
                    }
                }
            }
        }
    }
    // Ports of one name share their fate, and so do all the ports of each of their devices.
    loop {
        let before = kept.ports.len();
        for (names, _) in &devices {
            if names.iter().any(|n| kept.ports.contains(n)) {
                for name in names {
                    if !kept.ports.contains(name) { kept.ports.push(name.clone()); }
                }
            }
        }
        if kept.ports.len() == before { break; }
    }
    // The virtual synth is the known device `examples/test_synth`.
    if test_synth && covers_card(&index, private, "examples/test_synth", "test_synth") {
        kept.ports.push(TEST_SYNTH_PORT.to_string());
    }
    Ok(Recognition { kept, seen: (capture.outputs, capture.inputs) })
}

#[derive(Clone, Copy, PartialEq)]
enum Why { Listed, Doubt, Entry }

/// Why the device of `ports` stays private; None when a strong proof (identity reply, USB ids)
/// recognises it and the list covers none of the cards that carry one.
fn why_private(index: &DeviceIndex, private: &[String], candidates: &[Candidate], ports: &[&Probed]) -> Option<Why> {
    let mut proven = false;
    for port in ports {
        let ranked = rank(port.label(), port.usb, &port.replies, candidates, candidates.len(), tier_rank);
        for card in ranked.iter().filter(|r| r.is_strong()).map(|r| &candidates[r.index]) {
            if covers_card(index, private, &card.id, &card.slug) { return Some(Why::Listed); }
            proven = true;
        }
    }
    (!proven).then_some(Why::Doubt)
}
