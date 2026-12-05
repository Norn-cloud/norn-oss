//! SAVED VIEWS: end-to-end integration tests over real provisioned
//! tenant cells (`Tenant<NativeEngine>`) on two unrelated domains:
//!
//! 1. **Application Funnel (`funnel.Application`)**: issue's scenario
//!    ("Applications needing help" view, server-admitted Space/description/
//!    filter/sort/columns, CAS version conflict and confirmed-revision
//!    overwrite, record-drawer `/v1/actions` narrowing, retire & undo).
//! 2. **Equipment Fleet Tickets (`fleet.Ticket`)**: an unrelated domain proving
//!    zero domain coupling in saved views.

use crate::hosted::request as http_request;
use crate::hosted::{
    ISSUER, NOW, PROD_SCOPE as QUERY, bearer, file_tenant, jwks, prod_scope as scope,
};
use std::error::Error;
use std::path::Path;

use norn_api::provision::PROVISION_PATH;
use norn_cell::engine::NativeEngine;
use norn_cell_do::policy::DEMO_GRANTS;
use norn_cell_do::principal::TokenPrincipals;
use norn_cell_do::server::Response;
use norn_cell_do::tenant::Tenant;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

const HANDLE_KEY: [u8; 32] = [11; 32];

fn user(role: &str) -> String {
    bearer(
        "user",
        "org_a",
        role,
        &format!("user-{role}-of-org_a"),
        false,
    )
}

fn ptr<'a>(v: &'a Value, p: &str) -> TestResult<&'a Value> {
    v.pointer(p)
        .ok_or_else(|| format!("missing {p} in {v}").into())
}

fn ptr_u64(v: &Value, p: &str) -> TestResult<u64> {
    ptr(v, p)?
        .as_u64()
        .ok_or_else(|| format!("u64 {p} in {v}").into())
}

fn ptr_str<'a>(v: &'a Value, p: &str) -> TestResult<&'a str> {
    ptr(v, p)?
        .as_str()
        .ok_or_else(|| format!("str {p} in {v}").into())
}

fn ptr_arr<'a>(v: &'a Value, p: &str) -> TestResult<&'a [Value]> {
    ptr(v, p)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("arr {p} in {v}").into())
}

fn diag_ptrs(v: &Value) -> TestResult<Vec<&str>> {
    Ok(ptr_arr(v, "/diagnostics")?
        .iter()
        .filter_map(|d| d.pointer("/span/pointer").and_then(Value::as_str))
        .collect())
}

struct Cell {
    tenant: Tenant<NativeEngine>,
    tokens: TokenPrincipals,
    now: u64,
}

impl Cell {
    fn call(
        &mut self,
        method: &str,
        path: &str,
        extra: &str,
        auth: Option<&str>,
        body: &str,
    ) -> Response {
        let q = if extra.is_empty() {
            QUERY.to_owned()
        } else {
            format!("{QUERY}&{extra}")
        };
        self.tenant.handle(
            &self.tokens,
            &http_request(method, path, &q, auth, self.now, body),
        )
    }

    fn post(&mut self, path: &str, role: &str, body: &Value) -> (u16, Value) {
        let r = self.call("POST", path, "", Some(&user(role)), &body.to_string());
        (
            r.status,
            serde_json::from_str(&r.body).unwrap_or_else(|_| json!({ "raw": r.body })),
        )
    }

    fn get(&mut self, path: &str, extra: &str, role: &str) -> (u16, Value) {
        let r = self.call("GET", path, extra, Some(&user(role)), "");
        (
            r.status,
            serde_json::from_str(&r.body).unwrap_or_else(|_| json!({ "raw": r.body })),
        )
    }

    fn action(&mut self, id: &str, role: &str, input: &Value, key: &str) -> (u16, Value) {
        let body = json!({ "input": input, "idempotencyKey": key });
        self.post(&format!("/v1/actions/{id}"), role, &body)
    }

    fn admit_view(&mut self, id: &str, payload: &Value) -> (u16, Value) {
        self.post(
            "/v1/definitions:admit",
            "admin",
            &json!({ "kind": "view", "id": id, "payload": payload }),
        )
    }

