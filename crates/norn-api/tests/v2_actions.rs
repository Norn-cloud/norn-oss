//! `@norn/authoring/v2` actions on the host. ACTION-CATALOG-V2-1:
//! `GET /v1/actions` lists the installed v2 action as a form needs it.
//! ACTION-CATALOG-UI-1: a ledger-moving pin asks for a click, names its
//! refusal codes, and omits its unrestricted consumption.
//! APPROVAL-1: an approval gate parks a v2 call with nothing committed.
//! APPROVAL-INTENT-1: an approval binds the exact v2 commit; a changed intent
//! refuses, the approved one commits once, and its retry replays.
#![cfg(not(target_arch = "wasm32"))]

use norn_api::action_catalog::{ActionCatalogQuery, list_actions};
use norn_api::actions::{ActionAnswer, ActionQuery, call_action, decode_action_request};
use norn_api::authz::{AccessRequest, Authorizer, KernelAuthorizer, ReadCapability, read_denied};
use norn_api::question_routes::{QuestionRuntime, QuestionSnapshot};
use norn_api::{host::DevHost, refusal::Refusal, scope::CellScope};
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::flow_run::RunStarter;
use norn_cell::retained::{RetainedDefinition, RetainedDefinitionChange, RetainedLifecycle};
use norn_cell::{CellStore, CommitBatch, FactWriteRow, MAIN_WORLD, ObjectRecord, SqliteCell};
use norn_checker::metric::compute::QuestionPlan;
use norn_ir::{ActionRoot, ArtifactEnvelope, RuntimeObject as JsonObject};
use norn_kernel::action_commit::v2_exec::V2Policy;
use norn_kernel::{ActionAuthzRequest as Act, ActionDenial, ActionReadAuthzRequest as Read};
use norn_kernel::{ActionCall, ActionReadTypeAuthzRequest as ReadType};
use norn_kernel::{CellHost, DecisionTurn, FactEvent, FactKey, LogicalTime};
use norn_kernel::{Prepared, TypeCatalog, World};
use serde_json::{Value, json};

use super::action_cell::admitted_store;
use super::query_support::governed::GovernedCommit as _;

type Checked = Result<(), Box<dyn std::error::Error>>;
const SCOPE: &str = "org_demo/dev";
const CALL: &str = r#"{"input":{"ids":{"bin":"b1"},"input":{"qty":3}},"idempotencyKey":"k1"}"#;

fn demo_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    }
}

fn refused(Refusal { code, message, .. }: Refusal) -> Box<dyn std::error::Error> {
    format!("{code}: {message}").into()
}

/// Every caller is a verified, accountable picker; no question is disclosed.
struct Floor;
impl Authorizer for Floor {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        request.actor.map(|_| ()).ok_or_else(read_denied)
    }
    fn action(&self, _: &Act<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn action_read(&self, _: &Read<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn action_read_type(&self, _: &ReadType<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        let (subject, kind, table) = (actor.to_owned(), "user".into(), "stock.floor".into());
        Some(RunStarter {
            accountable_person: Some(subject.clone()),
            subject,
            actor_kind: kind,
            roles: vec!["picker".to_owned()],
            role_table: table,
        })
    }
}
impl<E: SqlEngine> QuestionRuntime<E> for Floor {
    fn plan(&self, _: &str) -> Result<QuestionPlan, Refusal> {
        Err(read_denied())
    }
    fn snapshot(
        &self,
        _: &CellStore<E>,
        _: &QuestionPlan,
        _: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        Err(read_denied())
    }
    fn access(
        &self,
        _: &CellScope,
        _: &str,
        _: &str,
        _: ReadCapability,
        _: Option<&ObjectRecord>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Err(read_denied())
    }
    fn min_disclosed_bucket(&self) -> usize {
        3
    }
    fn handle_key(&self) -> &[u8] {
        &[7; 32]
    }
}

/// The checker's stock fixture, admitted, with bin `b1` holding 10 (2 reserved).
fn stock() -> Result<(Vec<Value>, CellStore<NativeEngine>), Box<dyn std::error::Error>> {
    let path = include_str!("../../norn-checker/tests/fixtures/v2/stock.json");
    let documents: Vec<Value> = serde_json::from_str(path)?;
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.clone().into())?;
    let mut store = admitted_store(&documents, |model| {
        norn_api::action_admission::prepare_action_model_for(model, &artifacts)
    });
    let values = serde_json::from_value(json!({"on_hand": 10, "reserved": 2, "blocked": false}))?;
    let (object_type, key) = ("stock.Bin".into(), "b1".into());
    let writes = vec![FactWriteRow::Put {
        object_type,
        key,
        values,
    }];
    let (world, scope) = (MAIN_WORLD.to_owned(), SCOPE.to_owned());
    let batch = CommitBatch {
        world,
        scope,
        logical_time: 2,
        writes,
        ..CommitBatch::default()
    };
    store.commit(&batch)?;
    Ok((documents, store))
}

