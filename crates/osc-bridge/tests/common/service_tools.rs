//! The copy of the service's tool reference that osc-bridge embeds, and its comparison with a
//! `tools/list`, tool by tool and field by field.

use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Where the copy lives, from the root of the repository.
pub const COPY: &str = "crates/osc-bridge/src/synthub/service_tools.json";

/// Where the reference lives, from the root of a checkout of synthub-server.
pub const REFERENCE: &str = "crates/service/tests/references/mcp-tools.json";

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

/// A checkout of synthub-server made under `under`, whose reference holds `reference`.
pub fn checkout(under: &std::path::Path, name: &str, reference: &str) -> std::path::PathBuf {
    let checkout = under.join(name);
    let file = checkout.join(REFERENCE);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, reference).unwrap();
    checkout
}

/// A reference unlike the copy: its first tool says `says`, in a layout of its own.
pub fn reference_saying(says: &str) -> String {
    let mut doc: Value = serde_json::from_str(&copy_text()).unwrap();
    tools_mut(&mut doc).unwrap()[0]["description"] = json!(says);
    format!("  {doc}\r\n\n")
}

/// The copy, less the tool `name`.
pub fn reference_without(name: &str) -> String {
    let mut doc: Value = serde_json::from_str(&copy_text()).unwrap();
    tools_mut(&mut doc).unwrap().retain(|t| t["name"] != name);
    doc.to_string()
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
