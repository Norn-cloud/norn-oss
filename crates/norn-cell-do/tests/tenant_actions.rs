//! HOST-ACTION-2: on a provisioned tenant cell, `POST
//! /v1/actions/{actionId}` is decided by the scope's own policy through the
//! kernel PDP, for the principal a verified host token names.
//!
//! - A policy that grants only `admin` admits an admin, and refuses member,
//!   viewer, owner, a service principal and another organization's admin.
//! - A service principal holds only the roles the declared table lets a
//!   service hold (`member`, `viewer`); a policy naming `member` admits it.
//! - An action without an `access` ref is uncallable; a policy cannot grant an
//!   action another policy governs; a pin to another policy version refuses.
//! - Every refusal is the one opaque action denial, the same bytes as for an
//!   action that does not exist, and commits nothing.
//!
//! These are refusal-path and isolation pins on a new authority: each
//! names one decision of the server's permission system.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "action correspondence"
)]

use crate::hosted::request as http_request;
use crate::hosted::{NOW, PROD_SCOPE as QUERY, bearer, file_tenant, prod_scope as scope};
use std::path::Path;

use norn_api::cell_definitions::APPLY_PATH;
use norn_api::provision::PROVISION_PATH;
use norn_cell::engine::NativeEngine;
use norn_cell::{
    CellError, CommitBatch, FactWriteRow, HostStore, MAIN_WORLD, ScrubStatus, StoreOptions,
};
use norn_cell_do::actions::ActionPolicy;
use norn_cell_do::base;
use norn_cell_do::principal::TokenPrincipals;
use norn_cell_do::server::Response;
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

const MELT_ACTION: &str = "constitution.melt.convert";
const MELT: &str = "constitution.Melt";
const POLICY: &str = "constitution.melt.access.policy";
const HANDLE_KEY: [u8; 32] = [7; 32];

fn token(kind: &str, org: &str, role: &str) -> String {
    bearer(kind, org, role, &format!("{kind}-{role}-of-{org}"), false)
}

pub(super) fn user(role: &str) -> String {
    token("user", "org_a", role)
}

/// The melt artifacts, re-scoped to the tenant, with the action's `access`
/// set by `access` (or removed).
pub(super) fn melt(access: Option<&Value>) -> Vec<Value> {
    let fixture: Value = serde_json::from_str(include_str!(
        "../../norn-cell/tests/fixtures/constitution.json"
    ))
    .unwrap();
    fixture["withLoss"]
        .as_array()
        .unwrap()
        .iter()
        .cloned()
        .map(|mut artifact| {
            artifact["scope"] = json!({ "orgId": "org_a", "environmentId": "prod" });
            if artifact["kind"] == "action" {
                let payload = artifact["payload"].as_object_mut().unwrap();
                payload.remove("access");
                if let Some(access) = access {
                    payload.insert("access".into(), access.clone());
                }
            }
            artifact
        })
        .collect()
}

/// A policy artifact `id` whose one rule lets `roles` call `actions` on melts.
fn policy(id: &str, actions: &[&str], roles: &[&str]) -> Value {
    let policy_id = id.trim_end_matches(".policy");
    json!({
        "artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": "policy",
        "lifecycle": "active", "name": "Melt access", "namespace": "constitution",
        "payload": { "accessVersion": "0.1", "policyId": policy_id, "rules": [{
            "ruleId": "callers", "actions": actions, "resourceType": MELT,
            "scope": { "dimensions": ["org", "environment"] },
            "allOf": [{ "role": { "anyOf": roles } }] }, {
            "ruleId": "read_melts", "actions": ["norn.read"], "resourceType": MELT,
            "scope": { "dimensions": ["org", "environment"] },
            "allOf": [{ "role": { "anyOf": ["admin", "owner", "member"] } }] }] },
        "provenance": { "source": "authoring_sdk", "sourcePath": "tests/tenant_actions.rs" },
        "scope": { "orgId": "org_a", "environmentId": "prod" },
        "version": "1.0.0"
    })
}

pub(super) fn access() -> Value {
    json!({ "artifactId": POLICY, "version": "1.0.0" })
}

pub(super) struct Cell {
    pub(super) tenant: Tenant<NativeEngine>,
    tokens: TokenPrincipals,
}

impl Cell {
    pub(super) fn call(
        &mut self,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: &str,
    ) -> Response {
        self.tenant.handle(
            &self.tokens,
            &http_request(method, path, QUERY, auth, NOW, body),
        )
    }

