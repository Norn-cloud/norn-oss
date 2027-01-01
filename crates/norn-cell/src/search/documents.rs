use std::ops::Range;

use super::types::SearchError;
use super::wire::{Reader, put_column, put_shared, put_size};

const MAX_ID_BYTES: usize = 1 << 30;

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("document table: {what}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct DocumentRow<'a> {
    pub(crate) object_type: &'a str,
    pub(crate) object_id: &'a str,
    pub(crate) doc_id: u32,
    pub(crate) version: u64,
    pub(crate) commit_seq: u64,
    pub(crate) doc_len: u32,
}

impl<'a> DocumentRow<'a> {
    const fn place(&self) -> (&'a str, &'a str, u32) {
        (self.object_type, self.object_id, self.doc_id)
    }
}

#[derive(Debug, PartialEq, Eq)]
struct TypeRun {
    object_type: String,
    end: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DocumentTable {
    types: Vec<TypeRun>,
    ids: String,
    id_ends: Vec<usize>,
    doc_ids: Vec<u32>,
    versions: Vec<u64>,
    commits: Vec<u64>,
    doc_lens: Vec<u32>,
    by_doc_id: Vec<u32>,
}

pub(crate) fn encode_documents(rows: &[DocumentRow<'_>]) -> Result<Vec<u8>, SearchError> {
    if !rows.is_sorted_by(|before, after| before.place() < after.place()) {
        return Err(invalid("rows are not sorted"));
    }
    u32::try_from(rows.len()).map_err(|_err| invalid("too many documents"))?;
    order_by_doc_id(&rows.iter().map(|row| row.doc_id).collect::<Vec<_>>())?;
    let runs = || rows.chunk_by(|before, after| before.object_type == after.object_type);
    let mut out = Vec::new();
    put_size(runs().count(), &mut out)?;
    for run in runs() {
        let object_type = run.first().map_or("", |row| row.object_type);
        put_size(object_type.len(), &mut out)?;
        out.extend_from_slice(object_type.as_bytes());
        put_size(run.len(), &mut out)?;
    }
    let mut last = "";
    let mut id_bytes = 0_usize;
    for row in rows {
        put_shared(last.as_bytes(), row.object_id.as_bytes(), &mut out)?;
        last = row.object_id;
        id_bytes = id_bytes.saturating_add(last.len());
    }
    if id_bytes > MAX_ID_BYTES {
        return Err(invalid("ids too large"));
    }
    let columns: [fn(&DocumentRow<'_>) -> u64; 4] = [
        |row| u64::from(row.doc_id),
        |row| row.version,
        |row| row.commit_seq,
        |row| u64::from(row.doc_len),
    ];
    for column in columns {
        put_column(&rows.iter().map(column).collect::<Vec<_>>(), &mut out)?;
    }
    Ok(out)
}

fn order_by_doc_id(doc_ids: &[u32]) -> Result<Vec<u32>, SearchError> {
    let mut order: Vec<(u32, u32)> = doc_ids.iter().copied().zip(0..).collect();
    order.sort_unstable();
    if order.is_sorted_by(|before, after| before.0 < after.0) {
        Ok(order.into_iter().map(|(_, ordinal)| ordinal).collect())
    } else {
        Err(invalid("repeated document number"))
    }
}

impl DocumentTable {
    pub(crate) fn open(bytes: &[u8]) -> Result<Self, SearchError> {
        let mut reader = Reader(bytes);
        let (types, count) = read_types(&mut reader)?;
        let (ids, id_ends) = read_ids(&mut reader, count)?;
        let doc_ids = reader.narrow_column(count)?;
        let versions = reader.column(count)?;
        let commits = reader.column(count)?;
        let doc_lens = reader.narrow_column(count)?;
        if !reader.is_empty() {
            return Err(invalid("bytes left over"));
        }
        let by_doc_id = order_by_doc_id(&doc_ids)?;
        let table = Self {
            types,
            ids,
            id_ends,
            doc_ids,
            versions,
            commits,
            doc_lens,
            by_doc_id,
        };
        let sorted = table.rows().zip(table.rows().skip(1));
        if table.rows().count() != count
            || !sorted
                .into_iter()
                .all(|(before, after)| before.place() < after.place())
        {
            return Err(invalid("rows are not sorted"));
        }
        Ok(table)
    }

    pub(crate) const fn len(&self) -> usize {
        self.doc_ids.len()
    }

    pub(crate) fn doc_ids(&self) -> &[u32] {
        &self.doc_ids
    }

    pub(crate) fn doc_lens(&self) -> &[u32] {
        &self.doc_lens
    }

    pub(crate) fn ordinal_of(&self, doc_id: u32) -> Option<u32> {
        let here = |ordinal: u32| {
            let doc_id = usize::try_from(ordinal)
                .ok()
                .and_then(|at| self.doc_ids.get(at));
            doc_id.copied().unwrap_or(u32::MAX)
        };
        let at = self
            .by_doc_id
            .binary_search_by_key(&doc_id, |ordinal| here(*ordinal))
            .ok()?;
        self.by_doc_id.get(at).copied()
    }

    pub(crate) fn size(&self) -> usize {
        let wide = size_of_val(self.versions.as_slice());
        let narrow = size_of_val(self.doc_ids.as_slice());
        let types = self.types.iter().map(|run| run.object_type.len());
        types
            .fold(size_of_val(self.types.as_slice()), usize::saturating_add)
            .saturating_add(self.ids.len())
            .saturating_add(size_of_val(self.id_ends.as_slice()))
            .saturating_add(wide.saturating_mul(2))
            .saturating_add(narrow.saturating_mul(3))
    }

    fn object_id(&self, ordinal: usize) -> Option<&str> {
        let end = *self.id_ends.get(ordinal)?;
        let start = match ordinal.checked_sub(1) {
            Some(before) => *self.id_ends.get(before)?,
            None => 0,
        };
        self.ids.get(start..end)
    }

    pub(crate) fn row(&self, ordinal: usize) -> Option<DocumentRow<'_>> {
        let run = self.types.partition_point(|run| run.end <= ordinal);
        Some(DocumentRow {
            object_type: &self.types.get(run)?.object_type,
            object_id: self.object_id(ordinal)?,
            doc_id: *self.doc_ids.get(ordinal)?,
            version: *self.versions.get(ordinal)?,
            commit_seq: *self.commits.get(ordinal)?,
            doc_len: *self.doc_lens.get(ordinal)?,
        })
    }

    pub(crate) fn rows(&self) -> impl Iterator<Item = DocumentRow<'_>> {
        (0..self.len()).map_while(|ordinal| self.row(ordinal))
    }

    pub(crate) fn find(&self, object_type: &str, object_id: &str) -> Range<usize> {
        let Ok(run) = self
            .types
            .binary_search_by(|run| (*run.object_type).cmp(object_type))
        else {
            return 0..0;
        };
        let start = run
            .checked_sub(1)
            .and_then(|before| self.types.get(before))
            .map_or(0, |before| before.end);
        let end = self.types.get(run).map_or(start, |run| run.end);
        let edge = |past: bool| {
            let (mut low, mut high) = (start, end);
            while low < high {
                let middle = low.midpoint(high);
                let here = self.object_id(middle).unwrap_or_default();
                if here < object_id || (past && here == object_id) {
                    low = middle.saturating_add(1);
                } else {
                    high = middle;
                }
            }
            low
        };
        edge(false)..edge(true)
    }
}

fn read_types(reader: &mut Reader<'_>) -> Result<(Vec<TypeRun>, usize), SearchError> {
    let mut types: Vec<TypeRun> = Vec::new();
    let mut end = 0_usize;
    for _ in 0..reader.size()? {
        let object_type = reader.text()?;
        let count = reader.size()?;
        end = end
            .checked_add(count)
            .filter(|end| u32::try_from(*end).is_ok())
            .ok_or_else(|| invalid("too many documents"))?;
        if count == 0
            || types
                .last()
                .is_some_and(|last| *last.object_type >= *object_type)
        {
            return Err(invalid("malformed types"));
        }
        types.push(TypeRun {
            object_type: object_type.to_owned(),
            end,
        });
    }
    Ok((types, end))
}

fn read_ids(reader: &mut Reader<'_>, count: usize) -> Result<(String, Vec<usize>), SearchError> {
    let mut ids = String::new();
    let mut id_ends = Vec::new();
    let mut last: Vec<u8> = Vec::new();
    for _ in 0..count {
        let shared = reader.size()?;
        let suffix_len = reader.size()?;
        let suffix = reader.bytes(suffix_len)?;
        let replaced = last
            .get(shared..)
            .ok_or_else(|| invalid("prefix longer than the last id"))?;
        if !replaced.is_empty() && replaced.first() == suffix.first() {
            return Err(invalid("prefix is not the longest"));
        }
        last.truncate(shared);
        last.extend_from_slice(suffix);
        if ids.len().saturating_add(last.len()) > MAX_ID_BYTES {
            return Err(invalid("ids too large"));
        }
        ids.push_str(str::from_utf8(&last).map_err(|_err| invalid("id is not text"))?);
        id_ends.push(ids.len());
    }
    Ok((ids, id_ends))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use hegel::generators as gs;

    use super::{DocumentRow, DocumentTable, encode_documents};
    use crate::hegel_support::{TestCase, cases};

    type Place = (String, String, u32);

    fn rows(places: &BTreeMap<Place, (u64, u64, u32)>) -> Vec<DocumentRow<'_>> {
        places
            .iter()
            .map(
                |((object_type, object_id, doc_id), (version, commit_seq, doc_len))| DocumentRow {
                    object_type,
                    object_id,
                    doc_id: *doc_id,
                    version: *version,
                    commit_seq: *commit_seq,
                    doc_len: *doc_len,
                },
            )
            .collect()
    }

