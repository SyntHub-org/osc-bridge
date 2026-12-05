//! The refresh of the embedded copy from the tool reference of a checkout of synthub-server,
//! `synthub::service_tools::refresh(checkout, copy)`, which the example `refresh_service_tools`
//! runs (`it_nuit/service_tools_command.rs`).

use crate::common::service_tools::{checkout, copy_text, reference_saying, reference_without, KEPT};
use crate::common::temp;
use osc_bridge::synthub::online::FORWARDED_TOOLS;
use osc_bridge::synthub::service_tools::refresh;
use std::path::{Path, PathBuf};

fn kept_copy(dir: &Path) -> PathBuf {
    let copy = dir.join("copy.json");
    std::fs::write(&copy, KEPT).unwrap();
    copy
}

fn refused(checkout: &Path, copy: &Path, named: &str, case: &str) {
    let said = match refresh(checkout, copy) {
        Ok(()) => panic!("{case}: the refresh succeeds"),
        Err(e) => format!("{e:#}"),
    };
    assert!(said.contains(named), "{case}: '{named}' is not named: {said}");
    assert_eq!(std::fs::read_to_string(copy).unwrap(), KEPT, "{case}: the copy changed");
}

#[test]
fn a_refresh_makes_the_copy_byte_for_byte_the_reference_of_the_checkout() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    // The second source lacks a tool the link does not relay: only the relayed ones are required.
    for (name, source) in [("first", reference_saying("From a first checkout.")), ("fewer", reference_without("list_devices")),
        ("same", copy_text())] {
        refresh(&checkout(dir.path(), name, &source), &copy).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        assert_eq!(std::fs::read(&copy).unwrap(), source.as_bytes(), "{name}");
    }
}

#[test]
fn a_missing_source_fails_the_refresh_naming_it_and_leaves_the_copy() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    refused(&dir.path().join("nowhere"), &copy, "nowhere", "no checkout");
    std::fs::create_dir(dir.path().join("bare")).unwrap();
    refused(&dir.path().join("bare"), &copy, "mcp-tools.json", "a checkout with no reference");
}

#[test]
fn a_source_that_is_not_a_tool_list_fails_the_refresh_naming_it_and_leaves_the_copy() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    let whole = copy_text();
    let half: String = whole.chars().take(whole.chars().count() / 2).collect();
    for source in ["", "not json", "{}", "42", r#"{"tools":{}}"#, r#"{"note":"no list"}"#, half.as_str()] {
        let case: String = source.chars().take(40).collect();
        refused(&checkout(dir.path(), "synthub-server", source), &copy, "mcp-tools.json", &case);
    }
}

#[test]
fn a_source_lacking_a_relayed_tool_fails_the_refresh_naming_the_tool_and_leaves_the_copy() {
    let dir = temp("refresh-service-tools");
    let copy = kept_copy(dir.path());
    for name in FORWARDED_TOOLS {
        refused(&checkout(dir.path(), "synthub-server", &reference_without(name)), &copy, name, name);
    }
}
