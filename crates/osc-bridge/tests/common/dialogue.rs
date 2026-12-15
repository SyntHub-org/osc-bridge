//! A stand-in for the service that answers the recognition dialogue (`POST /v1/detect`), and the
//! sessions that detect through it: linked to it, or cut off from it.

use super::{tool_call, ConfigHome, FakeHardware};
use osc_bridge::mcp::{hex_bytes, McpOptions};
use osc_bridge::synthub::catalogue::tier_rank;
use osc_bridge::synthub::learn::detect_offline;
use osc_bridge::synthub::online::Settings;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// What the service does with the n-th dialogue request (from 0), given its body: answer a
/// status and a body, or (`None`) close the connection without answering.
type Answers = Box<dyn FnMut(&Value, usize) -> Option<(u16, Value)> + Send>;

pub struct DialogueService {
    pub base: String,
    /// Method, URL and body of every request received.
    pub received: Arc<Mutex<Vec<(String, String, String)>>>,
}

impl DialogueService {
    /// Serves the dialogue with `answer`, and the driver files under `drivers` at
    /// `/api/v1/devices/`.
    pub fn start(drivers: Option<PathBuf>, answer: impl FnMut(&Value, usize) -> Option<(u16, Value)> + Send + 'static) -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let received = Arc::new(Mutex::new(Vec::new()));
        let heard = received.clone();
        let mut answer: Answers = Box::new(answer);
        std::thread::spawn(move || {
            let mut calls = 0;
            for mut req in server.incoming_requests() {
                let url = req.url().to_string();
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(req.as_reader(), &mut body);
                let method = req.method().to_string();
                heard.lock().unwrap().push((method.clone(), url.clone(), body.clone()));
                let reply = if url == "/v1/detect" && method == "POST" {
                    let asked: Value = serde_json::from_str(&body).unwrap();
                    calls += 1;
                    match answer(&asked, calls - 1) {
                        Some(reply) => reply,
                        None => { drop(req.into_writer()); continue; }
                    }
                } else if url == "/v1/trust" {
                    (200, json!({ "devices": {} }))
                } else if let Some(file) = url.strip_prefix("/api/v1/devices/")
                    .and_then(|rel| drivers.as_ref().and_then(|root| std::fs::read_to_string(root.join(rel)).ok())) {
                    let _ = req.respond(tiny_http::Response::from_string(file));
                    continue;
                } else {
                    (404, json!({ "error": "not found" }))
                };
                let _ = req.respond(tiny_http::Response::from_string(reply.1.to_string()).with_status_code(reply.0));
            }
        });
        Self { base, received }
    }

    /// Serves the dialogue with one answer per port: `each` is given the port as the request
    /// sends it, and its answer goes back under that port's name.
    pub fn per_port(each: impl Fn(&Value) -> Value + Send + 'static) -> Self {
        Self::start(None, move |asked, _| Some((200, per_port(asked, &each))))
    }

    /// The bodies of the dialogue requests received.
    pub fn posts(&self) -> Vec<Value> {
        self.received.lock().unwrap().iter().filter(|(m, u, _)| m == "POST" && u == "/v1/detect")
            .map(|(_, _, body)| serde_json::from_str(body).unwrap()).collect()
    }

    /// What the successive requests said of the port `name`.
    pub fn asked_of(&self, name: &str) -> Vec<Value> {
        self.posts().iter().flat_map(|b| b["ports"].as_array().cloned().unwrap_or_default())
            .filter(|p| p["port"] == name).collect()
    }
}

/// The answer of the service to `asked`: `each` port by port, in order.
pub fn per_port(asked: &Value, each: &impl Fn(&Value) -> Value) -> Value {
    let ports: Vec<Value> = asked["ports"].as_array().unwrap().iter().map(|p| {
        let mut answer = each(p);
        answer["port"] = p["port"].clone();
        answer
    }).collect();
    json!({ "ports": ports })
}

pub fn next(request: &[u8]) -> Value {
    json!({ "next": { "request_hex": hex_bytes(request) } })
}

/// A device recognised by a strong proof, with its sheet when one is given.
pub fn recognised(id: &str, sheet: Option<Value>) -> Value {
    let mut device = json!({ "id": id, "name": format!("Name of {id}"), "probability": 95,
        "proofs": [{ "nature": "strong", "kind": "identity reply" }] });
    if let Some(sheet) = sheet { device["sheet"] = sheet; }
    json!({ "devices": [device] })
}

pub fn no_device() -> Value {
    json!({ "devices": [] })
}

