//! RECEIPT-STORE-1 and RECEIPT-CONSUME-1 on the durable SQLite host.
#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "durable receipt scenarios"
)]

use super::{
    common,
    governed_create::{Outcome, action_request, commit},
};

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use norn_cell::export::Exporter;
use norn_cell::function_receipt::{
    FUNCTION_COMMAND_TYPE, FUNCTION_PAYLOAD_TYPE, ReceiptIntakeError,
};
use norn_cell::{CellError, Model, SqliteCell, StoreOptions};
use norn_ir::function::{
    CacheOrigin, Digest, ExecutionProvenance, FunctionInvocation, FunctionOutcome, FunctionReceipt,
    ResourceUse, SuccessOutcome,
};
use norn_ir::{ActionRoot, ObjectTypeDef, PropertyId, RuntimeValue, TransitionId};
use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::receipt_binding::{ReceiptBinding, ReceiptBindingError, ReceiptReference};
use norn_kernel::result_reconciliation::{
    CommandState, Completion, DispatchedCommand, InvalidReceipt, ReceiptValidator, RefusalReason,
    ResultAuthorizer, ResultAuthzRequest, ResultChecks, ResultDenial,
};
use norn_kernel::{
    ActionAuthorizer, ActionAuthzRequest, ActionDenial, ActionOutcome, CellCommit, CellHost,
    Command, CommandId, CommitError, CommitReceipt, Consumed, DueTimer, Effect, FactEvent, FactKey,
    FactMutation, FactState, FactVersion, FactWrite, FreshnessPolicy, Generation, IdempotencyKey,
    LedgerSeq, LinkKey, LinkState, LogicalTime, Observed, Performed, TimerId, TypeCatalog,
};
use norn_testkit::pack_mbt::action_call_object_type;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const RUN: &str = "flow.DeliveryCheck";
const SHIPMENT: &str = "flow.Shipment";
const SCOPE: &str = "org_demo/dev";
const EXECUTOR: &str = "pool.carrier-confirmations";
const DEADLINE: u64 = 1_000_000;
const WITHIN_DEADLINE: u64 = 500_000;

type Sqlite = SqliteCell<FactEvent, JsonObject, JsonObject>;

type Proposal = CellCommit<FactEvent, JsonObject, JsonObject>;

fn decode<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}
fn sha(fill: char) -> Digest {
    Digest(format!("sha256:{}", fill.to_string().repeat(64)))
}
fn manifest() -> Digest {
    sha('d')
}

fn run_type() -> ObjectTypeDef {
    decode(json!({
        "name":RUN, "identity":[{"name":"primary","properties":["run_id"]}],
        "properties":[{"id":"run_id","type":{"kind":"text"}},
            {"id":"status","type":{"kind":"enum","values":[{"value":"started"},
                {"value":"awaiting_perform_confirm"},{"value":"confirmed"}]},"default":"started"},
            {"id":"outcome","type":{"kind":"text"},"constraints":{"nullable":true}},
            {"id":"receipt","type":{"kind":"text"},"constraints":{"nullable":true}}],
        "lifecycles":[{"property":"status","initial":["started"],"transitions":[
            {"id":"ask","from":["started"],"to":"awaiting_perform_confirm"},
            {"id":"confirm","from":["awaiting_perform_confirm"],"to":"confirmed"},
            {"id":"ask_again","from":["confirmed"],"to":"awaiting_perform_confirm"}]}],
        "invariants":[{"id":"never_publish_held","classification":"integrity","rule":{"ruleId":"never_publish_held","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"option","inner":{"kind":"text","maxBytes":65536}},"op":{"kind":"read","path":{"alias":"self","property":"outcome"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"un","fun":"is-some","arg":0}},{"id":6,"ty":{"kind":"bool"},"op":{"kind":"if","cond":1,"then":{"lets":[{"id":2,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"unwrap","value":0}},{"id":3,"ty":{"kind":"text","maxBytes":65536},"op":{"kind":"const","value":{"kind":"text","value":"held"}}},{"id":4,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":2,"rhs":3}}],"result":4},"otherwise":{"lets":[{"id":5,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}}],"result":5}}}],"result":6}}},
            "message":"a held delivery is never published"}]
    }))
}

