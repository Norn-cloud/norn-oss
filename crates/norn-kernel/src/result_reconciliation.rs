#![doc = " Result reconciliation (compute"]
#![doc = " boundary §4)."]
#![doc = ""]
#![doc = " A Function or §26 producer result is an asynchronous **proposal**, not a"]
#![doc = " state transition. At dispatch the committed command pins its generation,"]
#![doc = " manifest and execution profile, input identity, and a relevant-state"]
#![doc = " dependency token ([`DispatchedCommand`], built from the"]
#![doc = " invocation). When the result returns, [`reconcile`] decides, purely,"]
#![doc = " whether it may drive a commit. Its checks run in the ruling's order, and"]
#![doc = " the first failure refuses with nothing applied:"]
#![doc = ""]
#![doc = " 1. **Scope and world**: the receipt's command belongs to this tenant and"]
#![doc = "    the `main` world ([`RefusalReason::OutOfScope`])."]
#![doc = " 2. **Command ownership**: the command is the dispatched one, and a result"]
#![doc = "    of an older generation is fenced ([`RefusalReason::Fenced`], or"]
#![doc = "    [`RefusalReason::Cancelled`] after a cancellation); a newer generation"]
#![doc = "    was never dispatched ([`RefusalReason::NotOwned`])."]
#![doc = " 3. **Schema and dispatch binding**: the receipt names this dispatch, its"]
#![doc = "    manifest, execution profile, and dependency token, and the delivery"]
#![doc = "    that carried it ([`RefusalReason::BindingMismatch`]); then the full"]
#![doc = "    receipt contract (attempt range, runtime, output manifest, bounds,"]
#![doc = "    outcome schema) holds, by the injected [`ReceiptValidator`]"]
#![doc = "    ([`RefusalReason::InvalidReceipt`])."]
#![doc = " 4. **Authenticated provenance**: the host authenticated the sender as the"]
#![doc = "    executor the receipt names ([`RefusalReason::Unauthenticated`])."]
#![doc = " 5. **Artifact and input identity**: the receipt consumed exactly the"]
#![doc = "    pinned inputs ([`RefusalReason::InputsDiffer`])."]
#![doc = " 6. **Terminal generation**: one accepted terminal result per command. A"]
#![doc = "    redelivery of the accepted result is a [`Classification::Duplicate`];"]
#![doc = "    any other result after acceptance is superseded"]
#![doc = "    ([`RefusalReason::AlreadyAccepted`])."]
#![doc = " 7. **Deadline policy** ([`RefusalReason::DeadlinePassed`])."]
#![doc = " 8. **Current authorization**: the command's authority is re-checked now,"]
#![doc = "    not at dispatch ([`RefusalReason::Unauthorized`])."]
#![doc = " 9. **Declared freshness policy**:"]
#![doc = "    - `relevant_state`: every pinned fact version, every predicate's exact"]
#![doc = "      ordered membership (so a phantom insert or delete under the"]
#![doc = "      predicate invalidates it), and every collection epoch still hold."]
#![doc = "      A failure is [`Classification::Stale`] and is rescheduled at the"]
#![doc = "      next generation with a fresh token, at most"]
#![doc = "      [`ReconcilePolicy::max_reschedules`] times;"]
#![doc = "    - `destination_cas`: the destination still has the expected owner"]
#![doc = "      version (and step 5 already pinned the immutable inputs). A moved"]
#![doc = "      destination is [`Classification::Superseded`]: the image-A result"]
#![doc = "      for a document that now holds image B is never applied;"]
#![doc = "    - `append_only`: the observation stays historically useful."]
#![doc = ""]
#![doc = "    Commits that touch nothing the token pins never invalidate a result."]
#![doc = ""]
#![doc = " An [`Acceptance`] carries the compare-and-swap expectations that make the fact and destination"]
#![doc = " checks hold **in the commit that accepts the outcome** ([`Acceptance::commit`]): a concurrent"]
#![doc = " change to a pinned object between reconciliation and commit refuses the whole commit. Predicate"]
#![doc = " and collection pins have no per-object CAS, so they hold at commit time only if nothing else"]
#![doc = " commits in between: when [`Acceptance::requires_cell_lane`] is set, the host must hold the"]
#![doc = " cell's single-writer lane **from reconciliation through the accepting commit** (every v1 host"]
#![doc = " already runs one writer per cell)."]
#![doc = ""]
#![doc = " A [`Refused`] result is still consumed and recorded ([`ResultRecord`], [`Refused::commit`]); it"]
#![doc = " never advances the transition. Duplicate and late deliveries are absorbed by generation fencing,"]
#![doc = " so repeated stale results coalesce instead of looping."]
#![doc = ""]
#![doc = " Fan-in ([`FanIn`]) aggregates child results by explicit child id and"]
#![doc = " generation, never arrival order, under an all/any/quorum policy: exactly"]
#![doc = " one child acceptance is [`FanInStep::Complete`], the one whose commit also"]
#![doc = " emits the next command."]
#![doc = ""]
#![doc = " The command's state ([`CommandState`]) and the fan-in state are plain data the host persists"]
#![doc = " with the command (its outbox row or a fact), and the next state must be written **in the same"]
#![doc = " commit** that accepts or records the result (and, for a completed fan-in, emits the next"]
#![doc = " command), or a crash could count a child twice. This module performs no IO."]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::canonical::CanonicalJsonError;
use norn_ir::function::{
    Authority, Destination, Digest, FreshnessMode, FunctionInvocation, FunctionReceipt, MemberPin,
    PredicatePin,
};
use serde::{Deserialize, Serialize};

