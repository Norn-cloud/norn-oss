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

use std::path::Path;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use norn_api::provision::PROVISION_PATH;
use norn_api::scope::CellScope;
use norn_cell::StoreOptions;
use norn_cell::engine::NativeEngine;
use norn_cell_do::actions::ActionPolicy;
use norn_cell_do::base;
use norn_cell_do::policy::DEMO_GRANTS;
use norn_cell_do::principal::TokenPrincipals;
use norn_cell_do::server::{Request, Response};
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

const ISSUER: &str = "https://studio-preview.example";
const NOW: u64 = 1_800_000_000;
const MELT_ACTION: &str = "constitution.melt.convert";
const MELT: &str = "constitution.Melt";
const POLICY: &str = "constitution.melt.access.policy";
const HANDLE_KEY: [u8; 32] = [7; 32];

fn key() -> SigningKey {
    SigningKey::from_bytes(&[1; 32])
}

fn jwks() -> String {
    json!({ "keys": [{ "kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "kid": "k1",
                       "x": URL_SAFE_NO_PAD.encode(key().verifying_key().as_bytes()) }] })
    .to_string()
}

fn token(kind: &str, org: &str, role: &str) -> String {
    let amr = if kind == "service" {
        "api_key"
    } else {
        "password"
    };
    let claims = json!({ "iss": ISSUER, "aud": "norn-host", "sub": format!("{kind}-{role}-of-{org}"),
            "iat": NOW - 10, "exp": NOW + 290,
            "norn": { "kind": kind, "org": org, "role": role, "amr": amr } });
    let head = URL_SAFE_NO_PAD.encode(json!({ "alg": "EdDSA", "kid": "k1" }).to_string());
    let body = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signature = key().sign(format!("{head}.{body}").as_bytes());
    format!(
        "Bearer {head}.{body}.{}",
        URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

fn user(role: &str) -> String {
    token("user", "org_a", role)
}

fn scope() -> CellScope {
    CellScope {
        org_id: "org_a".into(),
        environment_id: "prod".into(),
    }
}

const QUERY: &str = "orgId=org_a&environmentId=prod";

/// The melt artifacts, re-scoped to the tenant, with the action's `access`
/// set by `access` (or removed).
fn melt(access: Option<&Value>) -> Vec<Value> {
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
            "allOf": [{ "role": { "anyOf": roles } }] }] },
        "provenance": { "source": "authoring_sdk", "sourcePath": "tests/tenant_actions.rs" },
        "scope": { "orgId": "org_a", "environmentId": "prod" },
        "version": "1.0.0"
    })
}

fn access() -> Value {
    json!({ "artifactId": POLICY, "version": "1.0.0" })
}

struct Cell {
    tenant: Tenant<NativeEngine>,
    tokens: TokenPrincipals,
}

impl Cell {
    fn call(&mut self, method: &str, path: &str, auth: Option<&str>, body: &str) -> Response {
        self.tenant.handle(
            &self.tokens,
            &Request {
                method,
                path,
                query: QUERY,
                authorization: auth,
                now: NOW,
                body,
            },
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
    let file = path.to_owned();
    let tenant = Tenant::open(
        scope(),
        &DEMO_GRANTS,
        Box::new(move || {
            NativeEngine::open(&file, StoreOptions::default()).map_err(|error| error.to_string())
        }),
        Some(&HANDLE_KEY),
    )
    .unwrap();
    let tokens = TokenPrincipals::new(ISSUER, &jwks(), scope(), tenant.caller(), NOW).unwrap();
    Cell { tenant, tokens }
}

/// The owner's provisioning of the cell at `path` with `artifacts`, and
/// what it answered.
fn provision(path: &Path, artifacts: &[Value]) -> (Cell, Response) {
    let mut cell = opened(path);
    let body = json!({
        "baseSha256": base::trusted_base().unwrap().sha256(),
        "artifacts": artifacts,
    })
    .to_string();
    let response = cell.call("POST", PROVISION_PATH, Some(&user("owner")), &body);
    (cell, response)
}

/// A tenant cell at `path` provisioned by its owner with `artifacts`.
fn provisioned(path: &Path, artifacts: &[Value]) -> Cell {
    let (cell, response) = provision(path, artifacts);
    assert_eq!(response.status, 200, "{}", response.body);
    cell
}

/// An admin installs a retained flow on the cell: a new definitions version
/// whose model is the flow's admission. The flow is the lowered `norn-ts`
/// "Approve a refund" fixture (one step performing the `norn.decision@1`
/// built-in), so it needs no installed binding.
fn install_flow(cell: &mut Cell) {
    let mut artifacts: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/ask.flow.json")).unwrap();
    for artifact in &mut artifacts {
        artifact["scope"] = json!({ "orgId": "org_a", "environmentId": "prod" });
    }
    let body = json!({ "kind": "flow", "id": "ops.approve_refund", "payload": {
        "flow": { "id": "ops.approve_refund", "version": "1.0.0", "title": "Approve a refund",
                  "steps": [{ "id": "ask_review", "label": "Review the refund" }] },
        "artifacts": artifacts } });
    let admitted = cell.call(
        "POST",
        "/v1/definitions:admit",
        Some(&user("admin")),
        &body.to_string(),
    );
    assert_eq!(admitted.status, 200, "{}", admitted.body);
    let digest =
        serde_json::from_str::<Value>(&admitted.body).unwrap()["restatementSha256"].clone();
    let mut body = body;
    body["signoff"] = json!({ "restatementSha256": digest });
    let installed = cell.call(
        "POST",
        "/v1/definitions:install",
        Some(&user("admin")),
        &body.to_string(),
    );
    assert_eq!(installed.status, 200, "{}", installed.body);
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

#[test]
fn the_scopes_policy_decides_a_call() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &with_policy(&["admin"]));
    let denied = denial(&mut cell);
    let refused: [(&str, Option<String>); 8] = [
        ("anonymous", None),
        ("member", Some(user("member"))),
        ("viewer", Some(user("viewer"))),
        ("owner", Some(user("owner"))),
        ("service member", Some(token("service", "org_a", "member"))),
        ("service admin", Some(token("service", "org_a", "admin"))),
        (
            "another organization's admin",
            Some(token("user", "org_b", "admin")),
        ),
        ("not a token", Some("Bearer nonsense".to_owned())),
    ];
    for (who, auth) in &refused {
        let response = cell.melt(
            MELT_ACTION,
            auth.as_deref(),
            &format!("refused-{}", who.len()),
        );
        assert_eq!(response, denied, "{who}");
    }
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(0));
    let admin = cell.melt(MELT_ACTION, Some(&user("admin")), "m1");
    assert_eq!(admin.status, 200, "{}", admin.body);
    let receipt: Value = serde_json::from_str(&admin.body).unwrap();
    assert_eq!(receipt["outcome"], "committed", "{receipt}");
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(1));
    // The same call replays; nobody else's attempt commits anything.
    let again = cell.melt(MELT_ACTION, Some(&user("admin")), "m1");
    assert_eq!(
        serde_json::from_str::<Value>(&again.body).unwrap()["outcome"],
        "replayed"
    );
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(1));
}