fn model() -> Model {
    Model::from_definitions(&[
        run_type(), action_call_object_type(),
        decode(json!({"name":SHIPMENT,"properties":[{"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}]})),
        decode(json!({"name":FUNCTION_COMMAND_TYPE,"properties":[{"id":"state","type":{"kind":"json-ext"}}]})),
    ], &[]).unwrap()
}

fn action(manifest: &Digest) -> ActionRoot {
    decode(json!({
        "actionId":"flow.delivery_check.confirm", "title":"Confirm delivery",
        "scopeRequired":["orgId","environmentId"], "idempotent":false, "ledgered":true,
        "inputSchema":{"type":"object","properties":{"run_id":{"type":"string"},"receipt":{"type":"string"}},
            "required":["run_id","receipt"],"additionalProperties":false},
        "outputSchema":{"type":"object","properties":{},"additionalProperties":false},
        "writes":[{"entityKind":RUN,"change":"modified"}],
        "effectProgram":{"kind":"fire_transition","objectIdField":"run_id","objectKind":RUN,
            "entityArtifactId":"flow.DeliveryCheck.entity","entityArtifactVersion":"1.0.0",
            "lifecycle":"status","transition":"confirm","acceptReceipt":{"referenceField":"receipt",
                "manifestDigest":manifest.0,"digestProperty":"receipt","resultBindings":{"outcome":"outcome"}}}
    }))
}

#[derive(Clone, Copy)]
struct Caller(bool);

impl ActionAuthorizer for Caller {
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.0.then_some(()).ok_or(ActionDenial::Invisible)
    }
}

#[derive(Clone, Copy)]
struct Contract(bool);

impl ResultAuthorizer for Contract {
    fn authorize(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        (self.0 && request.authority.id == "svc.delivery-confirmation")
            .then_some(())
            .ok_or_else(|| ResultDenial {
                reason: "authority revoked".into(),
            })
    }
}

impl ReceiptValidator for Contract {
    fn validate(
        &self,
        _: &DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), InvalidReceipt> {
        (receipt.attempt == 1 && matches!(receipt.outcome, FunctionOutcome::Success(_)))
            .then_some(())
            .ok_or_else(|| InvalidReceipt {
                reason: "receipt contract".into(),
            })
    }
}

fn dispatch(tenant: &str, world: &str) -> DispatchedCommand {
    let invocation: FunctionInvocation = decode(json!({
        "tenant":tenant, "world":world, "authority":{"id":"svc.delivery-confirmation","kind":"service"},
        "commandId":"run-1/confirm", "run":{"id":"run-1","generation":1}, "manifest":manifest().0,
        "inputs":{"trackingRef":"TRK-run-1"}, "blobs":{}, "provenanceCommit":1,
        "dependency":{"facts":[{"objectType":SHIPMENT,"key":"ship-1","version":1}],"predicates":[],"collections":[]},
        "freshness":"relevant_state", "destination":null, "deadlineMillis":DEADLINE,
        "retry":{"maxAttempts":2,"maxCostUnits":100}, "fencing":{"cancellationGeneration":0,"token":"fence-run-1"}
    }));
    DispatchedCommand::pin(invocation, sha('7')).unwrap()
}

fn answer(dispatch: &DispatchedCommand, outcome: &str) -> FunctionReceipt {
    let summary = BTreeMap::from([("outcome".into(), RuntimeValue::String(outcome.into()))]);
    function_receipt(
        dispatch,
        EXECUTOR,
        "carrier-pool/node-1",
        (1, 1),
        FunctionOutcome::Success(SuccessOutcome {
            output_manifest: norn_ir::function::output_manifest_digest(&[], &summary).unwrap(),
            outputs: Vec::new(),
            summary,
        }),
    )
}

pub(super) fn function_receipt(
    dispatch: &DispatchedCommand,
    executor: &str,
    placement: &str,
    (cpu_millis, wall_millis): (u64, u64),
    outcome: FunctionOutcome,
) -> FunctionReceipt {
    FunctionReceipt {
        command_id: dispatch.invocation.command_id.clone(),
        run: dispatch.invocation.run.clone(),
        attempt: 1,
        dispatch: dispatch.dispatch.clone(),
        manifest: dispatch.invocation.manifest.clone(),
        execution_profile: dispatch.execution_profile.clone(),
        input_identity: dispatch.input_identity.clone(),
        dependency_token: dispatch.dependency_token.clone(),
        outcome,
        provenance: ExecutionProvenance {
            executor: executor.into(),
            placement: placement.into(),
            runtime: sha('5'),
        },
        resources: ResourceUse {
            cpu_millis,
            wall_millis,
            peak_memory_bytes: 0,
            output_bytes: 0,
            fuel: None,
        },
        cache: CacheOrigin::Miss {},
    }
}

fn open(path: &Path, scope: &str, receipt: &FunctionReceipt) -> Sqlite {
    let encoded = decode::<JsonObject>(serde_json::to_value(receipt).unwrap());
    let command = receipt.command_id.clone();
    let mut cell = Sqlite::open(
        path,
        model(),
        StoreOptions::default(),
        scope,
        move |message: &Command<JsonObject>| {
            assert_eq!(message.id.0, command);
            encoded.clone()
        },
    )
    .unwrap();
    cell.set_result_authorizer(Some(Box::new(Contract(true))));
    cell
}

fn put(kind: &str, id: &str, version: u64, values: Value) -> FactWrite {
    FactWrite {
        key: FactKey::new(kind, id),
        expected: FactVersion(version),
        mutation: FactMutation::Put {
            values: decode(values),
        },
    }
}

#[rustfmt::skip]
fn waiting_proposal(run: &str, prior: Option<FactVersion>) -> Proposal {
    let key = FactKey::new(RUN, run);
    let (from, to, transition) = if prior.is_some() { ("confirmed", "awaiting_perform_confirm", "ask_again") } else { ("started", "awaiting_perform_confirm", "ask") };
    let mut events = Vec::new();
    if prior.is_none() { events.push(FactEvent::Created { key: key.clone(), values: decode(json!({"run_id":run,"status":from})) }); }
    events.push(FactEvent::Transitioned { key, lifecycle: PropertyId("status".into()), transition: TransitionId(transition.into()), from: from.into(), to: to.into() });
    Proposal { writes: vec![put(RUN, run, prior.unwrap_or(FactVersion::ABSENT).0, json!({"run_id":run,"status":to}))], events, ..Proposal::empty() }
}

#[rustfmt::skip]
pub(super) fn perform(cell: &mut Sqlite, dispatch: &DispatchedCommand) {
    let state = norn_ir::runtime::encode(&CommandState::dispatched(dispatch)).unwrap();
    let invocation = norn_ir::runtime::encode(&dispatch.invocation).unwrap();
    cell.commit(Proposal {
        writes: vec![put(FUNCTION_COMMAND_TYPE, &dispatch.invocation.command_id, 0, json!({"state":state}))],
        effects: vec![Effect::Perform(Command { id: dispatch.command_id(), generation: dispatch.generation(), idempotency_key: IdempotencyKey(format!("{}/1", dispatch.invocation.command_id)), freshness: dispatch.freshness().unwrap(), deadline: None, payload: BTreeMap::from([("type".into(), JsonValue::String(FUNCTION_PAYLOAD_TYPE.into())), ("invocation".into(), invocation)]) })],
        ..Proposal::empty()
    }).unwrap();
    assert!(cell.perform().unwrap().is_some());
}

fn retain_as(
    cell: &mut Sqlite,
    dispatch: &DispatchedCommand,
    receipt: &FunctionReceipt,
    executor: Option<&str>,
    authorized: bool,
) -> Result<Digest, ReceiptIntakeError> {
    cell.retain_function_receipt(
        dispatch,
        &Completion {
            receipt,
            command: &dispatch.command_id(),
            generation: dispatch.generation(),
            authenticated_executor: executor,
        },
        &ResultChecks {
            authorizer: &Contract(authorized),
            validator: &Contract(true),
        },
    )
}

fn retain(
    cell: &mut Sqlite,
    dispatch: &DispatchedCommand,
    receipt: &FunctionReceipt,
) -> Result<Digest, ReceiptIntakeError> {
    retain_as(cell, dispatch, receipt, Some(EXECUTOR), true)
}

struct Fixture {
    dir: tempfile::TempDir,
    path: PathBuf,
    cell: Sqlite,
    dispatch: DispatchedCommand,
    receipt: FunctionReceipt,
}

impl Fixture {
    fn new(outcome: &str) -> Self {
        Self::with(SCOPE, dispatch(SCOPE, "main"), |dispatch| {
            answer(dispatch, outcome)
        })
    }

    fn with(
        scope: &str,
        dispatch: DispatchedCommand,
        receipt: impl FnOnce(&DispatchedCommand) -> FunctionReceipt,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cell.sqlite");
        let receipt = receipt(&dispatch);
        let mut cell = open(&path, scope, &receipt);
        let mut seed = waiting_proposal("run-1", None);
        seed.writes
            .insert(0, put(SHIPMENT, "ship-1", 0, json!({"note":"in transit"})));
        cell.commit(seed).unwrap();
        perform(&mut cell, &dispatch);
        Self {
            dir,
            path,
            cell,
            dispatch,
            receipt,
        }
    }

    fn retain(&mut self) -> Digest {
        retain(&mut self.cell, &self.dispatch, &self.receipt).unwrap()
    }
    fn sibling(&self) -> Sqlite {
        open(&self.path, SCOPE, &self.receipt)
    }
}

fn call(
    host: &mut impl CellHost<
        Event = FactEvent,
        Command = JsonObject,
        Input = JsonObject,
        Error = CellError,
    >,
    manifest: &Digest,
    run: &str,
    digest: &Digest,
    key: &str,
    allowed: bool,
) -> Outcome {
    let action = action(manifest);
    let mut request = action_request(
        &action,
        ("flow.delivery_check.confirm.action", "1.0.0"),
        ("user:dispatcher", SCOPE),
        key,
        LogicalTime::from_millis(1_000),
        decode(json!({"run_id":run,"receipt":digest.0})),
    );
    request.turn.id = format!("turn-{key}");
    commit(
        host,
        &TypeCatalog::new(&[run_type()]),
        &request,
        &Caller(allowed),
    )
}

fn confirm(
    host: &mut impl CellHost<
        Event = FactEvent,
        Command = JsonObject,
        Input = JsonObject,
        Error = CellError,
    >,
    digest: &Digest,
    key: &str,
) -> Outcome {
    call(host, &manifest(), "run-1", digest, key, true)
}

fn refusal(outcome: Outcome, code: &str) {
    let err = outcome.unwrap_err();
    assert_eq!(err.code(), code, "{err}");
}

fn committed(outcome: Outcome) {
    assert!(matches!(outcome.unwrap(), ActionOutcome::Committed { .. }));
}

fn run_values(cell: &Sqlite, run: &str) -> JsonObject {
    cell.load(&FactKey::new(RUN, run)).unwrap().values.unwrap()
}

fn check_run(cell: &Sqlite, run: &str, confirmed: bool) {
    let values = run_values(cell, run);
    let (status, outcome) = if confirmed {
        ("confirmed", Some("delivered"))
    } else {
        ("awaiting_perform_confirm", None)
    };
    assert_eq!(
        values.get("status").and_then(JsonValue::as_str),
        Some(status)
    );
    let actual = values
        .get("outcome")
        .filter(|value| **value != JsonValue::Null);
    assert_eq!(
        actual,
        outcome.map(|text| JsonValue::String(text.into())).as_ref()
    );
}

fn reference(digest: &Digest) -> ReceiptReference {
    ReceiptReference::parse(&JsonValue::String(digest.0.clone())).unwrap()
}
fn accepted(cell: &Sqlite, digest: &Digest) -> bool {
    matches!(
        cell.resolve_accepted_receipt(&reference(digest), &manifest()),
        Ok(Some(_))
    )
}
fn count(cell: &Sqlite) -> usize {
    cell.commits().unwrap().len()
}
fn pending(cell: &Sqlite) -> usize {
    cell.pending_commands().unwrap().len()
}

fn bump(cell: &mut Sqlite, millis: u64) {
    cell.advance_to(LogicalTime::from_millis(millis));
    let run = format!("run-{millis}");
    cell.commit(Proposal {
        writes: vec![put(RUN, &run, 0, json!({"run_id":run,"status":"started"}))],
        ..Proposal::empty()
    })
    .unwrap();
}

#[test]
fn retained_receipt_commits_its_transition_and_consumption_atomically_across_a_crash() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &("key-[a-z]{1,14}", 1usize..6),
        |(key, retries)| {
            let mut f = Fixture::new("delivered");
            let [before, after] =
                ["before.sqlite", "after.sqlite"].map(|name| f.dir.path().join(name));
            let digest = f.retain();
            assert_eq!(
                (&digest, f.retain()),
                (&f.receipt.content_digest().unwrap(), digest.clone())
            );
            let base = count(&f.cell);
            common::crash_image(&f.path, &before);
            committed(confirm(&mut f.cell, &digest, &key));
            check_run(&f.cell, "run-1", true);
            assert_eq!(
                run_values(&f.cell, "run-1")
                    .get("receipt")
                    .and_then(JsonValue::as_str),
                Some(digest.0.as_str())
            );
            assert_eq!(count(&f.cell), base.saturating_add(1));
            for _ in 0..retries {
                assert!(matches!(
                    confirm(&mut f.cell, &digest, &key).unwrap(),
                    ActionOutcome::Replayed { .. }
                ));
            }
            assert_eq!(count(&f.cell), base.saturating_add(1));
            common::crash_image(&f.path, &after);
            drop(f.cell);

            let mut recovered = open(&before, SCOPE, &f.receipt);
            check_run(&recovered, "run-1", false);
            assert_eq!(count(&recovered), base);
            committed(confirm(&mut recovered, &digest, &key));
            check_run(&recovered, "run-1", true);
            for image in [&after, &f.path] {
                let mut reopened = open(image, SCOPE, &f.receipt);
                check_run(&reopened, "run-1", true);
                let count_before = count(&reopened);
                assert_eq!(count_before, base.saturating_add(1));
                let version = reopened.load(&FactKey::new(RUN, "run-1")).unwrap().version;
                reopened
                    .commit(waiting_proposal("run-1", Some(version)))
                    .unwrap();
                refusal(
                    confirm(&mut reopened, &digest, "second"),
                    "action.receipt_replayed",
                );
                check_run(&reopened, "run-1", false);
                assert_eq!(count(&reopened), count_before.saturating_add(1));
            }
            Ok(())
        },
    );
}

#[test]
fn foreign_scope_or_world_evidence_is_never_retained_or_resolved() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &("org_other[a-z]{1,8}/dev", "fork-[a-z]{1,10}"),
        |(other, fork)| {
            for (tenant, world) in [(other.as_str(), "main"), (SCOPE, fork.as_str())] {
                let mut f =
                    Fixture::with(SCOPE, dispatch(tenant, world), |d| answer(d, "delivered"));
                let base = count(&f.cell);
                let result = retain(&mut f.cell, &f.dispatch, &f.receipt);
                assert!(
                    matches!(
                        result,
                        Err(ReceiptIntakeError::Refused {
                            reason: RefusalReason::OutOfScope { .. },
                            ..
                        })
                    ),
                    "{tenant} {world}: {result:?}"
                );
                refusal(
                    confirm(&mut f.cell, &f.receipt.content_digest().unwrap(), "foreign"),
                    "action.receipt_unknown",
                );
                check_run(&f.cell, "run-1", false);
                assert_eq!(count(&f.cell), base);
            }
            let mut local = Fixture::new("delivered");
            let digest = local.retain();
            let mut foreign =
                Fixture::with(other.as_str(), dispatch(other.as_str(), "main"), |d| {
                    answer(d, "delivered")
                });
            let base = count(&foreign.cell);
            refusal(
                confirm(&mut foreign.cell, &digest, "foreign"),
                "action.receipt_unknown",
            );
            check_run(&foreign.cell, "run-1", false);
            assert_eq!(count(&foreign.cell), base);
            assert!(accepted(&local.cell, &digest));
            Ok(())
        },
    );
}