use crate::cell_host::{CellCommit, Consumed, FactExpectation, FactKey, FactVersion, FactWrite};
use crate::effect::{
    CommandId, DependencyToken, Effect, FreshnessPolicy, Generation, InputIdentity, OwnerVersion,
};
use crate::observations::LogicalTime;

#[doc = " Only the main world performs external commands."]
pub const MAIN_WORLD: &str = "main";

#[doc = " The pins a cell commits with a Function command at dispatch."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DispatchedCommand {
    #[doc = " The admitted invocation command."]
    pub invocation: FunctionInvocation,
    #[doc = " Its digest: the dispatch a receipt must name."]
    pub dispatch: Digest,
    #[doc = " The admitted manifest's execution-profile digest."]
    pub execution_profile: Digest,
    #[doc = " The immutable-input identity."]
    pub input_identity: Digest,
    #[doc = " The dependency token digest."]
    pub dependency_token: Digest,
}

impl DispatchedCommand {
    #[doc = " Pin an admitted invocation (`norn-checker`'s"]
    #[doc = " `check_function_invocation` passed) under the admitted manifest's"]
    #[doc = " execution profile."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A canonicalization failure."]
    pub fn pin(
        invocation: FunctionInvocation,
        execution_profile: Digest,
    ) -> Result<Self, CanonicalJsonError> {
        Ok(Self {
            dispatch: invocation.content_digest()?,
            input_identity: invocation.input_identity()?,
            dependency_token: invocation.dependency.digest()?,
            execution_profile,
            invocation,
        })
    }

    #[doc = " The command id."]
    #[must_use]
    pub fn command_id(&self) -> CommandId {
        CommandId(self.invocation.command_id.clone())
    }

    #[doc = " The generation it was dispatched under."]
    #[must_use]
    pub const fn generation(&self) -> Generation {
        Generation(self.invocation.run.generation)
    }

    #[doc = " The kernel freshness policy the command is enqueued with"]
    #[doc = " ([`crate::Command::freshness`]). `None` for `destination_cas` without a"]
    #[doc = " destination, which admission refuses."]
    #[must_use]
    pub fn freshness(&self) -> Option<FreshnessPolicy> {
        match self.invocation.freshness {
            FreshnessMode::RelevantState => Some(FreshnessPolicy::RelevantState {
                token: DependencyToken(self.dependency_token.0.clone()),
            }),
            FreshnessMode::DestinationCas => {
                self.invocation.destination.as_ref().map(|destination| {
                    FreshnessPolicy::DestinationCas {
                        inputs: InputIdentity(self.input_identity.0.clone()),
                        expected: OwnerVersion(destination.expected_owner_version),
                    }
                })
            }
            FreshnessMode::AppendOnly => Some(FreshnessPolicy::AppendOnly),
        }
    }
}

#[doc = " The command's accepted terminal result."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptedResult {
    #[doc = " The generation it was accepted under."]
    pub generation: Generation,
    #[doc = " Its result identity (attempt and metrics excluded)."]
    pub result_identity: Digest,
    #[doc = " Its receipt digest."]
    pub receipt: Digest,
}

#[doc = " The reconciliation state of one command, persisted with it."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandState {
    #[doc = " The current request generation. A re-issue or cancellation bumps it,"]
    #[doc = " fencing every older attempt."]
    pub generation: Generation,
    #[doc = " Whether the command was cancelled (at the generation before"]
    #[doc = " `generation`)."]
    pub cancelled: bool,
    #[doc = " The accepted terminal result, once there is one."]
    pub accepted: Option<AcceptedResult>,
    #[doc = " How many times a stale result rescheduled the command."]
    pub reschedules: u32,
}

impl CommandState {
    #[doc = " The state of a freshly dispatched command."]
    #[must_use]
    pub const fn dispatched(command: &DispatchedCommand) -> Self {
        Self {
            generation: command.generation(),
            cancelled: false,
            accepted: None,
            reschedules: 0,
        }
    }

