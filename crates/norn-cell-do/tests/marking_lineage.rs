//! Privacy checks on a hosted cell fed through its `ERPNext` and Shopify mappings.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "route correspondence"
)]

use crate::hosted::request as http_request;
use crate::hosted::{
    NOW, PROD_SCOPE as QUERY, bearer, document, file_tenant, json_of, prod_scope as scope, root,
};
use std::path::Path;

use norn_api::provision::PROVISION_PATH;
use norn_cell::engine::NativeEngine;
use norn_cell_do::connect::Connect;
use norn_cell_do::principal::TokenPrincipals;
use norn_cell_do::server::Response;
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

fn user(role: &str) -> String {
    bearer("user", "org_a", role, &format!("user-{role}"), false)
}

fn read<T: serde::de::DeserializeOwned>(path: &str) -> T {
    serde_json::from_str(&std::fs::read_to_string(root().join(path)).expect(path)).expect(path)
}

fn privacy_set() -> Vec<Value> {
    let mut set: Vec<Value> = read("fixtures/demo/explorer/three-systems.definitions.json");
    set.retain(|artifact| {
        let id = artifact["artifactId"].as_str().unwrap();
        id != "canon.Party.entity" && !norn_api::kernel_set::is_reserved(id)
    });
    set.extend([
        read("registry/privacy/overlays/canon.Party.entity.json"),
        read("registry/privacy/artifacts/privacy.markings.entity.json"),
        read("registry/privacy/artifacts/privacy.reveal.policy.json"),
    ]);
    set
}

struct Cell {
    tenant: Tenant<NativeEngine>,
    tokens: TokenPrincipals,
}

impl Cell {
    fn call(&mut self, method: &str, path: &str, auth: &str, body: &str) -> Response {
        self.tenant.handle(
            &self.tokens,
            &http_request(method, path, QUERY, Some(auth), NOW, body),
        )
    }
}

fn loaded(path: &Path) -> Cell {
    let (tenant, tokens) = file_tenant(path, &scope(), Some(&[7; 32])).unwrap();
    let mut cell = Cell { tenant, tokens };
    let body = crate::hosted::submission(&privacy_set()).unwrap();
    let provisioned = cell.call("POST", PROVISION_PATH, &user("owner"), &body.to_string());
    assert_eq!(provisioned.status, 200, "{}", provisioned.body);
    let mut connect = Connect::new(&scope(), "[]", "{}").unwrap();
    let admin = user("admin");
    let host = cell.tenant.serving_host();
    for system in ["erpnext", "shopify"] {
        let export: Value = read(&format!("registry/packs/{system}/synthetic.json"));
        let body =
            json!({ "profile": export["profile"], "snapshot": export["snapshot"] }).to_string();
        let request = http_request(
            "POST",
            "/v1/observations:load",
            QUERY,
            Some(&admin),
            NOW,
            &body,
        );
        let routed = connect
            .route(host, &cell.tokens, &request, NOW * 1000)
            .expect("a connect route");
        let (status, landed) = document(&routed.response);
        assert_eq!(status, 200, "{system}: {landed}");
        assert_eq!(landed["landed"], landed["rows"], "{system}: {landed}");
    }
    cell
}

#[test]
fn record_investigation_uses_each_disclosed_route() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("mcp.sqlite"));
    let actor = user("member");
    let path = "/v1/objects/canon.Party/demo%2Fparty%2Fcustomer";
    let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{
        "name":"norn_get_object", "arguments":{"type":"canon.Party", "id":"demo/party/customer",
        "include":["links","findings","lineage"]}
    }});
    let response = cell.call("POST", "/v1/mcp", &actor, &request.to_string());
    let mut record = json_of(&response)["result"]["structuredContent"].clone();
    for section in ["links", "findings", "lineage"] {
        let direct = cell.call("GET", &format!("{path}/{section}"), &actor, "");
        assert_eq!(
            record.as_object_mut().unwrap().remove(section),
            Some(json_of(&direct))
        );
    }
    let direct = cell.call("GET", path, &actor, "");
    assert_eq!(direct.status, 200);
    assert_eq!(record, json_of(&direct));
    assert!(record["masked"]["display_name"].is_object(), "{record}");
    let outsider = bearer("user", "other_org", "owner", "outsider", false);
    let denied = cell.call("POST", "/v1/mcp", &outsider, &request.to_string());
    assert_eq!(denied.status, 403);
    assert!(!denied.body.contains("demo/party/customer"));
}

/// PRIVACY-1 on the engine: a type none of whose live rows carries a label
/// profiles on `DuckDB`, exactly as natively; a type with a marked property
/// keeps the native profile over projected values.
#[cfg(feature = "duckdb")]
#[test]
fn an_unlabeled_type_profiles_on_the_engine_and_a_marked_one_natively() {
    use norn_cell::analytics::engine::{Engine, Settings};
    use norn_cell_do::olap::InProcess;
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("a.sqlite"));
    let transport = InProcess(
        Engine::new(Settings {
            root: directory.path().join("olap"),
            memory_limit: "256MB".into(),
            threads: 1,
        })
        .unwrap(),
    );
    let without = |document: &Value| {
        let mut document = document.clone();
        let object = document.as_object_mut().unwrap();
        object.remove("engine");
        object.remove("scanLimit");
        document
    };
    let member = user("member");
    for (object_type, engine) in [("canon.Holding", "duckdb"), ("canon.Party", "cell")] {
        let path = format!("/v1/objects/{object_type}:profile");
        let (status, native) = document(&cell.call("GET", &path, &member, ""));
        assert_eq!(status, 200, "{native}");
        let request = http_request("GET", &path, QUERY, Some(&member), NOW, "");
        let host = cell.tenant.serving_host().expect("serving");
        let answered =
            norn_cell_do::server::analytics(host, &cell.tokens, &transport, None, &request)
                .expect("an engine route");
        let (status, answered) = document(&answered);
        assert_eq!(status, 200, "{answered}");
        assert_eq!(answered["engine"], engine, "{object_type}: {answered}");
        assert_eq!(without(&answered), without(&native), "{object_type}");
    }
}

