//! The refresh of the embedded copy from the service's own list,
//! `synthub::service_tools::refresh(address, copy)`, which the example `refresh_service_tools` runs
//! (`it_nuit/service_tools_command.rs`). The service is a local stand-in.

use crate::common::service_tools::{copy_tools, list_reply, nowhere, tools_without, written, FakeService, KEPT};
use crate::common::temp;
use osc_bridge::synthub::online::FORWARDED_TOOLS;
use osc_bridge::synthub::service_tools::refresh;
use std::path::{Path, PathBuf};

fn kept_copy(dir: &Path) -> PathBuf {
    let copy = dir.join("copy.json");
    std::fs::write(&copy, KEPT).unwrap();
    copy
}

fn refused(base: &str, copy: &Path, named: &str, case: &str) {
    let said = match refresh(base, copy) {
        Ok(()) => panic!("{case}: the refresh succeeds"),
        Err(e) => format!("{e:#}"),
    };
    assert!(said.contains(named), "{case}: '{named}' is not named: {said}");
    assert_eq!(std::fs::read_to_string(copy).unwrap(), KEPT, "{case}: the copy changed");
}

#[test]
fn a_refresh_makes_the_copy_the_list_of_the_service_pages_included_in_their_order() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    let tools = copy_tools();
    let (first, rest) = tools.split_at(3);
    let (second, third) = rest.split_at(5);
    let service = FakeService::start(vec![
        (200, list_reply(first, Some("p2"))),
        (200, list_reply(second, Some("p3"))),
        (200, list_reply(third, None)),
    ]);
    refresh(&service.base, &copy).unwrap();
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), written(&tools));
    assert_eq!(service.cursors(), [None, Some("p2".to_string()), Some("p3".to_string())]);
}

#[test]
fn a_refresh_asks_the_service_for_its_list_without_session_or_token() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    let service = FakeService::start(vec![(200, list_reply(&copy_tools(), None))]);
    refresh(&format!("{}/", service.base), &copy).unwrap();
    assert_eq!(service.cursors(), [None]);
}

#[test]
fn a_service_out_of_reach_fails_the_refresh_naming_it_and_leaves_the_copy() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    let base = nowhere();
    refused(&base, &copy, &format!("{base}/mcp"), "nothing listens");
}

#[test]
fn a_reply_in_error_or_unreadable_fails_the_refresh_naming_the_cause_and_leaves_the_copy() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    let whole = list_reply(&copy_tools(), None);
    let half: String = whole.chars().take(whole.chars().count() / 2).collect();
    for (status, body, cause) in [
        (500, "boom".to_string(), "500"),
        (404, String::new(), "404"),
        (200, String::new(), "does not read"),
        (200, "not json".to_string(), "does not read"),
        (200, half, "does not read"),
        (200, "{}".to_string(), "lists no tools"),
        (200, r#"{"result":{"tools":{}}}"#.to_string(), "lists no tools"),
        (200, r#"{"error":{"code":-32000,"message":"no"}}"#.to_string(), "lists no tools"),
    ] {
        let service = FakeService::start(vec![(status, body.clone())]);
        refused(&service.base, &copy, cause, &format!("{status} {}", body.chars().take(30).collect::<String>()));
    }
}

#[test]
fn an_empty_list_or_one_without_end_fails_the_refresh_and_leaves_the_copy() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    let empty = FakeService::start(vec![(200, list_reply(&[], None))]);
    refused(&empty.base, &copy, "no tool", "an empty list");
    let late = FakeService::start(vec![(200, list_reply(&copy_tools(), Some("more"))), (200, list_reply(&[], None))]);
    refused(&late.base, &copy, "no tool", "a page that is empty after others");
    let endless = FakeService::start(vec![(200, list_reply(&copy_tools()[..2], Some("again")))]);
    refused(&endless.base, &copy, "does not end", "a list without end");
}

#[test]
fn a_list_lacking_a_relayed_tool_fails_the_refresh_naming_the_tool_and_leaves_the_copy() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    for name in FORWARDED_TOOLS {
        let service = FakeService::start(vec![(200, list_reply(&tools_without(name), None))]);
        refused(&service.base, &copy, name, name);
    }
}
