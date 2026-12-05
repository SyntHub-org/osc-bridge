//! The copy of the service's tool reference that osc-bridge embeds (`service_tools.json`, the
//! file `REFERENCE` of synthub-server, byte for byte): the definitions a linked copy gives the
//! relayed tools when the service's own list is not read, and the refresh of that copy.

use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::path::Path;

use super::online::FORWARDED_TOOLS;

/// Where the reference lives, from the root of a checkout of synthub-server.
const REFERENCE: &str = "crates/service/tests/references/mcp-tools.json";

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

/// Makes `copy` the tool reference of the checkout of synthub-server at `checkout`, byte for byte.
/// A source that is missing, is not a list of tools or lacks a relayed tool is refused, and the
/// copy stays as it is.
pub fn refresh(checkout: &Path, copy: &Path) -> Result<()> {
    let source = checkout.join(REFERENCE);
    let named = || source.display().to_string();
    let text = std::fs::read_to_string(&source).with_context(named)?;
    let tools = tools_of(&text).with_context(named)?;
    if let Some(lacking) = FORWARDED_TOOLS.iter().find(|name| !tools.iter().any(|t| t["name"] == **name)) {
        return Err(anyhow!("it does not carry the relayed tool {lacking}")).with_context(named);
    }
    std::fs::write(copy, text).with_context(|| copy.display().to_string())
}
