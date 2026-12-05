//! End-to-end hosted HTTP & MCP dispatch tests for `POST /v1/optimize`
//! and `POST /v1/questions:compose`.

use crate::hosted::request as http_request;
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::mcp::MCP_PATH;
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::{seed, server};
use serde_json::{Value, json};

const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");

fn demo_cell() -> Result<(DevHost<NativeEngine>, FixturePrincipals), Box<dyn std::error::Error>> {
    let scope = seed::demo_scope();
    let store = seed::provision(NativeEngine::open_in_memory()?, &scope)?;
    crate::hosted::fixture_host(store, scope, DEMO_FIXTURES).map_err(Into::into)
}

fn post(
    host: &DevHost<NativeEngine>,
    principals: &FixturePrincipals,
    path: &str,
    query: &str,
    auth: Option<&str>,
    body: &Value,
) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let raw = body.to_string();
    let req = http_request("POST", path, query, auth, 0, &raw);
    let resp = server::handle(host, principals, &req);
    Ok((resp.status, serde_json::from_str(&resp.body)?))
}

#[test]
fn http_and_mcp_optimize_route_solves_and_enforces_contracts()
-> Result<(), Box<dyn std::error::Error>> {
    let (host, principals) = demo_cell()?;
    let milp = json!({
        "kind": "milp",
        "variables": [
            {"name": "x", "kind": "binary", "lower": 0, "upper": 1},
            {"name": "y", "kind": "integer", "lower": 0, "upper": 4}
        ],
        "constraints": [
            {"name": "cap", "sense": "le", "rhs": 5.0, "terms": {"x": 2.0, "y": 1.0}}
        ],
        "stages": [{
            "tier": "operational_target",
            "label": "primary",
            "sense": "maximize",
            "constant": 0.0,
            "epsilonTolerance": 0.0,
            "terms": {"x": 4.0, "y": 3.0}
        }],
        "decisionEconomics": {
            "decisionId": "stock.order",
            "kind": "newsvendor_quantile",
            "underageCost": 9.0,
            "overageCost": 1.0,
            "criticalFractile": 0.9
        }
    });
    let (status, doc) = post(&host, &principals, "/v1/optimize", SCOPE, ADMIN, &milp)?;
    assert_eq!(status, 200, "{doc}");
    assert_eq!(doc.get("status").and_then(Value::as_str), Some("optimal"));
    assert_eq!(
        doc.get("receiptSha256")
            .and_then(Value::as_str)
            .map(str::len),
        Some(64)
    );
    assert_eq!(
        doc.get("economicsPolicy")
            .and_then(|p| p.get("criticalFractile"))
            .and_then(Value::as_f64),
        Some(0.9)
    );

    let (bad_status, bad_doc) = post(
        &host,
        &principals,
        "/v1/optimize",
        SCOPE,
        ADMIN,
        &json!({"kind": "lp", "unknownKey": 1}),
    )?;
    assert_eq!(bad_status, 400, "{bad_doc}");

    let (risk_status, risk_doc) = post(
        &host,
        &principals,
        "/v1/optimize",
        SCOPE,
        ADMIN,
        &json!({"kind": "economics", "decisionId": "unsafe.default"}),
    )?;
    assert_eq!(risk_status, 422, "{risk_doc}");
    assert_eq!(
        risk_doc.get("code").and_then(Value::as_str),
        Some("optimize.economics.undeclared_asymmetric_risk")
    );

    let (anon_status, _) = post(&host, &principals, "/v1/optimize", SCOPE, None, &milp)?;
    assert_eq!(anon_status, 403);
    let (cross_status, _) = post(
        &host,
        &principals,
        "/v1/optimize",
        "orgId=org_other&environmentId=dev",
        ADMIN,
        &milp,
    )?;
    assert_eq!(cross_status, 403);

    let (mcp_status, mcp_doc) = post(
        &host,
        &principals,
        MCP_PATH,
        SCOPE,
        ADMIN,
        &json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {"name": "norn_optimize", "arguments": milp}
        }),
    )?;
    assert_eq!(mcp_status, 200, "{mcp_doc}");
    assert_eq!(
        mcp_doc
            .get("result")
            .and_then(|r| r.get("structuredContent"))
            .and_then(|c| c.get("status"))
            .and_then(Value::as_str),
        Some("optimal")
    );
    Ok(())
}

#[test]
fn http_compose_route_enforces_authz_validation_and_semantics()
-> Result<(), Box<dyn std::error::Error>> {
    let (host, principals) = demo_cell()?;
    let payload = json!({
        "sql": "SELECT f.week, f.egp_minor - a.actual_minor AS delta FROM forecast f JOIN actuals a ON f.week = a.week",
        "inputs": [
            {
                "viewName": "forecast",
                "snapshotSeq": 10,
                "readReceiptSha256": "aa".repeat(32),
                "columns": [
                    {"name": "week", "additivity": "non_additive", "isKey": true},
                    {"name": "egp_minor", "currency": "EGP", "additivity": "additive"}
                ],
                "rows": [{"week": 1, "egp_minor": 500}]
            },
            {
                "viewName": "actuals",
                "snapshotSeq": 10,
                "readReceiptSha256": "bb".repeat(32),
                "columns": [
                    {"name": "week", "additivity": "non_additive", "isKey": true},
                    {"name": "actual_minor", "currency": "EGP", "additivity": "additive"}
                ],
                "rows": [{"week": 1, "actual_minor": 350}]
            }
        ]
    });

    let (anon_status, _) = post(
        &host,
        &principals,
        "/v1/questions:compose",
        SCOPE,
        None,
        &payload,
    )?;
    assert_eq!(anon_status, 403);

    let (bad_status, _) = post(
        &host,
        &principals,
        "/v1/questions:compose",
        SCOPE,
        ADMIN,
        &json!({"sql": "SELECT 1", "inputs": [], "extra": true}),
    )?;
    assert_eq!(bad_status, 400);

    let (status, doc) = post(
        &host,
        &principals,
        "/v1/questions:compose",
        SCOPE,
        ADMIN,
        &payload,
    )?;
    #[cfg(feature = "datafusion")]
    {
        assert_eq!(status, 200, "{doc}");
        assert_eq!(doc.get("derivedSql").and_then(Value::as_bool), Some(true));
        assert_eq!(doc.get("rowCount").and_then(Value::as_u64), Some(1));
    }
    #[cfg(not(feature = "datafusion"))]
    {
        assert_eq!(status, 501, "{doc}");
        assert_eq!(
            doc.get("code").and_then(Value::as_str),
            Some("compose.engine.unavailable")
        );
    }
    Ok(())
}
