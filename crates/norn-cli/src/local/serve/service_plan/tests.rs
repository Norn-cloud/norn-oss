use serde_json::{Value, json};

use super::{Graph, Service};

fn service(unit: &str, role: &str, port: u16) -> Value {
    json!({
        "unit": format!("{unit}.service"), "role": role, "identity": unit, "dynamicUser": true,
        "command": ["/usr/bin/sample", "--bind", format!("127.0.0.1:{port}")],
        "listen": format!("127.0.0.1:{port}"), "stateDirectory": unit,
        "calls": [], "requires": [], "partOf": [], "restart": "on-failure"
    })
}

/// A cell that needs a cache, and the source reader the cache may call.
pub(in crate::local::serve) fn layout(cache_calls: &[&str]) -> Vec<Service> {
    let mut cell = service("cell", "business", 4040);
    cell["command"] = json!([
        "/usr/bin/norn",
        "serve",
        "--bind",
        "127.0.0.1:4040",
        "--data-dir",
        "/var/lib/cell"
    ]);
    cell["requires"] = json!(["cache.service"]);
    let mut cache = service("cache", "support", 4041);
    cache["calls"] = json!(cache_calls);
    let reader = service("reader", "collector", 4042);
    serde_json::from_value(json!([cell, cache, reader])).unwrap()
}

#[test]
fn a_collector_behind_a_support_service_is_refused() {
    let reached = layout(&["127.0.0.1:4042"]);
    let problem = Graph::build(&reached).unwrap().check().unwrap_err();
    assert_eq!(problem, "production depends on collector reader.service");
    let separate = layout(&[]);
    Graph::build(&separate).unwrap().check().unwrap();
}