    #[doc = " The state after cancelling the command: the generation is bumped so"]
    #[doc = " every outstanding attempt is fenced. `None` on generation overflow."]
    #[must_use]
    pub fn cancel(&self) -> Option<Self> {
        Some(Self {
            generation: self.generation.checked_next()?,
            cancelled: true,
            ..self.clone()
        })
    }
}

#[doc = " Reconciliation policy."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconcilePolicy {
    #[doc = " How many times stale results may reschedule one command."]
    pub max_reschedules: u32,
    #[doc = " Whether a result that arrives after the command's deadline may still"]
    #[doc = " be accepted."]
    pub accept_late: bool,
}

impl ReconcilePolicy {
    #[doc = " The default: three reschedules, late results refused."]
    pub const DEFAULT: Self = Self {
        max_reschedules: 3,
        accept_late: false,
    };
}

impl Default for ReconcilePolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[doc = " The cell a result is reconciled in."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileContext<'a> {
    #[doc = " The cell's tenant."]
    pub tenant: &'a str,
    #[doc = " The world reconciling (only `main` accepts results)."]
    pub world: &'a str,
    #[doc = " The host's current logical time."]
    pub now: LogicalTime,
    #[doc = " The policy."]
    pub policy: ReconcilePolicy,
}

#[doc = " One delivered result."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Completion<'a> {
    #[doc = " The receipt."]
    pub receipt: &'a FunctionReceipt,
    #[doc = " The command the host's `perform` delivery names."]
    pub command: &'a CommandId,
    #[doc = " The generation the delivery names."]
    pub generation: Generation,
    #[doc = " The executor identity the host authenticated for the sender, if any."]
    pub authenticated_executor: Option<&'a str>,
}

impl Completion<'_> {
    #[doc = " The delivery a commit consumes."]
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Result {
            command: self.command.clone(),
            generation: self.generation,
        }
    }
}

#[doc = " The current state a freshness check reads, supplied by the host."]
pub trait StateView {
    #[doc = " The host's read failure."]
    type Error;

    #[doc = " The current version of one object ([`FactVersion::ABSENT`] if never"]
    #[doc = " written)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The host's read failure."]
    fn fact_version(&self, key: &FactKey) -> Result<FactVersion, Self::Error>;

    #[doc = " The current members of a declared predicate, in its declared order."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The host's read failure."]
    fn predicate_members(&self, predicate: &PredicatePin) -> Result<Vec<MemberPin>, Self::Error>;

    #[doc = " The current epoch of one collection (object type)."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The host's read failure."]
    fn collection_epoch(&self, object_type: &str) -> Result<u64, Self::Error>;
}

#[doc = " What the authorizer is asked at completion."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResultAuthzRequest<'a> {
    #[doc = " The tenant."]
    pub tenant: &'a str,
    #[doc = " The authority the command runs under."]
    pub authority: &'a Authority,
    #[doc = " The command id."]
    pub command: &'a str,
    #[doc = " The Function manifest digest."]
    pub manifest: &'a Digest,
    #[doc = " The destination the result would be written to."]
    pub destination: Option<&'a Destination>,
    #[doc = " The host's effective logical time: authority is decided now."]
    pub now: LogicalTime,
}

#[doc = " Why the authorizer denies accepting a result now."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultDenial {
    #[doc = " The authorizer's stable reason code."]
    pub reason: String,
}

#[doc = " The authorization recheck at completion. The kernel never evaluates"]
#[doc = " policy itself; the shell adapts its policy decision point to this trait."]
pub trait ResultAuthorizer {
    #[doc = " Decides whether the command's authority may still apply a result."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The [`ResultDenial`]."]
    fn authorize(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial>;
}

#[doc = " Why the receipt contract does not hold."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvalidReceipt {
    #[doc = " The validator's stable reason (a `norn-checker` code)."]
    pub reason: String,
}

#[doc = " The receipt contract check at completion: attempt range, runtime,"]
#[doc = " output-manifest digest, bounds, summary size, cache origin, and the"]
#[doc = " output and error schemas. The kernel does not re-implement admission; the"]
#[doc = " shell adapts `norn-checker`'s `check_function_receipt` (and its outcome"]
#[doc = " schema validation) to this trait."]
pub trait ReceiptValidator {
    #[doc = " Validates `receipt` against the dispatched command and its admitted"]
    #[doc = " manifest."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " The [`InvalidReceipt`]."]
    fn validate(
        &self,
        dispatched: &DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), InvalidReceipt>;
}

