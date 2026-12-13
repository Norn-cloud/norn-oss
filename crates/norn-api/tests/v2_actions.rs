//! Governed v2 action calls.
//! APPROVAL-INTENT-1: an approval binds the exact v2 commit; a changed intent
//! refuses, the approved one commits once, and its retry replays.
#![cfg(not(target_arch = "wasm32"))]

use hegel::generators as gs;
use norn_api::authz::{AccessRequest, Authorizer, KernelAuthorizer, ReadCapability, read_denied};
use norn_api::question_routes::{QuestionRuntime, QuestionSnapshot};
use norn_api::{refusal::Refusal, scope::CellScope};
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::flow_run::RunStarter;
use norn_cell::{CommitBatch, FactWriteRow, HostStore, MAIN_WORLD, ObjectRecord, SqliteCell};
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

#[rustfmt::skip]
pub(super) fn demo_scope() -> CellScope { CellScope { org_id: "org_demo".into(), environment_id: "dev".into() } }
#[rustfmt::skip]
pub(super) fn refused(Refusal { code, message, .. }: Refusal) -> Box<dyn std::error::Error> { format!("{code}: {message}").into() }

/// Every caller is a verified, accountable picker; no question is disclosed.
pub(super) struct Floor;
#[rustfmt::skip]
impl Authorizer for Floor {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> { request.actor.map(|_| ()).ok_or_else(read_denied) }
    fn action(&self, _: &Act<'_>) -> Result<(), ActionDenial> { Ok(()) }
    fn action_read(&self, _: &Read<'_>) -> Result<(), ActionDenial> { Ok(()) }
    fn action_read_type(&self, _: &ReadType<'_>) -> Result<(), ActionDenial> { Ok(()) }
    fn verified_principal(&self, actor: &str) -> Option<RunStarter> {
        let (subject, kind, table) = (actor.to_owned(), "user".into(), "stock.floor".into());
        Some(RunStarter { accountable_person: Some(subject.clone()), subject, actor_kind: kind, roles: vec!["picker".to_owned()], role_table: table })
    }
}
#[rustfmt::skip]
impl<E: SqlEngine> QuestionRuntime<E> for Floor {
    fn plan(&self, _: &str) -> Result<QuestionPlan, Refusal> { Err(read_denied()) }
    fn snapshot(&self, _: &HostStore<E>, _: &QuestionPlan, _: &str) -> Result<QuestionSnapshot, Refusal> { Err(read_denied()) }
    fn access(&self, _: &CellScope, _: &str, _: &str, _: ReadCapability, _: Option<&ObjectRecord>) -> Result<norn_kernel::authz::AccessRequest, Refusal> { Err(read_denied()) }
    fn min_disclosed_bucket(&self) -> usize { 3 }
    fn handle_key(&self) -> &[u8] { &[7; 32] }
}

type StockCell = SqliteCell<FactEvent, JsonObject, JsonObject>;
#[rustfmt::skip]
fn stock(docs: &[Value], bins: &[(&str, i64, i64)]) -> Result<(V2Policy, norn_cell::Model, StockCell), Box<dyn std::error::Error>> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.to_vec().into())?;
    let mut store = admitted_store(docs, |model| norn_api::action_admission::prepare_action_model_for(model, &artifacts));
    let mut writes = vec![];
    for &(key, on_hand, reserved) in bins {
        let values = serde_json::from_value(json!({"on_hand":on_hand,"reserved":reserved,"blocked":false}))?;
        writes.push(FactWriteRow::Put { object_type: "stock.Bin".into(), key: key.into(), values });
    }
    store.commit(&CommitBatch { world: MAIN_WORLD.to_owned(), scope: SCOPE.to_owned(), logical_time: 2, writes, ..CommitBatch::default() })?;
    Ok((V2Policy::from_artifacts(&artifacts)?, store.model().clone(), StockCell::new(store, SCOPE, |_| JsonObject::new())?))
}

const NOW: u64 = 1_800_000_000_000;

fn action_call<'a>(
    action: &'a ActionRoot,
    action_artifact_id: &'a str,
    key: &str,
    now: u64,
    input: Value,
) -> serde_json::Result<ActionCall<'a>> {
    let turn = DecisionTurn {
        id: format!("turn-{key}-{now}"),
        now: LogicalTime::from_millis(now),
        world: World::Main,
        consumes: None,
    };
    let scope = [("orgId", "org_demo"), ("environmentId", "dev")];
    Ok(ActionCall {
        action,
        action_artifact_id,
        action_version: "1.0.0",
        scope: scope.map(|(k, v)| (k.into(), v.into())).into(),
        actor: "p1".into(),
        approved_intent: None,
        input: serde_json::from_value(input)?,
        idempotency_key: key.into(),
        object_type: None,
        trace: None,
        turn,
    })
}