    fn melt(&mut self, action: &str, auth: Option<&str>, id: &str) -> Response {
        let body = format!(
            r#"{{"input":{{"id":"{id}","input_fine_g":"100","output_fine_g":"98"}},"idempotencyKey":"{id}"}}"#
        );
        self.call("POST", &format!("/v1/actions/{action}"), auth, &body)
    }

    fn melts(&mut self) -> Value {
        let page = self.call(
            "GET",
            &format!("/v1/objects/{MELT}"),
            Some(&user("admin")),
            "",
        );
        assert_eq!(page.status, 200, "{}", page.body);
        serde_json::from_str(&page.body).unwrap()
    }
}

/// The tenant cell stored at `path`, opened as the host opens it.
fn opened(path: &Path) -> Cell {
    let (tenant, tokens) = file_tenant(path, &scope(), Some(&HANDLE_KEY)).unwrap();
    Cell { tenant, tokens }
}

/// The owner's provisioning of the cell at `path` with `artifacts`, and
/// what it answered.
fn provision(path: &Path, artifacts: &[Value]) -> (Cell, Response) {
    let mut cell = opened(path);
    let body = crate::hosted::submission(artifacts).unwrap().to_string();
    let response = cell.call("POST", PROVISION_PATH, Some(&user("owner")), &body);
    (cell, response)
}

/// A tenant cell at `path` provisioned by its owner with `artifacts`.
pub(super) fn provisioned(path: &Path, artifacts: &[Value]) -> Cell {
    let (cell, response) = provision(path, artifacts);
    assert_eq!(response.status, 200, "{}", response.body);
    cell
}

fn with_policy(roles: &[&str]) -> Vec<Value> {
    let mut artifacts = melt(Some(&access()));
    artifacts.push(policy(POLICY, &[MELT_ACTION], roles));
    artifacts
}

/// What a call to an action that does not exist answers: the one denial.
fn denial(cell: &mut Cell) -> Response {
    let response = cell.melt("constitution.no_such_action", Some(&user("admin")), "x");
    assert_eq!(response.status, 403);
    response
}

/// An action is callable only through the policy its own `access` ref names.
#[test]
#[rustfmt::skip]
fn an_action_is_callable_only_through_its_own_policy() {
    let dir = tempfile::tempdir().unwrap();
    let other = "constitution.other.access.policy";
    let cases = [
        ("no access ref", [melt(None), vec![policy(POLICY, &[MELT_ACTION], &["admin"])]].concat()),
        ("another policy grants it", [melt(Some(&access())), vec![policy(POLICY, &[MELT_ACTION], &["owner"]), policy(other, &[MELT_ACTION], &["admin"])]].concat()),
        ("pinned to another version", [melt(Some(&json!({ "artifactId": POLICY, "version": "9.9.9" }))), vec![policy(POLICY, &[MELT_ACTION], &["admin"])]].concat()),
    ];
    for (i, (case, artifacts)) in cases.iter().enumerate() {
        let mut cell = provisioned(&dir.path().join(format!("{i}.sqlite")), artifacts);
        let denied = denial(&mut cell);
        assert_eq!(cell.melt(MELT_ACTION, Some(&user("admin")), "m"), denied, "{case}");
        assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(0), "{case}");
    }
}

/// A referenced policy that does not compile yields an error, never a
/// policy: the host then serves no action.
#[test]
#[rustfmt::skip]
fn a_policy_that_does_not_compile_yields_none() {
    let mut artifacts = melt(Some(&access()));
    let mut broken = policy(POLICY, &[MELT_ACTION], &["admin"]);
    broken["payload"]["rules"][0]["resourceType"] = json!("constitution.NoSuchType");
    artifacts.push(broken);
    let mut all: Vec<norn_ir::ArtifactEnvelope> = base::SOURCES.iter().map(|t| serde_json::from_str(t).unwrap()).collect();
    all.extend(serde_json::from_value::<Vec<norn_ir::ArtifactEnvelope>>(Value::Array(artifacts)).unwrap());
    let model = norn_api::kernel_set::kernel_model(&all).unwrap();
    assert!(ActionPolicy::compile(&model, &all, &scope()).is_err());
    let unref: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(Value::Array(melt(None))).unwrap();
    assert!(ActionPolicy::compile(&model, &unref, &scope()).unwrap().is_none());
}