#[test]
fn dispatch_identity_and_retry_checks() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &("TRK-other[a-z]{1,12}", "other-[a-z]{1,10}"),
        |(tracking, outcome)| {
            let mut f = Fixture::new("delivered");
            f.cell.commit(waiting_proposal("run-2", None)).unwrap();
            let base = count(&f.cell);
            let mut invocation = f.dispatch.invocation.clone();
            invocation
                .inputs
                .insert("trackingRef".into(), JsonValue::String(tracking));
            let other = DispatchedCommand::pin(invocation, sha('7')).unwrap();
            let mut forged = f.dispatch.clone();
            forged.input_identity = sha('9');
            let tampered = answer(&f.dispatch, &outcome);
            for (dispatch, receipt) in [
                (&other, &answer(&other, "delivered")),
                (&forged, &f.receipt),
                (&f.dispatch, &tampered),
            ] {
                assert!(matches!(
                    retain(&mut f.cell, dispatch, receipt),
                    Err(ReceiptIntakeError::DispatchMismatch)
                ));
            }
            refusal(
                confirm(&mut f.cell, &tampered.content_digest().unwrap(), "tampered"),
                "action.receipt_unknown",
            );
            let digest = f.retain();
            assert_eq!(f.retain(), digest);
            for (executor, authorized) in [(None, true), (Some(EXECUTOR), false)] {
                let result = retain_as(&mut f.cell, &f.dispatch, &f.receipt, executor, authorized);
                assert!(
                    matches!(
                        (executor, &result),
                        (
                            None,
                            Err(ReceiptIntakeError::Refused {
                                reason: RefusalReason::Unauthenticated,
                                ..
                            })
                        ) | (
                            Some(_),
                            Err(ReceiptIntakeError::Refused {
                                reason: RefusalReason::Unauthorized { .. },
                                ..
                            })
                        )
                    ),
                    "{result:?}"
                );
            }
            forged = f.dispatch.clone();
            forged.dependency_token = sha('9');
            for (dispatch, receipt) in [(&forged, &f.receipt), (&f.dispatch, &tampered)] {
                assert!(matches!(
                    retain(&mut f.cell, dispatch, receipt),
                    Err(ReceiptIntakeError::DispatchMismatch)
                ));
            }
            for (manifest, run, key, code) in [
                (sha('e'), "run-1", "manifest", "action.receipt_unknown"),
                (manifest(), "run-2", "run", "action.receipt_run_mismatch"),
            ] {
                refusal(call(&mut f.cell, &manifest, run, &digest, key, true), code);
                check_run(&f.cell, run, false);
            }
            assert_eq!(count(&f.cell), base);
            assert!(accepted(&f.cell, &digest));

            let mut f = Fixture::with(SCOPE, dispatch(SCOPE, "main"), |d| {
                let mut r = answer(d, "delivered");
                r.input_identity = sha('8');
                r
            });
            let result = retain(&mut f.cell, &f.dispatch, &f.receipt);
            assert!(
                matches!(
                    result,
                    Err(ReceiptIntakeError::Refused {
                        reason: RefusalReason::InputsDiffer,
                        ..
                    })
                ),
                "{result:?}"
            );
            refusal(
                confirm(&mut f.cell, &f.receipt.content_digest().unwrap(), "inputs"),
                "action.receipt_unknown",
            );
            check_run(&f.cell, "run-1", false);
            Ok(())
        },
    );
}