#[hegel::test(crate::hegel_cases(6))]
fn link_only_commit_checks_the_pending_peer_and_coverage(tc: hegel::TestCase) {
    let generated = tc.draw(gs::from_regex("pick-[a-z]{4,10}"));
    let check = || -> Checked {
        let (ext, now) = ("norn.v2/1.0.0", NOW);
        let mut docs: Vec<Value> = serde_json::from_str(include_str!(
            "../../norn-checker/tests/fixtures/v2/stock.json"
        ))?;
        let entity = &mut docs.first_mut().ok_or("bin")?["payload"];
        entity["objectType"]["links"] =
            json!([{"id":"peer","target":"stock.Bin","cardinality":{"from":"many","to":"one"}}]);
        let mut peer_law = entity["objectType"]["invariants"][0]["rule"].take();
        entity["objectType"]["invariants"] = json!([]);
        let def = &mut entity["extensions"][ext];
        def["object"]["links"]["peer"] = json!({"target":"stock.Bin","cardinality":"optional"});
        peer_law["program"]["body"]["lets"][1]["op"]["path"]["hops"] = json!(["peer"]);
        peer_law["onUnknown"] = json!("require_approval");
        peer_law["ruleId"] = json!("stock.bin.reserved_within_on_hand");
        def["laws"] = json!([peer_law]);
        def["ledgers"][0]["law"]["onUnknown"] = json!("require_approval");
        let payload = &mut docs.get_mut(1).ok_or("pick")?["payload"];
        let action = &mut payload["extensions"][ext]["action"];
        for field in ["writes", "preconditions", "refusals"] {
            action[field] = json!([]);
        }
        action["contract"]["bindings"]
            .as_array_mut()
            .ok_or("pins")?
            .push(json!({"mode":"pin","name":"peer","objectType":"stock.Bin"}));
        action["linkWrites"] = json!([{"alias":"bin","link":"peer","targetBinding":"peer"}]);
        payload["extensions"][ext]["quantityEffects"] = json!([]);
        let action: ActionRoot = serde_json::from_value(payload.clone())?;
        let complete =
            |lag| json!({"completeFor": {"asOf": now.saturating_sub(lag), "maxLagMs": 5}});
        for (coverage, expected) in [
            (complete(5), Some("ok")),
            (complete(6), None),
            (json!({"coverage": "partial"}), None),
        ] {
            let mut docs = docs.clone();
            let mut connector: Value = serde_json::from_str(include_str!(
                "../../../fixtures/ir/retail-inventory.connector.json"
            ))?;
            let mapping = &mut connector["payload"]["mappings"][0];
            mapping["targetObjectKind"] = json!("stock.Bin");
            mapping
                .as_object_mut()
                .ok_or("mapping")?
                .extend(coverage.as_object().ok_or("coverage")?.clone());
            docs.push(connector);
            let (policy, model, mut cell) =
                stock(&docs, &[("b1", 10, 2), ("ok", 5, 0), ("bad", 1, 0)])?;
            let types = TypeCatalog::new(model.object_types());
            let authorizer = KernelAuthorizer(&Floor, &demo_scope(), Some(&policy));
            let bin = FactKey::new("stock.Bin", "b1");
            let before = cell.load(&bin)?;
            for (peer, want) in [
                ("ok", expected.is_none().then_some("law.needs_approval")),
                ("bad", Some("stock.bin.reserved_within_on_hand")),
            ] {
                let input = json!({"ids": {"bin": "b1", "peer": peer}, "input": {"qty": 3}});
                let key = format!("{generated}-{peer}");
                let call = action_call(&action, "stock.pick.action", &key, now, input)?;
                match norn_kernel::commit_action(&mut cell, &types, &call, &authorizer) {
                    Ok(norn_kernel::ActionOutcome::Committed { .. }) => assert_eq!(want, None),
                    Err(norn_kernel::ActionRefusal::V2Domain { refusal, .. }) => assert_eq!(
                        Some(refusal.code.as_str()),
                        want,
                        "{coverage} {peer} {refusal:?}"
                    ),
                    other => return Err(format!("{coverage} {peer}: {other:?}").into()),
                }
                assert_eq!(cell.load(&bin)?, before);
                let links = cell
                    .read_link_targets(&bin, "peer", 10, 4096)?
                    .ok_or("links")?;
                assert_eq!(
                    links.into_iter().map(|l| l.key.target).collect::<Vec<_>>(),
                    expected
                        .map(|id| FactKey::new("stock.Bin", id))
                        .into_iter()
                        .collect::<Vec<_>>()
                );
            }
        }
        Ok(())
    };
    check().expect("boundary law");
}

