use std::collections::BTreeMap;

use hegel::generators as gs;
use norn_api::policy::LocalActor;
use norn_api::runtime::{
    CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, HttpResponse, LocalCellPacks,
};
use norn_cell::StoreOptions;
use norn_cell::engine::NativeEngine;
use serde_json::{Value, json};

use crate::cell_fixture::demo_scope;

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const RETIRED: [(&str, &str); 7] = [
    ("POST", "/v1/issues/report"),
    ("GET", "/v1/issues"),
    ("GET", "/v1/issues/iss_1"),
    ("GET", "/v1/drive/item"),
    ("GET", "/v1/guest/access"),
    ("POST", "/v1/guest/evidence"),
    ("POST", "/v1/guest/proposals:publish"),
];

fn ask(
    runtime: &CellRuntime<NativeEngine>,
    (method, path): (&str, &str),
    (org, env): (&str, &str),
    actor: Option<&LocalActor>,
    body: &Value,
) -> HttpResponse {
    let request = HttpRequest {
        method: method.to_owned(),
        path: path.to_owned(),
        query: format!("orgId={org}&environmentId={env}"),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    runtime.dispatch(&request, actor)
}

fn law(actor: &LocalActor, other: &str) -> Outcome<()> {
    let dir = tempfile::tempdir()?;
    let scope = demo_scope();
    let runtime = CellRuntime::open_engine(
        NativeEngine::open(&dir.path().join("cell.db"), StoreOptions::default())?,
        scope.clone(),
        DEFAULT_LOCAL_CLOCK_MS,
        &LocalCellPacks::default(),
        None,
    )
    .map_err(|refusal| refusal.explanation)?;
    let here = (scope.org_id.as_str(), scope.environment_id.as_str());
    let message = |method: &str, params: Value| json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
    let list = message("tools/list", json!({"limit": 100}));
    let call = message(
        "tools/call",
        json!({"name": "report_issue", "arguments": {"category": "tool_garbage"}}),
    );
    let mcp = ("POST", "/v1/mcp");
    for body in [&list, &call, &json!({})] {
        for (place, caller) in [
            (here, None),
            ((other, here.1), Some(actor)),
            ((here.0, other), Some(actor)),
        ] {
            let answer = ask(&runtime, mcp, place, caller, body);
            assert_eq!(answer.status, 403, "{place:?}: {}", answer.body);
        }
    }
    let answer = ask(&runtime, mcp, here, Some(actor), &list);
    assert_eq!(answer.status, 200, "{}", answer.body);
    let told: Value = serde_json::from_str(&answer.body)?;
    assert!(told.pointer("/result/tools").is_some_and(Value::is_array));
    assert!(!answer.body.contains("report_issue"), "{told}");
    let told: Value = serde_json::from_str(&ask(&runtime, mcp, here, Some(actor), &call).body)?;
    let refused =
        told.get("error").is_some() || told.pointer("/result/isError") == Some(&Value::Bool(true));
    assert!(refused, "{told}");
    for route in RETIRED {
        let answer = ask(&runtime, route, here, Some(actor), &json!({}));
        assert_eq!(answer.status, 404, "{route:?}: {}", answer.body);
    }
    Ok(())
}

#[hegel::test(crate::hegel_cases(12))]
fn agents_ask_only_their_own_cell_and_find_no_removed_feature(tc: hegel::TestCase) {
    let role = tc.draw(gs::sampled_from(vec!["viewer", "member", "admin", "owner"]));
    let name = tc.draw(gs::from_regex("[a-z]{1,12}"));
    let other = tc.draw(gs::from_regex("other-[a-z]{1,12}"));
    let actor = LocalActor::new(format!("{name}@demo"), vec![role.to_owned()]);
    law(&actor, &other).unwrap_or_else(|error| std::panic::panic_any(error.to_string()));
}
