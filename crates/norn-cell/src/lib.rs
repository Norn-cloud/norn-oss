//! `norn-cell`: shared cell store with host-provided SQL engines.
//!
//! Ring 1 — store and host perimeter (see `AGENTS.md`). The store uses the
//! synchronous [`engine::SqlEngine`] boundary. The default `native` feature
//! selects the bundled SQLite adapter and enables native export and restore
//! support; a host without `native` supplies its own engine. Hosts own
//! durability guarantees.
//!
//! `HostStore<E: SqlEngine = DefaultEngine>` and
//! `SqliteCell<Event, C, I, S: SqlEngine = DefaultEngine>`
//! are generic over the same engine boundary. The default engine is available
//! with the `native` feature; each host's engine determines its durability.
//!
//! - [`Model`]: the object model a store is opened with, projected to
//!   normalized object/link tables by `norn-projections`
//!   (`sqlite_ddl`).
//! - [`CellStore`]: the caller-facing borrow. Reads require caller authority.
//! - [`HostStore`]: the normalized store,
//!   shared by native and host adapters:
//!   object and link tables, and the ledger, receipt, outbox, timer, and run
//!   system tables ([`system`]). One commit writes the
//!   consumed delivery, facts, events, the receipt, enqueued commands, and
//!   timers in one SQLite transaction; reopening verifies the ledger hash
//!   chain ([`HostReader::verify_ledger`]).
//! - [`reactive`]: reactive queries over declared read slices:
//!   coalesced, commit-invalidated, fan-out-capped, profile-bounded.
//! - [`SqliteCell`]: the shared `CellHost` driver over
//!   that store: `commit` runs the kernel's `check_commit` inside the store's
//!   commit transaction, `perform` durably claims before dispatch and records
//!   each result before delivering it, and `observe`/`clock` peek until a
//!   commit consumes.

#![deny(clippy::wildcard_enum_match_arm)]

pub mod action_observer;
pub(crate) mod admitted;
pub mod analytics;
pub mod automation_outbox;
pub(crate) mod catalog;
pub mod cell_identity;
pub mod classification;
mod codec;
pub mod combined_view;
pub mod compose;
pub mod compute;
pub(crate) mod coverage_observer;
pub(crate) mod dataset_laws;
pub mod dataset_manifest;
pub mod decision_ledger;
mod definition_scope;
pub mod disclosure;
pub use disclosure::CellStore;
pub mod due_retry;
pub mod engine;
pub mod engine_release;
#[cfg(feature = "native")]
mod engine_snapshot;
pub mod error;
pub mod export;
mod export_evidence;
mod export_journal;
mod export_journal_residue;
pub mod federation;
pub mod flow_run;
pub mod fork;
pub mod fork_evidence;
pub mod fork_merge;
pub mod fork_scenario;
pub mod function_receipt;
mod history;
mod history_selection;
pub mod host;
pub mod install_backfill;
pub mod invariant;
pub(crate) mod link_claim_frontier;
mod link_claim_frontier_verify;
mod link_guard;
mod link_laws;
mod link_lineage;
pub mod mapping_bundle;
pub(crate) mod mapping_conflict;
mod mapping_conflict_scoped;
pub(crate) mod mapping_delete;
pub mod mapping_dispute_resolve;
mod mapping_dispute_verify;
mod mapping_identity;
mod mapping_links;
pub use mapping_links::LINK_HELD_RULE;
#[doc(hidden)]
pub use mapping_links::{check_link_plans_against_wide_scope, wide_scope_comparisons};
pub mod mapping_page;
mod mapping_process;
mod migration;
pub mod mining;
#[cfg(feature = "native")]
mod mitosis;
mod observation_quality;
mod open_checkpoint;
pub use open_checkpoint::CheckpointKey;
mod outbox_generations;
pub(crate) mod outbox_ledger;
mod outbox_ledger_migrate;
pub mod provision;
mod reveal_policy;
pub use observation_quality::AuthoritativePage;
mod identity;
pub mod model;
mod payload_storage;
mod predicate_scan;
pub(crate) mod quantity;
pub mod reactive;
mod reactive_read;
pub mod read;
mod receipt_commitment;
#[cfg(feature = "native")]
pub mod restore;
pub mod retained;
mod scrub;
pub use scrub::ScrubStatus;
pub(crate) mod sealed_fields;
pub(crate) mod snapshot;
pub(crate) mod source_agreement;
pub mod source_cursor;
pub mod source_provenance;
pub mod store;
pub mod system;
#[cfg(test)]
extern crate self as norn_cell;
#[cfg(test)]
mod agent_capability_tests;
#[cfg(test)]
#[path = "../tests/support/hegel.rs"]
mod hegel_support;
#[cfg(test)]
#[allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "integration suites compiled in the crate keep their own visibility and \
              each loads its shared helpers, as its own test binary did"
)]
mod suites;
#[cfg(test)]
mod test_door;
pub mod transparency;
mod write;

