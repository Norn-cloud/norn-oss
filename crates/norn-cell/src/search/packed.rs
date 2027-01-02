use std::ops::Range;

use transparency_sha2::{Digest as _, Sha256};

use super::dictionary::DictionaryIndex;
use super::documents::DocumentTable;
use super::packed_writer::encode_packed;
#[cfg(test)]
use super::ranking::LoadedList;
use super::segment::is_valid_segment_id;
use super::stored_text::StoredIndex;
use super::types::{AnalyzerPin, EmbeddingPin, SearchDocument, SearchError, VectorMetric};
use super::wire::{Reader, put_number, put_size};

pub(crate) const PACKED_MAGIC: &[u8; 4] = b"NSG3";
pub(crate) const PAGE_BYTES: usize = 65_536;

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
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Terms => "term",
            Self::Filters => "filter",
            Self::Trigrams => "trigram",
        }
    }

    pub(crate) const fn index(self) -> Section {
        match self {
            Self::Terms => Section::TermIndex,
            Self::Filters => Section::FilterIndex,
            Self::Trigrams => Section::TrigramIndex,
        }
    }

    pub(crate) const fn blocks(self) -> Section {
        match self {
            Self::Terms => Section::Terms,
            Self::Filters => Section::Filters,
            Self::Trigrams => Section::Trigrams,
        }
    }

    pub(crate) const fn postings(self) -> Section {
        match self {
            Self::Terms => Section::TermPostings,
            Self::Filters => Section::FilterPostings,
            Self::Trigrams => Section::TrigramPostings,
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
    pub(crate) const PREFIX_LEN: usize = 8;

    pub(crate) fn size(&self) -> usize {
        let model = self.embedding.as_ref().map_or(0, |pin| pin.model_id.len());
        size_of_val(self.pages.as_slice())
            .saturating_add(size_of_val(self.sections.as_slice()))
            .saturating_add(self.segment_id.len())
            .saturating_add(self.analyzer.name.len())
            .saturating_add(model)
    }

    pub(crate) fn open(bytes: &[u8]) -> Result<Self, SearchError> {
        let (prefix, header) = bytes
            .split_at_checked(Self::PREFIX_LEN)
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

    pub(crate) fn len_in(bytes: &[u8]) -> Result<usize, SearchError> {
        bytes
            .get(size_of::<u32>()..)
            .and_then(<[u8]>::first_chunk)
            .map(|len| u32::from_be_bytes(*len))
            .and_then(|len| usize::try_from(len).ok())
            .and_then(|len| len.checked_add(Self::PREFIX_LEN))
            .ok_or_else(|| invalid("cut short"))
    }

    pub(crate) fn within(
        &self,
        section: Section,
        start: u64,
        len: u64,
    ) -> Result<Range<usize>, SearchError> {
        let section = self.section(section);
        let start = usize::try_from(start)
            .ok()
            .and_then(|start| section.start.checked_add(start));
        let end = usize::try_from(len)
            .ok()
            .and_then(|len| start?.checked_add(len));
        match (start, end) {
            (Some(start), Some(end)) if end <= section.end => Ok(start..end),
            _ => Err(invalid("cut short")),
        }
    }

    pub(crate) fn front_range(&self) -> Range<usize> {
        self.body_start()..self.section(Section::VectorPlaces).end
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
pub(crate) struct PackedFront {
    documents: DocumentTable,
    stored: StoredIndex,
    indexes: [DictionaryIndex; 3],
    vector_places: Vec<u32>,
    vector_dims: usize,
}

impl PackedFront {
    pub(crate) fn open(header: &PackedHeader, bytes: &[u8]) -> Result<Self, SearchError> {
        let start = header.front_range().start;
        let part = |section: Section| {
            let range = header.section(section);
            let inside = range
                .start
                .checked_sub(start)
                .zip(range.end.checked_sub(start));
            inside
                .and_then(|(from, to)| bytes.get(from..to))
                .ok_or_else(|| invalid("cut short"))
        };
        let len = |section: Section| {
            u64::try_from(header.section(section).len())
                .map_err(|_err| invalid("section too large"))
        };
        let documents = DocumentTable::open(part(Section::Documents)?)?;
        if u32::try_from(documents.len()) != Ok(header.doc_count) {
            return Err(invalid("wrong document count"));
        }
        let index = |keyed: Keyed| {
            DictionaryIndex::open(
                part(keyed.index())?,
                len(keyed.blocks())?,
                len(keyed.postings())?,
            )
        };
        let vectors_len = header.section(Section::Vectors).len();
        let (vector_dims, count) = if let Some(pin) = &header.embedding {
            let dims =
                usize::try_from(pin.dims).map_err(|_err| invalid("vector dimensions too large"))?;
            let count = dims
                .checked_mul(size_of::<f32>())
                .filter(|each| *each > 0 && vectors_len.is_multiple_of(*each))
                .and_then(|each| vectors_len.checked_div(each))
                .filter(|count| *count <= documents.len())
                .ok_or_else(|| invalid("vectors do not fit their documents"))?;
            (dims, count)
        } else {
            if vectors_len != 0 {
                return Err(SearchError::MissingEmbeddingPin);
            }
            (0, 0)
        };
        let mut reader = Reader(part(Section::VectorPlaces)?);
        let vector_places = reader.narrow_column(count)?;
        let sorted = vector_places.is_sorted_by(|before, after| before < after);
        let inside = vector_places
            .last()
            .is_none_or(|last| *last < header.doc_count);
        if !reader.is_empty() || !sorted || !inside {
            return Err(invalid("malformed vector places"));
        }
        if header.embedding.is_none() && !vector_places.is_empty() {
            return Err(SearchError::MissingEmbeddingPin);
        }
        Ok(Self {
            stored: StoredIndex::open(
                part(Section::StoredIndex)?,
                len(Section::Stored)?,
                documents.len(),
            )?,
            documents,
            indexes: [
                index(Keyed::Terms)?,
                index(Keyed::Filters)?,
                index(Keyed::Trigrams)?,
            ],
            vector_places,
            vector_dims,
        })
    }

    pub(crate) const fn documents(&self) -> &DocumentTable {
        &self.documents
    }

    pub(crate) const fn stored(&self) -> &StoredIndex {
        &self.stored
    }

    pub(crate) const fn index(&self, keyed: Keyed) -> &DictionaryIndex {
        let [terms, filters, trigrams] = &self.indexes;
        match keyed {
            Keyed::Terms => terms,
            Keyed::Filters => filters,
            Keyed::Trigrams => trigrams,
        }
    }

    pub(crate) fn vectors(&self, bytes: &[u8]) -> Result<Vec<(usize, Vec<f32>)>, SearchError> {
        if self.vector_places.is_empty() {
            if !bytes.is_empty() {
                return Err(invalid("vectors do not cover their section"));
            }
            return Ok(Vec::new());
        }
        let (numbers, rest) = bytes.as_chunks();
        let covered = self.vector_places.len().checked_mul(self.vector_dims);
        if self.vector_dims == 0 || !rest.is_empty() || covered != Some(numbers.len()) {
            return Err(invalid("vectors do not cover their section"));
        }
        self.vector_places
            .iter()
            .zip(numbers.chunks_exact(self.vector_dims))
            .map(|(place, vector)| {
                let vector = vector.iter().copied().map(f32::from_le_bytes).collect();
                usize::try_from(*place)
                    .map(|place| (place, vector))
                    .map_err(|_err| invalid("vector outside the segment"))
            })
            .collect()
    }

    pub(crate) fn size(&self) -> usize {
        self.indexes
            .iter()
            .map(DictionaryIndex::size)
            .fold(self.documents.size(), usize::saturating_add)
            .saturating_add(self.stored.size())
            .saturating_add(size_of_val(self.vector_places.as_slice()))
    }
}

#[derive(Debug)]
pub(crate) struct PackedSegment {
    bytes: Vec<u8>,
    header: PackedHeader,
    front: PackedFront,
}

impl PackedSegment {
    pub(crate) fn open(bytes: Vec<u8>) -> Result<Self, SearchError> {
        let header_len = PackedHeader::len_in(&bytes)?;
        let header = PackedHeader::open(slice(&bytes, 0..header_len)?)?;
        if header.total_len() != bytes.len() {
            return Err(invalid("wrong length"));
        }
        for page in 0..header.pages.len() {
            header.check_page(page, slice(&bytes, header.page_range(page))?)?;
        }
        let front = PackedFront::open(&header, slice(&bytes, header.front_range())?)?;
        Ok(Self {
            bytes,
            header,
            front,
        })
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub(crate) const fn header(&self) -> &PackedHeader {
        &self.header
    }

    pub(crate) fn source(&self) -> Result<Vec<SearchDocument>, SearchError> {
        let documents = &self.front.documents;
        let mut fields = Vec::with_capacity(documents.len());
        for block in self.front.stored.blocks() {
            let range = self
                .header
                .within(Section::Stored, block.start, block.len)?;
            let bytes = slice(&self.bytes, range)?;
            fields.append(&mut self.front.stored.read(block, bytes, documents.doc_ids())?);
        }
        let mut docs: Vec<SearchDocument> = documents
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
        let vectors = slice(&self.bytes, self.header.section(Section::Vectors))?;
        for (place, vector) in self.front.vectors(vectors)? {
            docs.get_mut(place)
                .ok_or_else(|| invalid("vector outside the segment"))?
                .embedding = Some(vector);
        }
        Ok(docs)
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

    #[cfg(test)]
    pub(crate) const fn documents(&self) -> &DocumentTable {
        &self.front.documents
    }

    #[cfg(test)]
    pub(crate) fn list(&self, keyed: Keyed, key: &str) -> Option<(LoadedList, u32)> {
        let block = self.front.index(keyed).block_for(key)?;
        let range = self.header.within(keyed.blocks(), block.start, block.len);
        let found = block.find(&self.bytes[range.unwrap()], key).unwrap()?;
        let range = self.header.within(keyed.postings(), found.start, found.len);
        let doc_lens = (keyed == Keyed::Terms).then(|| self.front.documents.doc_lens());
        let list = LoadedList::load(
            &self.bytes[range.unwrap()],
            found.doc_count,
            doc_lens,
            self.header.doc_count,
        );
        Some((list.unwrap(), found.doc_count))
    }
}

fn slice(bytes: &[u8], range: Range<usize>) -> Result<&[u8], SearchError> {
    bytes.get(range).ok_or_else(|| invalid("cut short"))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::ops::Range;

    use hegel::generators as gs;
    use transparency_sha2::{Digest as _, Sha256};

    use super::{DIGEST_LEN, Keyed, PAGE_BYTES, PackedSegment};
    use crate::hegel_support::{TestCase, cases};
    use crate::search::packed_writer::{encode_packed, filter_key};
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
        let Some((list, count)) = segment.list(keyed, key) else {
            return Vec::new();
        };
        let entries = list.entries(segment.documents().doc_lens()).unwrap();
        assert_eq!(u32::try_from(entries.len()), Ok(count));
        entries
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
            let found = entries(&segment, Keyed::Filters, &filter_key("state", state));
            assert_eq!(found.len(), wanted.count());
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
