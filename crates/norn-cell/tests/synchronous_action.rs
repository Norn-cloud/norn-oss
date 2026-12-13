#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::too_many_lines,
    missing_docs,
    reason = "atomic action correspondence fixtures"
)]
//! TXN-ATOMIC-1 / TXN-IDEMPOTENT-1: declared facts, links and outbox share SQLite durability.

use super::common::{AllowAll, action_call_type};
use super::quantity_support;
use crate::hegel_support::{assert_hegel, draw};

use norn_cell::{Model, SqliteCell, StoreOptions};
use norn_checker::entity_scopes::ScopedView;
use norn_ir::{
    ActionQuantityEffect, ActionQuantityOperation, ActionRoot, ArtifactEnvelope, ArtifactPayload,
    DiagnosticSeverity, ObjectTypeDef, RuleRoot,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial, ActionOutcome, CellCommit,
    CellHost, Command, FactEvent, FactKey, FactMutation, FactVersion, FactWrite, LinkKey,
    LinkMutation, LinkWrite, LogicalTime, SynchronousRule, TypeCatalog, commit_action,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
const ORDER: &str = "commerce.SalesOrder";
const QUOTE: &str = "commerce.Quote";
struct DenyQuote;
impl ActionAuthorizer for DenyQuote {
    fn authorize(&self, request: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        if request.target.object_type.as_str() == QUOTE {
            Err(ActionDenial::Forbidden {
                reason: "secondary write denied".into(),
            })
        } else {
            Ok(())
        }
    }
}
const WRITER_JSON: &str = include_str!("../../norn-kernel/tests/fixtures/action-writer.json");

fn writer_docs() -> Vec<Value> {
    serde_json::from_str(WRITER_JSON).unwrap()
}

fn types() -> Vec<ObjectTypeDef> {
    let mut definitions: Vec<_> = writer_docs()
        .into_iter()
        .filter_map(|doc| doc["payload"].get("objectType").cloned())
        .map(|d| serde_json::from_value(d).unwrap())
        .collect();
    definitions.push(action_call_type());
    definitions
}

fn rule() -> SynchronousRule {
    let docs = writer_docs();
    let payload = docs
        .iter()
        .find(|d| d["artifactId"] == "example.atomic.writer.rule")
        .unwrap()["payload"]
        .clone();
    SynchronousRule::admit(
        norn_ir::ActionRuleRef {
            artifact_id: "example.atomic.writer.rule".into(),
            version: "1.0.0".into(),
        },
        &serde_json::from_value(payload).unwrap(),
        &BTreeMap::new(),
        norn_kernel::DecisionBinding {
            profile_id: "norn-zen/7".into(),
            environment_hash: "sqlite-action".into(),
        },
    )
    .unwrap()
}

fn action() -> ActionRoot {
    let doc = writer_docs()
        .into_iter()
        .find(|d| d["kind"] == "action")
        .unwrap();
    serde_json::from_value(doc["payload"].clone()).unwrap()
}

fn dump(cell: &Cell) -> BTreeMap<String, Vec<String>> {
    cell.owner().read().dump().unwrap()
}

fn put_rows(cell: &mut Cell, rows: impl IntoIterator<Item = (FactKey, Value)>) {
    let mut commit = CellCommit::empty();
    for (key, values) in rows {
        commit.writes.push(FactWrite {
            key,
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: serde_json::from_value(values).unwrap(),
            },
        });
    }
    cell.commit(commit).unwrap();
}

fn call<'a>(action: &'a ActionRoot, order: &str) -> ActionCall<'a> {
    super::governed_create::action_request(
        action,
        ("example.atomic.approve.action", "1.0.0"),
        (order, "org_demo/dev"),
        "atomic-request",
        LogicalTime::from_millis(0),
        serde_json::from_value(json!({"so_number":order})).unwrap(),
    )
}