/// A failed reveal-policy compile discards the previous revision's grants.
#[test]
fn a_reveal_policy_that_does_not_compile_revokes_the_previous_grants() {
    use norn_api::cell_definitions::APPLY_PATH;
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("a.sqlite"));
    let admin = user("admin");
    let reveal = |cell: &mut Cell, actor: &str, key: &str| {
        cell.call(
            "POST",
            "/v1/objects/canon.Party/demo%2Fparty%2Fcustomer/reveal",
            actor,
            &json!({ "property": "display_name", "purpose": "support case",
                     "idempotencyKey": key })
            .to_string(),
        )
    };

    let revealed = reveal(&mut cell, &admin, "v1");
    assert_eq!(revealed.status, 200, "{}", revealed.body);
    let denied = reveal(&mut cell, &user("member"), "member");
    assert_eq!(denied.status, 403, "{}", denied.body);

    let read = cell.call("GET", "/v1/definitions", &admin, "");
    assert_eq!(read.status, 200, "{}", read.body);
    let version = json_of(&read)["version"].as_u64().unwrap();
    let mut artifacts = privacy_set();
    let policy = artifacts
        .iter_mut()
        .find(|artifact| artifact["artifactId"] == "privacy.reveal.policy")
        .unwrap();
    policy["payload"]["rules"][0]["allOf"][1] = json!({ "marking": { "anyOf": [] } });
    policy["version"] = json!("0.2.0");
    let body = json!({ "artifacts": artifacts, "expectedVersion": version }).to_string();
    let applied = cell.call("POST", APPLY_PATH, &user("owner"), &body);
    assert_eq!(applied.status, 200, "{}", applied.body);

    for key in ["v2", "v2-retry"] {
        let refused = reveal(&mut cell, &admin, key);
        assert_eq!(refused.status, 403, "{key}: {}", refused.body);
        assert_eq!(json_of(&refused)["code"], json_of(&denied)["code"], "{key}");
    }
}

#[test]
fn a_transform_read_follows_its_inputs_and_keeps_markings() {
    use norn_api::cell_definitions::APPLY_PATH;
    let directory = tempfile::tempdir().unwrap();
    let mut cell = loaded(&directory.path().join("t.sqlite"));
    let owner = user("owner");
    let sql = r#"SELECT r.id AS id, r.role AS role, p.display_name AS name FROM "canon.PartyRole" r LEFT JOIN "canon.Party" p ON r.agent = p.id"#;
    let body = json!({"id": "ops.party_roles", "title": "Roles", "version": "0.1.0", "sql": sql});
    let compiled = json_of(&cell.call("POST", "/v1/transforms:compile", &owner, &body.to_string()));
    assert_eq!(compiled["admitted"], true, "{compiled}");
    let policy = json!({"artifactId": "ops.roles.access.policy", "dependencies": [], "irVersion": "0.1",
        "kind": "policy", "lifecycle": "active", "name": "role access", "namespace": "ops",
        "payload": {"accessVersion": "0.1", "policyId": "ops.roles.access", "rules": [{"ruleId": "owners",
            "actions": ["norn.read"], "resourceType": "canon.PartyRole", "allOf": [{"role": {"anyOf": ["owner"]}}],
            "scope": {"dimensions": ["org", "environment"]}}]},
        "provenance": {"source": "authoring_sdk"}, "scope": {}, "version": "0.1.0"});
    let version = json_of(&cell.call("GET", "/v1/definitions", &owner, ""))["version"].clone();
    let mut artifacts = privacy_set();
    artifacts.extend([compiled["artifact"].clone(), policy]);
    let applied = json!({"artifacts": artifacts, "expectedVersion": version}).to_string();
    let applied = cell.call("POST", APPLY_PATH, &owner, &applied);
    assert_eq!(applied.status, 200, "{}", applied.body);
    let outsider = bearer("user", "other_org", "owner", "outsider", false);
    for (who, auth, leaf, status) in [
        ("owner", &owner, "rows", 200),
        ("owner", &owner, "plan", 200),
        ("member", &user("member"), "rows", 403),
        ("member", &user("member"), "plan", 403),
        ("outsider", &outsider, "rows", 403),
    ] {
        let read = cell.call(
            "GET",
            &format!("/v1/transforms/ops.party_roles/{leaf}"),
            auth,
            "",
        );
        assert_eq!(read.status, status, "{who} {leaf}: {}", read.body);
        if status == 200 && leaf == "rows" {
            assert!(
                !json_of(&read)["rows"].as_array().unwrap().is_empty(),
                "{}",
                read.body
            );
            assert!(
                !["Owner", "Custodian", "Customer"]
                    .iter()
                    .any(|n| read.body.contains(&format!("\"{n}\""))),
                "{}",
                read.body
            );
        }
    }
}
