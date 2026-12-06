//! Resumable, row-budget-bounded Phase 2 (`Phase::History`) stepper.
//! Every wake enforces a shared `WAKE_ROW_BUDGET` across retained definitions,
//! receipts, ledger events (including packed payloads and durable fact proofs),
//! fact snapshots, export journal records (including packed blobs), and quantity
//! chunk probes so total SQL rows per wake strictly stay `<= 512`.

use std::collections::VecDeque;
use std::sync::Arc;

use norn_ir::RuntimeValue as Value;

use super::anchor::{AnchorContext, AnchorState, advance_anchor};
use super::durable_event::DurableEventCursor;
use super::support::DefInstallCursor;
use super::{RowBudget, VerifiedPins, defect};
use crate::cell_identity::CellId;
use crate::engine::SqlEngine;
use crate::history::IndexedReceipt;
use crate::open_checkpoint::verify::DefinitionWalk;
use crate::open_checkpoint::{self, OpenCheckpoint};
use crate::payload_storage::ExportDecodeCursor;
use crate::quantity::FormatBoundary;
use crate::read::{LedgerEntry, StoreReader};
use crate::store::InstalledDefinitionSet;
use crate::{CellError, CellStore, LedgerHead, Receipt};

/// Shared per-wake row budget for `Phase::History` and `Seed` definition folding,
/// leaving generous headroom below the 512-row total per-wake bound.
pub(super) const WAKE_ROW_BUDGET: usize = 256;

/// Worst-case SQL rows read by one `scrub_ledger_page` entry (1 ledger row +
/// 1 payload ref + 1 scope check + 1 payload blob).
pub(super) const LEDGER_ENTRY_MAX_ROWS: usize = 4;
const RECEIPT_PAGE_CAP: usize = 16;

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum ActiveCommitStage {
    Events {
        next_event_seq: u64,
        end_event_seq: u64,
        pending_events: VecDeque<Arc<LedgerEntry>>,
        durable: Option<DurableEventCursor>,
    },
    Written {
        written_index: usize,
    },
    Definition {
        install: Option<DefInstallCursor>,
    },
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct ActiveCommit {
    receipt: Arc<IndexedReceipt>,
    last_event_seq: u64,
    prev_hash: String,
    boundary: Option<FormatBoundary>,
    stage: ActiveCommitStage,
}

#[derive(Clone, Default)]
#[cfg_attr(test, derive(Debug))]
enum CachedCellId {
    #[default]
    Unloaded,
    Loaded(Option<CellId>),
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct ExportScanState {
    checked_through: u64,
    current_id: CachedCellId,
    active_seq: Option<u64>,
    cursor: Option<ExportDecodeCursor>,
}

/// Resumable history-scrub cursor carried across `Phase::History` wakes.
#[cfg_attr(test, derive(Debug))]
pub(super) struct HistoryCursor {
    versions: Vec<InstalledDefinitionSet>,
    progress: HistoryProgress,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
enum HistoryInit {
    LoadVersions { after: u64 },
    VerifyAnchor(AnchorState),
    Ready,
}

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
struct HistoryProgress {
    init: HistoryInit,
    ledger: LedgerHead,
    boundary: Option<FormatBoundary>,
    time_floor: u64,
    walk: DefinitionWalk,
    buffered: VecDeque<Arc<Receipt>>,
    active: Option<ActiveCommit>,
    export_scan: ExportScanState,
}

pub(super) struct HistoryWake<'a> {
    versions: &'a mut Vec<InstalledDefinitionSet>,
    live_progress: &'a mut HistoryProgress,
    staged: HistoryProgress,
    version_count: usize,
}

impl Drop for HistoryWake<'_> {
    fn drop(&mut self) {
        self.versions.truncate(self.version_count);
    }
}

pub(super) enum HistoryStep {
    Continue,
    Done(VerifiedPins),
}

impl HistoryCursor {
    pub(super) fn new(start: Option<&OpenCheckpoint>) -> Self {
        let ledger = start.map_or_else(LedgerHead::genesis, |cp| cp.head.clone());
        let checked_through = ledger.commits;
        Self {
            versions: Vec::new(),
            progress: HistoryProgress {
                init: HistoryInit::LoadVersions { after: 0 },
                ledger,
                boundary: start.and_then(|cp| cp.boundary),
                time_floor: 0,
                walk: DefinitionWalk::default(),
                buffered: VecDeque::new(),
                active: None,
                export_scan: ExportScanState {
                    checked_through,
                    current_id: CachedCellId::Unloaded,
                    active_seq: None,
                    cursor: None,
                },
            },
        }
    }

    pub(super) const fn ledger(&self) -> &LedgerHead {
        &self.progress.ledger
    }

    /// Commits whose receipts a committed wake buffered for later wakes.
    #[cfg(test)]
    pub(super) fn buffered_commits(&self) -> Vec<u64> {
        let buffered = self.progress.buffered.iter();
        buffered.map(|receipt| receipt.body.commit_seq).collect()
    }

    pub(super) fn wake(&mut self) -> HistoryWake<'_> {
        let Self { versions, progress } = self;
        HistoryWake {
            version_count: versions.len(),
            versions,
            staged: progress.clone(),
            live_progress: progress,
        }
    }
}