/// The kernel's call records (who called what, with which input and
/// idempotency key) are read by admins and owners only.
#[test]
#[rustfmt::skip]
fn kernel_call_records_are_read_by_admins_and_owners_only() {
    let dir = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&dir.path().join("a.sqlite"), &with_policy(&["member"]));
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("member")), "m1").status, 200);
    let calls = format!("/v1/objects/{}", norn_kernel::ACTION_CALL_TYPE);
    for (role, allow) in [("member", false), ("viewer", false), ("admin", true), ("owner", true)] {
        let r = cell.call("GET", &calls, Some(&user(role)), "");
        if allow {
            assert_eq!(r.status, 200, "{role}: {}", r.body);
            assert_eq!(serde_json::from_str::<Value>(&r.body).unwrap()["records"].as_array().map(Vec::len), Some(1), "{role}");
        } else {
            assert_ne!(r.status, 200, "{role}: {}", r.body);
            assert!(!r.body.contains("m1"), "{role}");
        }
    }
}

/// A `rel` or `context` condition that fails policy compilation refuses
/// admission atomically on both provisioning and live definition apply rather
/// than committing and silently degrading to zero actions.
#[test]
#[rustfmt::skip]
fn relationship_and_context_conditions_never_permit() {
    let directory = tempfile::tempdir().unwrap();
    let cases = [
        ("rel", json!({ "rel": { "from": "resource", "role": "owner" } }), "'constitution.Melt.owner' is not a projected ontology link"),
        ("context", json!({ "context": { "name": "channel", "op": "eq", "value": "web" } }), "policy is impossible"),
    ];
    for (case, condition, why) in cases {
        let mut artifacts = melt(Some(&access()));
        let mut gated = policy(POLICY, &[MELT_ACTION], &["admin"]);
        gated["payload"]["rules"][0]["allOf"].as_array_mut().unwrap().push(condition);
        artifacts.push(gated);
        let (cell, prov) = provision(&directory.path().join(format!("{case}.sqlite")), &artifacts);
        assert_eq!((prov.status, cell.tenant.is_provisioned()), (422, false), "{case}: {}", prov.body);
        assert!(prov.body.contains(why), "{case}: {}", prov.body);
        let mut live = provisioned(&directory.path().join(format!("{case}-live.sqlite")), &with_policy(&["admin"]));
        let ver = serde_json::from_str::<Value>(&live.call("GET", "/v1/definitions", Some(&user("admin")), "").body).unwrap()["version"].as_u64().unwrap();
        let body = json!({ "artifacts": artifacts, "expectedVersion": ver }).to_string();
        let applied = live.call("POST", APPLY_PATH, Some(&user("owner")), &body);
        assert_eq!((applied.status, live.tenant.action_policy_error()), (422, None), "{case}: {}", applied.body);
        assert!(applied.body.contains(why), "{case}: {}", applied.body);
        assert_eq!(live.melt(MELT_ACTION, Some(&user("admin")), "ok").status, 200, "{case}");
    }
}

/// Table-driven proof that `HostStore::enforce_invariant` and
/// `norn_kernel::norn_invariant!` enforce invariants without panicking, fence
/// only the violating cell (blocking subsequent commits and reopens), and leave
/// sibling cells unaffected.
#[test]
#[rustfmt::skip]
fn cell_store_enforce_invariant_fences_cell_and_refuses_subsequent_writes() {
    use norn_kernel::{CellCommit, CellHost, CommitError};
    let dir = tempfile::tempdir().unwrap();
    let all: Vec<norn_ir::ArtifactEnvelope> = base::SOURCES.iter().map(|t| serde_json::from_str(t).unwrap()).collect();
    let model = norn_api::kernel_set::kernel_model(&all).unwrap();
    let check_kernel = |cond: bool| -> Result<(), norn_kernel::InvariantViolation> { norn_kernel::norn_invariant!(cond, "KERN-INV-1", "cond={cond}"); Ok(()) };
    for (label, cond, id, detail) in [("ok", true, "CELL-INV-OK", "healthy"), ("violated", false, "CELL-INV-FAIL", "broken head")] {
        assert_eq!(check_kernel(cond).is_ok(), cond, "{label}");
        let path = dir.path().join(format!("{label}.sqlite"));
        let store = HostStore::open(&path, model.clone(), StoreOptions::default()).unwrap();
        let mut cell = crate::governed::Governed::new(store, scope().key(), |c| c.payload.clone()).unwrap();
        let res = cell.owner().enforce_invariant(cond, id, detail);
        if cond {
            assert!(res.is_ok(), "{label}: {res:?}");
            assert_eq!(cell.owner().scrub_status(), ScrubStatus::Idle, "{label}");
            assert!(cell.commit(CellCommit::empty()).is_ok(), "{label}");
        } else {
            assert!(matches!(res, Err(CellError::InvariantViolation { id: got, detail: ref d }) if got == id && d == detail), "{label}: {res:?}");
            assert!(matches!(cell.owner().scrub_status(), ScrubStatus::Fenced { ref finding } if finding.contains(id)), "{label}");
            assert!(matches!(cell.commit(CellCommit::empty()), Err(CommitError::Host(CellError::Fenced(_)))), "{label}");
            drop(cell);
            assert!(matches!(HostStore::open(&path, model.clone(), StoreOptions::default()), Err(CellError::Fenced(_))), "{label}");
            let sib = HostStore::open(&dir.path().join("sibling.sqlite"), model.clone(), StoreOptions::default()).unwrap();
            let mut sib_cell = crate::governed::Governed::new(sib, scope().key(), |c| c.payload.clone()).unwrap();
            assert!(sib_cell.commit(CellCommit::empty()).is_ok(), "sibling unaffected");
        }
    }
}