pub use admitted::{AdmittedAction, AdmittedDefinitions};
pub use catalog::{CatalogReadError, CatalogSnapshot, resource_types as catalog_resource_types};
pub use coverage_observer::{
    CedarRuleKey, DomainCoverageRecorder, DomainCoverageSnapshot, ImmutableRefusalKey,
    ObservedSqliteCell, TransitionKey,
};
#[doc(hidden)]
pub use dataset_laws::rule_key as dataset_law_rule_key;
pub use definition_scope::{
    CLAIM_DELTA_DIGEST_PROPERTY, PRINCIPAL_INPUTS_PROPERTY, function_command_record_type,
    is_reserved_kernel_name, kernel_record_types, kernel_record_types_recording_claim_deltas,
    kernel_record_types_recording_principal_inputs, naming_series_counter_record_type,
    observed_tombstone_record_type,
};
pub use error::CellError;
#[doc(hidden)]
pub use outbox_ledger::{
    outcome_digest as outbox_outcome_digest, payload_digest as outbox_payload_digest,
};
pub use source_agreement::{SourceDisagreement, SourceDisagreementCount, SourceDisagreementCounts};

pub use fork::{ForkEngine, ForkPin, ForkState, StoreImage, adopt_fork};
pub use fork_evidence::{
    ComparisonBaseline, ForkCommitEvidence, SimulatedDecisionCardEvidence,
    verify_fork_commit_evidence, verify_main_export_record, verify_main_receipt,
};
pub use fork_merge::{
    ForkActionCall, ForkMergeRefusalReason, ForkPromotionReport, PromotedCommand,
    execute_action_in_fork, promote_decision_fork,
};
pub use fork_scenario::{ForkScenario, RecordedEntropy, WorldContext, fixture_key};
pub use function_receipt::ResultAuthority;
pub use history::{FactSnapshot, FactVersionEvidence, HistoricalEvidence, KnowledgeCutoff};
pub use host::{ClaimOutcome, CommitRecord, Responder, Settlement, SqliteCell};
pub use install_backfill::BackfillActionCall;
pub use link_claim_frontier::DisputeResolutionRecord;
pub use mapping_conflict::MappingConflict;
pub use mapping_dispute_resolve::{
    DisputeDecision, DisputeResolutionInput, DisputeResolutionOutcome,
    MAPPING_DISPUTE_RESOLVE_ACTION,
};
pub use mapping_process::{MappingOutcome, QuarantineFieldMismatch, QuarantineReason};
#[cfg(feature = "native")]
pub use mitosis::{
    MitosisReceipt, PartitionSide, SplitChild, SplitPlan, SplitResult, mitosis, verify_mitosis,
};
pub use model::{BindingIndexMode, BindingIndexSpec, Model, ModelDefinitionSnapshot};
/// Pure Ring-0 optimization solver, `CVaR` lowering, decision economics, and receipts.
pub use norn_projections::optimization;
pub use read::{
    BindingSortValue, BindingSortedCandidate, BindingSortedPosition, FindingLedgerPage, HostReader,
    LedgerEntry, LedgerHead, LinkRecord, MarkedQuestionPath, MarkingCatalogHint, ObjectRecord,
    ParkedPage, PendingCommand, PendingObservation, PendingTimer, QuestionMarkingScope, RunRecord,
};
#[cfg(feature = "native")]
pub use restore::{HistoryDiagnosis, PrefixRestore, RestoreError, RestoreReport, UnprovenEntry};
pub use sealed_fields::{
    SEALED_FIELD_VERSION, SealedFieldEnvelope, SealedFieldError, ShredReceipt, SubjectKey,
    SubjectKeyStore, SubjectKeyVault, seal_field, unseal_field,
};
pub use store::{
    AtomicBackfillSpan, CommitBatch, CommitOutcome, CommitPoint, Consumption,
    DefinitionInstallRecord, DefinitionReadmission, EffectRow, FactWriteRow, GuardedError,
    HostStore, InstalledDefinitionInput, InstalledDefinitionSet, JournalMode, LinkChange,
    MAIN_WORLD, MarkingDeclassification, MarkingReveal, OccurrenceReadOverrides, OutboxCommand,
    QuantityIntentPin, Receipt, ReceiptBody, ReceiptQuantityRequests, ReceiptQuantityResults,
    StoreOptions, TimerEntry, WrittenRow,
};

/// Whether `function_id@version` is a compiled-in built-in
/// (`norn_builtins::resolve`); a host registers it so a flow step may
/// perform only built-ins.
#[must_use]
pub fn builtin_registered(function_id: &str, version: u32) -> bool {
    matches!(norn_builtins::resolve(function_id, version), Ok(Some(_)))
}

/// Workers/Durable Objects SQLite adapter (workerd).
#[cfg(target_arch = "wasm32")]
pub(crate) mod workers;
#[cfg(target_arch = "wasm32")]
pub use workers::WorkersEngine;

mod read_envelope;

#[cfg(feature = "native")]
mod sqlite_introspect;
#[cfg(feature = "native")]
pub use sqlite_introspect::{
    SqliteColumn, SqliteForeignKey, SqliteSample, SqliteTable, inspect_sqlite, sample_sqlite,
};

#[cfg(all(test, feature = "native", feature = "fault-injection"))]
#[path = "../tests/dst_protocols.rs"]
mod dst_protocols;
#[cfg(all(test, feature = "native"))]
#[path = "../tests/multi_cell_commitment.rs"]
mod multi_cell_commitment;
