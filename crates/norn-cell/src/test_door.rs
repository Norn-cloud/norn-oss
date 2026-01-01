//! Raw, unchecked store commits for tests only (#1375 S4, #1444 fix 5).
//!
//! `CellStore::commit_probed_unchecked` and `commit_guarded_unchecked` run no
//! law check, so they exist only in this crate's `#[cfg(test)]` build: an
//! authored write reaches storage only through the kernel path,
//! whose `Checked` stage (`norn_kernel::cell_host::Checked`) proves the
//! shared admission ran on that exact commit and mints the seal the store's
//! write door demands. The engine's own writes are the closed
//! `SystemWrite` set (`store/system_write.rs`).
//!
//! [`TestCommit`] re-exposes the raw commits to this crate's own tests. It
//! is not a Cargo feature, so no dependency can switch it on, and it is not
//! part of any build but this crate's `#[cfg(test)]` one (#1485 S6): no
//! debug, release or wasm32 build of `norn-cell` that another crate links
//! has it. The suites under `tests/` that use it are compiled inside the
//! crate (`crate::suites`); a fixture in another crate commits through the
//! kernel path (`tests/support/governed.rs`).

use crate::engine::{SqlEngine, SqlValue};
use crate::error::CellError;
use crate::read::StoreReader;
use crate::store::{CellStore, CommitBatch, CommitOutcome, CommitPoint, GuardedError};

/// Raw, unchecked commits for test fixtures. See the [module](self).
pub(crate) trait TestCommit<E: SqlEngine> {
    /// Commit `batch` atomically, with no law check.
    ///
    /// # Errors
    ///
    /// Any [`CellError`]; on error nothing was written.
    fn commit(&mut self, batch: &CommitBatch) -> Result<CommitOutcome, CellError>;