    fn install_view(&mut self, id: &str, payload: &Value, ver: Option<u64>) -> (u16, Value) {
        let mut body = json!({ "kind": "view", "id": id, "payload": payload });
        if let (Some(v), Some(obj)) = (ver, body.as_object_mut()) {
            obj.insert("expectedVersion".to_owned(), json!(v));
        }
        self.post("/v1/definitions:install", "admin", &body)
    }
}

fn provisioned(path: &Path, artifacts: &[Value]) -> TestResult<Cell> {
    let (tenant, tokens) = file_tenant(path, &scope(), Some(&HANDLE_KEY))?;
    let mut cell = Cell {
        tenant,
        tokens,
        now: NOW,
    };
    let body = crate::hosted::submission(artifacts)?;
    let (status, resp) = cell.post(PROVISION_PATH, "owner", &body);
    assert_eq!(status, 200, "provision failed: {resp}");
    Ok(cell)
}

fn scope_json() -> Value {
    json!({ "orgId": "org_a", "environmentId": "prod" })
}

fn provenance() -> Value {
    json!({ "source": "authoring_sdk", "sourcePath": "tests/views.rs" })
}

fn policy_artifact(id: &str, ns: &str, res: &str, actions: &[&str]) -> Value {
    let pid = id.trim_end_matches(".policy");
    let mut acts = actions.to_vec();
    acts.push("norn.read");
    json!({"artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": "policy", "lifecycle": "active", "name": format!("{ns} access"), "namespace": ns, "payload": {"accessVersion": "0.1", "policyId": pid, "rules": [{"ruleId": "operators", "actions": acts, "resourceType": res, "scope": {"dimensions": ["org", "environment"]}, "allOf": [{"role": {"anyOf": ["admin", "member"]}}]}]}, "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"})
}

