#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    reason = "integration-test crate: fixture helpers unwrap and index"
)]
//! RECEIPT-EFFECT-1: a `fire_transition` with `acceptReceipt` consumes one
//! authenticated, accepted `FunctionReceipt` and fires the run's resolving
//! transition in one commit. Replay, a receipt of another run or generation,
//! and a refused transition each leave the run, its delivery and the ledger
//! unchanged.
use crate::support::{
    AllowAction as Allow, commit_writes, demo_scope as scope, fact_values, j, main_turn, put_fact,
    rec,
};
use norn_ir::function::{Digest, FunctionOutcome, FunctionReceipt, RunRef, SuccessOutcome};
use norn_ir::{ActionRoot, ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::receipt_binding::{
    AcceptedReceiptStore, ReceiptBinding, ReceiptBindingError, ReceiptReference, ReceiptResolution,
    bind_receipt,
};
use norn_kernel::result_reconciliation::{Acceptance, AcceptedResult, CommandState, ResultRecord};
use norn_kernel::{
    ActionCall, ActionOutcome, CellCommit, CellHost, Command, CommandId, CommitError,
    CommitReceipt, Consumed, DueTimer, Effect, FactEvent, FactKey, FactState, FactVersion,
    FreshnessPolicy, Generation, IdempotencyKey, LinkKey, LinkState, Observed, Performed,
    TypeCatalog, commit_action,
};
use norn_testkit::cell_host::MemoryCell;
use serde_json::json;
use std::collections::BTreeMap;
use std::convert::Infallible;
type Cell = MemoryCell<FactEvent, JsonObject, JsonObject>;
const RUN: &str = "flow.DecisionRun";
fn manifest() -> Digest {
    Digest(format!("sha256:{}", "d".repeat(64)))
}
fn run_types() -> Vec<ObjectTypeDef> {
    vec![j(
        r#"{"name":"flow.DecisionRun","identity":[{"name":"primary","properties":["run_id"]}],"properties":[{"id":"run_id","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"started"},{"value":"awaiting_perform_ask"},{"value":"decided"}]},"default":"started"},{"id":"choice","type":{"kind":"text"},"constraints":{"nullable":true}},{"id":"receipt","type":{"kind":"text"},"constraints":{"nullable":true}}],"lifecycles":[{"property":"status","initial":["started"],"terminal":["decided"],"transitions":[{"id":"ask","from":["started"],"to":"awaiting_perform_ask"},{"id":"decide","from":["awaiting_perform_ask"],"to":"decided"}]}]}"#,
    )]
}
fn decide_action() -> ActionRoot {
    j(&format!(
        r#"{{"actionId":"flow.decision_run.decide","title":"Decide","scopeRequired":["orgId","environmentId"],"idempotent":false,"ledgered":true,"inputSchema":{{"type":"object","properties":{{"run_id":{{"type":"string"}},"receipt":{{"type":"string"}}}},"required":["run_id","receipt"],"additionalProperties":false}},"outputSchema":{{"type":"object","properties":{{}},"additionalProperties":false}},"writes":[{{"entityKind":"flow.DecisionRun","change":"modified"}}],"effectProgram":{{"kind":"fire_transition","objectIdField":"run_id","objectKind":"flow.DecisionRun","entityArtifactId":"flow.DecisionRun.entity","entityArtifactVersion":"1.0.0","lifecycle":"status","transition":"decide","acceptReceipt":{{"referenceField":"receipt","manifestDigest":"{}","digestProperty":"receipt","resultBindings":{{"choice":"choice"}}}}}}}}"#,
        manifest().0
    ))
}
/// The issued receipt and its persisted acceptance, as a host keeps them.
#[derive(Clone)]
struct Issued {
    receipt: FunctionReceipt,
    acceptance: Acceptance,
}
/// A run cell whose receipt store authenticates by digest; consumption is the
/// cell's own pending-delivery state, never the store's.
struct ReceiptCell {
    cell: Cell,
    issued: BTreeMap<String, Issued>,
}
struct Store<'a>(&'a ReceiptCell, &'a Digest);
impl AcceptedReceiptStore for Store<'_> {
    type Error = Infallible;
    fn resolve(&self, reference: &Digest) -> Result<ReceiptResolution<'_>, Infallible> {
        Ok(match self.0.issued.get(&reference.0) {
            Some(issued) if &issued.receipt.manifest == self.1 => ReceiptResolution::Accepted {
                acceptance: &issued.acceptance,
                receipt: &issued.receipt,
            },
            _ => ReceiptResolution::Unknown,
        })
    }
}
impl CellHost for ReceiptCell {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Infallible;
    fn load(&self, key: &FactKey) -> Result<FactState, Infallible> {
        self.cell.load(key)
    }
    fn resolve_accepted_receipt(
        &self,
        reference: &ReceiptReference,
        manifest: &Digest,
    ) -> Result<Option<ReceiptBinding<JsonObject>>, ReceiptBindingError<Infallible>> {
        bind_receipt(&Store(self, manifest), reference).map(Some)
    }
    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Infallible> {
        self.cell.load_link(key)
    }
    fn commit(
        &mut self,
        commit: CellCommit<FactEvent, JsonObject, JsonObject>,
    ) -> Result<CommitReceipt, CommitError<Infallible>> {
        self.cell.commit(commit)
    }
    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, Infallible> {
        self.cell.perform()
    }
    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, Infallible> {
        self.cell.observe()
    }
    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, Infallible> {
        self.cell.clock()
    }
    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), Infallible> {
        self.cell.publish(receipt)
    }
}
fn decide<'a>(action: &'a ActionRoot, run: &str, receipt: &str, key: &str) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: "flow.decision_run.decide.action",
        action_version: "1.0.0",
        scope: scope(),
        actor: "user:ada".to_owned(),
        approved_intent: None,
        input: rec(json!({"run_id":run,"receipt":receipt})),
        idempotency_key: key.to_owned(),
        object_type: None,
        turn: main_turn(format!("turn-{key}"), 1_000),
        trace: None,
    }
}
/// A run waiting in `awaiting_perform_ask` with its decision command performed
/// (its result delivery pending) under `generation`.
fn waiting_run(cell: &mut ReceiptCell, run: &str, generation: u64) {
    cell.cell
        .commit(CellCommit {
            writes: vec![put_fact(
                FactKey::new(RUN, run),
                FactVersion::ABSENT,
                rec(json!({"run_id":run,"status":"awaiting_perform_ask"})),
            )],
            effects: vec![Effect::Perform(Command {
                id: CommandId(format!("{run}/ask")),
                generation: Generation(generation),
                idempotency_key: IdempotencyKey(format!("{run}/ask/{generation}")),
                freshness: FreshnessPolicy::AppendOnly,
                deadline: None,
                payload: JsonObject::new(),
            })],
            ..CellCommit::empty()
        })
        .unwrap();
    assert!(cell.cell.perform().unwrap().is_some());
}
/// The cell issues an accepted decision receipt for `run`'s command.
fn issue(cell: &mut ReceiptCell, run: &str, generation: u64, choice: &str) -> String {
    let summary = BTreeMap::from([("choice".to_owned(), RuntimeValue::String(choice.to_owned()))]);
    issue_summary(cell, run, generation, summary)
}
fn issue_summary(
    cell: &mut ReceiptCell,
    run: &str,
    generation: u64,
    summary: JsonObject,
) -> String {
    let mut receipt: FunctionReceipt =
        j(include_str!("../../../fixtures/function/receipt.wasm.json"));
    let command = CommandId(format!("{run}/ask"));
    receipt.command_id.clone_from(&command.0);
    receipt.run = RunRef {
        id: run.into(),
        generation,
    };
    receipt.manifest = manifest();
    receipt.outcome = FunctionOutcome::Success(SuccessOutcome {
        output_manifest: norn_ir::function::output_manifest_digest(&[], &summary).unwrap(),
        outputs: Vec::new(),
        summary,
    });
    let digest = receipt.content_digest().unwrap();
    let result_identity = receipt.result_identity().unwrap();
    let acceptance = Acceptance {
        consumed: Consumed::Result {
            command: command.clone(),
            generation: Generation(generation),
        },
        reads: Vec::new(),
        destination: None,
        requires_cell_lane: false,
        record: ResultRecord {
            command: command.clone(),
            generation: Generation(generation),
            attempt: 1,
            receipt: digest.clone(),
            result_identity: result_identity.clone(),
            classification: None,
            reason: None,
        },
        state: CommandState {
            generation: Generation(generation),
            cancelled: false,
            accepted: Some(AcceptedResult {
                generation: Generation(generation),
                result_identity,
                receipt: digest.clone(),
            }),
            reschedules: 0,
        },
    };
    cell.issued.insert(
        digest.0.clone(),
        Issued {
            receipt,
            acceptance,
        },
    );
    digest.0
}
/// Rewrites `run`'s status directly, outside its lifecycle.
fn set_status(cell: &mut ReceiptCell, run: &str, status: &str) {
    let version = cell.load(&FactKey::new(RUN, run)).unwrap().version;
    cell.cell
        .commit(commit_writes(vec![put_fact(
            FactKey::new(RUN, run),
            version,
            rec(json!({"run_id":run,"status":status})),
        )]))
        .unwrap();
}
fn fresh() -> ReceiptCell {
    ReceiptCell {
        cell: Cell::new(|command: &Command<JsonObject>| command.payload.clone()),
        issued: BTreeMap::new(),
    }
}
fn assert_stationary(cell: &mut ReceiptCell, ledger: usize, status: &str, pending: bool) {
    let values = fact_values(cell, &FactKey::new(RUN, "run-1"));
    assert_eq!(values["status"].as_str(), Some(status));
    assert!(!values.contains_key("choice"));
    assert_eq!(cell.cell.ledger().len(), ledger);
    assert_eq!(cell.cell.perform().unwrap().is_some(), pending);
}
#[test]
fn transition_consumes_its_receipt_once_and_fences_prior_delivery() {
    norn_testkit::finite::check_property(["a", "actor-42", "tenant:other", "é"], |request_key| {
        let types = run_types();
        let catalog = TypeCatalog::new(&types);
        let action = decide_action();
        let mut cell = fresh();
        waiting_run(&mut cell, "run-1", 1);
        let receipt = issue(&mut cell, "run-1", 1, "approve");
        let call = decide(&action, "run-1", &receipt, request_key);
        let ledger = cell.cell.ledger().len();
        assert!(matches!(
            commit_action(&mut cell, &catalog, &call, &Allow).unwrap(),
            ActionOutcome::Committed { .. }
        ));
        let values = fact_values(&cell, &FactKey::new(RUN, "run-1"));
        assert_eq!(
            (
                values["status"].as_str(),
                values["choice"].as_str(),
                values["receipt"].as_str()
            ),
            (Some("decided"), Some("approve"), Some(receipt.as_str()))
        );
        assert!(cell.cell.perform().unwrap().is_none());
        assert!(matches!(
            commit_action(&mut cell, &catalog, &call, &Allow).unwrap(),
            ActionOutcome::Replayed { .. }
        ));
        assert_eq!(cell.cell.ledger().len(), ledger + 1);
        set_status(&mut cell, "run-1", "awaiting_perform_ask");
        let ledger = cell.cell.ledger().len();
        let error = commit_action(
            &mut cell,
            &catalog,
            &decide(&action, "run-1", &receipt, "retry"),
            &Allow,
        )
        .unwrap_err();
        assert_eq!(error.code(), "action.receipt_not_pending");
        assert_stationary(&mut cell, ledger, "awaiting_perform_ask", false);
    });
}
#[test]
fn refused_evidence_or_transition_leaves_the_delivery_pending() {
    norn_testkit::finite::check_property(["a", "actor-42", "tenant:other", "é"], |request_key| {
        let types = run_types();
        let catalog = TypeCatalog::new(&types);
        let action = decide_action();
        let mut cell = fresh();
        waiting_run(&mut cell, "run-1", 2);
        let ledger = cell.cell.ledger().len();
        let waiting = "awaiting_perform_ask";
        let stale = issue(&mut cell, "run-1", 1, "approve");
        let foreign = issue(&mut cell, "run-2", 2, "approve");
        let own = issue(&mut cell, "run-1", 2, "approve");
        let untyped = issue_summary(&mut cell, "run-1", 2, BTreeMap::new());
        let unknown = format!("sha256:{}", "e".repeat(64));
        for (receipt, code) in [
            (&foreign, "action.receipt_run_mismatch"),
            (&stale, "action.receipt_not_pending"),
            (&unknown, "action.receipt_unknown"),
            (&untyped, "action.receipt_result_type"),
        ] {
            let refusal = commit_action(
                &mut cell,
                &catalog,
                &decide(&action, "run-1", receipt, receipt),
                &Allow,
            )
            .unwrap_err();
            assert_eq!(refusal.code(), code);
            assert_stationary(&mut cell, ledger, waiting, true);
        }
        let mut body = decide(&action, "run-1", "", "body");
        body.input.insert(
            "receipt".into(),
            JsonValue::Object(rec(json!({"choice":"approve"}))),
        );
        assert!(commit_action(&mut cell, &catalog, &body, &Allow).is_err());
        assert_stationary(&mut cell, ledger, waiting, true);
        for (command, generation, state_generation) in [
            ("run-1/ask", 2, 1),
            ("run-1/other", 1, 1),
            ("run-1/ask", 1, 2),
        ] {
            let forged = &mut cell.issued.get_mut(&stale).unwrap().acceptance;
            forged.consumed = Consumed::Result {
                command: CommandId(command.into()),
                generation: Generation(generation),
            };
            forged.state.generation = Generation(state_generation);
            let refused = commit_action(
                &mut cell,
                &catalog,
                &decide(&action, "run-1", &stale, request_key),
                &Allow,
            )
            .unwrap_err();
            assert_eq!(refused.code(), "action.receipt_binding_mismatch");
            assert_stationary(&mut cell, ledger, waiting, true);
        }
        let call = decide(&action, "run-1", &own, "valid");
        set_status(&mut cell, "run-1", "started");
        let ledger = cell.cell.ledger().len();
        assert!(commit_action(&mut cell, &catalog, &call, &Allow).is_err());
        assert_stationary(&mut cell, ledger, "started", true);
        set_status(&mut cell, "run-1", waiting);
        assert!(matches!(
            commit_action(&mut cell, &catalog, &call, &Allow).unwrap(),
            ActionOutcome::Committed { .. }
        ));
        assert!(cell.cell.perform().unwrap().is_none());
    });
}
