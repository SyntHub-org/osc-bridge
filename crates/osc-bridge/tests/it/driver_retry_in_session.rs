//! A linked session asks the service for a driver again only while it does not hold it whole: a
//! passing fault costs one call, not the session; a driver fetched, or definitively refused, is
//! not asked for twice.
//!
//! No network: the service is a fake one on a local port (`common`).

use crate::common::{catalogue, device05, files, mcp_session, temp, texts, tool_call, FakeSynthHub, Fault};
use serde_json::{json, Value};

const BOX: &str = "/api/v1/devices/acme/box.json";

fn service() -> (tempfile::TempDir, FakeSynthHub) {
    let dir = temp("driver-retry");
    catalogue(&dir.path().join("server"));
    let server = FakeSynthHub::start(&dir.path().join("server"), None);
    (dir, server)
}

fn docs(id: u64, device: &str) -> Value {
    tool_call(id, "get_device_docs", json!({ "device": device }))
}

fn failed(reply: &Value) -> bool {
    reply.get("error").is_some() || reply["result"]["isError"] == json!(true)
}

fn asked(server: &FakeSynthHub, url: &str) -> usize {
    server.received.lock().unwrap().iter().filter(|(_, u, _)| u == url).count()
}

#[test]
fn a_driver_whose_first_fetch_met_a_passing_fault_is_asked_for_again_at_the_next_call() {
    for (device, broken, status) in [
        ("acme/box", BOX, 500),
        ("acme/box", BOX, 503),
        ("acme/box", BOX, 429),
        ("acme/box", "/api/v1/devices/acme/_profile.json", 500),
        ("box", "/v1/devices/box", 500),
    ] {
        let (dir, server) = service();
        server.faults.lock().unwrap().push(Fault { status, ..Fault::once(broken) });
        let cache = dir.path().join("cache");
        let replies = mcp_session(&server.base, &cache, &[docs(1, device), docs(2, device)]);
        assert_eq!(asked(&server, broken), 2, "{broken} {status}: asked again: {replies:?}");
        assert!(!failed(&replies[1]), "{broken} {status}: {}", replies[1]);
        assert!(texts(&replies[1]).join(" ").contains("The box's notes."), "{broken} {status}: {}", replies[1]);
    }
}

#[test]
fn a_driver_fetched_is_not_asked_for_again_in_the_session() {
    let (dir, server) = service();
    let replies = mcp_session(&server.base, &dir.path().join("cache"), &[docs(1, "acme/box"), docs(2, "acme/box"), docs(3, "acme/box")]);
    assert!(texts(&replies[2]).join(" ").contains("The box's notes."), "{}", replies[2]);
    assert_eq!(asked(&server, BOX), 1);
}

#[test]
fn a_driver_the_catalogue_does_not_have_is_not_asked_for_again_in_the_session() {
    for (device, url) in [("acme/none", "/api/v1/devices/acme/none.json"), ("none", "/v1/devices/none")] {
        let (dir, server) = service();
        mcp_session(&server.base, &dir.path().join("cache"), &[docs(1, device), docs(2, device)]);
        assert_eq!(asked(&server, url), 1, "{url}");
    }
}

#[test]
fn a_driver_osd_refuses_is_not_asked_for_again_in_the_session() {
    let (dir, server) = service();
    let bad = device05("Bad", "/bad", r#","commands":"not a list""#);
    files(&dir.path().join("server"), &[("acme/bad.json", &bad)]);
    let replies = mcp_session(&server.base, &dir.path().join("cache"), &[docs(1, "acme/bad"), docs(2, "acme/bad")]);
    assert_eq!(asked(&server, "/api/v1/devices/acme/bad.json"), 1, "{replies:?}");
    assert!(failed(&replies[1]), "{}", replies[1]);
}

#[test]
fn a_driver_whose_notes_alone_failed_is_served_and_asked_for_again_at_the_next_call() {
    let (dir, server) = service();
    let notes = "/api/v1/devices/acme/box.md";
    server.faults.lock().unwrap().push(Fault::once(notes));
    let routes = tool_call(1, "list_routes", json!({ "device": "acme/box" }));
    let replies = mcp_session(&server.base, &dir.path().join("cache"), &[routes, docs(2, "acme/box"), docs(3, "acme/box")]);
    assert!(!failed(&replies[0]), "served without its notes: {}", replies[0]);
    assert!(texts(&replies[1]).join(" ").contains("The box's notes."), "{}", replies[1]);
    assert_eq!(asked(&server, notes), 2, "asked again once, then held whole");
    assert_eq!(asked(&server, BOX), 2);
}