    /// `CellStore::commit_probed_unchecked`: [`Self::commit`] with a fault probe at
    /// every [`CommitPoint`].
    ///
    /// # Errors
    ///
    /// Any [`CellError`], including the probe's.
    fn commit_probed(
        &mut self,
        batch: &CommitBatch,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError>;

    /// `CellStore::commit_guarded_unchecked`: commit `batch` after `guard` admits it,
    /// inside the same transaction.
    ///
    /// # Errors
    ///
    /// [`GuardedError::Guard`] when the guard refuses; otherwise as
    /// [`Self::commit_probed`].
    fn commit_guarded<T: Default, X>(
        &mut self,
        batch: &CommitBatch,
        guard: impl FnOnce(&StoreReader<'_, E>) -> Result<T, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>>;
}

impl<E: SqlEngine> TestCommit<E> for CellStore<E> {
    fn commit(&mut self, batch: &CommitBatch) -> Result<CommitOutcome, CellError> {
        CellStore::commit_probed_unchecked(self, batch, &mut |_point| Ok(()))
    }

    fn commit_probed(
        &mut self,
        batch: &CommitBatch,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError> {
        CellStore::commit_probed_unchecked(self, batch, probe)
    }

    fn commit_guarded<T: Default, X>(
        &mut self,
        batch: &CommitBatch,
        guard: impl FnOnce(&StoreReader<'_, E>) -> Result<T, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        CellStore::commit_guarded_unchecked(self, batch, guard, probe)
    }
}

/// Test-only overrides of the byte budgets batched record reads use, so a
/// suite can force chunk splits and point-read fallbacks with small fixtures.
/// `None` keeps the production budget. Per thread: each test runs on its own.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BatchBudgets {
    /// Overrides `read::RECORD_READ_EVIDENCE_BYTES`.
    pub evidence_bytes: Option<usize>,
    /// Overrides the quarantine read's receipt prefetch limit.
    pub receipt_prefetch_bytes: Option<usize>,
}

/// Bytes a batched read charges per returned row on top of its columns.
pub(crate) const EVIDENCE_ROW_BYTES: usize = crate::read::EVIDENCE_ROW_BYTES;

/// The production per-statement evidence budget.
pub(crate) const RECORD_READ_EVIDENCE_BYTES: usize = crate::read::RECORD_READ_EVIDENCE_BYTES;

/// How often batched reads under [`with_batch_budgets`] fell back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchFallbacks {
    /// Chunks a batch read declined for their binding size (split, or
    /// answered by the point read).
    pub declined_chunks: usize,
    /// Records left to a later statement because the evidence before them
    /// filled the budget.
    pub deferred_records: usize,
    /// First records of a statement whose evidence alone exceeded the
    /// budget, answered by the point read.
    pub budget_point_reads: usize,
    /// Quarantine candidates whose receipt was not prefetched.
    pub receipt_point_reads: usize,
}

/// What the batch statements under [`with_batch_budgets_charged`] returned,
/// charged as the statements charge it: per row [`EVIDENCE_ROW_BYTES`] plus
/// each column's `octet_length` (an integer's decimal text; NULL is 0).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchStatements {
    /// Rows returned, over every statement.
    pub rows: usize,
    /// The largest charge of one statement's returned rows.
    pub max_bytes: usize,
}

thread_local! {
    static BUDGETS: std::cell::Cell<BatchBudgets> = std::cell::Cell::new(BatchBudgets::default());
    static FALLBACKS: std::cell::Cell<BatchFallbacks> =
        std::cell::Cell::new(BatchFallbacks::default());
    static STATEMENTS: std::cell::Cell<BatchStatements> =
        std::cell::Cell::new(BatchStatements::default());
}

/// The budgets in force on this thread.
pub(crate) fn batch_budgets() -> BatchBudgets {
    BUDGETS.with(std::cell::Cell::get)
}

fn note(count: impl FnOnce(&mut BatchFallbacks)) {
    FALLBACKS.with(|cell| {
        let mut counts = cell.get();
        count(&mut counts);
        cell.set(counts);
    });
}

pub(crate) fn note_declined_chunk() {
    note(|counts| counts.declined_chunks = counts.declined_chunks.saturating_add(1));
}

pub(crate) fn note_deferred_records(records: usize) {
    note(|counts| counts.deferred_records = counts.deferred_records.saturating_add(records));
}

pub(crate) fn note_budget_point_read() {
    note(|counts| counts.budget_point_reads = counts.budget_point_reads.saturating_add(1));
}

pub(crate) fn note_receipt_point_read() {
    note(|counts| counts.receipt_point_reads = counts.receipt_point_reads.saturating_add(1));
}

/// Record the rows one batch statement returned.
pub(crate) fn note_statement(rows: &[Vec<SqlValue>]) {
    let octets = |value: &SqlValue| match value {
        SqlValue::Null => 0,
        SqlValue::Integer(integer) => integer.to_string().len(),
        SqlValue::Real(real) => real.to_string().len(),
        SqlValue::Text(text) => text.len(),
        SqlValue::Blob(blob) => blob.len(),
    };
    let bytes = rows.iter().fold(0_usize, |total, row| {
        row.iter().map(octets).fold(
            total.saturating_add(EVIDENCE_ROW_BYTES),
            usize::saturating_add,
        )
    });
    STATEMENTS.with(|cell| {
        let mut seen = cell.get();
        seen.rows = seen.rows.saturating_add(rows.len());
        seen.max_bytes = seen.max_bytes.max(bytes);
        cell.set(seen);
    });
}

/// Run `read` under `budgets`, returning its result and the fallbacks it took.
/// The previous budgets are restored even if `read` panics.
pub(crate) fn with_batch_budgets<T>(
    budgets: BatchBudgets,
    read: impl FnOnce() -> T,
) -> (T, BatchFallbacks) {
    let (result, fallbacks, _statements) = with_batch_budgets_charged(budgets, read);
    (result, fallbacks)
}

/// [`with_batch_budgets`], also returning what its batch statements returned.
pub(crate) fn with_batch_budgets_charged<T>(
    budgets: BatchBudgets,
    read: impl FnOnce() -> T,
) -> (T, BatchFallbacks, BatchStatements) {
    struct Restore(BatchBudgets, BatchFallbacks, BatchStatements);
    impl Drop for Restore {
        fn drop(&mut self) {
            BUDGETS.with(|cell| cell.set(self.0));
            FALLBACKS.with(|cell| cell.set(self.1));
            STATEMENTS.with(|cell| cell.set(self.2));
        }
    }
    let _restore = Restore(
        BUDGETS.with(|cell| cell.replace(budgets)),
        FALLBACKS.with(|cell| cell.replace(BatchFallbacks::default())),
        STATEMENTS.with(|cell| cell.replace(BatchStatements::default())),
    );
    let result = read();
    (
        result,
        FALLBACKS.with(std::cell::Cell::get),
        STATEMENTS.with(std::cell::Cell::get),
    )
}
