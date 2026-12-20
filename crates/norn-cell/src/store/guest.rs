use norn_ir::RuntimeValue;
use serde::Serialize;

use super::{CommitBatch, CommitOrigin, CommitOutcome, CommitPoint, GuardedError, MAIN_WORLD};
use crate::{CellError, LedgerHead, SqliteCell, engine::SqlEngine};

pub(crate) const EVENT: &str = "norn.guest/1";

fn envelope(event: &RuntimeValue) -> Option<&RuntimeValue> {
    match event.get("type").and_then(RuntimeValue::as_str)? {
        EVENT => Some(event),
        "definitions.installed" => event.get("diff")?.get("guestPublication"),
        _ => None,
    }
}

pub(super) fn reserved(event: &RuntimeValue) -> bool {
    envelope(event).is_some()
}

#[derive(Clone, Copy)]
pub struct GuestFence<'a> {
    pub snapshot: &'a GuestSnapshot,
    pub live: &'a dyn Fn(u64) -> bool,
}

impl GuestSnapshot {
    pub(super) fn check(
        &self,
        reader: &crate::HostReader<'_, impl SqlEngine>,
    ) -> Result<(), CellError> {
        let snapshot = self;
        let (seq, hash) = reader.ledger_tail()?;
        if reader.head_commit_seq()? != snapshot.head.commits
            || seq != snapshot.head.seq
            || hash != snapshot.head.hash
            || reader.active_definitions_identity()? != snapshot.definitions
            || reader.clock_floor()? != snapshot.floor_ms
        {
            return Err(CellError::ComputeRefused("guest.stale"));
        }
        Ok(())
    }
}