#[doc = " How a refused result is classified."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    #[doc = " The relevant state changed since dispatch; the command may be"]
    #[doc = " rescheduled with a fresh token."]
    Stale,
    #[doc = " A newer generation, a cancellation, an accepted result, a passed"]
    #[doc = " deadline, or a moved destination replaced this request."]
    Superseded,
    #[doc = " A redelivery of the already accepted result."]
    Duplicate,
    #[doc = " Not a valid result of this dispatch, or not authorized now."]
    Rejected,
}

#[doc = " Why a result was refused."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RefusalReason {
    #[doc = " The command belongs to another tenant, or this is not `main`."]
    OutOfScope {
        #[doc = " What did not match."]
        detail: String,
    },
    #[doc = " The command was never dispatched at this id and generation."]
    NotOwned,
    #[doc = " The receipt is not bound to this dispatch."]
    BindingMismatch {
        #[doc = " The receipt member that does not match."]
        member: String,
    },
    #[doc = " The receipt violates its contract."]
    InvalidReceipt {
        #[doc = " The validator's reason."]
        reason: String,
    },
    #[doc = " The host did not authenticate the sender as the named executor."]
    Unauthenticated,
    #[doc = " The receipt consumed other inputs than the dispatch pinned."]
    InputsDiffer,
    #[doc = " An older generation: a re-issue fenced it."]
    Fenced {
        #[doc = " The current generation."]
        current: Generation,
    },
    #[doc = " The command was cancelled."]
    Cancelled,
    #[doc = " The command already has an accepted terminal result."]
    AlreadyAccepted,
    #[doc = " The result arrived after the deadline."]
    DeadlinePassed {
        #[doc = " The deadline, in logical milliseconds."]
        deadline: u64,
    },
    #[doc = " The authority may no longer apply the result."]
    Unauthorized {
        #[doc = " The authorizer's reason."]
        reason: String,
    },
    #[doc = " Pinned relevant state changed."]
    RelevantStateChanged {
        #[doc = " The pins that no longer hold (`type/key`, `predicate:type/name`,"]
        #[doc = " `collection:type`)."]
        changed: Vec<String>,
    },
    #[doc = " The destination moved past the expected owner version."]
    DestinationMoved {
        #[doc = " The expected owner version."]
        expected: u64,
        #[doc = " The current version."]
        current: u64,
    },
}

#[doc = " The ledger record of a reconciled result, accepted or not."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultRecord {
    #[doc = " The command."]
    pub command: CommandId,
    #[doc = " The receipt's generation."]
    pub generation: Generation,
    #[doc = " The receipt's attempt."]
    pub attempt: u32,
    #[doc = " The receipt digest."]
    pub receipt: Digest,
    #[doc = " The result identity."]
    pub result_identity: Digest,
    #[doc = " `None` when accepted, else the classification."]
    pub classification: Option<Classification>,
    #[doc = " `None` when accepted, else the reason."]
    pub reason: Option<RefusalReason>,
}

#[doc = " An accepted result."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acceptance {
    #[doc = " The delivery the accepting commit consumes."]
    pub consumed: Consumed,
    #[doc = " Compare-and-swap expectations on the pinned facts and predicate"]
    #[doc = " members, at their pinned versions."]
    pub reads: Vec<FactExpectation>,
    #[doc = " The destination owner-version expectation (`destination_cas`)."]
    pub destination: Option<FactExpectation>,
    #[doc = " Whether the token pins predicates or collections, so the accepting"]
    #[doc = " commit must be serialized on the cell lane."]
    pub requires_cell_lane: bool,
    #[doc = " The record to ledger."]
    pub record: ResultRecord,
    #[doc = " The command's next state (the accepted result recorded)."]
    pub state: CommandState,
}

#[doc = " A write in the accepting commit expects another version than the pin."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptanceConflict {
    #[doc = " The object."]
    pub key: FactKey,
    #[doc = " The pinned version."]
    pub pinned: FactVersion,
    #[doc = " The version the write expects."]
    pub expected: FactVersion,
}

impl fmt::Display for AcceptanceConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the write to {} expects {}, but the result was reconciled at {}",
            self.key, self.expected, self.pinned
        )
    }
}

impl std::error::Error for AcceptanceConflict {}

