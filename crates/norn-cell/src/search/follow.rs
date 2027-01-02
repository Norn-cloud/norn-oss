use std::collections::BTreeMap;

use norn_ir::PropertyType;
use serde::{Deserialize, Serialize};

use super::types::SearchDocument;
use crate::disclosure::CallerAuthority;
use crate::engine::SqlEngine;
use crate::read::IdPage;
use crate::{CellError, HostReader, HostStore, MAIN_WORLD, ObjectRecord};

const RECORDS_TOGETHER: usize = 32;
const BYTES_PER_RECORD: usize = 262_144;
const RECEIPTS_TOGETHER: usize = 32;
const FILTER_BYTES: usize = 256;
const BYTES_AROUND_A_RECORD: usize = 256;

fn written(text: &str) -> usize {
    text.bytes().fold(3, |sum, byte| {
        sum.saturating_add(match byte {
            b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 8 | 12 => 2,
            0..=31 => 6,
            _ => 1,
        })
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listed {
    pub root: String,
    pub after: String,
    pub until: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Followed {
    pub through: u64,
    pub head: u64,
    pub receipt: String,
    pub definitions: String,
    #[serde(default)]
    pub rows_of_next: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listed_to: Option<Listed>,
}

impl Followed {
    #[must_use]
    pub const fn is_finished(&self) -> bool {
        self.listed_to.is_none() && self.rows_of_next == 0 && self.through == self.head
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removed {
    pub object_type: String,
    pub object_id: String,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchChanges {
    pub from_start: bool,
    pub now: Followed,
    pub complete: bool,
    pub documents: Vec<SearchDocument>,
    pub removed: Vec<Removed>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnswerLimits {
    pub receipts: usize,
    pub records: usize,
    pub bytes: usize,
}

impl Default for AnswerLimits {
    fn default() -> Self {
        Self {
            receipts: 1_024,
            records: 1_024,
            bytes: 524_288,
        }
    }
}

struct Row {
    object_type: String,
    object_id: String,
    version: u64,
}

struct Gathering<'a, E: SqlEngine> {
    store: &'a HostStore<E>,
    authority: &'a CallerAuthority,
    reader: HostReader<'a, E>,
    kinds: BTreeMap<String, BTreeMap<String, bool>>,
    documents: Vec<SearchDocument>,
    removed: Vec<Removed>,
    limits: AnswerLimits,
    seen: usize,
    bytes: usize,
}

impl<E: SqlEngine> Gathering<'_, E> {
    fn kinds(&mut self, object_type: &str) -> Result<BTreeMap<String, bool>, CellError> {
        if let Some(kinds) = self.kinds.get(object_type) {
            return Ok(kinds.clone());
        }
        let kinds: BTreeMap<String, bool> = self
            .reader
            .model()
            .effective_property_types(object_type)?
            .into_iter()
            .filter_map(|(field, kind)| match kind {
                Some(PropertyType::Text { .. }) => Some((field, true)),
                Some(PropertyType::Enum { .. }) => Some((field, false)),
                _ => None,
            })
            .collect();
        self.kinds.insert(object_type.to_owned(), kinds.clone());
        Ok(kinds)
    }

    fn document(
        &mut self,
        record: &ObjectRecord,
        commit_seq: u64,
        unmarked: impl Fn(&str) -> bool,
    ) -> Result<Option<(SearchDocument, usize)>, CellError> {
        let (mut text_fields, mut filter_fields) = (BTreeMap::new(), BTreeMap::new());
        let mut bytes = 0_usize;
        for (field, text) in self.kinds(&record.object_type)? {
            let Some(value) = record.values.get(&field).and_then(|value| value.as_str()) else {
                continue;
            };
            let filters = value.len() <= FILTER_BYTES;
            let named = written(&field).saturating_add(written(value));
            let copies = usize::from(text).saturating_add(usize::from(filters));
            let with = bytes.saturating_add(named.saturating_mul(copies));
            if value.is_empty() || with > BYTES_PER_RECORD || !unmarked(&field) {
                continue;
            }
            bytes = with;
            if filters {
                filter_fields.insert(field.clone(), value.to_owned());
            }
            if text {
                text_fields.insert(field, value.to_owned());
            }
        }
        if text_fields.is_empty() {
            return Ok(None);
        }
        let bytes = bytes
            .saturating_add(written(&record.object_type))
            .saturating_add(written(&record.id))
            .saturating_add(BYTES_AROUND_A_RECORD);
        let document = SearchDocument {
            doc_id: u32::MAX,
            object_type: record.object_type.clone(),
            object_id: record.id.clone(),
            version: record.version,
            commit_seq,
            text_fields,
            filter_fields,
            embedding: None,
        };
        Ok(Some((document, bytes)))
    }

    const fn has_room(&self, bytes: usize) -> bool {
        self.seen == 0
            || (self.seen < self.limits.records
                && self.bytes.saturating_add(bytes) <= self.limits.bytes)
    }

    fn take(&mut self, rows: &[Row], commit_seq: u64) -> Result<usize, CellError> {
        let mut taken = 0_usize;
        for rows in rows.chunks(RECORDS_TOGETHER) {
            let mut records = BTreeMap::new();
            for (place, row) in rows.iter().enumerate() {
                if !self.reader.model().has_type(&row.object_type) {
                    continue;
                }
                let found = self
                    .reader
                    .object(MAIN_WORLD, &row.object_type, &row.object_id)?;
                let told_here = |record: &ObjectRecord| {
                    row.version == 0 || record.object_type == row.object_type
                };
                let found = found.filter(told_here);
                records.extend(found.map(|record| (place, record)));
            }
            let named: Vec<&ObjectRecord> = records.values().collect();
            let checks = self
                .store
                .classified_for_read(self.authority, &[], &named)?;
            let mut documents = BTreeMap::new();
            for (place, check) in records.keys().zip(checks) {
                let Some(markings) = check
                    .markings
                    .filter(|markings| !check.held && markings.deciding().is_empty())
                else {
                    continue;
                };
                let document = self.document(check.record, commit_seq, |field| {
                    markings.by_field().get(field).is_some_and(Vec::is_empty)
                })?;
                documents.extend(document.map(|document| (*place, document)));
            }
            for (place, row) in rows.iter().enumerate() {
                let document = documents.remove(&place);
                let removed = (document.is_none()
                    && self.reader.model().has_type(&row.object_type))
                .then(|| self.removed(row, records.get(&place)))
                .transpose()?;
                let bytes = match (&document, &removed) {
                    (Some((_, bytes)), _) => *bytes,
                    (None, Some(removed)) => written(&removed.object_type)
                        .saturating_add(written(&removed.object_id))
                        .saturating_add(BYTES_AROUND_A_RECORD),
                    (None, None) => 0,
                }
                .saturating_add(1);
                if !self.has_room(bytes) {
                    return Ok(taken);
                }
                self.seen = self.seen.saturating_add(1);
                self.bytes = self.bytes.saturating_add(bytes);
                if let Some((mut document, _)) = document {
                    document.doc_id = u32::try_from(self.documents.len())
                        .map_err(|_err| CellError::OutOfRange("doc_id"))?;
                    self.documents.push(document);
                }
                self.removed.extend(removed);
                taken = taken.saturating_add(1);
            }
        }
        Ok(taken)
    }

    fn removed(&self, row: &Row, record: Option<&ObjectRecord>) -> Result<Removed, CellError> {
        let last = |row: &Row| {
            self.reader
                .version(MAIN_WORLD, &row.object_type, &row.object_id)
        };
        Ok(Removed {
            object_type: row.object_type.clone(),
            object_id: row.object_id.clone(),
            version: match record {
                Some(record) => record.version,
                None => row.version.max(last(row)?),
            },
        })
    }

    fn written_since(
        &mut self,
        (mut through, mut skipped): (u64, usize),
        head: u64,
    ) -> Result<(u64, usize), CellError> {
        let mut read = 0_usize;
        while through < head {
            let receipts = self.reader.receipts_after(through, RECEIPTS_TOGETHER)?;
            if receipts.is_empty() {
                return Err(CellError::LedgerCorrupt {
                    seq: through,
                    reason: "no receipt follows before the head".to_owned(),
                });
            }
            for receipt in receipts {
                if read >= self.limits.receipts.max(1) {
                    return Ok((through, skipped));
                }
                read = read.saturating_add(1);
                if receipt.body.world == MAIN_WORLD {
                    let rows: Vec<Row> = receipt
                        .body
                        .written
                        .into_iter()
                        .skip(skipped)
                        .map(|row| Row {
                            object_type: row.object_type,
                            object_id: row.key,
                            version: row.version,
                        })
                        .collect();
                    let taken = self.take(&rows, receipt.body.commit_seq)?;
                    if taken < rows.len() {
                        return Ok((through, skipped.saturating_add(taken)));
                    }
                }
                (through, skipped) = (receipt.body.commit_seq, 0);
            }
        }
        Ok((through, skipped))
    }

    fn listed(
        &mut self,
        from: Option<&Listed>,
        commit_seq: u64,
    ) -> Result<Option<Listed>, CellError> {
        let model = self.reader.model();
        let mut roots = Vec::new();
        for kind in model.object_types() {
            let name = kind.name.as_str();
            if self.reader.root_type(name)? == name {
                roots.push(name);
            }
        }
        roots.sort_unstable();
        let start = from.map_or("", |from| from.root.as_str());
        for root in roots.into_iter().filter(|root| *root >= start) {
            let from = from.filter(|from| from.root == root);
            let mut after = from.map(|from| from.after.clone());
            let until = match from {
                Some(from) => Some(from.until.clone()),
                None => self
                    .reader
                    .type_ids_after(MAIN_WORLD, root, IdPage::Last)?
                    .pop_last(),
            };
            let Some(until) = until else {
                continue;
            };
            loop {
                let rows: Vec<Row> = self
                    .reader
                    .type_ids_after(
                        MAIN_WORLD,
                        root,
                        IdPage::After(after.as_deref(), RECORDS_TOGETHER),
                    )?
                    .into_iter()
                    .filter(|id| *id <= until)
                    .map(|object_id| Row {
                        object_type: root.to_owned(),
                        object_id,
                        version: 0,
                    })
                    .collect();
                let taken = self.take(&rows, commit_seq)?;
                let last = taken.checked_sub(1).and_then(|last| rows.get(last));
                after = last.map(|row| row.object_id.clone()).or(after);
                if taken < rows.len() {
                    self.removed.clear();
                    return Ok(Some(Listed {
                        root: root.to_owned(),
                        after: after.unwrap_or_default(),
                        until,
                    }));
                }
                if rows.len() < RECORDS_TOGETHER {
                    break;
                }
            }
        }
        self.removed.clear();
        Ok(None)
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub fn search_changes(
        &self,
        authority: &CallerAuthority,
        followed: Option<&Followed>,
        limits: AnswerLimits,
    ) -> Result<SearchChanges, CellError> {
        self.read().in_snapshot(|| {
            let reader = self.read();
            let definitions = reader
                .active_definitions_identity()?
                .map_or_else(String::new, |(version, hash)| format!("{version}:{hash}"));
            let head = reader.head_commit_seq()?;
            let known = match followed {
                Some(known) if valid_known(&reader, known, &definitions, head)? => Some(known),
                Some(_) | None => None,
            };
            let mut gathering = Gathering {
                store: self,
                authority,
                reader,
                kinds: BTreeMap::new(),
                documents: Vec::new(),
                removed: Vec::new(),
                limits,
                seen: 0,
                bytes: 0,
            };
            let (through, rows_of_next, listed_to) = match known {
                Some(known) if known.listed_to.is_none() => {
                    let from = (known.through, known.rows_of_next);
                    let (through, rows) = gathering.written_since(from, head)?;
                    (through, rows, None)
                }
                _ => {
                    let through = known.map_or(head, |known| known.through);
                    let from = known.and_then(|known| known.listed_to.as_ref());
                    (through, 0, gathering.listed(from, through)?)
                }
            };
            let now = Followed {
                through,
                head,
                receipt: receipt_hash(&gathering.reader, head)?,
                definitions,
                rows_of_next,
                listed_to,
            };
            Ok(SearchChanges {
                from_start: known.is_none(),
                complete: now.is_finished(),
                now,
                documents: gathering.documents,
                removed: gathering.removed,
            })
        })
    }
}

fn valid_known<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    known: &Followed,
    definitions: &str,
    head: u64,
) -> Result<bool, CellError> {
    if known.definitions != definitions
        || known.head > head
        || known.through > known.head
        || (known.rows_of_next > 0 && (known.listed_to.is_some() || known.through >= known.head))
    {
        return Ok(false);
    }
    if let Some(listed) = &known.listed_to
        && (listed.after > listed.until
            || !reader.model().has_type(&listed.root)
            || reader.root_type(&listed.root)? != listed.root)
    {
        return Ok(false);
    }
    if receipt_hash(reader, known.head)? != known.receipt {
        return Ok(false);
    }
    if known.rows_of_next > 0 {
        let next = known
            .through
            .checked_add(1)
            .map(|seq| reader.receipt_at(seq))
            .transpose()?
            .flatten();
        if !next.is_some_and(|receipt| {
            receipt.body.world == MAIN_WORLD && known.rows_of_next < receipt.body.written.len()
        }) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn receipt_hash<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    commit_seq: u64,
) -> Result<String, CellError> {
    Ok(reader
        .receipt_at(commit_seq)?
        .map_or_else(String::new, |receipt| receipt.hash))
}
