#![deny(clippy::wildcard_enum_match_arm)]

mod action_sight;
#[cfg(feature = "native")]
mod added_fields;
pub use action_sight::{ActionSight, GivenVersion, KeptSight, RecordSight};
#[cfg(feature = "native")]
pub use added_fields::{AddedField, AddedFieldReason, AddedFields};
pub mod cell_identity;
pub mod classification;
mod codec;
mod compression;
pub use compression::PayloadLimit;
mod bucket_sums;
pub mod compute;
mod count_groups;
mod definition_scope;
pub mod disclosure;
pub use disclosure::CellStore;
pub mod due_retry;
pub mod engine;
#[cfg(feature = "native")]
pub use engine::WalCheckpoint;
mod commit_log;
#[cfg(feature = "native")]
mod companion;
pub mod engine_release;
pub mod error;
pub mod export;
mod export_journal;
pub mod external_work;
mod external_work_core;
pub mod federation;
#[cfg(feature = "native")]
pub use companion::CompanionKey;
#[cfg(feature = "native")]
mod companion_core;
pub mod flow_run;
pub mod fork;
#[doc = "`pub mod fork_clock`"]
pub mod fork_clock;
mod fork_clock_core;
pub mod fork_evidence;
pub mod fork_reads;
#[doc = "`pub mod fork_rebase`"]
pub mod fork_rebase;
mod fork_rebase_core;
pub mod function_receipt;
mod history;
pub mod history_selection;
pub mod host;
mod identity;
pub mod install_backfill;
pub mod invariant;
mod kept_count;
mod kept_tally;
pub use bucket_sums::Totals;
pub use kept_tally::{AMOUNT_BYTES, TallyPlan};
pub mod lake_store;
mod link_guard;
mod link_lineage;
pub mod mapping_bundle;
pub mod mapping_page;
pub mod mapping_process;
mod marking_evidence;
mod migration;
pub mod model;
mod observation_quality;
mod open_checkpoint;
pub use open_checkpoint::{CheckedHistories, CheckedHistory, CheckpointKey};
mod outbox_generations;
pub(crate) mod outbox_ledger;
pub mod plain_rows;
mod predicate_scan;
#[doc = "`pub mod promotion`"]
pub mod promotion;
mod promotion_core;
pub(crate) mod quantity;
pub mod reactive;
mod reactive_read;
pub mod read;
mod read_envelope;
mod record_proof;
pub use record_proof::{Portion, ProofStep, take_turn};
mod record_vouch;
#[cfg(feature = "native")]
pub mod restore;
pub mod retained;
mod review_subjects;
mod scrub;
pub use scrub::ScrubStatus;
mod saved_versions;
#[cfg(feature = "native")]
pub use saved_versions::{ConversionStep, Converted, convert_store, convert_store_with};
pub(crate) mod sealed_fields;
pub mod search;
mod shown_seal;
mod sight_core;
#[cfg(feature = "native")]
mod sight_restore;
#[cfg(all(feature = "native", any(test, feature = "fault-injection")))]
pub use sight_restore::recorded_sights;
#[cfg(feature = "native")]
pub use sight_restore::{SightGap, StoredSights};
pub(crate) mod snapshot;
pub mod store;
pub mod system;
pub mod timer_hold;
mod timer_hold_core;
#[cfg(test)]
extern crate self as norn_cell;
#[cfg(any(test, feature = "fault-injection"))]
pub mod earlier_install;
#[cfg(test)]
#[allow(dead_code, reason = "shared test harness helpers")]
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
mod type_head_core;
pub mod type_heads;
mod write;

pub use definition_scope::{
    CLAIM_DELTA_DIGEST_PROPERTY, PRINCIPAL_INPUTS_PROPERTY, function_command_record_type,
    is_reserved_kernel_name, kernel_record_types, kernel_record_types_recording_claim_deltas,
    kernel_record_types_recording_principal_inputs, naming_series_counter_record_type,
    observed_tombstone_record_type,
};
pub use error::CellError;
pub use fork::{ForkEngine, ForkPin, ForkState, StoreImage, adopt_fork, adopt_hosted_fork};
pub use fork_evidence::{verify_main_export_record, verify_main_receipt};
pub use function_receipt::ResultAuthority;
pub use history::{
    FactSnapshot, FactVersionEvidence, HistoricalEvidence, KnowledgeCutoff, ProvenObject,
};
pub use host::{ClaimOutcome, CommitRecord, Responder, Settlement, SqliteCell};
pub use install_backfill::BackfillActionCall;
pub use mapping_process::{MappingOutcome, QuarantineFieldMismatch, QuarantineReason};
pub use migration::v2_laws::{
    CommitDecides, ListedRecords, MOST_RECORDS_NAMED, SavedRecordsUnderLaw, SavedRecordsUnderLaws,
};
pub use model::{BindingIndexMode, BindingIndexSpec, Model, ModelDefinitionSnapshot};
pub use observation_quality::AuthoritativePage;
pub use read::{
    CarriedMarkings, HostReader, LedgerEntry, LedgerHead, LinkRecord, ObjectRecord, PendingCommand,
    PendingObservation, PendingTimer, ReportedMarkings, RunRecord, day_in,
};
#[cfg(feature = "native")]
pub use restore::{
    HistoryDiagnosis, PrefixBackup, PrefixRestore, RestoreError, RestoreReport, RestoreSights,
    RestoreStop, RestoreTrial, StoreDiagnosis, UnprovenEntry, WithoutSights,
};
pub use sealed_fields::{
    SEALED_FIELD_VERSION, SealedFieldEnvelope, SealedFieldError, ShredReceipt, SubjectKey,
    SubjectKeyStore, SubjectKeyVault, seal_field, unseal_field,
};
pub use shown_seal::{SealBinding, SealPurpose, ShownSeal};
pub use store::{
    AtomicBackfillSpan, CommitBatch, CommitOutcome, CommitPoint, Consumption, CopiedMarkings,
    DefinitionInstallRecord, DefinitionReadmission, DroppedMarking, EarlierSet, EffectRow,
    EmergencyAccess, FactWriteRow, FlowWalk, GuardedError, HeldRecords, HeldSoFar, HeldTexts,
    HostStore, InstalledDefinitionInput, InstalledDefinitionSet, JournalMode, LinkChange,
    LinkedRow, MAIN_WORLD, MOST_LINKS_COUNTED, MarkingChanges, MarkingDeclassification,
    MarkingReveal, NewlyMarked, OpenedReport, OpenedReports, OutboxCommand, QuantityIntentPin,
    Receipt, ReceiptBody, ReceiptQuantityRequests, ReceiptQuantityResults, RefusedAcceptance,
    SavesGoal, SignInsEnded, StoreOptions, TimerEntry, WrittenRow,
};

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
