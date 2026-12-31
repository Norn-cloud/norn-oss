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

fn channel_matches(data: &RuntimeValue, publication: bool) -> bool {
    match data.get("kind").and_then(RuntimeValue::as_str) {
        Some("published") => publication,
        Some("change" | "evidence" | "proposed") => !publication,
        _ => false,
    }
}

pub(super) fn check_origin(
    origin: CommitOrigin<'_>,
    batch: &CommitBatch,
    input: Option<&super::InstalledDefinitionInput>,
) -> Result<(), CellError> {
    let publication = input.and_then(|input| input.diff.get("guestPublication"));
    let admitted = match origin {
        CommitOrigin::Retained(_) => true,
        CommitOrigin::Current | CommitOrigin::Host { .. } | CommitOrigin::Provisioning(..) => {
            publication.is_none() && !batch.events.iter().any(|event| envelope(event).is_some())
        }
        CommitOrigin::Guest => {
            batch.world == MAIN_WORLD
                && batch.idempotency_key.is_none()
                && match (input, publication, batch.events.as_slice()) {
                    (Some(install), Some(record), []) => {
                        install.readmission.is_none()
                            && record.get("scope").and_then(serde_json::Value::as_str)
                                == Some(batch.scope.as_str())
                            && record
                                .pointer("/data/kind")
                                .and_then(serde_json::Value::as_str)
                                == Some("published")
                    }
                    (None, None, [event]) => {
                        event.get("type").and_then(RuntimeValue::as_str) == Some(EVENT)
                            && event.get("scope").and_then(RuntimeValue::as_str)
                                == Some(batch.scope.as_str())
                            && event
                                .get("data")
                                .is_some_and(|data| channel_matches(data, false))
                    }
                    _ => false,
                }
        }
    };
    if admitted {
        Ok(())
    } else {
        Err(CellError::ComputeRefused("guest.reserved"))
    }
}

#[derive(Clone, Copy)]
pub struct GuestFence<'a> {
    snapshot: &'a GuestSnapshot,
    live: &'a dyn Fn(u64) -> bool,
}

impl GuestSnapshot {
    #[must_use]
    pub fn head(&self) -> &LedgerHead {
        &self.head
    }

    #[must_use]
    pub fn floor_ms(&self) -> u64 {
        self.floor_ms
    }

    #[must_use]
    pub fn definitions(&self) -> Option<&(u64, String)> {
        self.definitions.as_ref()
    }

    #[must_use]
    pub fn fence<'a>(&'a self, live: &'a dyn Fn(u64) -> bool) -> GuestFence<'a> {
        GuestFence {
            snapshot: self,
            live,
        }
    }

    fn check(
        &self,
        reader: &crate::HostReader<'_, impl SqlEngine>,
        scope: &str,
    ) -> Result<(), CellError> {
        if self.scope != scope {
            return Err(CellError::ComputeRefused("guest.stale"));
        }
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
    pub(super) fn check(
        &self,
        reader: &crate::HostReader<'_, impl SqlEngine>,
        scope: &str,
    ) -> Result<(), CellError> {
        self.snapshot.check(reader, scope)
    }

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
    pub(super) snapshot: &'a super::DefinitionSnapshot,
    pub(super) guest: Option<GuestFence<'a>>,
}

impl<'a> DefinitionReview<'a> {
    #[must_use]
    pub const fn snapshot(&self) -> &'a super::DefinitionSnapshot {
        self.snapshot
    }

    #[must_use]
    pub fn with_guest(self, fence: GuestFence<'a>) -> Self {
        Self {
            snapshot: self.snapshot,
            guest: Some(fence),
        }
    }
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
    scope: String,
    head: LedgerHead,
    floor_ms: u64,
    definitions: Option<(u64, String)>,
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
                    let data = record.get("data").ok_or_else(invalid)?;
                    let publication = entry.event.get("type").and_then(RuntimeValue::as_str)
                        == Some("definitions.installed");
                    if !channel_matches(data, publication) {
                        return Err(invalid());
                    }
                    visit(entry.commit_seq, receipt.logical_time, data)?;
                }
            }
            Ok(GuestSnapshot {
                scope: self.scope.clone(),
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
            snapshot.check(&reader, &self.scope)?;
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
        let recheck = |_at_ms| live();
        let fence = snapshot.fence(&recheck);
        let result = self.store.commit_internal(
            &batch,
            None,
            None,
            CommitOrigin::Guest,
            |reader| fence.check(reader, &batch.scope),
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
    use crate::{HostStore, Model, engine::NativeEngine, store::InstalledDefinitionInput};

    #[test]
    fn provisioning_cannot_supply_a_publication_receipt() -> Result<(), CellError> {
        let input = InstalledDefinitionInput {
            canonical_set: "[]".into(),
            registry: vec![],
            receipt_sha256: String::new(),
            admission_receipt: None,
            readmission: None,
            diff: serde_json::json!({"guestPublication":{"scope":"alpha/staging","data":{"kind":"published"}}}),
            installed_at: 1,
            layout: None,
        };
        let result = HostStore::provision_definitions(
            NativeEngine::open_in_memory()?,
            Model::from_definitions(&[], &[])?,
            &input,
            "alpha/staging",
        );
        assert!(matches!(
            result,
            Err(CellError::ComputeRefused("guest.reserved"))
        ));
        Ok(())
    }

    #[test]
    fn guest_events_reserve_their_origin_and_recheck_authority_before_commit()
    -> Result<(), CellError> {
        let store = HostStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
        let mut cell = SqliteCell::<(), (), ()>::new(store, "alpha/staging", |_| ())?;
        let event = norn_ir::runtime_object! {"kind" => "evidence", "allowed" => false,
            "grant" => norn_ir::runtime_object!{"grantId" => "review-1", "generation" => 1_u64, "revision" => 1_u64}
        };
        let start = cell.guest_snapshot(&LedgerHead::genesis(), |_, _, _| Ok(()))?;
        let other = HostStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
        let mut peer = SqliteCell::<(), (), ()>::new(other, "beta/staging", |_| ())?;
        let other_start = peer.guest_snapshot(&LedgerHead::genesis(), |_, _, _| Ok(()))?;
        assert_eq!(other_start.head(), start.head());
        assert_ne!(other_start, start);
        assert!(matches!(
            peer.record_guest_event(&start, 10, &event, || true),
            Err(CellError::ComputeRefused("guest.stale"))
        ));
        assert_eq!(
            peer.guest_snapshot(other_start.head(), |_, _, _| Ok(()))?,
            other_start
        );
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
        let publication = norn_ir::runtime_object! {"kind" => "published"};
        assert!(matches!(
            cell.record_guest_event(&start, 10, &publication, || true),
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
