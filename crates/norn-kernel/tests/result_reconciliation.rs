#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test crate"
)]

//! Result reconciliation: the
//! fixtures over the records in `fixtures/function`.
//!
//! Every case asserts the decision and that no refused result advances the
//! transition: unrelated-commit tolerance, a relevant-state change, a phantom
//! insert and delete under a predicate token, a collection epoch, revoked
//! authorization between dispatch and completion, cancellation, a late
//! attempt after supersession, duplicate and out-of-order completions, the
//! image-A-versus-document-now-B case, the deadline policy, dispatch binding
//! and provenance, bounded rescheduling, CAS in the accepting commit on the
//! in-memory reference host, and fan-in under all/any/quorum.

use crate::support::put_fact;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::Path;

use norn_ir::RuntimeObject;
use norn_ir::RuntimeValue;
use norn_ir::function::{
    CollectionPin, Digest, FunctionInvocation, FunctionManifest, FunctionOutcome, FunctionReceipt,
    MemberPin, PredicatePin, output_manifest_digest,
};
use norn_kernel::result_reconciliation::{
    Acceptance, Classification, CommandState, Completion, DispatchedCommand, FanIn, FanInError,
    FanInIgnored, FanInPolicy, FanInState, FanInStep, InvalidReceipt, ReceiptValidator,
    ReconcileContext, ReconcilePolicy, Reconciliation, RefusalReason, Refused, ResultAuthorizer,
    ResultAuthzRequest, ResultChecks, ResultDenial, StateView, reconcile,
};
use norn_kernel::{
    CellHost, Command, CommandId, CommitError, Effect, FactKey, FactVersion, FactWrite, Generation,
    IdempotencyKey, LogicalTime,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::hegel::{self, generators as gs};

const TENANT: &str = "tenant_acme";
const NOW: u64 = 1_790_000_000_000;

fn fixture<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/function")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{name}: {error}"))
}

/// One dispatched command, its receipt, and the state it was dispatched
/// against.
#[derive(Clone)]
struct Case {
    dispatched: DispatchedCommand,
    receipt: FunctionReceipt,
    state: CommandState,
    view: View,
    contract: Contract,
}

fn case(profile: &str) -> Case {
    let manifest: FunctionManifest = fixture(&format!("manifest.{profile}.json"));
    let invocation: FunctionInvocation = fixture(&format!("invocation.{profile}.json"));
    let receipt: FunctionReceipt = fixture(&format!("receipt.{profile}.json"));
    let dispatched = DispatchedCommand::pin(
        invocation,
        manifest.execution_profile_digest().expect("profile"),
    )
    .expect("pin");
    assert_eq!(
        receipt.dispatch, dispatched.dispatch,
        "{profile} fixture binds"
    );
    let state = CommandState::dispatched(&dispatched);
    let view = View::at_dispatch(&dispatched);
    Case {
        dispatched,
        receipt,
        state,
        view,
        contract: Contract {
            runtime: manifest.runtime.digest,
        },
    }
}

/// The receipt contract as a host supplies it. Hosts adapt `norn-checker`'s
/// `check_function_receipt` (which the kernel may not depend on); this stub
/// applies three of its rules so the refusal path is exercised here.
#[derive(Clone)]
struct Contract {
    runtime: Digest,
}

impl ReceiptValidator for Contract {
    fn validate(
        &self,
        dispatched: &DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), InvalidReceipt> {
        let invalid = |reason: &str| {
            Err(InvalidReceipt {
                reason: reason.to_owned(),
            })
        };
        if receipt.attempt == 0 || receipt.attempt > dispatched.invocation.retry.max_attempts {
            return invalid("function.receipt.attempt_out_of_range");
        }
        if receipt.provenance.runtime != self.runtime {
            return invalid("function.receipt.dispatch_mismatch");
        }
        if let FunctionOutcome::Success(success) = &receipt.outcome
            && output_manifest_digest(&success.outputs, &success.summary).ok()
                != Some(success.output_manifest.clone())
        {
            return invalid("function.receipt.output_manifest_mismatch");
        }
        Ok(())
    }
}

/// Re-pin `case` after editing its invocation, re-binding the receipt.
fn repin(case: &mut Case, edit: impl FnOnce(&mut FunctionInvocation)) {
    let mut invocation = case.dispatched.invocation.clone();
    edit(&mut invocation);
    case.dispatched =
        DispatchedCommand::pin(invocation, case.dispatched.execution_profile.clone()).expect("pin");
    case.receipt.dispatch = case.dispatched.dispatch.clone();
    case.receipt.input_identity = case.dispatched.input_identity.clone();
    case.receipt.dependency_token = case.dispatched.dependency_token.clone();
    case.receipt.run = case.dispatched.invocation.run.clone();
    case.state = CommandState::dispatched(&case.dispatched);
    case.view = View::at_dispatch(&case.dispatched);
}

/// Current state as the host would read it.
#[derive(Clone, Default)]
struct View {
    facts: BTreeMap<FactKey, u64>,
    predicates: BTreeMap<(String, String), Vec<MemberPin>>,
    epochs: BTreeMap<String, u64>,
}

impl View {
    /// Exactly the state the token pinned, plus the destination at its
    /// expected owner version.
    fn at_dispatch(dispatched: &DispatchedCommand) -> Self {
        let token = &dispatched.invocation.dependency;
        let mut view = Self::default();
        for pin in &token.facts {
            view.facts.insert(
                FactKey::new(pin.object_type.clone(), pin.key.clone()),
                pin.version,
            );
        }
        for pin in &token.predicates {
            view.predicates.insert(
                (pin.object_type.clone(), pin.predicate.clone()),
                pin.members.clone(),
            );
        }
        for pin in &token.collections {
            view.epochs.insert(pin.object_type.clone(), pin.epoch);
        }
        if let Some(destination) = &dispatched.invocation.destination {
            view.facts.insert(
                FactKey::new(destination.object_type.clone(), destination.key.clone()),
                destination.expected_owner_version,
            );
        }
        view
    }

