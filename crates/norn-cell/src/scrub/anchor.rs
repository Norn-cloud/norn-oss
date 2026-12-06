//! Resumable anchor-verification stage for `Phase::History`: verifies the
//! checkpoint's ledger anchor, optional durable fact event, export pin, and
//! retained definition pin under the shared `RowBudget`.

use std::sync::Arc;

use super::RowBudget;
use super::durable_event::DurableEventCursor;
use super::history::LEDGER_ENTRY_MAX_ROWS;
use super::support::DefInstallCursor;
use crate::codec::hash_json;
use crate::engine::SqlEngine;
use crate::history::IndexedReceipt;
use crate::open_checkpoint::verify::DefinitionWalk;
use crate::open_checkpoint::{self, OpenCheckpoint};
use crate::payload_storage::ExportDecodeCursor;
use crate::read::StoreReader;
use crate::store::InstalledDefinitionSet;
use crate::system::GENESIS_HASH;
use crate::{CellError, CellStore, LedgerHead};

#[derive(Clone)]
#[cfg_attr(test, derive(Debug))]
pub(super) enum AnchorState {
    Ledger {
        receipt: Option<Arc<IndexedReceipt>>,
        durable: Option<DurableEventCursor>,
    },
    ExportPin {
        receipt: Option<Arc<IndexedReceipt>>,
        cursor: Option<ExportDecodeCursor>,
    },
    DefPinInit {
        receipt: Option<Arc<IndexedReceipt>>,
    },
    DefPinRunning {
        install: Option<DefInstallCursor>,
    },
    Done,
}

impl Default for AnchorState {
    fn default() -> Self {
        Self::Ledger {
            receipt: None,
            durable: None,
        }
    }
}

pub(super) struct AnchorContext<'a> {
    pub(super) versions: &'a [InstalledDefinitionSet],
    pub(super) ledger: &'a LedgerHead,
    pub(super) time_floor: &'a mut u64,
    pub(super) walk: &'a mut DefinitionWalk,
}

pub(super) fn advance_anchor<E: SqlEngine>(
    anchor: &mut AnchorState,
    ctx: &mut AnchorContext<'_>,
    store: &CellStore<E>,
    reader: &StoreReader<'_, E>,
    start: Option<&OpenCheckpoint>,
    target_commits: u64,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    if !step_anchor_ledger_and_receipt(anchor, ctx, reader, budget)? {
        return Ok(false);
    }
    if let Some(start_cp) = start {
        if !step_anchor_export_pin(anchor, &store.conn, start_cp, budget)? {
            return Ok(false);
        }
        if !step_anchor_definitions(anchor, ctx, store, reader, start_cp, budget)? {
            return Ok(false);
        }
    } else if target_commits == 0 && !matches!(anchor, AnchorState::Done) {
        if budget.exhausted() {
            return Ok(false);
        }
        let stray = reader.receipts_page_from(0, 1)?;
        budget.charge(stray.len());
        if let Some(receipt) = stray.first() {
            return Err(CellError::LedgerCorrupt {
                seq: receipt.body.commit_seq,
                reason: "unexpected receipt in empty history".to_owned(),
            });
        }
        *anchor = AnchorState::Done;
    }
    Ok(true)
}

fn step_anchor_ledger_and_receipt<E: SqlEngine>(
    anchor: &mut AnchorState,
    ctx: &mut AnchorContext<'_>,
    reader: &StoreReader<'_, E>,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    let AnchorState::Ledger { receipt, durable } = anchor else {
        return Ok(true);
    };
    if let Some(cursor) = durable.as_mut() {
        if !cursor.step(reader, ctx.versions, budget)? {
            return Ok(false);
        }
        *anchor = AnchorState::ExportPin {
            receipt: receipt.take(),
            cursor: None,
        };
        return Ok(true);
    }
    let base = ctx.ledger.seq;
    let anchor_corrupt = || CellError::LedgerCorrupt {
        seq: base,
        reason: "the verified checkpoint no longer anchors the ledger".to_owned(),
    };
    if ctx.ledger.commits > 0 && receipt.is_none() {
        if budget.exhausted() {
            return Ok(false);
        }
        let rows = reader.receipts_after(ctx.ledger.commits.saturating_sub(1), 1)?;
        budget.charge(rows.len());
        let found = rows.into_iter().next().ok_or_else(anchor_corrupt)?;
        if found.body.commit_seq != ctx.ledger.commits
            || found.body.ledger_head != ctx.ledger.hash
            || found
                .body
                .first_event_seq
                .checked_add(found.body.event_count)
                != base.checked_add(1)
            || hash_json(&found.body)? != found.hash
        {
            return Err(anchor_corrupt());
        }
        *ctx.time_floor = found.body.logical_time;
        *receipt = Some(Arc::new(IndexedReceipt::for_scrub(Arc::new(found))));
    } else if ctx.ledger.commits == 0 && base != 0 {
        return Err(anchor_corrupt());
    }
    if base == 0 {
        if ctx.ledger.hash != GENESIS_HASH {
            return Err(anchor_corrupt());
        }
        *anchor = AnchorState::ExportPin {
            receipt: receipt.take(),
            cursor: None,
        };
        return Ok(true);
    }
    if budget.remaining() < LEDGER_ENTRY_MAX_ROWS {
        return Ok(false);
    }
    let expected_pin = receipt
        .as_ref()
        .and_then(|indexed| indexed.receipt().body.fork_pin.as_ref());
    let entries = reader.scrub_ledger_page(base, 1, expected_pin, budget)?;
    let entry = entries
        .into_iter()
        .next()
        .filter(|entry| entry.seq == base && entry.hash == ctx.ledger.hash)
        .ok_or_else(anchor_corrupt)?;
    if crate::history::durable_event_is_proven(&entry.event)
        && let Some(indexed) = receipt.as_ref()
        && let Some(mut cursor) =
            DurableEventCursor::new(&entry.world, entry.commit_seq, indexed, &entry.event)?
        && !cursor.step(reader, ctx.versions, budget)?
    {
        *durable = Some(cursor);
        return Ok(false);
    }
    *anchor = AnchorState::ExportPin {
        receipt: receipt.take(),
        cursor: None,
    };
    Ok(true)
}