impl GuestFence<'_> {
    pub(super) fn probe(&self, point: CommitPoint, at_ms: u64) -> Result<(), CellError> {
        if matches!(point, CommitPoint::Begun | CommitPoint::ReceiptWritten) && !(self.live)(at_ms)
        {
            return Err(CellError::ComputeRefused("guest.expired"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub struct DefinitionReview<'a> {
    pub snapshot: &'a super::DefinitionSnapshot,
    pub guest: Option<GuestFence<'a>>,
}

impl<'a> From<&'a super::DefinitionSnapshot> for DefinitionReview<'a> {
    fn from(snapshot: &'a super::DefinitionSnapshot) -> Self {
        Self {
            snapshot,
            guest: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestSnapshot {
    pub head: LedgerHead,
    pub floor_ms: u64,
    pub definitions: Option<(u64, String)>,
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn guest_snapshot(
        &self,
        after: &LedgerHead,
        mut visit: impl FnMut(u64, u64, &RuntimeValue) -> Result<(), CellError>,
    ) -> Result<GuestSnapshot, CellError> {
        self.store.check_writable()?;
        if self.store.fork.is_some() {
            return Err(CellError::ForkEvidenceForbidden);
        }
        self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            let head = reader.verify_ledger_from(after)?;
            let mut cursor = after.seq;
            while cursor < head.seq {
                let page = reader.ledger_page(cursor, 128)?;
                let invalid = || CellError::ComputeRefused("guest.history_unavailable");
                cursor = page.last().ok_or_else(invalid)?.seq;
                for entry in page {
                    let Some(record) = envelope(&entry.event) else {
                        continue;
                    };
                    let receipt = reader
                        .receipt_at(entry.commit_seq)?
                        .ok_or_else(invalid)?
                        .body;
                    if entry.world != MAIN_WORLD
                        || receipt.world != MAIN_WORLD
                        || receipt.first_event_seq != entry.seq
                        || receipt.event_count != 1
                        || receipt.ledger_head != entry.hash
                        || receipt.idempotency_key.is_some()
                        || record.get("scope").and_then(RuntimeValue::as_str)
                            != Some(self.scope.as_str())
                    {
                        return Err(invalid());
                    }
                    visit(
                        entry.commit_seq,
                        receipt.logical_time,
                        record.get("data").ok_or_else(invalid)?,
                    )?;
                }
            }
            Ok(GuestSnapshot {
                head,
                floor_ms: reader.clock_floor()?,
                definitions: reader.active_definitions_identity()?,
            })
        })
    }

    pub fn retained_guest_event(
        &self,
        snapshot: &GuestSnapshot,
        commit: u64,
    ) -> Result<RuntimeValue, CellError> {
        self.store.check_writable()?;
        if self.store.fork.is_some() {
            return Err(CellError::ForkEvidenceForbidden);
        }
        self.store.conn.read_snapshot(|| {
            let reader = self.store.read();
            snapshot.check(&reader)?;
            let invalid = || CellError::ComputeRefused("guest.history_unavailable");
            let receipt = reader.receipt_at(commit)?.ok_or_else(invalid)?.body;
            let after = receipt.first_event_seq.checked_sub(1).ok_or_else(invalid)?;
            let entry = reader.ledger_page(after, 1)?.pop().ok_or_else(invalid)?;
            if entry.commit_seq != commit
                || entry.world != MAIN_WORLD
                || receipt.world != MAIN_WORLD
                || receipt.event_count != 1
                || receipt.ledger_head != entry.hash
                || entry.event.get("type").and_then(RuntimeValue::as_str) != Some(EVENT)
                || entry.event.get("scope").and_then(RuntimeValue::as_str)
                    != Some(self.scope.as_str())
            {
                return Err(invalid());
            }
            entry.event.get("data").cloned().ok_or_else(invalid)
        })
    }

    pub fn record_guest_event(
        &mut self,
        snapshot: &GuestSnapshot,
        now_ms: u64,
        data: &impl Serialize,
        live: impl Fn() -> bool,
    ) -> Result<u64, CellError> {
        self.store.check_writable()?;
        if self.store.fork.is_some() {
            return Err(CellError::ForkEvidenceForbidden);
        }
        let event = norn_ir::runtime_object! {
            "type" => EVENT, "scope" => &self.scope,
            "data" => norn_ir::runtime::encode(data).map_err(CellError::Encoding)?
        };
        let batch = CommitBatch {
            scope: self.scope.clone(),
            world: MAIN_WORLD.to_owned(),
            logical_time: now_ms,
            events: vec![event],
            ..CommitBatch::default()
        };
        let fence = GuestFence {
            snapshot,
            live: &|_at_ms| live(),
        };
        let result = self.store.commit_guarded_inner(
            &batch,
            None,
            None,
            CommitOrigin::Guest,
            |reader| snapshot.check(reader),
            &mut |point| fence.probe(point, now_ms),
        );
        match result {
            Ok(((), CommitOutcome::Committed(receipt))) => {
                self.advance_to(norn_kernel::LogicalTime::from_millis(now_ms));
                Ok(receipt.body.commit_seq)
            }
            Ok(((), CommitOutcome::Replayed(_))) => Err(CellError::ComputeRefused("guest.stale")),
            Err(GuardedError::Guard(error) | GuardedError::Store(error)) => Err(error),
        }
    }
}

#[cfg(all(test, feature = "native"))]
mod tests {
    use std::cell::Cell;

    use super::{CellError, CommitBatch, EVENT, LedgerHead, MAIN_WORLD, SqliteCell};
    use crate::{HostStore, Model};

    #[test]
    fn guest_events_reserve_their_origin_and_recheck_authority_before_commit()
    -> Result<(), CellError> {
        let store = HostStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
        let mut cell = SqliteCell::<(), (), ()>::new(store, "alpha/staging", |_| ())?;
        let event = norn_ir::runtime_object! {"kind" => "review"};
        let start = cell.guest_snapshot(&LedgerHead::genesis(), |_, _, _| Ok(()))?;
        let ordinary = CommitBatch {
            scope: cell.scope.clone(),
            world: MAIN_WORLD.to_owned(),
            events: vec![norn_ir::runtime_object! {"type" => EVENT, "data" => event}],
            ..CommitBatch::default()
        };
        assert!(matches!(
            cell.store
                .commit_probed_unchecked(&ordinary, &mut |_| Ok(())),
            Err(CellError::ComputeRefused("guest.reserved"))
        ));
        let first = Cell::new(true);
        assert!(matches!(
            cell.record_guest_event(&start, 10, &event, || first.replace(false)),
            Err(CellError::ComputeRefused("guest.expired"))
        ));
        assert_eq!(cell.guest_snapshot(&start.head, |_, _, _| Ok(()))?, start);
        assert_eq!(cell.record_guest_event(&start, 11, &event, || true)?, 1);
        assert!(matches!(
            cell.record_guest_event(&start, 12, &event, || true),
            Err(CellError::ComputeRefused("guest.stale"))
        ));
        let mut events = Vec::new();
        let latest = cell.guest_snapshot(&start.head, |seq, time, data| {
            events.push((seq, time, data.clone()));
            Ok(())
        })?;
        assert_eq!(events, vec![(1, 11, event)]);
        assert_eq!(latest.head.commits, 1);
        assert_eq!(latest.floor_ms, 11);
        Ok(())
    }
}