    fn set(&mut self, object_type: &str, key: &str, version: u64) {
        self.facts.insert(FactKey::new(object_type, key), version);
    }
}

impl StateView for View {
    type Error = Infallible;

    fn fact_version(&self, key: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion(self.facts.get(key).copied().unwrap_or(0)))
    }

    fn predicate_members(&self, predicate: &PredicatePin) -> Result<Vec<MemberPin>, Infallible> {
        Ok(self
            .predicates
            .get(&(predicate.object_type.clone(), predicate.predicate.clone()))
            .cloned()
            .unwrap_or_default())
    }

    fn collection_epoch(&self, object_type: &str) -> Result<u64, Infallible> {
        Ok(self.epochs.get(object_type).copied().unwrap_or(0))
    }
}

/// The authorizer, with the command's authority revocable.
struct Authz {
    revoked: bool,
}

impl ResultAuthorizer for Authz {
    fn authorize(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        assert_eq!(request.tenant, TENANT);
        if self.revoked {
            Err(ResultDenial {
                reason: "authority.revoked".to_owned(),
            })
        } else {
            Ok(())
        }
    }
}

const ALLOW: Authz = Authz { revoked: false };

fn context(policy: ReconcilePolicy) -> ReconcileContext<'static> {
    ReconcileContext {
        tenant: TENANT,
        world: "main",
        now: LogicalTime::from_millis(NOW),
        policy,
    }
}

fn run_with(
    case: &Case,
    receipt: &FunctionReceipt,
    context: &ReconcileContext<'_>,
    authz: &Authz,
) -> Reconciliation {
    let command = CommandId(receipt.command_id.clone());
    let completion = Completion {
        receipt,
        command: &command,
        generation: Generation(receipt.run.generation),
        authenticated_executor: Some(receipt.provenance.executor.as_str()),
    };
    reconcile(
        context,
        &case.dispatched,
        &case.state,
        &completion,
        &ResultChecks {
            authorizer: authz,
            validator: &case.contract,
        },
        &case.view,
    )
    .expect("reconciles")
}

fn run(case: &Case) -> Reconciliation {
    run_with(
        case,
        &case.receipt,
        &context(ReconcilePolicy::DEFAULT),
        &ALLOW,
    )
}

fn accepted(reconciliation: Reconciliation) -> Acceptance {
    match reconciliation {
        Reconciliation::Accepted(acceptance) => acceptance,
        Reconciliation::Refused(refused) => panic!("refused: {refused:?}"),
    }
}

/// A refusal never carries an acceptance; its state never records one.
fn refused(reconciliation: Reconciliation) -> Refused {
    match reconciliation {
        Reconciliation::Refused(refused) => {
            assert_eq!(
                refused.record.classification,
                Some(refused.classification),
                "the record carries the classification"
            );
            refused
        }
        Reconciliation::Accepted(acceptance) => panic!("accepted: {acceptance:?}"),
    }
}

fn expect(fact: (&str, &str, u64)) -> norn_kernel::FactExpectation {
    norn_kernel::FactExpectation {
        key: FactKey::new(fact.0, fact.1),
        expected: FactVersion(fact.2),
    }
}

// ---------------------------------------------------------------- freshness

#[test]
fn result_reconciliation_tolerates_unrelated_commits() {
    let mut case = case("wasm");
    case.view.set("crm.Conversation", "conv-99", 40);
    case.view.set("crm.Message", "msg-7", 3);
    case.view.epochs.insert("crm.Message".to_owned(), 912);
    case.view.predicates.insert(
        ("crm.Message".to_owned(), "conversation-archived".to_owned()),
        vec![MemberPin {
            key: "msg-1".to_owned(),
            version: 2,
        }],
    );
    accepted(run(&case));
}