#[test]
fn evidence_is_fenced_at_intake_and_resolution() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &(1_000_001u64..2_000_000),
        |expired| {
            for fence in ["shipment", "local", "sibling", "authority", "unsupported"] {
                let mut f = Fixture::new("delivered");
                let digest = f.retain();
                assert!(accepted(&f.cell, &digest));
                match fence {
                    "shipment" => {
                        f.cell
                            .commit(Proposal {
                                writes: vec![put(
                                    SHIPMENT,
                                    "ship-1",
                                    1,
                                    json!({"note":"rerouted"}),
                                )],
                                ..Proposal::empty()
                            })
                            .unwrap();
                        assert!(!accepted(&f.cell, &digest));
                    }
                    "local" => f.cell.advance_to(LogicalTime::from_millis(expired)),
                    "sibling" => {
                        bump(&mut f.sibling(), expired);
                        assert!(f.cell.now() < LogicalTime::from_millis(DEADLINE));
                    }
                    "authority" => f
                        .cell
                        .set_result_authorizer(Some(Box::new(Contract(false)))),
                    "unsupported" => f.cell.set_result_authorizer(None),
                    _ => unreachable!(),
                }
                let base = count(&f.cell);
                let code = if fence == "unsupported" {
                    "action.receipt_effect_unsupported"
                } else {
                    "action.receipt_not_accepted"
                };
                refusal(confirm(&mut f.cell, &digest, fence), code);
                check_run(&f.cell, "run-1", false);
                assert_eq!((count(&f.cell), pending(&f.cell)), (base, 1));
                if matches!(fence, "authority" | "unsupported") {
                    f.cell.set_result_authorizer(Some(Box::new(Contract(true))));
                    assert!(accepted(&f.cell, &digest));
                    if fence == "authority" {
                        committed(confirm(&mut f.cell, &digest, "restored"));
                        check_run(&f.cell, "run-1", true);
                    }
                }
            }
            let mut f = Fixture::new("delivered");
            let mut invocation = f.dispatch.invocation.clone();
            invocation.freshness = norn_ir::function::FreshnessMode::DestinationCas;
            let destination = DispatchedCommand::pin(invocation, sha('7')).unwrap();
            let mut absent = open(&f.dir.path().join("no-dispatch.sqlite"), SCOPE, &f.receipt);
            assert!(matches!(
                retain(
                    &mut absent,
                    &destination,
                    &answer(&destination, "delivered")
                ),
                Err(ReceiptIntakeError::Unsupported)
            ));
            bump(&mut f.sibling(), expired);
            let result = retain(&mut f.cell, &f.dispatch, &f.receipt);
            assert!(
                matches!(
                    result,
                    Err(ReceiptIntakeError::Refused {
                        reason: RefusalReason::DeadlinePassed { .. },
                        ..
                    })
                ),
                "{result:?}"
            );
            refusal(
                confirm(&mut f.cell, &f.receipt.content_digest().unwrap(), "expired"),
                "action.receipt_unknown",
            );
            Ok(())
        },
    );
}

