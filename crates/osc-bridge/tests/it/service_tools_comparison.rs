//! The comparison of the embedded copy with the `tools/list` of the service, which the night plays
//! against the deployed one (`it_nuit/service_tools_drift.rs`).
//!
//! No network: the service is a fake one on a local port (`common`).

use crate::common::service_tools::{differences, page, published};
use crate::common::{temp, FakeSynthHub};
use serde_json::{json, Value};

fn tool(name: &str) -> Value {
    json!({ "name": name, "description": "Does it.",
        "inputSchema": { "type": "object", "properties": { "device": { "type": "string", "description": "Id." } } },
        "annotations": { "title": "Do it" } })
}

#[test]
fn equal_lists_show_no_gap_whatever_their_order() {
    assert_eq!(differences(&[tool("a"), tool("b")], &[tool("b"), tool("a")]), Vec::<String>::new());
}

#[test]
fn a_field_that_differs_is_named_with_its_tool() {
    let mut theirs = tool("b");
    theirs["description"] = json!("Does something else.");
    theirs["inputSchema"]["properties"]["device"]["description"] = json!("Driver id.");
    theirs["annotations"]["title"] = json!("Do that");
    let found = differences(&[tool("a"), tool("b")], &[tool("a"), theirs]);
    assert_eq!(found.len(), 3, "{found:?}");
    for field in ["b: description ", "b: inputSchema.properties.device.description ", "b: annotations.title "] {
        assert!(found.iter().any(|f| f.starts_with(field)), "{field}: {found:?}");
    }
}

#[test]
fn a_field_present_on_one_side_only_is_named_with_its_tool() {
    let mut theirs = tool("a");
    theirs["outputSchema"] = json!({ "type": "object" });
    theirs.as_object_mut().unwrap().remove("annotations");
    let found = differences(&[tool("a")], &[theirs]);
    assert_eq!(found, ["a: annotations is only in the copy", "a: outputSchema is only on the service"]);
}

#[test]
fn a_tool_present_on_one_side_only_is_named() {
    let found = differences(&[tool("a"), tool("ours")], &[tool("a"), tool("theirs")]);
    assert_eq!(found, ["ours: the tool is only in the copy", "theirs: the tool is only on the service"]);
}

#[test]
fn a_reply_that_does_not_read_as_a_tool_list_is_a_failure() {
    for reply in ["", "<html>down</html>", "{}", r#"{"result":{}}"#, r#"{"result":{"tools":{}}}"#,
        r#"{"result":{"tools":[]}}"#, r#"{"error":{"code":-32601,"message":"no"}}"#] {
        assert!(page(reply).is_err(), "{reply:?} passes");
    }
}

#[test]
fn the_list_is_read_at_the_public_address_without_an_account_or_a_proof_of_work() {
    let dir = temp("service-tools");
    let server = FakeSynthHub::start(dir.path(), None);
    *server.tools.lock().unwrap() = Some(vec![tool("a")]);
    assert_eq!(published(&server.base).unwrap(), [tool("a")]);
    let asked: Vec<(String, String)> = server.requests.lock().unwrap().iter().map(|s| (s.method.clone(), s.url.clone())).collect();
    assert_eq!(asked, [("POST".to_string(), "/mcp".to_string())]);
}

#[test]
fn a_service_that_refuses_or_cannot_be_reached_is_a_failure() {
    let dir = temp("service-tools");
    let server = FakeSynthHub::start(dir.path(), None);
    assert!(published(&server.base).is_err(), "an address that is not found passes");
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    assert!(published(&format!("http://{free}")).is_err(), "a service out of reach passes");
}