/// The hex of each maker request a port has been told it was sent.
pub fn asked_hex(port: &Value) -> Vec<String> {
    port["asked_hex"].as_array().into_iter().flatten().map(|h| h.as_str().unwrap().to_string()).collect()
}

pub fn replies_hex(port: &Value) -> Vec<String> {
    port["replies_hex"].as_array().into_iter().flatten().map(|h| h.as_str().unwrap().to_string()).collect()
}

/// The reply to the Universal Identity Request of a device whose maker's third byte is `maker`.
pub fn identity_reply(maker: u8) -> [u8; 17] {
    [0xF0, 0x7E, 0x00, 0x06, 0x02, 0x00, 0x21, maker, 0x01, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00, 0xF7]
}

/// The identity block of a card recognised by the reply of `identity_reply(maker)`.
pub fn reply_identity(maker: u8) -> String {
    format!(r#","identity":{{"reply":[240,126,0,6,2,0,33,{maker},1,0,1,0]}}"#)
}

/// The maker requests `hardware` was sent: everything but the Universal Identity Request.
pub fn maker_sends(hardware: &FakeHardware) -> Vec<(String, Vec<u8>)> {
    hardware.sent_messages().into_iter().filter(|(_, m)| m.as_slice() != osc_bridge::recognition::IDENTITY_REQUEST).collect()
}

/// One `tools/call` of `name` in a session linked to the service at `base`, its drivers and
/// sheets kept in `cache`, the person's list being `private`.
pub fn linked_call(base: &str, cache: &Path, private: &[&str], hardware: &FakeHardware, name: &str, args: Value) -> Value {
    let home = ConfigHome::new();
    std::fs::create_dir_all(home.account().parent().unwrap()).unwrap();
    std::fs::write(home.account(), "0123456789abcdef0123456789abcdef\n").unwrap();
    let private: Vec<String> = private.iter().map(|p| p.to_string()).collect();
    Settings { private: private.clone(), ..Settings::default() }.save(&home.settings()).unwrap();
    let options = McpOptions { devices_dir: None, default_target: "127.0.0.1:9000".parse().unwrap(),
        tier_order: tier_rank, detect_mode: Some(detect_offline) };
    let input = format!("{}\n", tool_call(1, name, args));
    let mut out = Vec::new();
    osc_bridge::synthub::mcp::serve_with_midi(options, base, Some(cache.to_path_buf()), &private,
        input.as_bytes(), &mut out, &hardware.opener()).unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()
}

/// One `tools/call` of `name` in a new session with the link cut, over the drivers and sheets
/// kept in `cache`: nothing but the disk is shared with an earlier session.
pub fn offline_call(cache: &Path, hardware: &FakeHardware, name: &str, args: Value) -> Value {
    let _home = ConfigHome::new();
    let options = McpOptions { devices_dir: Some(cache.to_path_buf()), default_target: "127.0.0.1:9000".parse().unwrap(),
        tier_order: tier_rank, detect_mode: Some(detect_offline) };
    let input = format!("{}\n", tool_call(1, name, args));
    let mut out = Vec::new();
    osc_bridge::mcp::serve_with_midi(options, input.as_bytes(), &mut out, &hardware.opener()).unwrap();
    serde_json::from_str(String::from_utf8(out).unwrap().lines().next().unwrap()).unwrap()
}

/// The report of a detection that succeeded.
pub fn detected(reply: &Value) -> &Vec<Value> {
    assert!(reply["error"].is_null() && reply["result"]["isError"] != true, "{reply}");
    reply["result"]["structuredContent"]["devices"].as_array().unwrap_or_else(|| panic!("no devices: {reply}"))
}

/// The text of a failed call.
pub fn refused(reply: &Value) -> String {
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    super::texts(reply).join("\n")
}

pub fn entry_of<'a>(reply: &'a Value, port: &str) -> &'a Value {
    detected(reply).iter().find(|d| d["port"] == port || d["ports"].as_array().into_iter().flatten().any(|p| p["port"] == port))
        .unwrap_or_else(|| panic!("{port} in {reply}"))
}

/// The ids of the cards a device entry proposes.
pub fn ids(device: &Value) -> Vec<String> {
    device["candidates"].as_array().into_iter().flatten()
        .filter_map(|c| c["id"].as_str().or(c["device"].as_str()).map(str::to_string)).collect()
}

/// Whether the entry proposes `id` on a strong proof.
pub fn recognises(device: &Value, id: &str) -> bool {
    device["candidates"].as_array().into_iter().flatten()
        .filter(|c| c["id"] == id || c["device"] == id)
        .any(|c| c["proofs"].as_array().into_iter().flatten().any(|p| p["nature"] == "strong"))
}
