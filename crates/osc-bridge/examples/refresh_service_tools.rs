//! Refreshes the embedded copy of the service's tool reference from the service's own list
//! (`tools/list` at `/mcp`): `cargo run -p osc-bridge --example refresh_service_tools [-- <address>]`,
//! run at the root of the repository; the address is that of the online service when none is given.

fn main() -> anyhow::Result<()> {
    let base = std::env::args().nth(1).unwrap_or_else(|| osc_bridge::synthub::online::SERVER.to_string());
    osc_bridge::synthub::service_tools::refresh(&base, "crates/osc-bridge/src/synthub/service_tools.json".as_ref())
}
