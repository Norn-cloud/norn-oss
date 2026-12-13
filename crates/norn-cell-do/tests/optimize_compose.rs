use crate::hosted::request as http_request;
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::mcp::MCP_PATH;
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::server;
use serde_json::{Value, json};

const SCOPE: &str = "orgId=org_demo&environmentId=dev";
const ADMIN: Option<&str> = Some("Bearer fixture:admin@demo");

fn demo_cell() -> Result<(DevHost<NativeEngine>, FixturePrincipals), Box<dyn std::error::Error>> {
    crate::hosted::demo_host(DEMO_FIXTURES).map_err(Into::into)
}

fn post(
    host: &DevHost<NativeEngine>,
    p: &FixturePrincipals,
    path: &str,
    query: &str,
    auth: Option<&str>,
    body: &Value,
) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let raw = body.to_string();
    let resp = server::handle(host, p, &http_request("POST", path, query, auth, 0, &raw));
    Ok((resp.status, serde_json::from_str(&resp.body)?))
}

#[test]
fn http_and_mcp_optimize_route_solves_and_enforces_contracts() {
    crate::storage::check_property(|| -> Result<(), Box<dyn std::error::Error>> {
        let (h, p) = demo_cell()?;
        let milp: Value = serde_json::from_str(
            r#"{"kind":"milp","variables":[{"name":"x","kind":"binary","lower":0,"upper":1},{"name":"y","kind":"integer","lower":0,"upper":4}],"constraints":[{"name":"cap","sense":"le","rhs":5.0,"terms":{"x":2.0,"y":1.0}}],"stages":[{"tier":"operational_target","label":"primary","sense":"maximize","constant":0.0,"epsilonTolerance":0.0,"terms":{"x":4.0,"y":3.0}}],"decisionEconomics":{"decisionId":"stock.order","kind":"newsvendor_quantile","underageCost":9.0,"overageCost":1.0,"criticalFractile":0.9}}"#,
        )?;
        let solve = |query, auth, body: &Value| post(&h, &p, "/v1/optimize", query, auth, body);
        let (st, doc) = solve(SCOPE, ADMIN, &milp)?;
        assert_eq!(st, 200, "{doc}");
        assert_eq!(doc.get("status").and_then(Value::as_str), Some("optimal"));
        let digest = doc.get("receiptSha256").and_then(Value::as_str);
        assert_eq!(digest.map(str::len), Some(64));
        let fractile = doc.pointer("/economicsPolicy/criticalFractile");
        assert_eq!(fractile, Some(&json!(0.9)));
        let vars = milp.get("variables");
        let stage = milp.pointer("/stages/0");
        let loose = json!({"kind": "milp", "variables": vars, "stages": [stage], "config": {"integralityTolerance": 0.1}});
        let two_stages = json!({"kind": "milp", "variables": vars, "stages": [stage, stage]});
        let hard = json!({"kind": "lexicographic_milp", "variables": vars, "stages": [{"label": "limit", "tier": "safety_harm_floor", "epsilonTolerance": 0.1, "sense": "maximize", "terms": {"x": 1}}]});
        let partial = json!({"kind": "economics", "decisionId": "stock.order", "underageCost": 9, "overageCost": 1, "tier": "safety_harm_floor"});
        let unknown = json!({"kind": "lp", "unknownKey": 1});
        for rejected in [unknown, loose, two_stages, hard, partial] {
            let (status, refusal) = solve(SCOPE, ADMIN, &rejected)?;
            assert_eq!(status, 400, "{rejected}: {refusal}");
        }

        let risk = json!({"kind": "economics", "decisionId": "unsafe.default"});
        let (rst, rdoc) = solve(SCOPE, ADMIN, &risk)?;
        assert_eq!(rst, 422, "{rdoc}");
        assert_eq!(
            rdoc.get("code").and_then(Value::as_str),
            Some("optimize.economics.undeclared_asymmetric_risk")
        );
        assert_eq!(solve(SCOPE, None, &milp)?.0, 403);
        assert_eq!(
            solve("orgId=org_other&environmentId=dev", ADMIN, &milp)?.0,
            403
        );

        let mcp = json!({"jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": {"name": "norn_optimize", "arguments": milp}});
        let (mst, mdoc) = post(&h, &p, MCP_PATH, SCOPE, ADMIN, &mcp)?;
        assert_eq!(mst, 200, "{mdoc}");
        assert_eq!(mdoc.pointer("/result/structuredContent"), Some(&doc));
        Ok(())
    });
}

#[test]
fn http_compose_route_enforces_authz_validation_and_semantics() {
    crate::storage::check_property(|| -> Result<(), Box<dyn std::error::Error>> {
        let (h, p) = demo_cell()?;
        let (h_a, h_b) = ("aa".repeat(32), "bb".repeat(32));
        let payload: Value = serde_json::from_str(&format!(
            r#"{{"sql":"SELECT f.week, f.egp_minor - a.actual_minor AS delta FROM forecast f JOIN actuals a ON f.week = a.week","inputs":[{{"viewName":"forecast","snapshotSeq":10,"readReceiptSha256":"{h_a}","columns":[{{"name":"week","additivity":"non_additive","isKey":true}},{{"name":"egp_minor","currency":"EGP","additivity":"additive"}}],"rows":[{{"week":1,"egp_minor":500}}]}},{{"viewName":"actuals","snapshotSeq":10,"readReceiptSha256":"{h_b}","columns":[{{"name":"week","additivity":"non_additive","isKey":true}},{{"name":"actual_minor","currency":"EGP","additivity":"additive"}}],"rows":[{{"week":1,"actual_minor":350}}]}}]}}"#,
        ))?;
        let path = "/v1/questions:compose";
        assert_eq!(post(&h, &p, path, SCOPE, None, &payload)?.0, 403);
        let bad = json!({"sql": "SELECT 1", "inputs": [], "extra": true});
        assert_eq!(post(&h, &p, path, SCOPE, ADMIN, &bad)?.0, 400);
        let upper_digest =
            serde_json::from_str(&payload.to_string().replace(&h_a, &h_a.to_uppercase()))?;
        assert_eq!(post(&h, &p, path, SCOPE, ADMIN, &upper_digest)?.0, 400);

        let (st, doc) = post(&h, &p, path, SCOPE, ADMIN, &payload)?;
        if norn_api::compose_routes::COMPOSE_ENGINE_AVAILABLE {
            assert_eq!(st, 200, "{doc}");
            assert_eq!(doc.get("derivedSql").and_then(Value::as_bool), Some(true));
            assert_eq!(doc.get("rowCount").and_then(Value::as_u64), Some(1));
            let constrained = json!({"sql": payload.get("sql"), "inputs": payload.get("inputs"), "limits": {"maxMemoryBytes": 64}});
            assert_eq!(post(&h, &p, path, SCOPE, ADMIN, &constrained)?.0, 413);
            let mcp = json!({"jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": {"name": "norn_compose_questions", "arguments": payload}});
            let (status, reply) = post(&h, &p, MCP_PATH, SCOPE, ADMIN, &mcp)?;
            assert_eq!(status, 200, "{reply}");
            assert_eq!(reply.pointer("/result/structuredContent"), Some(&doc));
        } else {
            assert_eq!(st, 501, "{doc}");
            assert_eq!(
                doc.get("code").and_then(Value::as_str),
                Some("compose.engine.unavailable")
            );
        }
        Ok(())
    });
}