#[test]
fn relevant_state_checks_every_combination_of_changed_pins() {
    let predicate = (
        "crm.Message".to_owned(),
        "conversation-unclassified".to_owned(),
    );
    let mut pinned = case("wasm");
    for collection in [false, true] {
        if collection {
            repin(&mut pinned, |invocation| {
                invocation.dependency.collections.push(CollectionPin {
                    object_type: "crm.Contact".to_owned(),
                    epoch: 31,
                });
            });
        }
        for flags in 0..4 {
            let [fact, epoch] = [1, 2].map(|bit| flags & bit != 0);
            for membership in ["same", "insert", "delete", "update"] {
                let mut case = pinned.clone();
                let mut changed = Vec::new();
                if fact {
                    case.view.set("crm.Conversation", "conv-42", 8);
                    changed.push("crm.Conversation/conv-42");
                }
                let members = case.view.predicates.get_mut(&predicate).expect("pinned");
                match membership {
                    "insert" => members.push(MemberPin {
                        key: "msg-43".to_owned(),
                        version: 1,
                    }),
                    "delete" => members.clear(),
                    "update" => members[0].version = 2,
                    _ => (),
                }
                if membership != "same" {
                    changed.push("predicate:crm.Message/conversation-unclassified");
                }
                if epoch {
                    case.view.epochs.insert("crm.Contact".to_owned(), 32);
                    if collection {
                        changed.push("collection:crm.Contact");
                    }
                }
                let result = run(&case);
                if changed.is_empty() {
                    let acceptance = accepted(result);
                    assert_eq!(
                        acceptance.reads,
                        [
                            expect(("crm.Conversation", "conv-42", 7)),
                            expect(("crm.Message", "msg-42", 1)),
                        ]
                    );
                    assert!(acceptance.requires_cell_lane);
                    assert_eq!(acceptance.destination, None);
                    assert_eq!(
                        acceptance.state.accepted.expect("accepted").result_identity,
                        case.receipt.result_identity().expect("identity"),
                    );
                    assert_eq!(acceptance.record.classification, None);
                } else {
                    let refusal = refused(result);
                    assert_eq!(refusal.classification, Classification::Stale);
                    assert_eq!(
                        refusal.reason,
                        RefusalReason::RelevantStateChanged {
                            changed: changed.into_iter().map(str::to_owned).collect(),
                        }
                    );
                    assert_eq!(refusal.reschedule, Some(Generation(2)));
                    assert_eq!(refusal.state.generation, Generation(2));
                    assert_eq!(refusal.state.reschedules, 1);
                    assert_eq!(refusal.state.accepted, None);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum CompletionStep {
    Fresh,
    Retry,
    Divergent,
    Stale,
    PriorGeneration,
}

fn assert_completion_history(steps: &[CompletionStep], retry_budget: u32) {
    use CompletionStep::{Divergent, Fresh, PriorGeneration, Retry, Stale};
    let mut case = case("wasm");
    let policy = context(ReconcilePolicy {
        max_reschedules: retry_budget,
        ..ReconcilePolicy::DEFAULT
    });
    let mut generation = 1_u64;
    let mut reschedules = 0_u32;
    let mut winner = None;
    let mut prior = case.receipt.clone();
    for &step in steps {
        if case.receipt.run.generation != generation {
            prior = case.receipt.clone();
            let state = case.state.clone();
            repin(&mut case, |invocation| {
                invocation.run.generation = generation;
            });
            case.state = state;
        }
        let mut receipt = case.receipt.clone();
        match step {
            Retry => {
                receipt.attempt = 2;
                receipt.resources.cpu_millis = 5;
                "pool-eu-1/node-c".clone_into(&mut receipt.provenance.placement);
            }
            Divergent => {
                receipt.attempt = 2;
                if let FunctionOutcome::Success(success) = &mut receipt.outcome {
                    success.summary.insert(
                        "intent".to_owned(),
                        RuntimeValue::String("order.cancel".to_owned()),
                    );
                    success.output_manifest =
                        output_manifest_digest(&success.outputs, &success.summary).expect("digest");
                }
            }
            PriorGeneration => receipt = prior.clone(),
            Fresh | Stale => (),
        }
        case.view.set(
            "crm.Conversation",
            "conv-42",
            if matches!(step, Stale) { 8 } else { 7 },
        );
        let result = run_with(&case, &receipt, &policy, &ALLOW);
        let before = case.state.clone();
        if matches!(step, PriorGeneration) && generation > 1 {
            let refusal = refused(result);
            assert_eq!(refusal.classification, Classification::Superseded);
            assert_eq!(
                refusal.reason,
                RefusalReason::Fenced {
                    current: Generation(generation)
                }
            );
            assert_eq!(refusal.reschedule, None);
            assert_eq!(refusal.state, before);
        } else if let Some(alternate) = winner {
            let refusal = refused(result);
            let classification = if alternate == matches!(step, Divergent) {
                Classification::Duplicate
            } else {
                Classification::Superseded
            };
            assert_eq!(refusal.classification, classification, "{step:?}");
            assert_eq!(refusal.reason, RefusalReason::AlreadyAccepted);
            assert_eq!(refusal.reschedule, None);
            assert_eq!(refusal.state, before);
        } else if matches!(step, Stale) {
            let refusal = refused(result);
            assert_eq!(refusal.classification, Classification::Stale);
            assert_eq!(
                refusal.reason,
                RefusalReason::RelevantStateChanged {
                    changed: vec!["crm.Conversation/conv-42".to_owned()],
                }
            );
            let expected = if reschedules < retry_budget {
                generation = generation.checked_add(1).expect("bounded generation");
                reschedules = reschedules.checked_add(1).expect("bounded retries");
                Some(Generation(generation))
            } else {
                assert_eq!(refusal.state, before);
                None
            };
            assert_eq!(refusal.reschedule, expected);
            case.state = refusal.state;
        } else {
            let acceptance = accepted(result);
            assert_eq!(
                acceptance
                    .state
                    .accepted
                    .as_ref()
                    .expect("winner")
                    .result_identity,
                receipt.result_identity().expect("identity")
            );
            winner = Some(matches!(step, Divergent));
            case.state = acceptance.state;
        }
        assert_eq!(case.state.generation, Generation(generation));
        assert_eq!(case.state.reschedules, reschedules);
        assert_eq!(case.state.accepted.is_some(), winner.is_some());
    }
}

#[test]
fn completion_history_fences_old_generations_and_keeps_one_terminal_result() {
    use CompletionStep::{Divergent, Fresh, PriorGeneration, Retry, Stale};
    for order in permutations(&[0, 1, 2, 3]) {
        let deliveries = [Fresh, Retry, Divergent, Fresh];
        let steps: Vec<_> = order.into_iter().map(|index| deliveries[index]).collect();
        assert_completion_history(&steps, 1);
    }
    assert_completion_history(&[Stale, PriorGeneration, Stale, Fresh, Divergent], 1);
    hegel::Hegel::new(|tc| {
        let budget = tc.draw(gs::integers::<u32>().max_value(4));
        let steps = tc.draw(
            gs::vecs(gs::sampled_from(vec![
                Stale,
                PriorGeneration,
                Fresh,
                Retry,
                Divergent,
            ]))
            .min_size(1)
            .max_size(20),
        );
        assert_completion_history(&steps, budget);
    })
    .run();
}

// ---------------------------------------------------- authorization, fences

#[test]
fn result_reconciliation_rechecks_authorization_at_completion() {
    let case = case("wasm");
    let refused = refused(run_with(
        &case,
        &case.receipt,
        &context(ReconcilePolicy::DEFAULT),
        &Authz { revoked: true },
    ));
    assert_eq!(refused.classification, Classification::Rejected);
    assert_eq!(
        refused.reason,
        RefusalReason::Unauthorized {
            reason: "authority.revoked".to_owned()
        }
    );
    assert_eq!(refused.reschedule, None);
    assert_eq!(refused.state, case.state, "nothing advances");
}

#[test]
fn result_reconciliation_fences_cancelled_and_superseded_generations() {
    let mut cancelled = case("wasm");
    cancelled.state = cancelled.state.cancel().expect("cancel");
    let refused_cancel = refused(run(&cancelled));
    assert_eq!(refused_cancel.classification, Classification::Superseded);
    assert_eq!(refused_cancel.reason, RefusalReason::Cancelled);

    // A late attempt of generation 1 after the command was re-issued at 2.
    let mut reissued = case("wasm");
    let late = reissued.receipt.clone();
    repin(&mut reissued, |invocation| invocation.run.generation = 2);
    let refused_late = refused(run_with(
        &reissued,
        &late,
        &context(ReconcilePolicy::DEFAULT),
        &ALLOW,
    ));
    assert_eq!(refused_late.classification, Classification::Superseded);
    assert_eq!(
        refused_late.reason,
        RefusalReason::Fenced {
            current: Generation(2)
        }
    );
    // The current generation's own result is still accepted.
    accepted(run(&reissued));

    // A generation that was never dispatched is not this command's.
    let mut future = case("wasm");
    future.receipt.run.generation = 5;
    let refused_future = refused(run(&future));
    assert_eq!(refused_future.reason, RefusalReason::NotOwned);
}

// ------------------------------------------------ destination CAS (image A/B)

#[test]
fn destination_cas_rejects_moved_owners_and_survives_acceptance() {
    for version in [4, 5, 6] {
        let mut case = case("container");
        case.view.set("dam.Document", "doc-9", version);
        let result = run(&case);
        if version != 5 {
            let refusal = refused(result);
            assert_eq!(refusal.classification, Classification::Superseded);
            assert_eq!(
                refusal.reason,
                RefusalReason::DestinationMoved {
                    expected: 5,
                    current: version
                }
            );
            assert_eq!(refusal.reschedule, None);
            assert_eq!(refusal.state, case.state);
            continue;
        }
        let acceptance = accepted(result);
        let owner = expect(("dam.Document", "doc-9", 5));
        assert_eq!(acceptance.destination.as_ref(), Some(&owner));
        assert_eq!(acceptance.reads, []);
        assert!(!acceptance.requires_cell_lane);

        for expected in [4, 5, 6] {
            let write = put_fact(
                owner.key.clone(),
                FactVersion(expected),
                RuntimeObject::new(),
            );
            let commit = acceptance.commit::<(), (), ()>(vec![write], vec![], vec![]);
            if expected == 5 {
                let commit = commit.expect("the write itself carries the CAS");
                assert_eq!(commit.reads, []);
                assert_eq!(commit.writes[0].expected, FactVersion(5));
            } else {
                assert_eq!(
                    commit.expect_err("the write must preserve the CAS").pinned,
                    FactVersion(5)
                );
            }
        }
        let read_only = acceptance
            .commit::<(), (), ()>(vec![], vec![], vec![])
            .expect("commit");
        assert_eq!(read_only.reads, [owner]);
    }
}

#[test]
fn result_reconciliation_keeps_append_only_observations() {
    let mut case = case("effectful");
    case.view.set("crm.Conversation", "conv-42", 99);
    case.view.epochs.insert("crm.Message".to_owned(), 1_000);
    let acceptance = accepted(run(&case));
    assert!(acceptance.reads.is_empty() && acceptance.destination.is_none());
}

// ------------------------------------------- deadline, binding, provenance

#[test]
fn result_reconciliation_applies_the_deadline_policy() {
    let case = case("wasm");
    let late = ReconcileContext {
        now: LogicalTime::from_millis(1_790_000_005_001),
        ..context(ReconcilePolicy::DEFAULT)
    };
    let refused = refused(run_with(&case, &case.receipt, &late, &ALLOW));
    assert_eq!(refused.classification, Classification::Superseded);
    assert_eq!(
        refused.reason,
        RefusalReason::DeadlinePassed {
            deadline: 1_790_000_005_000
        }
    );
    let tolerant = ReconcileContext {
        policy: ReconcilePolicy {
            accept_late: true,
            ..ReconcilePolicy::DEFAULT
        },
        ..late
    };
    accepted(run_with(&case, &case.receipt, &tolerant, &ALLOW));
}

#[test]
fn completion_requires_a_bound_authenticated_in_scope_receipt() {
    for profile in ["wasm", "container"] {
        let case = case(profile);
        let command = CommandId(case.receipt.command_id.clone());
        for mutation in [
            "dispatch",
            "identity",
            "attempt",
            "runtime",
            "summary",
            "missing_executor",
            "other_executor",
            "tenant",
            "world",
        ] {
            // The profile binding is valid before each independent change.
            let mut receipt = case.receipt.clone();
            let mut scope = context(ReconcilePolicy::DEFAULT);
            let mut executor = Some(case.receipt.provenance.executor.as_str());
            let other_digest = || Digest(format!("sha256:{}", "a".repeat(64)));
            let invalid = |reason: &str| RefusalReason::InvalidReceipt {
                reason: reason.into(),
            };
            let expected = match mutation {
                "dispatch" => {
                    receipt.dispatch = other_digest();
                    Some(RefusalReason::BindingMismatch {
                        member: "dispatch".into(),
                    })
                }
                "identity" => {
                    receipt.input_identity = other_digest();
                    Some(RefusalReason::InputsDiffer)
                }
                "attempt" => {
                    receipt.attempt = 0;
                    Some(invalid("function.receipt.attempt_out_of_range"))
                }
                "runtime" => {
                    receipt.provenance.runtime = other_digest();
                    Some(invalid("function.receipt.dispatch_mismatch"))
                }
                "summary" => {
                    let FunctionOutcome::Success(success) = &mut receipt.outcome else {
                        panic!("expected successful fixture")
                    };
                    success
                        .summary
                        .insert("intent".into(), RuntimeValue::String("refund".into()));
                    Some(invalid("function.receipt.output_manifest_mismatch"))
                }
                "missing_executor" => {
                    executor = None;
                    Some(RefusalReason::Unauthenticated)
                }
                "other_executor" => {
                    executor = Some("pool.rogue");
                    Some(RefusalReason::Unauthenticated)
                }
                "tenant" => {
                    scope.tenant = "tenant_globex";
                    None
                }
                "world" => {
                    scope.world = "fork-what-if-1";
                    None
                }
                _ => unreachable!(),
            };
            let completion = Completion {
                receipt: &receipt,
                command: &command,
                generation: case.state.generation,
                authenticated_executor: executor,
            };
            let outcome = reconcile(
                &scope,
                &case.dispatched,
                &case.state,
                &completion,
                &ResultChecks {
                    authorizer: &ALLOW,
                    validator: &case.contract,
                },
                &case.view,
            )
            .expect("reconciles");
            let refusal = refused(outcome);
            if let Some(reason) = expected {
                assert_eq!(refusal.reason, reason, "{profile}/{mutation}");
                assert_eq!(refusal.classification, Classification::Rejected);
            } else {
                assert!(matches!(refusal.reason, RefusalReason::OutOfScope { .. }));
            }
            assert_eq!(refusal.state, case.state);
            assert_eq!(refusal.reschedule, None);
        }
    }
}

// --------------------------------------- CAS on the in-memory reference host

type Cell = MemoryCell<String, FunctionInvocation, FunctionReceipt>;

/// A host view over a [`MemoryCell`]: objects from the cell, predicate
/// membership supplied by the test (the cell has no query engine).
struct HostView<'a> {
    cell: &'a Cell,
    members: Vec<MemberPin>,
}

impl StateView for HostView<'_> {
    type Error = Infallible;

    fn fact_version(&self, key: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(self.cell.load(key)?.version)
    }

    fn predicate_members(&self, _predicate: &PredicatePin) -> Result<Vec<MemberPin>, Infallible> {
        Ok(self.members.clone())
    }

    fn collection_epoch(&self, _object_type: &str) -> Result<u64, Infallible> {
        Ok(0)
    }
}

fn put(object_type: &str, key: &str, expected: u64, label: &str) -> FactWrite {
    let mut values = RuntimeObject::new();
    values.insert("label".to_owned(), RuntimeValue::String(label.to_owned()));
    put_fact(
        FactKey::new(object_type, key),
        FactVersion(expected),
        values,
    )
}

/// A cell holding the conversation and message at version 1, with the
/// classify command dispatched and its result delivered.
fn dispatched_cell() -> (Cell, Case) {
    let mut case = case("wasm");
    repin(&mut case, |invocation| {
        invocation.dependency.facts[0].version = 1;
    });
    let receipt = case.receipt.clone();
    let mut cell: Cell = MemoryCell::new(move |_| receipt.clone());
    cell.commit(norn_kernel::CellCommit {
        writes: vec![
            put("crm.Conversation", "conv-42", 0, "open"),
            put("crm.Message", "msg-42", 0, "unclassified"),
        ],
        events: vec!["seeded".to_owned()],
        ..norn_kernel::CellCommit::empty()
    })
    .expect("seed");
    let command = Command {
        id: case.dispatched.command_id(),
        generation: case.dispatched.generation(),
        idempotency_key: IdempotencyKey(case.dispatched.dispatch.0.clone()),
        freshness: case.dispatched.freshness().expect("freshness"),
        deadline: Some(LogicalTime::from_millis(
            case.dispatched.invocation.deadline_millis,
        )),
        payload: case.dispatched.invocation.clone(),
    };
    cell.commit(norn_kernel::CellCommit {
        events: vec!["dispatched".to_owned()],
        effects: vec![Effect::Perform(command)],
        ..norn_kernel::CellCommit::empty()
    })
    .expect("dispatch");
    let performed = cell.perform().expect("perform").expect("a result");
    assert_eq!(performed.input, case.receipt);
    (cell, case)
}

fn reconcile_in(cell: &Cell, case: &Case) -> Reconciliation {
    let view = HostView {
        cell,
        members: case.dispatched.invocation.dependency.predicates[0]
            .members
            .clone(),
    };
    let command = case.dispatched.command_id();
    let completion = Completion {
        receipt: &case.receipt,
        command: &command,
        generation: Generation(1),
        authenticated_executor: Some("pool.wasm.eu-1"),
    };
    reconcile(
        &context(ReconcilePolicy::DEFAULT),
        &case.dispatched,
        &case.state,
        &completion,
        &ResultChecks {
            authorizer: &ALLOW,
            validator: &case.contract,
        },
        &view,
    )
    .expect("reconciles")
}

#[test]
fn result_reconciliation_commits_the_cas_with_the_accepted_outcome() {
    let (mut cell, case) = dispatched_cell();
    let acceptance = accepted(reconcile_in(&cell, &case));
    let commit = acceptance
        .commit(
            vec![put("crm.Message", "msg-42", 1, "order.modify")],
            vec!["accepted".to_owned()],
            Vec::new(),
        )
        .expect("the write expects the pinned version");
    assert_eq!(
        commit.reads,
        vec![expect(("crm.Conversation", "conv-42", 1))]
    );
    cell.commit(commit).expect("accepted");
    assert_eq!(
        cell.load(&FactKey::new("crm.Message", "msg-42"))
            .expect("load")
            .version,
        FactVersion(2)
    );
    assert!(
        cell.perform().expect("perform").is_none(),
        "the delivery is consumed"
    );
}

#[test]
fn result_reconciliation_cas_refuses_a_change_between_check_and_commit() {
    let (mut cell, case) = dispatched_cell();
    let acceptance = accepted(reconcile_in(&cell, &case));
    let commit = acceptance
        .commit(
            vec![put("crm.Message", "msg-42", 1, "order.modify")],
            vec!["accepted".to_owned()],
            Vec::new(),
        )
        .expect("commit");
    // A concurrent writer changes the conversation the token pinned.
    cell.commit(norn_kernel::CellCommit {
        writes: vec![put("crm.Conversation", "conv-42", 1, "closed")],
        events: vec!["closed".to_owned()],
        ..norn_kernel::CellCommit::empty()
    })
    .expect("concurrent write");
    let error = cell.commit(commit).expect_err("the CAS refuses");
    assert!(matches!(error, CommitError::Conflict { .. }), "{error:?}");
    assert_eq!(
        cell.load(&FactKey::new("crm.Message", "msg-42"))
            .expect("load")
            .version,
        FactVersion(1),
        "no transition from the stale result"
    );

    // Reconciled again, the result is stale: recorded, consumed, and the
    // command is re-issued at the next generation in the same commit.
    let refused = refused(reconcile_in(&cell, &case));
    assert_eq!(refused.classification, Classification::Stale);
    let next = refused.reschedule.expect("reschedule");
    let reissue = Command {
        id: case.dispatched.command_id(),
        generation: next,
        idempotency_key: IdempotencyKey(format!("{}#{}", case.dispatched.dispatch, next.0)),
        freshness: case.dispatched.freshness().expect("freshness"),
        deadline: None,
        payload: case.dispatched.invocation,
    };
    cell.commit(refused.commit(
        vec!["result.stale".to_owned()],
        vec![Effect::Perform(reissue)],
    ))
    .expect("recorded");
    assert_eq!(cell.outbox().len(), 1);
    assert_eq!(cell.outbox()[0].generation, Generation(2));
}

// ------------------------------------------------------------------ fan-in

fn children() -> BTreeMap<CommandId, Generation> {
    ["a", "b", "c"]
        .into_iter()
        .map(|id| (CommandId(id.to_owned()), Generation(1)))
        .collect()
}

/// Every permutation of `items`.
fn permutations(items: &[usize]) -> Vec<Vec<usize>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut out = Vec::new();
    for (index, first) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(index);
        for mut tail in permutations(&rest) {
            tail.insert(0, *first);
            out.push(tail);
        }
    }
    out
}

#[test]
fn result_reconciliation_fan_in_completes_exactly_once_in_any_order() {
    let deliveries = [
        (CommandId("a".to_owned()), Generation(1)),
        (CommandId("b".to_owned()), Generation(1)),
        (CommandId("c".to_owned()), Generation(1)),
        (CommandId("a".to_owned()), Generation(1)),
        (CommandId("x".to_owned()), Generation(1)),
        (CommandId("b".to_owned()), Generation(2)),
    ];
    for (policy, required) in [
        (FanInPolicy::All, 3),
        (FanInPolicy::Any, 1),
        (FanInPolicy::Quorum { required: 2 }, 2),
    ] {
        let fan_in = FanIn::new(children(), policy).expect("fan-in");
        assert_eq!(fan_in.required(), required);
        for order in permutations(&[0, 1, 2, 3, 4, 5]) {
            let mut state = FanInState::default();
            let mut completions = 0_u32;
            for index in &order {
                let (child, generation) = &deliveries[*index];
                match fan_in.count(&state, child, *generation) {
                    FanInStep::Counted { state: next } => state = next,
                    FanInStep::Complete { state: next } => {
                        completions = completions.saturating_add(1);
                        assert_eq!(next.accepted.len(), required, "{policy:?} {order:?}");
                        state = next;
                    }
                    FanInStep::Ignored { reason } => match child.0.as_str() {
                        "x" => assert_eq!(reason, FanInIgnored::UnknownChild),
                        _ if *generation == Generation(2) => {
                            assert_eq!(reason, FanInIgnored::OtherGeneration);
                        }
                        _ => assert!(
                            matches!(
                                reason,
                                FanInIgnored::Duplicate | FanInIgnored::AlreadyComplete
                            ),
                            "{reason:?}"
                        ),
                    },
                }
            }
            assert_eq!(completions, 1, "{policy:?} {order:?}");
            assert!(state.complete);
        }
    }
}

#[test]
fn result_reconciliation_fan_in_refuses_impossible_policies() {
    assert_eq!(
        FanIn::new(BTreeMap::new(), FanInPolicy::All),
        Err(FanInError::NoChildren)
    );
    for required in [0, 4] {
        assert_eq!(
            FanIn::new(children(), FanInPolicy::Quorum { required }),
            Err(FanInError::Quorum {
                required,
                children: 3
            })
        );
    }
}

/// A JSON fixture value as an exact Norn value (fixture numbers are short
/// decimals that `serde_json`'s shortest text reproduces exactly).
fn exact(json: &serde_json::Value) -> norn_expr::Value {
    use norn_expr::Value;
    match json {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(flag) => Value::Bool(*flag),
        serde_json::Value::Number(number) => {
            Value::Number(number.to_string().parse().expect("exact number"))
        }
        serde_json::Value::String(text) => Value::String(text.clone()),
        serde_json::Value::Array(items) => Value::Array(items.iter().map(exact).collect()),
        serde_json::Value::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), exact(item)))
                .collect(),
        ),
    }
}

