use std::cell::Cell;
use std::thread::LocalKey;

use crate::engine::{SqlEngine, SqlValue};
use crate::error::CellError;
use crate::read::HostReader;
use crate::store::{CommitBatch, CommitOutcome, CommitPoint, GuardedError, HostStore};

pub(crate) trait TestCommit<E: SqlEngine> {
    fn commit(&mut self, batch: &CommitBatch) -> Result<CommitOutcome, CellError>;
    fn commit_probed(
        &mut self,
        batch: &CommitBatch,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError>;
    #[expect(dead_code, reason = "test hook kept for guarded commit tests")]
    fn commit_guarded<T: Default, X>(
        &mut self,
        batch: &CommitBatch,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<T, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>>;
}

impl<E: SqlEngine> TestCommit<E> for HostStore<E> {
    fn commit(&mut self, batch: &CommitBatch) -> Result<CommitOutcome, CellError> {
        Self::commit_probed_unchecked(self, batch, &mut |_| Ok(()))
    }
    fn commit_probed(
        &mut self,
        batch: &CommitBatch,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<CommitOutcome, CellError> {
        Self::commit_probed_unchecked(self, batch, probe)
    }
    fn commit_guarded<T: Default, X>(
        &mut self,
        batch: &CommitBatch,
        guard: impl FnOnce(&HostReader<'_, E>) -> Result<T, X>,
        probe: &mut dyn FnMut(CommitPoint) -> Result<(), CellError>,
    ) -> Result<(T, CommitOutcome), GuardedError<X>> {
        Self::commit_guarded_unchecked(self, batch, guard, probe)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BatchBudgets {
    pub evidence_bytes: Option<usize>,
    #[allow(dead_code, reason = "constructed by markings test fixture")]
    pub receipt_prefetch_bytes: Option<usize>,
}

pub(crate) const EVIDENCE_ROW_BYTES: usize = crate::read::EVIDENCE_ROW_BYTES;
pub(crate) const RECORD_READ_EVIDENCE_BYTES: usize = crate::read::RECORD_READ_EVIDENCE_BYTES;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchFallbacks {
    pub declined_chunks: usize,
    pub deferred_records: usize,
    pub budget_point_reads: usize,
    pub receipt_point_reads: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct BatchStatements {
    pub rows: usize,
    pub max_bytes: usize,
}

thread_local! {
    static BUDGETS: Cell<BatchBudgets> = Cell::new(BatchBudgets::default());
    static FALLBACKS: Cell<BatchFallbacks> = Cell::new(BatchFallbacks::default());
    static STATEMENTS: Cell<BatchStatements> = Cell::new(BatchStatements::default());
    static EARLIER_DELETION_TYPES: Cell<bool> = const { Cell::new(false) };
    static EARLIER_KEYS: Cell<bool> = const { Cell::new(false) };
    static EARLIER_INSTALL_CHECKS: Cell<bool> = const { Cell::new(false) };
    static EARLIER_COLUMN_DEFAULTS: Cell<bool> = const { Cell::new(false) };
    static UNREADABLE_INSTALL: Cell<u64> = const { Cell::new(0) };
    static FAILED_FILL: Cell<bool> = const { Cell::new(false) };
    static EARLIER_LINK_ORDER: Cell<bool> = const { Cell::new(false) };
    static EARLIER_LINK_MARKINGS: Cell<bool> = const { Cell::new(false) };
    static EARLIER_GUEST_RECORDS: Cell<bool> = const { Cell::new(false) };
    static EARLIER_QUEUES: Cell<bool> = const { Cell::new(false) };
}

struct Switched {
    switch: &'static LocalKey<Cell<bool>>,
    before: bool,
}

impl Switched {
    fn to(switch: &'static LocalKey<Cell<bool>>, value: bool) -> Self {
        Self {
            switch,
            before: switch.replace(value),
        }
    }
}

impl Drop for Switched {
    fn drop(&mut self) {
        self.switch.set(self.before);
    }
}

pub(crate) fn earlier_guest_records() -> bool {
    EARLIER_GUEST_RECORDS.with(Cell::get)
}

pub(crate) fn with_earlier_guest_records<T>(write: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_GUEST_RECORDS, true);
    write()
}

pub(crate) fn earlier_queues() -> bool {
    EARLIER_QUEUES.with(Cell::get)
}

pub(crate) fn with_earlier_queues<T>(write: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_QUEUES, true);
    write()
}

pub(crate) fn earlier_link_markings() -> bool {
    EARLIER_LINK_MARKINGS.with(Cell::get)
}

pub(crate) fn with_earlier_link_markings<T>(write: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_LINK_MARKINGS, true);
    write()
}

pub(crate) fn earlier_column_defaults() -> bool {
    EARLIER_COLUMN_DEFAULTS.with(Cell::get)
}

pub(crate) fn with_earlier_column_defaults<T>(earlier: bool, install: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_COLUMN_DEFAULTS, earlier);
    install()
}

pub(crate) fn unreadable_install() -> u64 {
    UNREADABLE_INSTALL.with(Cell::get)
}

pub(crate) fn with_unreadable_install<T>(version: u64, restore: impl FnOnce() -> T) -> T {
    let before = UNREADABLE_INSTALL.replace(version);
    let restored = restore();
    UNREADABLE_INSTALL.set(before);
    restored
}

pub(crate) fn fail_the_fill() -> Result<(), CellError> {
    if FAILED_FILL.with(Cell::get) {
        return Err(CellError::StorageBusy);
    }
    Ok(())
}

pub(crate) fn with_failed_fill<T>(fill: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&FAILED_FILL, true);
    fill()
}

pub(crate) fn earlier_link_order() -> bool {
    EARLIER_LINK_ORDER.with(Cell::get)
}

pub(crate) fn with_earlier_link_order<T>(write: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_LINK_ORDER, true);
    write()
}

pub(crate) fn earlier_deletion_types() -> bool {
    EARLIER_DELETION_TYPES.with(Cell::get)
}

pub(crate) fn with_earlier_deletion_types<T>(earlier: bool, write: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_DELETION_TYPES, earlier);
    write()
}

