//! Between two devices, the more precise identity rule wins a reply, as the most precise route
//! wins in an IP routing table: a rule is more precise than another when it fixes every byte the
//! other fixes, and at least one more.

use super::{parse_identity_reply, reply_matches, unpack_lsb_8to7, Candidate};
use crate::device::{kept, kept_list};
use osd::FrameToken;
use std::collections::HashSet;

/// What the rule of a card that recognises a reply fixes in it.
struct Rule {
    /// The card reads the reply unpacked: its positions compare only with such a card's.
    unpacked: bool,
    /// The positions that count between two devices.
    fixed: HashSet<usize>,
    /// The card verifies nothing but those bytes (no `reply_text`, no `script`).
    bytes_only: bool,
}

impl Rule {
    fn of(id: &osd::Identity, reply: &[u8]) -> Option<Rule> {
        let unpacked = kept(&id.unpack).is_some();
        let read = if unpacked {
            unpack_lsb_8to7(reply)
        } else {
            reply.to_vec()
        };
        if (kept_list(&id.reply).is_empty() && kept(&id.script).is_none())
            || !reply_matches(id, &read)
        {
            return None;
        }
        let pattern = crate::frame::expand_identity(id, kept_list(&id.reply)).ok()?;
        // The four version bytes of a Universal Identity Reply, after the maker, family and
        // model, tell the software's revision, not the device.
        let version = parse_identity_reply(&read).map(|i| {
            let at = 5 + i.manufacturer.len() + 4;
            at..at + i.version.len()
        });
        let fixed = pattern
            .iter()
            .enumerate()
            .filter(|(at, t)| {
                matches!(t, FrameToken::Byte(_))
                    && !version.as_ref().is_some_and(|v| v.contains(at))
            })
            .map(|(at, _)| at)
            .collect();
        Some(Rule {
            unpacked,
            fixed,
            bytes_only: kept(&id.reply_text).is_none() && kept(&id.script).is_none(),
        })
    }

    fn more_precise_than(&self, other: &Rule) -> bool {
        other.bytes_only
            && self.unpacked == other.unpacked
            && self.fixed.len() > other.fixed.len()
            && self.fixed.is_superset(&other.fixed)
    }
}

/// Per card, the replies that may prove it. A device, its firmware cards with it, loses a reply
/// when each of its rules recognising it is less precise than a rule of another device.
/// `devices` gives the device each card is built on.
pub(super) fn replies_of(
    replies: &[Vec<u8>],
    catalogue: &[Candidate],
    devices: &[(usize, usize)],
) -> Vec<Vec<Vec<u8>>> {
    let mut out = vec![Vec::with_capacity(replies.len()); catalogue.len()];
    for reply in replies {
        let rules: Vec<(usize, Rule)> = catalogue
            .iter()
            .zip(devices)
            .filter_map(|(c, &(device, _))| Some((device, Rule::of(c.identity.as_ref()?, reply)?)))
            .collect();
        let keeping: HashSet<usize> = rules
            .iter()
            .filter(|(device, rule)| {
                !rules
                    .iter()
                    .any(|(other, r)| other != device && r.more_precise_than(rule))
            })
            .map(|&(device, _)| device)
            .collect();
        let losing: HashSet<usize> = rules
            .iter()
            .map(|&(device, _)| device)
            .filter(|d| !keeping.contains(d))
            .collect();
        for (heard, (device, _)) in out.iter_mut().zip(devices) {
            if !losing.contains(device) {
                heard.push(reply.clone());
            }
        }
    }
    out
}