#[test]
fn the_catalog_lists_a_v2_action_and_its_approval_gate_parks_the_call() -> Checked {
    let (_, mut store) = stock()?;
    let active = store
        .read()
        .installed_definitions(None)?
        .ok_or("installed")?;
    let payload = json!({"action": "stock.pick", "decider": {"roles": ["admin"]}, "question": "Pick?", "risk": "high"});
    let (payload, lifecycle) = (payload.to_string(), RetainedLifecycle::Active);
    let definition = RetainedDefinition {
        kind: "approval".into(),
        id: "stock.pick_approval".into(),
        revision: 1,
        lifecycle,
        title: "stock.pick".into(),
        payload_sha256: norn_cell::retained::payload_sha256(&payload),
        payload,
        signoff: None,
        authority: None,
    };
    let change = RetainedDefinitionChange {
        definition,
        expected_revision: None,
    };
    let input = norn_cell::InstalledDefinitionInput {
        installed_at: active.installed_at.saturating_add(1),
        canonical_set: active.canonical_set,
        registry: active.registry,
        receipt_sha256: active.receipt_sha256,
        admission_receipt: active.admission_receipt,
        readmission: None,
        diff: json!({}),
        layout: None,
    };
    let model = store.model().clone();
    store.install_retained_definition(model, &input, Some(active.version), SCOPE, &change)?;
    let host = DevHost::from_store(store, demo_scope(), |command| command.payload.clone());
    let host = host.map_err(refused)?.with_authorizer(Floor);
    let (org_id, environment_id) = (Some("org_demo".to_owned()), Some("dev".to_owned()));
    let (object_kind, object_id) = (Some("stock.Bin".into()), None);
    let query = ActionCatalogQuery {
        org_id: org_id.clone(),
        environment_id: environment_id.clone(),
        object_kind,
        object_id,
    };
    let catalog = serde_json::to_value(list_actions(&host, &query, Some("p1")).map_err(refused)?)?;
    for (pointer, want) in [
        ("/items/0/actionId", json!("stock.pick")),
        ("/items/0/objectIdField", json!("ids.bin")),
        ("/items/0/effect", json!("upsert_input_object")),
        (
            "/items/0/inputSchema/properties/input/properties/qty/type",
            json!("integer"),
        ),
        ("/items/0/requiredConfirmation", json!("click")),
        (
            "/items/0/refusalCodes",
            json!(["stock.bin_blocked", "stock.short_pick"]),
        ),
    ] {
        assert_eq!(
            catalog.pointer(pointer),
            Some(&want),
            "{pointer} in {catalog}"
        );
    }
    assert_eq!(catalog.pointer("/items/0/consumption"), None);
    let query = ActionQuery {
        org_id,
        environment_id,
        version: None,
    };
    let request = decode_action_request(CALL).map_err(refused)?;
    let at = LogicalTime::from_millis(1_800_000_000_000);
    let answer = call_action(
        &host,
        &query,
        Some("p1"),
        "stock.pick",
        &request,
        &Floor,
        at,
    );
    let ActionAnswer::Pending(pending) = answer.map_err(refused)? else {
        return Err("a gated v2 call parks".into());
    };
    assert_eq!(pending.outcome, "pending");
    Ok(())
}