fn reopen_check_replay_conflict(
    path: &Path,
    defs: &[ObjectTypeDef],
    catalog: &TypeCatalog<'_>,
    request: &ActionCall<'_>,
    changed: &ActionCall<'_>,
    expected: &BTreeMap<String, Vec<String>>,
) -> Cell {
    let mut cell = open(path, defs);
    assert_eq!(dump(&cell), *expected);
    assert!(matches!(
        commit_action(&mut cell, catalog, request, &AllowAll).unwrap(),
        ActionOutcome::Replayed { .. }
    ));
    assert_eq!(dump(&cell), *expected);
    assert_eq!(
        commit_action(&mut cell, catalog, changed, &AllowAll)
            .unwrap_err()
            .code(),
        "action.idempotency_conflict"
    );
    assert_eq!(dump(&cell), *expected);
    cell
}

fn open(path: &Path, definitions: &[ObjectTypeDef]) -> Cell {
    Cell::open(
        path,
        Model::from_definitions(definitions, &[]).unwrap(),
        StoreOptions::default(),
        "org_demo/dev",
        |_: &Command<JsonObject>| panic!("enqueue must not execute a payment"),
    )
    .unwrap()
}

fn seed(cell: &mut Cell, occupied: bool, order: &str) {
    let mut proposal = CellCommit::empty();
    for (kind, id) in [(ORDER, order)]
        .into_iter()
        .chain(occupied.then_some((QUOTE, "OLD")))
    {
        proposal.writes.push(FactWrite {
            key: FactKey::new(kind, id),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: serde_json::from_value(json!({"so_number":id,"status":"draft"})).unwrap(),
            },
        });
    }
    if occupied {
        proposal.links.push(LinkWrite {
            key: LinkKey::new(
                FactKey::new(ORDER, order),
                "quote",
                FactKey::new(QUOTE, "OLD"),
            ),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: JsonObject::new(),
            },
        });
    }
    cell.commit(proposal).unwrap();
}

#[test]
fn atomic_action_links_outbox_and_receipt_survive_reopen_and_exact_retry() {
    assert_hegel(5, |tc| {
        let order = draw(&tc, "SO-[0-9]{2,9}");
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("atomic.sqlite");
        let (definitions, rules, action) = (types(), [rule()], action());
        let catalog = TypeCatalog::new(&definitions).with_action_rules(&rules);
        let request = call(&action, &order);
        let mut cell = open(&path, &definitions);
        seed(&mut cell, false, &order);
        commit_action(&mut cell, &catalog, &request, &AllowAll).unwrap();
        for (src, link, dst) in [
            (
                FactKey::new(ORDER, order.as_str()),
                "quote",
                FactKey::new(QUOTE, order.as_str()),
            ),
            (
                FactKey::new(QUOTE, order.as_str()),
                "order",
                FactKey::new(ORDER, order.as_str()),
            ),
        ] {
            assert!(
                cell.load_link(&LinkKey::new(src, link, dst))
                    .unwrap()
                    .exists()
            );
        }
        let commands = cell.owner().read().pending_commands().unwrap();
        assert_eq!(commands.len(), 1);
        assert!(commands[0].result.is_none());
        assert!(
            serde_json::to_string(&commands[0].command)
                .unwrap()
                .contains("PaymentIntent")
        );
        let expected = dump(&cell);
        drop(cell);
        let mut changed = call(&action, &order);
        changed.actor = "different-principal".into();
        reopen_check_replay_conflict(&path, &definitions, &catalog, &request, &changed, &expected);
    });
}