fn repo_json(path: &str) -> serde_json::Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// One evaluation of the vertical flow's decide rule: its facts and commands
/// as JSON.
fn decide(
    decision: &norn_decisions::AdmittedDecision,
    run: Option<&serde_json::Value>,
    event: &serde_json::Value,
) -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
    let slice = match run {
        Some(run) => serde_json::json!({ "run": run }),
        None => serde_json::json!({}),
    };
    let slice = decision.validate_slice(exact(&slice)).expect("slice");
    let event = decision.type_event(exact(event)).expect("event");
    let evaluated = norn_decisions::evaluate(
        decision,
        &slice,
        &event,
        norn_expr::EvaluationBudget::default(),
    )
    .expect("evaluates");
    let encoded = norn_ir::runtime::encode(&evaluated.output).expect("encodes");
    let output: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&encoded).expect("text")).expect("json");
    let list = |name: &str| output[name].as_array().cloned().unwrap_or_default();
    (list("facts"), list("commands"))
}

/// Apply the generated Run facts (`create`, `set`, `to_<state>` transitions).
fn apply_run_facts(run: &mut Option<serde_json::Value>, facts: &[serde_json::Value]) {
    for fact in facts {
        match fact["op"].as_str().expect("op") {
            "create" => *run = Some(fact["values"].clone()),
            "set" => {
                let state = run.as_mut().expect("run");
                state[fact["property"].as_str().expect("property")] = fact["value"].clone();
            }
            "transition" => {
                let state = run.as_mut().expect("run");
                let to = fact["transition"].as_str().expect("transition");
                state["status"] =
                    serde_json::Value::String(to.strip_prefix("to_").expect("to_").to_owned());
            }
            other => panic!("unexpected fact {other}"),
        }
    }
}

