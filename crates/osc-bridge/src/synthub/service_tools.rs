//! The copy of the service's tool reference that osc-bridge embeds (`service_tools.json`, the
//! list the online service publishes): the definitions a linked copy gives the
//! relayed tools when the service's own list is not read, and the refresh of that copy.

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

use super::online::FORWARDED_TOOLS;

const COPY: &str = include_str!("service_tools.json");

/// The tools of a reference document, a JSON array of tool definitions.
fn tools_of(text: &str) -> Result<Vec<Value>> {
    match serde_json::from_str(text).context("it does not read as JSON")? {
        Value::Array(tools) => Ok(tools),
        _ => Err(anyhow!("it is not a list of tools")),
    }
}

/// The definitions of the embedded copy.
pub(super) fn embedded() -> Vec<Value> {
    // The copy is part of the build, and `refresh` writes none that does not read.
    tools_of(COPY).expect("the embedded tool reference reads")
}

/// The most pages of a `tools/list` that `refresh` follows before it calls the list endless.
const MAX_PAGES: usize = 100;

/// The tools the service at `base` publishes to anyone: `tools/list` at `<base>/mcp`, no session and
/// no token, every page followed by its `nextCursor`.
fn published(base: &str) -> Result<Vec<Value>> {
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().new_agent();
    let url = format!("{}/mcp", base.trim_end_matches('/'));
    let (mut tools, mut cursor) = (Vec::new(), None::<String>);
    for _ in 0..MAX_PAGES {
        let params = cursor.map_or_else(|| json!({}), |c| json!({ "cursor": c }));
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": params });
        let reply = agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .send(request.to_string().as_str())
            .and_then(|mut r| r.body_mut().read_to_string())
            .map_err(|e| anyhow!("the service was not read: {e}"))?;
        let doc: Value = serde_json::from_str(&reply).map_err(|e| anyhow!("the reply does not read as JSON ({e}): {reply}"))?;
        let Some(listed) = doc["result"]["tools"].as_array() else {
            return Err(anyhow!("the reply lists no tools: {reply}"));
        };
        if listed.is_empty() {
            return Err(anyhow!("the reply lists no tool at all: {reply}"));
        }
        tools.extend(listed.iter().cloned());
        match doc["result"]["nextCursor"].as_str() {
            Some(next) => cursor = Some(next.to_string()),
            None => return Ok(tools),
        }
    }
    Err(anyhow!("the list does not end after {MAX_PAGES} pages"))
}

/// Makes `copy` the list of tools that the service at `base` publishes (`tools/list`, every page, in
/// order), as indented JSON ended by a newline. A service out of reach, a reply in error or that
/// does not read, an empty or endless list, or a list that lacks a relayed tool is refused, naming
/// the cause, and the copy stays as it is.
pub fn refresh(base: &str, copy: &Path) -> Result<()> {
    let named = || format!("{base}/mcp");
    let tools = published(base).with_context(named)?;
    if let Some(lacking) = FORWARDED_TOOLS.iter().find(|name| !tools.iter().any(|t| t["name"] == **name)) {
        return Err(anyhow!("it does not carry the relayed tool {lacking}")).with_context(named);
    }
    let text = serde_json::to_string_pretty(&tools).context("the list does not write")? + "\n";
    std::fs::write(copy, text).with_context(|| copy.display().to_string())
}
