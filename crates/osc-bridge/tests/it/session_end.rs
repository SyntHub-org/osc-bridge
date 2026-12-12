//! A linked session whose input closes ends without waiting for the service's background read,
//! and nothing is written to the account after its end. The 3 second bound is timed by
//! `tests/it_budget/session_end_time.rs`.
//!
//! No network: the service is a fake one on a local port (`common`).

use crate::common::{refusing, temp, ClosesWhenHeld, ConfigHome, HeldService};
use std::sync::mpsc::channel;
use std::time::Duration;

/// Far above the 3 seconds a session may take to end, far below the client's own time limit.
const GUARD: Duration = Duration::from_secs(15);

/// A session on a service silent on `held`, its input closing once that request is in flight:
/// the account file after the session ended and the service then answered.
fn account_after_a_session(held: &str, kept: Option<&str>) -> Option<String> {
    let home = ConfigHome::new();
    let account = home.settings().with_file_name("user");
    if let Some(id) = kept {
        std::fs::create_dir_all(account.parent().unwrap()).unwrap();
        std::fs::write(&account, id).unwrap();
    }
    let dir = temp("session-end");
    let service = HeldService::holding(held);
    let cache = dir.path().join("cache");
    let (ended, in_time) = std::thread::scope(|scope| {
        let (end, ended) = channel();
        let service = &service;
        scope.spawn(move || {
            let opts = osc_bridge::mcp::McpOptions {
                devices_dir: None,
                default_target: "127.0.0.1:9".parse().unwrap(),
                tier_order: osc_bridge::synthub::catalogue::tier_rank,
                detect_mode: None,
            };
            let input = std::io::BufReader::new(ClosesWhenHeld(service));
            let run = osc_bridge::synthub::mcp::serve_with_midi(opts, &service.base, Some(cache), &[], input,
                &mut Vec::new(), &refusing("session_end"));
            let _ = end.send(run.is_ok());
        });
        let in_time = ended.recv_timeout(GUARD);
        if in_time.is_err() { service.release(); }
        (in_time, in_time.is_ok())
    });
    assert!(in_time, "{held}: the session ends while the service is still silent");
    assert_eq!(ended, Ok(true), "{held}");
    let at_the_end = std::fs::read_to_string(&account).ok();
    assert_eq!(at_the_end.as_deref(), kept, "{held}: the account at the end");
    service.release();
    // Room for a late write to happen.
    std::thread::sleep(Duration::from_secs(1));
    std::fs::read_to_string(&account).ok()
}

#[test]
fn a_session_ends_while_the_service_is_silent_on_its_background_read() {
    let kept = "fedcba9876543210fedcba9876543210";
    assert_eq!(account_after_a_session("/v1/trust", Some(kept)).as_deref(), Some(kept));
}

#[test]
fn a_session_that_ends_while_an_account_is_being_delivered_writes_none_afterwards() {
    for held in ["/v1/access/challenge", "/v1/access/deliver"] {
        assert_eq!(account_after_a_session(held, None), None, "{held}");
    }
}
