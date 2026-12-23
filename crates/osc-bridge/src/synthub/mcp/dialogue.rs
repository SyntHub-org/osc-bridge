//! The recognition dialogue of a linked detection (`POST /v1/detect`): the service is told what
//! each port answered and was asked so far, answers a device or the one request to send next, and
//! keeps nothing between two steps — the step-by-step negotiation of MIDI-CI Discovery. A request
//! leaves only on a port the person consented to; the sheets of the devices recognised are kept
//! on the machine; a service that fails is answered by the cards kept here.

use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

use super::super::connect::{kept_said, why_kept};
use super::super::online::{keep_sheet, DetectFailure, Online};
use crate::capture::{Capture, Received, Request};
use crate::detect::{consent_indexes, group_probed, replay, Probed};
use crate::mcp::{hex_bytes, port_answer, DeviceIndex, Lookup};
use crate::midi_port::{guarded_open, Midi, Opener, PortId};
use crate::recognition::{maker_request_fault, PortSends};

/// The most maker requests one port is asked for, and the most replies a request carries for it.
const STEPS: usize = 8;
const REPLIES_SENT: usize = 8;

/// What a dialogue ended on.
pub(super) struct Outcome {
    /// One answer per port observed, in order: the service's, why the port is kept private, or
    /// `local` for the cards kept on the machine to judge.
    pub(super) answers: Vec<Value>,
    /// The requests held back for each output port, for want of consent.
    pub(super) plan: Vec<PortSends>,
    /// What the person is told beside the report.
    pub(super) notes: Vec<String>,
    /// What the service said of each port observed, in order.
    pub(super) lookups: Vec<Lookup>,
}

/// What a dialogue is run with.
pub(super) struct Dialogue<'a> {
    pub(super) client: &'a Online,
    pub(super) index: &'a DeviceIndex,
    pub(super) private: &'a [String],
    /// Where the sheets received are kept; none keeps none.
    pub(super) cache: Option<&'a Path>,
    pub(super) probe: bool,
    pub(super) wait: Duration,
    pub(super) consent: &'a [String],
    pub(super) open: Opener<'a>,
}