/// A service principal holds only service roles (`member`, `viewer`); a
/// policy that names `member` admits it, as it admits a member user.
#[test]
fn a_member_policy_admits_members_and_member_services() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(
        &directory.path().join("a.sqlite"),
        &with_policy(&["member"]),
    );
    let denied = denial(&mut cell);
    for (auth, id) in [
        (user("member"), "u"),
        (token("service", "org_a", "member"), "s"),
    ] {
        let response = cell.melt(MELT_ACTION, Some(&auth), id);
        assert_eq!(response.status, 200, "{}", response.body);
    }
    for auth in [
        user("viewer"),
        token("service", "org_a", "viewer"),
        user("admin"),
    ] {
        assert_eq!(cell.melt(MELT_ACTION, Some(&auth), "v"), denied);
    }
}

/// An action is callable only through the policy its own `access` ref names.
#[test]
fn an_action_is_callable_only_through_its_own_policy() {
    let directory = tempfile::tempdir().unwrap();
    let other = "constitution.other.access.policy";
    let cases: [(&str, Vec<Value>); 3] = [
        ("no access ref", {
            let mut artifacts = melt(None);
            artifacts.push(policy(POLICY, &[MELT_ACTION], &["admin"]));
            artifacts
        }),
        ("another policy grants it", {
            let mut artifacts = melt(Some(&access()));
            artifacts.push(policy(POLICY, &[MELT_ACTION], &["owner"]));
            artifacts.push(policy(other, &[MELT_ACTION], &["admin"]));
            artifacts
        }),
        ("pinned to another version", {
            let mut artifacts = melt(Some(&json!({ "artifactId": POLICY, "version": "9.9.9" })));
            artifacts.push(policy(POLICY, &[MELT_ACTION], &["admin"]));
            artifacts
        }),
    ];
    for (index, (case, artifacts)) in cases.iter().enumerate() {
        let mut cell = provisioned(&directory.path().join(format!("{index}.sqlite")), artifacts);
        let denied = denial(&mut cell);
        assert_eq!(
            cell.melt(MELT_ACTION, Some(&user("admin")), "m"),
            denied,
            "{case}"
        );
        assert_eq!(
            cell.melts()["records"].as_array().map(Vec::len),
            Some(0),
            "{case}"
        );
    }
}

/// A referenced policy that does not compile yields an error, never a
/// policy: the host then serves no action.
#[test]
fn a_policy_that_does_not_compile_yields_none() {
    let mut artifacts = melt(Some(&access()));
    let mut broken = policy(POLICY, &[MELT_ACTION], &["admin"]);
    broken["payload"]["rules"][0]["resourceType"] = json!("constitution.NoSuchType");
    artifacts.push(broken);
    let envelopes: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(Value::Array(artifacts)).unwrap();
    let mut all: Vec<norn_ir::ArtifactEnvelope> = base::SOURCES
        .iter()
        .map(|text| serde_json::from_str(text).unwrap())
        .collect();
    all.extend(envelopes);
    let model = norn_api::kernel_set::kernel_model(&all).unwrap();
    assert!(ActionPolicy::compile(&model, &all, &scope()).is_err());
    // Without a policy that names it, nothing is callable at all.
    let unreferenced = melt(None);
    let envelopes: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_value(Value::Array(unreferenced)).unwrap();
    assert!(
        ActionPolicy::compile(&model, &envelopes, &scope())
            .unwrap()
            .is_none()
    );
}

/// The cell registers the compiled-in built-ins, and only them.
#[test]
fn the_compiled_in_builtins_are_registered() {
    assert!(norn_cell::builtin_registered("norn.decision", 1));
    assert!(!norn_cell::builtin_registered("norn.decision", 2));
    assert!(!norn_cell::builtin_registered("tenant.anything", 1));
}

