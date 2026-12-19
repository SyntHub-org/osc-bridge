//! The copy of the service's tool reference that osc-bridge embeds, and its comparison with a
//! `tools/list`, tool by tool and field by field.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Where the copy lives, from the root of the repository.
pub const COPY: &str = "crates/osc-bridge/src/synthub/service_tools.json";

pub fn repository() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn copy_text() -> String {
    std::fs::read_to_string(repository().join(COPY)).unwrap_or_else(|e| panic!("{COPY}: {e}"))
}

/// The tools of a reference document: its `tools` array, that of its `result`, or the document
/// itself when it is an array.
pub fn tools_mut(doc: &mut Value) -> Option<&mut Vec<Value>> {
    if doc.is_array() {
        return doc.as_array_mut();
    }
    if doc.get("tools").is_some() {
        return doc.get_mut("tools")?.as_array_mut();
    }
    doc.get_mut("result")?.get_mut("tools")?.as_array_mut()
}

pub fn tools_of(text: &str) -> Vec<Value> {
    let mut doc: Value = serde_json::from_str(text).unwrap_or_else(|e| panic!("not JSON: {e}"));
    tools_mut(&mut doc).expect("no list of tools").clone()
}

pub fn by_name(tools: &[Value]) -> BTreeMap<String, Value> {
    tools.iter().map(|t| (t["name"].as_str().unwrap_or_else(|| panic!("a tool with no name: {t}")).to_string(), t.clone())).collect()
}

/// The definitions of the copy, by name.
pub fn copy() -> BTreeMap<String, Value> {
    by_name(&tools_of(&copy_text()))
}

fn fields(tool: &str, at: &str, copy: &Value, service: &Value, found: &mut Vec<String>) {
    match (copy.as_object(), service.as_object()) {
        (Some(a), Some(b)) => {
            for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
                let path = if at.is_empty() { key.to_string() } else { format!("{at}.{key}") };
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => fields(tool, &path, x, y, found),
                    (Some(_), None) => found.push(format!("{tool}: {path} is only in the copy")),
                    _ => found.push(format!("{tool}: {path} is only on the service")),
                }
            }
        }
        _ if copy != service => found.push(format!("{tool}: {at} differs: copy {copy}, service {service}")),
        _ => {}
    }
}

fn indexed<'a>(side: &str, tools: &'a [Value], found: &mut Vec<String>) -> BTreeMap<&'a str, &'a Value> {
    let mut index = BTreeMap::new();
    for t in tools {
        match t["name"].as_str() {
            Some(name) => {
                if index.insert(name, t).is_some() {
                    found.push(format!("{name}: listed twice {side}"));
                }
            }
            None => found.push(format!("a tool with no name {side}: {t}")),
        }
    }
    index
}

/// Every gap between the copy and the service, each naming its tool and its field.
pub fn differences(copy: &[Value], service: &[Value]) -> Vec<String> {
    let mut found = Vec::new();
    let ours = indexed("in the copy", copy, &mut found);
    let theirs = indexed("on the service", service, &mut found);
    for name in ours.keys().chain(theirs.keys()).collect::<BTreeSet<_>>() {
        match (ours.get(name), theirs.get(name)) {
            (Some(a), Some(b)) => fields(name, "", a, b, &mut found),
            (Some(_), None) => found.push(format!("{name}: the tool is only in the copy")),
            _ => found.push(format!("{name}: the tool is only on the service")),
        }
    }
    found
}

/// The copy of a made-up repository, before any refresh.
pub const KEPT: &str = "the copy as it was\n";

/// The tools of the copy, in its order.
pub fn copy_tools() -> Vec<Value> {
    tools_of(&copy_text())
}

/// The copy's tools, less the tool `name`.
pub fn tools_without(name: &str) -> Vec<Value> {
    let mut tools = copy_tools();
    tools.retain(|t| t["name"] != name);
    tools
}

/// A `tools/list` reply carrying `tools` and, when given, the cursor of the next page.
pub fn list_reply(tools: &[Value], next: Option<&str>) -> String {
    let mut result = json!({ "tools": tools });
    if let Some(next) = next {
        result["nextCursor"] = json!(next);
    }
    json!({ "jsonrpc": "2.0", "id": 1, "result": result }).to_string()
}

/// A local stand-in for the online service: it answers its requests at `/mcp` with `replies`
/// (status and body), in order, the last one for every request after. `base` is its address and
/// `requests` the bodies it received.
pub struct FakeService {
    pub base: String,
    pub requests: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeService {
    pub fn start(replies: Vec<(u16, String)>) -> Self {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let base = format!("http://{}", server.server_addr());
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for (n, mut req) in server.incoming_requests().enumerate() {
                let mut body = String::new();
                let _ = std::io::Read::read_to_string(req.as_reader(), &mut body);
                let path_ok = req.url() == "/mcp" && req.method() == &tiny_http::Method::Post;
                seen.lock().unwrap().push(body);
                let (status, text) = if path_ok { replies[n.min(replies.len() - 1)].clone() } else { (404, String::new()) };
                let _ = req.respond(tiny_http::Response::from_string(text).with_status_code(status));
            }
        });
        Self { base, requests }
    }

    /// The `cursor` each request carried, in order.
    pub fn cursors(&self) -> Vec<Option<String>> {
        self.requests.lock().unwrap().iter().map(|b| {
            let rpc: Value = serde_json::from_str(b).unwrap();
            assert_eq!(rpc["method"], "tools/list");
            rpc["params"]["cursor"].as_str().map(str::to_string)
        }).collect()
    }
}

/// An address where nothing listens.
pub fn nowhere() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    format!("http://{}", listener.local_addr().unwrap())
}

/// What a refresh writes for `tools`: indented JSON and a final newline.
pub fn written(tools: &[Value]) -> String {
    serde_json::to_string_pretty(tools).unwrap() + "\n"
}

/// One page of a `tools/list` reply: its tools and the cursor of the next page.
pub fn page(reply: &str) -> Result<(Vec<Value>, Option<String>), String> {
    let doc: Value = serde_json::from_str(reply).map_err(|e| format!("the reply does not read ({e}): {reply}"))?;
    let tools = doc["result"]["tools"].as_array().ok_or_else(|| format!("the reply lists no tools: {reply}"))?;
    if tools.is_empty() {
        return Err(format!("the reply lists no tool at all: {reply}"));
    }
    Ok((tools.clone(), doc["result"]["nextCursor"].as_str().map(str::to_string)))
}

/// The tools the service at `base` publishes to anyone, at its public address `/mcp`.
pub fn published(base: &str) -> Result<Vec<Value>, String> {
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().new_agent();
    let url = format!("{base}/mcp");
    let (mut tools, mut cursor) = (Vec::new(), None::<String>);
    for _ in 0..100 {
        let params = cursor.map_or_else(|| json!({}), |c| json!({ "cursor": c }));
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": params });
        let reply = agent.post(&url).header("Content-Type", "application/json").header("Accept", "application/json, text/event-stream")
            .send(request.to_string().as_str())
            .and_then(|mut r| r.body_mut().read_to_string())
            .map_err(|e| format!("the service at {url} was not read: {e}"))?;
        let (listed, next) = page(&reply)?;
        tools.extend(listed);
        match next {
            Some(next) => cursor = Some(next),
            None => return Ok(tools),
        }
    }
    Err(format!("the list of {url} does not end"))
}