#[hegel::test(crate::hegel_cases(6))]
fn an_approval_binds_the_exact_v2_commit_and_commits_it_once(tc: hegel::TestCase) {
    let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
    let check = || -> Checked {
        let documents: Vec<Value> = serde_json::from_str(include_str!(
            "../../norn-checker/tests/fixtures/v2/stock.json"
        ))?;
        let action: ActionRoot =
            serde_json::from_value(documents.get(1).ok_or("action")?["payload"].clone())?;
        let (policy, model, mut cell) = stock(&documents, &[("b1", 10, 2)])?;
        let types = TypeCatalog::new(model.object_types());
        let authorizer = KernelAuthorizer(&Floor, &demo_scope(), Some(&policy));
        let input = json!({"ids": {"bin": "b1"}, "input": {"qty": 3}});
        let mut call = action_call(&action, "stock.pick.action", &generated, NOW, input)?;
        let bin = FactKey::new("stock.Bin", "b1");
        let before = cell.load(&bin)?;
        let Prepared::Commit(intent) =
            norn_kernel::prepare_action_intent(&cell, &types, &call, &authorizer)?
        else {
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
            let debug = format!("{outcome:?}");
            assert!(debug.contains(want), "{approved}: {debug}");
            let stored = cell.load(&bin)?.values.ok_or("bin")?;
            let on_hand = serde_json::from_value(json!(on_hand))?;
            assert_eq!(stored.get("on_hand"), Some(&on_hand));
        }
        Ok(())
    };
    check().expect("boundary law");
}