#[test]
fn late_link_failure_and_secondary_denial_persist_no_partial_proposal() {
    assert_hegel(5, |tc| {
        let order = draw(&tc, "SO-[0-9]{2,9}");
        let directory = tempfile::tempdir().unwrap();
        let (definitions, rules, action) = (types(), [rule()], action());
        let catalog = TypeCatalog::new(&definitions).with_action_rules(&rules);
        let request = call(&action, &order);
        let scenarios: [(bool, &dyn ActionAuthorizer); 2] =
            [(true, &AllowAll), (false, &DenyQuote)];
        for (occupied, authorizer) in scenarios {
            let path = directory.path().join(if occupied {
                "cardinality.sqlite"
            } else {
                "authorization.sqlite"
            });
            let mut cell = open(&path, &definitions);
            seed(&mut cell, occupied, &order);
            let before = dump(&cell);
            let error = commit_action(&mut cell, &catalog, &request, authorizer).unwrap_err();
            if occupied {
                assert!(error.to_string().contains("cardinality"), "{error}");
            } else {
                assert_eq!(error.code(), "action.permission_denied");
            }
            assert_eq!(dump(&cell), before);
            assert_eq!(cell.owner().read().pending_commands().unwrap(), []);
            drop(cell);
            let cell = open(&path, &definitions);
            assert_eq!(dump(&cell), before);
            assert!(
                !cell
                    .load(&FactKey::new(QUOTE, order.as_str()))
                    .unwrap()
                    .exists()
            );
        }
    });
}

struct DeliveryRace<'a, F> {
    loser: &'a mut Cell,
    winner: Cell,
    run_winner: Option<F>,
    winner_only: Option<BTreeMap<String, Vec<String>>>,
}
impl<F: FnOnce(&mut Cell)> DeliveryRace<'_, F> {
    fn compete(&mut self) {
        let run = self.run_winner.take().unwrap();
        run(&mut self.winner);
        self.winner_only = Some(self.winner.owner().read().dump().unwrap());
    }
}
impl<F: FnOnce(&mut Cell)> CellHost for DeliveryRace<'_, F> {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = norn_cell::CellError;
    fn load(&self, key: &FactKey) -> Result<norn_kernel::FactState, Self::Error> {
        self.loser.load(key)
    }
    fn supports_reference_reads(&self) -> bool {
        self.loser.supports_reference_reads()
    }
    fn load_reference(
        &self,
        key: &FactKey,
        max: u64,
    ) -> Result<Option<norn_kernel::BoundedFact>, Self::Error> {
        self.loser.load_reference(key, max)
    }
    fn load_bounded(
        &self,
        key: &FactKey,
        max: u64,
    ) -> Result<Option<norn_kernel::BoundedFact>, Self::Error> {
        self.loser.load_bounded(key, max)
    }
    fn load_link(&self, key: &LinkKey) -> Result<norn_kernel::LinkState, Self::Error> {
        self.loser.load_link(key)
    }
    fn commit(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
    ) -> Result<norn_kernel::CommitReceipt, norn_kernel::CommitError<Self::Error>> {
        self.compete();
        self.loser.commit(commit)
    }
    fn commit_action_references(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
        proof: norn_kernel::action_commit::ActionReferenceReads,
        quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<norn_kernel::CommitReceipt, norn_kernel::CommitError<Self::Error>> {
        self.compete();
        self.loser.commit_action_references(commit, proof, quantity)
    }
    fn perform(&mut self) -> Result<Option<norn_kernel::Performed<Self::Input>>, Self::Error> {
        panic!("enqueue only")
    }
    fn observe(&mut self) -> Result<Option<norn_kernel::Observed<Self::Input>>, Self::Error> {
        panic!("no observation dispatch")
    }
    fn clock(&mut self) -> Result<Option<norn_kernel::DueTimer<Self::Input>>, Self::Error> {
        panic!("no timer dispatch")
    }
    fn publish(&mut self, receipt: &norn_kernel::CommitReceipt) -> Result<(), Self::Error> {
        self.loser.publish(receipt)
    }
}

