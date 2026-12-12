//! The time a linked session takes to end once its input closes, the service silent.

use crate::common::{refusing, temp, ClosesWhenHeld, ConfigHome, HeldService};
use std::time::{Duration, Instant};

#[test]
fn a_session_ends_within_3_seconds_of_its_input_closing_on_a_silent_service() {
    for held in ["/v1/trust", "/v1/access/deliver"] {
        let _home = ConfigHome::new();
        let dir = temp("session-end-time");
        let service = HeldService::holding(held);
        let opts = osc_bridge::mcp::McpOptions {
            devices_dir: None,
            default_target: "127.0.0.1:9".parse().unwrap(),
            tier_order: osc_bridge::synthub::catalogue::tier_rank,
            detect_mode: None,
        };
        let started = Instant::now();
        let input = std::io::BufReader::new(ClosesWhenHeld(&service));
        osc_bridge::synthub::mcp::serve_with_midi(opts, &service.base, Some(dir.path().join("cache")), &[], input,
            &mut Vec::new(), &refusing("session_end_time")).unwrap();
        let took = started.elapsed();
        service.release();
        assert!(took <= Duration::from_secs(3), "{held}: {took:?}");
    }
}
