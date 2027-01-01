use std::ops::Range;

use transparency_sha2::{Digest as _, Sha256};

use super::dictionary::DictionaryIndex;
use super::documents::DocumentTable;
use super::packed_writer::{encode_packed, filter_key};
use super::posting_list::PostingList;
#[cfg(test)]
use super::ranking::LoadedList;
use super::segment::is_valid_segment_id;
use super::stored_text::StoredIndex;
use super::types::{AnalyzerPin, EmbeddingPin, SearchDocument, SearchError, VectorMetric};
use super::wire::{Reader, put_number, put_size};

pub(crate) const PACKED_MAGIC: &[u8; 4] = b"NSG3";
pub(crate) const PAGE_BYTES: usize = 65_536;

const PREFIX_LEN: usize = 8;
const DIGEST_LEN: usize = 32;
const SECTIONS: usize = 14;

fn invalid(what: &str) -> SearchError {
    SearchError::InvalidSegment(format!("packed segment: {what}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Documents,
    StoredIndex,
    TermIndex,
    FilterIndex,
    TrigramIndex,
    VectorPlaces,
    Terms,
    Filters,
    Trigrams,
    TermPostings,
    FilterPostings,
    TrigramPostings,
    Vectors,
    Stored,
}

const ORDER: [Section; SECTIONS] = [
    Section::Documents,
    Section::StoredIndex,
    Section::TermIndex,
    Section::FilterIndex,
    Section::TrigramIndex,
    Section::VectorPlaces,
    Section::Terms,
    Section::Filters,
    Section::Trigrams,
    Section::TermPostings,
    Section::FilterPostings,
    Section::TrigramPostings,
    Section::Vectors,
    Section::Stored,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keyed {
    Terms,
    Filters,
    Trigrams,
}

impl Keyed {
    const fn sections(self) -> (Section, Section, Section) {
        match self {
            Self::Terms => (Section::TermIndex, Section::Terms, Section::TermPostings),
            Self::Filters => (
                Section::FilterIndex,
                Section::Filters,
                Section::FilterPostings,
            ),
            Self::Trigrams => (
                Section::TrigramIndex,
                Section::Trigrams,
                Section::TrigramPostings,
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PackedHeader {
    pub(crate) segment_id: String,
    pub(crate) analyzer: AnalyzerPin,
    pub(crate) embedding: Option<EmbeddingPin>,
    pub(crate) doc_count: u32,
    sections: Vec<Range<usize>>,
    pages: Vec<[u8; DIGEST_LEN]>,
}

pub(super) fn encode_header(
    segment_id: &str,
    analyzer: &AnalyzerPin,
    embedding: Option<&EmbeddingPin>,
    doc_count: usize,
    body: &[Vec<u8>; SECTIONS],
) -> Result<Vec<u8>, SearchError> {
    let mut header = Vec::new();
    put_number(0, &mut header);
    for (text, number) in [(segment_id, None), (&analyzer.name, Some(analyzer.version))] {
        put_size(text.len(), &mut header)?;
        header.extend_from_slice(text.as_bytes());
        if let Some(number) = number {
            put_number(u64::from(number), &mut header);
        }
    }
    put_size(usize::from(embedding.is_some()), &mut header)?;
    if let Some(pin) = embedding {
        put_size(pin.model_id.len(), &mut header)?;
        header.extend_from_slice(pin.model_id.as_bytes());
        put_number(u64::from(pin.dims), &mut header);
        put_number(
            match pin.metric {
                VectorMetric::Cosine => 0,
                VectorMetric::DotProduct => 1,
            },
            &mut header,
        );
    }
    put_size(doc_count, &mut header)?;
    for section in body {
        put_size(section.len(), &mut header)?;
    }
    for page in body.concat().chunks(PAGE_BYTES) {
        header.extend_from_slice(&Sha256::digest(page));
    }
    let len = u32::try_from(header.len()).map_err(|_err| invalid("header too large"))?;
    let mut out = PACKED_MAGIC.to_vec();
    out.extend_from_slice(&len.to_be_bytes());
    out.append(&mut header);
    Ok(out)
}

impl PackedHeader {
    pub(crate) fn open(bytes: &[u8]) -> Result<Self, SearchError> {
        let (prefix, header) = bytes
            .split_at_checked(PREFIX_LEN)
            .ok_or_else(|| invalid("cut short"))?;
        let len = u32::try_from(header.len()).map_err(|_err| invalid("header too large"))?;
        if prefix != [PACKED_MAGIC.as_slice(), &len.to_be_bytes()].concat() {
            return Err(invalid("wrong prefix"));
        }
        let mut reader = Reader(header);
        if reader.number()? != 0 {
            return Err(invalid("unknown codec"));
        }
        let segment_id = reader.text()?.to_owned();
        if !is_valid_segment_id(&segment_id) {
            return Err(invalid("unsafe segment id"));
        }
        let analyzer = AnalyzerPin {
            name: reader.text()?.to_owned(),
            version: reader.narrow()?,
        };
        let embedding = match reader.number()? {
            0 => None,
            1 => Some(EmbeddingPin {
                model_id: reader.text()?.to_owned(),
                dims: reader.narrow()?,
                metric: match reader.number()? {
                    0 => VectorMetric::Cosine,
                    1 => VectorMetric::DotProduct,
                    _ => return Err(invalid("unknown metric")),
                },
            }),
            _ => return Err(invalid("malformed embedding pin")),
        };
        if embedding.as_ref().is_some_and(|pin| pin.dims == 0) {
            return Err(SearchError::ZeroDimension);
        }
        let doc_count = reader.narrow()?;
        let mut cursor = bytes.len();
        let sections = ORDER
            .iter()
            .map(|_| {
                let start = cursor;
                cursor = start
                    .checked_add(reader.size()?)
                    .ok_or_else(|| invalid("section too large"))?;
                Ok(start..cursor)
            })
            .collect::<Result<Vec<_>, SearchError>>()?;
        let (pages, rest) = reader.0.as_chunks::<DIGEST_LEN>();
        let body = cursor.saturating_sub(bytes.len());
        if !rest.is_empty() || pages.len() != body.div_ceil(PAGE_BYTES) {
            return Err(invalid("pages do not cover the segment"));
        }
        Ok(Self {
            segment_id,
            analyzer,
            embedding,
            doc_count,
            sections,
            pages: pages.to_vec(),
        })
    }

    pub(crate) fn section(&self, section: Section) -> Range<usize> {
        ORDER
            .iter()
            .zip(&self.sections)
            .find(|(here, _)| **here == section)
            .map_or(0..0, |(_, range)| range.clone())
    }

    const fn body_start(&self) -> usize {
        match self.sections.as_slice() {
            [first, ..] => first.start,
            [] => 0,
        }
    }

    pub(crate) fn total_len(&self) -> usize {
        self.sections.last().map_or(0, |last| last.end)
    }

    pub(crate) fn pages_for(&self, range: &Range<usize>) -> Range<usize> {
        let start = range.start.saturating_sub(self.body_start());
        let end = range.end.saturating_sub(self.body_start());
        let last = end.div_ceil(PAGE_BYTES);
        (start / PAGE_BYTES).min(last)..last
    }

    pub(crate) fn page_range(&self, page: usize) -> Range<usize> {
        let edge = |page: usize| {
            page.saturating_mul(PAGE_BYTES)
                .saturating_add(self.body_start())
                .min(self.total_len())
        };
        edge(page)..edge(page.saturating_add(1))
    }

    pub(crate) fn check_page(&self, page: usize, bytes: &[u8]) -> Result<(), SearchError> {
        let expected = self
            .pages
            .get(page)
            .ok_or_else(|| SearchError::MissingBlock(format!("page {page}")))?;
        let actual = Sha256::digest(bytes);
        if bytes.len() != self.page_range(page).len() || *expected != *actual {
            return Err(SearchError::DigestMismatch {
                label: format!("page {page}"),
                expected: hex::encode(expected),
                actual: hex::encode(actual),
            });
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) struct PackedSegment {
    bytes: Vec<u8>,
    header: PackedHeader,
    documents: DocumentTable,
    stored: StoredIndex,
}

impl PackedSegment {
    pub(crate) fn open(bytes: Vec<u8>) -> Result<Self, SearchError> {
        let len = bytes
            .get(size_of::<u32>()..)
            .and_then(<[u8]>::first_chunk)
            .map(|len| u32::from_be_bytes(*len))
            .and_then(|len| usize::try_from(len).ok())
            .and_then(|len| len.checked_add(PREFIX_LEN))
            .ok_or_else(|| invalid("cut short"))?;
        let header = PackedHeader::open(bytes.get(..len).ok_or_else(|| invalid("cut short"))?)?;
        if header.total_len() != bytes.len() {
            return Err(invalid("wrong length"));
        }
        for page in 0..header.pages.len() {
            header.check_page(page, slice(&bytes, header.page_range(page))?)?;
        }
        let documents = DocumentTable::open(slice(&bytes, header.section(Section::Documents))?)?;
        if u32::try_from(documents.len()) != Ok(header.doc_count) {
            return Err(invalid("wrong document count"));
        }
        let stored = StoredIndex::open(
            slice(&bytes, header.section(Section::StoredIndex))?,
            u64::try_from(header.section(Section::Stored).len())
                .map_err(|_err| invalid("section too large"))?,
            documents.len(),
        )?;
        Ok(Self {
            bytes,
            header,
            documents,
            stored,
        })
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) const fn header(&self) -> &PackedHeader {
        &self.header
    }

    pub(crate) const fn documents(&self) -> &DocumentTable {
        &self.documents
    }

    fn section(&self, section: Section) -> Result<&[u8], SearchError> {
        slice(&self.bytes, self.header.section(section))
    }

    pub(crate) fn list(
        &self,
        keyed: Keyed,
        key: &str,
    ) -> Result<Option<(PostingList, &[u8])>, SearchError> {
        let (index, blocks, postings) = keyed.sections();
        let (blocks, postings) = (self.section(blocks)?, self.section(postings)?);
        let len =
            |bytes: &[u8]| u64::try_from(bytes.len()).map_err(|_err| invalid("section too large"));
        let index = DictionaryIndex::open(self.section(index)?, len(blocks)?, len(postings)?)?;
        let Some(block) = index.block_for(key) else {
            return Ok(None);
        };
        let Some(found) = block.find(part(blocks, block.start, block.len)?, key)? else {
            return Ok(None);
        };
        let bytes = part(postings, found.start, found.len)?;
        let list = PostingList::open(
            bytes,
            found.doc_count,
            keyed == Keyed::Terms,
            self.header.doc_count,
        )?;
        Ok(Some((list, bytes)))
    }

    #[cfg(test)]
    pub(crate) fn terms(&self, term: &str) -> Result<Option<LoadedList>, SearchError> {
        let Some((list, bytes)) = self.list(Keyed::Terms, term)? else {
            return Ok(None);
        };
        let count = list.spans().iter().map(|span| span.count).sum::<usize>();
        let count = u32::try_from(count).map_err(|_err| invalid("too many documents"))?;
        LoadedList::load(
            bytes.into(),
            0..bytes.len(),
            count,
            true,
            self.header.doc_count,
        )
        .map(Some)
    }

    pub(crate) fn filter(
        &self,
        field: &str,
        value: &str,
    ) -> Result<Option<(PostingList, &[u8])>, SearchError> {
        self.list(Keyed::Filters, &filter_key(field, value))
    }

    pub(crate) fn source(&self) -> Result<Vec<SearchDocument>, SearchError> {
        let stored = self.section(Section::Stored)?;
        let mut fields = Vec::with_capacity(self.documents.len());
        for block in self.stored.blocks() {
            let bytes = part(stored, block.start, block.len)?;
            fields.append(&mut self.stored.read(block, bytes, self.documents.doc_ids())?);
        }
        let mut docs: Vec<SearchDocument> = self
            .documents
            .rows()
            .zip(fields)
            .map(|(row, fields)| SearchDocument {
                doc_id: row.doc_id,
                object_type: row.object_type.to_owned(),
                object_id: row.object_id.to_owned(),
                version: row.version,
                commit_seq: row.commit_seq,
                text_fields: fields.text_fields,
                filter_fields: fields.filter_fields,
                embedding: None,
            })
            .collect();
        for (place, vector) in self.vectors()? {
            docs.get_mut(place)
                .ok_or_else(|| invalid("vector outside the segment"))?
                .embedding = Some(vector);
        }
        Ok(docs)
    }

    pub(crate) fn vectors(&self) -> Result<Vec<(usize, Vec<f32>)>, SearchError> {
        let (numbers, rest) = self.section(Section::Vectors)?.as_chunks();
        let dims = self
            .header
            .embedding
            .as_ref()
            .and_then(|pin| usize::try_from(pin.dims).ok())
            .unwrap_or(1);
        let count = numbers.len().checked_div(dims).unwrap_or(0);
        let mut reader = Reader(self.section(Section::VectorPlaces)?);
        let places = reader.column(count)?;
        if !reader.is_empty() || !rest.is_empty() || count.checked_mul(dims) != Some(numbers.len())
        {
            return Err(invalid("vectors do not cover their section"));
        }
        places
            .into_iter()
            .zip(numbers.chunks_exact(dims))
            .map(|(place, vector)| {
                let vector = vector.iter().copied().map(f32::from_le_bytes).collect();
                usize::try_from(place)
                    .map(|place| (place, vector))
                    .map_err(|_err| invalid("vector outside the segment"))
            })
            .collect()
    }

    pub(crate) fn validate(&self) -> Result<(), SearchError> {
        let again = encode_packed(
            &self.header.segment_id,
            &self.header.analyzer,
            self.header.embedding.as_ref(),
            &self.source()?,
            true,
        )?;
        if again == self.bytes {
            Ok(())
        } else {
            Err(invalid("index does not match the stored documents"))
        }
    }
}

fn slice(bytes: &[u8], range: Range<usize>) -> Result<&[u8], SearchError> {
    bytes.get(range).ok_or_else(|| invalid("cut short"))
}

fn part(bytes: &[u8], start: u64, len: u64) -> Result<&[u8], SearchError> {
    usize::try_from(start)
        .ok()
        .zip(usize::try_from(len).ok())
        .and_then(|(start, len)| bytes.get(start..)?.get(..len))
        .ok_or_else(|| invalid("cut short"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Range;

    use hegel::generators as gs;
    use transparency_sha2::{Digest as _, Sha256};

    use super::{DIGEST_LEN, Keyed, PAGE_BYTES, PackedSegment};
    use crate::hegel_support::{TestCase, cases};
    use crate::search::packed_writer::encode_packed;
    use crate::search::postings::BLOCK_LEN;
    use crate::search::segment::{PostingEntry, index_doc_text};
    use crate::search::{AnalyzerPin, EmbeddingPin, SearchDocument, VectorMetric};

    fn document(tc: &TestCase, doc_id: u32) -> SearchDocument {
        let word = || {
            tc.draw(gs::sampled_from(vec![
                "alpha",
                "beta",
                "\u{645}\u{635}\u{631}",
            ]))
        };
        let pick = |most: u32| tc.draw(gs::integers::<u32>().min_value(0).max_value(most));
        let text = format!(
            "common {}{}",
            format!("{} ", word()).repeat(usize::try_from(pick(3)).unwrap()),
            pick(40)
        );
        SearchDocument {
            doc_id,
            object_type: ["Case", "Invoice"][usize::from(pick(1) == 1)].to_owned(),
            object_id: format!("{}-{}", word(), pick(200)),
            version: u64::from(pick(3)),
            commit_seq: u64::from(pick(1_000)),
            text_fields: BTreeMap::from([("body".to_owned(), text)]),
            filter_fields: BTreeMap::from([("state".to_owned(), word().to_owned())]),
            embedding: (pick(1) == 1).then(|| vec![1.0, -2.0, f32::from(pick(9) < 5)]),
        }
    }

    fn sorted(mut docs: Vec<SearchDocument>) -> Vec<SearchDocument> {
        docs.sort_by(|a, b| {
            (&a.object_type, &a.object_id, a.doc_id).cmp(&(&b.object_type, &b.object_id, b.doc_id))
        });
        docs
    }

    fn entries(segment: &PackedSegment, keyed: Keyed, key: &str) -> Vec<PostingEntry> {
        let Some((list, bytes)) = segment.list(keyed, key).unwrap() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (at, span) in list.spans().iter().enumerate() {
            let (mut places, mut counts) = ([0; BLOCK_LEN], [0; BLOCK_LEN]);
            let places = list.ordinals(bytes, at, &mut places).unwrap();
            let counts = if keyed == Keyed::Terms {
                list.frequencies(bytes, at, &mut counts).unwrap()
            } else {
                &counts[..places.len()]
            };
            for (doc_id, tf) in places.iter().zip(counts) {
                let doc_len = segment.documents().row(usize::try_from(*doc_id).unwrap());
                assert!(span.max_tf >= *tf && span.min_doc_len <= doc_len.unwrap().doc_len);
                out.push(PostingEntry {
                    doc_id: *doc_id,
                    tf: *tf,
                });
            }
        }
        out
    }

    fn reseal(bytes: &[u8], body: Range<usize>) -> Vec<u8> {
        let pages: Vec<u8> = bytes[body.clone()]
            .chunks(PAGE_BYTES)
            .flat_map(|page| Sha256::digest(page).to_vec())
            .collect();
        let digests = body.start.saturating_sub(pages.len());
        assert!(pages.len().is_multiple_of(DIGEST_LEN));
        [&bytes[..digests], &pages, &bytes[body]].concat()
    }

    #[hegel::test(cases(60))]
    fn a_packed_segment_holds_exactly_what_was_indexed(tc: TestCase) {
        let most = tc.draw(gs::sampled_from(vec![0_u32, 1, 30, 300]));
        let count = tc.draw(gs::integers::<u32>().min_value(0).max_value(most));
        let docs: Vec<_> = (0..count)
            .map(|at| document(&tc, at.wrapping_mul(0x9E37_79B1)))
            .collect();
        let pin = EmbeddingPin {
            model_id: "model".to_owned(),
            dims: 3,
            metric: VectorMetric::DotProduct,
        };
        let analyzer = AnalyzerPin::default();
        let bytes = encode_packed("segment", &analyzer, Some(&pin), &docs, false).unwrap();
        let segment = PackedSegment::open(bytes.clone()).unwrap();
        segment.validate().unwrap();
        let docs = sorted(docs);
        assert_eq!(segment.source().unwrap(), docs);
        assert_eq!(segment.header().embedding.as_ref(), Some(&pin));

        let (mut terms, mut trigrams) = (BTreeMap::new(), BTreeMap::new());
        for (ordinal, doc) in (0..).zip(&docs) {
            index_doc_text(doc, ordinal, &mut terms, &mut trigrams);
        }
        for (term, wanted) in &terms {
            assert_eq!(&entries(&segment, Keyed::Terms, term), wanted);
        }
        for (trigram, wanted) in &trigrams {
            let found = entries(&segment, Keyed::Trigrams, trigram);
            assert!(found.iter().map(|entry| &entry.doc_id).eq(wanted));
        }
        for state in ["alpha", "beta", "missing"] {
            let wanted = docs
                .iter()
                .filter(|doc| doc.filter_fields["state"] == state);
            let found = segment.filter("state", state).unwrap();
            let found = found.map_or(0, |(list, _)| list.spans().iter().map(|s| s.count).sum());
            assert_eq!(found, wanted.count());
        }
        assert_eq!(entries(&segment, Keyed::Terms, "absent"), vec![]);

        let at = tc.draw(
            gs::integers::<usize>()
                .min_value(0)
                .max_value(bytes.len().saturating_sub(1)),
        );
        let mut changed = bytes.clone();
        changed[at] ^= 1 << tc.draw(gs::integers::<u32>().min_value(0).max_value(7));
        let body = segment.header().body_start()..bytes.len();
        if body.contains(&at) {
            assert!(PackedSegment::open(changed.clone()).is_err());
            let resealed = PackedSegment::open(reseal(&changed, body));
            if let Ok(resealed) = resealed
                && resealed.validate().is_ok()
            {
                assert_ne!(resealed.source().unwrap(), docs);
            }
        }
        assert!(PackedSegment::open(bytes[..at].to_vec()).is_err());
    }
}
