//! The relay protocol: how a "door" — the browser door (Web MIDI), which is
//! the SyntHub service's, on its page https://synthub.org/connect ;
//! `osc-bridge connect` (`crate::synthub::connect`), a plugin, any program
//! speaking it — lets an agent reach the MIDI ports of a machine it does not
//! run on, through the SyntHub server.
//!
//! This module is one contract with the service; the reference frames are in
//! `tests/fixtures/relay_frames.json`. A test builds and reads each frame
//! against that file, so a change of frame here breaks it until the file is
//! updated.
//!
//! The door opens a WebSocket to the server (`crate::synthub::connect::DEFAULT_RELAY`).
//! The server gives the session a pairing code; the user hands that code to
//! their agent, whose MCP calls (`relay_*` tools) then travel through the
//! server to the door and on to the hardware. The server does all the work —
//! it turns named OSC addresses into MIDI bytes with the catalogue's drivers —
//! and the door only moves bytes between the WebSocket and its MIDI ports.
//!
//! Frames are JSON text.
//! - server → door: `{"type":"hello","code","user"}` once, then
//!   `{"type":"midi_out","port","data":[bytes]}` for each message to send,
//!   and `{"type":"confirm","id","port","messages":[[bytes]],"bytes","gap_ms"}`
//!   for a batch that may overwrite the device's memory (`needs_confirmation`):
//!   the door asks the person, sends the batch only if they accept (waiting
//!   `gap_ms` between messages), and answers
//!   `{"type":"confirm_reply","id","accepted":bool}`. A `confirm_cancel`
//!   `{"type":"confirm_cancel","id"}` withdraws an unanswered request. A door
//!   never sends such a message from a plain `midi_out`. `{"type":"paired"}`
//!   tells the door an agent now drives it (that agent only, until a new
//!   session gives a new code). Before an agent's action on a device,
//!   `{"type":"listen","open":true,"id":n}` (`n` an integer from 1, new at each
//!   opening) asks whether the door is ready, and `{"type":"listen","open":false}`
//!   follows once the last action ends. `{"type":"error","error"}` refuses or
//!   reports a fault.
//! - door → server: `{"type":"ports","outputs":[names],"inputs":[names]}`
//!   (with `"known":{port: driver id}`, the devices the person recognised on
//!   the page, when there are) whenever its ports change, `{"type":"midi_in","port","data":[bytes]}`
//!   for each message a device sends, `confirm_reply`, and optionally
//!   `{"type":"share","enabled":bool}` (default: enabled): whether the device
//!   identities seen in the session may be recorded for the catalogue. To a
//!   `listen` opening, the door answers once its ports are open with its last
//!   `ports` frame and `"ready": n`; the service waits 2 s at most, then acts.
//!   The closing gets no answer, and neither touches a device.
//!
//! A port the person keeps private stays on the door's side: no frame names it
//! or carries its messages. A `midi_out` or a `confirm` naming an output that
//! the last `ports` frame did not list, private or unplugged alike, sends
//! nothing and asks nothing; the `confirm` is answered `accepted: false`.
//!
//! The door connects with `?user=<id>` to keep its account; an id the server
//! did not issue gets a new account. A session lives as long as its socket.

use serde_json::{json, Value};

/// A frame the server sends to a door, as the door reads it.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerFrame {
    Hello {
        code: String,
        user: String,
    },
    MidiOut {
        port: String,
        data: Vec<u8>,
    },
    Confirm {
        id: Value,
        port: String,
        messages: Vec<Vec<u8>>,
        bytes: u64,
        gap_ms: u64,
        why: Option<String>,
    },
    ConfirmCancel {
        id: Value,
    },
    Paired,
    /// `{"type":"listen","open"}`: `opened` is the number of an opening, `None` a closing.
    Listen {
        opened: Option<u64>,
    },
    /// `{"type":"error","error"}`: the server refuses or reports a fault.
    Error {
        error: Value,
    },
}

/// The bytes of a JSON array: every element an integer from 0 to 255, else the cause.
fn bytes_of(v: &Value) -> Result<Vec<u8>, String> {
    let Some(a) = v.as_array() else {
        return Ok(Vec::new());
    };
    a.iter()
        .map(|e| {
            e.as_u64()
                .and_then(|b| u8::try_from(b).ok())
                .ok_or_else(|| format!("{e} is not a byte (an integer from 0 to 255)"))
        })
        .collect()
}