/// A provisioned tenant cell answers ad-hoc questions over the metrics its
/// active definitions derive, under its own read policy, keyed by the stage's
/// lineage key; a caller nobody verified gets the one denial.
#[test]
fn a_tenant_cell_lists_and_answers_its_derived_metrics() {
    let directory = tempfile::tempdir().unwrap();
    // One concept with additive amounts at a timestamp derives metrics.
    let sale = json!({
        "irVersion": "0.1", "artifactId": "shop.Sale.entity", "kind": "entity",
        "namespace": "shop", "name": "Sale", "version": "0.1.0", "lifecycle": "active",
        "scope": { "orgId": "org_a", "environmentId": "prod" },
        "dependencies": [], "provenance": { "source": "system", "sourcePath": "tests/tenant_actions.rs" },
        "payload": { "entityVersion": "2.0", "objectType": { "name": "shop.Sale", "properties": [
            { "id": "amount", "type": { "kind": "decimal", "scale": 2, "additivity": { "kind": "additive" } } },
            { "id": "occurred_at", "type": { "kind": "timestamp", "timezone": "utc" } }
        ] } }
    });
    let mut cell = provisioned(&directory.path().join("q.sqlite"), &[sale]);
    let listed = cell.call("GET", "/v1/questions:metrics", Some(&user("admin")), "");
    assert_eq!(listed.status, 200, "{}", listed.body);
    let listed: Value = serde_json::from_str(&listed.body).unwrap();
    let metrics = listed["metrics"].as_array().unwrap();
    // Each metric says how it aggregates, so a client never totals a stock.
    assert!(
        metrics
            .iter()
            .any(|metric| metric["objectType"] == "shop.Sale"
                && metric["expression"] == "amount"
                && metric["additivity"] == json!({"kind": "additive"})),
        "{listed}"
    );
    let anonymous = cell.call("GET", "/v1/questions:metrics", None, "");
    assert_eq!(anonymous.status, 403, "{}", anonymous.body);
}

/// The kernel's call records (who called what, with which input and
/// idempotency key) are read by admins and owners only.
#[test]
fn kernel_call_records_are_read_by_admins_and_owners_only() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(
        &directory.path().join("a.sqlite"),
        &with_policy(&["member"]),
    );
    assert_eq!(
        cell.melt(MELT_ACTION, Some(&user("member")), "m1").status,
        200
    );
    let calls = format!("/v1/objects/{}", norn_kernel::ACTION_CALL_TYPE);
    for role in ["member", "viewer"] {
        let response = cell.call("GET", &calls, Some(&user(role)), "");
        assert_ne!(response.status, 200, "{role}: {}", response.body);
        assert!(!response.body.contains("m1"), "{role}");
    }
    for role in ["admin", "owner"] {
        let response = cell.call("GET", &calls, Some(&user(role)), "");
        assert_eq!(response.status, 200, "{role}: {}", response.body);
        let page: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(page["records"].as_array().map(Vec::len), Some(1), "{role}");
    }
}

/// An idempotency key another caller already used is refused: a second
/// caller never replays, or learns, the first caller's call.
#[test]
fn a_second_caller_reusing_an_idempotency_key_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(
        &directory.path().join("a.sqlite"),
        &with_policy(&["member", "admin"]),
    );
    assert_eq!(
        cell.melt(MELT_ACTION, Some(&user("member")), "k1").status,
        200
    );
    let reused = cell.melt(MELT_ACTION, Some(&user("admin")), "k1");
    let refusal: Value = serde_json::from_str(&reused.body).unwrap();
    assert_eq!(
        (reused.status, refusal["code"].as_str()),
        (409, Some("action.idempotency_conflict")),
        "{}",
        reused.body
    );
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(1));
}

/// A profile of a type the cell does not declare answers at once, exactly
/// as the object routes answer for that type: no hang, and nothing that
/// tells an undeclared type from one the caller may not see.
#[test]
fn a_profile_of_an_undeclared_type_answers_as_the_object_routes_do() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("p.sqlite"), &with_policy(&["admin"]));
    for auth in [Some(user("admin")), Some(user("viewer")), None] {
        let page = cell.call("GET", "/v1/objects/shop.Missing", auth.as_deref(), "");
        let profile = cell.call(
            "GET",
            "/v1/objects/shop.Missing:profile",
            auth.as_deref(),
            "",
        );
        assert_ne!(profile.status, 200, "{}", profile.body);
        assert_eq!(
            (profile.status, profile.body.as_str()),
            (page.status, page.body.as_str()),
            "{auth:?}"
        );
    }
    // A declared type still profiles.
    let melts = cell.call(
        "GET",
        &format!("/v1/objects/{MELT}:profile"),
        Some(&user("admin")),
        "",
    );
    assert_eq!(melts.status, 200, "{}", melts.body);
}

/// A flow installed after an action changes the definitions version: the
/// action policy is recompiled for it and decides as before, the action still
/// commits, and a reopened cell serves the same decisions over the same
/// records.
#[test]
fn a_flow_install_and_a_reopen_keep_the_action_and_its_policy() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("a.sqlite");
    let mut cell = provisioned(&path, &with_policy(&["admin"]));
    let committed = |cell: &mut Cell, id: &str| {
        let response = cell.melt(MELT_ACTION, Some(&user("admin")), id);
        assert_eq!(response.status, 200, "{id}: {}", response.body);
        let receipt: Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(receipt["outcome"], "committed", "{id}: {receipt}");
    };
    committed(&mut cell, "m1");
    install_flow(&mut cell);
    committed(&mut cell, "m2");
    let denied = denial(&mut cell);
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("member")), "x1"), denied);
    assert_eq!(cell.tenant.action_policy_error(), None);
    drop(cell);
    let mut cell = opened(&path);
    committed(&mut cell, "m3");
    let denied = denial(&mut cell);
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("member")), "x2"), denied);
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(3));
}

