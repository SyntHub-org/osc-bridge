//! The question to the device: who it is, and what the stage says of it.

use std::time::{Duration, Instant};

use crate::flash::{u16_at, u32_at};
use crate::wire;
use crate::{Found, Outputs, StageFound};

/// How long a request of identity awaits its reply, and how many go.
const IDENTITY_WAIT: Duration = Duration::from_millis(1500);
const IDENTITY_TRIES: u8 = 3;
const INFO_WAIT: Duration = Duration::from_secs(1);
/// How long a silent loader is questioned: the stage is silent while it asks its blocks again.
const LOADER_WAIT: Duration = Duration::from_secs(15);

#[derive(Debug)]
enum Asking {
    Identity { tries: u8 },
    Info { identity: String, since: Instant },
    Over,
}

/// One question to the device, fed by its host.
#[derive(Debug)]
pub struct Probe {
    asking: Asking,
    wake: Instant,
}

impl Probe {
    pub fn start(now: Instant) -> (Probe, Outputs) {
        let probe = Probe {
            asking: Asking::Identity { tries: 1 },
            wake: now + IDENTITY_WAIT,
        };
        let out = probe.outputs(vec![wire::identity()]);
        (probe, out)
    }

    pub fn receive(&mut self, message: &[u8], now: Instant) -> Outputs {
        let Some((command, body)) = wire::parse(message) else {
            return self.outputs(Vec::new());
        };
        match &self.asking {
            Asking::Identity { .. } if command == wire::IDENTITY && !body.is_empty() => {
                let identity = body
                    .iter()
                    .take_while(|&&b| b != 0)
                    .map(|&b| char::from(b))
                    .collect();
                self.asking = Asking::Info {
                    identity,
                    since: now,
                };
                self.wake = now + INFO_WAIT;
                self.outputs(vec![wire::info()])
            }
            Asking::Info { identity, .. } if command == wire::INFO => match stage(&body) {
                Some(stage) => {
                    let identity = Some(identity.clone());
                    self.found(identity, stage)
                }
                None => self.outputs(Vec::new()),
            },
            _ => self.outputs(Vec::new()),
        }
    }

    pub fn poll(&mut self, now: Instant) -> Outputs {
        if now < self.wake {
            return self.outputs(Vec::new());
        }
        match &mut self.asking {
            Asking::Identity { tries } if *tries < IDENTITY_TRIES => {
                *tries += 1;
                self.wake = now + IDENTITY_WAIT;
                self.outputs(vec![wire::identity()])
            }
            Asking::Identity { .. } => self.found(None, None),
            Asking::Info { identity, since }
                if identity.starts_with("ota-") && now < *since + LOADER_WAIT =>
            {
                self.wake = now + INFO_WAIT;
                self.outputs(vec![wire::info()])
            }
            Asking::Info { identity, .. } => {
                let identity = Some(identity.clone());
                self.found(identity, None)
            }
            Asking::Over => self.outputs(Vec::new()),
        }
    }

    /// When the reply awaited is given up.
    pub(crate) fn wake(&self) -> Option<Instant> {
        (!matches!(self.asking, Asking::Over)).then_some(self.wake)
    }

    fn found(&mut self, identity: Option<String>, stage: Option<StageFound>) -> Outputs {
        self.asking = Asking::Over;
        Outputs {
            found: Some(Found { identity, stage }),
            ..Outputs::default()
        }
    }

    fn outputs(&self, messages: Vec<synth_core::MidiMessage>) -> Outputs {
        Outputs {
            messages,
            wake: self.wake(),
            ..Outputs::default()
        }
    }
}

/// What the reply of information says of the stage: `None` when it is not one, `Some(None)` for
/// a bootloader in MIDI mode, which answers it too and is not the stage.
fn stage(body: &[u8]) -> Option<Option<StageFound>> {
    if body.len() < 29 || !body.starts_with(b"MBOOT") {
        return None;
    }
    if body[6] != 2 {
        return Some(None);
    }
    let mut unique_id = [0; 8];
    unique_id.copy_from_slice(&body[18..26]);
    Some(Some(StageFound {
        version: body[28..]
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| char::from(b))
            .collect(),
        chip: u32_at(body, 14),
        unique_id,
        key: u16_at(body, 8),
        capacity: u32_at(body, 10),
    }))
}