#[test]
fn governing_law_and_caller_authority_still_decide_publication() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &("refused-[a-z]{1,12}", 1usize..5),
        |(key, retries)| {
            for (outcome, allowed) in [("held", true), ("delivered", false)] {
                let mut f = Fixture::new(outcome);
                let (digest, base) = (f.retain(), count(&f.cell));
                for i in 0..retries {
                    let err = call(
                        &mut f.cell,
                        &manifest(),
                        "run-1",
                        &digest,
                        &format!("{key}-{i}"),
                        allowed,
                    )
                    .unwrap_err();
                    assert!(!err.code().starts_with("action.receipt_"), "{err}");
                }
                check_run(&f.cell, "run-1", false);
                let commits = f.cell.commits().unwrap();
                assert!(
                    commits.get(base..).expect("commit suffix").iter().all(|c| c
                        .consumed
                        .is_none()
                        && c.written.is_empty()
                        && c.linked.is_empty())
                );
                assert!(accepted(&f.cell, &digest));
                if !allowed {
                    committed(confirm(&mut f.cell, &digest, "authorized"));
                    check_run(&f.cell, "run-1", true);
                }
            }
            Ok(())
        },
    );
}

pub(super) struct InterceptedCell<'a> {
    cell: RefCell<&'a mut Sqlite>,
    after_resolve: RefCell<Option<Race<'a>>>,
    drop_stamped_links: bool,
}

