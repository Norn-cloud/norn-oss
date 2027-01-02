use std::collections::BTreeMap;

use super::segment::StoredDocFields;
use super::types::{SearchDocument, SearchError};
use super::wire::{Reader, put_column, put_size};
use norn_ir::Keyed as _;

const BLOCK_BYTES: usize = 16_384;

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("stored text: {what}"))
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StoredBlock {
    pub(crate) first: usize,
    pub(crate) count: usize,
    pub(crate) start: u64,
    pub(crate) len: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StoredIndex {
    names: Vec<String>,
    blocks: Vec<StoredBlock>,
}

fn put_text(text: &str, out: &mut Vec<u8>) -> Result<(), SearchError> {
    put_size(text.len(), out)?;
    out.extend_from_slice(text.as_bytes());
    Ok(())
}

pub(crate) fn encode_stored(docs: &[&SearchDocument]) -> Result<(Vec<u8>, Vec<u8>), SearchError> {
    let mut names: BTreeMap<&str, usize> = docs
        .iter()
        .flat_map(|doc| doc.text_fields.keys().chain(doc.filter_fields.keys()))
        .map(|name| (name.as_str(), 0))
        .keyed();
    let (mut index, mut stored) = (Vec::new(), Vec::new());
    put_size(names.len(), &mut index)?;
    for (at, (name, place)) in names.iter_mut().enumerate() {
        *place = at;
        put_text(name, &mut index)?;
    }
    let (mut counts, mut lens) = (Vec::new(), Vec::new());
    let (mut count, mut start) = (0_u64, 0_usize);
    for (at, doc) in docs.iter().enumerate() {
        for fields in [&doc.text_fields, &doc.filter_fields] {
            put_size(fields.len(), &mut stored)?;
            for (name, text) in fields {
                let place = names.get(name.as_str()).copied();
                put_size(place.ok_or_else(|| invalid("unknown field"))?, &mut stored)?;
                put_text(text, &mut stored)?;
            }
        }
        count = count.saturating_add(1);
        let len = stored.len().saturating_sub(start);
        if len >= BLOCK_BYTES || at.saturating_add(1) == docs.len() {
            counts.push(count);
            lens.push(u64::try_from(len).map_err(|_err| invalid("block too large"))?);
            count = 0;
            start = stored.len();
        }
    }
    put_size(counts.len(), &mut index)?;
    put_column(&counts, &mut index)?;
    put_column(&lens, &mut index)?;
    Ok((index, stored))
}

impl StoredIndex {
    pub(crate) fn open(
        bytes: &[u8],
        stored_len: u64,
        doc_count: usize,
    ) -> Result<Self, SearchError> {
        let mut reader = Reader(bytes);
        let mut names: Vec<String> = Vec::new();
        for _ in 0..reader.size()? {
            let name = reader.text()?;
            if names.last().is_some_and(|last| **last >= *name) {
                return Err(invalid("names are not sorted"));
            }
            names.push(name.to_owned());
        }
        let count = reader.size()?;
        if count > doc_count {
            return Err(invalid("too many blocks"));
        }
        let counts = reader.column(count)?;
        let lens = reader.column(count)?;
        let (mut first, mut start) = (0_usize, 0_u64);
        let mut blocks = Vec::with_capacity(count);
        for (docs, len) in counts.into_iter().zip(lens) {
            let docs = usize::try_from(docs).map_err(|_err| invalid("block too large"))?;
            if docs == 0 {
                return Err(invalid("empty block"));
            }
            blocks.push(StoredBlock {
                first,
                count: docs,
                start,
                len,
            });
            first = first
                .checked_add(docs)
                .ok_or_else(|| invalid("too many documents"))?;
            start = start
                .checked_add(len)
                .ok_or_else(|| invalid("blocks too large"))?;
        }
        if !reader.is_empty() || first != doc_count || start != stored_len {
            return Err(invalid("blocks do not cover their section"));
        }
        Ok(Self { names, blocks })
    }

    pub(crate) fn size(&self) -> usize {
        let blocks = self
            .blocks
            .capacity()
            .saturating_mul(size_of::<StoredBlock>());
        let names = self.names.capacity().saturating_mul(size_of::<String>());
        self.names
            .iter()
            .map(String::capacity)
            .fold(blocks.saturating_add(names), usize::saturating_add)
    }

    pub(crate) fn blocks(&self) -> &[StoredBlock] {
        &self.blocks
    }

    pub(crate) fn block_for(&self, ordinal: usize) -> Option<&StoredBlock> {
        let after = self.blocks.partition_point(|block| block.first <= ordinal);
        self.blocks.get(after.checked_sub(1)?)
    }

    pub(crate) fn read(
        &self,
        block: &StoredBlock,
        bytes: &[u8],
        doc_ids: &[u32],
    ) -> Result<Vec<StoredDocFields>, SearchError> {
        let doc_ids = doc_ids
            .get(block.first..)
            .and_then(|ids| ids.get(..block.count))
            .ok_or_else(|| invalid("document outside the segment"))?;
        let mut reader = Reader(bytes);
        let docs = doc_ids
            .iter()
            .map(|doc_id| {
                Ok(StoredDocFields {
                    doc_id: *doc_id,
                    text_fields: self.fields(&mut reader)?,
                    filter_fields: self.fields(&mut reader)?,
                })
            })
            .collect::<Result<Vec<_>, SearchError>>()?;
        if !reader.is_empty() {
            return Err(invalid("bytes left over"));
        }
        Ok(docs)
    }

    fn fields(&self, reader: &mut Reader<'_>) -> Result<BTreeMap<String, String>, SearchError> {
        let mut fields = BTreeMap::new();
        for _ in 0..reader.size()? {
            let name = self
                .names
                .get(reader.size()?)
                .ok_or_else(|| invalid("unknown field"))?;
            if fields
                .last_key_value()
                .is_some_and(|(last, _)| last >= name)
            {
                return Err(invalid("fields are not sorted"));
            }
            fields.insert(name.clone(), reader.text()?.to_owned());
        }
        Ok(fields)
    }
}