fn transition_action(
    (id, aid, title, ns): (&str, &str, &str, &str),
    (kind, ent, lc, tr): (&str, &str, &str, &str),
    acc: &Value,
) -> Value {
    json!({"artifactId": id, "dependencies": [{"artifactId": ent, "kind": "entity", "required": true, "version": "1.0.0"}], "irVersion": "0.1", "kind": "action", "lifecycle": "active", "name": title, "namespace": ns, "payload": {"actionId": aid, "title": title, "access": acc, "idempotent": true, "ledgered": true, "scopeRequired": ["orgId", "environmentId"], "inputSchema": {"type": "object", "additionalProperties": false, "required": ["id"], "properties": {"id": {"type": "string"}}}, "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}}, "writes": [{"entityKind": kind, "change": "modified"}], "effectProgram": {"kind": "fire_transition", "objectKind": kind, "objectIdField": "id", "entityArtifactId": ent, "entityArtifactVersion": "1.0.0", "lifecycle": lc, "transition": tr}}, "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"})
}

fn create_action(
    (id, aid, title, ns): (&str, &str, &str, &str),
    (kind, ent): (&str, &str),
    req: &[&str],
    props: &Value,
    acc: &Value,
) -> Value {
    json!({"artifactId": id, "dependencies": [{"artifactId": ent, "kind": "entity", "required": true, "version": "1.0.0"}], "irVersion": "0.1", "kind": "action", "lifecycle": "active", "name": title, "namespace": ns, "payload": {"actionId": aid, "title": title, "access": acc, "idempotent": true, "ledgered": true, "scopeRequired": ["orgId", "environmentId"], "inputSchema": {"type": "object", "additionalProperties": false, "required": req, "properties": props}, "outputSchema": {"type": "object", "additionalProperties": false, "required": ["id"], "properties": {"id": {"type": "string"}}}, "writes": [{"entityKind": kind, "change": "created"}], "effectProgram": {"kind": "upsert_input_object", "objectKind": kind, "objectIdField": "id", "entityArtifactId": ent, "entityArtifactVersion": "1.0.0", "writeMode": {"kind": "create_only"}}}, "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"})
}

fn entity_doc(id: &str, name: &str, ns: &str, ot: &Value) -> Value {
    json!({"artifactId": id, "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "active", "name": name, "namespace": ns, "payload": {"entityVersion": "2.0", "objectType": ot}, "provenance": provenance(), "scope": scope_json(), "version": "1.0.0"})
}

fn funnel_artifacts() -> TestResult<Vec<Value>> {
    let pid = "funnel.application.access.policy";
    let acc = json!({ "artifactId": pid, "version": "1.0.0" });
    let ot: Value = serde_json::from_str(
        r#"{"name":"funnel.Application","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"applicant_name","type":{"kind":"text"}},{"id":"stage","default":"started","type":{"kind":"enum","values":[{"value":"started"},{"value":"in_review"},{"value":"stalled"},{"value":"assisted"},{"value":"completed"}]}},{"id":"score","type":{"kind":"integer"}}],"lifecycles":[{"property":"stage","initial":["started"],"terminal":["completed"],"transitions":[{"id":"begin_review","from":["started"],"to":"in_review"},{"id":"mark_stalled","from":["started","in_review"],"to":"stalled"},{"id":"offer_assistance","from":["in_review","stalled"],"to":"assisted"},{"id":"complete","from":["in_review","assisted"],"to":"completed"}]}]}"#,
    )?;
    let entity = entity_doc("funnel.Application.entity", "Application", "funnel", &ot);
    let law: Value = serde_json::from_str(
        r#"{"artifactId":"funnel.assist_score_cap.law","dependencies":[{"artifactId":"funnel.Application.entity","kind":"entity","required":true,"version":"1.0.0"}],"irVersion":"0.1","kind":"law","lifecycle":"active","name":"Only applications below score 80 may receive assistance","namespace":"funnel","payload":{"id":"funnel.assist_score_cap","lawVersion":"0.1","modality":{"kind":"always"},"owner":"funnel","provenance":{"source":"authoring_sdk","sourcePath":"tests/views.rs"},"rationale":"High-scoring applications (>= 80) do not qualify for assisted triage.","response":{"kind":"predicate","expression":"self.stage != 'assisted' or self.score < 80"},"scope":{"objectTypes":["funnel.Application"],"root":{"id":"funnel.Application","kind":"entity"}},"severity":"error","subject":"funnel.Application"},"provenance":{"source":"authoring_sdk","sourcePath":"tests/views.rs"},"scope":{"orgId":"org_a","environmentId":"prod"},"version":"1.0.0"}"#,
    )?;
    let ent = ("funnel.Application", "funnel.Application.entity");
    let props = json!({"id": {"type": "string"}, "applicant_name": {"type": "string"}, "score": {"type": "integer"}});
    let create = create_action(
        (
            "funnel.application.create.action",
            "funnel.application.create",
            "Create application",
            "funnel",
        ),
        ent,
        &["id", "applicant_name", "score"],
        &props,
        &acc,
    );
    let tr = |id, aid, t, tr| {
        transition_action((id, aid, t, "funnel"), (ent.0, ent.1, "stage", tr), &acc)
    };
    let st = tr(
        "funnel.application.mark_stalled.action",
        "funnel.application.mark_stalled",
        "Mark stalled",
        "mark_stalled",
    );
    let asst = tr(
        "funnel.application.offer_assistance.action",
        "funnel.application.offer_assistance",
        "Offer assistance",
        "offer_assistance",
    );
    let acts = [
        "funnel.application.create",
        "funnel.application.mark_stalled",
        "funnel.application.offer_assistance",
    ];
    Ok(vec![
        entity,
        law,
        create,
        st,
        asst,
        policy_artifact(pid, "funnel", "funnel.Application", &acts),
    ])
}

fn fleet_artifacts() -> TestResult<Vec<Value>> {
    let pid = "fleet.ticket.access.policy";
    let acc = json!({ "artifactId": pid, "version": "1.0.0" });
    let ot: Value = serde_json::from_str(
        r#"{"name":"fleet.Ticket","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"asset_code","type":{"kind":"text"}},{"id":"status","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"waiting_parts"},{"value":"escalated"},{"value":"closed"}]}},{"id":"downtime_hours","type":{"kind":"integer"}}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"transitions":[{"id":"wait_parts","from":["open"],"to":"waiting_parts"},{"id":"escalate","from":["open","waiting_parts"],"to":"escalated"},{"id":"close","from":["open","waiting_parts","escalated"],"to":"closed"}]}]}"#,
    )?;
    let entity = entity_doc("fleet.Ticket.entity", "Fleet ticket", "fleet", &ot);
    let ent = ("fleet.Ticket", "fleet.Ticket.entity");
    let props = json!({"id": {"type": "string"}, "asset_code": {"type": "string"}, "downtime_hours": {"type": "integer"}});
    let create = create_action(
        (
            "fleet.ticket.create.action",
            "fleet.ticket.create",
            "Create ticket",
            "fleet",
        ),
        ent,
        &["id", "asset_code", "downtime_hours"],
        &props,
        &acc,
    );
    let tr = |id, aid, t, tr| {
        transition_action((id, aid, t, "fleet"), (ent.0, ent.1, "status", tr), &acc)
    };
    let wait = tr(
        "fleet.ticket.wait_parts.action",
        "fleet.ticket.wait_parts",
        "Mark waiting parts",
        "wait_parts",
    );
    let esc = tr(
        "fleet.ticket.escalate.action",
        "fleet.ticket.escalate",
        "Escalate ticket",
        "escalate",
    );
    let acts = [
        "fleet.ticket.create",
        "fleet.ticket.wait_parts",
        "fleet.ticket.escalate",
    ];
    Ok(vec![
        entity,
        create,
        wait,
        esc,
        policy_artifact(pid, "fleet", "fleet.Ticket", &acts),
    ])
}

fn seed_funnel(cell: &mut Cell, entries: &[(&str, &str, i64)], stall: &[&str]) {
    for (id, name, score) in entries {
        let inp = json!({ "id": id, "applicant_name": name, "score": score });
        let (st, r) = cell.action(
            "funnel.application.create",
            "admin",
            &inp,
            &format!("create-{id}"),
        );
        assert_eq!(st, 200, "{r}");
    }
    for id in stall {
        let (st, r) = cell.action(
            "funnel.application.mark_stalled",
            "admin",
            &json!({ "id": id }),
            &format!("stall-{id}"),
        );
        assert_eq!(st, 200, "{r}");
    }
}

fn assert_retire_and_undo(cell: &mut Cell, id: &str, payload: &Value, expected: u64) -> TestResult {
    let (st, ret) = cell.post(
        &format!("/v1/definitions/{id}:retire"),
        "admin",
        &json!({ "expectedVersion": expected }),
    );
    assert_eq!(st, 200, "{ret}");
    let rv = ptr_u64(&ret, "/version")?;
    let (st, res) = cell.install_view(id, payload, Some(rv));
    assert_eq!(st, 200, "{res}");
    assert_eq!(ptr_u64(&res, "/version")?, rv.saturating_add(1));
    Ok(())
}

fn assert_drawer_narrows(cell: &mut Cell, id: &str) -> TestResult {
    let q = format!("objectKind=funnel.Application&objectId={id}");
    let has_offer = |v: &Value| -> TestResult<bool> {
        Ok(ptr_arr(v, "/items")?.iter().any(|a| {
            a.get("actionId").and_then(Value::as_str) == Some("funnel.application.offer_assistance")
        }))
    };
    let (st, before) = cell.get("/v1/actions", &q, "admin");
    assert_eq!(st, 200, "{before}");
    assert!(
        has_offer(&before)?,
        "stalled row should offer offer_assistance: {before}"
    );
    let (st, assisted) = cell.action(
        "funnel.application.offer_assistance",
        "admin",
        &json!({ "id": id }),
        &format!("assist-{id}"),
    );
    assert_eq!(st, 200, "{assisted}");
    let (st, single) = cell.get(&format!("/v1/objects/funnel.Application/{id}"), "", "admin");
    assert_eq!(st, 200, "{single}");
    assert_eq!(ptr_str(&single, "/values/stage")?, "assisted");
    assert!(single.get("offers").is_none(), "{single}");
    let (st, after) = cell.get("/v1/actions", &q, "admin");
    assert_eq!(st, 200, "{after}");
    assert!(
        !has_offer(&after)?,
        "assisted row should no longer offer offer_assistance: {after}"
    );
    Ok(())
}

fn assert_cas_overwrite(cell: &mut Cell, id: &str, v1: u64, updated: &Value) -> TestResult<u64> {
    let (st, conflict) = cell.install_view(id, updated, None);
    assert_eq!(st, 409, "{conflict}");
    assert_eq!(ptr_str(&conflict, "/code")?, "definition.version_conflict");
    let (st, cur) = cell.get(&format!("/v1/definitions/{id}"), "", "admin");
    assert_eq!(st, 200, "{cur}");
    let cv = ptr_u64(&cur, "/version")?;
    assert_eq!(cv, v1);
    let (st, over) = cell.install_view(id, updated, Some(cv));
    assert_eq!(st, 200, "{over}");
    let v2 = ptr_u64(&over, "/version")?;
    assert_eq!(v2, v1.saturating_add(1));
    Ok(v2)
}

#[test]
fn saved_view_admits_space_columns_cas_overwrite_and_retire_undo() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = provisioned(&dir.path().join("funnel.sqlite"), &funnel_artifacts()?)?;

    let bad = json!({"title": "Bad columns view", "objectType": "funnel.Application", "columns": ["score", "score"], "rowActions": ["funnel.application.offer_assistance"]});
    let (st, adm) = cell.admit_view("studio.view.funnel_application.bad", &bad);
    assert_eq!(st, 200, "{adm}");
    assert_eq!(ptr(&adm, "/admitted")?, &json!(false));
    let ptrs = diag_ptrs(&adm)?;
    assert!(
        ptrs.contains(&"/columns/1") && ptrs.contains(&"/rowActions"),
        "{adm}"
    );

    let payload: Value = serde_json::from_str(
        r#"{"title":"Applications needing help","description":"Stalled applications whose score is below 60.","space":"Operations","objectType":"funnel.Application","filter":{"all":[{"property":"stage","op":"eq","value":"stalled"},{"property":"score","op":"lt","value":"60"}]},"sort":"score:asc","columns":["score","applicant_name","stage"]}"#,
    )?;
    let vid = "studio.view.funnel_application.needing_help";
    let (st, adm) = cell.admit_view(vid, &payload);
    assert_eq!(st, 200, "{adm}");
    assert_eq!(ptr(&adm, "/admitted")?, &json!(true));
    assert!(ptr_str(&adm, "/restatement")?.contains("Operations"));

    let (st, inst) = cell.install_view(vid, &payload, None);
    assert_eq!(st, 200, "{inst}");
    let v1 = ptr_u64(&inst, "/version")?;

    let mut updated = payload;
    if let Some(obj) = updated.as_object_mut() {
        obj.insert("description".to_owned(), json!("Confirmed CAS update."));
    }
    let v2 = assert_cas_overwrite(&mut cell, vid, v1, &updated)?;

    seed_funnel(
        &mut cell,
        &[
            ("app-1", "Ada", 42),
            ("app-2", "Ben", 85),
            ("app-3", "Cid", 30),
        ],
        &["app-1", "app-2"],
    );
    let qs = form_urlencoded::Serializer::new(String::new())
        .append_pair("filter", r#"{"all":[{"property":"stage","op":"eq","value":"stalled"},{"property":"score","op":"lt","value":"60"}]}"#)
        .append_pair("sort", "score:asc")
        .finish();
    let (st, page) = cell.get("/v1/objects/funnel.Application", &qs, "admin");
    assert_eq!(st, 200, "{page}");
    assert_eq!(ptr_arr(&page, "/records")?.len(), 1, "{page}");
    assert_eq!(ptr_str(&page, "/records/0/id")?, "app-1");
    assert!(ptr(&page, "/records/0")?.get("offers").is_none(), "{page}");

    assert_drawer_narrows(&mut cell, "app-1")?;
    assert_retire_and_undo(&mut cell, vid, &updated, v2)
}

#[test]
fn unrelated_fleet_domain_views_work_identically() -> TestResult {
    let dir = tempfile::tempdir()?;
    let mut cell = provisioned(&dir.path().join("fleet.sqlite"), &fleet_artifacts()?)?;

    let payload: Value = serde_json::from_str(
        r#"{"title":"Urgent fleet tickets","space":"Fleet Ops","objectType":"fleet.Ticket","filter":{"all":[{"property":"status","op":"eq","value":"waiting_parts"},{"property":"downtime_hours","op":"gt","value":"24"}]},"sort":"downtime_hours:desc","columns":["downtime_hours","asset_code","status"]}"#,
    )?;
    let vid = "studio.view.fleet_ticket.urgent";
    let (st, inst) = cell.install_view(vid, &payload, None);
    assert_eq!(st, 200, "{inst}");
    let v1 = ptr_u64(&inst, "/version")?;

    let (st, read) = cell.get(&format!("/v1/definitions/{vid}"), "", "admin");
    assert_eq!(st, 200, "{read}");
    assert_eq!(
        ptr(&read, "/payload/columns")?,
        &json!(["downtime_hours", "asset_code", "status"])
    );
    assert_eq!(ptr_str(&read, "/payload/space")?, "Fleet Ops");

    for (id, asset, hours) in [("tkt-1", "CRANE-07", 36), ("tkt-2", "PUMP-12", 8)] {
        let inp = json!({ "id": id, "asset_code": asset, "downtime_hours": hours });
        let (st, r) = cell.action(
            "fleet.ticket.create",
            "admin",
            &inp,
            &format!("create-{id}"),
        );
        assert_eq!(st, 200, "{r}");
        let (st, r) = cell.action(
            "fleet.ticket.wait_parts",
            "admin",
            &json!({ "id": id }),
            &format!("wait-{id}"),
        );
        assert_eq!(st, 200, "{r}");
    }

    let (st, page) = cell.get(
        "/v1/objects/fleet.Ticket",
        "sort=downtime_hours:desc",
        "admin",
    );
    assert_eq!(st, 200, "{page}");
    assert_eq!(ptr_str(&page, "/records/0/id")?, "tkt-1");
    assert!(ptr(&page, "/records/0")?.get("offers").is_none(), "{page}");

    let (st, esc) = cell.action(
        "fleet.ticket.escalate",
        "admin",
        &json!({ "id": "tkt-1" }),
        "escalate-tkt-1",
    );
    assert_eq!(st, 200, "{esc}");
    let (st, obj) = cell.get("/v1/objects/fleet.Ticket/tkt-1", "", "admin");
    assert_eq!(st, 200, "{obj}");
    assert_eq!(ptr_str(&obj, "/values/status")?, "escalated");
    assert!(obj.get("offers").is_none(), "{obj}");

    assert_retire_and_undo(&mut cell, vid, &payload, v1)
}

fn seeded_legacy_views_cell(legacy_views: &[(&str, &str, &Value)]) -> TestResult<Cell> {
    use norn_cell::InstalledDefinitionInput;
    use norn_cell::retained::{
        RetainedDefinition, RetainedDefinitionChange, RetainedLifecycle, payload_sha256,
    };
    use norn_cell_do::analytics;

    let cell_scope = scope();
    let mut opened = analytics::provision(NativeEngine::open_in_memory()?, &cell_scope)?;
    for &(id, title, payload) in legacy_views {
        let active = opened
            .store
            .read()
            .installed_definitions(None)?
            .ok_or("missing defs")?;
        let canonical = String::from_utf8(
            norn_ir::RuntimeValue::from_json_text(serde_json::to_vec(payload)?)?
                .canonical_json()?,
        )?;
        let change = RetainedDefinitionChange {
            definition: RetainedDefinition {
                kind: "view".to_owned(),
                id: id.to_owned(),
                revision: 1,
                lifecycle: RetainedLifecycle::Active,
                title: title.to_owned(),
                payload_sha256: payload_sha256(&canonical),
                payload: canonical,
                signoff: None,
                authority: None,
            },
            expected_revision: None,
        };
        let input = InstalledDefinitionInput {
            canonical_set: active.canonical_set,
            registry: active.registry,
            receipt_sha256: active.receipt_sha256,
            admission_receipt: active.admission_receipt,
            readmission: None,
            diff: json!({ "added": [], "removed": [], "changed": [], "narrowing": [] }),
            installed_at: active.installed_at,
            layout: None,
        };
        let model = opened.store.model().clone();
        opened.store.install_retained_definition(
            model,
            &input,
            Some(active.version),
            &cell_scope.key(),
            &change,
        )?;
    }
    let tenant = Tenant::seeded(cell_scope.clone(), &DEMO_GRANTS, opened.store, None)?
        .with_receipt_handles(Some(&HANDLE_KEY))?;
    let tokens = TokenPrincipals::new(ISSUER, &jwks(), cell_scope, tenant.caller(), NOW)
        .map_err(|r| format!("{r:?}"))?;
    Ok(Cell {
        tenant,
        tokens,
        now: NOW,
    })
}

#[test]
fn legacy_duplicate_column_view_retires_restores_and_edits_while_new_writes_refuse() -> TestResult {
    use norn_cell_do::analytics;

    let vid = "studio.view.legacy_dupes";
    let legacy = json!({"title": "Legacy duplicate columns", "objectType": analytics::TYPE, "columns": ["metal", "metal", "input"]});
    let mut cell = seeded_legacy_views_cell(&[(vid, "Legacy duplicate columns", &legacy)])?;
    assert_retire_and_undo(&mut cell, vid, &legacy, 1)?;

    let mut renamed = legacy.clone();
    if let Some(obj) = renamed.as_object_mut() {
        obj.insert(
            "title".to_owned(),
            json!("Legacy duplicate columns (renamed)"),
        );
        obj.insert("space".to_owned(), json!("Operations"));
    }
    let (st, adm) = cell.admit_view(vid, &renamed);
    assert_eq!(st, 200, "{adm}");
    assert_eq!(ptr(&adm, "/admitted")?, &json!(true));
    let (st, inst) = cell.install_view(vid, &renamed, Some(3));
    assert_eq!(st, 200, "{inst}");
    assert_eq!(ptr_u64(&inst, "/version")?, 4);

    let bad = json!({"title": "Legacy duplicate columns (changed cols)", "objectType": analytics::TYPE, "columns": ["metal", "metal", "loss"]});
    let (st, refd) = cell.install_view(vid, &bad, Some(4));
    assert_eq!(st, 422, "{refd}");
    assert!(diag_ptrs(&refd)?.contains(&"/columns/1"), "{refd}");

    let clean = json!({"title": "Legacy duplicate columns (cleaned)", "objectType": analytics::TYPE, "columns": ["metal", "input"]});
    let (st, cln) = cell.install_view(vid, &clean, Some(4));
    assert_eq!(st, 200, "{cln}");
    assert_eq!(ptr_u64(&cln, "/version")?, 5);
    let (st, re_ref) = cell.install_view(vid, &legacy, Some(5));
    assert_eq!(st, 422, "{re_ref}");
    assert!(diag_ptrs(&re_ref)?.contains(&"/columns/1"), "{re_ref}");

    let (st, fresh) = cell.install_view("studio.view.fresh_dupes", &legacy, None);
    assert_eq!(st, 422, "{fresh}");
    assert!(diag_ptrs(&fresh)?.contains(&"/columns/1"), "{fresh}");
    Ok(())
}

#[test]
fn legacy_over_column_limit_view_retires_restores_and_edits_while_new_writes_refuse() -> TestResult
{
    use norn_cell_do::analytics;

    let vid = "studio.view.legacy_many";
    let legacy = json!({"title": "Legacy wide columns", "objectType": analytics::TYPE, "columns": vec!["metal"; 65]});
    let mut cell = seeded_legacy_views_cell(&[(vid, "Legacy wide columns", &legacy)])?;
    assert_retire_and_undo(&mut cell, vid, &legacy, 1)?;

    let mut renamed = legacy.clone();
    if let Some(obj) = renamed.as_object_mut() {
        obj.insert("title".to_owned(), json!("Legacy wide columns (renamed)"));
    }
    let (st, adm) = cell.admit_view(vid, &renamed);
    assert_eq!(st, 200, "{adm}");
    assert_eq!(ptr(&adm, "/admitted")?, &json!(true));
    let (st, inst) = cell.install_view(vid, &renamed, Some(3));
    assert_eq!(st, 200, "{inst}");
    assert_eq!(ptr_u64(&inst, "/version")?, 4);

    let wider = json!({"title": "Legacy wide columns (wider)", "objectType": analytics::TYPE, "columns": vec!["metal"; 66]});
    let (st, refd) = cell.install_view(vid, &wider, Some(4));
    assert_eq!(st, 422, "{refd}");
    assert!(diag_ptrs(&refd)?.contains(&"/columns"), "{refd}");

    let (st, fresh) = cell.install_view("studio.view.fresh_many", &legacy, None);
    assert_eq!(st, 422, "{fresh}");
    assert!(diag_ptrs(&fresh)?.contains(&"/columns"), "{fresh}");
    Ok(())
}
