//! Bounded (`<= 512` total rows/wake) quantity verification state carried by
//! a scrub run across `Phase::History` and `Phase::QuantityTail` (S10).
use std::sync::Arc;

use crate::history::IndexedReceipt;

use super::super::{
    CellError, FormatBoundary, QuantityError, Receipt, SqlEngine, SqlValue, to_i64,
};
use super::{
    LiveStage, PageCursor, PageStep, QuantityReplay, ROW_PAGE_I64, ReplayWake, Rows, check_no_rows,
    match_page_rows, verify_live_page,
};

const RECEIPT_PAGE: usize = 64;
const RECEIPT_PAGE_I64: i64 = 64;

const QUANTITY_RECEIPT_RANGE_SQL: &str = r#"SELECT "commit_seq" FROM "_norn_receipt"
    WHERE "commit_seq" > ?1 AND "commit_seq" <= ?2 AND (
        json_extract("receipt", '$.quantity.version') = 'norn.quantity.commit/2'
        OR json_type("receipt", '$.quantity') = 'array'
    )
    ORDER BY "commit_seq" LIMIT ?3"#;

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct SeedState {
    after: u64,
    through: u64,
    expected_digest: String,
    digest: String,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct AppendCursor {
    after: u64,
    through: u64,
    is_history: bool,
    cursor: PageCursor,
    expected_history: Arc<Rows>,
    expected_postings: Arc<Rows>,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct SuffixTail {
    after: u64,
    db_commits: u64,
    had_suffix: bool,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct LiveTail {
    checked_db_commits: u64,
    had_suffix: bool,
    stage: LiveStage,
    cursor: PageCursor,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum TailState {
    SuffixReceipts(SuffixTail),
    Live(LiveTail),
}

/// Bounded (`<= 512` total rows/wake) quantity verification state carried by a
/// scrub run across `Phase::History` and `Phase::QuantityTail` (S10).
#[derive(Default)]
#[cfg_attr(test, derive(Debug))]
pub(crate) struct QuantityScrub {
    replay: QuantityReplay,
    progress: QuantityProgress,
}

// Pending append maps are immutable while their keyset cursors advance.
#[derive(Clone, Default)]
#[cfg_attr(test, derive(Debug))]
struct QuantityProgress {
    seed: Option<SeedState>,
    pending_nonpositive: bool,
    pending_append: Option<AppendCursor>,
    tail: Option<TailState>,
}

pub(crate) struct QuantityWake<'a> {
    replay: ReplayWake<'a>,
    live_progress: &'a mut QuantityProgress,
    staged: QuantityProgress,
}

impl QuantityScrub {
    pub(crate) fn new(
        start: Option<&crate::open_checkpoint::OpenCheckpoint>,
        target_boundary: Option<FormatBoundary>,
    ) -> Self {
        let seed = start
            .filter(|cp| {
                cp.head.commits > 0 && (cp.boundary.is_some() || target_boundary.is_some())
            })
            .map(|cp| SeedState {
                after: 0,
                through: cp.head.commits,
                expected_digest: cp.quantity_receipts.clone(),
                digest: String::new(),
            });
        Self {
            replay: QuantityReplay::default(),
            progress: QuantityProgress {
                seed,
                ..QuantityProgress::default()
            },
        }
    }

    pub(crate) fn wake(&mut self) -> QuantityWake<'_> {
        let Self { replay, progress } = self;
        QuantityWake {
            replay: replay.wake(),
            staged: progress.clone(),
            live_progress: progress,
        }
    }

    pub(crate) const fn has_pending_work(&self) -> bool {
        self.progress.seed.is_some()
            || self.progress.pending_nonpositive
            || self.progress.pending_append.is_some()
    }
}

impl QuantityWake<'_> {
    pub(crate) fn commit(self) {
        self.replay.commit();
        *self.live_progress = self.staged;
    }

    /// Run one bounded (`<= 512` total rows) pending seed or append-table page step.
    pub(crate) fn step_pending<S: SqlEngine>(
        &mut self,
        engine: &S,
        reader: &crate::read::StoreReader<'_, S>,
    ) -> Result<(), CellError> {
        if self.staged.seed.is_some() {
            return self.step_seed(engine, reader);
        }
        if self.staged.pending_nonpositive {
            check_nonpositive_append(engine)?;
            self.staged.pending_nonpositive = false;
            return Ok(());
        }
        if self.staged.pending_append.is_some() {
            return self.step_append_page(engine);
        }
        Ok(())
    }

    /// Replay a batch of completed history commits; ordinary-only chunks verify
    /// empty append ranges inline only when `budget` has headroom, otherwise
    /// staging pending probes/append pages to drain on subsequent wakes.
    pub(crate) fn verify_chunk<S: SqlEngine>(
        &mut self,
        engine: &S,
        receipts: &[Arc<IndexedReceipt>],
        after: u64,
        through: u64,
        budget: &mut crate::scrub::RowBudget,
    ) -> Result<(), CellError> {
        if after == 0 {
            if budget.remaining() >= 2 {
                for sql in [
                    r#"SELECT 1 FROM "_norn_quantity_history" WHERE "commit_seq" <= 0 LIMIT 1"#,
                    r#"SELECT 1 FROM "_norn_quantity_posting" WHERE "commit_seq" <= 0 LIMIT 1"#,
                ] {
                    check_no_rows_budgeted(engine, sql, &[], budget)?;
                }
            } else {
                self.staged.pending_nonpositive = true;
            }
        }
        let (mut history, mut postings) = (Rows::new(), Rows::new());
        for receipt in receipts {
            self.replay
                .step_receipt(receipt.receipt(), &mut history, &mut postings)?;
        }
        if history.is_empty() && postings.is_empty() && budget.remaining() >= 2 {
            return check_append_empty(engine, after, through, budget);
        }
        self.stage_append(after, through, history, postings);
        Ok(())
    }

    /// Advance `Phase::QuantityTail` by one bounded (`<= 512` total rows/wake) step;
    /// returns `Ok(true)` once clock, boundary, suffix append rows, and live tables verify.
    pub(crate) fn step_tail<S: SqlEngine>(
        &mut self,
        engine: &S,
        reader: &crate::read::StoreReader<'_, S>,
        target_commits: u64,
        target_boundary: Option<FormatBoundary>,
    ) -> Result<bool, CellError> {
        if self.staged.pending_nonpositive {
            check_nonpositive_append(engine)?;
            self.staged.pending_nonpositive = false;
            return Ok(false);
        }
        if self.staged.pending_append.is_some() {
            self.step_append_page(engine)?;
            return Ok(false);
        }
        if self.staged.tail.is_none() {
            super::super::clock_floor(engine)?;
            let db_commits = reader.next_commit_seq()?.saturating_sub(1);
            if db_commits < target_commits {
                return Err(QuantityError::Corrupt.into());
            }
            self.staged.tail = Some(TailState::SuffixReceipts(SuffixTail {
                after: target_commits,
                db_commits,
                had_suffix: false,
            }));
        }
        match self.staged.tail.take().ok_or(QuantityError::Corrupt)? {
            TailState::SuffixReceipts(suffix) => {
                self.step_suffix_receipts(engine, reader, suffix, target_boundary)
            }
            TailState::Live(live) => self.step_live_stage(engine, reader, &live),
        }
    }

    fn step_seed<S: SqlEngine>(
        &mut self,
        engine: &S,
        reader: &crate::read::StoreReader<'_, S>,
    ) -> Result<(), CellError> {
        let mut state = self.staged.seed.take().ok_or(QuantityError::Corrupt)?;
        if state.digest.is_empty() {
            state.digest = crate::open_checkpoint::quantity_seed()?;
        }
        let commits = query_quantity_commits(engine, state.after, state.through, RECEIPT_PAGE_I64)?;
        let (mut discard_history, mut discard_postings) = (Rows::new(), Rows::new());
        for &commit in &commits {
            let receipt = load_quantity_receipt(reader, commit)?;
            state.digest =
                crate::open_checkpoint::quantity_extend(&state.digest, commit, &receipt.hash)?;
            self.replay
                .step_receipt(&receipt, &mut discard_history, &mut discard_postings)?;
            discard_history.clear();
            discard_postings.clear();
        }
        if commits.len() < RECEIPT_PAGE {
            return if state.digest == state.expected_digest {
                Ok(())
            } else {
                Err(QuantityError::Corrupt.into())
            };
        }
        state.after = *commits.last().ok_or(QuantityError::Corrupt)?;
        self.staged.seed = Some(state);
        Ok(())
    }

    fn stage_append(
        &mut self,
        after: u64,
        through: u64,
        expected_history: Rows,
        expected_postings: Rows,
    ) {
        self.staged.pending_append = Some(AppendCursor {
            after,
            through,
            is_history: true,
            cursor: PageCursor::default(),
            expected_history: Arc::new(expected_history),
            expected_postings: Arc::new(expected_postings),
        });
    }

    fn step_append_page<S: SqlEngine>(&mut self, engine: &S) -> Result<(), CellError> {
        let mut state = self
            .staged
            .pending_append
            .take()
            .ok_or(QuantityError::Corrupt)?;
        if state.is_history {
            match verify_append_page(
                engine,
                true,
                state.after,
                state.through,
                &state.cursor,
                &state.expected_history,
            )? {
                PageStep::More(next) => {
                    state.cursor = next;
                    self.staged.pending_append = Some(state);
                    return Ok(());
                }
                PageStep::Done { read } => {
                    state.is_history = false;
                    state.cursor = PageCursor::default();
                    state.expected_history = Arc::default();
                    if read > 0 {
                        self.staged.pending_append = Some(state);
                        return Ok(());
                    }
                }
            }
        }
        if let PageStep::More(next) = verify_append_page(
            engine,
            false,
            state.after,
            state.through,
            &state.cursor,
            &state.expected_postings,
        )? {
            state.cursor = next;
            self.staged.pending_append = Some(state);
        }
        Ok(())
    }

    fn step_suffix_receipts<S: SqlEngine>(
        &mut self,
        engine: &S,
        reader: &crate::read::StoreReader<'_, S>,
        mut suffix: SuffixTail,
        target_boundary: Option<FormatBoundary>,
    ) -> Result<bool, CellError> {
        let live_db = reader.next_commit_seq()?.saturating_sub(1);
        if live_db < suffix.db_commits {
            return Err(QuantityError::Corrupt.into());
        }
        if live_db > suffix.db_commits {
            suffix.db_commits = live_db;
        }
        if suffix.after >= suffix.db_commits {
            return self.finish_suffix(
                engine,
                suffix.db_commits,
                target_boundary,
                suffix.had_suffix,
            );
        }
        let commits =
            query_quantity_commits(engine, suffix.after, suffix.db_commits, RECEIPT_PAGE_I64)?;
        if commits.is_empty() {
            self.staged.tail = Some(TailState::SuffixReceipts(SuffixTail {
                after: suffix.db_commits,
                ..suffix
            }));
            self.stage_append(suffix.after, suffix.db_commits, Rows::new(), Rows::new());
            self.step_append_page(engine)?;
            return Ok(false);
        }
        let (mut suffix_history, mut suffix_postings) = (Rows::new(), Rows::new());
        for &commit in &commits {
            let receipt = load_quantity_receipt(reader, commit)?;
            self.replay
                .step_receipt(&receipt, &mut suffix_history, &mut suffix_postings)?;
        }
        let last_commit = *commits.last().ok_or(QuantityError::Corrupt)?;
        let next_after = if commits.len() < RECEIPT_PAGE {
            suffix.db_commits
        } else {
            last_commit
        };
        self.staged.tail = Some(TailState::SuffixReceipts(SuffixTail {
            after: next_after,
            db_commits: suffix.db_commits,
            had_suffix: true,
        }));
        self.stage_append(suffix.after, next_after, suffix_history, suffix_postings);
        Ok(false)
    }

    fn finish_suffix<S: SqlEngine>(
        &mut self,
        engine: &S,
        db_commits: u64,
        target_boundary: Option<FormatBoundary>,
        had_suffix: bool,
    ) -> Result<bool, CellError> {
        if had_suffix {
            super::super::format_boundary(engine)?;
        } else {
            super::super::validate_boundary(engine, target_boundary)?;
        }
        check_beyond_tail(engine, db_commits)?;
        if self.replay.replay.is_live_empty() {
            for sql in [
                r#"SELECT 1 FROM "_norn_timer" WHERE "timer_id">='norn.quantity.expiry/' AND "timer_id"<'norn.quantity.expiry0' LIMIT 1"#,
                r#"SELECT 1 FROM "_norn_quantity_ledger" LIMIT 1"#,
                r#"SELECT 1 FROM "_norn_quantity_balance" LIMIT 1"#,
                r#"SELECT 1 FROM "_norn_quantity_reservation" LIMIT 1"#,
            ] {
                check_no_rows(engine, sql, &[])?;
            }
            return Ok(true);
        }
        self.staged.tail = Some(TailState::Live(LiveTail {
            checked_db_commits: db_commits,
            had_suffix,
            stage: LiveStage::Timers,
            cursor: PageCursor::default(),
        }));
        Ok(false)
    }

    fn step_live_stage<S: SqlEngine>(
        &mut self,
        engine: &S,
        reader: &crate::read::StoreReader<'_, S>,
        live: &LiveTail,
    ) -> Result<bool, CellError> {
        let live_db = reader.next_commit_seq()?.saturating_sub(1);
        if live_db < live.checked_db_commits {
            return Err(QuantityError::Corrupt.into());
        }
        if live_db > live.checked_db_commits {
            self.staged.tail = Some(TailState::SuffixReceipts(SuffixTail {
                after: live.checked_db_commits,
                db_commits: live_db,
                had_suffix: live.had_suffix,
            }));
            return Ok(false);
        }
        let expected = self.replay.replay.live_rows(live.stage);
        match verify_live_page(engine, live.stage, &live.cursor, expected)? {
            PageStep::More(next) => {
                self.staged.tail = Some(TailState::Live(LiveTail {
                    cursor: next,
                    ..*live
                }));
                Ok(false)
            }
            PageStep::Done { .. } => {
                if let Some(next_stage) = live.stage.next() {
                    self.staged.tail = Some(TailState::Live(LiveTail {
                        stage: next_stage,
                        cursor: PageCursor::default(),
                        ..*live
                    }));
                    Ok(false)
                } else {
                    let live_after = reader.next_commit_seq()?.saturating_sub(1);
                    if live_after < live.checked_db_commits {
                        return Err(QuantityError::Corrupt.into());
                    }
                    if live_after > live.checked_db_commits {
                        self.staged.tail = Some(TailState::SuffixReceipts(SuffixTail {
                            after: live.checked_db_commits,
                            db_commits: live_after,
                            had_suffix: live.had_suffix,
                        }));
                        return Ok(false);
                    }
                    check_beyond_tail(engine, live.checked_db_commits)?;
                    Ok(true)
                }
            }
        }
    }
}

fn check_nonpositive_append<S: SqlEngine>(engine: &S) -> Result<(), CellError> {
    for sql in [
        r#"SELECT 1 FROM "_norn_quantity_history" WHERE "commit_seq" <= 0 LIMIT 1"#,
        r#"SELECT 1 FROM "_norn_quantity_posting" WHERE "commit_seq" <= 0 LIMIT 1"#,
    ] {
        check_no_rows(engine, sql, &[])?;
    }
    Ok(())
}

fn check_no_rows_budgeted<S: SqlEngine>(
    engine: &S,
    sql: &str,
    params: &[SqlValue],
    budget: &mut crate::scrub::RowBudget,
) -> Result<(), CellError> {
    let rows = engine.query(sql, params)?;
    budget.charge(rows.len());
    if !rows.is_empty() {
        return Err(QuantityError::Corrupt.into());
    }
    Ok(())
}

fn check_append_empty<S: SqlEngine>(
    engine: &S,
    after: u64,
    through: u64,
    budget: &mut crate::scrub::RowBudget,
) -> Result<(), CellError> {
    let params = [
        to_i64(after, "quantity append after")?.into(),
        to_i64(through, "quantity append through")?.into(),
    ];
    for sql in [
        r#"SELECT 1 FROM "_norn_quantity_history" WHERE "commit_seq" > ?1 AND "commit_seq" <= ?2 LIMIT 1"#,
        r#"SELECT 1 FROM "_norn_quantity_posting" WHERE "commit_seq" > ?1 AND "commit_seq" <= ?2 LIMIT 1"#,
    ] {
        check_no_rows_budgeted(engine, sql, &params, budget)?;
    }
    Ok(())
}

fn check_beyond_tail<S: SqlEngine>(engine: &S, db_commits: u64) -> Result<(), CellError> {
    let commits_i64 = to_i64(db_commits, "quantity scrub tail")?;
    for sql in [
        r#"SELECT 1 FROM "_norn_quantity_history" WHERE "commit_seq" > ?1 LIMIT 1"#,
        r#"SELECT 1 FROM "_norn_quantity_posting" WHERE "commit_seq" > ?1 LIMIT 1"#,
    ] {
        check_no_rows(engine, sql, &[commits_i64.into()])?;
    }
    Ok(())
}

fn load_quantity_receipt<S: SqlEngine>(
    reader: &crate::read::StoreReader<'_, S>,
    commit: u64,
) -> Result<Receipt, CellError> {
    reader
        .receipt_at(commit)?
        .filter(|receipt| receipt.body.quantity.is_some())
        .ok_or_else(|| QuantityError::Corrupt.into())
}

fn query_quantity_commits<S: SqlEngine>(
    engine: &S,
    after: u64,
    through: u64,
    limit: i64,
) -> Result<Vec<u64>, CellError> {
    let rows = engine.query(
        QUANTITY_RECEIPT_RANGE_SQL,
        &[
            to_i64(after, "quantity receipt after")?.into(),
            to_i64(through, "quantity receipt through")?.into(),
            limit.into(),
        ],
    )?;
    rows.into_iter()
        .map(|row| crate::read::to_u64(crate::engine::SqlRow(row).get(0)?, "quantity commit"))
        .collect()
}

fn verify_append_page<S: SqlEngine>(
    engine: &S,
    is_history: bool,
    after: u64,
    through: u64,
    cursor: &PageCursor,
    expected: &Rows,
) -> Result<PageStep, CellError> {
    let (sql_first, sql_next, count, indices): (&str, &str, usize, &[usize]) = if is_history {
        (
            r#"SELECT world,ledger,account,unit,layer,posted,held,version,commit_seq FROM "_norn_quantity_history" WHERE "commit_seq">?1 AND "commit_seq"<=?2 ORDER BY "commit_seq","world","ledger","account","unit","layer","version" LIMIT ?3"#,
            r#"SELECT world,ledger,account,unit,layer,posted,held,version,commit_seq FROM "_norn_quantity_history" WHERE "commit_seq">?1 AND "commit_seq"<=?2 AND ("commit_seq","world","ledger","account","unit","layer","version")>(?3,?4,?5,?6,?7,?8,?9) ORDER BY "commit_seq","world","ledger","account","unit","layer","version" LIMIT ?10"#,
            5,
            &[8, 0, 1, 2, 3, 4, 7],
        )
    } else {
        (
            r#"SELECT world,ledger,id,record,reverses,version,commit_seq FROM "_norn_quantity_posting" WHERE "commit_seq">?1 AND "commit_seq"<=?2 ORDER BY "commit_seq","world","ledger","id" LIMIT ?3"#,
            r#"SELECT world,ledger,id,record,reverses,version,commit_seq FROM "_norn_quantity_posting" WHERE "commit_seq">?1 AND "commit_seq"<=?2 AND ("commit_seq","world","ledger","id")>(?3,?4,?5,?6) ORDER BY "commit_seq","world","ledger","id" LIMIT ?7"#,
            3,
            &[6, 0, 1, 2],
        )
    };
    let after_i64 = to_i64(after, "quantity append after")?;
    let through_i64 = to_i64(through, "quantity append through")?;
    let rows = if cursor.last.is_empty() {
        engine.query(
            sql_first,
            &[after_i64.into(), through_i64.into(), ROW_PAGE_I64.into()],
        )?
    } else {
        let mut params = Vec::with_capacity(cursor.last.len().saturating_add(3));
        params.push(after_i64.into());
        params.push(through_i64.into());
        params.extend(cursor.last.iter().cloned());
        params.push(ROW_PAGE_I64.into());
        engine.query(sql_next, &params)?
    };
    match_page_rows(rows, count, is_history, expected, cursor, indices)
}