impl Acceptance {
    #[doc = " The commit that accepts the result: it consumes the delivery and"]
    #[doc = " carries every compare-and-swap expectation, plus the caller's writes,"]
    #[doc = " events, and effects (for example the next command of a fan-in). A"]
    #[doc = " write to a pinned object carries the expectation itself and must"]
    #[doc = " expect the pinned version."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " An [`AcceptanceConflict`] when a write expects another version."]
    pub fn commit<E, C, T>(
        &self,
        writes: Vec<FactWrite>,
        events: Vec<E>,
        effects: Vec<Effect<C, T>>,
    ) -> Result<CellCommit<E, C, T>, AcceptanceConflict> {
        let mut pinned: BTreeMap<&FactKey, FactVersion> = BTreeMap::new();
        for expectation in self.reads.iter().chain(self.destination.as_ref()) {
            pinned.insert(&expectation.key, expectation.expected);
        }
        for write in &writes {
            if let Some(version) = pinned.remove(&write.key)
                && version != write.expected
            {
                return Err(AcceptanceConflict {
                    key: write.key.clone(),
                    pinned: version,
                    expected: write.expected,
                });
            }
        }
        Ok(CellCommit {
            consumes: Some(self.consumed.clone()),
            reads: pinned
                .into_iter()
                .map(|(key, expected)| FactExpectation {
                    key: key.clone(),
                    expected,
                })
                .collect(),
            writes,
            events,
            effects,
            links: Vec::new(),
            link_reads: Vec::new(),
            predicate_reads: Vec::new(),
        })
    }
}

#[doc = " A refused result: recorded and consumed, never applied."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    #[doc = " The delivery the recording commit consumes."]
    pub consumed: Consumed,
    #[doc = " The classification."]
    pub classification: Classification,
    #[doc = " The reason."]
    pub reason: RefusalReason,
    #[doc = " The record to ledger."]
    pub record: ResultRecord,
    #[doc = " The command's next state."]
    pub state: CommandState,
    #[doc = " When `Some`, re-issue the command at this generation with a fresh"]
    #[doc = " dependency token in the same commit (a bounded reschedule)."]
    pub reschedule: Option<Generation>,
}

impl Refused {
    #[doc = " The commit that records the refused result: it consumes the delivery"]
    #[doc = " and carries the caller's events (the record) and effects (a"]
    #[doc = " reschedule), and no state write."]
    #[must_use]
    pub fn commit<E, C, T>(
        &self,
        events: Vec<E>,
        effects: Vec<Effect<C, T>>,
    ) -> CellCommit<E, C, T> {
        CellCommit {
            consumes: Some(self.consumed.clone()),
            events,
            effects,
            ..CellCommit::empty()
        }
    }
}

#[doc = " The reconciliation of one delivered result."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reconciliation {
    #[doc = " The result may drive the transition, under the acceptance's CAS."]
    Accepted(Acceptance),
    #[doc = " The result is recorded and does not advance the transition."]
    Refused(Refused),
}

#[doc = " The injected checks reconciliation delegates: the authorization recheck"]
#[doc = " and the receipt contract."]
#[derive(Debug)]
pub struct ResultChecks<'a, A: ?Sized, R: ?Sized> {
    #[doc = " The authorization recheck."]
    pub authorizer: &'a A,
    #[doc = " The receipt contract."]
    pub validator: &'a R,
}

#[doc = " Why reconciliation could not decide."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileError<E> {
    #[doc = " The host's state view failed."]
    View(E),
    #[doc = " The receipt cannot be canonicalized, so it has no identity to record."]
    Canonical(CanonicalJsonError),
}

impl<E: fmt::Display> fmt::Display for ReconcileError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::View(error) => write!(f, "the state view failed: {error}"),
            Self::Canonical(error) => write!(f, "the receipt has no canonical identity: {error}"),
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for ReconcileError<E> {}

