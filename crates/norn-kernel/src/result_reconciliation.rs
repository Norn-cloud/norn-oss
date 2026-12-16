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

pub const MAIN_WORLD: &str = "main";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DispatchedCommand {
    pub invocation: FunctionInvocation,
    pub dispatch: Digest,
    pub execution_profile: Digest,
    pub input_identity: Digest,
    pub dependency_token: Digest,
}

impl DispatchedCommand {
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

    #[must_use]
    pub fn command_id(&self) -> CommandId {
        CommandId(self.invocation.command_id.clone())
    }

    #[must_use]
    pub const fn generation(&self) -> Generation {
        Generation(self.invocation.run.generation)
    }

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AcceptedResult {
    pub generation: Generation,
    pub result_identity: Digest,
    pub receipt: Digest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CommandState {
    pub generation: Generation,
    pub cancelled: bool,
    pub accepted: Option<AcceptedResult>,
    pub reschedules: u32,
}

impl CommandState {
    #[must_use]
    pub const fn dispatched(command: &DispatchedCommand) -> Self {
        Self {
            generation: command.generation(),
            cancelled: false,
            accepted: None,
            reschedules: 0,
        }
    }

    #[must_use]
    pub fn cancel(&self) -> Option<Self> {
        Some(Self {
            generation: self.generation.checked_next()?,
            cancelled: true,
            ..self.clone()
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReconcilePolicy {
    pub max_reschedules: u32,
    pub accept_late: bool,
}

impl ReconcilePolicy {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReconcileContext<'a> {
    pub tenant: &'a str,
    pub world: &'a str,
    pub now: LogicalTime,
    pub policy: ReconcilePolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Completion<'a> {
    pub receipt: &'a FunctionReceipt,
    pub command: &'a CommandId,
    pub generation: Generation,
    pub authenticated_executor: Option<&'a str>,
}

impl Completion<'_> {
    #[must_use]
    pub fn consumed(&self) -> Consumed {
        Consumed::Result {
            command: self.command.clone(),
            generation: self.generation,
        }
    }
}

pub trait StateView {
    type Error;

    fn fact_version(&self, key: &FactKey) -> Result<FactVersion, Self::Error>;

    fn predicate_members(&self, predicate: &PredicatePin) -> Result<Vec<MemberPin>, Self::Error>;

    fn collection_epoch(&self, object_type: &str) -> Result<u64, Self::Error>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResultAuthzRequest<'a> {
    pub tenant: &'a str,
    pub authority: &'a Authority,
    pub command: &'a str,
    pub manifest: &'a Digest,
    pub destination: Option<&'a Destination>,
    pub now: LogicalTime,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultDenial {
    pub reason: String,
}

pub trait ResultAuthorizer {
    fn authorize(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial>;
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvalidReceipt {
    pub reason: String,
}

pub trait ReceiptValidator {
    fn validate(
        &self,
        dispatched: &DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), InvalidReceipt>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Stale,
    Superseded,
    Duplicate,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RefusalReason {
    OutOfScope { detail: String },
    NotOwned,
    BindingMismatch { member: String },
    InvalidReceipt { reason: String },
    Unauthenticated,
    InputsDiffer,
    Fenced { current: Generation },
    Cancelled,
    AlreadyAccepted,
    DeadlinePassed { deadline: u64 },
    Unauthorized { reason: String },
    RelevantStateChanged { changed: Vec<String> },
    DestinationMoved { expected: u64, current: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultRecord {
    pub command: CommandId,
    pub generation: Generation,
    pub attempt: u32,
    pub receipt: Digest,
    pub result_identity: Digest,
    pub classification: Option<Classification>,
    pub reason: Option<RefusalReason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Acceptance {
    pub consumed: Consumed,
    pub reads: Vec<FactExpectation>,
    pub destination: Option<FactExpectation>,
    pub requires_cell_lane: bool,
    pub record: ResultRecord,
    pub state: CommandState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcceptanceConflict {
    pub key: FactKey,
    pub pinned: FactVersion,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub consumed: Consumed,
    pub classification: Classification,
    pub reason: RefusalReason,
    pub record: ResultRecord,
    pub state: CommandState,
    pub reschedule: Option<Generation>,
}

impl Refused {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reconciliation {
    Accepted(Acceptance),
    Refused(Refused),
}

#[derive(Debug)]
pub struct ResultChecks<'a, A: ?Sized, R: ?Sized> {
    pub authorizer: &'a A,
    pub validator: &'a R,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileError<E> {
    View(E),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FanInPolicy {
    All,
    Any,
    Quorum { required: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FanInError {
    NoChildren,
    Quorum { required: u32, children: usize },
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanIn {
    children: BTreeMap<CommandId, Generation>,
    policy: FanInPolicy,
    required: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FanInState {
    pub accepted: BTreeSet<CommandId>,
    pub complete: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanInIgnored {
    UnknownChild,
    OtherGeneration,
    Duplicate,
    AlreadyComplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FanInStep {
    Counted { state: FanInState },
    Complete { state: FanInState },
    Ignored { reason: FanInIgnored },
}

impl FanIn {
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

    #[must_use]
    pub const fn children(&self) -> &BTreeMap<CommandId, Generation> {
        &self.children
    }

    #[must_use]
    pub const fn policy(&self) -> FanInPolicy {
        self.policy
    }

    #[must_use]
    pub const fn required(&self) -> usize {
        self.required
    }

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
