use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use norn_ir::Keyed as _;
use norn_ir::RuntimeValue as Value;
use serde::{Deserialize, Serialize};

use crate::codec::{DecodeContext, ValueOwner, decode_stored_value, hash_json};
use crate::commit_log::{Entry, MOST_TEXT_BYTES};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::export_journal::{ConsumedInput, JournalObservation, JournalTimer};
use crate::read::{HostReader, LedgerEntry, ObjectRecord, to_i64, to_u64};
use crate::record_proof::vouch;
use crate::saved_versions::{self, Hashed, SavedVersion, SavedWrites};
use crate::system::RUN;
use crate::{HostStore, Receipt};

#[cfg(test)]
std::thread_local! {
    static PROVEN_SNAPSHOT_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
#[cfg(test)]
pub(crate) fn reset_proven_snapshot_count() {
    PROVEN_SNAPSHOT_COUNT.with(|c| c.set(0));
}
#[cfg(test)]
pub(crate) fn proven_snapshot_count() -> usize {
    PROVEN_SNAPSHOT_COUNT.with(std::cell::Cell::get)
}

macro_rules! history_types {
    ($($item:item)*) => {$($item)*};
}

history_types! {
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct FactSnapshot<T = String, L = Vec<String>, V = BTreeMap<String, Value>> {
        pub world: T, pub root_type: T, pub object_type: T, pub lineage: L,
        pub model_hash: T, pub key: T, pub scope: T, pub version: u64,
        pub values: Option<V>,
    }
    #[derive(Debug, Clone, PartialEq, Serialize)]
    #[serde(rename_all = "camelCase")]
    pub struct FactVersionEvidence { snapshot: FactSnapshot, snapshot_sha256: String, receipt: Receipt }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct KnowledgeCutoff { pub recorded_at: norn_kernel::LogicalTime, pub frontier: u64 }
    #[derive(Debug)]
    pub enum HistoricalEvidence { Found(Box<FactVersionEvidence>), Missing, Exhausted }
    #[derive(Debug, Default)]
    pub(crate) struct VerifiedReceipts {
        revision: Option<(u64, u64)>,
        tick: u64,
        bytes: usize,
        receipts: BTreeMap<u64, (Proven, usize, u64)>,
    }
    #[derive(Debug, Clone)]
    struct Proven { receipt: Arc<Receipt>, writes: Option<Arc<SavedWrites>> }
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn current_snapshot_hash(
        &self,
        world: &str,
        record: &ObjectRecord,
    ) -> Result<String, CellError> {
        self.snapshot_hash_under(world, record, self.model.model_hash(), &record.values)
    }

    pub(crate) fn snapshot_hash_under<V: Serialize>(
        &self,
        world: &str,
        record: &ObjectRecord,
        model_hash: &str,
        values: V,
    ) -> Result<String, CellError> {
        let snapshot = FactSnapshot {
            world,
            root_type: self.root_type(&record.object_type)?,
            object_type: record.object_type.as_str(),
            lineage: self.model.chain(&record.object_type)?,
            model_hash,
            key: record.id.as_str(),
            scope: record.scope.as_str(),
            version: record.version,
            values: Some(values),
        };
        hash_json(&snapshot)
    }

    pub(crate) fn current_record_matches(
        &self,
        world: &str,
        record: &ObjectRecord,
        commitment: &str,
    ) -> Result<bool, CellError> {
        if self.proven_record_matches(world, record, commitment)? {
            return Ok(true);
        }
        if self.current_snapshot_hash(world, record)? == commitment {
            return Ok(true);
        }
        let root = self.root_type(&record.object_type)?;
        let place = (world, root, record.id.as_str());
        let (header, receipt) =
            match self.receipted_header(place, &record.object_type, record.version) {
                Ok(proven) => proven,
                Err(CellError::HistoricalValueUnproven(_)) => return Ok(false),
                Err(error) => return Err(error),
            };
        if header.model_hash == self.model.model_hash()
            || header.object_type != record.object_type
            || header.scope != record.scope
            || header.hash != commitment
        {
            return Ok(false);
        }
        if header.lineage != self.model.chain(&record.object_type)? {
            return Ok(false);
        }
        let Some(prior) = &header.fields else {
            return Ok(false);
        };
        let snapshot = FactSnapshot {
            world: world.to_owned(),
            root_type: root.to_owned(),
            object_type: header.object_type,
            lineage: header.lineage,
            model_hash: header.model_hash,
            key: record.id.clone(),
            scope: header.scope,
            version: record.version,
            values: Some(
                prior
                    .iter()
                    .filter_map(|name| record.values.get_key_value(name))
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .keyed(),
            ),
        };
        if hash_json(&snapshot)? != commitment {
            return Ok(false);
        }
        let columns = self.model.columns(&record.object_type)?;
        if columns.len() != record.values.len() {
            return Ok(false);
        }
        let context = DecodeContext {
            model: self.model,
            owner: ValueOwner::Object {
                object_type: &record.object_type,
            },
        };
        let mut added = BTreeMap::new();
        for source in &columns {
            let name = source.column.property.as_str();
            if prior.iter().any(|kept| kept == name) {
                continue;
            }
            let table = &source.table.table;
            let Some(default) =
                crate::migration::installed_column_default(self.conn, table, source.column)?
            else {
                return Ok(false);
            };
            let expected = match decode_stored_value(context, table, source.column, &default) {
                Ok(value) => value,
                Err(CellError::CorruptValue { .. }) => return Ok(false),
                Err(error) => return Err(error),
            };
            if record.values.get(name) != Some(&expected) {
                return Ok(false);
            }
            added.insert(name.to_owned(), expected);
        }
        let vouched = receipt.and_then(|receipt| vouch(&snapshot, commitment, &receipt));
        let columns = columns.len();
        self.remember_record(commitment, vouched, snapshot, added, columns);
        Ok(true)
    }
}

impl FactVersionEvidence {
    #[must_use]
    pub const fn snapshot(&self) -> &FactSnapshot {
        &self.snapshot
    }
    #[must_use]
    pub fn snapshot_sha256(&self) -> &str {
        &self.snapshot_sha256
    }
    #[must_use]
    pub const fn receipt(&self) -> &Receipt {
        &self.receipt
    }
}

const VERIFIED_RECEIPTS: usize = 1_024;
const VERIFIED_RECEIPTS_MAX_BYTES: usize = 8 * 1024 * 1024;
const WRITES_TO_TEXT: usize = 4;

fn estimate_receipt_bytes(receipt: &Receipt) -> usize {
    let body = &receipt.body;
    let written_bytes = body
        .written
        .iter()
        .map(|w| {
            w.object_type
                .len()
                .saturating_add(w.key.len())
                .saturating_add(96)
        })
        .fold(0_usize, usize::saturating_add);
    let linked_bytes = body.linked.len().saturating_mul(128);
    let effect_bytes = body
        .enqueued
        .len()
        .saturating_add(body.scheduled.len())
        .saturating_mul(64);
    let qty_bytes = body
        .quantity
        .as_ref()
        .map_or(0, |q| q.len().saturating_mul(512));
    256_usize
        .saturating_add(body.world.len())
        .saturating_add(body.idempotency_key.as_ref().map_or(0, String::len))
        .saturating_add(written_bytes)
        .saturating_add(linked_bytes)
        .saturating_add(effect_bytes)
        .saturating_add(qty_bytes)
}

struct KeptReceipts<'a> {
    cache: &'a RefCell<VerifiedReceipts>,
    revision: (u64, u64),
    in_transaction: bool,
}