/// A call the policy grants still reads only what its caller may read: an
/// action whose precondition slice reads an existing melt is refused to a
/// viewer (the policy grants the call, but a viewer holds no Values grant on
/// `constitution.Melt`) with the one opaque denial, and nothing commits; the
/// same grant commits for a member, who holds Values.
#[test]
fn a_call_reads_its_slice_only_with_the_callers_read_grant() {
    const RECHECK: &str = "constitution.melt.recheck";
    let directory = tempfile::tempdir().unwrap();
    let mut artifacts = melt(Some(&access()));
    for artifact in &mut artifacts {
        if artifact["artifactId"] == "constitution.Melt.entity" {
            artifact["payload"]["objectType"]["properties"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "id": "of", "type": { "kind": "text" }, "default": "" }));
        }
    }
    let mut recheck = artifacts
        .iter()
        .find(|artifact| artifact["kind"] == "action")
        .cloned()
        .unwrap();
    recheck["artifactId"] = json!(format!("{RECHECK}.action"));
    let payload = &mut recheck["payload"];
    payload["actionId"] = json!(RECHECK);
    payload["sliceReadPolicy"] = json!("explicit_grant");
    payload["inputSchema"]["properties"]["of"] = json!({ "type": "string" });
    payload["inputSchema"]["required"]
        .as_array_mut()
        .unwrap()
        .push(json!("of"));
    payload["slice"] = json!([{ "name": "earlier", "objectType": MELT,
        "key": { "property": { "from": "input", "property": "of" } } }]);
    artifacts.push(recheck);
    let mut rules = policy(POLICY, &[MELT_ACTION], &["admin"]);
    let mut readers = rules["payload"]["rules"][0].clone();
    readers["ruleId"] = json!("readers");
    readers["actions"] = json!([RECHECK]);
    readers["allOf"] = json!([{ "role": { "anyOf": ["viewer", "member"] } }]);
    rules["payload"]["rules"]
        .as_array_mut()
        .unwrap()
        .push(readers);
    artifacts.push(rules);
    let (mut cell, provisioned) = provision(&directory.path().join("a.sqlite"), &artifacts);
    assert_eq!(provisioned.status, 200, "{}", provisioned.body);
    assert_eq!(cell.tenant.action_policy_error(), None);
    assert_eq!(
        cell.melt(MELT_ACTION, Some(&user("admin")), "earlier")
            .status,
        200
    );
    let recheck = |cell: &mut Cell, role: &str, id: &str| {
        let body = format!(
            r#"{{"input":{{"id":"{id}","of":"earlier","input_fine_g":"100","output_fine_g":"98"}},"idempotencyKey":"{id}"}}"#
        );
        cell.call(
            "POST",
            &format!("/v1/actions/{RECHECK}"),
            Some(&user(role)),
            &body,
        )
    };
    let denied = denial(&mut cell);
    assert_eq!(recheck(&mut cell, "viewer", "v"), denied);
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(1));
    let member = recheck(&mut cell, "member", "m");
    assert_eq!(member.status, 200, "{}", member.body);
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(2));
}

/// A dashboard tile's question, as Studio saves one: any `QuestionIR`.
fn tile_question() -> Value {
    let mut question: Value = serde_json::from_str(include_str!(
        "../../../fixtures/ir/metrics/sales-by-store-day.question.json"
    ))
    .unwrap();
    question["objectSet"] = json!(MELT);
    question
}

