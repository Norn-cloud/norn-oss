use norn_ir::canonical::CanonicalJsonError;
use norn_projections::SqliteDdlError;

use crate::store::{CommitPoint, Consumption};

#[cfg(feature = "native")]
pub type SqliteError = rusqlite::Error;
#[cfg(not(feature = "native"))]
pub type SqliteError = std::convert::Infallible;

macro_rules! define_cell_error {
    ($( $(#[error($($e:tt)+)])? $v:ident $( { $($f:ident : $ft:ty),* } )? $( ( $(#[$pm:meta])? $pt:ty ) )? ),* $(,)?) => {
        #[derive(Debug, thiserror::Error)]
        pub enum CellError {
            $(
                $(#[error($($e)+)])?
                $v $( { $($f: $ft),* } )? $( ( $(#[$pm])? $pt ) )?,
            )*
        }
    };
}

define_cell_error! {
    #[error("{code}: {message}", code = norn_checker::IDENTITY_REUSE, message = norn_checker::IDENTITY_REUSE_MESSAGE)] IdentityReuse,
    #[error("link mutation requires unclassified decision inputs")] ClassifiedLinkMutation,
    #[error("{0}")] EffectiveValues(#[from] norn_kernel::EffectiveValuesError),
    #[error("{code}: normalized key {owner}/{key} collides", code = norn_checker::IDENTITY_COLLISION)] IdentityCollision { owner: String, key: String, conflicts: [String; 2] },
    #[error("observation commit: {0}")] ObservationCommit(Box<norn_kernel::CommitError<CellError>>),
    #[error("core.boundary.legacy_law_snapshot: legacy stores must be recreated; migration is out of scope")] LegacyLawSnapshot,
    #[error("core.laws.unsupported_semantics: law {law_id} scope unsupported until B2")] UnsupportedLawScope { law_id: String },
    #[error("{0}")] ComputeRefused(&'static str),
    #[error("action.receipt_effect_unsupported: unqualified predicate or collection pin")] ReceiptPinUnqualified,
    #[error("core.world.temporal_leakage")] TemporalLeakage,
    #[error("core.world.perform_forbidden")] WorldPerformForbidden,
    #[error("core.world.simulation_forbidden")] WorldSimulationForbidden,
    #[error("core.world.fork_stale_base: pinned at commit {expected}, head is commit {head}")] ForkStaleBase { expected: u64, head: u64 },
    #[error("core.world.fork_invalid_world")] ForkInvalidWorld,
    #[error("core.world.fork_evidence_forbidden")] ForkEvidenceForbidden,
    #[error("core.world.fork_closed: fork `{world}` is {state}")] ForkClosed { world: String, state: String },
    #[error("core.world.merge_refused: {reason}")] ForkMergeRefused { reason: String },
    #[error("historical value proof refused: {0}")] HistoricalValueUnproven(String),
    #[error("quantity: {0}")] Quantity(#[from] norn_kernel::quantity::QuantityError),
    #[error("query dependency capture exceeds 4096 entries or 256 KiB")] DependencyBudgetExceeded,
    #[error("sqlite: {0}")] Sqlite(#[source] SqliteError),
    #[error("cell.busy: another connection holds the storage; retry")] StorageBusy,
    #[error("sql engine: {0}")] Engine(String),
    #[error("ddl projection: {0}")] Projection(#[from] SqliteDdlError),
    #[error("{0}")] EffectiveViewRefused(#[from] norn_checker::EffectiveViewRefused),
    #[error("json: {0}")] Json(#[from] serde_json::Error),
    #[error("json: {0}")] Encoding(String),
    #[error("value: {0}")] Value(#[from] norn_ir::RuntimeValueError),
    #[error("canonical json: {0}")] Canonical(#[from] CanonicalJsonError),
    #[error("unsupported pre-alpha store version `{found}` (expected `{expected}`); recreate the cell")] StoreFormat { found: String, expected: String },
    #[error("{code}: cell storage version {cell} (written by {writer}) is newer than this engine's {engine}; open it with a release that reads storage version {cell}", code = norn_checker::ENGINE_DOWNGRADE)] EngineDowngrade { cell: u32, writer: String, engine: u32 },
    #[error("{code}: cell engine stamp {found:?} is not a version this engine reads", code = norn_checker::ENGINE_UNKNOWN_VERSION)] EngineUnknownVersion { found: String },
    #[error("{code}: cell storage version {cell} cannot be upgraded to {engine} in place: {reason}", code = norn_checker::ENGINE_UPGRADE_UNSUPPORTED)] EngineUpgradeUnsupported { cell: u32, engine: u32, reason: String },
    #[error("the reviewed data snapshot has changed")] DefinitionSnapshotConflict,
    #[error("definitions version conflict: expected {expected:?}, found {actual:?}")] DefinitionVersionConflict { expected: Option<u64>, actual: Option<u64> },
    #[error("retained definition {id} revision conflict: expected {expected:?}, found {actual:?}")] RetainedDefinitionConflict { id: String, expected: Option<u64>, actual: Option<u64> },
    #[error("marking declassification version conflict for {object_type}/{key}: expected {expected}, found {actual:?}")] MarkingVersionConflict { object_type: String, key: String, expected: u64, actual: Option<u64> },
    #[error("marking declassification refused: {0}")] MarkingDeclassificationInvalid(String),
    #[error("definition admission receipt refused: {0}")] DefinitionReceiptInvalid(String),
    #[error("a setting's date must be a day such as 2026-01-31 or a full time such as 2026-01-31T00:00:00Z. Correct these in the same change: {}", settings.join(", "))] SettingDatesUnreadable { settings: Vec<String> },
    #[error("these laws would never be applied. Correct them in the same change: {}", laws.join("; "))] LawsNotApplied { laws: Vec<String> },
    #[error("definitions migration refused: {0}")] DefinitionMigrationRefused(String),
    #[error("candidate governing laws refuse {} live object finding(s) of {checked} checked", findings.len())] DefinitionLawRefused { findings: Vec<DefinitionLawFinding>, checked: u64 },
    #[error("candidate governing laws would need more than {limit} live objects checked (at {object_type})")] DefinitionLawUnbounded { object_type: String, limit: u64 },
    #[error("unknown object type `{0}`")] UnknownObjectType(String),
    #[error("`{object_type}` has no stored property `{property}`")] UnknownProperty { object_type: String, property: String },
    #[error("`{object_type}.{property}` is computed and read-only")] ReadOnlyProperty { object_type: String, property: String },
    #[error("`{object_type}.{property}` is a lifecycle property; it changes only through a transition")] LifecycleWrite { object_type: String, property: String },
    #[error("`{object_type}` `{id}` already exists in world `{world}`")] ObjectExists { object_type: String, id: String, world: String },
    #[error("a new `{object_type}` record needs its id in Unicode Normalization Form C")] RecordIdForm { object_type: String },
    #[error("the idempotency key and the world of a save need Unicode Normalization Form C")] ReceiptForm,
    #[error("`{object_type}` `{id}` does not exist in world `{world}`")] ObjectMissing { object_type: String, id: String, world: String },
    #[error("membership.last_keeper: no active person who can restore access would remain")] LastKeeper,
    #[error("action.write.unique_conflict")]
    UniqueConflict,
    #[error("link {key} exceeds its declared cardinality at {endpoint}")] LinkTaken { key: Box<norn_kernel::LinkKey>, endpoint: Box<norn_kernel::FactKey> },
    #[error("`{owner}.{property}` needs a value")] MissingValue { owner: String, property: String },
    #[error("`{owner}.{property}` expects {expected}")] ValueType { owner: String, property: String, expected: &'static str },
    #[error("`{object_type}` declares no transition `{transition}` of lifecycle `{lifecycle}`")] UnknownTransition { object_type: String, lifecycle: String, transition: String },
    #[error("transition `{transition}` does not leave state `{state}`")] TransitionNotAllowed { transition: String, state: String },
    #[error("`{object_type}` has no link `{link}`")] UnknownLink { object_type: String, link: String },
    #[error("idempotency key `{0}` was committed with a different request")] IdempotencyConflict(String),
    #[error("{0} is not pending")] NotPending(Consumption),
    #[error("perform claim for `{command_id}` generation {generation} is not the unperformed outbox head")] PerformClaimNotPending { command_id: String, generation: u64 },
    #[error("restore.parked_claim_unsupported: perform claim for parked command `{command_id}` generation {generation}")] ParkedClaimUnsupported { command_id: String, generation: u64 },
    #[error("perform claim for `{command_id}` generation {generation} already exists")] PerformAlreadyClaimed { command_id: String, generation: u64 },
    #[error("perform outcome for `{command_id}` generation {generation} is unknown")] PerformOutcomeUnknown { command_id: String, generation: u64 },
    #[error("snapshot of {expected} refused: the store serves `{found}`")] SnapshotWorldMismatch { expected: &'static str, found: String },
    #[error("outbox reissue of `{command_id}` generation {generation} refused: {reason}")] OutboxReissueRefused { command_id: String, generation: u64, reason: String },
    #[error("outbox ledger refused `{command_id}` generation {generation}: {refusal}")] OutboxLedgerRefused { command_id: String, generation: u64, refusal: norn_kernel::world::outbox_ledger::OutboxLedgerRefusal },
    #[error("ledger corrupt at seq {seq}: {reason}")] LedgerCorrupt { seq: u64, reason: String },
    #[error("cell.verifying: the cell is still verifying its history ({0}); retry")] Verifying(&'static str),
    #[error("cell.fenced: the cell's history did not verify: {0}")] Fenced(String),
    #[error("stored value `{table}`.`{column}` is corrupt")] CorruptValue { table: String, column: String },
    #[error("store schema mismatch: file has {found}, model is {expected}")] SchemaMismatch { expected: String, found: String },
    #[error("store is bound to {key} {found:?}, not {expected:?}")] BindingMismatch { key: String, expected: String, found: String },
    #[error("{0} is out of range")] OutOfRange(&'static str),
    #[error("a saved text is at most {limit} bytes")] PayloadTooLarge { limit: usize },
    #[error("a mapping page captures a dispute after a record it commits; deliver its records one at a time")] MappingPageSpansDispute,
    #[error("injected crash at {0:?}")] InjectedCrash(CommitPoint),
    #[error("invariant violation [{id}]: {detail}")] InvariantViolation { id: &'static str, detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionLawFinding {
    pub object_type: String,
    pub id: String,
    pub law: Option<String>,
    pub message: String,
    pub unchecked: bool,
}

impl From<SqliteError> for CellError {
    #[cfg(feature = "native")]
    fn from(error: SqliteError) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy) => Self::StorageBusy,
            _ => Self::Sqlite(error),
        }
    }
    #[cfg(not(feature = "native"))]
    fn from(error: SqliteError) -> Self {
        match error {}
    }
}

impl CellError {
    #[must_use]
    pub const fn is_storage_failure(&self) -> bool {
        matches!(
            self,
            Self::StorageBusy
                | Self::Verifying(_)
                | Self::Fenced(_)
                | Self::Sqlite(_)
                | Self::Engine(_)
        )
    }

    pub(crate) fn unique_key_conflict(self) -> Self {
        #[cfg(feature = "native")]
        if matches!(
            &self,
            Self::Sqlite(rusqlite::Error::SqliteFailure(error, _))
                if error.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE
        ) {
            return Self::UniqueConflict;
        }
        self
    }

    #[must_use]
    pub fn payload_limit(&self) -> Option<usize> {
        if let Self::PayloadTooLarge { limit } = self {
            return Some(*limit);
        }
        if let Self::ObservationCommit(commit) = self
            && let norn_kernel::CommitError::Host(inner) = commit.as_ref()
        {
            return inner.payload_limit();
        }
        None
    }

    pub(crate) const fn refuses_for_good(&self) -> bool {
        use norn_kernel::quantity::QuantityError as Quantity;
        matches!(
            self,
            Self::UniqueConflict
                | Self::LastKeeper
                | Self::RecordIdForm { .. }
                | Self::PayloadTooLarge { .. }
                | Self::EffectiveValues(_)
                | Self::Value(_)
                | Self::MissingValue { .. }
                | Self::ValueType { .. }
                | Self::TransitionNotAllowed { .. }
                | Self::Quantity(
                    Quantity::InvalidContract
                        | Quantity::Overflow
                        | Quantity::InsufficientAvailable { .. }
                        | Quantity::Expired
                        | Quantity::Terminal
                        | Quantity::Duplicate
                        | Quantity::InvalidReversal
                )
        )
    }

    pub(crate) fn into_commit_error(self) -> norn_kernel::CommitError<Self> {
        #[allow(
            clippy::wildcard_enum_match_arm,
            reason = "all non-kernel variants map directly to CommitError::Host"
        )]
        match self {
            Self::ClassifiedLinkMutation => norn_kernel::CommitError::ClassifiedLinkMutation,
            Self::IdentityReuse => norn_kernel::CommitError::IdentityReuse,
            Self::IdentityCollision {
                owner,
                key,
                conflicts,
            } => norn_kernel::CommitError::IdentityCollision {
                owner: owner.clone(),
                key,
                conflicts: Box::new(
                    conflicts.map(|id| norn_kernel::FactKey::new(owner.clone(), id)),
                ),
            },
            Self::LinkTaken { key, endpoint } => norn_kernel::CommitError::LinkCardinality {
                key,
                endpoint: *endpoint,
            },
            other => norn_kernel::CommitError::Host(other),
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use super::CellError;

    #[test]
    fn unique_constraints_are_safe_write_conflicts() -> rusqlite::Result<()> {
        let connection = rusqlite::Connection::open_in_memory()?;
        connection.execute_batch(
            "CREATE TABLE keyed (value TEXT UNIQUE); INSERT INTO keyed VALUES ('secret')",
        )?;
        let Err(unique) = connection.execute("INSERT INTO keyed VALUES ('secret')", []) else {
            return Err(rusqlite::Error::InvalidQuery);
        };
        assert!(matches!(
            CellError::from(unique).unique_key_conflict(),
            CellError::UniqueConflict
        ));

        connection.execute_batch("CREATE TABLE checked (value INTEGER CHECK (value > 0))")?;
        let Err(constraint) = connection.execute("INSERT INTO checked VALUES (0)", []) else {
            return Err(rusqlite::Error::InvalidQuery);
        };
        assert!(matches!(
            CellError::from(constraint).unique_key_conflict(),
            CellError::Sqlite(_)
        ));
        Ok(())
    }
}
