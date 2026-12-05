//! The embedded copy against the deployed service: its public `tools/list`, read with no account,
//! equals the copy, tool by tool and field by field. A service out of reach fails the test.

use crate::common::service_tools::{copy_text, differences, published, tools_of};

#[test]
fn the_embedded_copy_equals_the_tool_list_of_the_deployed_service() {
    let service = published(osc_bridge::synthub::online::SERVER).unwrap_or_else(|e| panic!("{e}"));
    let gaps = differences(&tools_of(&copy_text()), &service);
    assert!(gaps.is_empty(), "the copy and the service differ; refresh it with `cargo run -p osc-bridge --example refresh_service_tools`:\n{}", gaps.join("\n"));
}