/// The host's binding of a reconciled receipt to the flow: only an accepted
/// result becomes the decide rule's `result` event (the receipt's attempt and
/// its success summary as the step's output); a refused one is never bound.
fn bind(
    reconciliation: &Reconciliation,
    receipt: &FunctionReceipt,
    run_id: &str,
) -> Option<serde_json::Value> {
    let Reconciliation::Accepted(_) = reconciliation else {
        return None;
    };
    let FunctionOutcome::Success(success) = &receipt.outcome else {
        return None;
    };
    let summary: serde_json::Value =
        serde_json::from_str(&serde_json::to_string(&success.summary).expect("text"))
            .expect("json");
    Some(serde_json::json!({
        "kind": "result",
        "runId": run_id,
        "step": "classify",
        "attempt": receipt.attempt,
        "results": { "classify": summary },
    }))
}

/// A result of the vertical flow's `classify` perform is
/// bound into the Run only when reconciliation accepts it. The flow's command
/// is the invocation of `fixtures/function` (same Function, inputs,
/// run, and attempt bound); the receipt is reconciled once (accepted), then
/// redelivered (duplicate) and delivered against moved relevant state
/// (stale); only the accepted receipt becomes the rule's `result` event,
/// which completes the Run on its route.
#[test]
fn result_reconciliation_binds_only_accepted_results_into_the_vertical_flow() {
    let flow = repo_json("tools/norn-ts/fixtures/vertical/route-message.ir.json");
    let rule = flow
        .as_array()
        .expect("artifacts")
        .iter()
        .find(|artifact| artifact["kind"] == "rule")
        .expect("decide rule");
    let root: norn_ir::RuleRoot = serde_json::from_value(rule["payload"].clone()).expect("rule");
    let decision = norn_decisions::AdmittedDecision::admit(
        &root,
        &BTreeMap::new(),
        norn_decisions::DecisionBinding {
            profile_id: "norn-zen/7".to_owned(),
            environment_hash: "sha256:test".to_owned(),
        },
    )
    .expect("admitted");
    let manifest = repo_json("fixtures/function/manifest.wasm.json");
    let invocation = repo_json("fixtures/function/invocation.wasm.json");

    // Start: the flow dispatches the Function exactly as the invocation pins it.
    let case = case("wasm");
    let run_id = invocation["run"]["id"].as_str().expect("run id");
    let mut run_state = None;
    let (facts, commands) = decide(
        &decision,
        None,
        &serde_json::json!({ "kind": "start", "runId": run_id }),
    );
    apply_run_facts(&mut run_state, &facts);
    assert_eq!(commands.len(), 1);
    let command = &commands[0];
    assert_eq!(command["function"], manifest["functionId"]);
    assert_eq!(
        command["functionVersion"],
        serde_json::json!(manifest["version"].to_string())
    );
    assert_eq!(command["input"]["classify"], invocation["inputs"]);
    assert_eq!(command["attempt"], serde_json::json!(case.receipt.attempt));
    assert!(
        case.receipt.attempt <= case.dispatched.invocation.retry.max_attempts,
        "the flow's finite retry stays within the invocation's attempt bound"
    );
    let waiting = run_state.clone();

    // One delivery path for every receipt: reconcile, bind only an accepted
    // result as the rule's `result` event, and deliver it to the Run.
    let deliver = |reconciliation: &Reconciliation,
                   receipt: &FunctionReceipt,
                   run_state: &mut Option<serde_json::Value>|
     -> (Vec<serde_json::Value>, Vec<serde_json::Value>) {
        let Some(event) = bind(reconciliation, receipt, run_id) else {
            return (Vec::new(), Vec::new());
        };
        let (facts, commands) = decide(&decision, run_state.as_ref(), &event);
        apply_run_facts(run_state, &facts);
        (facts, commands)
    };

    // A same-attempt proposal refused for freshness, delivered while the Run
    // awaits it: classified stale, never bound, the Run unchanged.
    let mut moved = case.clone();
    moved.view.set("crm.Conversation", "conv-42", 8);
    let stale = run(&moved);
    assert!(
        matches!(&stale, Reconciliation::Refused(r) if r.classification == Classification::Stale)
    );
    let (facts, commands) = deliver(&stale, &case.receipt, &mut run_state);
    assert!(facts.is_empty() && commands.is_empty());
    assert_eq!(
        run_state, waiting,
        "a stale proposal does not advance the Run"
    );

    // The fresh delivery is accepted and bound: the Run completes on its route.
    let fresh = run_with(
        &case,
        &case.receipt,
        &context(ReconcilePolicy::DEFAULT),
        &ALLOW,
    );
    let accepted_state = match &fresh {
        Reconciliation::Accepted(acceptance) => acceptance.state.clone(),
        Reconciliation::Refused(refused) => panic!("refused: {refused:?}"),
    };
    let (_, commands) = deliver(&fresh, &case.receipt, &mut run_state);
    assert_eq!(commands.len(), 0);
    let completed = run_state.clone().expect("run");
    assert_eq!(completed["status"], "completed");
    assert_eq!(
        completed["slots"]["result"],
        serde_json::json!({ "route": "orders", "intent": "order.modify" })
    );

    // The redelivery is a duplicate: never bound, the Run unchanged.
    let mut redelivered = case.clone();
    redelivered.state = accepted_state;
    let duplicate = run(&redelivered);
    assert!(
        matches!(&duplicate, Reconciliation::Refused(r) if r.classification == Classification::Duplicate)
    );
    let (facts, commands) = deliver(&duplicate, &case.receipt, &mut run_state);
    assert!(facts.is_empty() && commands.is_empty());
    assert_eq!(run_state, Some(completed));
}