type Race<'a> = Box<dyn FnOnce(&mut Sqlite) + 'a>;

impl<'a> InterceptedCell<'a> {
    pub(super) fn with_stamped_links(cell: &'a mut Sqlite, keep_links: bool) -> Self {
        Self {
            cell: RefCell::new(cell),
            after_resolve: RefCell::new(None),
            drop_stamped_links: !keep_links,
        }
    }
}

#[rustfmt::skip]
impl CellHost for InterceptedCell<'_> {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = CellError;

    fn load(&self, key: &FactKey) -> Result<FactState, CellError> { self.cell.borrow().load(key) }
    fn supports_reference_reads(&self) -> bool { self.cell.borrow().supports_reference_reads() }
    fn load_reference(&self, key: &FactKey, max_bytes: u64) -> Result<Option<norn_kernel::BoundedFact>, CellError> { self.cell.borrow().load_reference(key, max_bytes) }
    fn load_bounded(&self, key: &FactKey, max_bytes: u64) -> Result<Option<norn_kernel::BoundedFact>, CellError> { self.cell.borrow().load_bounded(key, max_bytes) }
    fn read_link_targets(&self, source: &FactKey, link: &str, max_targets: usize, max_key_bytes: u64) -> Result<Option<Vec<norn_kernel::LinkReadTarget>>, CellError> { self.cell.borrow().read_link_targets(source, link, max_targets, max_key_bytes) }
    fn commit_stamped(&mut self, mut proposal: Proposal, proof: norn_kernel::CreatorStampProof, references: Option<norn_kernel::action_commit::ActionReferenceReads>, quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>) -> Result<CommitReceipt, CommitError<CellError>> {
        if self.drop_stamped_links { proposal.links.clear(); }
        self.cell.get_mut().commit_stamped(proposal, proof, references, quantity)
    }
    fn commit_action_references(&mut self, commit: Proposal, proof: norn_kernel::action_commit::ActionReferenceReads, quantity: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>) -> Result<CommitReceipt, CommitError<CellError>> { self.cell.get_mut().commit_action_references(commit, proof, quantity) }
    fn resolve_accepted_receipt(&self, reference: &ReceiptReference, manifest: &Digest) -> Result<Option<ReceiptBinding<JsonObject>>, ReceiptBindingError<CellError>> {
        let binding = self.cell.borrow().resolve_accepted_receipt(reference, manifest);
        if let Some(race) = self.after_resolve.borrow_mut().take() { let mut cell = self.cell.borrow_mut(); race(&mut cell); }
        binding
    }
    fn load_link(&self, key: &LinkKey) -> Result<LinkState, CellError> { self.cell.borrow().load_link(key) }
    fn commit(&mut self, commit: Proposal) -> Result<CommitReceipt, CommitError<CellError>> { self.cell.get_mut().commit(commit) }
    fn perform(&mut self) -> Result<Option<Performed<JsonObject>>, CellError> { self.cell.get_mut().perform() }
    fn observe(&mut self) -> Result<Option<Observed<JsonObject>>, CellError> { self.cell.get_mut().observe() }
    fn clock(&mut self) -> Result<Option<DueTimer<JsonObject>>, CellError> { self.cell.get_mut().clock() }
    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), CellError> { self.cell.get_mut().publish(receipt) }
}