#[doc = " Reconcile one delivered result against the dispatch, the command's state,"]
#[doc = " current authorization, and current state. See the module docs for the"]
#[doc = " order of checks."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`ReconcileError::View`] when the host's view fails, or"]
#[doc = " [`ReconcileError::Canonical`] when the receipt cannot be canonicalized;"]
#[doc = " nothing is decided either way and the delivery stays pending."]
pub fn reconcile<V, A, R>(
    context: &ReconcileContext<'_>,
    dispatched: &DispatchedCommand,
    state: &CommandState,
    completion: &Completion<'_>,
    checks: &ResultChecks<'_, A, R>,
    view: &V,
) -> Result<Reconciliation, ReconcileError<V::Error>>
where
    V: StateView + ?Sized,
    A: ResultAuthorizer + ?Sized,
    R: ReceiptValidator + ?Sized,
{
    let record = record_of(completion.receipt).map_err(ReconcileError::Canonical)?;
    let refuse = |classification, reason| {
        Ok(Reconciliation::Refused(refusal(
            completion,
            state,
            &record,
            classification,
            reason,
        )))
    };
    if let Some((classification, reason)) =
        check_dispatch(context, dispatched, state, completion, checks.validator)
    {
        return refuse(classification, reason);
    }
    let invocation = &dispatched.invocation;
    if !context.policy.accept_late && context.now.as_millis() > invocation.deadline_millis {
        return refuse(
            Classification::Superseded,
            RefusalReason::DeadlinePassed {
                deadline: invocation.deadline_millis,
            },
        );
    }
    let request = ResultAuthzRequest {
        tenant: &invocation.tenant,
        authority: &invocation.authority,
        command: &invocation.command_id,
        manifest: &invocation.manifest,
        destination: invocation.destination.as_ref(),
        now: context.now,
    };
    if let Err(denial) = checks.authorizer.authorize(&request) {
        return refuse(
            Classification::Rejected,
            RefusalReason::Unauthorized {
                reason: denial.reason,
            },
        );
    }
    let fresh = match freshness(dispatched, view).map_err(ReconcileError::View)? {
        Freshness::Fresh(fresh) => fresh,
        Freshness::Changed(changed) => {
            return Ok(Reconciliation::Refused(stale(
                context, completion, state, &record, changed,
            )));
        }
        Freshness::DestinationMoved { expected, current } => {
            return refuse(
                Classification::Superseded,
                RefusalReason::DestinationMoved { expected, current },
            );
        }
        Freshness::NoDestination => {
            return refuse(
                Classification::Rejected,
                RefusalReason::BindingMismatch {
                    member: "destination".to_owned(),
                },
            );
        }
    };
    let accepted = AcceptedResult {
        generation: completion.generation,
        result_identity: record.result_identity.clone(),
        receipt: record.receipt.clone(),
    };
    Ok(Reconciliation::Accepted(Acceptance {
        consumed: completion.consumed(),
        reads: fresh.reads,
        destination: fresh.destination,
        requires_cell_lane: fresh.requires_cell_lane,
        record,
        state: CommandState {
            accepted: Some(accepted),
            ..state.clone()
        },
    }))
}

fn record_of(receipt: &FunctionReceipt) -> Result<ResultRecord, CanonicalJsonError> {
    Ok(ResultRecord {
        command: CommandId(receipt.command_id.clone()),
        generation: Generation(receipt.run.generation),
        attempt: receipt.attempt,
        receipt: receipt.content_digest()?,
        result_identity: receipt.result_identity()?,
        classification: None,
        reason: None,
    })
}

fn refusal(
    completion: &Completion<'_>,
    state: &CommandState,
    record: &ResultRecord,
    classification: Classification,
    reason: RefusalReason,
) -> Refused {
    Refused {
        consumed: completion.consumed(),
        classification,
        record: ResultRecord {
            classification: Some(classification),
            reason: Some(reason.clone()),
            ..record.clone()
        },
        reason,
        state: state.clone(),
        reschedule: None,
    }
}

fn mismatch(member: &str) -> (Classification, RefusalReason) {
    (
        Classification::Rejected,
        RefusalReason::BindingMismatch {
            member: member.to_owned(),
        },
    )
}

#[doc = " Steps 1–6: scope, ownership and fencing, binding and receipt contract,"]
#[doc = " provenance, inputs, terminal generation. `None` when every check passes."]
fn check_dispatch<R: ReceiptValidator + ?Sized>(
    context: &ReconcileContext<'_>,
    dispatched: &DispatchedCommand,
    state: &CommandState,
    completion: &Completion<'_>,
    validator: &R,
) -> Option<(Classification, RefusalReason)> {
    let receipt = completion.receipt;
    let invocation = &dispatched.invocation;
    if context.world != MAIN_WORLD || invocation.world != MAIN_WORLD {
        return Some((
            Classification::Rejected,
            RefusalReason::OutOfScope {
                detail: format!("world {}", context.world),
            },
        ));
    }
    if invocation.tenant != context.tenant {
        return Some((
            Classification::Rejected,
            RefusalReason::OutOfScope {
                detail: format!("tenant {}", invocation.tenant),
            },
        ));
    }
    if receipt.command_id != invocation.command_id || receipt.run.id != invocation.run.id {
        return Some((Classification::Rejected, RefusalReason::NotOwned));
    }
    let generation = Generation(receipt.run.generation);
    if generation < state.generation {
        let reason = if state.cancelled {
            RefusalReason::Cancelled
        } else {
            RefusalReason::Fenced {
                current: state.generation,
            }
        };
        return Some((Classification::Superseded, reason));
    }
    if generation > state.generation || generation != dispatched.generation() {
        return Some((Classification::Rejected, RefusalReason::NotOwned));
    }
    if completion.command.0 != receipt.command_id || completion.generation != generation {
        return Some(mismatch("delivery"));
    }
    for (member, pinned, found) in [
        ("dispatch", &dispatched.dispatch, &receipt.dispatch),
        ("manifest", &invocation.manifest, &receipt.manifest),
        (
            "executionProfile",
            &dispatched.execution_profile,
            &receipt.execution_profile,
        ),
        (
            "dependencyToken",
            &dispatched.dependency_token,
            &receipt.dependency_token,
        ),
    ] {
        if pinned != found {
            return Some(mismatch(member));
        }
    }
    if let Err(invalid) = validator.validate(dispatched, receipt) {
        return Some((
            Classification::Rejected,
            RefusalReason::InvalidReceipt {
                reason: invalid.reason,
            },
        ));
    }
    if completion.authenticated_executor != Some(receipt.provenance.executor.as_str()) {
        return Some((Classification::Rejected, RefusalReason::Unauthenticated));
    }
    if receipt.input_identity != dispatched.input_identity {
        return Some((Classification::Rejected, RefusalReason::InputsDiffer));
    }
    if let Some(accepted) = &state.accepted {
        let identity = receipt.result_identity().ok();
        let classification = if accepted.generation == generation
            && identity.as_ref() == Some(&accepted.result_identity)
        {
            Classification::Duplicate
        } else {
            Classification::Superseded
        };
        return Some((classification, RefusalReason::AlreadyAccepted));
    }
    None
}