/// ACTION-RESOURCE-1: a `resource` condition decides on the target's values.
/// The policy compiles against the projected schema, and the PDP sees the
/// values the kernel supplies for the call (the proposed melt for a create):
/// the admin the rule names may melt `m` and nothing else, a member may not
/// melt it at all, and nothing commits that the rule does not grant.
#[test]
#[rustfmt::skip]
fn a_resource_condition_decides_on_the_target_values() {
    let directory = tempfile::tempdir().unwrap();
    let mut artifacts = melt(Some(&access()));
    let mut gated = policy(POLICY, &[MELT_ACTION], &["admin"]);
    gated["payload"]["rules"][0]["allOf"].as_array_mut().unwrap().push(json!({"resource": {"name": "id", "op": "eq", "value": "m"}}));
    artifacts.push(gated);
    let (mut cell, provisioned) = provision(&directory.path().join("a.sqlite"), &artifacts);
    assert_eq!((provisioned.status, cell.tenant.action_policy_error()), (200, None), "{}", provisioned.body);
    let denied = denial(&mut cell);
    assert_eq!((cell.melt(MELT_ACTION, Some(&user("admin")), "x"), cell.melt(MELT_ACTION, Some(&user("member")), "m"), cell.melts()["records"].as_array().map(Vec::len)), (denied.clone(), denied, Some(0)));
    let granted = cell.melt(MELT_ACTION, Some(&user("admin")), "m");
    assert_eq!((granted.status, cell.melts()["records"].as_array().map(Vec::len)), (200, Some(1)), "{}", granted.body);
}

/// ACTION-RESOURCE-1: custom `principalAttribute` rules admit only callers
/// carrying a matching verified JWT `norn.attributes` claim; missing or
/// mismatched claims fail closed, and reserved host attributes refuse to compile.
#[test]
fn an_unverified_principal_attribute_never_permits() {
    let directory = tempfile::tempdir().unwrap();
    let mut artifacts = melt(Some(&access()));
    let mut gated = policy(POLICY, &[MELT_ACTION], &["admin"]);
    gated["payload"]["rules"][0]["allOf"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "resource": { "name": "id", "op": "eq", "value": { "principalAttribute": "team" } } }));
    artifacts.push(gated);
    let (mut cell, provisioned) = provision(&directory.path().join("a.sqlite"), &artifacts);
    assert_eq!(provisioned.status, 200, "{}", provisioned.body);
    let denied = denial(&mut cell);
    let with_team = |team: &str| {
        crate::hosted::bearer_with_attributes(
            "user",
            "org_a",
            "admin",
            "user-admin-of-org_a",
            false,
            Some(json!({ "team": team })),
        )
    };
    for (label, auth, expected_ok) in [
        ("missing claim", user("admin"), false),
        ("mismatched claim", with_team("other"), false),
        ("matching claim", with_team("m"), true),
    ] {
        let reply = cell.melt(MELT_ACTION, Some(&auth), "m");
        if expected_ok {
            assert_eq!(reply.status, 200, "{label}: {}", reply.body);
        } else {
            assert_eq!(reply, denied, "{label}");
        }
    }

    let mut bad_artifacts = melt(Some(&access()));
    let mut bad_gated = policy(POLICY, &[MELT_ACTION], &["admin"]);
    bad_gated["payload"]["rules"][0]["allOf"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "resource": { "name": "id", "op": "eq", "value": { "principalAttribute": "org" } } }));
    bad_artifacts.push(bad_gated);
    let (bad_cell, refused) = provision(&directory.path().join("b.sqlite"), &bad_artifacts);
    assert_eq!(
        (refused.status, bad_cell.tenant.is_provisioned()),
        (422, false),
        "{}",
        refused.body
    );
    assert!(
        refused.body.contains(r#"principal attribute \"org\""#),
        "{}",
        refused.body
    );
}

/// A tenant concept that derives metrics: additive amounts at a timestamp.
#[rustfmt::skip]
fn sale() -> Value {
    json!({"irVersion": "0.1", "artifactId": "shop.Sale.entity", "kind": "entity", "namespace": "shop", "name": "Sale", "version": "0.1.0", "lifecycle": "active",
        "scope": {"orgId": "org_a", "environmentId": "prod"}, "dependencies": [], "provenance": {"source": "system", "sourcePath": "tests/tenant_actions.rs"},
        "payload": {"entityVersion": "2.0", "objectType": {"name": "shop.Sale", "properties": [
            {"id": "amount", "type": {"kind": "decimal", "scale": 2, "additivity": {"kind": "additive"}}},
            {"id": "occurred_at", "type": {"kind": "timestamp", "timezone": "utc"}}]}}})
}

