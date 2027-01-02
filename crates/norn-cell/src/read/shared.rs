use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use norn_ir::RuntimeValue as Value;

use super::batch::evidence_budget;
use super::{ClassifiedRecord, HostReader, ObjectRecord};
use crate::MAIN_WORLD;
use crate::engine::SqlEngine;
use crate::error::CellError;

const SHARED_RECORDS: usize = 2_048;
const SHARED_BYTES: usize = 2 * 1024 * 1024;
const ENTRY_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    revision: (u64, u64),
    commit: u64,
    model_hash: String,
    evidence: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Page {
    object_type: String,
    after: Option<String>,
    limit: usize,
}

#[derive(Debug)]
struct Classes {
    record: ObjectRecord,
    held: bool,
    markings: Option<BTreeMap<String, Vec<String>>>,
    occurrence: BTreeSet<String>,
}

#[derive(Debug, Default)]
pub(crate) struct SharedReads {
    stamp: Option<Stamp>,
    records: usize,
    bytes: usize,
    pages: BTreeMap<Page, Arc<[ObjectRecord]>>,
    classes: BTreeMap<String, BTreeMap<String, Arc<Classes>>>,
}

pub(crate) type SharedRows = Arc<Mutex<SharedReads>>;

fn opened(shared: &Mutex<SharedReads>) -> MutexGuard<'_, SharedReads> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn forget(shared: &Mutex<SharedReads>) {
    let _dropped = std::mem::take(&mut *opened(shared));
}

impl Stamp {
    fn precedes(&self, kept: &Self) -> bool {
        self.revision.1 == kept.revision.1
            && (self.commit, self.revision.0) < (kept.commit, kept.revision.0)
    }
}

impl Classes {
    fn kept(row: &ClassifiedRecord<'_>) -> Arc<Self> {
        Arc::new(Self {
            record: row.record.clone(),
            held: row.held,
            markings: row.markings.clone(),
            occurrence: row.occurrence.clone(),
        })
    }

    fn of<'r>(&self, record: &'r ObjectRecord) -> Option<ClassifiedRecord<'r>> {
        (self.record == *record).then(|| ClassifiedRecord {
            record,
            held: self.held,
            markings: self.markings.clone(),
            occurrence: self.occurrence.clone(),
        })
    }
}

fn value_bytes(value: &Value) -> usize {
    let inner = match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => 0,
        Value::String(text) => text.len(),
        Value::Array(items) => items
            .iter()
            .fold(0, |sum: usize, item| sum.saturating_add(value_bytes(item))),
        Value::Object(fields) => fields.iter().fold(0, |sum: usize, (name, item)| {
            sum.saturating_add(name.len())
                .saturating_add(value_bytes(item))
        }),
    };
    inner.saturating_add(ENTRY_BYTES)
}

fn record_bytes(record: &ObjectRecord) -> usize {
    record.values.iter().fold(
        ENTRY_BYTES
            .saturating_add(record.object_type.len())
            .saturating_add(record.id.len())
            .saturating_add(record.scope.len()),
        |sum, (name, value)| {
            sum.saturating_add(name.len())
                .saturating_add(value_bytes(value))
        },
    )
}

fn label_bytes<'l>(labels: impl Iterator<Item = &'l String>) -> usize {
    labels.fold(ENTRY_BYTES, |sum, label| {
        sum.saturating_add(ENTRY_BYTES).saturating_add(label.len())
    })
}

fn class_bytes(row: &ClassifiedRecord<'_>) -> usize {
    let key = row
        .record
        .object_type
        .len()
        .saturating_add(row.record.id.len());
    row.markings.iter().flatten().fold(
        key.saturating_add(record_bytes(row.record))
            .saturating_add(label_bytes(row.occurrence.iter())),
        |sum, (property, labels)| {
            sum.saturating_add(property.len())
                .saturating_add(label_bytes(labels.iter()))
        },
    )
}

impl SharedReads {
    fn page(&self, stamp: &Stamp, page: &Page) -> Option<Arc<[ObjectRecord]>> {
        if self.stamp.as_ref() != Some(stamp) {
            return None;
        }
        self.pages.get(page).cloned()
    }

    fn class(&self, stamp: &Stamp, record: &ObjectRecord) -> Option<Arc<Classes>> {
        if self.stamp.as_ref() != Some(stamp) {
            return None;
        }
        let kept = self.classes.get(&record.object_type)?.get(&record.id)?;
        Some(Arc::clone(kept))
    }

    fn restart(&mut self, stamp: Option<Stamp>, dropped: &mut Vec<Self>) {
        let empty = Self {
            stamp,
            ..Self::default()
        };
        dropped.push(std::mem::replace(self, empty));
    }

    fn renew(&mut self, stamp: Stamp, dropped: &mut Vec<Self>) -> bool {
        if self.stamp.as_ref().is_some_and(|kept| stamp.precedes(kept)) {
            return false;
        }
        if self.stamp.as_ref() != Some(&stamp) {
            self.restart(Some(stamp), dropped);
        }
        true
    }

    fn admit(&mut self, (records, bytes): (usize, usize), dropped: &mut Vec<Self>) -> bool {
        if records > SHARED_RECORDS || bytes > SHARED_BYTES {
            return false;
        }
        if self.records.saturating_add(records) > SHARED_RECORDS
            || self.bytes.saturating_add(bytes) > SHARED_BYTES
        {
            let stamp = self.stamp.take();
            self.restart(stamp, dropped);
        }
        self.records = self.records.saturating_add(records);
        self.bytes = self.bytes.saturating_add(bytes);
        true
    }