impl HistoryWake<'_> {
    pub(super) fn commit(mut self) {
        self.version_count = self.versions.len();
        std::mem::swap(self.live_progress, &mut self.staged);
    }

    /// Advance `Phase::History` by at most `WAKE_ROW_BUDGET` rows across all
    /// sub-reads, saving resume cursors whenever the wake budget is exhausted.
    pub(super) fn step<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        reader: &StoreReader<'_, E>,
        start: Option<&OpenCheckpoint>,
        target: &LedgerHead,
        target_boundary: Option<FormatBoundary>,
        quantity_scrub: &mut crate::quantity::QuantityWake<'_>,
    ) -> Result<HistoryStep, CellError> {
        let mut budget = RowBudget::new(WAKE_ROW_BUDGET);
        if matches!(self.staged.init, HistoryInit::LoadVersions { .. })
            && !self.step_load_versions(reader, &mut budget)?
        {
            return Ok(HistoryStep::Continue);
        }
        if matches!(self.staged.init, HistoryInit::VerifyAnchor(_))
            && !self.step_verify_anchor(store, reader, start, target.commits, &mut budget)?
        {
            return Ok(HistoryStep::Continue);
        }
        let completed_after = self.staged.ledger.commits;
        let mut completed_receipts = Vec::new();
        self.step_commits(
            store,
            reader,
            target.commits,
            &mut budget,
            &mut completed_receipts,
        )?;
        if !completed_receipts.is_empty() {
            quantity_scrub.verify_chunk(
                &store.conn,
                &completed_receipts,
                completed_after,
                self.staged.ledger.commits,
                &mut budget,
            )?;
        }
        self.step_export_records(&store.conn, &mut budget)?;
        if self.staged.ledger.commits == target.commits
            && self.staged.active.is_none()
            && self.staged.export_scan.checked_through == target.commits
            && self.staged.export_scan.active_seq.is_none()
            && budget.remaining() >= 2
        {
            return self
                .finish(store, target, target_boundary)
                .map(HistoryStep::Done);
        }
        Ok(HistoryStep::Continue)
    }

    fn step_load_versions<E: SqlEngine>(
        &mut self,
        reader: &StoreReader<'_, E>,
        budget: &mut RowBudget,
    ) -> Result<bool, CellError> {
        let HistoryInit::LoadVersions { after } = &mut self.staged.init else {
            return Ok(true);
        };
        if budget.remaining() < 7 {
            return Ok(false);
        }
        let cap = budget.remaining().saturating_sub(3) / 4;
        let page = reader.installed_definition_versions_after(*after, cap.max(1), budget)?;
        let read = page.len();
        if let Some(last) = page.last() {
            *after = last.version;
        }
        self.versions.extend(page);
        if read < cap.max(1) {
            self.staged.init = HistoryInit::VerifyAnchor(AnchorState::default());
            return Ok(true);
        }
        Ok(false)
    }

    fn step_verify_anchor<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        reader: &StoreReader<'_, E>,
        start: Option<&OpenCheckpoint>,
        target_commits: u64,
        budget: &mut RowBudget,
    ) -> Result<bool, CellError> {
        let mut anchor = match std::mem::replace(&mut self.staged.init, HistoryInit::Ready) {
            HistoryInit::VerifyAnchor(anchor) => anchor,
            other @ (HistoryInit::LoadVersions { .. } | HistoryInit::Ready) => {
                self.staged.init = other;
                return Ok(true);
            }
        };
        let mut ctx = AnchorContext {
            versions: self.versions,
            ledger: &self.staged.ledger,
            time_floor: &mut self.staged.time_floor,
            walk: &mut self.staged.walk,
        };
        let done = advance_anchor(
            &mut anchor,
            &mut ctx,
            store,
            reader,
            start,
            target_commits,
            budget,
        );
        match done {
            Ok(true) => Ok(true),
            Ok(false) => {
                self.staged.init = HistoryInit::VerifyAnchor(anchor);
                Ok(false)
            }
            Err(err) => {
                self.staged.init = HistoryInit::VerifyAnchor(anchor);
                Err(err)
            }
        }
    }

    fn step_commits<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        reader: &StoreReader<'_, E>,
        target_commits: u64,
        budget: &mut RowBudget,
        completed: &mut Vec<Arc<IndexedReceipt>>,
    ) -> Result<(), CellError> {
        while !budget.exhausted()
            && (self.staged.active.is_some() || self.staged.ledger.commits < target_commits)
        {
            if self.staged.active.is_none() {
                if budget.remaining() < LEDGER_ENTRY_MAX_ROWS {
                    break;
                }
                let receipt = self.next_receipt(reader, target_commits, budget)?;
                crate::fork_evidence::verify_receipt_fork_binding(store.fork_pin(), &receipt.body)?;
                self.staged.active = Some(self.begin_commit(receipt)?);
            }
            let mut active = self.staged.active.take().ok_or_else(|| {
                defect(
                    self.staged.ledger.commits,
                    "missing active history scrub commit",
                )
            })?;
            if !step_commit_events(
                reader,
                self.versions,
                &mut active,
                self.staged.ledger.seq == 0,
                budget,
            )? {
                self.staged.active = Some(active);
                break;
            }
            if !step_commit_written(reader, &mut active, budget)? {
                self.staged.active = Some(active);
                break;
            }
            if !self.step_commit_definition(store, reader, &mut active, budget)? {
                self.staged.active = Some(active);
                break;
            }
            self.staged.ledger = LedgerHead {
                seq: active.last_event_seq,
                hash: active.prev_hash,
                commits: active.receipt.receipt().body.commit_seq,
            };
            self.staged.boundary = active.boundary;
            self.staged.time_floor = active.receipt.receipt().body.logical_time;
            let has_quantity = active.receipt.receipt().body.quantity.is_some();
            completed.push(active.receipt);
            if has_quantity && completed.len() >= 32 {
                break;
            }
        }
        Ok(())
    }

    fn next_receipt<E: SqlEngine>(
        &mut self,
        reader: &StoreReader<'_, E>,
        target_commits: u64,
        budget: &mut RowBudget,
    ) -> Result<Arc<Receipt>, CellError> {
        if let Some(receipt) = self.staged.buffered.pop_front() {
            return Ok(receipt);
        }
        let left = target_commits.saturating_sub(self.staged.ledger.commits);
        let limit = usize::try_from(left)
            .unwrap_or(usize::MAX)
            .min((budget.remaining() / 8).clamp(1, RECEIPT_PAGE_CAP));
        let page = reader.receipts_page_from(self.staged.ledger.commits, limit)?;
        budget.charge(page.len());
        if page.is_empty() {
            return Err(defect(
                self.staged.ledger.commits,
                "the ledger ends before the head the open verified",
            ));
        }
        self.staged.buffered.extend(page.into_iter().map(Arc::new));
        self.staged.buffered.pop_front().ok_or_else(|| {
            defect(
                self.staged.ledger.commits,
                "the ledger ends before the head the open verified",
            )
        })
    }

    fn begin_commit(&self, receipt: Arc<Receipt>) -> Result<ActiveCommit, CellError> {
        let body = &receipt.body;
        let expected_commit = next_seq(self.staged.ledger.commits, "commit_seq")?;
        let commit_seq = body.commit_seq;
        let corrupt = |reason: &str| CellError::LedgerCorrupt {
            seq: commit_seq,
            reason: reason.to_owned(),
        };
        if commit_seq != expected_commit {
            return Err(corrupt("commit sequence gap"));
        }
        if body.logical_time < self.staged.time_floor {
            return Err(corrupt("receipt logical time goes back"));
        }
        validate_quantity_receipt_header(&receipt)?;
        let expected_first = next_seq(self.staged.ledger.seq, "seq")?;
        if body.first_event_seq != expected_first {
            return Err(corrupt("receipt span does not continue the ledger"));
        }
        let end_event_seq = body
            .first_event_seq
            .checked_add(body.event_count)
            .ok_or_else(|| corrupt("event span out of range"))?;
        Ok(ActiveCommit {
            last_event_seq: self.staged.ledger.seq,
            prev_hash: self.staged.ledger.hash.clone(),
            boundary: self.staged.boundary,
            stage: ActiveCommitStage::Events {
                next_event_seq: body.first_event_seq,
                end_event_seq,
                pending_events: VecDeque::new(),
                durable: None,
            },
            receipt: Arc::new(IndexedReceipt::for_scrub(receipt)),
        })
    }

    fn step_commit_definition<E: SqlEngine>(
        &mut self,
        store: &CellStore<E>,
        reader: &StoreReader<'_, E>,
        active: &mut ActiveCommit,
        budget: &mut RowBudget,
    ) -> Result<bool, CellError> {
        let ActiveCommitStage::Definition { install } = &mut active.stage else {
            return Ok(true);
        };
        if install.is_none() {
            if let Some(version) = self.versions.get(self.staged.walk.version_index)
                && version.commit_seq == active.receipt.receipt().body.commit_seq
            {
                if version.version != self.staged.walk.next_version
                    || version.commit_seq <= self.staged.walk.previous_install_seq
                    || active.receipt.receipt().body.definitions_version != version.version
                {
                    return Err(CellError::LedgerCorrupt {
                        seq: active.receipt.receipt().body.commit_seq,
                        reason: "definition history version or receipt order is inconsistent"
                            .to_owned(),
                    });
                }
                *install = Some(DefInstallCursor::new(
                    self.staged.walk.version_index,
                    Arc::clone(&active.receipt),
                ));
            } else if active.receipt.receipt().body.definitions_version
                != self.staged.walk.active_version
            {
                return Err(CellError::LedgerCorrupt {
                    seq: active.receipt.receipt().body.commit_seq,
                    reason: "receipt names a definitions version not in force".to_owned(),
                });
            } else {
                return Ok(true);
            }
        }
        if let Some(cursor) = install.as_mut() {
            if !cursor.step(store, reader, self.versions, budget)? {
                return Ok(false);
            }
            let version = self
                .versions
                .get(self.staged.walk.version_index)
                .ok_or(CellError::OutOfRange("definition history index"))?;
            self.staged.walk.installed(version)?;
            *install = None;
        }
        Ok(true)
    }

    fn step_export_records(
        &mut self,
        engine: &impl SqlEngine,
        budget: &mut RowBudget,
    ) -> Result<(), CellError> {
        let through = self.staged.ledger.commits;
        while self.staged.export_scan.active_seq.is_some()
            || self.staged.export_scan.checked_through < through
        {
            if self.staged.export_scan.active_seq.is_none() {
                if budget.exhausted() {
                    return Ok(());
                }
                let Some(seq) = crate::cell_identity::next_record_seq_between(
                    engine,
                    self.staged.export_scan.checked_through,
                    through,
                    budget,
                )?
                else {
                    self.staged.export_scan.checked_through = through;
                    return Ok(());
                };
                self.staged.export_scan.active_seq = Some(seq);
            }
            if matches!(self.staged.export_scan.current_id, CachedCellId::Unloaded) {
                if budget.remaining() < 2 {
                    return Ok(());
                }
                self.staged.export_scan.current_id =
                    CachedCellId::Loaded(crate::cell_identity::read(engine)?);
                budget.charge(2);
            }
            let Some(seq) = self.staged.export_scan.active_seq else {
                return Ok(());
            };
            if self.staged.export_scan.cursor.is_none() {
                if budget.exhausted() {
                    return Ok(());
                }
                self.staged.export_scan.cursor = Some(
                    ExportDecodeCursor::open(engine, seq, budget)?.ok_or_else(|| {
                        CellError::LedgerCorrupt {
                            seq,
                            reason: "retained journal record disappeared during admission"
                                .to_owned(),
                        }
                    })?,
                );
            }
            let Some(cursor) = self.staged.export_scan.cursor.as_mut() else {
                return Ok(());
            };
            let Some(record) = cursor.step(engine, budget)? else {
                return Ok(());
            };
            let current = match &self.staged.export_scan.current_id {
                CachedCellId::Loaded(id) => id.as_ref(),
                CachedCellId::Unloaded => None,
            };
            crate::cell_identity::check_export_record_identity(&record, current)?;
            self.staged.export_scan.cursor = None;
            self.staged.export_scan.active_seq = None;
            self.staged.export_scan.checked_through = seq;
        }
        Ok(())
    }

    fn finish<E: SqlEngine>(
        &self,
        store: &CellStore<E>,
        target: &LedgerHead,
        target_boundary: Option<FormatBoundary>,
    ) -> Result<VerifiedPins, CellError> {
        let through = target.commits;
        if &self.staged.ledger != target || self.staged.boundary != target_boundary {
            return Err(defect(
                through,
                "the verified history does not end at the head the open verified",
            ));
        }
        let mut installed_count = 0_u64;
        let mut max_version = 0_u64;
        for version in self.versions.as_slice() {
            if version.commit_seq <= through {
                installed_count = installed_count.saturating_add(1);
                max_version = max_version.max(version.version);
            }
        }
        if usize::try_from(installed_count).ok() != Some(self.staged.walk.version_index) {
            return Err(defect(
                through,
                "the definition history and the receipts disagree",
            ));
        }
        Ok(VerifiedPins {
            export: crate::cell_identity::last_record_through(&store.conn, through)?,
            definitions: open_checkpoint::definitions_digest(self.versions, through)?,
            definitions_max_version: max_version,
        })
    }
}