    #[hegel::test(cases(200))]
    fn a_document_table_has_one_encoding(tc: TestCase) {
        let count = tc.draw(gs::integers::<u32>().min_value(0).max_value(40));
        let reach = tc.draw(gs::sampled_from(vec![1, 300, u64::MAX]));
        let number = || tc.draw(gs::integers::<u64>().min_value(0).max_value(reach));
        let key = || {
            let object_type = tc.draw(gs::sampled_from(vec!["", "Case", "Invoice"]));
            let stem = tc.draw(gs::sampled_from(vec![
                "", "a", "\u{645}", "\u{635}", "case-",
            ]));
            let tail = tc.draw(gs::integers::<u32>().min_value(0).max_value(12));
            (object_type.to_owned(), format!("{stem}{tail}"))
        };
        let places: BTreeMap<Place, _> = (0..count)
            .map(|at| {
                let (object_type, object_id) = key();
                let doc_len = tc.draw(gs::integers::<u32>());
                let doc_id = at.wrapping_mul(0x9E37_79B1);
                (
                    (object_type, object_id, doc_id),
                    (number(), number(), doc_len),
                )
            })
            .collect();
        let rows = rows(&places);
        let bytes = encode_documents(&rows).unwrap();
        let table = DocumentTable::open(&bytes).unwrap();
        assert_eq!(table.rows().collect::<Vec<_>>(), rows);
        for (ordinal, row) in (0..).zip(&rows) {
            assert_eq!(table.ordinal_of(row.doc_id), Some(ordinal));
        }
        assert_eq!(table.ordinal_of(u32::MAX), None);
        let (object_type, object_id) = key();
        for (object_type, object_id) in places
            .keys()
            .map(|(object_type, object_id, _)| (object_type, object_id))
            .chain([(&object_type, &object_id)])
        {
            let wanted: Vec<_> = rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.object_type == object_type && row.object_id == object_id)
                .map(|(at, _)| at)
                .collect();
            assert_eq!(
                table.find(object_type, object_id).collect::<Vec<_>>(),
                wanted
            );
        }

        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(bytes.len().saturating_sub(1)),
        );
        let mut changed = bytes.clone();
        changed[at] ^= 1 << tc.draw(gs::integers::<u32>().min_value(0).max_value(7));
        if let Ok(read) = DocumentTable::open(&changed) {
            let again = encode_documents(&read.rows().collect::<Vec<_>>()).unwrap();
            assert_eq!(again, changed);
        }
        assert!(DocumentTable::open(&bytes[..at]).is_err());
        let mut longer = bytes;
        longer.push(0);
        assert!(DocumentTable::open(&longer).is_err());
        if let [first, ..] = rows.as_slice() {
            let moved = DocumentRow {
                object_type: "Zone",
                ..*first
            };
            assert!(encode_documents(&[*first, *first]).is_err());
            assert!(encode_documents(&[*first, moved]).is_err());
            assert!(encode_documents(&[moved, *first]).is_err());
        }
    }
}