    fn keep_page(&mut self, page: Page, rows: PageRows, dropped: &mut Vec<Self>) {
        if !self.pages.contains_key(&page) && self.admit(rows.size, dropped) {
            self.pages.insert(page, rows.rows);
        }
    }

    fn keep_class(&mut self, (kept, bytes): (Arc<Classes>, usize), dropped: &mut Vec<Self>) {
        let (object_type, id) = (&kept.record.object_type, &kept.record.id);
        let known = self
            .classes
            .get(object_type)
            .is_some_and(|rows| rows.contains_key(id));
        if known || !self.admit((1, bytes), dropped) {
            return;
        }
        self.classes
            .entry(object_type.clone())
            .or_default()
            .insert(id.clone(), kept);
    }
}

struct PageRows {
    rows: Arc<[ObjectRecord]>,
    size: (usize, usize),
}

impl PageRows {
    fn of(page: &Page, rows: &[ObjectRecord]) -> Option<Self> {
        let key = page.after.as_ref().map_or(0, String::len);
        let key = key.saturating_add(page.object_type.len());
        let bytes = rows
            .iter()
            .fold(key.saturating_add(ENTRY_BYTES), |sum, row| {
                sum.saturating_add(record_bytes(row))
            });
        let records = rows.len().max(1);
        (records <= SHARED_RECORDS && bytes <= SHARED_BYTES).then(|| Self {
            rows: rows.into(),
            size: (records, bytes),
        })
    }
}

impl<'a, E: SqlEngine> HostReader<'a, E> {
    fn shared(&self, world: &str) -> Result<Option<(&'a Mutex<SharedReads>, Stamp)>, CellError> {
        let Some(shared) = self
            .shared_reads
            .filter(|_| world == MAIN_WORLD && self.pending_digests.is_none())
            .filter(|_| !crate::fork_reads::active())
        else {
            return Ok(None);
        };
        let Some(revision) = self.conn.read_cache_revision()? else {
            return Ok(None);
        };
        let stamp = Stamp {
            revision,
            commit: self.head_commit_seq()?,
            model_hash: self.model.model_hash().to_owned(),
            evidence: evidence_budget(),
        };
        Ok(Some((shared, stamp)))
    }

    fn keep(
        &self,
        world: &str,
        (shared, stamp): (&Mutex<SharedReads>, Stamp),
        fill: impl FnOnce(&mut SharedReads, &mut Vec<SharedReads>),
    ) -> Result<(), CellError> {
        if self.shared(world)?.is_some_and(|(_, now)| now == stamp) {
            let mut dropped = Vec::new();
            let mut shared = opened(shared);
            if shared.renew(stamp, &mut dropped) {
                fill(&mut shared, &mut dropped);
            }
            drop(shared);
        }
        Ok(())
    }

    pub(crate) fn shared_page(
        &self,
        world: &str,
        (object_type, after, limit): (&str, Option<&str>, usize),
        read: impl FnOnce() -> Result<Vec<ObjectRecord>, CellError>,
    ) -> Result<Vec<ObjectRecord>, CellError> {
        self.check_live()?;
        let Some((shared, stamp)) = self.shared(world)? else {
            return read();
        };
        let page = Page {
            object_type: object_type.to_owned(),
            after: after.map(str::to_owned),
            limit,
        };
        let kept = opened(shared).page(&stamp, &page);
        if let Some(rows) = kept {
            return Ok(rows.to_vec());
        }
        let rows = read()?;
        if let Some(kept) = PageRows::of(&page, &rows) {
            self.keep(world, (shared, stamp), |shared, dropped| {
                shared.keep_page(page, kept, dropped);
            })?;
        }
        Ok(rows)
    }

    pub(super) fn shared_classes<'r>(
        &self,
        world: &str,
        records: &[&'r ObjectRecord],
        read: impl FnOnce(&[&'r ObjectRecord]) -> Result<Vec<ClassifiedRecord<'r>>, CellError>,
    ) -> Result<Vec<ClassifiedRecord<'r>>, CellError> {
        let Some((shared, stamp)) = self.shared(world)? else {
            return read(records);
        };
        let kept: Vec<_> = {
            let shared = opened(shared);
            records
                .iter()
                .map(|record| shared.class(&stamp, record))
                .collect()
        };
        let known: Vec<_> = records
            .iter()
            .zip(kept)
            .map(|(record, kept)| kept.and_then(|kept| kept.of(record)).ok_or(*record))
            .collect();
        let missing: Vec<_> = known
            .iter()
            .filter_map(|known| known.as_ref().err().copied())
            .collect();
        if missing.is_empty() {
            return Ok(known.into_iter().flatten().collect());
        }
        let fresh = read(&missing)?;
        if fresh.len() != missing.len() {
            return Err(CellError::OutOfRange("classified records"));
        }
        let mut left = (SHARED_RECORDS, SHARED_BYTES);
        let kept: Vec<_> = fresh
            .iter()
            .filter_map(|row| {
                let records = left.0.checked_sub(1)?;
                let bytes = class_bytes(row);
                left = (records, left.1.checked_sub(bytes)?);
                Some((Classes::kept(row), bytes))
            })
            .collect();
        if !kept.is_empty() {
            self.keep(world, (shared, stamp), |shared, dropped| {
                for class in kept {
                    shared.keep_class(class, dropped);
                }
            })?;
        }
        let mut fresh = fresh.into_iter();
        known
            .into_iter()
            .map(|known| {
                known.or_else(|_missing| {
                    fresh
                        .next()
                        .ok_or(CellError::OutOfRange("classified records"))
                })
            })
            .collect()
    }
}