fn next_seq(value: u64, what: &'static str) -> Result<u64, CellError> {
    value.checked_add(1).ok_or(CellError::OutOfRange(what))
}

fn validate_quantity_receipt_header(receipt: &Receipt) -> Result<(), CellError> {
    let body = &receipt.body;
    if body.quantity.is_some() != body.quantity_result.is_some()
        || (body.quantity_intent.is_some() && body.quantity.is_none())
        || body.quantity.as_ref().is_some_and(|requests| {
            requests.is_empty()
                || requests.len() > 100
                || body
                    .quantity_result
                    .as_ref()
                    .is_none_or(|results| results.len() != requests.len())
        })
    {
        return Err(CellError::LedgerCorrupt {
            seq: body.commit_seq,
            reason: "quantity receipt provenance is incomplete".to_owned(),
        });
    }
    if let Some(requests) = body.quantity.as_ref()
        && body.event_count
            < u64::try_from(requests.len())
                .map_err(|_range| norn_kernel::quantity::QuantityError::Corrupt)?
    {
        return Err(norn_kernel::quantity::QuantityError::Corrupt.into());
    }
    Ok(())
}

fn step_commit_events<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    versions: &[InstalledDefinitionSet],
    active: &mut ActiveCommit,
    from_genesis: bool,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    let ActiveCommitStage::Events {
        next_event_seq,
        end_event_seq,
        pending_events,
        durable,
    } = &mut active.stage
    else {
        return Ok(true);
    };
    let commit_seq = active.receipt.receipt().body.commit_seq;
    let corrupt = |reason: &str| CellError::LedgerCorrupt {
        seq: commit_seq,
        reason: reason.to_owned(),
    };
    loop {
        if let Some(cursor) = durable.as_mut() {
            if !cursor.step(reader, versions, budget)? {
                return Ok(false);
            }
            *durable = None;
        }
        if let Some(entry) = pending_events.pop_front() {
            verify_event_entry(
                &active.receipt,
                &active.prev_hash,
                &mut active.boundary,
                *next_event_seq,
                *end_event_seq,
                &entry,
            )?;
            active.prev_hash.clone_from(&entry.hash);
            active.last_event_seq = entry.seq;
            *next_event_seq = next_seq(entry.seq, "seq")?;
            if crate::history::durable_event_is_proven(&entry.event) {
                *durable = DurableEventCursor::new(
                    &entry.world,
                    entry.commit_seq,
                    &active.receipt,
                    &entry.event,
                )?;
            }
            continue;
        }
        if *next_event_seq >= *end_event_seq {
            break;
        }
        let cap = budget.remaining() / LEDGER_ENTRY_MAX_ROWS;
        if cap == 0 {
            return Ok(false);
        }
        let want = usize::try_from(end_event_seq.saturating_sub(*next_event_seq))
            .unwrap_or(usize::MAX)
            .min(cap);
        let from = if from_genesis && active.last_event_seq == 0 {
            0
        } else {
            *next_event_seq
        };
        let entries = reader.scrub_ledger_page(
            from,
            want,
            active.receipt.receipt().body.fork_pin.as_ref(),
            budget,
        )?;
        if entries.len() < want {
            return Err(corrupt("receipt names events past the ledger head"));
        }
        pending_events.extend(entries.into_iter().map(Arc::new));
    }
    if active.receipt.receipt().body.ledger_head != active.prev_hash {
        return Err(corrupt("receipt head does not match the ledger"));
    }
    active.stage = ActiveCommitStage::Written { written_index: 0 };
    Ok(true)
}