struct Fresh {
    reads: Vec<FactExpectation>,
    destination: Option<FactExpectation>,
    requires_cell_lane: bool,
}

enum Freshness {
    Fresh(Fresh),
    Changed(Vec<String>),
    DestinationMoved { expected: u64, current: u64 },
    NoDestination,
}

fn freshness<V: StateView + ?Sized>(
    dispatched: &DispatchedCommand,
    view: &V,
) -> Result<Freshness, V::Error> {
    let invocation = &dispatched.invocation;
    match invocation.freshness {
        FreshnessMode::AppendOnly => Ok(Freshness::Fresh(Fresh {
            reads: Vec::new(),
            destination: None,
            requires_cell_lane: false,
        })),
        FreshnessMode::DestinationCas => {
            let Some(destination) = &invocation.destination else {
                return Ok(Freshness::NoDestination);
            };
            let key = FactKey::new(destination.object_type.clone(), destination.key.clone());
            let current = view.fact_version(&key)?;
            if current.0 == destination.expected_owner_version {
                Ok(Freshness::Fresh(Fresh {
                    reads: Vec::new(),
                    destination: Some(FactExpectation {
                        key,
                        expected: current,
                    }),
                    requires_cell_lane: false,
                }))
            } else {
                Ok(Freshness::DestinationMoved {
                    expected: destination.expected_owner_version,
                    current: current.0,
                })
            }
        }
        FreshnessMode::RelevantState => relevant_state(dispatched, view),
    }
}

fn relevant_state<V: StateView + ?Sized>(
    dispatched: &DispatchedCommand,
    view: &V,
) -> Result<Freshness, V::Error> {
    let token = &dispatched.invocation.dependency;
    let mut changed = Vec::new();
    let mut reads: BTreeMap<FactKey, FactVersion> = BTreeMap::new();
    for pin in &token.facts {
        let key = FactKey::new(pin.object_type.clone(), pin.key.clone());
        if view.fact_version(&key)?.0 != pin.version {
            changed.push(key.to_string());
        }
        reads.insert(key, FactVersion(pin.version));
    }
    for predicate in &token.predicates {
        if view.predicate_members(predicate)? != predicate.members {
            changed.push(format!(
                "predicate:{}/{}",
                predicate.object_type, predicate.predicate
            ));
        }
        for member in &predicate.members {
            reads.insert(
                FactKey::new(predicate.object_type.clone(), member.key.clone()),
                FactVersion(member.version),
            );
        }
    }
    for collection in &token.collections {
        if view.collection_epoch(&collection.object_type)? != collection.epoch {
            changed.push(format!("collection:{}", collection.object_type));
        }
    }
    if !changed.is_empty() {
        return Ok(Freshness::Changed(changed));
    }
    Ok(Freshness::Fresh(Fresh {
        reads: reads
            .into_iter()
            .map(|(key, expected)| FactExpectation { key, expected })
            .collect(),
        destination: None,
        requires_cell_lane: !token.predicates.is_empty() || !token.collections.is_empty(),
    }))
}

#[doc = " A stale result: recorded, and rescheduled at the next generation while"]
#[doc = " the reschedule budget lasts."]
fn stale(
    context: &ReconcileContext<'_>,
    completion: &Completion<'_>,
    state: &CommandState,
    record: &ResultRecord,
    changed: Vec<String>,
) -> Refused {
    let mut refused = refusal(
        completion,
        state,
        record,
        Classification::Stale,
        RefusalReason::RelevantStateChanged { changed },
    );
    if state.reschedules < context.policy.max_reschedules
        && let Some(next) = state.generation.checked_next()
    {
        refused.state = CommandState {
            generation: next,
            reschedules: state.reschedules.saturating_add(1),
            ..state.clone()
        };
        refused.reschedule = Some(next);
    }
    refused
}

