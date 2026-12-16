#![doc = " `norn-kernel`: sans-IO decider, v2 action-commit pipeline, and `CellHost`"]
#![doc = " trait/effects (Ring 0)."]
#![forbid(unsafe_code)]
#![deny(
    clippy::float_arithmetic,
    clippy::integer_division,
    clippy::modulo_arithmetic,
    clippy::disallowed_types,
    clippy::wildcard_enum_match_arm
)]

pub mod action_commit;
pub mod authz;
pub mod cell_commitment;
pub mod cell_host;
mod cell_host_proofs;
mod commit;
#[allow(
    dead_code,
    reason = "Verus-verified commit_versions retained for nightly proofs"
)]
mod commit_versions;
pub mod connector_function;
mod decider;
pub mod decision_commit;
mod effect;
#[allow(dead_code, reason = "turn envelope helpers retained for host metering")]
mod envelope;
pub mod escrow;
pub mod limits;
mod limits_core;
pub mod naming_series;
pub mod normative;
mod observations;
pub mod predicate_read;
pub mod quantity;
pub mod read_envelope;
mod read_token_check;
pub mod receipt_binding;
mod receipt_decision;
pub mod refusal;
mod replay_decision;
pub mod result_reconciliation;
pub mod system_types;
pub mod timer_schedule;
#[allow(
    dead_code,
    reason = "Verus-verified version_check retained for nightly proofs"
)]
mod version_check;
pub mod world;

pub use action_commit::v2_exec::CONFIDENTIAL_REFUSED_EFFECT;
pub use action_commit::{
    ACTION_CALL_TYPE, ACTION_EFFECT_MUTATE_PARENT_WITH_ROWS, ActionArtifactAttribution,
    ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionCallAttribution, ActionCallRecord,
    ActionDenial, ActionDerivedValue, ActionOutcome, ActionParameterPin, ActionPreconditionOutcome,
    ActionPrincipalInputs, ActionReadAuthzRequest, ActionReadTypeAuthzRequest,
    ActionReferenceReads, ActionRefusal, ActionWriteLineage, ClaimBinding,
    NamingSeriesInspectionRequest, OWNED_ROWS_TYPE, Prepared, PreparedIntent, WriteValueReads,
    commit_action, independent_accountable_people, owned_rows_manifest_key,
    retained_person_matches, validate_accountable_person,
};
pub use cell_commitment::CellFrontier;
pub use cell_host::{
    BoundedFact, CellCommit, CellHost, CommitError, CommitReceipt, CommitVersions, Consumed,
    DueTimer, FactExpectation, FactKey, FactMutation, FactState, FactVersion, FactWrite, LedgerSeq,
    LinkKey, LinkMutation, LinkReadExpectation, LinkReadTarget, LinkState, LinkWrite,
    ObservationId, Observed, OwnedRowsCommitProof, Performed, PredicateActionRead, PredicateObject,
    PredicateQuery, PredicateReadExpectation, PredicateReadMember, Provenance, QuantityFenceMode,
    SerializationLane, WrittenLinkVersion, WrittenVersion,
};
pub use cell_host_proofs::CreatorStampProof;
pub use commit::{
    Authorized, Checked, CommitModel, CommitSeal, CommitView, Committed, Proposed,
    check_commit_identifiers, check_fact_key_identity,
};
pub use decider::{
    Decider, Decision, DecisionOf, EnvelopeKind, Step, StepError, StepOf, StepResult, fold, replay,
    step,
};
pub use decision_commit::{
    DecisionRefusal, DecisionTurn, DefinitionWork, EffectiveValuesError, FactEvent, TypeCatalog,
};
pub use effect::{
    Command, CommandId, DependencyToken, Effect, FreshnessPolicy, Generation, IdempotencyKey,
    InputIdentity, OwnerVersion, Timer, TimerId,
};
pub use envelope::{TurnEnvelopeLimits, TurnEnvelopeMeter, TurnEnvelopeUsage};
pub use limits::{
    EnvelopeLimits, IngressLimit, IngressLimitExceeded, LimitProfileRef, ResourceLimitProfile,
    SliceLimits, SliceMeter, check_envelope_bytes,
};
pub use naming_series::{
    NAMING_SERIES_COUNTER_TYPE, NamingCounterSeed, install_naming_counter_seeds,
};
pub use norn_expr::TurnFuel;
pub use norn_expr::temporal::resolve_next_local_day_start_millis;
pub use norn_ir::{MAX_INTENT_REF_BYTES, MAX_TRACE_ID_BYTES, TraceContext, TraceContextError};
pub use observations::{
    CommitId, Entropy, LogicalTime, Observations, ScenarioClock, ScenarioObservations, World,
    WorldId,
};
pub use refusal::{INTERNAL_MESSAGE, NOT_FOUND_MESSAGE, Refusable, Refusal, RefusalCategory};
pub use serde;
pub use system_types::{FUNCTION_COMMAND_TYPE, KernelRecordKind, PENDING_LINKS_TYPE};