fn race(mut cell: Sqlite, digest: &Digest, race: impl FnOnce(&mut Sqlite)) -> (Sqlite, Outcome) {
    let mut host = InterceptedCell::with_stamped_links(&mut cell, true);
    *host.after_resolve.get_mut() = Some(Box::new(race));
    let outcome = confirm(&mut host, digest, "loser");
    assert!(
        host.after_resolve.get_mut().is_none(),
        "must reach receipt resolution"
    );
    drop(host);
    (cell, outcome)
}

#[test]
fn competing_consumptions_have_exactly_one_winner() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &"winner-[a-z]{1,10}",
        |winner| {
            for separate_handle in [false, true] {
                let mut f = Fixture::new("delivered");
                let (digest, base) = (f.retain(), count(&f.cell));
                let mut sibling = separate_handle.then(|| f.sibling());
                if let Some(cell) = &mut sibling {
                    cell.advance_to(LogicalTime::from_millis(WITHIN_DEADLINE));
                }
                let (mut cell, outcome) = race(f.cell, &digest, |cell| {
                    committed(confirm(sibling.as_mut().unwrap_or(cell), &digest, &winner));
                });
                refusal(outcome, "action.receipt_not_pending");
                check_run(&cell, "run-1", true);
                assert_eq!(count(&cell), base.saturating_add(1));
                if !separate_handle {
                    assert!(matches!(
                        confirm(&mut cell, &digest, &winner).unwrap(),
                        ActionOutcome::Replayed { .. }
                    ));
                    assert_eq!(count(&cell), base.saturating_add(1));
                }
            }
            Ok(())
        },
    );
}

#[test]
fn resolved_receipts_recheck_command_state_clock_and_authority_at_commit() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &(500_000u64..999_999, 1_000_001u64..2_000_000),
        |(within, expired)| {
            for change in ["cancel", "within", "past", "revoke"] {
                let mut f = Fixture::new("delivered");
                let (digest, base, mut sibling) = (f.retain(), count(&f.cell), f.sibling());
                let (mut cell, result) = race(f.cell, &digest, |cell| match change {
                    "cancel" => {
                        let state = CommandState::dispatched(&f.dispatch).cancel().unwrap();
                        sibling
                            .commit(Proposal {
                                writes: vec![put(
                                    FUNCTION_COMMAND_TYPE,
                                    "run-1/confirm",
                                    1,
                                    json!({"state":state}),
                                )],
                                ..Proposal::empty()
                            })
                            .unwrap();
                    }
                    "within" => bump(&mut sibling, within),
                    "past" => bump(&mut sibling, expired),
                    "revoke" => cell.set_result_authorizer(Some(Box::new(Contract(false)))),
                    _ => unreachable!(),
                });
                if change == "within" {
                    committed(result);
                    check_run(&cell, "run-1", true);
                    assert_eq!(pending(&cell), 0);
                    continue;
                }
                refusal(
                    result,
                    if change == "cancel" {
                        "decision.stale_state"
                    } else {
                        "action.receipt_not_accepted"
                    },
                );
                check_run(&cell, "run-1", false);
                assert_eq!(
                    (pending(&cell), count(&cell)),
                    (1, base.saturating_add(usize::from(change != "revoke")))
                );
                if change == "cancel" {
                    refusal(
                        confirm(&mut cell, &digest, "retry"),
                        "action.receipt_not_accepted",
                    );
                    check_run(&cell, "run-1", false);
                }
                if change == "revoke" {
                    cell.set_result_authorizer(Some(Box::new(Contract(true))));
                    assert!(accepted(&cell, &digest));
                }
            }
            Ok(())
        },
    );
}

#[test]
fn a_fork_never_retains_or_resolves_evidence() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &"what-if-[a-z]{1,12}",
        |world| {
            let mut f = Fixture::new("delivered");
            let digest = f.retain();
            let store = f
                .cell
                .owner()
                .fork(&world, &f.cell.owner().verified_head().unwrap())
                .unwrap();
            let mut fork = Sqlite::new(store, SCOPE, |_| panic!("a fork never performs")).unwrap();
            fork.set_result_authorizer(Some(Box::new(Contract(true))));
            let before = fork.owner().image().unwrap();
            assert!(matches!(
                retain(&mut fork, &f.dispatch, &f.receipt),
                Err(ReceiptIntakeError::Unsupported)
            ));
            refusal(
                confirm(&mut fork, &digest, "fork"),
                "action.receipt_unknown",
            );
            check_run(&fork, "run-1", false);
            assert_eq!(fork.owner().image().unwrap(), before);
            assert!(accepted(&f.cell, &digest));
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(restore_evidence(&f, &digest, &world));
            Ok(())
        },
    );
}