fn writer_fixture(source: &str) -> (Vec<ObjectTypeDef>, ActionRoot, [SynchronousRule; 1]) {
    let documents: Vec<Value> = serde_json::from_str(source).unwrap();
    let sources: Vec<_> = documents
        .iter()
        .cloned()
        .map(norn_ir::RuntimeValue::from_json)
        .collect::<Result<_, _>>()
        .unwrap();
    let sources = norn_checker::receipt::ReceiptSources::new(&sources, &[]).unwrap();
    let checked = norn_checker::receipt::check_artifact_set_with_receipt(
        &sources,
        &norn_checker::EntityArtifactSetContext {
            registry: &std::collections::BTreeSet::default(),
            base: &[],
            tenant: None,
        },
        &norn_ir::ResourceLimitProfile::norn_limits_v1(),
    )
    .unwrap();
    assert!(checked.receipt.admitted, "{:?}", checked.diagnostics);
    let mut definitions: Vec<ObjectTypeDef> = documents
        .iter()
        .filter_map(|document| document.get("payload")?.get("objectType"))
        .map(|d| serde_json::from_value(d.clone()).unwrap())
        .collect();
    definitions.push(action_call_type());
    let payload = |kind| {
        documents
            .iter()
            .find(|document| document.get("kind").and_then(Value::as_str) == Some(kind))
            .and_then(|document| document.get("payload"))
            .expect("artifact payload")
            .clone()
    };
    let action: ActionRoot = serde_json::from_value(payload("action")).unwrap();
    let root: RuleRoot = serde_json::from_value(payload("rule")).unwrap();
    let rule = SynchronousRule::admit(
        action.synchronous_rule.clone().unwrap(),
        &root,
        &BTreeMap::new(),
        norn_kernel::DecisionBinding {
            profile_id: checked.receipt.expr_profile,
            environment_hash: checked.receipt.type_env.unwrap().sha256,
        },
    )
    .unwrap();
    (definitions, action, [rule])
}

