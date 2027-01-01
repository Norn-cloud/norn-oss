use std::cmp::Ordering;

use super::types::SearchError;

const BLOCK_BYTES: usize = 16_384;
const MAX_TERM_BYTES: usize = 65_536;

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("term dictionary: {what}"))
}

fn put_number(mut value: u64, out: &mut Vec<u8>) {
    loop {
        let low = value.to_le_bytes()[0] & 0x7f;
        value >>= 7;
        if value == 0 {
            out.push(low);
            return;
        }
        out.push(low | 0x80);
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn number(&mut self) -> Result<u64, SearchError> {
        let mut value = 0_u64;
        for shift in (0..u64::BITS).step_by(7) {
            let (byte, rest) = self.0.split_first().ok_or_else(|| invalid("cut short"))?;
            self.0 = rest;
            let low = u64::from(byte & 0x7f);
            let placed = low.wrapping_shl(shift);
            if placed.wrapping_shr(shift) != low || (shift > 0 && *byte == 0) {
                return Err(invalid("malformed number"));
            }
            value |= placed;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(invalid("malformed number"))
    }

    fn size(&mut self) -> Result<usize, SearchError> {
        usize::try_from(self.number()?).map_err(|_err| invalid("number too large"))
    }

    fn bytes(&mut self, len: usize) -> Result<&'a [u8], SearchError> {
        let (taken, rest) = self
            .0
            .split_at_checked(len)
            .ok_or_else(|| invalid("cut short"))?;
        self.0 = rest;
        Ok(taken)
    }

    const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TermPostings {
    pub(crate) doc_count: u32,
    pub(crate) start: u64,
    pub(crate) len: u64,
}

#[derive(Default)]
pub(crate) struct DictionaryWriter {
    index: Vec<u8>,
    blocks: Vec<u8>,
    block: Vec<u8>,
    first: String,
    last: Option<String>,
    block_postings: u64,
}

impl DictionaryWriter {
    pub(crate) fn push(
        &mut self,
        term: &str,
        doc_count: u32,
        postings_len: u64,
    ) -> Result<(), SearchError> {
        if term.is_empty() || term.len() > MAX_TERM_BYTES || doc_count == 0 || postings_len == 0 {
            return Err(invalid("empty or oversized term"));
        }
        if self.last.as_deref().is_some_and(|last| last >= term) {
            return Err(invalid("terms are not sorted"));
        }
        if self.block.len() >= BLOCK_BYTES {
            self.close_block();
        }
        let shared = if self.block.is_empty() {
            term.clone_into(&mut self.first);
            0
        } else {
            shared_prefix(self.last.as_deref().unwrap_or_default(), term)
        };
        let suffix = term.as_bytes().get(shared..).unwrap_or_default();
        put_size(shared, &mut self.block)?;
        put_size(suffix.len(), &mut self.block)?;
        self.block.extend_from_slice(suffix);
        put_number(u64::from(doc_count), &mut self.block);
        put_number(postings_len, &mut self.block);
        self.block_postings = self
            .block_postings
            .checked_add(postings_len)
            .ok_or_else(|| invalid("postings too large"))?;
        self.last = Some(term.to_owned());
        Ok(())
    }

    fn close_block(&mut self) {
        if self.block.is_empty() {
            return;
        }
        for size in [self.first.len(), self.block.len()] {
            put_number(u64::try_from(size).unwrap_or(u64::MAX), &mut self.index);
        }
        put_number(self.block_postings, &mut self.index);
        self.index.extend_from_slice(self.first.as_bytes());
        self.blocks.append(&mut self.block);
        self.block_postings = 0;
    }

    pub(crate) fn finish(mut self) -> (Vec<u8>, Vec<u8>) {
        self.close_block();
        (self.index, self.blocks)
    }
}

fn put_size(size: usize, out: &mut Vec<u8>) -> Result<(), SearchError> {
    put_number(
        u64::try_from(size).map_err(|_err| invalid("number too large"))?,
        out,
    );
    Ok(())
}

fn shared_prefix(before: &str, after: &str) -> usize {
    before
        .bytes()
        .zip(after.bytes())
        .take_while(|(a, b)| a == b)
        .count()
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DictionaryBlock {
    first: String,
    pub(crate) start: u64,
    pub(crate) len: u64,
    postings_start: u64,
    postings_len: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct DictionaryIndex {
    blocks: Vec<DictionaryBlock>,
}

impl DictionaryIndex {
    pub(crate) fn open(
        index: &[u8],
        blocks_len: u64,
        postings_len: u64,
    ) -> Result<Self, SearchError> {
        let mut reader = Reader(index);
        let mut blocks: Vec<DictionaryBlock> = Vec::new();
        let (mut start, mut postings_start) = (0_u64, 0_u64);
        while !reader.is_empty() {
            let first_len = reader.size()?;
            let (len, postings) = (reader.number()?, reader.number()?);
            let first = str::from_utf8(reader.bytes(first_len)?)
                .map_err(|_err| invalid("term is not text"))?;
            if first.is_empty()
                || len == 0
                || postings == 0
                || blocks.last().is_some_and(|block| *block.first >= *first)
            {
                return Err(invalid("malformed index entry"));
            }
            blocks.push(DictionaryBlock {
                first: first.to_owned(),
                start,
                len,
                postings_start,
                postings_len: postings,
            });
            start = start
                .checked_add(len)
                .ok_or_else(|| invalid("blocks too large"))?;
            postings_start = postings_start
                .checked_add(postings)
                .ok_or_else(|| invalid("postings too large"))?;
        }
        if start != blocks_len || postings_start != postings_len {
            return Err(invalid("blocks do not cover their section"));
        }
        Ok(Self { blocks })
    }

    pub(crate) fn block_for(&self, term: &str) -> Option<&DictionaryBlock> {
        let after = self.blocks.partition_point(|block| *block.first <= *term);
        self.blocks.get(after.checked_sub(1)?)
    }

    pub(crate) fn validate(&self, blocks: &[u8]) -> Result<(), SearchError> {
        let mut last: Option<Vec<u8>> = None;
        for block in &self.blocks {
            if last.is_some_and(|last| *last >= *block.first.as_bytes()) {
                return Err(invalid("blocks overlap"));
            }
            let bytes = usize::try_from(block.start)
                .ok()
                .zip(usize::try_from(block.len).ok())
                .and_then(|(start, len)| blocks.get(start..)?.get(..len))
                .ok_or_else(|| invalid("cut short"))?;
            let mut entries = block.entries(bytes);
            while entries.step()?.is_some() {
                str::from_utf8(&entries.term).map_err(|_err| invalid("term is not text"))?;
            }
            last = Some(entries.term);
        }
        Ok(())
    }
}

impl DictionaryBlock {
    const fn entries<'a>(&'a self, bytes: &'a [u8]) -> Entries<'a> {
        Entries {
            block: self,
            reader: Reader(bytes),
            term: Vec::new(),
            read: 0,
        }
    }

    pub(crate) fn find(
        &self,
        bytes: &[u8],
        term: &str,
    ) -> Result<Option<TermPostings>, SearchError> {
        let mut entries = self.entries(bytes);
        while let Some(postings) = entries.step()? {
            match entries.term.as_slice().cmp(term.as_bytes()) {
                Ordering::Less => {}
                Ordering::Equal => return Ok(Some(postings)),
                Ordering::Greater => return Ok(None),
            }
        }
        Ok(None)
    }
}

struct Entries<'a> {
    block: &'a DictionaryBlock,
    reader: Reader<'a>,
    term: Vec<u8>,
    read: u64,
}

impl Entries<'_> {
    fn step(&mut self) -> Result<Option<TermPostings>, SearchError> {
        if self.reader.is_empty() {
            return if self.read == self.block.postings_len {
                Ok(None)
            } else {
                Err(invalid("postings do not match the index"))
            };
        }
        let shared = self.reader.size()?;
        let suffix_len = self.reader.size()?;
        let suffix = self.reader.bytes(suffix_len)?;
        let replaced = self
            .term
            .get(shared..)
            .ok_or_else(|| invalid("prefix longer than the last term"))?;
        let ordered = match (replaced.first(), suffix.first()) {
            (Some(before), Some(after)) => before < after,
            (None, Some(_)) => true,
            (_, None) => false,
        };
        let opening = self.term.is_empty();
        if !ordered {
            return Err(invalid("terms are not sorted"));
        }
        self.term.truncate(shared);
        self.term.extend_from_slice(suffix);
        if opening && self.term != self.block.first.as_bytes() {
            return Err(invalid("block does not match the index"));
        }
        let doc_count = u32::try_from(self.reader.number()?)
            .ok()
            .filter(|count| *count > 0)
            .ok_or_else(|| invalid("malformed document count"))?;
        let len = self.reader.number()?;
        let start = self.block.postings_start.checked_add(self.read);
        let end = self.read.checked_add(len);
        let (Some(start), Some(end), true) = (start, end, len > 0) else {
            return Err(invalid("malformed postings length"));
        };
        if end > self.block.postings_len {
            return Err(invalid("postings do not match the index"));
        }
        self.read = end;
        Ok(Some(TermPostings {
            doc_count,
            start,
            len,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use hegel::generators as gs;

    use super::{DictionaryIndex, DictionaryWriter, TermPostings};
    use crate::hegel_support::{TestCase, cases};
    use crate::search::SearchError;

    type Terms = BTreeMap<String, (u32, u64)>;

    fn open(index: &[u8], blocks: &[u8], terms: &Terms) -> Result<DictionaryIndex, SearchError> {
        let postings = terms.values().map(|(_, len)| len).sum();
        let blocks_len = blocks.iter().fold(0_u64, |len, _| len.saturating_add(1));
        let index = DictionaryIndex::open(index, blocks_len, postings)?;
        index.validate(blocks)?;
        Ok(index)
    }

    fn look(
        index: &DictionaryIndex,
        blocks: &[u8],
        term: &str,
    ) -> Result<Option<TermPostings>, SearchError> {
        index.block_for(term).map_or(Ok(None), |block| {
            let start = usize::try_from(block.start).unwrap_or(usize::MAX);
            let len = usize::try_from(block.len).unwrap_or(usize::MAX);
            block.find(&blocks[start..][..len], term)
        })
    }

    #[hegel::test(cases(120))]
    fn the_dictionary_finds_exactly_the_terms_written(tc: TestCase) {
        let word = || {
            let stem = tc.draw(gs::sampled_from(vec![
                "a",
                "ab",
                "\u{645}\u{635}",
                "\u{e9}",
                "zz",
            ]));
            let tail = tc.draw(gs::integers::<u32>().min_value(0).max_value(300));
            let pad = tc.draw(gs::sampled_from(vec![0_usize, 0, 2_000]));
            format!("{stem}{tail}{}", "x".repeat(pad))
        };
        let count = tc.draw(gs::integers::<u32>().min_value(0).max_value(80));
        let terms: Terms = (0..count)
            .map(|_| {
                let docs = tc.draw(gs::integers::<u32>().min_value(1).max_value(u32::MAX));
                let len = tc.draw(gs::integers::<u64>().min_value(1).max_value(1 << 40));
                (word(), (docs, len))
            })
            .collect();
        let mut writer = DictionaryWriter::default();
        for (term, (docs, len)) in &terms {
            writer.push(term, *docs, *len).unwrap();
        }
        if let Some((last, _)) = terms.last_key_value() {
            assert!(writer.push(last, 1, 1).is_err());
        }
        let (index, blocks) = writer.finish();
        let opened = open(&index, &blocks, &terms).unwrap();
        let mut start = 0;
        for (term, (doc_count, len)) in &terms {
            let found = look(&opened, &blocks, term).unwrap();
            let wanted = TermPostings {
                doc_count: *doc_count,
                start,
                len: *len,
            };
            assert_eq!(found, Some(wanted));
            start = start.saturating_add(*len);
        }
        let other = word();
        assert_eq!(
            look(&opened, &blocks, &other).unwrap().is_some(),
            terms.contains_key(&other)
        );

        if blocks.is_empty() {
            return;
        }
        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(blocks.len().saturating_sub(1)),
        );
        let mut changed = blocks.clone();
        changed[at] ^= 1 << tc.draw(gs::integers::<u32>().min_value(0).max_value(7));
        if open(&index, &changed, &terms).is_ok() {
            let differs = terms.keys().any(|term| {
                look(&opened, &changed, term).ok() != look(&opened, &blocks, term).ok()
            });
            assert!(differs);
        }
        assert!(open(&index, &blocks[..blocks.len().saturating_sub(1)], &terms).is_err());
        assert!(open(&index[1..], &blocks, &terms).is_err());
    }
}
