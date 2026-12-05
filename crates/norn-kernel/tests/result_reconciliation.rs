#![allow(
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration test fixtures and assertions"
)]

use crate::support::{commit_writes, fk, j, jv, put_fact, rec};
use norn_ir::function::{
    CollectionPin, Digest, FunctionInvocation, FunctionManifest, FunctionOutcome, FunctionReceipt,
    MemberPin, PredicatePin, output_manifest_digest,
};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::receipt_binding::{
    AcceptedReceiptStore, ReceiptBindingError, ReceiptReference, ReceiptResolution, ReferenceError,
    bind_receipt,
};
use norn_kernel::result_reconciliation::{
    Acceptance, Classification, CommandState, Completion, DispatchedCommand, FanIn, FanInError,
    FanInIgnored, FanInPolicy, FanInState, FanInStep, InvalidReceipt, ReceiptValidator,
    ReconcileContext, ReconcilePolicy, Reconciliation, RefusalReason, Refused, ResultAuthorizer,
    ResultAuthzRequest, ResultChecks, ResultDenial, StateView, reconcile,
};
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, CommitError, Effect, FactExpectation, FactKey,
    FactVersion, FactWrite, Generation, IdempotencyKey, LogicalTime,
};
use norn_testkit::{
    cell_host::MemoryCell,
    expect_test::expect,
    hegel::{self, generators as gs},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

const CONVERSATION: &str = "crm.Conversation";
const MESSAGE: &str = "crm.Message";
const CONTACT: &str = "crm.Contact";
const FILTER: &str = "conversation-unclassified";
const TENANT: &str = "tenant_acme";
const NOW: u64 = 1_790_000_000_000;
const DEADLINE: u64 = 1_790_000_005_000;
type Cell = MemoryCell<String, FunctionInvocation, FunctionReceipt>;

fn fixture<T: serde::de::DeserializeOwned>(kind: &str, profile: &str) -> T {
    let path = format!(
        "{}/../../fixtures/function/{kind}.{profile}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    j(&std::fs::read_to_string(path).unwrap())
}

#[derive(Clone, Default)]
struct View {
    facts: BTreeMap<FactKey, u64>,
    predicates: BTreeMap<(String, String), Vec<MemberPin>>,
    epochs: BTreeMap<String, u64>,
}

impl View {
    fn pinned(dispatch: &DispatchedCommand) -> Self {
        let token = &dispatch.invocation.dependency;
        let mut view = Self::default();
        for pin in &token.facts {
            view.set(&pin.object_type, &pin.key, pin.version);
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
        if let Some(owner) = &dispatch.invocation.destination {
            view.set(&owner.object_type, &owner.key, owner.expected_owner_version);
        }
        view
    }

    fn set(&mut self, ty: &str, key: &str, version: u64) {
        self.facts.insert(fk(ty, key), version);
    }
}

impl StateView for View {
    type Error = Infallible;
    fn fact_version(&self, key: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion(
            self.facts.get(key).copied().unwrap_or_default(),
        ))
    }
    fn predicate_members(&self, pin: &PredicatePin) -> Result<Vec<MemberPin>, Infallible> {
        Ok(self
            .predicates
            .get(&(pin.object_type.clone(), pin.predicate.clone()))
            .cloned()
            .unwrap_or_default())
    }
    fn collection_epoch(&self, ty: &str) -> Result<u64, Infallible> {
        Ok(self.epochs.get(ty).copied().unwrap_or_default())
    }
}

#[derive(Clone)]
struct Contract(Digest);
impl ReceiptValidator for Contract {
    fn validate(
        &self,
        dispatch: &DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), InvalidReceipt> {
        let reason =
            if receipt.attempt == 0 || receipt.attempt > dispatch.invocation.retry.max_attempts {
                "function.receipt.attempt_out_of_range"
            } else if receipt.provenance.runtime != self.0 {
                "function.receipt.dispatch_mismatch"
            } else if let FunctionOutcome::Success(success) = &receipt.outcome
                && output_manifest_digest(&success.outputs, &success.summary).ok()
                    != Some(success.output_manifest.clone())
            {
                "function.receipt.output_manifest_mismatch"
            } else {
                return Ok(());
            };
        Err(InvalidReceipt {
            reason: reason.into(),
        })
    }
}

struct Authz(bool);
impl ResultAuthorizer for Authz {
    fn authorize(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        assert_eq!(request.tenant, TENANT);
        if self.0 {
            Err(ResultDenial {
                reason: "authority.revoked".into(),
            })
        } else {
            Ok(())
        }
    }
}

#[derive(Clone)]
struct Case {
    dispatch: DispatchedCommand,
    receipt: FunctionReceipt,
    state: CommandState,
    view: View,
    contract: Contract,
}

impl Case {
    fn new(profile: &str) -> Self {
        let manifest: FunctionManifest = fixture("manifest", profile);
        let receipt: FunctionReceipt = fixture("receipt", profile);
        let dispatch = DispatchedCommand::pin(
            fixture("invocation", profile),
            manifest.execution_profile_digest().unwrap(),
        )
        .unwrap();
        assert_eq!(receipt.dispatch, dispatch.dispatch);
        let state = CommandState::dispatched(&dispatch);
        let view = View::pinned(&dispatch);
        Self {
            dispatch,
            receipt,
            state,
            view,
            contract: Contract(manifest.runtime.digest),
        }
    }

    fn repin(&mut self, edit: impl FnOnce(&mut FunctionInvocation)) {
        let mut invocation = self.dispatch.invocation.clone();
        edit(&mut invocation);
        self.dispatch =
            DispatchedCommand::pin(invocation, self.dispatch.execution_profile.clone()).unwrap();
        self.receipt.dispatch = self.dispatch.dispatch.clone();
        self.receipt.input_identity = self.dispatch.input_identity.clone();
        self.receipt.dependency_token = self.dispatch.dependency_token.clone();
        self.receipt.run = self.dispatch.invocation.run.clone();
        self.state = CommandState::dispatched(&self.dispatch);
        self.view = View::pinned(&self.dispatch);
    }

    fn run(&self) -> Reconciliation {
        self.deliver(&self.receipt, &context(), false)
    }

    fn deliver(
        &self,
        receipt: &FunctionReceipt,
        scope: &ReconcileContext<'_>,
        revoked: bool,
    ) -> Reconciliation {
        self.check(
            receipt,
            scope,
            revoked,
            Some(receipt.provenance.executor.as_str()),
        )
    }

    fn check(
        &self,
        receipt: &FunctionReceipt,
        scope: &ReconcileContext<'_>,
        revoked: bool,
        executor: Option<&str>,
    ) -> Reconciliation {
        let command = CommandId(receipt.command_id.clone());
        let completion = Completion {
            receipt,
            command: &command,
            generation: Generation(receipt.run.generation),
            authenticated_executor: executor,
        };
        reconcile(
            scope,
            &self.dispatch,
            &self.state,
            &completion,
            &ResultChecks {
                authorizer: &Authz(revoked),
                validator: &self.contract,
            },
            &self.view,
        )
        .unwrap()
    }

    fn command(
        &self,
        generation: Generation,
        id: String,
        deadline: Option<LogicalTime>,
    ) -> Command<FunctionInvocation> {
        Command {
            id: self.dispatch.command_id(),
            generation,
            idempotency_key: IdempotencyKey(id),
            freshness: self.dispatch.freshness().unwrap(),
            deadline,
            payload: self.dispatch.invocation.clone(),
        }
    }
}

fn context() -> ReconcileContext<'static> {
    ReconcileContext {
        tenant: TENANT,
        world: "main",
        now: LogicalTime::from_millis(NOW),
        policy: ReconcilePolicy::DEFAULT,
    }
}

fn accepted(result: Reconciliation) -> Acceptance {
    let Reconciliation::Accepted(acceptance) = result else {
        panic!("{result:?}")
    };
    acceptance
}

fn refused(result: Reconciliation) -> Refused {
    let Reconciliation::Refused(refusal) = result else {
        panic!("{result:?}")
    };
    assert_eq!(refusal.record.classification, Some(refusal.classification));
    refusal
}

fn stationary(result: Reconciliation, case: &Case, class: Classification, reason: RefusalReason) {
    let refusal = refused(result);
    assert_eq!(
        (refusal.classification, refusal.reason, refusal.reschedule),
        (class, reason, None)
    );
    assert_eq!(refusal.state, case.state);
}

fn pin(ty: &str, key: &str, version: u64) -> FactExpectation {
    FactExpectation {
        key: fk(ty, key),
        expected: FactVersion(version),
    }
}

#[test]
fn relevant_state_checks_every_combination_of_changed_pins() {
    for collection in [false, true] {
        let mut pinned = Case::new("wasm");
        if collection {
            pinned.repin(|i| {
                i.dependency.collections.push(CollectionPin {
                    object_type: CONTACT.into(),
                    epoch: 31,
                });
            });
        }
        pinned.view.set(CONVERSATION, "conv-99", 40);
        pinned.view.set(MESSAGE, "msg-7", 3);
        pinned.view.epochs.insert(MESSAGE.into(), 912);
        pinned.view.predicates.insert(
            (MESSAGE.into(), "conversation-archived".into()),
            vec![MemberPin {
                key: "msg-1".into(),
                version: 2,
            }],
        );
        for mask in 0..4 {
            for membership in ["same", "insert", "delete", "update"] {
                let mut case = pinned.clone();
                let mut changed = Vec::new();
                if mask & 1 != 0 {
                    case.view.set(CONVERSATION, "conv-42", 8);
                    changed.push("crm.Conversation/conv-42".into());
                }
                let members = case
                    .view
                    .predicates
                    .get_mut(&(MESSAGE.into(), FILTER.into()))
                    .unwrap();
                match membership {
                    "insert" => members.push(MemberPin {
                        key: "msg-43".into(),
                        version: 1,
                    }),
                    "delete" => members.clear(),
                    "update" => members[0].version = 2,
                    _ => (),
                }
                if membership != "same" {
                    changed.push("predicate:crm.Message/conversation-unclassified".into());
                }
                if mask & 2 != 0 {
                    case.view.epochs.insert(CONTACT.into(), 32);
                    if collection {
                        changed.push("collection:crm.Contact".into());
                    }
                }
                if changed.is_empty() {
                    let result = accepted(case.run());
                    assert_eq!(
                        result.reads,
                        [pin(CONVERSATION, "conv-42", 7), pin(MESSAGE, "msg-42", 1)]
                    );
                    assert!(result.requires_cell_lane && result.destination.is_none());
                    assert_eq!(
                        result.state.accepted.unwrap().result_identity,
                        case.receipt.result_identity().unwrap()
                    );
                    assert_eq!(result.record.classification, None);
                } else {
                    let result = refused(case.run());
                    assert_eq!(result.classification, Classification::Stale);
                    assert_eq!(
                        result.reason,
                        RefusalReason::RelevantStateChanged { changed }
                    );
                    assert_eq!(result.reschedule, Some(Generation(2)));
                    assert_eq!(
                        (
                            result.state.generation,
                            result.state.reschedules,
                            result.state.accepted
                        ),
                        (Generation(2), 1, None)
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    Fresh,
    Retry,
    Divergent,
    Stale,
    Prior,
}

fn completion_history(steps: &[Step], budget: u32) {
    use Step::{Divergent, Prior, Retry, Stale};
    let mut case = Case::new("wasm");
    let mut scope = context();
    scope.policy.max_reschedules = budget;
    let (mut generation, mut rescheduled, mut winner) = (1_u64, 0_u32, None);
    let mut prior = case.receipt.clone();
    for &step in steps {
        if case.receipt.run.generation != generation {
            prior = case.receipt.clone();
            let state = case.state.clone();
            case.repin(|i| i.run.generation = generation);
            case.state = state;
        }
        let mut receipt = case.receipt.clone();
        match step {
            Retry => {
                receipt.attempt = 2;
                receipt.resources.cpu_millis = 5;
                receipt.provenance.placement = "pool-eu-1/node-c".into();
            }
            Divergent => {
                receipt.attempt = 2;
                let FunctionOutcome::Success(success) = &mut receipt.outcome else {
                    panic!("successful receipt fixture")
                };
                success
                    .summary
                    .insert("intent".into(), RuntimeValue::from("order.cancel"));
                success.output_manifest =
                    output_manifest_digest(&success.outputs, &success.summary).unwrap();
            }
            Prior => receipt = prior.clone(),
            Step::Fresh | Stale => (),
        }
        case.view
            .set(CONVERSATION, "conv-42", if step == Stale { 8 } else { 7 });
        let result = case.deliver(&receipt, &scope, false);
        if step == Prior && generation > 1 {
            stationary(
                result,
                &case,
                Classification::Superseded,
                RefusalReason::Fenced {
                    current: Generation(generation),
                },
            );
        } else if let Some(divergent) = winner {
            let class = if divergent == (step == Divergent) {
                Classification::Duplicate
            } else {
                Classification::Superseded
            };
            stationary(result, &case, class, RefusalReason::AlreadyAccepted);
        } else if step == Stale {
            let reason = RefusalReason::RelevantStateChanged {
                changed: vec!["crm.Conversation/conv-42".into()],
            };
            if rescheduled < budget {
                let result = refused(result);
                generation = generation.checked_add(1).unwrap();
                rescheduled = rescheduled.checked_add(1).unwrap();
                assert_eq!(
                    (result.classification, result.reason, result.reschedule),
                    (Classification::Stale, reason, Some(Generation(generation)))
                );
                case.state = result.state;
            } else {
                stationary(result, &case, Classification::Stale, reason);
            }
        } else {
            case.state = accepted(result).state;
            assert_eq!(
                case.state.accepted.as_ref().unwrap().result_identity,
                receipt.result_identity().unwrap()
            );
            winner = Some(step == Divergent);
        }
        assert_eq!(
            (
                case.state.generation,
                case.state.reschedules,
                case.state.accepted.is_some()
            ),
            (Generation(generation), rescheduled, winner.is_some())
        );
    }
}

#[test]
fn completion_history_fences_old_generations_and_keeps_one_terminal_result() {
    use Step::{Divergent, Fresh, Prior, Retry, Stale};
    for order in permutations(&[0, 1, 2, 3]) {
        let deliveries = [Fresh, Retry, Divergent, Fresh];
        let steps: Vec<_> = order.into_iter().map(|i| deliveries[i]).collect();
        completion_history(&steps, 1);
    }
    completion_history(&[Stale, Prior, Stale, Fresh, Divergent], 1);
    hegel::Hegel::new(|tc| {
        let budget = tc.draw(gs::integers::<u32>().max_value(4));
        let steps = tc.draw(
            gs::vecs(gs::sampled_from(vec![
                Stale, Prior, Fresh, Retry, Divergent,
            ]))
            .min_size(1)
            .max_size(20),
        );
        completion_history(&steps, budget);
    })
    .run();
}

#[test]
fn completion_fences_revocation_cancellation_generation_and_deadline() {
    let case = Case::new("wasm");
    let mut scope = context();
    stationary(
        case.deliver(&case.receipt, &scope, true),
        &case,
        Classification::Rejected,
        RefusalReason::Unauthorized {
            reason: "authority.revoked".into(),
        },
    );
    let mut cancelled = case.clone();
    cancelled.state = cancelled.state.cancel().unwrap();
    stationary(
        cancelled.run(),
        &cancelled,
        Classification::Superseded,
        RefusalReason::Cancelled,
    );
    let mut reissued = case.clone();
    reissued.repin(|i| i.run.generation = 2);
    stationary(
        reissued.deliver(&case.receipt, &scope, false),
        &reissued,
        Classification::Superseded,
        RefusalReason::Fenced {
            current: Generation(2),
        },
    );
    accepted(reissued.run());
    let mut future = case.receipt.clone();
    future.run.generation = 5;
    assert_eq!(
        refused(case.deliver(&future, &scope, false)).reason,
        RefusalReason::NotOwned
    );
    scope.now = LogicalTime::from_millis(DEADLINE.saturating_add(1));
    stationary(
        case.deliver(&case.receipt, &scope, false),
        &case,
        Classification::Superseded,
        RefusalReason::DeadlinePassed { deadline: DEADLINE },
    );
    scope.policy.accept_late = true;
    accepted(case.deliver(&case.receipt, &scope, false));
    let mut effectful = Case::new("effectful");
    effectful.view.set(CONVERSATION, "conv-42", 99);
    effectful.view.epochs.insert(MESSAGE.into(), 1000);
    let observation = accepted(effectful.run());
    assert!(observation.reads.is_empty() && observation.destination.is_none());
}

#[test]
fn completion_requires_a_bound_authenticated_in_scope_receipt() {
    for profile in ["wasm", "container"] {
        let case = Case::new(profile);
        let digest = || Digest(format!("sha256:{}", "a".repeat(64)));
        let invalid = |reason: &str| RefusalReason::InvalidReceipt {
            reason: reason.into(),
        };
        for edit in [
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
            let mut receipt = case.receipt.clone();
            let mut scope = context();
            let mut executor = Some(case.receipt.provenance.executor.as_str());
            let expected = match edit {
                "dispatch" => {
                    receipt.dispatch = digest();
                    Some(RefusalReason::BindingMismatch {
                        member: "dispatch".into(),
                    })
                }
                "identity" => {
                    receipt.input_identity = digest();
                    Some(RefusalReason::InputsDiffer)
                }
                "attempt" => {
                    receipt.attempt = 0;
                    Some(invalid("function.receipt.attempt_out_of_range"))
                }
                "runtime" => {
                    receipt.provenance.runtime = digest();
                    Some(invalid("function.receipt.dispatch_mismatch"))
                }
                "summary" => {
                    let FunctionOutcome::Success(success) = &mut receipt.outcome else {
                        panic!("successful fixture")
                    };
                    success
                        .summary
                        .insert("intent".into(), RuntimeValue::from("refund"));
                    Some(invalid("function.receipt.output_manifest_mismatch"))
                }
                "tenant" => {
                    scope.tenant = "tenant_globex";
                    None
                }
                "world" => {
                    scope.world = "fork-what-if-1";
                    None
                }
                _ => {
                    executor = (edit == "other_executor").then_some("pool.rogue");
                    Some(RefusalReason::Unauthenticated)
                }
            };
            let result = case.check(&receipt, &scope, false, executor);
            if let Some(reason) = expected {
                stationary(result, &case, Classification::Rejected, reason);
            } else {
                let refusal = refused(result);
                assert!(matches!(refusal.reason, RefusalReason::OutOfScope { .. }));
                assert_eq!(
                    (refusal.state, refusal.reschedule),
                    (case.state.clone(), None)
                );
            }
        }
    }
}

#[test]
fn destination_cas_rejects_moved_owners_and_survives_acceptance() {
    for version in [4, 5, 6] {
        let mut case = Case::new("container");
        case.view.set("dam.Document", "doc-9", version);
        if version != 5 {
            stationary(
                case.run(),
                &case,
                Classification::Superseded,
                RefusalReason::DestinationMoved {
                    expected: 5,
                    current: version,
                },
            );
            continue;
        }
        let acceptance = accepted(case.run());
        let owner = pin("dam.Document", "doc-9", 5);
        assert_eq!(acceptance.destination.as_ref(), Some(&owner));
        assert!(acceptance.reads.is_empty() && !acceptance.requires_cell_lane);
        for expected in [4, 5, 6] {
            let write = put_fact(
                owner.key.clone(),
                FactVersion(expected),
                RuntimeObject::new(),
            );
            let commit = acceptance.commit::<(), (), ()>(vec![write], vec![], vec![]);
            if expected == 5 {
                let commit = commit.unwrap();
                assert_eq!(commit.reads, []);
                assert_eq!(commit.writes[0].expected, FactVersion(5));
            } else {
                assert_eq!(commit.unwrap_err().pinned, FactVersion(5));
            }
        }
        assert_eq!(
            acceptance
                .commit::<(), (), ()>(vec![], vec![], vec![])
                .unwrap()
                .reads,
            [owner]
        );
    }
}

fn put(ty: &str, id: &str, version: u64, label: &str) -> FactWrite {
    put_fact(
        fk(ty, id),
        FactVersion(version),
        rec(json!({"label":label})),
    )
}

#[test]
fn reconciliation_cas_consumes_the_delivery_only_on_commit() {
    for race in [false, true] {
        let mut case = Case::new("wasm");
        case.repin(|i| i.dependency.facts[0].version = 1);
        let receipt = case.receipt.clone();
        let mut cell: Cell = MemoryCell::new(move |_| receipt.clone());
        cell.commit(commit_writes(vec![
            put(CONVERSATION, "conv-42", 0, "open"),
            put(MESSAGE, "msg-42", 0, "unclassified"),
        ]))
        .unwrap();
        let id = case.dispatch.dispatch.0.clone();
        let command = case.command(Generation(1), id, Some(LogicalTime::from_millis(DEADLINE)));
        cell.commit(CellCommit {
            events: vec!["dispatched".into()],
            effects: vec![Effect::Perform(command)],
            ..CellCommit::empty()
        })
        .unwrap();
        assert_eq!(cell.perform().unwrap().unwrap().input, case.receipt);
        let reconcile_in = |case: &mut Case, cell: &Cell| {
            for (ty, id) in [(CONVERSATION, "conv-42"), (MESSAGE, "msg-42")] {
                case.view
                    .set(ty, id, cell.load(&fk(ty, id)).unwrap().version.0);
            }
            case.run()
        };
        let acceptance = accepted(reconcile_in(&mut case, &cell));
        let commit = acceptance
            .commit(
                vec![put(MESSAGE, "msg-42", 1, "order.modify")],
                vec!["accepted".into()],
                vec![],
            )
            .unwrap();
        assert_eq!(commit.reads, [pin(CONVERSATION, "conv-42", 1)]);
        if race {
            cell.commit(commit_writes(vec![put(
                CONVERSATION,
                "conv-42",
                1,
                "closed",
            )]))
            .unwrap();
        }
        let result = cell.commit(commit);
        assert_eq!(
            cell.load(&fk(MESSAGE, "msg-42")).unwrap().version,
            FactVersion(if race { 1 } else { 2 })
        );
        if race {
            assert!(matches!(result, Err(CommitError::Conflict { .. })));
            let refusal = refused(reconcile_in(&mut case, &cell));
            assert_eq!(refusal.classification, Classification::Stale);
            let next = refusal.reschedule.unwrap();
            let reissue =
                case.command(next, format!("{}#{}", case.dispatch.dispatch, next.0), None);
            cell.commit(
                refusal.commit(vec!["result.stale".into()], vec![Effect::Perform(reissue)]),
            )
            .unwrap();
            assert_eq!(cell.outbox().len(), 1);
            assert_eq!(cell.outbox()[0].generation, Generation(2));
        } else {
            result.unwrap();
            assert!(cell.perform().unwrap().is_none());
        }
    }
}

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
fn fan_in_checks_every_delivery_order_and_policy() {
    let children: BTreeMap<_, _> = ["a", "b", "c"]
        .map(|id| (CommandId(id.into()), Generation(1)))
        .into();
    assert_eq!(
        FanIn::new(BTreeMap::new(), FanInPolicy::All),
        Err(FanInError::NoChildren)
    );
    for required in [0, 4] {
        assert_eq!(
            FanIn::new(children.clone(), FanInPolicy::Quorum { required }),
            Err(FanInError::Quorum {
                required,
                children: 3
            })
        );
    }
    let deliveries = [("a", 1), ("b", 1), ("c", 1), ("a", 1), ("x", 1), ("b", 2)];
    for (policy, required) in [
        (FanInPolicy::All, 3),
        (FanInPolicy::Any, 1),
        (FanInPolicy::Quorum { required: 2 }, 2),
    ] {
        let fan = FanIn::new(children.clone(), policy).unwrap();
        assert_eq!(fan.required(), required);
        for order in permutations(&[0, 1, 2, 3, 4, 5]) {
            let mut state = FanInState::default();
            let mut completed = 0_usize;
            let mut counted = BTreeSet::new();
            for index in order {
                let (id, generation) = deliveries[index];
                let result = fan.count(&state, &CommandId(id.into()), Generation(generation));
                match result {
                    FanInStep::Counted { state: next } => {
                        counted.insert(id);
                        state = next;
                    }
                    FanInStep::Complete { state: next } => {
                        counted.insert(id);
                        completed = completed.saturating_add(1);
                        assert_eq!(next.accepted.len(), required);
                        state = next;
                    }
                    FanInStep::Ignored { reason } => {
                        let expected = if id == "x" {
                            FanInIgnored::UnknownChild
                        } else if generation == 2 {
                            FanInIgnored::OtherGeneration
                        } else if state.complete {
                            FanInIgnored::AlreadyComplete
                        } else {
                            assert!(counted.contains(id));
                            FanInIgnored::Duplicate
                        };
                        assert_eq!(reason, expected);
                    }
                }
            }
            assert_eq!(completed, 1, "{policy:?}");
            assert!(state.complete);
        }
    }
}

fn exact(json: Value) -> norn_expr::Value {
    norn_expr::Value::try_from(&RuntimeValue::from_json(json).unwrap()).unwrap()
}

#[test]
fn result_reconciliation_binds_only_accepted_results_into_the_vertical_flow() {
    use norn_decisions::{AdmittedDecision, DecisionBinding};
    let flow: Value = j(include_str!(
        "../../../tools/norn-ts/fixtures/vertical/route-message.ir.json"
    ));
    let rule = flow
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == "rule")
        .unwrap();
    let decision = AdmittedDecision::admit(
        &jv(rule["payload"].clone()),
        &BTreeMap::new(),
        DecisionBinding {
            profile_id: "norn-zen/7".into(),
            environment_hash: "sha256:test".into(),
        },
    )
    .unwrap();
    let manifest: Value = fixture("manifest", "wasm");
    let invocation: Value = fixture("invocation", "wasm");
    let run_id = invocation["run"]["id"].as_str().unwrap();
    let mut run = None;
    let mut apply = |event: Value| {
        let slice = decision
            .validate_slice(exact(
                run.as_ref()
                    .map_or_else(|| json!({}), |run| json!({"run":run})),
            ))
            .unwrap();
        let event = decision.type_event(exact(event)).unwrap();
        let evaluated = norn_decisions::evaluate(
            &decision,
            &slice,
            &event,
            norn_expr::EvaluationBudget::default(),
        )
        .unwrap();
        let output =
            serde_json::to_value(norn_ir::runtime::encode(&evaluated.output).unwrap()).unwrap();
        for fact in output["facts"].as_array().into_iter().flatten() {
            match fact["op"].as_str().unwrap() {
                "create" => run = Some(fact["values"].clone()),
                "set" => {
                    run.as_mut().unwrap()[fact["property"].as_str().unwrap()] =
                        fact["value"].clone();
                }
                "transition" => {
                    run.as_mut().unwrap()["status"] = json!(
                        fact["transition"]
                            .as_str()
                            .unwrap()
                            .strip_prefix("to_")
                            .unwrap()
                    );
                }
                other => panic!("unexpected fact {other}"),
            }
        }
        (
            run.clone(),
            output["commands"].as_array().cloned().unwrap_or_default(),
        )
    };
    let mut case = Case::new("wasm");
    let (waiting, commands) = apply(json!({"kind":"start","runId":run_id}));
    let [cmd] = commands.as_slice() else {
        panic!("one command")
    };
    assert_eq!(cmd["function"], manifest["functionId"]);
    assert_eq!(
        cmd["functionVersion"],
        json!(manifest["version"].to_string())
    );
    assert_eq!(cmd["input"]["classify"], invocation["inputs"]);
    assert_eq!(cmd["attempt"], json!(case.receipt.attempt));
    assert!(case.receipt.attempt <= case.dispatch.invocation.retry.max_attempts);
    let mut state = waiting;
    for (version, classification) in [
        (8, Some(Classification::Stale)),
        (7, None),
        (7, Some(Classification::Duplicate)),
    ] {
        case.view.set(CONVERSATION, "conv-42", version);
        let (bound, actual) = match case.run() {
            Reconciliation::Accepted(acceptance) => {
                case.state = acceptance.state;
                let FunctionOutcome::Success(success) = &case.receipt.outcome else {
                    panic!("success")
                };
                (
                    Some(
                        json!({"kind":"result","runId":run_id,"step":"classify","attempt":case.receipt.attempt,
                    "results":{"classify":success.summary}}),
                    ),
                    None,
                )
            }
            Reconciliation::Refused(refusal) => (None, Some(refusal.classification)),
        };
        assert_eq!(actual, classification);
        let (next, commands) = bound.map_or_else(|| (state.clone(), vec![]), &mut apply);
        assert_eq!(commands, Vec::<Value>::new());
        if classification.is_some() {
            assert_eq!(next, state);
        } else {
            let completed = next.as_ref().unwrap();
            expect!["completed"].assert_eq(completed["status"].as_str().unwrap());
            assert_eq!(
                completed["slots"]["result"],
                json!({"route":"orders","intent":"order.modify"})
            );
        }
        state = next;
    }
}

struct ReceiptStore<'a>(ReceiptResolution<'a>, &'a Digest);
impl AcceptedReceiptStore for ReceiptStore<'_> {
    type Error = Infallible;
    fn resolve(&self, key: &Digest) -> Result<ReceiptResolution<'_>, Infallible> {
        Ok(match self.0 {
            ReceiptResolution::Accepted {
                acceptance,
                receipt,
            } if key == self.1 => ReceiptResolution::Accepted {
                acceptance,
                receipt,
            },
            ReceiptResolution::Replayed => ReceiptResolution::Replayed,
            ReceiptResolution::Unknown | ReceiptResolution::Accepted { .. } => {
                ReceiptResolution::Unknown
            }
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
    let case = Case::new("wasm");
    let acceptance = accepted(case.run());
    let digest = &acceptance.record.receipt;
    let reference = ReceiptReference::parse(&RuntimeValue::from(digest.0.clone())).unwrap();
    let mut store = ReceiptStore(
        ReceiptResolution::Accepted {
            acceptance: &acceptance,
            receipt: &case.receipt,
        },
        digest,
    );
    let (actual, summary, pins) = bind_receipt::<ClassificationSummary, _>(&store, &reference)
        .unwrap()
        .into_parts();
    assert_eq!((&actual, pins), (digest, acceptance.clone()));
    assert_eq!(summary.intent, "order.modify");
    assert_eq!(summary.labels, ["order", "quantity"]);
    assert_eq!(
        summary.confidence,
        RuntimeValue::from_json_text("0.92").unwrap()
    );
    assert!(matches!(
        bind_receipt::<u64, _>(&store, &reference),
        Err(ReceiptBindingError::ResultType)
    ));
    store.0 = ReceiptResolution::Replayed;
    assert!(matches!(
        bind_receipt::<ClassificationSummary, _>(&store, &reference),
        Err(ReceiptBindingError::Replayed)
    ));
    store.0 = ReceiptResolution::Unknown;
    assert!(matches!(
        bind_receipt::<ClassificationSummary, _>(&store, &reference),
        Err(ReceiptBindingError::Unknown)
    ));
    let body = norn_ir::runtime::encode(&case.receipt).unwrap();
    assert_eq!(
        ReceiptReference::parse(&body),
        Err(ReferenceError::BodyForbidden)
    );
    assert_eq!(
        ReceiptReference::parse(&RuntimeValue::from("mutable-receipt")),
        Err(ReferenceError::InvalidDigest)
    );
    hegel::Hegel::new(move |tc| {
        let mut receipt = case.receipt.clone();
        receipt.resources.cpu_millis ^= tc.draw(
            gs::integers::<u64>()
                .min_value(1)
                .max_value(u64::MAX.saturating_sub(1)),
        );
        let store = ReceiptStore(
            ReceiptResolution::Accepted {
                acceptance: &acceptance,
                receipt: &receipt,
            },
            &acceptance.record.receipt,
        );
        assert!(matches!(
            bind_receipt::<ClassificationSummary, _>(&store, &reference),
            Err(ReceiptBindingError::Mismatch)
        ));
    })
    .run();
}