impl Proven {
    fn of(entry: Entry) -> (Self, usize) {
        let journal = Some(entry.journal()).filter(|text| text.len() <= MOST_TEXT_BYTES);
        let writes_bytes = journal.map_or(0, |text| text.len().saturating_mul(WRITES_TO_TEXT));
        let bytes = estimate_receipt_bytes(&entry.receipt).saturating_add(writes_bytes);
        let proven = Self {
            writes: journal
                .and_then(|text| SavedWrites::of(text).ok())
                .map(Arc::new),
            receipt: Arc::new(entry.receipt),
        };
        (proven, bytes)
    }
}

impl KeptReceipts<'_> {
    fn still_holds(&self, conn: &impl SqlEngine) -> bool {
        self.in_transaction
            || conn
                .read_cache_revision()
                .is_ok_and(|now| now == Some(self.revision))
    }

    fn get(&self, commit: u64) -> Option<Proven> {
        let mut held = self.cache.borrow_mut();
        if held.revision != Some(self.revision) {
            return None;
        }
        let tick = held.tick.wrapping_add(1);
        let (hit, _, last_used) = held.receipts.get_mut(&commit)?;
        *last_used = tick;
        let found = hit.clone();
        held.tick = tick;
        Some(found)
    }

    fn keep(&self, commit: u64, proven: Proven, bytes: usize) {
        let mut held = self.cache.borrow_mut();
        if held.revision != Some(self.revision) {
            *held = VerifiedReceipts {
                revision: Some(self.revision),
                ..VerifiedReceipts::default()
            };
        }
        if bytes > VERIFIED_RECEIPTS_MAX_BYTES {
            return;
        }
        while held.receipts.len() >= VERIFIED_RECEIPTS
            || held.bytes.saturating_add(bytes) > VERIFIED_RECEIPTS_MAX_BYTES
        {
            let oldest = held
                .receipts
                .iter()
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(&commit, _)| commit);
            let Some((_, evicted, _)) = oldest.and_then(|oldest| held.receipts.remove(&oldest))
            else {
                break;
            };
            held.bytes = held.bytes.saturating_sub(evicted);
        }
        held.tick = held.tick.wrapping_add(1);
        let tick = held.tick;
        if let Some((_, replaced, _)) = held.receipts.insert(commit, (proven, bytes, tick)) {
            held.bytes = held.bytes.saturating_sub(replaced);
        }
        held.bytes = held.bytes.saturating_add(bytes);
    }
}

fn unproven(msg: &str) -> CellError {
    CellError::HistoricalValueUnproven(msg.to_owned())
}
pub(crate) fn unproven_snapshot() -> CellError {
    unproven("historical value commitment is missing or invalid")
}
fn unproven_event() -> CellError {
    unproven("event payload has no unique committed value proof")
}
fn unwrap_observed(value: &Value) -> Result<&Value, CellError> {
    if value.get("op").and_then(Value::as_str) == Some("observed_fact") {
        value.get("event").ok_or_else(unproven_event)
    } else {
        Ok(value)
    }
}

type ProvenSnapshot = (FactSnapshot, Option<Arc<Receipt>>);
pub type ProvenObject = (Option<ObjectRecord>, Option<Arc<Receipt>>);