/// A question over `metric` on `shop.Sale`, by week, as Studio saves one.
#[rustfmt::skip]
fn sale_question(metric: &str) -> Value {
    let mut question = tile_question();
    let fields = question.as_object_mut().unwrap();
    fields.remove("compare"); fields.remove("filter");
    for (k, v) in [("name", json!("studio.tile.sales")), ("objectSet", json!("shop.Sale")), ("aggregate", json!([{"metric": metric}])),
        ("groupBy", json!([{"path": {"property": "occurred_at"}, "grain": "week"}])),
        ("window", json!({"start": "2026-01-05T00:00:00Z", "end": "2026-12-28T00:00:00Z"})),
        ("freshness", json!({"kind": "live", "maxAgeMs": 5000}))] { fields.insert(k.into(), v); }
    question
}

#[rustfmt::skip]
fn tile(question: &Value) -> Value {
    json!({"kind": "dashboard", "id": "studio.dashboard.sales", "payload": {"title": "Sales", "tiles": [{"id": "t1", "title": "Sales", "question": question, "view": {"kind": "chart", "chart": "line"}, "layout": {"x": 0, "y": 0, "w": 6, "h": 4}}]}})
}

/// A caller nobody verified cannot tell a vacant scope from a provisioned
/// tenant that derives metrics and answers questions on the analytics engine
/// (the alpha's case: a live question runtime): every route answers the same
/// status and bytes (on the merged tree).
#[test]
#[rustfmt::skip]
fn outsiders_cannot_tell_a_vacant_scope_from_a_tenant_with_live_questions() {
    let directory = tempfile::tempdir().unwrap();
    let (mut served, mut vacant) = (provisioned(&directory.path().join("served.sqlite"), &[sale()]), opened(&directory.path().join("vacant.sqlite")));
    let issuer = || norn_api::olap_credential::Issuer::parse(&format!("k1:{}", "A".repeat(43))).unwrap();
    served.tenant.enable_analytics(issuer(), norn_cell::analytics::AnalyticalEngineId::DuckDb);
    vacant.tenant.enable_analytics(issuer(), norn_cell::analytics::AnalyticalEngineId::DuckDb);
    assert!(served.tenant.is_provisioned() && !vacant.tenant.is_provisioned());
    let question = json!({"question": sale_question("shop.amount")}).to_string();
    let install_body = tile(&sale_question("shop.amount")).to_string();
    let outsiders: [Option<String>; 5] = [None, Some(token("user", "org_b", "owner")), Some(token("service", "org_b", "member")), Some("Bearer nonsense".to_owned()), Some("Basic b3duZXI6b3duZXI=".to_owned())];
    let routes = [("GET", "/v1/questions:metrics", ""), ("POST", "/v1/questions:evaluate", question.as_str()), ("POST", "/v1/questions:trace", question.as_str()),
        ("GET", "/v1/questions/q/answer", ""), ("GET", "/v1/questions/q/trace", ""), ("GET", "/v1/objects/shop.Sale", ""), ("GET", "/v1/objects/shop.Sale:profile", ""),
        ("POST", "/v1/definitions:install", install_body.as_str()), ("POST", "/v1/definitions:admit", "{}"), ("GET", "/v1/definitions", ""),
        ("POST", "/v1/actions/shop.anything", "{}"), ("GET", "/v1/access", "")];
    let mut compared = 0;
    for query in [QUERY, "", "orgId=org_z&environmentId=prod", "orgId=org_a&environmentId=prod&unknown=1"] {
        for (method, path, body) in routes {
            for outsider in &outsiders {
                let req = |cell: &mut Cell| cell.tenant.handle(&cell.tokens, &http_request(method, path, query, outsider.as_deref(), NOW, body));
                let (at_served, at_vacant) = (req(&mut served), req(&mut vacant));
                assert_eq!(at_served, at_vacant, "{method} {path}?{query} as {outsider:?}");
                assert_ne!(at_served.status, 200, "{method} {path}?{query} as {outsider:?}");
                compared += 1;
            }
        }
    }
    assert!(compared >= 200, "{compared}");
}

/// A member (Population and Values, no Sources) reads a record's history:
/// its versions and their values, never their source lineage, and no writer
/// from a call record the member may not read. An admin is told the action
/// and its verified actor. Neither is sent the call's effective input, which
/// the kernel stores as a plain value whatever it carries.
#[test]
#[rustfmt::skip]
fn a_member_reads_a_records_history_without_its_sources_or_the_calls_input() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &with_policy(&["admin"]));
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("admin")), "h1").status, 200);
    let history = format!("/v1/objects/{MELT}/h1/history");
    let read = |cell: &mut Cell, role: &str| { let r = cell.call("GET", &history, Some(&user(role)), ""); assert_eq!(r.status, 200, "{role}: {}", r.body); serde_json::from_str::<Value>(&r.body).unwrap() };
    let member = read(&mut cell, "member");
    let versions = member["versions"].as_array().unwrap();
    assert_eq!((versions.len(), &versions[0]["values"]["id"], &versions[0]["writer"]), (1, &json!("h1"), &json!({"kind": "other"})), "{member}");
    let admin = read(&mut cell, "admin");
    let writer = &admin["versions"][0]["writer"];
    assert_eq!((&writer["kind"], &writer["actionId"], writer["actor"].is_string(), &writer["input"]), (&json!("action"), &json!(MELT_ACTION), true, &json!({})), "{admin}");
    let mut fields: Vec<&str> = writer.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(fields, ["actionId", "actor", "input", "kind"], "{admin}");
    assert_ne!(cell.call("GET", &format!("/v1/objects/{MELT}/h1/lineage"), Some(&user("member")), "").status, 200);
}