/// INV-OVERDRAW, TXN-TWO, TXN-READSET-1, TXN-ATOMIC-1, TXN-IDEMPOTENT-1.
#[test]
fn two_deliveries_of_four_against_five_commit_exactly_one_stock_and_books() {
    assert_hegel(5, |tc| {
        let lot = draw(&tc, "LOT-[0-9]{2,9}");
        let (definitions, action, rules) =
            writer_fixture(include_str!("fixtures/delivery-race.json"));
        let catalog = TypeCatalog::new(&definitions).with_action_rules(&rules);
        let directory = tempfile::tempdir().unwrap();
        for (winning, losing) in [("ONE", "TWO"), ("TWO", "ONE")] {
            let path = directory.path().join(format!("{winning}.sqlite"));
            let mut cell = open(&path, &definitions);
            let holding = FactKey::new("fixture.RaceHolding", lot.as_str());
            put_rows(
                &mut cell,
                [
                    (
                        holding.clone(),
                        json!({"id":lot.as_str(),"quantity":5,"value":50}),
                    ),
                    (
                        FactKey::new("fixture.RaceDelivery", "ONE"),
                        json!({"id":"ONE","status":"pending"}),
                    ),
                    (
                        FactKey::new("fixture.RaceDelivery", "TWO"),
                        json!({"id":"TWO","status":"pending"}),
                    ),
                ],
            );
            let make_call = |id: &str| {
                let mut r = call(&action, "SO-1");
                (r.action_artifact_id, r.actor, r.idempotency_key, r.turn.id) = (
                    "example.delivery.post.action",
                    "warehouse-operator".into(),
                    id.into(),
                    id.into(),
                );
                r.input =
                    serde_json::from_value(json!({"id":id,"holding":lot.as_str(),"quantity":4}))
                        .unwrap();
                r
            };
            let (winner_call, loser_call) = (make_call(winning), make_call(losing));
            let mut race = DeliveryRace {
                loser: &mut cell,
                winner: open(&path, &definitions),
                run_winner: Some(|w: &mut Cell| {
                    commit_action(w, &catalog, &winner_call, &AllowAll).unwrap();
                }),
                winner_only: None,
            };
            let refusal = commit_action(&mut race, &catalog, &loser_call, &AllowAll).unwrap_err();
            assert!(
                matches!(
                    refusal.code(),
                    "decision.stale_state" | "action.precondition_stale_read"
                ),
                "{refusal}"
            );
            let winner_only = race.winner_only.take().unwrap();
            assert!(race.run_winner.is_none());
            drop(race);
            assert_eq!(dump(&cell), winner_only);
            assert_eq!(
                serde_json::to_value(cell.load(&holding).unwrap().values.unwrap()).unwrap(),
                json!({"id":lot.as_str(),"quantity":1,"value":10})
            );
            for (id, status, linked) in [(winning, "posted", true), (losing, "pending", false)] {
                let dk = FactKey::new("fixture.RaceDelivery", id);
                assert_eq!(
                    cell.load(&dk).unwrap().values.unwrap().get("status"),
                    Some(&status.into())
                );
                assert_eq!(
                    cell.load_link(&LinkKey::new(dk, "holding", holding.clone()))
                        .unwrap()
                        .exists(),
                    linked
                );
            }
            let (legs, complete) = cell
                .owner()
                .read()
                .root_rows("main", "fixture.RaceLeg", 4)
                .unwrap();
            assert!(complete && legs.len() == 2);
            for (suffix, account, amount) in [("debit", "COGS", 40), ("credit", "Inventory", -40)] {
                let id = format!("{winning}-{suffix}");
                assert_eq!(
                    serde_json::to_value(
                        cell.load(&FactKey::new("fixture.RaceLeg", &id))
                            .unwrap()
                            .values
                            .unwrap()
                    )
                    .unwrap(),
                    json!({"id":id,"delivery":winning,"account":account,"amount":amount,"currency":"USD"})
                );
            }
            assert_eq!(cell.owner().read().pending_commands().unwrap(), []);
            drop(cell);
            let mut cell = open(&path, &definitions);
            assert_eq!(dump(&cell), winner_only);
            assert!(matches!(
                commit_action(&mut cell, &catalog, &winner_call, &AllowAll).unwrap(),
                ActionOutcome::Replayed { .. }
            ));
            assert_eq!(
                commit_action(&mut cell, &catalog, &loser_call, &AllowAll)
                    .unwrap_err()
                    .code(),
                "action.precondition_failed"
            );
            assert_eq!(dump(&cell), winner_only);
        }
    });
}