/// A `rel` or `context` condition never permits on a tenant cell. A `rel`
/// names a link the type must declare (`constitution.Melt` declares no
/// `owner`), and the host supplies an empty context, so the strict Cedar
/// validator finds the rule impossible: the policy does not compile, the cell
/// serves no action (even to the admin the rule's role names), nothing
/// commits, and the operator is told why.
#[test]
fn relationship_and_context_conditions_never_permit() {
    let directory = tempfile::tempdir().unwrap();
    let conditions = [
        (
            "rel",
            json!({ "rel": { "from": "resource", "role": "owner" } }),
            "'constitution.Melt.owner' is not a projected ontology link",
        ),
        (
            "context",
            json!({ "context": { "name": "channel", "op": "eq", "value": "web" } }),
            "policy is impossible",
        ),
    ];
    for (case, condition, why) in conditions {
        let mut artifacts = melt(Some(&access()));
        let mut gated = policy(POLICY, &[MELT_ACTION], &["admin"]);
        gated["payload"]["rules"][0]["allOf"]
            .as_array_mut()
            .unwrap()
            .push(condition);
        artifacts.push(gated);
        let (mut cell, provisioned) =
            provision(&directory.path().join(format!("{case}.sqlite")), &artifacts);
        assert_eq!(provisioned.status, 200, "{case}: {}", provisioned.body);
        let denied = denial(&mut cell);
        assert_eq!(
            cell.melt(MELT_ACTION, Some(&user("admin")), "m"),
            denied,
            "{case}"
        );
        let reason = cell.tenant.action_policy_error().unwrap_or_default();
        assert!(reason.contains(why), "{case}: {reason}");
        assert_eq!(
            cell.melts()["records"].as_array().map(Vec::len),
            Some(0),
            "{case}"
        );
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
    // The melt records which earlier melt it rechecks (`of`), so the stored
    // input fits the type and a granted call commits (the positive control).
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
    // The positive control: the same grant commits for a member, who holds
    // Values on `constitution.Melt`. Without the `readers` rule it would not.
    let member = recheck(&mut cell, "member", "m");
    assert_eq!(member.status, 200, "{}", member.body);
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(2));
}

/// A referenced policy that does not compile leaves the cell serving no
/// action, and the reason is kept for the operator, not the caller.
#[test]
fn a_policy_compile_failure_is_reported_to_the_operator() {
    let directory = tempfile::tempdir().unwrap();
    let mut artifacts = melt(Some(&access()));
    let mut broken = policy(POLICY, &[MELT_ACTION], &["admin"]);
    let rule = broken["payload"]["rules"][0].clone();
    broken["payload"]["rules"]
        .as_array_mut()
        .unwrap()
        .push(rule);
    artifacts.push(broken);
    let (mut cell, provisioned) = provision(&directory.path().join("a.sqlite"), &artifacts);
    assert_eq!(provisioned.status, 200, "{}", provisioned.body);
    let denied = denial(&mut cell);
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("admin")), "m"), denied);
    let reason = cell.tenant.action_policy_error().map(str::to_owned);
    assert!(
        reason
            .as_deref()
            .is_some_and(|reason| reason.contains("authz.access.rule_duplicate")),
        "{reason:?}"
    );
    assert!(!denied.body.contains(reason.as_deref().unwrap_or_default()));
    let settled = cell.tenant.action_policy_version();
    let compiles = cell.tenant.action_policy_compiles();
    assert!(settled.is_some());
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("admin")), "n"), denied);
    assert_eq!(cell.tenant.action_policy_version(), settled);
    assert_eq!(cell.tenant.action_policy_compiles(), compiles);
    // A new definitions version compiles again, once, and still refuses.
    install_flow(&mut cell);
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("admin")), "o"), denied);
    let moved = cell.tenant.action_policy_version();
    assert!(
        moved.is_some() && moved != settled,
        "{settled:?} -> {moved:?}"
    );
    assert_eq!(cell.tenant.action_policy_compiles(), compiles + 1);
    assert!(
        cell.tenant
            .action_policy_error()
            .is_some_and(|reason| reason.contains("authz.access.rule_duplicate")),
        "{:?}",
        cell.tenant.action_policy_error()
    );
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

/// A tenant cell keys receipt handles with the stage's lineage key but
/// publishes no questions: an admin's dashboard with a question tile, or a
/// saved question, is refused with the base's 422 finding
/// `definition.question_unavailable`, never an authorization denial
#[test]
fn a_question_install_on_a_tenant_cell_is_unavailable_not_denied() {
    let directory = tempfile::tempdir().unwrap();
    // A concept with no additive amount derives no metric: the cell publishes
    // no questions, and its receipt handles answer none.
    let note = json!({
        "irVersion": "0.1", "artifactId": "shop.Note.entity", "kind": "entity",
        "namespace": "shop", "name": "Note", "version": "0.1.0", "lifecycle": "active",
        "scope": { "orgId": "org_a", "environmentId": "prod" },
        "dependencies": [], "provenance": { "source": "system", "sourcePath": "tests/tenant_actions.rs" },
        "payload": { "entityVersion": "2.0", "objectType": { "name": "shop.Note", "properties": [
            { "id": "text", "type": { "kind": "text" } }
        ] } }
    });
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &[note]);
    let metrics = cell.call("GET", "/v1/questions:metrics", Some(&user("admin")), "");
    assert!(!metrics.body.contains("shop.Note"), "{}", metrics.body);
    let dashboard = json!({ "kind": "dashboard", "id": "studio.dashboard.melts", "payload": {
        "title": "Melts", "tiles": [{ "id": "t1", "title": "Loss", "question": tile_question(),
            "view": { "kind": "chart", "chart": "line" }, "layout": { "x": 0, "y": 0, "w": 6, "h": 4 } }] } });
    let question =
        json!({ "kind": "question", "id": "studio.question.loss", "payload": tile_question() });
    for (case, body) in [("dashboard", &dashboard), ("question", &question)] {
        for path in ["/v1/definitions:admit", "/v1/definitions:install"] {
            let response = cell.call("POST", path, Some(&user("admin")), &body.to_string());
            let document: Value = serde_json::from_str(&response.body).unwrap();
            let codes: Vec<&str> = document["diagnostics"]
                .as_array()
                .map_or_default(|found| found.iter().filter_map(|d| d["code"].as_str()).collect());
            // `:admit` reports its findings (200, not admitted); `:install`
            // refuses with them (422).
            let expected = if path.ends_with(":admit") { 200 } else { 422 };
            assert_eq!(response.status, expected, "{case} {path}: {document}");
            assert_ne!(
                document["admitted"],
                json!(true),
                "{case} {path}: {document}"
            );
            assert_eq!(
                codes,
                vec!["definition.question_unavailable"],
                "{case} {path}: {document}"
            );
        }
    }
}