#[rustfmt::skip]
async fn restore_evidence(f:&Fixture,digest:&Digest,key:&str) {
    let mut exporter = Exporter::local(&f.dir.path().join("export")).unwrap();
    common::export_all(f.cell.owner(), &mut exporter).await;
    let bindings = exporter.verify().await.unwrap().bindings;
    let path = f.dir.path().join("restore.sqlite");
    norn_cell::HostStore::restore_from(&mut exporter, &path, model(), SCOPE, &bindings, StoreOptions::default()).await.unwrap();
    let mut restored = open(&path, SCOPE, &f.receipt);
    check_run(&restored, "run-1", false);
    refusal(confirm(&mut restored,digest,key), "action.receipt_unknown");
    check_run(&restored, "run-1", false);
    assert!(accepted(&f.cell,digest));
}

#[test]
fn only_a_bare_refusal_skips_the_embedded_acceptance_authority_check() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &("other-[a-z]{1,12}", 2u64..100_000),
        |(other, generation)| {
            let mut f = Fixture::new("delivered");
            let digest = f.retain();
            let (_, _, acceptance) = f
                .cell
                .resolve_accepted_receipt(&reference(&digest), &manifest())
                .unwrap()
                .unwrap()
                .into_parts();
            let (base, cell) = (count(&f.cell), &mut f.cell);
            cell.set_result_authorizer(Some(Box::new(Contract(false))));
            let writes = vec![put(
                RUN,
                "run-1",
                1,
                json!({"run_id":"run-1","status":"awaiting_perform_confirm","outcome":"delivered"}),
            )];
            for writes in [writes, Vec::new()] {
                let proposal = acceptance.commit(writes, Vec::new(), Vec::new()).unwrap();
                assert!(matches!(
                    cell.commit(proposal),
                    Err(CommitError::ReceiptNotAccepted { .. })
                ));
            }
            let event = FactEvent::CommandEnqueued {
                command_id: "run-1/other".into(),
                generation: 1,
                idempotency_key: "other".into(),
                action_call: "none".into(),
                payload: JsonObject::new(),
            };
            let effect = Effect::CancelTimer(TimerId(other.clone()));
            for (events, effects) in [(vec![event], vec![]), (vec![], vec![effect])] {
                assert!(matches!(
                    cell.commit(Proposal {
                        consumes: Some(acceptance.consumed.clone()),
                        events,
                        effects,
                        ..Proposal::empty()
                    }),
                    Err(CommitError::ReceiptNotAccepted { .. })
                ));
            }
            for consumed in [
                Consumed::Result {
                    command: CommandId(other.clone()),
                    generation: Generation(generation),
                },
                Consumed::Timer {
                    id: TimerId(other),
                    incarnation: LedgerSeq(1),
                },
            ] {
                assert!(matches!(
                    cell.commit_result_refusal(consumed),
                    Err(CommitError::ReceiptNotAccepted { .. })
                ));
            }
            check_run(cell, "run-1", false);
            assert_eq!((count(cell), pending(cell)), (base, 1));
            let attached = cell.attributed(
                vec![norn_ir::runtime_object! { "type" => "test.bookkeeping" }],
                |cell| cell.commit_result_refusal(acceptance.consumed.clone()),
            );
            assert!(matches!(
                attached,
                Err(CommitError::ReceiptNotAccepted { .. })
            ));
            assert_eq!(pending(cell), 1);
            cell.commit_result_refusal(acceptance.consumed).unwrap();
            assert_eq!(pending(cell), 0);
            check_run(cell, "run-1", false);
            Ok(())
        },
    );
}

#[test]
fn the_floor_classifier_meets_stale_generations_and_non_text_types() {
    norn_testkit::check_property(
        &norn_testkit::Settings::new(file!()).cases(8),
        &(2u64..u64::MAX, proptest::num::u32::ANY),
        |(stale, tag)| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("cell.sqlite");
            let mut receipt = answer(&dispatch(SCOPE, "main"), "delivered");
            receipt.command_id = "plain-1".into();
            let mut cell = open(&path, SCOPE, &receipt);
            let plain = CommandId("plain-1".into());
            cell.commit(Proposal {
                effects: vec![Effect::Perform(Command {
                    id: plain.clone(),
                    generation: Generation(1),
                    idempotency_key: IdempotencyKey("plain-1/1".into()),
                    freshness: FreshnessPolicy::AppendOnly,
                    deadline: None,
                    payload: decode(json!({"type":tag})),
                })],
                ..Proposal::empty()
            })
            .unwrap();
            assert!(cell.perform().unwrap().is_some());
            bump(&mut open(&path, SCOPE, &receipt), WITHIN_DEADLINE);
            let consume = |generation| {
                Proposal::empty().consuming(Consumed::Result {
                    command: plain.clone(),
                    generation: Generation(generation),
                })
            };
            for generation in [stale, 9_007_199_254_740_993, u64::MAX] {
                assert!(
                    matches!(
                        cell.commit(consume(generation)),
                        Err(CommitError::NotPending { .. })
                    ),
                    "{generation}"
                );
            }
            cell.advance_to(LogicalTime::from_millis(WITHIN_DEADLINE));
            cell.commit(consume(1)).unwrap();
            assert_eq!(pending(&cell), 0);
            Ok(())
        },
    );
}