#[doc = " How many children a fan-in needs."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FanInPolicy {
    #[doc = " Every child."]
    All,
    #[doc = " Any one child."]
    Any,
    #[doc = " At least `required` children."]
    Quorum {
        #[doc = " The quorum."]
        required: u32,
    },
}

#[doc = " Why a fan-in cannot be declared."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanInError {
    #[doc = " No children."]
    NoChildren,
    #[doc = " A quorum of zero, or larger than the children."]
    Quorum {
        #[doc = " The quorum."]
        required: u32,
        #[doc = " The number of children."]
        children: usize,
    },
}

impl fmt::Display for FanInError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoChildren => f.write_str("a fan-in needs at least one child"),
            Self::Quorum { required, children } => write!(
                f,
                "a quorum of {required} is not between 1 and the {children} children"
            ),
        }
    }
}

impl std::error::Error for FanInError {}

#[doc = " A fan-in over explicit child commands and generations. Built only by"]
#[doc = " [`FanIn::new`], which validates the policy against the children."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanIn {
    children: BTreeMap<CommandId, Generation>,
    policy: FanInPolicy,
    required: usize,
}

#[doc = " The persisted progress of a fan-in."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FanInState {
    #[doc = " The children whose results were accepted."]
    pub accepted: BTreeSet<CommandId>,
    #[doc = " Whether the fan-in completed (its next command was emitted)."]
    pub complete: bool,
}

#[doc = " Why a child result does not count."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanInIgnored {
    #[doc = " Not a child of this fan-in."]
    UnknownChild,
    #[doc = " A generation other than the child's pinned one."]
    OtherGeneration,
    #[doc = " The child was already counted."]
    Duplicate,
    #[doc = " The fan-in already completed."]
    AlreadyComplete,
}

#[doc = " The effect of one accepted child result on a fan-in."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FanInStep {
    #[doc = " Counted; more children are required."]
    Counted {
        #[doc = " The next state."]
        state: FanInState,
    },
    #[doc = " The last required child: accept it and emit the next command in the"]
    #[doc = " same commit. Happens exactly once per fan-in."]
    Complete {
        #[doc = " The next state."]
        state: FanInState,
    },
    #[doc = " Not counted."]
    Ignored {
        #[doc = " Why."]
        reason: FanInIgnored,
    },
}

impl FanIn {
    #[doc = " Declare a fan-in."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " A [`FanInError`] for no children or an impossible quorum."]
    pub fn new(
        children: BTreeMap<CommandId, Generation>,
        policy: FanInPolicy,
    ) -> Result<Self, FanInError> {
        if children.is_empty() {
            return Err(FanInError::NoChildren);
        }
        let required = match policy {
            FanInPolicy::All => children.len(),
            FanInPolicy::Any => 1,
            FanInPolicy::Quorum { required } => {
                let count = usize::try_from(required).unwrap_or(usize::MAX);
                if count == 0 || count > children.len() {
                    return Err(FanInError::Quorum {
                        required,
                        children: children.len(),
                    });
                }
                count
            }
        };
        Ok(Self {
            children,
            policy,
            required,
        })
    }

    #[doc = " The children and their pinned generations."]
    #[must_use]
    pub const fn children(&self) -> &BTreeMap<CommandId, Generation> {
        &self.children
    }

    #[doc = " The policy."]
    #[must_use]
    pub const fn policy(&self) -> FanInPolicy {
        self.policy
    }

    #[doc = " How many children complete the fan-in."]
    #[must_use]
    pub const fn required(&self) -> usize {
        self.required
    }

    #[doc = " Count one accepted child result. Arrival order never matters: the"]
    #[doc = " child id and generation decide, and completion happens once."]
    #[must_use]
    pub fn count(
        &self,
        state: &FanInState,
        child: &CommandId,
        generation: Generation,
    ) -> FanInStep {
        let ignored = |reason| FanInStep::Ignored { reason };
        let Some(pinned) = self.children.get(child) else {
            return ignored(FanInIgnored::UnknownChild);
        };
        if *pinned != generation {
            return ignored(FanInIgnored::OtherGeneration);
        }
        if state.complete {
            return ignored(FanInIgnored::AlreadyComplete);
        }
        if state.accepted.contains(child) {
            return ignored(FanInIgnored::Duplicate);
        }
        let mut next = state.clone();
        next.accepted.insert(child.clone());
        if next.accepted.len() >= self.required {
            next.complete = true;
            FanInStep::Complete { state: next }
        } else {
            FanInStep::Counted { state: next }
        }
    }
}