impl Dialogue<'_> {
    /// Runs the dialogue over the ports of `capture`, which receives every request sent and every
    /// reply heard, whatever it ends on. An error is a refusal of the service (400, 426).
    pub(super) fn run(&self, capture: &mut Capture) -> Result<Outcome, String> {
        let consented = if self.probe {
            consent_indexes(&capture.outputs, self.consent)?
        } else {
            Vec::new()
        };
        let count = replay(capture).len();
        let mut answers: Vec<Option<Value>> = vec![None; count];
        // A port of the system is no device: the service is asked nothing of it.
        for (answer, port) in answers.iter_mut().zip(replay(capture)) {
            if port.system_port {
                *answer = Some(json!({ "port": port.label(), "devices": [] }));
            }
        }
        let mut lookups = vec![Lookup::NotConsulted; count];
        let mut asked: Vec<Vec<Vec<u8>>> = vec![Vec::new(); count];
        let mut held: Vec<Vec<Vec<u8>>> = vec![Vec::new(); capture.outputs.len()];
        let mut notes: Vec<String> = Vec::new();
        let mut midi: Option<Box<dyn Midi>> = None;
        loop {
            let found = replay(capture);
            // Judged again at each step, on every reply heard: a reply may show a private device.
            for (i, why) in self.kept(&found).into_iter().enumerate() {
                if let Some(why) = why.filter(|_| !found[i].system_port) {
                    lookups[i] = Lookup::NotConsulted;
                    answers[i] = Some(
                        json!({ "port": found[i].label(), "devices": [], "kept_private": why }),
                    );
                }
            }
            let active: Vec<usize> = (0..count).filter(|&i| answers[i].is_none()).collect();
            if active.is_empty() {
                break;
            }
            let ports: Vec<Value> = active
                .iter()
                .map(|&i| port_of(&found[i], &asked[i]))
                .collect();
            let entries: Vec<Vec<usize>> = group_probed(&found)
                .iter()
                .map(|g| {
                    g.iter()
                        .filter_map(|i| active.binary_search(i).ok())
                        .collect::<Vec<_>>()
                })
                .filter(|entry| !entry.is_empty())
                .collect();
            let said = match self.client.detect_step(&ports, &entries) {
                Ok(said) => said,
                Err(DetectFailure::Refused(why)) => return Err(why),
                Err(DetectFailure::Unavailable(why)) => {
                    notes.push(format!("The SyntHub server did not answer ({why}): the ports it has not answered for are \
                        recognised from the drivers and sheets kept on this machine."));
                    for &i in &active {
                        lookups[i] = Lookup::NotConsulted;
                        answers[i] = Some(local(&found[i]));
                    }
                    break;
                }
            };
            let mut to_send: Vec<(usize, String, Vec<u8>)> = Vec::new();
            for (&i, mut answer) in active.iter().zip(said) {
                let port = found[i].label().to_string();
                let next = answer.get("next").cloned();
                lookups[i] = if next.is_none() && port_answer(&answer).is_empty() {
                    Lookup::Absent
                } else {
                    Lookup::Consulted
                };
                let Some(next) = next else {
                    notes.extend(keep_sheets(self.cache, &mut answer));
                    answers[i] = Some(answer);
                    continue;
                };
                match self.next_request(&next, &asked[i]) {
                    Err(why) => {
                        notes.push(format!("{port}: {why}"));
                        answers[i] = Some(local(&found[i]));
                    }
                    Ok(request) => match (found[i].out_index, &found[i].out_name) {
                        (Some(o), Some(name)) if self.probe && consented.contains(&o) => {
                            to_send.push((i, name.clone(), request))
                        }
                        (Some(o), Some(_)) if self.probe => {
                            if !held[o].contains(&request) {
                                held[o].push(request);
                            }
                            answers[i] = Some(local(&found[i]));
                        }
                        _ => {
                            notes.push(format!("{port}: the request the SyntHub server asks for, {}, was not sent: {}", hex_bytes(&request),
                                if self.probe { "the port has no output" } else { "the detection sends nothing (probe off)" }));
                            answers[i] = Some(local(&found[i]));
                        }
                    },
                }
            }
            if to_send.is_empty() {
                continue;
            }
            if midi.is_none() {
                midi = Some(guarded_open(self.open).map_err(|e| format!("MIDI scan: {e}"))?);
            }
            let Some(midi) = midi.as_mut() else { break };
            for (i, port, request) in to_send {
                match midi.send(
                    &port,
                    std::slice::from_ref(&request),
                    "a request the SyntHub server asks for, to recognise the device",
                ) {
                    Ok(()) => {
                        capture.requests.push(Request {
                            port,
                            bytes: request.clone(),
                        });
                        asked[i].push(request);
                    }
                    Err(e) => {
                        notes.push(format!(
                            "{port}: the request {} was not sent: {e}",
                            hex_bytes(&request)
                        ));
                        answers[i] = Some(local(&found[i]));
                    }
                }
            }
            let inputs = PortId::list(&capture.inputs);
            let started = std::time::Instant::now();
            for (port, bytes) in midi.received(self.wait) {
                if bytes.first() != Some(&0xF0) {
                    continue;
                }
                let Some(input) = found
                    .iter()
                    .find(|p| p.out_name.as_deref() == Some(port.as_str()) && p.in_index.is_some())
                    .and_then(|p| inputs.get(p.in_index?))
                    .cloned()
                else {
                    continue;
                };
                capture.received.push(Received {
                    port: input,
                    bytes,
                    ms: started.elapsed().as_millis() as u64,
                });
            }
        }
        let found = replay(capture);
        let answers = answers
            .into_iter()
            .zip(&found)
            .map(|(a, p)| a.unwrap_or_else(|| local(p)))
            .collect();
        let plan = if self.probe {
            capture
                .outputs
                .iter()
                .zip(held)
                .map(|(port, held)| PortSends {
                    port: port.clone(),
                    sent: Vec::new(),
                    held,
                })
                .collect()
        } else {
            Vec::new()
        };
        Ok(Outcome {
            answers,
            plan,
            notes,
            lookups,
        })
    }

    /// Why each port of `found` stays private; none for a port that is shared.
    fn kept(&self, found: &[Probed]) -> Vec<Option<String>> {
        let groups = group_probed(found);
        let devices: Vec<Vec<&Probed>> = groups
            .iter()
            .map(|g| g.iter().map(|&i| &found[i]).collect())
            .collect();
        let mut kept = vec![None; found.len()];
        for (group, why) in groups
            .iter()
            .zip(why_kept(self.index, self.private, &devices))
        {
            let said = why.map(|why| kept_said(why, self.index, self.private));
            for &i in group {
                kept[i].clone_from(&said);
            }
        }
        kept
    }

    /// The request `next` asks for, or why it is not sent.
    fn next_request(&self, next: &Value, asked: &[Vec<u8>]) -> Result<Vec<u8>, String> {
        let hex = next["request_hex"].as_str().unwrap_or_default();
        let bad = |why: String| {
            format!("the SyntHub server asked for a request that was not sent: {why}")
        };
        let request =
            crate::librarian::parse_hex(hex).map_err(|_| bad("it is not hexadecimal".into()))?;
        if let Some(fault) = maker_request_fault(&request) {
            return Err(bad(fault));
        }
        if asked.contains(&request) {
            return Err(format!("the SyntHub server asked again for {}, already sent: not sent again, the dialogue of this port stops", hex_bytes(&request)));
        }
        if asked.len() >= STEPS {
            return Err(format!("{STEPS} requests have been sent to this port: {} was not sent, the dialogue of this port stops", hex_bytes(&request)));
        }
        Ok(request)
    }
}

/// The answer of a port the cards kept on the machine judge.
fn local(port: &Probed) -> Value {
    json!({ "port": port.label(), "local": true })
}

/// One port of a dialogue request: what it answered (the first reply, then the latest ones when
/// there are more than the service takes) and the maker requests it was sent.
fn port_of(port: &Probed, asked: &[Vec<u8>]) -> Value {
    let replies = &port.replies;
    let skipped = replies.len().saturating_sub(REPLIES_SENT);
    let hex = replies
        .iter()
        .enumerate()
        .filter(|(at, _)| *at == 0 || *at > skipped)
        .map(|(_, r)| hex_bytes(r))
        .collect();
    let mut out = crate::mcp::detect_port(port.label(), hex, port.usb);
    out["asked_hex"] = json!(asked.iter().map(|r| hex_bytes(r)).collect::<Vec<_>>());
    out
}

/// Keeps in `cache` the sheets the devices of `answer` come with, and takes them out of the
/// answer: the report never shows them. What is not kept is said.
pub(crate) fn keep_sheets(cache: Option<&Path>, answer: &mut Value) -> Vec<String> {
    let mut notes = Vec::new();
    for list in ["devices", "candidates"] {
        for device in answer
            .get_mut(list)
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            let Some(sheet) = device.as_object_mut().and_then(|o| o.remove("sheet")) else {
                continue;
            };
            let (Some(cache), Some(id)) = (cache, device["id"].as_str()) else {
                continue;
            };
            if let Err(e) = keep_sheet(cache, id, &sheet) {
                notes.push(format!(
                    "{id}: its sheet is not kept on this machine: {}",
                    crate::mcp::one_line(&e)
                ));
            }
        }
    }
    notes
}