fn step_anchor_export_pin(
    anchor: &mut AnchorState,
    engine: &impl SqlEngine,
    start_cp: &OpenCheckpoint,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    let AnchorState::ExportPin { receipt, cursor } = anchor else {
        return Ok(true);
    };
    if cursor.is_none() {
        if budget.remaining() < 2 {
            return Ok(false);
        }
        let last = crate::cell_identity::last_record_through(engine, start_cp.head.commits)?;
        budget.charge(usize::from(last.is_some()));
        if last != start_cp.export {
            return Err(open_checkpoint::corrupt(
                start_cp.head.commits,
                "the last export record it covers is not the one it pinned",
            ));
        }
        let Some(pin) = &start_cp.export else {
            *anchor = AnchorState::DefPinInit {
                receipt: receipt.take(),
            };
            return Ok(true);
        };
        *cursor = Some(
            ExportDecodeCursor::open(engine, pin.seq, budget)?.ok_or_else(|| {
                CellError::LedgerCorrupt {
                    seq: pin.seq,
                    reason: "retained journal record disappeared during admission".to_owned(),
                }
            })?,
        );
    }
    let Some(export_cursor) = cursor.as_mut() else {
        return Err(CellError::OutOfRange("anchor export cursor"));
    };
    let Some(record) = export_cursor.step(engine, budget)? else {
        return Ok(false);
    };
    if budget.remaining() < 2 {
        *cursor = Some(ExportDecodeCursor::ready(record));
        return Ok(false);
    }
    let current = crate::cell_identity::read(engine)?;
    budget.charge(2);
    crate::cell_identity::check_export_record_identity(&record, current.as_ref())?;
    *anchor = AnchorState::DefPinInit {
        receipt: receipt.take(),
    };
    Ok(true)
}

fn step_anchor_definitions<E: SqlEngine>(
    anchor: &mut AnchorState,
    ctx: &mut AnchorContext<'_>,
    store: &CellStore<E>,
    reader: &StoreReader<'_, E>,
    start_cp: &OpenCheckpoint,
    budget: &mut RowBudget,
) -> Result<bool, CellError> {
    let commits = start_cp.head.commits;
    if let AnchorState::DefPinInit { receipt } = anchor {
        if open_checkpoint::definitions_digest(ctx.versions, commits)? != start_cp.definitions {
            return Err(open_checkpoint::corrupt(
                commits,
                "the retained definition versions it covers changed",
            ));
        }
        let mut walk = DefinitionWalk::default();
        for version in ctx
            .versions
            .iter()
            .take_while(|version| version.commit_seq <= commits)
        {
            if version.version != walk.next_version
                || version.commit_seq <= walk.previous_install_seq
            {
                return Err(CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason: "definition history version or receipt order is inconsistent"
                        .to_owned(),
                });
            }
            walk.installed(version)?;
        }
        if commits > 0
            && receipt.as_ref().is_none_or(|indexed| {
                indexed.receipt().body.definitions_version != walk.active_version
            })
        {
            return Err(CellError::LedgerCorrupt {
                seq: commits,
                reason: "the open checkpoint's receipt names a definitions version not in force"
                    .to_owned(),
            });
        }
        let install = if let Some(index) = walk.version_index.checked_sub(1) {
            if budget.exhausted() {
                return Ok(false);
            }
            let version = ctx
                .versions
                .get(index)
                .ok_or(CellError::OutOfRange("definition history index"))?;
            let found = reader
                .receipt_at(version.commit_seq)?
                .filter(|found| found.body.definitions_version == version.version)
                .ok_or_else(|| CellError::LedgerCorrupt {
                    seq: version.commit_seq,
                    reason: "the active definitions have no installing receipt".to_owned(),
                })?;
            budget.charge(1);
            Some(DefInstallCursor::new(
                index,
                Arc::new(IndexedReceipt::for_scrub(Arc::new(found))),
            ))
        } else {
            None
        };
        *ctx.walk = walk;
        *anchor = AnchorState::DefPinRunning { install };
    }
    if let AnchorState::DefPinRunning { install } = anchor {
        if let Some(cursor) = install.as_mut()
            && !cursor.step(store, reader, ctx.versions, budget)?
        {
            return Ok(false);
        }
        *anchor = AnchorState::Done;
    }
    Ok(true)
}