#[rustfmt::skip]
fn v2_pack() -> Vec<Value> {
    let mut docs: Vec<Value> = serde_json::from_str(include_str!("../../norn-api/tests/fixtures/action_timer.json")).unwrap();
    for doc in &mut docs {
        doc["scope"] = json!({"orgId": "org_a", "environmentId": "prod"});
        doc["lifecycle"] = json!("active");
        let role = match doc["artifactId"].as_str() { Some("till.desk.policy") => Some("admin"), Some("till.clock.policy") => Some(norn_api::timers::TIMER_ROLE), Some(_) | None => None };
        if let Some(role) = role {
            doc["payload"]["extensions"]["norn.v2/1.0.0"]["access"]["roles"] = json!([role]);
            for rule in doc["payload"]["rules"].as_array_mut().unwrap() { rule["allOf"] = json!([{"role": {"anyOf": [role]}}]); }
        }
    }
    docs
}

/// Real compiled-v2 pack on a real `Tenant` (no mock `Policy`): actions, `:call`,
/// catalog/access, `/v2/actions/*` mounting + unsupported-clause refusal, and
/// `norn.action.timer/v1` delivery through `run_due`.
#[test]
#[rustfmt::skip]
fn compiled_v2_actions_and_timers_run_end_to_end_on_a_real_tenant() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("v2.sqlite");
    drop(provisioned(&db, &v2_pack()));
    let engine = NativeEngine::open(&db, StoreOptions::default()).unwrap();
    let active = HostStore::read_active_definitions(&engine).unwrap().unwrap();
    let retained = norn_api::kernel_set::retained_artifacts(&active.canonical_set).unwrap();
    let model = norn_api::kernel_set::serving_model_installed(&retained, &active.model_hash).unwrap();
    let store = HostStore::from_engine(engine, model).unwrap();
    let floor = store.read().clock_floor().unwrap();
    let values: norn_ir::RuntimeObject = serde_json::from_value(json!({"confirmed": false, "status": "open"})).unwrap();
    let batch = CommitBatch { world: MAIN_WORLD.into(), scope: scope().key(), logical_time: floor.max(1),
        writes: ["o1", "o2"].map(|id| FactWriteRow::Put { object_type: "till.Order".into(), key: id.into(), values: values.clone() }).to_vec(), ..Default::default() };
    drop(crate::governed::commit_owned(store, &batch).unwrap().0);
    let mut cell = opened(&db);
    let catalog = cell.call("GET", "/v1/actions", Some(&user("admin")), "");
    assert_eq!((catalog.status, cell.tenant.action_policy_error()), (200, None), "{}", catalog.body);
    let listed: Vec<String> = serde_json::from_str::<Value>(&catalog.body).unwrap()["items"].as_array().unwrap().iter().filter_map(|i| i["actionId"].as_str().map(str::to_owned)).collect();
    for id in ["till.confirm", "till.expire", "till.settle"] { assert!(listed.iter().any(|x| x == id), "{id} not in {listed:?}"); }
    let access = cell.tenant.handle(&cell.tokens, &http_request("GET", "/v1/access", &format!("{QUERY}&objectType=till.Order"), Some(&user("admin")), NOW, ""));
    assert_eq!(access.status, 200, "{}", access.body);
    let access_doc: Value = serde_json::from_str(&access.body).unwrap();
    let decision = |role: &str, id: &str| access_doc["roles"].as_array().unwrap().iter().find(|r| r["role"] == role).and_then(|r| r["actions"].as_array()).and_then(|a| a.iter().find(|x| x["actionId"] == id)).and_then(|x| x["decision"].as_str());
    for (role, id, want) in [("admin", "till.settle", "permit"), ("admin", "till.confirm", "permit"), ("admin", "till.expire", "deny"), ("member", "till.settle", "deny"), ("member", "till.confirm", "deny")] {
        assert_eq!(decision(role, id), Some(want), "{role}/{id}");
    }
    let v2_ok = cell.call("POST", "/v2/actions/till.confirm/preflight", Some(&user("admin")), r#"{"ids":{"order":"o2"},"input":{},"idempotencyKey":"v2-ok"}"#);
    assert_eq!((v2_ok.status, serde_json::from_str::<Value>(&v2_ok.body).unwrap()), (200, json!({"ok": true})), "{}", v2_ok.body);
    let v2_refused = cell.call("POST", "/v2/actions/till.settle/preflight", Some(&user("admin")), r#"{"ids":{"order":"o1","other":"o2"},"input":{},"idempotencyKey":"v2-t"}"#);
    assert_eq!((v2_refused.status, serde_json::from_str::<Value>(&v2_refused.body).unwrap().pointer("/refusal/code").and_then(Value::as_str)), (400, Some("v2.wasm.unsupported_clause")), "{}", v2_refused.body);
    let settle = r#"{"idempotencyKey":"k1","input":{"ids":{"order":"o1","other":"o2"}}}"#;
    let confirm = r#"{"idempotencyKey":"k2","input":{"ids":{"order":"o2"}}}"#;
    for (role, path, body, want) in [("member", "/v1/actions/till.settle", settle, 403), ("member", "/v1/actions/till.settle:call", settle, 403), ("admin", "/v1/actions/till.settle", settle, 200), ("admin", "/v1/actions/till.confirm:call", confirm, 200)] {
        let r = cell.call("POST", path, Some(&user(role)), body); assert_eq!(r.status, want, "{role} {path}: {}", r.body);
    }
    let due = NOW * 1_000 + 3_600_000;
    assert_eq!(cell.tenant.next_due().unwrap(), Some(due));
    let work = cell.tenant.run_due(None, due).unwrap();
    assert!(work.failed.is_empty(), "{:?}", work.failed);
    assert_eq!((work.timers, work.next), (1, None));
    for (id, want) in [("o1", "expired"), ("o2", "settled")] {
        let r = cell.call("GET", &format!("/v1/objects/till.Order/{id}"), Some(&user("admin")), "");
        assert_eq!((r.status, serde_json::from_str::<Value>(&r.body).unwrap()["values"]["status"].as_str()), (200, Some(want)), "{id}: {}", r.body);
    }
}

#[test]
#[rustfmt::skip]
fn action_policy_accepts_v2_owned_rows_and_rejects_unknown_policy_extensions() {
    let base_docs: Vec<norn_ir::ArtifactEnvelope> = base::SOURCES.iter().map(|t| serde_json::from_str(t).unwrap()).collect();
    let mut with_owned = v2_pack();
    with_owned.push(json!({"artifactId": "till.OrderLine.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "active", "name": "OrderLine", "namespace": "till",
        "payload": {"entityVersion": "2.0", "objectType": {"name": "till.OrderLine", "properties": [{"id": "sku", "type": {"kind": "text"}}]}},
        "provenance": {"source": "authoring_sdk", "sourcePath": "tests/tenant_actions.rs"}, "scope": {"orgId": "org_a", "environmentId": "prod"}, "version": "1.0.0"}));
    for doc in &mut with_owned {
        if doc["artifactId"] == "till.confirm.action" { doc["payload"]["extensions"]["norn.v2/1.0.0"]["action"]["ownedRows"] = json!([{"binding": "order", "collection": "lines", "childType": "till.OrderLine", "input": "lines"}]); }
        if doc["artifactId"] == "till.desk.policy" { doc["payload"]["rules"].as_array_mut().unwrap().push(json!({"actions": ["till.confirm"], "allOf": [{"role": {"anyOf": ["admin"]}}], "resourceType": "till.OrderLine", "ruleId": "confirm_lines", "scope": {"dimensions": ["org", "environment"]}})); }
    }
    let mut unknown_ext = with_owned.clone();
    for doc in &mut unknown_ext { if doc["artifactId"] == "till.desk.policy" { doc["payload"]["extensions"]["unknown.ext/1"] = json!({}); } }
    for (case, docs, ok) in [("v2 ownedRows", with_owned, true), ("unknown policy extension", unknown_ext, false)] {
        let mut all = base_docs.clone();
        all.extend(serde_json::from_value::<Vec<norn_ir::ArtifactEnvelope>>(Value::Array(docs)).unwrap());
        let model = norn_api::kernel_set::kernel_model(&all).unwrap();
        let compiled = ActionPolicy::compile(&model, &all, &scope());
        assert_eq!(matches!(compiled, Ok(Some(_))), ok, "{case}: {compiled:?}");
    }
}