#[test]
fn an_approval_binds_the_exact_v2_commit_and_commits_it_once() -> Checked {
    let (documents, store) = stock()?;
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.clone().into())?;
    let policy = V2Policy::from_artifacts(&artifacts)?;
    let action = documents.get(1).and_then(|d| d.get("payload")).cloned();
    let action: ActionRoot = serde_json::from_value(action.ok_or("action")?)?;
    let model = store.model().clone();
    let types = TypeCatalog::new(model.object_types());
    let mut cell =
        SqliteCell::<FactEvent, JsonObject, JsonObject>::new(store, SCOPE, |_| JsonObject::new())?;
    let authorizer = KernelAuthorizer(&Floor, &demo_scope(), Some(&policy));
    let now = LogicalTime::from_millis(1_800_000_000_000);
    let turn = DecisionTurn {
        id: "turn-k1".into(),
        now,
        world: World::Main,
        consumes: None,
    };
    let mut call = ActionCall {
        action: &action,
        action_artifact_id: "stock.pick.action",
        action_version: "1.0.0",
        scope: [
            ("orgId".into(), "org_demo".into()),
            ("environmentId".into(), "dev".into()),
        ]
        .into(),
        actor: "p1".into(),
        approved_intent: None,
        input: serde_json::from_value(json!({"ids": {"bin": "b1"}, "input": {"qty": 3}}))?,
        idempotency_key: "k1".into(),
        object_type: None,
        trace: None,
        turn,
    };
    let bin = FactKey::new("stock.Bin", "b1");
    let before = cell.load(&bin)?;
    let prepared = norn_kernel::prepare_action_intent(&cell, &types, &call, &authorizer)?;
    let Prepared::Commit(intent) = prepared else {
        return Err("a v2 call reaches its commit point".into());
    };
    assert_eq!(cell.load(&bin)?, before, "preparing commits nothing");
    assert!(
        intent.writes.iter().any(|write| write.key == bin),
        "{:?}",
        intent.writes
    );
    let digest = intent.digest.as_str();
    for (approved, want, on_hand) in [
        ("sha256:another", "ApprovedIntentChanged", 10),
        (digest, "Committed", 7),
        (digest, "Replayed", 7),
    ] {
        call.approved_intent = Some(approved.to_owned());
        let outcome = norn_kernel::commit_action(&mut cell, &types, &call, &authorizer);
        assert!(
            format!("{outcome:?}").contains(want),
            "{approved}: {outcome:?}"
        );
        let row = cell.load(&bin)?.values.ok_or("bin")?;
        assert_eq!(
            row.get("on_hand"),
            Some(&serde_json::from_value(json!(on_hand))?)
        );
    }
    Ok(())
}

