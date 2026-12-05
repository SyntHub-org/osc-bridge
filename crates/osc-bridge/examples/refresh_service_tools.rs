//! Refreshes the embedded copy of the service's tool reference from a checkout of synthub-server:
//! `cargo run -p osc-bridge --example refresh_service_tools [-- <checkout>]`, run at the root of
//! the repository; the checkout is `../synthub-server` when none is given.

use std::path::PathBuf;

fn main() -> anyhow::Result<()> {
    let checkout = std::env::args_os().nth(1).map_or_else(|| PathBuf::from("../synthub-server"), PathBuf::from);
    osc_bridge::synthub::service_tools::refresh(&checkout, "crates/osc-bridge/src/synthub/service_tools.json".as_ref())
}