/// `GET /v1/access` on a provisioned tenant cell answers every role the
/// table grants: the kernel's call records (admin and owner only) are not
/// among the collections it decides over.
#[test]
fn every_role_reads_its_access_on_a_tenant_cell() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &with_policy(&["admin"]));
    for (who, auth, values) in [
        ("viewer", user("viewer"), false),
        ("member", user("member"), true),
        ("service member", token("service", "org_a", "member"), true),
        ("service viewer", token("service", "org_a", "viewer"), false),
        ("admin", user("admin"), true),
        ("owner", user("owner"), true),
    ] {
        let response = cell.call("GET", "/v1/access", Some(&auth), "");
        assert_eq!(response.status, 200, "{who}: {}", response.body);
        let document: Value = serde_json::from_str(&response.body).unwrap();
        let decision = |name: &str| document["capabilities"][name]["decision"].clone();
        assert_eq!(decision("population"), json!("permit"), "{who}: {document}");
        let expected = if values { "permit" } else { "deny" };
        assert_eq!(decision("values"), json!(expected), "{who}: {document}");
    }
}

#[test]
fn access_lists_the_live_collections_and_never_the_function_command_record() {
    let directory = tempfile::tempdir().unwrap();
    let mut artifacts: Vec<Value> = serde_json::from_str(include_str!(
        "../../norn-api/tests/function_receipt_set.json"
    ))
    .unwrap();
    for artifact in &mut artifacts {
        artifact["scope"] = json!({ "orgId": "org_a", "environmentId": "prod" });
    }
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &artifacts);
    let mut asked = |object_type: &str| {
        cell.tenant
            .handle(
                &cell.tokens,
                &Request {
                    method: "GET",
                    path: "/v1/access",
                    query: &format!("{QUERY}&objectType={object_type}"),
                    authorization: Some(&user("admin")),
                    now: NOW,
                    body: "",
                },
            )
            .status
    };
    assert_eq!(asked("demo.Week"), 200);
    assert_eq!(asked("norn.FunctionCommand"), 403);
}

/// A flow install adds its run type to a live tenant cell, and the read
/// rules and `/v1/access` follow at once, with no restart.
#[test]
fn a_flow_install_is_readable_without_a_restart() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &with_policy(&["admin"]));
    let runs = "/v1/objects/ops.ApproveRefundRun";
    assert_ne!(cell.call("GET", runs, Some(&user("admin")), "").status, 200);
    install_flow(&mut cell);
    let after = cell.call("GET", runs, Some(&user("admin")), "");
    assert_eq!(after.status, 200, "{}", after.body);
    // The admin's grants now hold over the new collection too.
    let access = cell.call("GET", "/v1/access", Some(&user("admin")), "");
    assert_eq!(access.status, 200, "{}", access.body);
    let document: Value = serde_json::from_str(&access.body).unwrap();
    assert_eq!(
        document["capabilities"]["values"]["decision"],
        json!("permit"),
        "{document}"
    );
}

/// ACTION-RESOURCE-1: a `resource` condition decides on the target's values.
/// The policy compiles against the projected schema, and the PDP sees the
/// values the kernel supplies for the call (the proposed melt for a create):
/// the admin the rule names may melt `m` and nothing else, a member may not
/// melt it at all, and nothing commits that the rule does not grant.
#[test]
fn a_resource_condition_decides_on_the_target_values() {
    let directory = tempfile::tempdir().unwrap();
    let mut artifacts = melt(Some(&access()));
    let mut gated = policy(POLICY, &[MELT_ACTION], &["admin"]);
    gated["payload"]["rules"][0]["allOf"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "resource": { "name": "id", "op": "eq", "value": "m" } }));
    artifacts.push(gated);
    let (mut cell, provisioned) = provision(&directory.path().join("a.sqlite"), &artifacts);
    assert_eq!(provisioned.status, 200, "{}", provisioned.body);
    assert_eq!(cell.tenant.action_policy_error(), None);
    let denied = denial(&mut cell);
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("admin")), "x"), denied);
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("member")), "m"), denied);
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(0));
    let granted = cell.melt(MELT_ACTION, Some(&user("admin")), "m");
    assert_eq!(granted.status, 200, "{}", granted.body);
    assert_eq!(cell.melts()["records"].as_array().map(Vec::len), Some(1));
}

/// ACTION-RESOURCE-1: a principal attribute other than the verified `id` is
/// one this host cannot vouch for, so a policy that reads one serves no
/// action, and the operator is told why.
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
    assert_eq!(cell.melt(MELT_ACTION, Some(&user("admin")), "m"), denied);
    let reason = cell.tenant.action_policy_error().unwrap_or_default();
    assert!(reason.contains("principal attribute \"team\""), "{reason}");
}

