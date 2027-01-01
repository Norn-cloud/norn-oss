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
    *opened(shared) = SharedReads::default();
}

impl Stamp {
    fn precedes(&self, kept: &Self) -> bool {
        self.revision.1 == kept.revision.1 && self.revision.0 < kept.revision.0
    }
}

impl Classes {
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

    fn renew(&mut self, stamp: Stamp) -> bool {
        if self.stamp.as_ref().is_some_and(|kept| stamp.precedes(kept)) {
            return false;
        }
        if self.stamp.as_ref() != Some(&stamp) {
            *self = Self {
                stamp: Some(stamp),
                ..Self::default()
            };
        }
        true
    }

    fn admit(&mut self, records: usize, bytes: usize) -> bool {
        if records > SHARED_RECORDS || bytes > SHARED_BYTES {
            return false;
        }
        if self.records.saturating_add(records) > SHARED_RECORDS
            || self.bytes.saturating_add(bytes) > SHARED_BYTES
        {
            *self = Self {
                stamp: self.stamp.take(),
                ..Self::default()
            };
        }
        self.records = self.records.saturating_add(records);
        self.bytes = self.bytes.saturating_add(bytes);
        true
    }

    fn keep_page(&mut self, page: Page, rows: &[ObjectRecord]) {
        let key = page.after.as_ref().map_or(0, String::len);
        let key = key.saturating_add(page.object_type.len());
        let bytes = rows
            .iter()
            .fold(key.saturating_add(ENTRY_BYTES), |sum, row| {
                sum.saturating_add(record_bytes(row))
            });
        if !self.pages.contains_key(&page) && self.admit(rows.len().max(1), bytes) {
            self.pages.insert(page, rows.into());
        }
    }

    fn keep_class(&mut self, row: &ClassifiedRecord<'_>) {
        let record = row.record;
        let known = self
            .classes
            .get(&record.object_type)
            .is_some_and(|rows| rows.contains_key(&record.id));
        if known || !self.admit(1, class_bytes(row)) {
            return;
        }
        let kept = Classes {
            record: record.clone(),
            held: row.held,
            markings: row.markings.clone(),
            occurrence: row.occurrence.clone(),
        };
        self.classes
            .entry(record.object_type.clone())
            .or_default()
            .insert(record.id.clone(), Arc::new(kept));
    }
}

impl<'a, E: SqlEngine> HostReader<'a, E> {
    fn shared(&self, world: &str) -> Result<Option<(&'a Mutex<SharedReads>, Stamp)>, CellError> {
        let Some(shared) = self
            .shared_reads
            .filter(|_| world == MAIN_WORLD && self.pending_digests.is_none())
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
        fill: impl FnOnce(&mut SharedReads),
    ) -> Result<(), CellError> {
        if self.shared(world)?.is_some_and(|(_, now)| now == stamp) {
            let mut shared = opened(shared);
            if shared.renew(stamp) {
                fill(&mut shared);
            }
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
        self.keep(world, (shared, stamp), |shared| {
            shared.keep_page(page, &rows);
        })?;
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
        self.keep(world, (shared, stamp), |shared| {
            for row in &fresh {
                shared.keep_class(row);
            }
        })?;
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
