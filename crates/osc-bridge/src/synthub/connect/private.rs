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
    let uncached = uncached_entries(&index, private);
    for entry in &uncached {
        kept.notices.push(format!(
            "'{entry}' in the private list covers no driver cached here: every port is kept private. Unplug your private devices, \
             remove the entry (`osc-bridge privacy --public {entry}`), run `osc-bridge detect` with the device plugged in so its sheet is kept, \
             put the entry back (`osc-bridge privacy --private {entry}`), then restart `osc-bridge connect`."));
    }
    let capture = observe(open, uncached.is_empty(), LISTEN, &[], &[])?;
    let found = replay(&capture);
    let devices: Vec<Vec<&Probed>> = group_probed(&found).into_iter()
        .map(|group| group.iter().map(|&i| &found[i]).collect()).collect();
    let own = own_whys(&index, private, &devices);
    // The ports of the devices kept for themselves first, then those they take with them.
    for whys in [&own, &spread(&own, &devices)] {
        for (ports, why) in devices.iter().zip(whys) {
            if why.is_none() { continue; }
            for name in names(ports) {
                if !kept.ports.contains(name) {
                    kept.ports.push(name.clone());
                    if *why == Some(Why::Doubt) && std::ptr::eq(whys, &own) {
                        kept.notices.push(format!(
                            "{name}: kept private, its device is not recognised. To share it, unplug your private devices, remove the entries \
                             of your private list (`osc-bridge privacy --public <entry>`), run `osc-bridge detect` so its sheet is kept, put them back \
                             (`osc-bridge privacy --private <entry>`), then restart `osc-bridge connect`."));
                    }
                }
            }
        }
    }
    // The virtual synth is the known device `examples/test_synth`.
    if test_synth && covers_card(&index, private, "examples/test_synth", "test_synth") {
        kept.ports.push(TEST_SYNTH_PORT.to_string());
    }
    Ok(Recognition { kept, seen: (capture.outputs, capture.inputs) })
}

/// Why a device stays private, the one that prevails first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Why {
    /// The list covers the device recognised.
    Listed,
    /// An entry of the list covers no cached driver: it may be any device.
    Entry,
    /// No strong proof says which device it is.
    Doubt,
}

/// For each device (the ports observed of it), why the `private` list keeps it from the service;
/// None when it is shared. The one decision of every door to the service: the relay and the
/// detection, on the drivers of `index`. Devices holding a port of one name share their fate.
pub(crate) fn why_kept(index: &DeviceIndex, private: &[String], devices: &[Vec<&Probed>]) -> Vec<Option<Why>> {
    spread(&own_whys(index, private, devices), devices)
}

/// What the person is told of a device a detection keeps from the service.
pub(crate) fn kept_said(why: Why, index: &DeviceIndex, private: &[String]) -> String {
    const LIFT: &str = "unplug your private devices, remove the entry from the list (`osc-bridge privacy --public";
    match why {
        Why::Listed => "not sent to the SyntHub server: the private list covers this device".into(),
        Why::Doubt => format!("not sent to the SyntHub server: its device is not recognised, and the private list is not empty. \
            To have it recognised, {LIFT} <entry>`), run the detection again so its sheet is kept, then put the entry back \
            (`osc-bridge privacy --private <entry>`)."),
        Why::Entry => {
            let uncached = uncached_entries(index, private);
            let named = uncached.iter().map(|e| format!("'{e}'")).collect::<Vec<_>>().join(", ");
            let entry = uncached.first().copied().unwrap_or("<entry>");
            format!("not sent to the SyntHub server: {named} in the private list covers no driver cached here, so every port is \
                kept private. To lift this, {LIFT} {entry}`), run the detection again with that device plugged in so its sheet is kept, \
                then put the entry back (`osc-bridge privacy --private {entry}`).")
        }
    }
}

/// The entries of the list no cached driver answers to.
fn uncached_entries<'a>(index: &DeviceIndex, private: &'a [String]) -> Vec<&'a str> {
    private.iter().filter(|entry| {
        let one = std::slice::from_ref(*entry);
        !index.entries.iter().any(|e| covers_card(index, one, &e.id, &e.slug))
    }).map(String::as_str).collect()
}

/// The names of the ports of a device, inputs and outputs.
fn names<'s, 'a: 's>(ports: &'s [&'a Probed]) -> impl Iterator<Item = &'a String> + 's {
    ports.iter().copied().flat_map(|p| [&p.out_name, &p.in_name]).flatten()
}

/// Why each device is kept for what it is: the list covers it, or it is in doubt.
fn own_whys(index: &DeviceIndex, private: &[String], devices: &[Vec<&Probed>]) -> Vec<Option<Why>> {
    if private.is_empty() {
        return vec![None; devices.len()];
    }
    let candidates = hardware_candidates(index);
    let unknown_entry = !uncached_entries(index, private).is_empty();
    devices.iter().map(|ports| match why_private(index, private, &candidates, ports) {
        Some(Why::Listed) => Some(Why::Listed),
        _ if unknown_entry => Some(Why::Entry),
        why => why,
    }).collect()
}

/// Ports of one name share their fate, and so do all the ports of each of their devices.
fn spread(own: &[Option<Why>], devices: &[Vec<&Probed>]) -> Vec<Option<Why>> {
    let mut whys = own.to_vec();
    loop {
        let before = whys.clone();
        for (at, ports) in devices.iter().enumerate() {
            for (other, why) in devices.iter().zip(&before) {
                let Some(why) = *why else { continue };
                if names(ports).any(|n| names(other).any(|o| o == n)) {
                    whys[at] = Some(whys[at].map_or(why, |mine| mine.min(why)));
                }
            }
        }
        if whys == before { return whys; }
    }
}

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