#[test]
fn same_company_custody_transfer_preserves_quantity_value_and_books() {
    assert_hegel(5, |tc| {
        let lot = draw(&tc, "LOT-[0-9]{2,9}");
        let (definitions, action, rules) =
            writer_fixture(include_str!("fixtures/custody-transfer.json"));
        let catalog = TypeCatalog::new(&definitions).with_action_rules(&rules);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("custody.sqlite");
        let mut cell = open(&path, &definitions);
        let holding = FactKey::new("fixture.CustodyHolding", lot.as_str());
        let movement = FactKey::new("fixture.CustodyMovement", "MOVE");
        let mut rows = vec![
            (
                holding.clone(),
                json!({"id":lot.as_str(),"company":"COMPANY","location":"A","quantity":2,"value":20,"status":"ready"}),
            ),
            (
                FactKey::new("fixture.CustodyHolding", "UNMOVED"),
                json!({"id":"UNMOVED","company":"COMPANY","location":"A","quantity":3,"value":60,"status":"ready"}),
            ),
        ];
        for (id, company) in [("A", "COMPANY"), ("B", "COMPANY"), ("OTHER", "ANOTHER")] {
            rows.push((
                FactKey::new("fixture.CustodyLocation", id),
                json!({"id":id,"company":company}),
            ));
        }
        for (id, amount) in [
            ("Inventory", 80),
            ("Opening", -80),
            ("Sales", 0),
            ("Receivable", 0),
            ("COGS", 0),
        ] {
            rows.push((
                FactKey::new("fixture.CustodyAccount", id),
                json!({"id":id,"company":"COMPANY","currency":"USD","amount":amount}),
            ));
        }
        put_rows(&mut cell, rows);
        let unmoved = cell
            .load(&FactKey::new("fixture.CustodyHolding", "UNMOVED"))
            .unwrap();
        let books = cell
            .owner()
            .read()
            .root_rows("main", "fixture.CustodyAccount", 16)
            .unwrap();
        let book_states: Vec<_> = books
            .0
            .iter()
            .map(|(id, _)| {
                cell.load(&FactKey::new("fixture.CustodyAccount", id))
                    .unwrap()
            })
            .collect();
        assert!(books.1);
        let mut request = call(&action, "SO-1");
        (request.action_artifact_id, request.actor) = (
            "example.custody.transfer.action",
            "warehouse-operator".into(),
        );
        request.input = serde_json::from_value(
            json!({"holding":lot.as_str(),"destination":"B","movement":"MOVE"}),
        )
        .unwrap();
        let before = dump(&cell);
        for (destination, code) in [
            ("OTHER", "action.precondition_failed"),
            ("A", "action.precondition_failed"),
            ("MISSING", "action.slice_object_missing"),
        ] {
            request
                .input
                .insert("destination".into(), destination.into());
            assert_eq!(
                commit_action(&mut cell, &catalog, &request, &AllowAll)
                    .unwrap_err()
                    .code(),
                code
            );
            assert_eq!(dump(&cell), before);
        }
        request.input.insert("destination".into(), "B".into());
        commit_action(&mut cell, &catalog, &request, &AllowAll).unwrap();
        assert_eq!(
            serde_json::to_value(cell.load(&holding).unwrap().values.unwrap()).unwrap(),
            json!({"id":lot.as_str(),"company":"COMPANY","location":"B","quantity":2,"value":20,"status":"moved"})
        );
        assert_eq!(
            serde_json::to_value(cell.load(&movement).unwrap().values.unwrap()).unwrap(),
            json!({"id":"MOVE","company":"COMPANY","from":"A","to":"B","quantity":2,"value":20})
        );
        for (link, target) in [
            ("holding", holding),
            ("destination", FactKey::new("fixture.CustodyLocation", "B")),
        ] {
            assert!(
                cell.load_link(&LinkKey::new(movement.clone(), link, target))
                    .unwrap()
                    .exists()
            );
        }
        assert_eq!(
            cell.load(&FactKey::new("fixture.CustodyHolding", "UNMOVED"))
                .unwrap(),
            unmoved
        );
        let (holdings, complete) = cell
            .owner()
            .read()
            .root_rows("main", "fixture.CustodyHolding", 4)
            .unwrap();
        assert!(complete && holdings.len() == 2);
        assert_eq!(
            cell.owner()
                .read()
                .root_rows("main", "fixture.CustodyAccount", 16)
                .unwrap(),
            books
        );
        assert_eq!(
            books
                .0
                .iter()
                .map(|(id, _)| cell
                    .load(&FactKey::new("fixture.CustodyAccount", id))
                    .unwrap())
                .collect::<Vec<_>>(),
            book_states
        );
        assert_eq!(cell.owner().read().pending_commands().unwrap(), []);
        let committed = dump(&cell);
        drop(cell);
        let mut changed = request.clone();
        changed.input.insert("destination".into(), "A".into());
        reopen_check_replay_conflict(
            &path,
            &definitions,
            &catalog,
            &request,
            &changed,
            &committed,
        );
    });
}

fn quantity_inputs(mut schema: Value) -> Value {
    let fields = schema["properties"].as_object_mut().unwrap();
    fields.insert("reservation_id".into(), json!({"type":"string"}));
    fields.insert("posting_id".into(), json!({"type":"string"}));
    fields.insert("balance_versions".into(), json!({
        "type":"array", "items":{
            "type":"object", "additionalProperties":false,
            "properties":{"account":{"type":"string"},"unit":{"type":"string"},"layer":{"type":"string"},"version":{"type":"integer"}},
            "required":["account","unit","layer","version"]
        }
    }));
    schema["required"].as_array_mut().unwrap().extend([
        json!("reservation_id"),
        json!("posting_id"),
        json!("balance_versions"),
    ]);
    schema
}