struct SnapshotQuery<'a> {
    world: &'a str,
    root: &'a str,
    object_type: &'a str,
    key: &'a str,
    version: u64,
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn known_root_type(&self, object_type: &str) -> Result<Option<&str>, CellError> {
        self.check_live()?;
        match self.root_type(object_type) {
            Ok(root) => Ok(Some(root)),
            Err(CellError::UnknownObjectType(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub(crate) fn verified_receipt_at(
        &self,
        commit: u64,
    ) -> Result<Option<Arc<Receipt>>, CellError> {
        Ok(self.proven_at(commit)?.map(|proven| proven.receipt))
    }

    pub(crate) fn writes_of(&self, commit: u64) -> Result<Arc<SavedWrites>, CellError> {
        let kept = match self.verified_receipts {
            crate::read::ScopedCache::None => None,
            crate::read::ScopedCache::InTransaction(_) | crate::read::ScopedCache::Shared(_) => {
                self.proven_at(commit)?.and_then(|proven| proven.writes)
            }
        };
        kept.map_or_else(|| SavedWrites::at(self.conn, commit), Ok)
    }

    fn kept_receipts(&self) -> Result<Option<KeptReceipts<'_>>, CellError> {
        Ok(match self.verified_receipts {
            crate::read::ScopedCache::None => None,
            crate::read::ScopedCache::InTransaction(cache) => Some(KeptReceipts {
                cache,
                revision: (0, 0),
                in_transaction: true,
            }),
            crate::read::ScopedCache::Shared(cache) => {
                self.conn
                    .read_cache_revision()?
                    .map(|revision| KeptReceipts {
                        cache,
                        revision,
                        in_transaction: false,
                    })
            }
        })
    }

    fn proven_at(&self, commit: u64) -> Result<Option<Proven>, CellError> {
        let kept = self.kept_receipts()?;
        if let Some(found) = kept.as_ref().and_then(|kept| kept.get(commit)) {
            return Ok(Some(found));
        }
        let Some(entry) = self.entry_at(commit)? else {
            return Ok(None);
        };
        let (proven, bytes) = Proven::of(entry);
        if let Some(kept) = kept.filter(|kept| kept.still_holds(self.conn)) {
            kept.keep(commit, proven.clone(), bytes);
        }
        Ok(Some(proven))
    }

    pub(crate) fn page_after(
        &self,
        wanted: usize,
        (after, most): (u64, u32),
        read: impl FnOnce(u64, u32) -> Result<Vec<Entry>, CellError>,
    ) -> Result<Vec<Arc<Receipt>>, CellError> {
        let kept = if wanted <= VERIFIED_RECEIPTS {
            self.kept_receipts()?
        } else {
            None
        };
        let found: Vec<Arc<Receipt>> = (after.saturating_add(1)..)
            .take(usize::try_from(most).unwrap_or(0))
            .map_while(|commit| Some(kept.as_ref()?.get(commit)?.receipt))
            .collect();
        if !found.is_empty() {
            return Ok(found);
        }
        let page = read(after, most)?;
        let kept = kept.filter(|kept| kept.still_holds(self.conn));
        Ok(page
            .into_iter()
            .map(|entry| {
                let commit = entry.commit_seq;
                let (proven, bytes) = Proven::of(entry);
                let receipt = Arc::clone(&proven.receipt);
                if let Some(kept) = &kept {
                    kept.keep(commit, proven, bytes);
                }
                receipt
            })
            .collect())
    }

    fn verify_snapshot(
        &self,
        query: &SnapshotQuery<'_>,
        commit_seq: i64,
        snapshot: Hashed,
        hash: &str,
    ) -> Result<ProvenSnapshot, CellError> {
        let commit = to_u64(commit_seq, "fact commit")?;
        if snapshot.world != query.world
            || snapshot.root_type != query.root
            || crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage)
                != Some(query.root)
            || !snapshot.lineage.iter().any(|n| n == query.object_type)
            || snapshot.key != query.key
            || snapshot.version != query.version
            || snapshot.hash() != hash
        {
            return Err(unproven_snapshot());
        }
        let receipt = self.receipt_listing(
            commit,
            (&snapshot.world, &snapshot.root_type, query.key),
            (&snapshot.object_type, &snapshot.key, snapshot.version),
            hash,
        )?;
        let Some(receipt) = receipt else {
            return Ok((snapshot.into_snapshot(), None));
        };
        #[cfg(test)]
        PROVEN_SNAPSHOT_COUNT.with(|c| c.set(c.get().saturating_add(1)));
        Ok((snapshot.into_snapshot(), Some(receipt)))
    }

    fn receipt_listing(
        &self,
        commit: u64,
        (world, root, asked): (&str, &str, &str),
        (object_type, key, version): (&str, &str, u64),
        hash: &str,
    ) -> Result<Option<Arc<Receipt>>, CellError> {
        if let Some(pending) = self.pending_digests.and_then(|(seq, digests)| {
            (seq == commit)
                .then(|| digests.get(&(root.to_owned(), asked.to_owned(), version)))
                .flatten()
                .map(|pending| pending.hash.as_str())
        }) {
            return if pending == hash {
                Ok(None)
            } else {
                Err(unproven_snapshot())
            };
        }
        let receipt = self
            .verified_receipt_at(commit)?
            .ok_or_else(unproven_snapshot)?;
        if receipt.body.world != world
            || !receipt.body.written.iter().any(|row| {
                row.object_type == object_type
                    && row.key == key
                    && row.version == version
                    && row.snapshot_sha256.as_deref() == Some(hash)
            })
        {
            return Err(unproven_snapshot());
        }
        Ok(Some(receipt))
    }

    fn receipted_header(
        &self,
        (world, root, key): (&str, &str, &str),
        object_type: &str,
        version: u64,
    ) -> Result<(saved_versions::Header, Option<Arc<Receipt>>), CellError> {
        let header = self
            .saved_header((world, root, key), version)?
            .filter(|header| header.lineage.iter().any(|name| name == object_type))
            .ok_or_else(unproven_snapshot)?;
        if header.object_type != object_type {
            let (_, receipt) = self.proven_snapshot_for_root(&SnapshotQuery {
                world,
                root,
                object_type,
                key,
                version,
            })?;
            return Ok((header, receipt));
        }
        let receipt = self.receipt_listing(
            to_u64(header.commit_seq, "fact commit")?,
            (world, root, key),
            (&header.object_type, key, version),
            &header.hash,
        )?;
        Ok((header, receipt))
    }

    pub(crate) fn live_record_is_receipted(
        &self,
        world: &str,
        record: &ObjectRecord,
    ) -> Result<bool, CellError> {
        let place = (
            world,
            self.root_type(&record.object_type)?,
            record.id.as_str(),
        );
        let header = match self.receipted_header(place, &record.object_type, record.version) {
            Ok((header, _)) => header,
            Err(CellError::HistoricalValueUnproven(_)) => return Ok(false),
            Err(error) => return Err(error),
        };
        let saved = header.fields.iter().flatten();
        let live = saved
            .filter_map(|name| record.values.get_key_value(name))
            .keyed();
        Ok(self.snapshot_hash_under(world, record, &header.model_hash, live)? == header.hash)
    }

    pub(crate) fn ever_held_values(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
    ) -> Result<bool, CellError> {
        let root = self.root_type(object_type)?;
        let first = self.saved_header((world, root, key), 1)?;
        Ok(first.is_none_or(|header| header.fields.is_some()))
    }

    pub(crate) fn was_deleted_last(
        &self,
        world: &str,
        root: &str,
        key: &str,
    ) -> Result<bool, CellError> {
        let query = SnapshotQuery {
            world,
            root,
            object_type: root,
            key,
            version: self.version(world, root, key)?,
        };
        let (commit, snapshot, hash) = self
            .load_snapshot_row(&query)?
            .ok_or_else(unproven_snapshot)?;
        let key = &norn_ir::canonical::nfc(key);
        let receipted = SnapshotQuery { key, ..query };
        let (snapshot, _) = self.verify_snapshot(&receipted, commit, snapshot, &hash)?;
        Ok(snapshot.values.is_none())
    }

    fn load_snapshot_row(
        &self,
        query: &SnapshotQuery<'_>,
    ) -> Result<Option<(i64, Hashed, String)>, CellError> {
        let Some(saved) = self.conn.query_optional(
            &saved_versions::at_version(),
            params![
                query.world,
                query.root,
                query.key,
                to_i64(query.version, "fact version")?
            ],
            |row| self.saved_version(row),
        )?
        else {
            return Ok(None);
        };
        let SavedVersion {
            commit_seq,
            snapshot,
            hash,
            ..
        } = saved;
        if crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage)
            != Some(query.root)
        {
            return Err(unproven_snapshot());
        }
        Ok(Some((commit_seq, snapshot, hash)))
    }

    fn proven_snapshot_for_root(
        &self,
        query: &SnapshotQuery<'_>,
    ) -> Result<ProvenSnapshot, CellError> {
        let (commit_seq, snapshot, hash) = self
            .load_snapshot_row(query)?
            .ok_or_else(unproven_snapshot)?;
        self.verify_snapshot(query, commit_seq, snapshot, &hash)
    }

    fn proven_snapshot_for_root_if_lineage(
        &self,
        query: &SnapshotQuery<'_>,
    ) -> Result<Option<ProvenSnapshot>, CellError> {
        let (commit_seq, snapshot, hash) = self
            .load_snapshot_row(query)?
            .ok_or_else(unproven_snapshot)?;
        let asked = snapshot.lineage.iter().any(|n| n == query.object_type);
        let object_type = &snapshot.object_type.clone();
        let own = SnapshotQuery {
            object_type,
            ..*query
        };
        let proven = self.verify_snapshot(&own, commit_seq, snapshot, &hash)?;
        Ok(asked.then_some(proven))
    }

    fn listed_commit(
        &self,
        (world, root, key): (&str, &str, &str),
        version: u64,
        budget: &mut crate::reactive::DecodeBudget,
    ) -> Result<Option<u64>, CellError> {
        let asked = to_i64(version, "fact version")?;
        let (commit, bytes) = self
            .conn
            .query_optional(
                &saved_versions::charge_at_version(),
                params![world, root, key, asked],
                |row| {
                    crate::history_selection::decode_high_water(Some(asked), row.get(2)?)
                        .ok_or_else(unproven_snapshot)?;
                    Ok((
                        to_u64(row.get(0)?, "fact commit")?,
                        to_u64(row.get(1)?, "snapshot bytes")?,
                    ))
                },
            )?
            .ok_or_else(unproven_snapshot)?;
        let head = crate::commit_log::head_at(self.conn, commit)?.ok_or_else(unproven_snapshot)?;
        if !budget.charge_rows(2)
            || !budget.charge(bytes)
            || !budget.charge(u64::from(head.charge).saturating_add(64))
        {
            return Ok(None);
        }
        let header = self
            .saved_header((world, root, key), version)?
            .ok_or_else(unproven_snapshot)?;
        let commit = to_u64(header.commit_seq, "fact commit")?;
        let _receipt = self.receipt_listing(
            commit,
            (world, root, key),
            (&header.object_type, key, version),
            &header.hash,
        )?;
        Ok(Some(commit))
    }

    fn proven_snapshot(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<ProvenSnapshot, CellError> {
        if let Some(root) = self.known_root_type(object_type)? {
            return self.proven_snapshot_for_root(&SnapshotQuery {
                world,
                root,
                object_type,
                key,
                version,
            });
        }
        let rows = self.conn.query(
            &saved_versions::at_version_in_any_root(),
            params![world, key, to_i64(version, "fact version")?],
        )?;
        let mut found = None;
        for raw in rows {
            let SavedVersion {
                root: row_root,
                commit_seq,
                snapshot,
                hash,
                ..
            } = self.saved_version(&SqlRow(raw))?;
            if crate::history_selection::storage_root(&snapshot.object_type, &snapshot.lineage)
                != Some(row_root.as_str())
            {
                return Err(unproven_snapshot());
            }
            if !snapshot.lineage.iter().any(|n| n == object_type) {
                continue;
            }
            let verified = self.verify_snapshot(
                &SnapshotQuery {
                    world,
                    root: &row_root,
                    object_type,
                    key,
                    version,
                },
                commit_seq,
                snapshot,
                &hash,
            )?;
            if found.replace(verified).is_some() {
                return Err(unproven_snapshot());
            }
        }
        found.ok_or_else(unproven_snapshot)
    }

    pub fn receipt_for_fact_version(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<Receipt, CellError> {
        let receipt = match self.known_root_type(object_type)? {
            Some(root) => {
                self.receipted_header((world, root, key), object_type, version)?
                    .1
            }
            None => self.proven_snapshot(world, object_type, key, version)?.1,
        };
        receipt
            .map(|receipt| (*receipt).clone())
            .ok_or_else(unproven_snapshot)
    }

    pub fn object_at_version(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<Option<ObjectRecord>, CellError> {
        self.object_and_receipt_at_version(world, object_type, key, version)
            .map(|(record, _receipt)| record)
    }

    pub fn object_and_receipt_at_version(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<ProvenObject, CellError> {
        let (snapshot, receipt) = self.proven_snapshot(world, object_type, key, version)?;
        let record = snapshot.values.map(|values| ObjectRecord {
            object_type: snapshot.object_type,
            id: snapshot.key,
            scope: snapshot.scope,
            version: snapshot.version,
            values,
        });
        Ok((record, receipt))
    }

    fn fact_evidence_query(
        world: &str,
        known_root: Option<&str>,
        key: &str,
        frontier: i64,
    ) -> (String, Vec<SqlValue>) {
        match known_root {
            Some(root) => (
                saved_versions::charged_through(),
                vec![
                    SqlValue::from(world),
                    SqlValue::from(root),
                    SqlValue::from(key),
                    SqlValue::from(frontier),
                ],
            ),
            None => (
                saved_versions::charged_through_in_any_root(),
                vec![
                    SqlValue::from(world),
                    SqlValue::from(key),
                    SqlValue::from(frontier),
                ],
            ),
        }
    }

    pub fn fact_evidence_known_at_with_budget(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        cutoff: KnowledgeCutoff,
        budget: &mut crate::reactive::DecodeBudget,
    ) -> Result<HistoricalEvidence, CellError> {
        self.check_history("as-of reads")?;
        if cutoff.frontier == 0 {
            return Ok(HistoricalEvidence::Missing);
        }
        let known_root = self.known_root_type(object_type)?;
        let frontier = to_i64(cutoff.frontier, "knowledge frontier")?;
        let (sql, args) = Self::fact_evidence_query(world, known_root, key, frontier);
        let rows = self.conn.query(&sql, &args)?;
        if known_root.is_none() {
            saved_versions::no_name_is_lost(self.conn, world, key)?;
        }
        let mut later =
            crate::reactive::DecodeBudget::new(&crate::reactive::ReactiveLimits::from_profile(
                &norn_ir::ResourceLimitProfile::norn_limits_v1(),
            ));
        let mut lowest = BTreeMap::new();
        for raw in rows {
            let r = SqlRow(raw);
            let row_root: String = r.get(0)?;
            let mut begins_later = |version| {
                Ok::<_, CellError>(
                    self.listed_commit((world, &row_root, key), version, &mut later)?
                        .map(|commit| commit > cutoff.frontier),
                )
            };
            let Some(version) = r.get::<Option<i64>>(1)? else {
                match begins_later(1)? {
                    Some(true) => continue,
                    Some(false) => return Err(unproven_snapshot()),
                    None => return Ok(HistoricalEvidence::Exhausted),
                }
            };
            let (version, commit, bytes) = (
                to_u64(version, "fact version")?,
                to_u64(r.get(2)?, "fact commit")?,
                to_u64(r.get(3)?, "snapshot bytes")?,
            );
            if !budget.charge_rows(1) || !budget.charge(bytes) {
                return Ok(HistoricalEvidence::Exhausted);
            }
            let next = version.saturating_add(1);
            let none_between = match lowest.insert(row_root.clone(), version) {
                Some(above) => Some(above == next),
                None if to_u64(r.get(4)?, "fact version")? == version => Some(true),
                None => begins_later(next)?,
            };
            match none_between {
                Some(true) => {}
                Some(false) => return Err(unproven_snapshot()),
                None => return Ok(HistoricalEvidence::Exhausted),
            }
            let head =
                crate::commit_log::head_at(self.conn, commit)?.ok_or_else(unproven_snapshot)?;
            if !budget.charge_rows(1) || !budget.charge(u64::from(head.charge).saturating_add(64)) {
                return Ok(HistoricalEvidence::Exhausted);
            }
            let (snapshot, receipt) = if let Some(root) = known_root {
                self.proven_snapshot_for_root(&SnapshotQuery {
                    world,
                    root,
                    object_type,
                    key,
                    version,
                })?
            } else {
                let Some(found) = self.proven_snapshot_for_root_if_lineage(&SnapshotQuery {
                    world,
                    root: &row_root,
                    object_type,
                    key,
                    version,
                })?
                else {
                    continue;
                };
                found
            };
            let receipt = receipt.ok_or_else(unproven_snapshot)?;
            if snapshot.lineage.iter().any(|n| n == object_type)
                && crate::history_selection::select_known_version(
                    cutoff.recorded_at.as_millis(),
                    None,
                    version,
                    receipt.body.logical_time,
                ) == Some(version)
            {
                let snapshot_sha256 = hash_json(&snapshot)?;
                return Ok(HistoricalEvidence::Found(Box::new(FactVersionEvidence {
                    snapshot,
                    snapshot_sha256,
                    receipt: (*receipt).clone(),
                })));
            }
        }
        if lowest.values().any(|version| *version != 1) {
            return Err(unproven_snapshot());
        }
        if known_root.is_some() {
            saved_versions::no_name_is_lost(self.conn, world, key)?;
        }
        Ok(HistoricalEvidence::Missing)
    }

    pub(crate) fn retained_fact_scope(
        &self,
        world: &str,
        object_type: &str,
        key: &str,
        version: u64,
    ) -> Result<String, CellError> {
        Ok(self
            .proven_snapshot(world, self.root_type(object_type)?, key, version)?
            .0
            .scope)
    }

    fn event_emissions(
        &self,
        world: &str,
        commit_seq: u64,
        key: &norn_kernel::FactKey,
    ) -> Result<Vec<FactSnapshot>, CellError> {
        let known_root = self.known_root_type(key.object_type.as_str())?;
        let commit_sql = to_i64(commit_seq, "commit seq")?;
        let (sql, args) = match known_root {
            Some(root) => (
                saved_versions::of_commit(),
                vec![
                    SqlValue::from(world),
                    SqlValue::from(commit_sql),
                    SqlValue::from(root),
                    SqlValue::from(key.key.as_str()),
                ],
            ),
            None => (
                saved_versions::of_commit_in_any_root(),
                vec![
                    SqlValue::from(world),
                    SqlValue::from(key.key.as_str()),
                    SqlValue::from(commit_sql),
                ],
            ),
        };
        let rows = self.conn.query(&sql, &args)?;
        if rows.len() > 4096 {
            return Err(unproven_event());
        }
        let mut out = Vec::new();
        for raw in rows {
            let SavedVersion {
                root: row_root,
                commit_seq: row_commit,
                snapshot,
                hash,
                version,
            } = self.saved_version(&SqlRow(raw))?;
            if known_root.is_none()
                && !snapshot
                    .lineage
                    .iter()
                    .any(|n| n == key.object_type.as_str())
            {
                continue;
            }
            let (verified, _) = self.verify_snapshot(
                &SnapshotQuery {
                    world,
                    root: known_root.unwrap_or(&row_root),
                    object_type: key.object_type.as_str(),
                    key: &key.key,
                    version,
                },
                row_commit,
                snapshot,
                &hash,
            )?;
            out.push(verified);
        }
        Ok(out)
    }

    fn created_values_proven(
        &self,
        snapshot: &FactSnapshot,
        supplied: &BTreeMap<String, Value>,
    ) -> bool {
        let Some(stored) = &snapshot.values else {
            return false;
        };
        if stored == supplied {
            return true;
        }
        let Ok((eff, _)) = self.model().type_catalog().normalized_object_values(
            &norn_ir::ObjectTypeName(snapshot.object_type.clone()),
            supplied,
        ) else {
            return false;
        };
        stored.len() == eff.len()
            && eff.iter().all(|(p, v)| {
                stored.get(p).is_some_and(|actual| {
                    actual == v
                        || v.as_str().is_some_and(|st| {
                            self.model()
                                .lifecycle(&snapshot.object_type, p)
                                .is_ok_and(|d| d.is_some_and(|d| d.initial.iter().any(|i| i == st)))
                        })
                })
            })
    }

    #[allow(
        clippy::too_many_lines,
        reason = "validates all fact event payload variants"
    )]
    fn verify_event_values(
        &self,
        world: &str,
        commit_seq: u64,
        value: &Value,
    ) -> Result<(), CellError> {
        let event = unwrap_observed(value)?;
        if !matches!(
            event.get("op").and_then(Value::as_str),
            Some("created" | "set" | "modified")
        ) {
            return Ok(());
        }
        if [value, event]
            .into_iter()
            .any(|v| v.get("world").is_some_and(|v| v.as_str() != Some(world)))
        {
            return Err(unproven_event());
        }
        let mut canonical = event.clone();
        if let Some(obj) = canonical.as_object_mut() {
            obj.remove("causality");
            obj.remove("world");
        }
        match norn_ir::runtime::decode::<norn_kernel::FactEvent>(&canonical)
            .map_err(|_err| unproven_event())?
        {
            norn_kernel::FactEvent::Modified {
                key,
                before_version,
                after_version,
                before,
                after,
                changed_properties,
            } => {
                let changed: Vec<_> = before
                    .keys()
                    .chain(after.keys())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .filter(|p| before.get(*p) != after.get(*p))
                    .map(|p| norn_ir::PropertyId(p.clone()))
                    .collect();
                if changed_properties != changed
                    || before_version.checked_next() != Some(after_version)
                {
                    return Err(unproven_event());
                }
                let (after_snap, _) = self.proven_snapshot(
                    world,
                    key.object_type.as_str(),
                    &key.key,
                    after_version.0,
                )?;
                if after_snap
                    .values
                    .as_ref()
                    .map_or(!after.is_empty(), |s| s != &after)
                {
                    return Err(unproven_event());
                }
                if before_version.0 == 0 {
                    if !before.is_empty() {
                        return Err(unproven_event());
                    }
                } else if self
                    .proven_snapshot(world, key.object_type.as_str(), &key.key, before_version.0)?
                    .0
                    .values
                    .as_ref()
                    != Some(&before)
                {
                    return Err(unproven_event());
                }
                if !self
                    .event_emissions(world, commit_seq, &key)?
                    .iter()
                    .any(|s| s.version == after_version.0)
                {
                    return Err(unproven_event());
                }
            }
            norn_kernel::FactEvent::Created { key, values } => {
                let mut found = None;
                for snap in self.event_emissions(world, commit_seq, &key)? {
                    if self.created_values_proven(&snap, &values) && found.replace(snap).is_some() {
                        return Err(unproven_event());
                    }
                }
                let snap = found.ok_or_else(unproven_event)?;
                if snap.version > 1 {
                    let (prior, _) = self.proven_snapshot_for_root(&SnapshotQuery {
                        world: &snap.world,
                        root: &snap.root_type,
                        object_type: &snap.root_type,
                        key: &snap.key,
                        version: snap.version.saturating_sub(1),
                    })?;
                    if prior.values.is_some() || prior.scope != snap.scope {
                        return Err(unproven_event());
                    }
                }
            }
            norn_kernel::FactEvent::Set {
                key,
                property,
                value,
            } => {
                let expected = serde_json::to_value(&value)
                    .ok()
                    .and_then(|v| norn_ir::RuntimeValue::from_json(v).ok());
                let matches = self
                    .event_emissions(world, commit_seq, &key)?
                    .into_iter()
                    .filter(|s| {
                        s.values.as_ref().and_then(|v| v.get(property.as_str()))
                            == expected.as_ref()
                    })
                    .count();
                if matches != 1 {
                    return Err(unproven_event());
                }
            }
            norn_kernel::FactEvent::CommandEnqueued { .. }
            | norn_kernel::FactEvent::NamingSeriesAllocated { .. }
            | norn_kernel::FactEvent::NamingSeriesCounterSeeded { .. }
            | norn_kernel::FactEvent::Deleted { .. }
            | norn_kernel::FactEvent::Transitioned { .. }
            | norn_kernel::FactEvent::InvariantRefused { .. } => return Err(unproven_event()),
        }
        Ok(())
    }

    pub(crate) fn verify_durable_event(
        &self,
        world: &str,
        commit_seq: u64,
        value: &Value,
    ) -> Result<(), CellError> {
        if matches!(
            unwrap_observed(value)
                .unwrap_or(value)
                .get("op")
                .and_then(Value::as_str),
            Some("created" | "modified")
        ) {
            self.verify_event_values(world, commit_seq, value)?;
        }
        Ok(())
    }

    pub(crate) fn verify_fact_event_multiset(
        &self,
        world: &str,
        commit_seq: u64,
        events: &[Value],
    ) -> Result<(), CellError> {
        let mut claimed = BTreeSet::new();
        for value in events {
            let event = unwrap_observed(value)?;
            let Some(op @ ("created" | "set" | "modified" | "deleted" | "transitioned")) =
                event.get("op").and_then(Value::as_str)
            else {
                continue;
            };
            let key: norn_kernel::FactKey =
                norn_ir::runtime::decode(event.get("key").ok_or_else(unproven_event)?)
                    .map_err(|_err| unproven_event())?;
            let mut candidates = Vec::new();
            for snap in self.event_emissions(world, commit_seq, &key)? {
                let matched = match op {
                    "created" => event
                        .get("values")
                        .and_then(Value::as_object)
                        .is_some_and(|v| self.created_values_proven(&snap, v)),
                    "modified" => {
                        event
                            .get("afterVersion")
                            .and_then(Value::as_i64)
                            .and_then(|v| u64::try_from(v).ok())
                            == Some(snap.version)
                    }
                    "set" => {
                        event.get("value").is_some()
                            && event
                                .get("property")
                                .and_then(Value::as_str)
                                .and_then(|p| snap.values.as_ref().and_then(|v| v.get(p)))
                                == event.get("value")
                    }
                    "deleted" | "transitioned" if snap.version > 1 => {
                        let (prior, _) = self.proven_snapshot_for_root(&SnapshotQuery {
                            world: &snap.world,
                            root: &snap.root_type,
                            object_type: &snap.root_type,
                            key: &snap.key,
                            version: snap.version.saturating_sub(1),
                        })?;
                        if op == "deleted" {
                            snap.values.is_none() && prior.values.is_some()
                        } else {
                            event
                                .get("lifecycle")
                                .and_then(Value::as_str)
                                .is_some_and(|p| {
                                    event.get("to").is_some()
                                        && snap.values.as_ref().and_then(|v| v.get(p))
                                            == event.get("to")
                                        && event.get("from").is_some()
                                        && prior.values.as_ref().and_then(|v| v.get(p))
                                            == event.get("from")
                                })
                        }
                    }
                    _ => false,
                };
                if matched {
                    let prop = event
                        .get("property")
                        .or_else(|| event.get("lifecycle"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    candidates.push((
                        op.to_owned(),
                        snap.root_type,
                        key.key.clone(),
                        snap.version,
                        prop,
                    ));
                }
            }
            if !candidates.is_empty() && !candidates.into_iter().any(|c| claimed.insert(c)) {
                return Err(unproven_event());
            }
        }
        Ok(())
    }

    pub fn verified_history_event(&self, entry: &LedgerEntry) -> Result<Option<Value>, CellError> {
        if entry.seq == 0 {
            return Ok(None);
        }
        let Some(stored) = self
            .ledger_page(entry.seq.saturating_sub(1), 1)?
            .into_iter()
            .find(|s| s.seq == entry.seq)
        else {
            return Ok(None);
        };
        if stored.world != entry.world
            || stored.commit_seq != entry.commit_seq
            || stored.hash != entry.hash
            || stored.fork_pin != entry.fork_pin
        {
            return Ok(None);
        }
        match self.verify_event_values(&entry.world, entry.commit_seq, &entry.event) {
            Ok(()) => Ok(Some(entry.event.clone())),
            Err(CellError::HistoricalValueUnproven(_)) => Ok(None),
            Err(err) => Err(err),
        }
    }
}

pub(crate) fn restore_input<E: SqlEngine>(
    store: &mut HostStore<E>,
    record: &ExportRecord,
) -> Result<(), CellError> {
    let mismatch = || {
        CellError::HistoricalValueUnproven(format!(
            "consumed input at commit {}",
            record.receipt.body.commit_seq
        ))
    };
    let input = match (&record.consumed_input, &record.batch.consumes) {
        (None, None) => return Ok(()),
        (Some(input), Some(_)) => input,
        (None, Some(_)) | (Some(_), None) => return Err(mismatch()),
    };
    match ConsumedInput::decode(input).ok_or_else(mismatch)? {
        ConsumedInput::Observation(JournalObservation {
            position,
            observation_id,
            observed,
        }) => {
            store.conn.execute(
                &format!("INSERT OR IGNORE INTO \"{}\" (\"position\",\"observation_id\",\"observed\",\"consumed_commit_seq\") VALUES (?1,?2,?3,NULL)", crate::system::INBOX),
                params![to_i64(position, "inbox position")?, observation_id, crate::codec::canonical_json(&observed)?],
            )?;
        }
        ConsumedInput::Timer(JournalTimer { commit_seq, timer }) => {
            if store.read().pending_timer(&timer.timer_id)?.as_ref()
                != Some(&crate::PendingTimer { commit_seq, timer })
            {
                return Err(mismatch());
            }
        }
        ConsumedInput::Result(row) => {
            crate::outbox_generations::restore_consumed_result(store, record, &row, &mismatch)?;
        }
    }
    if crate::export_journal::consumed_input(&store.read(), record.batch.consumes.as_ref())?
        .as_ref()
        != record.consumed_input.as_ref()
    {
        return Err(mismatch());
    }
    Ok(())
}

pub(crate) fn replayed_result<E: SqlEngine>(
    store: &HostStore<E>,
    position: u64,
) -> Result<Option<crate::read::PendingCommand>, CellError> {
    let reader = store.read();
    let Some(row) = reader.pending_at(position)? else {
        return Ok(None);
    };
    if row.queue == norn_kernel::world::outbox::Queue::Parked {
        return Ok(Some(row));
    }
    Ok((reader.head_command()?.map(|h| h.position) == Some(row.position)).then_some(row))
}

pub(crate) fn restore_run_history<E: SqlEngine>(
    store: &mut HostStore<E>,
    record: &ExportRecord,
    command: &crate::OutboxCommand,
    runs: &[crate::RunRecord],
    existing: &[crate::RunRecord],
) -> Result<(), CellError> {
    let mismatch = || {
        CellError::HistoricalValueUnproven(format!(
            "consumed input at commit {}",
            record.receipt.body.commit_seq
        ))
    };
    for run in runs {
        if run.command_id != command.command_id
            || run.generation > command.generation
            || run.attempt == 0
        {
            return Err(mismatch());
        }
        if existing.contains(run) {
            continue;
        }
        if run.consumed_commit_seq.is_some() {
            return Err(mismatch());
        }
        store
            .conn
            .execute(
                &format!("INSERT INTO \"{RUN}\" (\"command_id\",\"generation\",\"attempt\",\"outcome\",\"consumed_commit_seq\") VALUES (?1,?2,?3,?4,NULL)"),
                params![run.command_id, to_i64(run.generation, "generation")?, to_i64(run.attempt, "attempt")?, crate::codec::canonical_json(&run.outcome)?],
            )
            .map_err(|_err| mismatch())?;
    }
    Ok(())
}