#[allow(
    clippy::indexing_slicing,
    reason = "static stock.json fixture mutation"
)]
#[hegel::test(crate::hegel_cases(6))]
fn blind_write_escaping_declared_output_refuses_ifc_before_out_of_range_oracle(
    tc: hegel::TestCase,
) {
    let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
    let check = || -> Checked {
        let ext = "norn.v2/1.0.0";
        let mut documents: Vec<Value> = serde_json::from_str(include_str!(
            "../../norn-checker/tests/fixtures/v2/stock.json"
        ))?;
        let markings = json!({"artifactId": "stock.markings.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": "markings", "namespace": "stock", "payload": {"entityVersion": "2.0", "markings": [{"id": "stock.secret", "label": "stock.secret", "severity": "high", "category": "stock", "mask": {"kind": "redacted"}}]}, "provenance": {"source": "authoring_sdk", "sourcePath": "fixtures/authoring_v2/stock/stock.ts"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
        let id_law = json!({"ruleId": "stock.bin.on_hand_id", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"}, "slice": [{"key": "triggerObject", "name": "bin", "objectType": "stock.Bin"}], "program": {"params": [], "body": {"result": 1, "lets": [{"id": 0, "op": {"kind": "read", "path": {"alias": "bin", "property": "on_hand"}}, "ty": {"kind": "int", "lo": 0, "hi": 1_000_000}}, {"id": 1, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 0}, "ty": {"kind": "bool"}}]}}});
        documents[0]["payload"]["objectType"]["properties"][1]["markings"] =
            json!(["stock.secret"]);
        documents[0]["payload"]["extensions"][ext]["ledgers"] = json!([]);
        documents[0]["payload"]["objectType"]["invariants"] = json!([]);
        documents[0]["payload"]["extensions"][ext]["laws"] = json!([id_law]);
        documents[0]["payload"]["extensions"][ext]["object"]["properties"]["on_hand"]["markings"] =
            json!(["stock.secret"]);
        let mut esc_payload = documents[1]["payload"].clone();
        esc_payload["extensions"][ext]["quantityEffects"] = json!([]);
        for field in ["preconditions", "refusals"] {
            esc_payload["extensions"][ext]["action"][field] = json!([]);
        }
        esc_payload["extensions"][ext]["action"]["writes"]
            .as_array_mut()
            .ok_or("writes")?
            .truncate(1);
        let mut safe_payload = esc_payload.clone();
        let read0 = &esc_payload["extensions"][ext]["action"]["writes"][0]["rule"]["program"]["body"]
            ["lets"][0];
        safe_payload["extensions"][ext]["action"]["writes"][0]["rule"]["program"]["body"] =
            json!({"lets": [read0], "result": 0});
        documents[1]["payload"] = safe_payload.clone();
        documents.insert(0, markings);
        let (policy, model, mut cell) = stock(&documents, &[("b1", 10, 2)])?;
        let types = TypeCatalog::new(model.object_types());
        let authorizer = KernelAuthorizer(&Floor, &demo_scope(), Some(&policy));
        for (key, payload, qty, want) in [
            (generated.as_str(), &esc_payload, 3, "ifc.v2.uncleared"),
            ("esc-oor", &esc_payload, 20, "ifc.v2.uncleared"),
            ("safe", &safe_payload, 3, "Committed"),
        ] {
            let action: ActionRoot = serde_json::from_value(payload.clone())?;
            let input = json!({"ids": {"bin": "b1"}, "input": {"qty": qty}});
            let call = action_call(&action, "stock.pick.action", key, NOW, input)?;
            let outcome = norn_kernel::commit_action(&mut cell, &types, &call, &authorizer);
            assert!(format!("{outcome:?}").contains(want), "{key}: {outcome:?}");
        }
        Ok(())
    };
    check().expect("boundary law");
}

#[allow(
    clippy::indexing_slicing,
    reason = "table-driven v2 naming-series assertions"
)]
#[hegel::test(crate::hegel_cases(6))]
fn v2_naming_series_allocates_monotonically_and_rolls_back_on_refusal(tc: hegel::TestCase) {
    let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
    let check = || -> Checked {
        let ext = "norn.v2/1.0.0";
        let (amt_ty, num_ty) = (
            json!({"kind": "int", "lo": 0, "hi": 1_000_000}),
            json!({"kind": "text", "maxBytes": 64}),
        );
        let inv_law = json!({"ruleId": "billing.invoice.number_nonempty", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"}, "slice": [{"key": "triggerObject", "name": "inv", "objectType": "billing.Invoice"}], "program": {"params": [], "body": {"result": 3, "lets": [{"id": 0, "ty": num_ty, "op": {"kind": "read", "path": {"alias": "inv", "property": "number"}}}, {"id": 1, "ty": {"kind": "int", "lo": 0, "hi": 64}, "op": {"kind": "un", "fun": "len", "arg": 0}}, {"id": 2, "ty": {"kind": "int", "lo": 0, "hi": 0}, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}}, {"id": 3, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "gt", "lhs": 1, "rhs": 2}}]}}});
        let entity = json!({"artifactId": "billing.Invoice.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": "Invoice", "namespace": "billing", "payload": {"entityVersion": "2.0", "objectType": {"name": "billing.Invoice", "properties": [{"id": "number", "type": {"kind": "text"}}, {"id": "amount", "type": {"kind": "integer"}}], "identity": [{"name": "naming_series", "properties": ["number"], "namingSeries": {"pattern": "INV-{YYYY}-{####}", "timezone": "America/New_York", "resetPolicy": "year", "gapPolicy": "gapless_within_commit"}}]}, "extensions": {ext: {"object": {"name": "billing.Invoice", "version": "1.0.0", "timezone": "America/New_York", "properties": {"number": {"type": num_ty}, "amount": {"type": amt_ty}}}, "laws": [inv_law]}}}, "provenance": {"source": "authoring_sdk"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
        let guard_rule = json!({"ruleId": "billing.create_invoice.refuse.non_positive", "ruleVersion": "3", "params": {"amount": amt_ty}, "output": {"kind": "bool"}, "slice": [], "program": {"params": [{"name": "amount", "ty": amt_ty}], "body": {"result": 2, "lets": [{"id": 0, "ty": amt_ty, "op": {"kind": "param", "param": 0}}, {"id": 1, "ty": {"kind": "int", "lo": 0, "hi": 0}, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}}, {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "le", "lhs": 0, "rhs": 1}}]}}});
        let write_rule = json!({"ruleId": "billing.create_invoice.write.inv.amount", "ruleVersion": "3", "params": {"amount": amt_ty}, "output": amt_ty, "slice": [], "program": {"params": [{"name": "amount", "ty": amt_ty}], "body": {"result": 0, "lets": [{"id": 0, "ty": amt_ty, "op": {"kind": "param", "param": 0}}]}}});
        let action_payload = json!({"actionId": "billing.create_invoice", "scopeRequired": ["orgId", "environmentId"], "idempotent": true, "ledgered": true, "inputSchema": {"type": "object", "properties": {}, "additionalProperties": true}, "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false}, "writes": [{"entityKind": "billing.Invoice", "change": "created"}], "extensions": {ext: {"action": {"access": "billing.policy", "contract": {"actionId": "billing.create_invoice", "actionVersion": "2", "bindings": [{"mode": "produce", "name": "inv", "objectType": "billing.Invoice"}]}, "inputSchema": {"amount": amt_ty}, "slice": [], "preconditions": [{"refusal": "billing.non_positive", "rule": guard_rule}], "refusals": ["billing.non_positive"], "scope": [], "writes": [{"binding": "inv", "objectType": "billing.Invoice", "property": "amount", "rule": write_rule}]}, "refusals": [{"category": "precondition", "code": "billing.non_positive"}]}}});
        let action_doc = json!({"artifactId": "billing.create_invoice.action", "dependencies": [], "irVersion": "0.1", "kind": "action", "lifecycle": "draft", "name": "create_invoice", "namespace": "billing", "payload": action_payload, "provenance": {"source": "authoring_sdk"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
        let docs = vec![entity, action_doc];
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.clone().into())?;
        let base_model =
            norn_api::kernel_set::kernel_model(&artifacts).map_err(|e| format!("{e:?}"))?;
        let model = norn_api::action_admission::prepare_action_model_for(&base_model, &artifacts)
            .map_err(|e| format!("{e:?}"))?;
        let store = HostStore::provision_definitions(
            NativeEngine::open_in_memory()?,
            model.clone(),
            &super::cell_fixture::retained(serde_json::to_string(&docs)?, "ns-v2-fixture", 1),
            SCOPE,
        )?;
        let policy = V2Policy::from_artifacts(&artifacts)?;
        let action: ActionRoot = serde_json::from_value(action_payload)?;
        let types = TypeCatalog::new(model.object_types());
        let mut cell = SqliteCell::<FactEvent, JsonObject, JsonObject>::new(store, SCOPE, |_| {
            JsonObject::new()
        })?;
        let authorizer = KernelAuthorizer(&Floor, &demo_scope(), Some(&policy));
        let (ny_2026, ny_2025) = (1_767_243_600_000_u64, 1_767_243_599_000_u64);
        for (key, now_ms, amount, expect) in [
            (generated.as_str(), ny_2026, 100, "Committed INV-2026-0001"),
            (generated.as_str(), ny_2026, 100, "Replayed INV-2026-0001"),
            ("k-bad", ny_2026, 0, "billing.non_positive"),
            ("k-forge", ny_2026, 50, "action.invalid_input"),
            ("k2", ny_2026, 200, "Committed INV-2026-0002"),
            ("k-tz", ny_2025, 50, "Committed INV-2025-0001"),
        ] {
            let mut body = json!({"input": {"amount": amount}});
            if key == "k-forge" {
                body["ids"] = json!({"inv": "INV-9999"});
            }
            let artifact = "billing.create_invoice.action";
            let call = action_call(&action, artifact, key, now_ms, body)?;
            let res = norn_kernel::commit_action(&mut cell, &types, &call, &authorizer);
            match (expect.split_once(' '), res) {
                (Some((kind, id)), Ok(outcome)) => {
                    let debug = format!("{outcome:?}");
                    assert!(debug.starts_with(kind), "{key}: {debug}");
                    let rec = match outcome {
                        norn_kernel::ActionOutcome::Committed { record, .. }
                        | norn_kernel::ActionOutcome::Replayed { record } => record,
                    };
                    assert_eq!(rec.object.key, id, "{key}");
                    let stored = cell.load(&FactKey::new("billing.Invoice", id))?.values;
                    let number = stored.ok_or("stored invoice")?.get("number").cloned();
                    assert_eq!(number, Some(serde_json::from_value(json!(id))?));
                }
                (None, Err(refusal)) => {
                    let actual =
                        if let norn_kernel::ActionRefusal::V2Domain { refusal, .. } = &refusal {
                            refusal.code.as_str()
                        } else {
                            refusal.code()
                        };
                    assert_eq!(actual, expect, "{key}: {refusal:?}");
                }
                (want, got) => return Err(format!("{key}: expected {want:?}, got {got:?}").into()),
            }
        }
        Ok(())
    };
    check().expect("boundary law");
}

#[cfg(feature = "datafusion")]
#[allow(
    clippy::indexing_slicing,
    reason = "table-driven view declassify assertions"
)]
#[hegel::test(crate::hegel_cases(6))]
fn view_declassify_clearance_enforces_ifc_and_cache_isolation(tc: hegel::TestCase) {
    let generated = tc.draw(gs::from_regex("law_[a-z]{4,10}"));
    let check = || -> Checked {
        struct ViewPolicy;
        impl Authorizer for ViewPolicy {
            fn authorize(&self, _: &AccessRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn read(&self, _: &norn_api::authz::ReadRequest<'_>) -> Result<(), Refusal> {
                Ok(())
            }
            fn reveal(&self, actor: &str, marking: &str) -> bool {
                actor == "auditor" && marking == "pii.salary"
            }
            fn declassify(&self, actor: &str, marking: &str) -> bool {
                (actor == "analyst" && marking == "pii.salary/band")
                    || (actor == "auditor" && marking == "pii.salary")
            }
        }
        let ext = "norn.v2/1.0.0";
        let (txt, int_ty) = (
            json!({"kind": "text", "maxBytes": 64}),
            json!({"kind": "int", "lo": 0, "hi": 1_000_000}),
        );
        let ge_lets = json!([{"id": 0, "ty": int_ty, "op": {"kind": "read", "path": {"alias": "emp", "property": "salary"}}}, {"id": 1, "ty": {"kind": "int", "lo": 100_000, "hi": 100_000}, "op": {"kind": "const", "value": {"kind": "int", "value": 100_000}}}, {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1}}]);
        let mk_band = |purpose: &str| {
            let mut lets = ge_lets.as_array().cloned().unwrap_or_default();
            lets.push(json!({"id": 3, "ty": {"kind": "bool"}, "op": {"kind": "declassify", "value": 2, "rule": format!("pii.salary/{purpose}")}}));
            json!({"ruleId": format!("hr.{purpose}"), "ruleVersion": "3", "params": {}, "output": {"kind": "bool"}, "slice": [{"key": "triggerObject", "name": "emp", "objectType": "hr.Employee"}], "program": {"params": [], "body": {"lets": lets, "result": 3}}})
        };
        let raw_filter = json!({"ruleId": "hr.raw_filter", "ruleVersion": "3", "params": {}, "output": {"kind": "bool"}, "slice": [{"key": "triggerObject", "name": "emp", "objectType": "hr.Employee"}], "program": {"params": [], "body": {"lets": ge_lets, "result": 2}}});
        let mk_view = |id: &str, purpose: &str, filter: Value, extra_raw: bool, group_by: Value| {
            let mut select = vec![
                json!({"name": "dept", "ty": txt, "value": {"kind": "field", "path": {"property": "dept"}}}),
                json!({"name": "high", "ty": {"kind": "bool"}, "value": {"kind": "computed", "rule": mk_band(purpose)}}),
            ];
            if extra_raw {
                select.push(json!({"name": "salary", "ty": int_ty, "value": {"kind": "field", "path": {"property": "salary"}}}));
            }
            json!({"viewId": id, "from": "hr.Employee", "filter": filter, "groupBy": group_by, "select": select, "orderBy": [{"column": "dept", "direction": "asc"}], "defaultLimit": 10, "maxLimit": 100})
        };
        let views = json!([
            mk_view("hr.bands", "band", json!(null), false, json!([])),
            mk_view("hr.wrong_purpose", "export", json!(null), false, json!([])),
            mk_view("hr.leak_field", "band", json!(null), true, json!([])),
            mk_view("hr.leak_filter", "band", raw_filter, false, json!([])),
            mk_view(
                "hr.leak_group",
                "band",
                json!(null),
                false,
                json!(["salary"])
            )
        ]);
        let markings = json!({"artifactId": "hr.markings.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": "markings", "namespace": "hr", "payload": {"entityVersion": "2.0", "markings": [{"id": "pii.salary", "label": "Salary", "severity": "high", "category": "pii", "mask": {"kind": "null"}}]}, "provenance": {"source": "authoring_sdk"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
        let entity = json!({"artifactId": "hr.Employee.entity", "dependencies": [], "irVersion": "0.1", "kind": "entity", "lifecycle": "draft", "name": "Employee", "namespace": "hr", "payload": {"entityVersion": "2.0", "objectType": {"name": "hr.Employee", "properties": [{"id": "dept", "type": {"kind": "text"}}, {"id": "salary", "type": {"kind": "integer"}, "markings": ["pii.salary"]}]}, "extensions": {ext: {"object": {"name": "hr.Employee", "version": "1.0.0", "properties": {"dept": {"type": txt}, "salary": {"type": int_ty, "markings": ["pii.salary"]}}}, "views": views}}}, "provenance": {"source": "authoring_sdk"}, "scope": {"environmentId": "dev", "orgId": "org_demo"}, "version": "1.0.0"});
        let docs = vec![markings, entity];
        let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(docs.clone().into())?;
        let model = norn_api::kernel_set::kernel_model(&artifacts).map_err(|e| format!("{e:?}"))?;
        let mut store = HostStore::provision_definitions(
            NativeEngine::open_in_memory()?,
            model,
            &super::cell_fixture::retained(serde_json::to_string(&docs)?, "view-declassify-v1", 1),
            SCOPE,
        )?;
        let writes = vec![
            FactWriteRow::Put {
                object_type: "hr.Employee".into(),
                key: "e1".into(),
                values: serde_json::from_value(json!({"dept": "eng", "salary": 150_000}))?,
            },
            FactWriteRow::Put {
                object_type: "hr.Employee".into(),
                key: "e2".into(),
                values: serde_json::from_value(json!({"dept": "sales", "salary": 80_000}))?,
            },
        ];
        store.commit(&CommitBatch {
            world: MAIN_WORLD.into(),
            scope: SCOPE.into(),
            logical_time: 2,
            writes,
            ..CommitBatch::default()
        })?;
        let host = norn_api::host::DevHost::from_store(store, demo_scope(), |c| c.payload.clone())
            .map_err(refused)?
            .with_authorizer(ViewPolicy);
        let query = super::cell_fixture::demo_query();
        for (actor, view_id, expect_ok) in [
            ("analyst", "hr.bands", true),
            (generated.as_str(), "hr.bands", false),
            ("analyst", "hr.wrong_purpose", false),
            ("analyst", "hr.leak_field", false),
            ("analyst", "hr.leak_filter", false),
            ("analyst", "hr.leak_group", false),
            ("auditor", "hr.leak_field", true),
        ] {
            let res = norn_api::view_routes::query_view(
                &host,
                (&query, Some(actor)),
                view_id,
                None,
                &super::hosted_read::Mapping,
            );
            if expect_ok {
                let answered = res.map_err(refused)?;
                assert_eq!(answered.rows.len(), 2, "{actor}/{view_id}");
                assert_eq!(
                    (
                        answered.rows[0]["dept"].as_str(),
                        answered.rows[0]["high"].as_bool()
                    ),
                    (Some("eng"), Some(true))
                );
                assert_eq!(
                    (
                        answered.rows[1]["dept"].as_str(),
                        answered.rows[1]["high"].as_bool()
                    ),
                    (Some("sales"), Some(false))
                );
            } else {
                let err = res.err().ok_or("expected 403 view.withheld")?;
                assert_eq!(
                    (err.status, err.code.as_str()),
                    (403, "view.withheld"),
                    "{actor}/{view_id}: {err:?}"
                );
            }
        }
        Ok(())
    };
    check().expect("boundary law");
}