#[test]
#[rustfmt::skip]
#[allow(clippy::indexing_slicing, reason = "static stock.json fixture mutation")]
fn blind_write_escaping_declared_output_refuses_ifc_before_out_of_range_oracle() -> Checked {
    let ext = "norn.v2/1.0.0";
    let mut documents: Vec<Value> = serde_json::from_str(include_str!("../../norn-checker/tests/fixtures/v2/stock.json"))?;
    let markings = json!({"artifactId": "stock.markings.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": "markings", "namespace": "stock", "payload": {"entityVersion": "2.0", "markings": [{"id": "stock.secret", "label": "stock.secret", "severity": "high", "category": "stock", "mask": {"kind": "redacted"}}]}, "provenance": {"source": "authoring_sdk", "sourcePath": "fixtures/authoring_v2/stock/stock.ts"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
    let id_law = json!({"ruleId": "stock.bin.on_hand_id", "ruleVersion": "3", "body": "(slice.bin.on_hand == slice.bin.on_hand)", "params": {}, "output": {"kind": "bool"}, "slice": [{"key": "triggerObject", "name": "bin", "objectType": "stock.Bin"}], "program": {"params": [], "body": {"result": 1, "lets": [{"id": 0, "op": {"kind": "read", "path": {"alias": "bin", "property": "on_hand"}}, "ty": {"kind": "int", "lo": 0, "hi": 1_000_000}}, {"id": 1, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0}, "ty": {"kind": "bool"}}]}}});
    documents[0]["payload"]["objectType"]["properties"][1]["markings"] = json!(["stock.secret"]);
    documents[0]["payload"]["extensions"][ext]["ledgers"] = json!([]);
    documents[0]["payload"]["extensions"][ext]["object"]["invariants"] = json!([id_law]);
    documents[0]["payload"]["extensions"][ext]["object"]["properties"]["on_hand"]["markings"] = json!(["stock.secret"]);
    let mut esc_payload = documents[1]["payload"].clone();
    esc_payload["extensions"][ext]["quantityEffects"] = json!([]);
    esc_payload["extensions"][ext]["action"]["preconditions"] = json!([]);
    esc_payload["extensions"][ext]["action"]["refusals"] = json!([]);
    let esc_write = esc_payload["extensions"][ext]["action"]["writes"][0].clone();
    esc_payload["extensions"][ext]["action"]["writes"] = json!([esc_write]);
    let mut safe_payload = esc_payload.clone();
    let read0 = &esc_write["rule"]["program"]["body"]["lets"][0];
    safe_payload["extensions"][ext]["action"]["writes"][0]["rule"]["program"]["body"] = json!({"lets": [read0], "result": 0});
    documents[1]["payload"] = safe_payload.clone();
    documents.insert(0, markings);
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(documents.clone().into())?;
    let mut store = admitted_store(&documents, |model| norn_api::action_admission::prepare_action_model_for(model, &artifacts));
    let values = serde_json::from_value(json!({"on_hand": 10, "reserved": 2, "blocked": false}))?;
    store.commit(&CommitBatch { world: MAIN_WORLD.to_owned(), scope: SCOPE.to_owned(), logical_time: 2, writes: vec![FactWriteRow::Put { object_type: "stock.Bin".into(), key: "b1".into(), values }], ..CommitBatch::default() })?;
    let policy = V2Policy::from_artifacts(&artifacts)?;
    let model = store.model().clone();
    let types = TypeCatalog::new(model.object_types());
    let mut cell = SqliteCell::<FactEvent, JsonObject, JsonObject>::new(store, SCOPE, |_| JsonObject::new())?;
    let authorizer = KernelAuthorizer(&Floor, &demo_scope(), Some(&policy));
    for (key, payload, qty, want) in [("esc-in", &esc_payload, 3, "ifc.v2.uncleared"), ("esc-oor", &esc_payload, 20, "ifc.v2.uncleared"), ("safe", &safe_payload, 3, "Committed")] {
        let action: ActionRoot = serde_json::from_value(payload.clone())?;
        let turn = DecisionTurn { id: format!("turn-{key}"), now: LogicalTime::from_millis(1_800_000_000_000), world: World::Main, consumes: None };
        let call = ActionCall { action: &action, action_artifact_id: "stock.pick.action", action_version: "1.0.0", scope: [("orgId".into(), "org_demo".into()), ("environmentId".into(), "dev".into())].into(), actor: "p1".into(), approved_intent: None, input: serde_json::from_value(json!({"ids": {"bin": "b1"}, "input": {"qty": qty}}))?, idempotency_key: key.into(), object_type: None, trace: None, turn };
        let outcome = norn_kernel::commit_action(&mut cell, &types, &call, &authorizer);
        assert!(format!("{outcome:?}").contains(want), "{key}: {outcome:?}");
    }
    Ok(())
}