/// Read a server frame; `None` for text that is not JSON or not a known frame,
/// and for a frame whose bytes are not all bytes: refused whole, its cause
/// written to the local log.
pub fn parse_door_frame(text: &str) -> Option<ServerFrame> {
    let v: Value = serde_json::from_str(text).ok()?;
    match frame_of(&v) {
        Ok(f) => f,
        Err(e) => {
            eprintln!("relay: frame refused, nothing sent: {e}");
            None
        }
    }
}

fn frame_of(v: &Value) -> Result<Option<ServerFrame>, String> {
    let Some(kind) = v["type"].as_str() else {
        return Ok(None);
    };
    Ok(Some(match kind {
        "hello" => ServerFrame::Hello {
            code: v["code"].as_str().unwrap_or("?").to_string(),
            user: v["user"].as_str().unwrap_or("").to_string(),
        },
        "midi_out" => ServerFrame::MidiOut {
            port: v["port"].as_str().unwrap_or("").to_string(),
            data: bytes_of(&v["data"])?,
        },
        "confirm" => ServerFrame::Confirm {
            id: v["id"].clone(),
            port: v["port"].as_str().unwrap_or("").to_string(),
            messages: match v["messages"].as_array() {
                Some(a) => a.iter().map(bytes_of).collect::<Result<_, _>>()?,
                None => Vec::new(),
            },
            bytes: v["bytes"].as_u64().unwrap_or(0),
            gap_ms: v["gap_ms"].as_u64().unwrap_or(0),
            why: v["why"].as_str().map(str::to_string),
        },
        "confirm_cancel" => ServerFrame::ConfirmCancel {
            id: v["id"].clone(),
        },
        "paired" => ServerFrame::Paired,
        "listen" => match (v["open"].as_bool(), v["id"].as_u64()) {
            (Some(true), Some(id)) if id >= 1 => ServerFrame::Listen { opened: Some(id) },
            (Some(false), _) => ServerFrame::Listen { opened: None },
            _ => return Ok(None),
        },
        "error" => ServerFrame::Error {
            error: v["error"].clone(),
        },
        _ => return Ok(None),
    }))
}

/// The door's port list.
pub fn ports_frame(outputs: &[String], inputs: &[String]) -> Value {
    json!({ "type": "ports", "outputs": outputs, "inputs": inputs })
}

/// The door's answer to the `listen` opening numbered `id`: its port list, ready.
pub fn ready_frame(outputs: &[String], inputs: &[String], id: u64) -> Value {
    let mut frame = ports_frame(outputs, inputs);
    frame["ready"] = json!(id);
    frame
}

/// The door's sharing choice.
pub fn share_frame(enabled: bool) -> Value {
    json!({ "type": "share", "enabled": enabled })
}

/// A message a device sent.
pub fn midi_in_frame(port: &str, data: &[u8]) -> Value {
    json!({ "type": "midi_in", "port": port, "data": data })
}

/// The person's answer to a `confirm` request.
pub fn confirm_reply_frame(id: &Value, accepted: bool) -> Value {
    json!({ "type": "confirm_reply", "id": id, "accepted": accepted })
}

// The judgement is the librarian's, shared with the local doors of the agents.
pub use crate::librarian::{is_identity_request, needs_confirmation};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_sysex_other_than_the_identity_request_needs_confirmation() {
        assert!(!needs_confirmation(&[0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7]));
        assert!(!needs_confirmation(&[0xF0, 0x7E, 0x00, 0x06, 0x01, 0xF7]));
        assert!(needs_confirmation(&[
            0xF0, 0x42, 0x30, 0x00, 0x01, 0x2C, 0x4C, 0x00, 0xF7
        ]));
        assert!(needs_confirmation(&[0xF0, 0x7E, 0x7F, 0x06, 0x02, 0xF7]));
        assert!(!needs_confirmation(&[0xB0, 74, 64]));
        assert!(!needs_confirmation(&[0xC0, 5]));
    }
}