/// A tenant concept that derives metrics: additive amounts at a timestamp.
fn sale() -> Value {
    json!({
        "irVersion": "0.1", "artifactId": "shop.Sale.entity", "kind": "entity",
        "namespace": "shop", "name": "Sale", "version": "0.1.0", "lifecycle": "active",
        "scope": { "orgId": "org_a", "environmentId": "prod" },
        "dependencies": [], "provenance": { "source": "system", "sourcePath": "tests/tenant_actions.rs" },
        "payload": { "entityVersion": "2.0", "objectType": { "name": "shop.Sale", "properties": [
            { "id": "amount", "type": { "kind": "decimal", "scale": 2, "additivity": { "kind": "additive" } } },
            { "id": "occurred_at", "type": { "kind": "timestamp", "timezone": "utc" } }
        ] } }
    })
}

/// A question over `metric` on `shop.Sale`, by week, as Studio saves one.
fn sale_question(metric: &str) -> Value {
    let mut question = tile_question();
    let fields = question.as_object_mut().unwrap();
    fields.remove("compare");
    fields.remove("filter");
    fields.insert("name".into(), json!("studio.tile.sales"));
    fields.insert("objectSet".into(), json!("shop.Sale"));
    fields.insert("aggregate".into(), json!([{ "metric": metric }]));
    fields.insert(
        "groupBy".into(),
        json!([{ "path": { "property": "occurred_at" }, "grain": "week" }]),
    );
    fields.insert(
        "window".into(),
        json!({ "start": "2026-01-05T00:00:00Z", "end": "2026-12-28T00:00:00Z" }),
    );
    fields.insert(
        "freshness".into(),
        json!({ "kind": "live", "maxAgeMs": 5000 }),
    );
    question
}

fn tile(question: &Value) -> Value {
    json!({ "kind": "dashboard", "id": "studio.dashboard.sales", "payload": {
        "title": "Sales", "tiles": [{ "id": "t1", "title": "Sales", "question": question,
            "view": { "kind": "chart", "chart": "line" }, "layout": { "x": 0, "y": 0, "w": 6, "h": 4 } }] } })
}

/// On a tenant cell that derives metrics (the alpha's case): a member's
/// question over one answers 200, and an admin's dashboard with that question
/// as a tile installs; a tile naming a metric the cell does not derive is the
/// checker's 422 finding, never an authorization refusal (r3, merged
/// with the derived-question runtime).
#[test]
fn a_tenant_cell_answers_and_installs_its_derived_questions() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("q.sqlite"), &[sale()]);
    let listed = cell.call("GET", "/v1/questions:metrics", Some(&user("member")), "");
    assert_eq!(listed.status, 200, "{}", listed.body);
    let listed: Value = serde_json::from_str(&listed.body).unwrap();
    let metric = listed["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|metric| metric["objectType"] == "shop.Sale" && metric["expression"] == "amount")
        .and_then(|metric| metric["name"].as_str())
        .unwrap_or_else(|| panic!("no derived amount metric: {listed}"))
        .to_owned();
    let question = sale_question(&metric);
    let answered = cell.call(
        "POST",
        "/v1/questions:evaluate",
        Some(&user("member")),
        &json!({ "question": question }).to_string(),
    );
    assert_eq!(answered.status, 200, "{}", answered.body);
    let installed = cell.call(
        "POST",
        "/v1/definitions:install",
        Some(&user("admin")),
        &tile(&question).to_string(),
    );
    assert_eq!(installed.status, 200, "{}", installed.body);
    let unknown = cell.call(
        "POST",
        "/v1/definitions:install",
        Some(&user("admin")),
        &tile(&sale_question("shop.no_such_metric")).to_string(),
    );
    let document: Value = serde_json::from_str(&unknown.body).unwrap();
    assert_eq!(unknown.status, 422, "{document}");
    let codes: Vec<&str> = document["diagnostics"]
        .as_array()
        .map_or_default(|found| found.iter().filter_map(|d| d["code"].as_str()).collect());
    assert_eq!(
        codes,
        vec!["metric.validation.unknown_metric"],
        "{document}"
    );
}

/// A caller nobody verified cannot tell a vacant scope from a provisioned
/// tenant that derives metrics and answers questions on the analytics engine
/// (the alpha's case: a live question runtime): every route answers the same
/// status and bytes (on the merged tree).
#[test]
fn outsiders_cannot_tell_a_vacant_scope_from_a_tenant_with_live_questions() {
    let directory = tempfile::tempdir().unwrap();
    let mut served = provisioned(&directory.path().join("served.sqlite"), &[sale()]);
    let mut vacant = opened(&directory.path().join("vacant.sqlite"));
    let issuer =
        || norn_api::olap_credential::Issuer::parse(&format!("k1:{}", "A".repeat(43))).unwrap();
    served
        .tenant
        .enable_analytics(issuer(), norn_cell::analytics::AnalyticalEngineId::DuckDb);
    vacant
        .tenant
        .enable_analytics(issuer(), norn_cell::analytics::AnalyticalEngineId::DuckDb);
    assert!(served.tenant.is_provisioned() && !vacant.tenant.is_provisioned());
    let question = json!({ "question": sale_question("shop.amount") }).to_string();
    let outsiders: [Option<String>; 5] = [
        None,
        Some(token("user", "org_b", "owner")),
        Some(token("service", "org_b", "member")),
        Some("Bearer nonsense".to_owned()),
        Some("Basic b3duZXI6b3duZXI=".to_owned()),
    ];
    let mut compared = 0;
    for query in [
        QUERY,
        "",
        "orgId=org_z&environmentId=prod",
        "orgId=org_a&environmentId=prod&unknown=1",
    ] {
        for (method, path, body) in [
            ("GET", "/v1/questions:metrics", ""),
            ("POST", "/v1/questions:evaluate", question.as_str()),
            ("POST", "/v1/questions:trace", question.as_str()),
            ("GET", "/v1/questions/q/answer", ""),
            ("GET", "/v1/questions/q/trace", ""),
            ("GET", "/v1/objects/shop.Sale", ""),
            ("GET", "/v1/objects/shop.Sale:profile", ""),
            (
                "POST",
                "/v1/definitions:install",
                &tile(&sale_question("shop.amount")).to_string(),
            ),
            ("POST", "/v1/definitions:admit", "{}"),
            ("GET", "/v1/definitions", ""),
            ("POST", "/v1/actions/shop.anything", "{}"),
            ("GET", "/v1/access", ""),
        ] {
            for outsider in &outsiders {
                let request = |cell: &mut Cell| {
                    cell.tenant.handle(
                        &cell.tokens,
                        &Request {
                            method,
                            path,
                            query,
                            authorization: outsider.as_deref(),
                            now: NOW,
                            body,
                        },
                    )
                };
                let (at_served, at_vacant) = (request(&mut served), request(&mut vacant));
                assert_eq!(
                    at_served, at_vacant,
                    "{method} {path}?{query} as {outsider:?}"
                );
                assert_ne!(
                    at_served.status, 200,
                    "{method} {path}?{query} as {outsider:?}"
                );
                compared += 1;
            }
        }
    }
    assert!(compared >= 200, "{compared}");
}