#[derive(Clone, Copy)]
enum ReceiptLookup {
    Accepted,
    Replayed,
    Unknown,
}
struct ReceiptStore<'a> {
    acceptance: &'a Acceptance,
    receipt: &'a FunctionReceipt,
    state: ReceiptLookup,
}
impl norn_kernel::receipt_binding::AcceptedReceiptStore for ReceiptStore<'_> {
    type Error = Infallible;
    fn resolve(
        &self,
        reference: &Digest,
    ) -> Result<norn_kernel::receipt_binding::ReceiptResolution<'_>, Self::Error> {
        use norn_kernel::receipt_binding::ReceiptResolution;
        Ok(match self.state {
            ReceiptLookup::Replayed => ReceiptResolution::Replayed,
            ReceiptLookup::Accepted if reference == &self.acceptance.record.receipt => {
                ReceiptResolution::Accepted {
                    acceptance: self.acceptance,
                    receipt: self.receipt,
                }
            }
            ReceiptLookup::Accepted | ReceiptLookup::Unknown => ReceiptResolution::Unknown,
        })
    }
}
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ClassificationSummary {
    confidence: RuntimeValue,
    intent: String,
    labels: Vec<String>,
}

#[test]
fn receipt_binding_requires_a_reference_and_authentic_unconsumed_typed_acceptance() {
    use norn_kernel::receipt_binding::{
        ReceiptBindingError, ReceiptReference, ReferenceError, bind_receipt,
    };
    let case = case("wasm");
    let acceptance = accepted(run(&case));
    let reference =
        ReceiptReference::parse(&RuntimeValue::from(acceptance.record.receipt.0.clone()))
            .expect("reference");
    let mut store = ReceiptStore {
        acceptance: &acceptance,
        receipt: &case.receipt,
        state: ReceiptLookup::Accepted,
    };
    let (digest, summary, pins) = bind_receipt::<ClassificationSummary, _>(&store, &reference)
        .expect("typed binding")
        .into_parts();
    assert_eq!(digest, acceptance.record.receipt);
    assert_eq!(pins, acceptance);
    assert_eq!(summary.intent, "order.modify");
    assert_eq!(summary.labels, ["order", "quantity"]);
    assert_eq!(
        summary.confidence,
        RuntimeValue::from_json_text("0.92").expect("exact summary decimal")
    );
    assert!(matches!(
        bind_receipt::<u64, _>(&store, &reference),
        Err(ReceiptBindingError::ResultType)
    ));
    store.state = ReceiptLookup::Replayed;
    assert!(matches!(
        bind_receipt::<ClassificationSummary, _>(&store, &reference),
        Err(ReceiptBindingError::Replayed)
    ));
    store.state = ReceiptLookup::Unknown;
    assert!(matches!(
        bind_receipt::<ClassificationSummary, _>(&store, &reference),
        Err(ReceiptBindingError::Unknown)
    ));
    let body = norn_ir::runtime::encode(&case.receipt).expect("body");
    assert_eq!(
        ReceiptReference::parse(&body),
        Err(ReferenceError::BodyForbidden)
    );
    assert_eq!(
        ReceiptReference::parse(&RuntimeValue::from("mutable-receipt")),
        Err(ReferenceError::InvalidDigest)
    );
}

norn_testkit::proptest::proptest! {
    #![proptest_config(norn_testkit::proptest::prelude::ProptestConfig::with_cases(32))]
    #[test]
    fn changed_receipt_content_cannot_borrow_an_acceptance(nonce in 1_u64..u64::MAX) {
        use norn_kernel::receipt_binding::{bind_receipt, ReceiptReference, ReceiptBindingError};
        let mut case = case("wasm");
        let acceptance = accepted(run(&case));
        let reference = ReceiptReference::parse(&RuntimeValue::from(acceptance.record.receipt.0.clone())).expect("reference");
        case.receipt.resources.cpu_millis ^= nonce;
        let store = ReceiptStore { acceptance: &acceptance, receipt: &case.receipt, state: ReceiptLookup::Accepted };
        norn_testkit::proptest::prop_assert!(matches!(bind_receipt::<ClassificationSummary,_>(&store, &reference), Err(ReceiptBindingError::Mismatch)));
    }
}