pub(crate) fn earlier_keys() -> bool {
    EARLIER_KEYS.with(Cell::get)
}

pub(crate) fn with_earlier_keys<T>(run: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_KEYS, true);
    run()
}

pub(crate) fn earlier_install_checks() -> bool {
    EARLIER_INSTALL_CHECKS.with(Cell::get)
}

pub(crate) fn with_earlier_install_checks<T>(install: impl FnOnce() -> T) -> T {
    let _switched = Switched::to(&EARLIER_INSTALL_CHECKS, true);
    install()
}

pub(crate) fn batch_budgets() -> BatchBudgets {
    BUDGETS.with(Cell::get)
}

fn note(f: impl FnOnce(&mut BatchFallbacks)) {
    FALLBACKS.with(|c| {
        let mut counts = c.get();
        f(&mut counts);
        c.set(counts);
    });
}

pub(crate) fn note_declined_chunk() {
    note(|c| c.declined_chunks = c.declined_chunks.saturating_add(1));
}
pub(crate) fn note_deferred_records(records: usize) {
    note(|c| c.deferred_records = c.deferred_records.saturating_add(records));
}
pub(crate) fn note_budget_point_read() {
    note(|c| c.budget_point_reads = c.budget_point_reads.saturating_add(1));
}

pub(crate) fn note_statement(rows: &[Vec<SqlValue>]) {
    let octets = |v: &SqlValue| match v {
        SqlValue::Null => 0,
        SqlValue::Integer(n) => n.to_string().len(),
        SqlValue::Real(f) => f.to_string().len(),
        SqlValue::Text(s) => s.len(),
        SqlValue::Blob(b) => b.len(),
    };
    let bytes = rows.iter().fold(0_usize, |acc, r| {
        r.iter().map(octets).fold(
            acc.saturating_add(EVIDENCE_ROW_BYTES),
            usize::saturating_add,
        )
    });
    STATEMENTS.with(|c| {
        let mut s = c.get();
        s.rows = s.rows.saturating_add(rows.len());
        s.max_bytes = s.max_bytes.max(bytes);
        c.set(s);
    });
}

pub(crate) fn with_batch_budgets<T>(
    budgets: BatchBudgets,
    read: impl FnOnce() -> T,
) -> (T, BatchFallbacks) {
    let (res, fb, _) = with_batch_budgets_charged(budgets, read);
    (res, fb)
}

pub(crate) fn with_batch_budgets_charged<T>(
    budgets: BatchBudgets,
    read: impl FnOnce() -> T,
) -> (T, BatchFallbacks, BatchStatements) {
    struct Restore(BatchBudgets, BatchFallbacks, BatchStatements);
    impl Drop for Restore {
        fn drop(&mut self) {
            BUDGETS.with(|c| c.set(self.0));
            FALLBACKS.with(|c| c.set(self.1));
            STATEMENTS.with(|c| c.set(self.2));
        }
    }
    let _restore = Restore(
        BUDGETS.with(|c| c.replace(budgets)),
        FALLBACKS.with(|c| c.replace(BatchFallbacks::default())),
        STATEMENTS.with(|c| c.replace(BatchStatements::default())),
    );
    (
        read(),
        FALLBACKS.with(Cell::get),
        STATEMENTS.with(Cell::get),
    )
}