/// A tenant cell publishes no questions, so a named question is the
/// base's 404 `question.not_found` on a vacant scope and a provisioned one
/// alike, for every caller and with any query (r3 should 1).
#[test]
fn a_named_question_is_not_found_on_vacant_and_provisioned_cells_alike() {
    let directory = tempfile::tempdir().unwrap();
    let mut served = provisioned(
        &directory.path().join("served.sqlite"),
        &with_policy(&["admin"]),
    );
    let mut vacant = opened(&directory.path().join("vacant.sqlite"));
    for path in ["/v1/questions/q/answer", "/v1/questions/q/trace"] {
        for query in [QUERY, "orgId=org_a&environmentId=prod&unknown=1"] {
            for auth in [None, Some(user("admin")), Some(user("viewer"))] {
                let ask = |cell: &mut Cell| {
                    cell.tenant.handle(
                        &cell.tokens,
                        &Request {
                            method: "GET",
                            path,
                            query,
                            authorization: auth.as_deref(),
                            now: NOW,
                            body: "",
                        },
                    )
                };
                let at_served = ask(&mut served);
                let document: Value = serde_json::from_str(&at_served.body).unwrap();
                assert_eq!(
                    (at_served.status, document["code"].as_str()),
                    (404, Some("question.not_found")),
                    "{path}?{query} as {auth:?}"
                );
                if auth.is_none() {
                    assert_eq!(at_served, ask(&mut vacant), "{path}?{query}");
                }
            }
        }
    }
}

/// A tenant cell publishes no questions, so an ad-hoc question is the
/// base's 403 whatever its body (malformed included), on a vacant scope and
/// a provisioned one alike (r4 should 1).
#[test]
fn an_ad_hoc_question_is_the_base_refusal_on_a_tenant_cell() {
    let directory = tempfile::tempdir().unwrap();
    let mut served = provisioned(
        &directory.path().join("served.sqlite"),
        &with_policy(&["admin"]),
    );
    let mut vacant = opened(&directory.path().join("vacant.sqlite"));
    for path in ["/v1/questions:evaluate", "/v1/questions:trace"] {
        for body in ["not json", "{}", r#"{"question":{"name":"q"}}"#] {
            for auth in [None, Some(user("admin")), Some(user("viewer"))] {
                let ask = |cell: &mut Cell| {
                    cell.tenant.handle(
                        &cell.tokens,
                        &Request {
                            method: "POST",
                            path,
                            query: QUERY,
                            authorization: auth.as_deref(),
                            now: NOW,
                            body,
                        },
                    )
                };
                let at_served = ask(&mut served);
                let document: Value = serde_json::from_str(&at_served.body).unwrap();
                assert_eq!(
                    (at_served.status, document["code"].as_str()),
                    (403, Some("authz.denied")),
                    "{path} {body} as {auth:?}"
                );
                if auth.is_none() {
                    assert_eq!(at_served, ask(&mut vacant), "{path} {body}");
                }
            }
        }
    }
}

