//! The reading tools an installed osc-bridge offers against those of the deployed service, read
//! with no account from its public `tools/list`: `list_controls` takes the same arguments and
//! requires the same fields of its answer, and `device`, `filter` and `limit` of `list_routes`
//! have the same names and types. The service's page arguments and the descriptions are not
//! compared. A service out of reach fails the test.

use crate::common::service_tools::{by_name, published};
use serde_json::Value;
use std::collections::BTreeSet;

fn required(tool: &Value, schema: &str) -> BTreeSet<String> {
    tool[schema]["required"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect()
}

fn argument_types(tool: &Value) -> std::collections::BTreeMap<String, Value> {
    tool["inputSchema"]["properties"].as_object().into_iter().flatten()
        .map(|(name, p)| (name.clone(), p["type"].clone())).collect()
}

fn gaps(local: &[Value], service: &[Value]) -> Vec<String> {
    let (ours, theirs) = (by_name(local), by_name(service));
    let mut found = Vec::new();
    let pair = |name: &str, found: &mut Vec<String>| match (ours.get(name), theirs.get(name)) {
        (Some(a), Some(b)) => Some((a.clone(), b.clone())),
        (None, _) => { found.push(format!("{name}: the tool is not published by osc-bridge")); None }
        (_, None) => { found.push(format!("{name}: the tool is not published by the service")); None }
    };
    if let Some((a, b)) = pair("list_controls", &mut found) {
        let (x, y) = (argument_types(&a), argument_types(&b));
        for field in x.keys().chain(y.keys()).collect::<BTreeSet<_>>() {
            if x.get(field) != y.get(field) {
                found.push(format!("list_controls: inputSchema.properties.{field} differs: installed {:?}, service {:?}", x.get(field), y.get(field)));
            }
        }
        for schema in ["inputSchema", "outputSchema"] {
            let (x, y) = (required(&a, schema), required(&b, schema));
            if x != y {
                found.push(format!("list_controls: {schema}.required differs: installed {x:?}, service {y:?}"));
            }
        }
    }
    if let Some((a, b)) = pair("list_routes", &mut found) {
        let (x, y) = (argument_types(&a), argument_types(&b));
        for field in ["device", "filter", "limit"] {
            if !x.contains_key(field) || x.get(field) != y.get(field) {
                found.push(format!("list_routes: inputSchema.properties.{field} differs: installed {:?}, service {:?}", x.get(field), y.get(field)));
            }
        }
    }
    found
}

#[test]
fn list_controls_and_the_filter_and_limit_of_list_routes_have_the_form_the_deployed_service_publishes() {
    let service = published(osc_bridge::synthub::online::SERVER).unwrap_or_else(|e| panic!("{e}"));
    let local = osc_bridge::mcp::local_tool_schemas()["tools"].as_array().unwrap().clone();
    let found = gaps(&local, &service);
    assert!(found.is_empty(), "the installed tools and the service differ:\n{}", found.join("\n"));
}