fn quantity_action() -> (ActionRoot, SynchronousRule) {
    let mut artifacts: Vec<ArtifactEnvelope> = serde_json::from_str(WRITER_JSON).unwrap();
    let mut action = action();
    action.quantity_effect = Some(ActionQuantityEffect {
        ledger_id: "stock".into(),
        balance_versions_field: Some("balance_versions".into()),
        operation: ActionQuantityOperation::PostReservation {
            reservation_id_field: "reservation_id".into(),
            posting_id_field: "posting_id".into(),
        },
    });
    let input = quantity_inputs(serde_json::to_value(&action.input_schema).unwrap());
    action.input_schema = serde_json::from_value(input.clone()).unwrap();
    let mut writer: RuleRoot = artifacts
        .iter()
        .find(|a| a.artifact_id == "example.atomic.writer.rule")
        .unwrap()
        .payload
        .to_json_value()
        .decode()
        .unwrap();
    let mut schema = serde_json::to_value(&writer.input_schema).unwrap();
    schema["properties"]["event"]["properties"]["input"] = input;
    writer.input_schema = serde_json::from_value(schema).unwrap();
    for artifact in &mut artifacts {
        let root = if matches!(artifact.payload, ArtifactPayload::Action(_)) {
            serde_json::to_value(&action).unwrap()
        } else if matches!(artifact.payload, ArtifactPayload::Rule(_)) {
            serde_json::to_value(&writer).unwrap()
        } else {
            continue;
        };
        artifact.payload = ArtifactPayload::from_kind_json(
            &artifact.kind(),
            serde_json::from_value(root).unwrap(),
        )
        .unwrap();
    }
    let findings = norn_checker::check_artifact_set(
        &artifacts,
        &norn_checker::EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    assert!(
        findings
            .iter()
            .all(|d| d.severity != DiagnosticSeverity::Error),
        "{findings:?}"
    );
    let env = ScopedView::uniform(&artifacts, &BTreeSet::new())
        .receipt_env(&norn_ir::ResourceLimitProfile::norn_limits_v1())
        .expect("type environment")
        .reference()
        .expect("type environment ref");
    let rule = SynchronousRule::admit(
        action.synchronous_rule.clone().unwrap(),
        &writer,
        &BTreeMap::new(),
        norn_kernel::DecisionBinding {
            profile_id: "norn-zen/7".into(),
            environment_hash: env.sha256,
        },
    )
    .unwrap();
    (action, rule)
}

/// TXN-ALL: facts, links, postings, outbox and timer cancellation share one receipt.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one witness compares all effects before refusal and after successful reopen/retry"
)]
fn txn_all_refuses_atomically_and_preserves_the_retained_receipt_after_reopen() {
    assert_hegel(5, |tc| {
        use norn_ir::quantity_ledger::{EvaluatedLedgerLeg, QuantityOperation, QuantityResolution};
        let expiry = draw(&tc, 100u64..10_000);
        let directory = tempfile::tempdir().unwrap();
        let definitions = types();
        let (action, rule) = quantity_action();
        let rules = [rule];
        let catalog = TypeCatalog::new(&definitions).with_action_rules(&rules);
        for occupied in [true, false] {
            let path = directory.path().join(if occupied {
                "refused.sqlite"
            } else {
                "accepted.sqlite"
            });
            let mut cell = open(&path, &definitions);
            seed(&mut cell, occupied, "SO-1");
            for (key, mut req) in [
                ("define", quantity_support::define()),
                ("fund", quantity_support::post(0, "fund", "fund", 20)),
                ("reserve", quantity_support::reserve(0, "r", 10, expiry)),
            ] {
                req.balance_versions = cell
                    .owner()
                    .read()
                    .quantity_balance_versions("main", &req)
                    .unwrap();
                cell.commit_with_partition_postings(CellCommit::empty(), &[req], key)
                    .unwrap();
            }
            assert_eq!(cell.owner().read().next_timer_due().unwrap(), Some(expiry));
            let quantity = quantity_support::request(
                0,
                QuantityOperation::PostReservation {
                    reservation_id: "r".into(),
                    posting_id: "shipment".into(),
                    resolution: QuantityResolution::All,
                },
            );
            let fences = cell
                .owner()
                .read()
                .quantity_balance_versions("main", &quantity)
                .unwrap();
            let mut request = call(&action, "SO-1");
            request.input.extend(
                serde_json::from_value::<JsonObject>(
                    json!({"reservation_id":"r","posting_id":"shipment","balance_versions":fences}),
                )
                .unwrap(),
            );
            let before = dump(&cell);
            let result = commit_action(&mut cell, &catalog, &request, &AllowAll);
            if occupied {
                assert!(result.unwrap_err().to_string().contains("cardinality"));
                assert_eq!(dump(&cell), before);
                drop(cell);
                let cell = open(&path, &definitions);
                assert_eq!(dump(&cell), before);
                assert_eq!(cell.owner().read().next_timer_due().unwrap(), Some(expiry));
                continue;
            }
            let ActionOutcome::Committed {
                receipt, record, ..
            } = result.unwrap()
            else {
                panic!("first delivery must commit");
            };
            assert_eq!(receipt.written.len(), 3);
            for key in [FactKey::new(ORDER, "SO-1"), FactKey::new(QUOTE, "SO-1")] {
                assert!(
                    receipt.written.iter().any(|w| w.key == key)
                        && cell.load(&key).unwrap().exists()
                );
            }
            assert_eq!(receipt.linked.len(), 2);
            assert_eq!(cell.owner().read().pending_commands().unwrap().len(), 1);
            assert_eq!(cell.owner().read().next_timer_due().unwrap(), None);
            let posting = cell
                .owner()
                .read()
                .quantity_posting("main", "stock", "shipment")
                .unwrap()
                .expect("shipment posting");
            let expected_legs: Vec<_> = [("out", "lot", "-10"), ("in", "transit", "10")]
                .into_iter()
                .map(|(id, account, amount)| EvaluatedLedgerLeg {
                    leg_id: id.into(),
                    account_id: account.into(),
                    unit_id: "item".into(),
                    layer: "physical".into(),
                    unit_precision: 0,
                    amount_unscaled: amount.into(),
                })
                .collect();
            assert_eq!(posting.legs, expected_legs);
            for (account, posted) in [("lot", "10"), ("transit", "10")] {
                let key = norn_kernel::quantity::QuantityKey {
                    account: account.into(),
                    unit: "item".into(),
                    layer: "physical".into(),
                };
                let balance = cell
                    .owner()
                    .read()
                    .quantity_balance("main", "stock", &key)
                    .unwrap();
                assert!(balance.posted == posted && balance.held == "0");
            }
            let retained = cell.owner().export_record(receipt.seq.0).unwrap().unwrap();
            let committed = dump(&cell);
            drop(cell);
            let mut changed = request.clone();
            changed
                .input
                .insert("posting_id".into(), "changed-posting".into());
            let mut cell = open(&path, &definitions);
            assert_eq!(dump(&cell), committed);
            assert_eq!(
                commit_action(&mut cell, &catalog, &request, &AllowAll).unwrap(),
                ActionOutcome::Replayed { record }
            );
            assert_eq!(
                cell.owner().export_record(receipt.seq.0).unwrap().unwrap(),
                retained
            );
            drop(cell);
            reopen_check_replay_conflict(
                &path,
                &definitions,
                &catalog,
                &request,
                &changed,
                &committed,
            );
        }
    });
}