fn verify_event_entry(
    receipt: &IndexedReceipt,
    prev_hash: &str,
    boundary: &mut Option<FormatBoundary>,
    next_event_seq: u64,
    end_event_seq: u64,
    entry: &LedgerEntry,
) -> Result<(), CellError> {
    let event_corrupt = |reason: &str| CellError::LedgerCorrupt {
        seq: entry.seq,
        reason: reason.to_owned(),
    };
    if entry.seq != next_event_seq {
        return Err(event_corrupt("sequence gap"));
    }
    if entry.prev_hash != prev_hash {
        return Err(event_corrupt("previous hash does not chain"));
    }
    let body = &receipt.receipt().body;
    if entry.commit_seq != body.commit_seq
        || entry.world != body.world
        || entry.fork_pin != body.fork_pin
    {
        return Err(CellError::LedgerCorrupt {
            seq: body.commit_seq,
            reason: "an event does not belong to its receipt".to_owned(),
        });
    }
    if let Some(requests) = body.quantity.as_ref() {
        if let Some(marker) = crate::quantity::boundary_marker(entry, body)?
            && boundary.replace(marker).is_some()
        {
            return Err(norn_kernel::quantity::QuantityError::Corrupt.into());
        }
        let start = end_event_seq
            .checked_sub(
                u64::try_from(requests.len())
                    .map_err(|_range| norn_kernel::quantity::QuantityError::Corrupt)?,
            )
            .ok_or(norn_kernel::quantity::QuantityError::Corrupt)?;
        if entry.seq >= start {
            let request = requests
                .get(
                    usize::try_from(entry.seq.saturating_sub(start))
                        .map_err(|_range| norn_kernel::quantity::QuantityError::Corrupt)?,
                )
                .ok_or(norn_kernel::quantity::QuantityError::Corrupt)?;
            if boundary.is_none_or(|b| body.first_event_seq < b.seq)
                || entry.event != crate::quantity::transition_event(request)?
            {
                return Err(norn_kernel::quantity::QuantityError::Corrupt.into());
            }
        } else if entry.event.get("type").and_then(Value::as_str) == Some("quantity.transition") {
            return Err(norn_kernel::quantity::QuantityError::Corrupt.into());
        }
    }
    Ok(())
}

fn step_commit_written<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
    active: &mut ActiveCommit,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    let ActiveCommitStage::Written { written_index } = &mut active.stage else {
        return Ok(true);
    };
    let body = &active.receipt.receipt().body;
    while *written_index < body.written.len() {
        if budget.exhausted() {
            return Ok(false);
        }
        let row = body
            .written
            .get(*written_index)
            .ok_or_else(|| defect(body.commit_seq, "written snapshot index out of bounds"))?;
        reader.verify_written_snapshot(&body.world, body.commit_seq, row)?;
        budget.charge(1);
        *written_index = written_index.saturating_add(1);
    }
    active.stage = ActiveCommitStage::Definition { install: None };
    Ok(true)
}