/// `GET /v1/access?objectType=` on a tenant cell (the Studio record page's
/// side rail): each declared role's read decisions on that collection and,
/// per callable action on it, the action PDP's decision for that role alone.
/// A rule that names only roles permits exactly them; any other role is denied.
#[test]
fn each_role_is_told_what_it_may_read_and_call_on_a_collection() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &with_policy(&["admin"]));
    let response = cell.call("GET", "/v1/access", Some(&user("member")), "");
    assert_eq!(response.status, 200, "{}", response.body);
    let unasked: Value = serde_json::from_str(&response.body).unwrap();
    assert!(unasked.get("roles").is_none(), "{unasked}");
    let mut asked = |auth: &str, object_type: &str| {
        cell.tenant.handle(
            &cell.tokens,
            &Request {
                method: "GET",
                path: "/v1/access",
                query: &format!("{QUERY}&objectType={object_type}"),
                authorization: Some(auth),
                now: NOW,
                body: "",
            },
        )
    };
    let response = asked(&user("member"), MELT);
    assert_eq!(response.status, 200, "{}", response.body);
    let document: Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(document["objectType"], json!(MELT));
    let roles = document["roles"].as_array().unwrap();
    let names: Vec<&str> = roles
        .iter()
        .map(|role| role["role"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["viewer", "member", "admin", "owner"]);
    let read = |role: &str, capability: &str| {
        roles.iter().find(|entry| entry["role"] == role).unwrap()["read"][capability]["decision"]
            .clone()
    };
    assert_eq!(
        [
            read("viewer", "population"),
            read("viewer", "values"),
            read("member", "values"),
            read("member", "sources"),
            read("admin", "sources")
        ],
        [
            json!("permit"),
            json!("deny"),
            json!("permit"),
            json!("deny"),
            json!("permit")
        ],
    );
    // "See" is the cell's own answer, read from Population and Values for the
    // role, and says it is the collection's: a marked fact is still projected
    // per record.
    let see = |role: &str| {
        let entry = roles.iter().find(|entry| entry["role"] == role).unwrap();
        assert_eq!(entry["scope"], json!("collection"), "{entry}");
        assert_eq!(entry["see"]["scope"], json!("collection"), "{entry}");
        entry["see"]["decision"].clone()
    };
    assert_eq!(
        ["viewer", "member", "admin", "owner"].map(see),
        [
            json!("partial"),
            json!("permit"),
            json!("permit"),
            json!("permit")
        ]
    );
    let melt_decision = |role: &str| {
        let actions = roles.iter().find(|entry| entry["role"] == role).unwrap()["actions"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(actions.len(), 1, "{role}: {actions:?}");
        assert_eq!(actions[0]["actionId"], json!(MELT_ACTION));
        actions[0]["decision"].clone()
    };
    assert_eq!(
        ["viewer", "member", "admin", "owner"].map(melt_decision),
        [json!("deny"), json!("deny"), json!("permit"), json!("deny")]
    );
    // A collection the cell does not publish, and a caller with no grant,
    // get the shared read denial.
    let shared = asked(&user("member"), "no.Such");
    assert_eq!(shared.status, 403, "{}", shared.body);
    let outsider = asked(&token("user", "org_b", "admin"), MELT);
    assert_eq!(outsider.status, 403, "{}", outsider.body);
}

/// A rule that also reads the record answers `conditional` for the roles it
/// names: whether they may call depends on the record, and no record value is
/// read to answer. A role it does not name is denied.
#[test]
fn a_record_conditioned_rule_answers_conditional() {
    let directory = tempfile::tempdir().unwrap();
    let mut artifacts = melt(Some(&access()));
    let mut gated = policy(POLICY, &[MELT_ACTION], &["admin"]);
    gated["payload"]["rules"][0]["allOf"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "resource": { "name": "id", "op": "eq", "value": "m" } }));
    artifacts.push(gated);
    let (mut cell, provisioned) = provision(&directory.path().join("a.sqlite"), &artifacts);
    assert_eq!(provisioned.status, 200, "{}", provisioned.body);
    let response = cell.tenant.handle(
        &cell.tokens,
        &Request {
            method: "GET",
            path: "/v1/access",
            query: &format!("{QUERY}&objectType={MELT}"),
            authorization: Some(&user("viewer")),
            now: NOW,
            body: "",
        },
    );
    assert_eq!(response.status, 200, "{}", response.body);
    let document: Value = serde_json::from_str(&response.body).unwrap();
    for role in document["roles"].as_array().unwrap() {
        let expected = if role["role"] == "admin" {
            "conditional"
        } else {
            "deny"
        };
        assert_eq!(role["actions"][0]["decision"], json!(expected), "{role}");
    }
}

/// A member (Population and Values, no Sources) reads a record's history:
/// its versions and their values, never their source lineage, and no writer
/// from a call record the member may not read. An admin is told the action
/// and its verified actor. Neither is sent the call's effective input, which
/// the kernel stores as a plain value whatever it carries.
#[test]
fn a_member_reads_a_records_history_without_its_sources_or_the_calls_input() {
    let directory = tempfile::tempdir().unwrap();
    let mut cell = provisioned(&directory.path().join("a.sqlite"), &with_policy(&["admin"]));
    assert_eq!(
        cell.melt(MELT_ACTION, Some(&user("admin")), "h1").status,
        200
    );
    let history = format!("/v1/objects/{MELT}/h1/history");
    let read = |cell: &mut Cell, role: &str| {
        let response = cell.call("GET", &history, Some(&user(role)), "");
        assert_eq!(response.status, 200, "{role}: {}", response.body);
        serde_json::from_str::<Value>(&response.body).unwrap()
    };
    let member = read(&mut cell, "member");
    let versions = member["versions"].as_array().unwrap();
    assert_eq!(versions.len(), 1, "{member}");
    assert_eq!(versions[0]["values"]["id"], json!("h1"), "{member}");
    assert_eq!(
        versions[0]["writer"],
        json!({ "kind": "other" }),
        "{member}"
    );
    let admin = read(&mut cell, "admin");
    let writer = &admin["versions"][0]["writer"];
    assert_eq!(
        (&writer["kind"], &writer["actionId"]),
        (&json!("action"), &json!(MELT_ACTION)),
        "{admin}"
    );
    assert!(writer["actor"].is_string(), "{admin}");
    let mut fields: Vec<&str> = writer
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    fields.sort_unstable();
    assert_eq!(fields, ["actionId", "actor", "input", "kind"], "{admin}");
    assert_eq!(writer["input"], json!({}), "{admin}");
    // The lineage is still Sources': the member is refused it.
    let lineage = cell.call(
        "GET",
        &format!("/v1/objects/{MELT}/h1/lineage"),
        Some(&user("member")),
        "",
    );
    assert_ne!(lineage.status, 200, "{}", lineage.body);
}
