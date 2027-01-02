use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;
use std::sync::Arc;

use super::analyzer::extract_trigrams;
use super::doc_bits::{CorpusStats, DocBits};
use super::manifest::SearchManifest;
use super::packed::Keyed;
use super::packed_writer::filter_key;
use super::ranking::{LoadedList, RankSegment, RankTerm, rank};
use super::revision_core::LiveDocRef;
use super::scoring::{
    AuthorizedCorpus, canonical_query_terms, extract_snippet, rrf_fuse, score_vectors_exact,
    trigram_candidates, validate_and_prepare_vector, verify_trigram_matches,
};
use super::segment::{
    DocMetaBlock, DocMetaEntry, FilterColBlock, StoredDocFields, StoredVectorEntry, VectorBlock,
};
use super::segment_reader::{OpenSegment, SegmentHost};
use super::store::resolve_live_doc_refs;
use super::types::{
    Correction, EmbeddingPin, FilterPredicate, SearchDocument, SearchError, SearchHit, SearchMode,
    SearchQuery, SearchResponse, VisibilitySet,
};
use super::typos::Speller;
use super::visibility_core::prefers_spelling;

const LARGEST_KEY_BATCH: usize = 1 << 20;
const MOST_WORDS_LOOKED_UP: usize = 32;
const MOST_KEYS_AT_ONCE: usize = 256;

type Key = (String, String);
type Place = (usize, u32);
type Filters = Vec<BTreeMap<String, FilterColBlock>>;

#[derive(Debug)]
pub struct SearchSnapshot<'a> {
    manifest: &'a SearchManifest,
    sha256: String,
    segments: Vec<Arc<OpenSegment>>,
}

#[derive(Debug)]
pub struct ReadableRecords<V> {
    visibility: V,
    manifest_sha256: String,
    allowed: Vec<DocBits>,
}

impl<V> ReadableRecords<V> {
    #[must_use]
    pub fn size(&self) -> usize {
        let rows = self.allowed.capacity().saturating_mul(size_of::<DocBits>());
        self.allowed
            .iter()
            .map(DocBits::size)
            .fold(rows, usize::saturating_add)
            .saturating_add(self.manifest_sha256.capacity())
    }
}

#[derive(Debug, Default)]
struct Found {
    hits: Vec<SearchHit>,
    places: BTreeMap<Key, Place>,
    total: u64,
    skipped: u64,
    corrections: Vec<Correction>,
}

fn key_of(hit: &SearchHit) -> Key {
    (hit.object_type.clone(), hit.object_id.clone())
}

fn count(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

fn build_corpus(
    metas: &[DocMetaBlock],
    filter_blocks: &Filters,
    tombstones: &BTreeMap<Key, u64>,
    visibility: &VisibilitySet,
    query: &SearchQuery,
) -> AuthorizedCorpus {
    let metas: Vec<&DocMetaBlock> = metas.iter().collect();
    let filter_refs: Vec<BTreeMap<String, &FilterColBlock>> = filter_blocks
        .iter()
        .map(|map| map.iter().map(|(k, v)| (k.clone(), v)).collect())
        .collect();
    AuthorizedCorpus::resolve(&metas, &filter_refs, tombstones, visibility, query)
}

impl<'a> SearchSnapshot<'a> {
    pub async fn open<H: SegmentHost>(
        host: &H,
        manifest: &'a SearchManifest,
    ) -> Result<Self, SearchError> {
        manifest.validate()?;
        let mut segments = Vec::with_capacity(manifest.segments.len());
        for entry in &manifest.segments {
            let segment = OpenSegment::open(host, entry).await?;
            let header = segment.header();
            if header.analyzer != manifest.analyzer || header.embedding != manifest.embedding {
                return Err(SearchError::PinMismatch(format!(
                    "segment `{}` pin mismatch against manifest",
                    entry.segment_id
                )));
            }
            segments.push(segment);
        }
        Ok(Self {
            manifest,
            sha256: manifest.sha256()?,
            segments,
        })
    }

    pub(super) fn metas(&self) -> Vec<DocMetaBlock> {
        self.segments
            .iter()
            .map(|segment| DocMetaBlock {
                docs: segment
                    .front()
                    .documents()
                    .rows()
                    .map(|row| DocMetaEntry {
                        doc_id: row.doc_id,
                        object_type: row.object_type.to_owned(),
                        object_id: row.object_id.to_owned(),
                        version: row.version,
                        commit_seq: row.commit_seq,
                        doc_len: row.doc_len,
                    })
                    .collect(),
            })
            .collect()
    }

    #[must_use]
    pub fn live_records(&self) -> BTreeMap<(String, String), LiveDocRef> {
        resolve_live_doc_refs(&self.segments, self.manifest)
    }

    #[must_use]
    pub fn readable<V: Deref<Target = VisibilitySet>>(&self, visibility: V) -> ReadableRecords<V> {
        let whole_records = SearchQuery {
            mode: SearchMode::Bm25Wand,
            text: None,
            vector: None,
            substring: None,
            filters: Vec::new(),
            top_k: 0,
            include_snippets: false,
            fix_typos: false,
        };
        let corpus = build_corpus(
            &self.metas(),
            &Filters::new(),
            &self.manifest.tombstones,
            &visibility,
            &whole_records,
        );
        let mut allowed: Vec<DocBits> = self
            .segments
            .iter()
            .map(|segment| DocBits::new(segment.front().documents().len()))
            .collect();
        for (segment, doc_id) in corpus.by_location.keys() {
            let ordinal = self
                .segments
                .get(*segment)
                .and_then(|segment| segment.front().documents().ordinal_of(*doc_id));
            if let Some((bits, ordinal)) = allowed.get_mut(*segment).zip(ordinal) {
                bits.set(ordinal);
            }
        }
        ReadableRecords {
            visibility,
            manifest_sha256: self.sha256.clone(),
            allowed,
        }
    }

    pub async fn stored_fields<H: SegmentHost>(
        &self,
        host: &H,
        places: impl IntoIterator<Item = (usize, u32)>,
    ) -> Result<BTreeMap<(usize, u32), StoredDocFields>, SearchError> {
        let mut wanted: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (segment, doc_id) in places {
            let ordinal = self
                .segments
                .get(segment)
                .and_then(|segment| segment.front().documents().ordinal_of(doc_id))
                .and_then(|ordinal| usize::try_from(ordinal).ok());
            wanted.entry(segment).or_default().extend(ordinal);
        }
        let mut out = BTreeMap::new();
        for (at, ordinals) in wanted {
            let Some(segment) = self.segments.get(at) else {
                continue;
            };
            for doc in segment.stored(host, &ordinals).await? {
                out.insert((at, doc.doc_id), doc);
            }
        }
        Ok(out)
    }

    async fn vector_blocks<H: SegmentHost>(
        &self,
        host: &H,
        pin: &EmbeddingPin,
    ) -> Result<Vec<(usize, VectorBlock)>, SearchError> {
        let mut out = Vec::with_capacity(self.segments.len());
        for (at, segment) in self.segments.iter().enumerate() {
            let doc_ids = segment.front().documents().doc_ids();
            let entries = segment
                .vectors(host)
                .await?
                .into_iter()
                .filter_map(|(ordinal, vector)| {
                    Some(StoredVectorEntry {
                        doc_id: doc_ids.get(ordinal).copied()?,
                        vector_bits: vector.into_iter().map(f32::to_bits).collect(),
                        partition_id: None,
                    })
                })
                .collect();
            let block = VectorBlock {
                chunk_index: 0,
                dims: pin.dims,
                metric: pin.metric,
                entries,
            };
            out.push((at, block));
        }
        Ok(out)
    }

    pub async fn live_documents<H: SegmentHost>(
        &self,
        host: &H,
    ) -> Result<Vec<SearchDocument>, SearchError> {
        let live = self.live_records();
        let places = live.values().map(|live| (live.segment_idx, live.doc_id));
        let mut stored = self.stored_fields(host, places).await?;
        let mut vectors: BTreeMap<Place, Vec<f32>> = BTreeMap::new();
        if let Some(pin) = &self.manifest.embedding {
            for (segment, block) in self.vector_blocks(host, pin).await? {
                vectors.extend(block.entries.into_iter().map(|entry| {
                    let vector = entry.vector_bits.into_iter().map(f32::from_bits).collect();
                    ((segment, entry.doc_id), vector)
                }));
            }
        }
        live.into_iter()
            .enumerate()
            .map(|(doc_id, ((object_type, object_id), live))| {
                let place = (live.segment_idx, live.doc_id);
                let fields = stored
                    .remove(&place)
                    .ok_or_else(|| SearchError::MissingBlock(format!("stored doc {place:?}")))?;
                Ok(SearchDocument {
                    doc_id: u32::try_from(doc_id).map_err(|_err| {
                        SearchError::InvalidSegment("too many live documents".to_owned())
                    })?,
                    object_type,
                    object_id,
                    version: live.version,
                    commit_seq: live.commit_seq,
                    text_fields: fields.text_fields,
                    filter_fields: fields.filter_fields,
                    embedding: vectors.remove(&place),
                })
            })
            .collect()
    }

    pub async fn answer<H: SegmentHost, V: Deref<Target = VisibilitySet> + Sync>(
        &self,
        host: &H,
        readable: &ReadableRecords<V>,
        query: &SearchQuery,
    ) -> Result<(SearchResponse, u64), SearchError> {
        if readable.manifest_sha256 != self.sha256 {
            return Err(SearchError::SnapshotMoved);
        }
        let visibility: &VisibilitySet = &readable.visibility;
        let allowed = readable.allowed.as_slice();
        let found = match query.mode {
            SearchMode::Trigram => return self.find_substring(host, visibility, query).await,
            SearchMode::Bm25Wand | SearchMode::Bm25Exhaustive => {
                self.check_vector(query)?;
                let exhaustive = query.mode == SearchMode::Bm25Exhaustive;
                self.by_words(host, allowed, query, query.top_k, exhaustive)
                    .await?
            }
            SearchMode::Vector | SearchMode::HybridRrf => {
                self.check_vector(query)?;
                self.by_legs(host, allowed, visibility, query).await?
            }
        };
        self.respond(host, visibility, query, found).await
    }

    pub async fn find_substring<H: SegmentHost>(
        &self,
        host: &H,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<(SearchResponse, u64), SearchError> {
        self.check_vector(query)?;
        let substring = query.substring.as_deref().filter(|text| !text.is_empty());
        let found = if let Some(text) = substring {
            let corpus = self.matching_corpus(host, visibility, query).await?;
            self.by_substring(host, &corpus, visibility, text, query.top_k)
                .await?
        } else {
            Found::default()
        };
        self.respond(host, visibility, query, found).await
    }

    fn check_vector(&self, query: &SearchQuery) -> Result<(), SearchError> {
        if let Some(vector) = query.vector.as_deref() {
            let pin = self.manifest.embedding.as_ref();
            validate_and_prepare_vector(vector, pin.ok_or(SearchError::MissingEmbeddingPin)?)?;
        }
        Ok(())
    }

    async fn respond<H: SegmentHost>(
        &self,
        host: &H,
        visibility: &VisibilitySet,
        query: &SearchQuery,
        mut found: Found,
    ) -> Result<(SearchResponse, u64), SearchError> {
        if query.include_snippets {
            self.attach_snippets(host, visibility, query, &mut found)
                .await?;
        }
        let response = SearchResponse {
            hits: found.hits,
            total_hits: found.total,
            corrections: found.corrections,
        };
        Ok((response, found.skipped))
    }

    pub async fn matching_records<H: SegmentHost>(
        &self,
        host: &H,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<BTreeSet<Place>, SearchError> {
        let corpus = self.matching_corpus(host, visibility, query).await?;
        Ok(corpus.by_location.keys().copied().collect())
    }

    async fn matching_corpus<H: SegmentHost>(
        &self,
        host: &H,
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<AuthorizedCorpus, SearchError> {
        let filters = self.filter_columns(host, &query.filters).await?;
        Ok(build_corpus(
            &self.metas(),
            &filters,
            &self.manifest.tombstones,
            visibility,
            query,
        ))
    }

    async fn by_legs<H: SegmentHost>(
        &self,
        host: &H,
        allowed: &[DocBits],
        visibility: &VisibilitySet,
        query: &SearchQuery,
    ) -> Result<Found, SearchError> {
        let hybrid = query.mode == SearchMode::HybridRrf;
        let text = query
            .text
            .as_deref()
            .filter(|text| hybrid && !text.trim().is_empty());
        let vector = query.vector.as_deref();
        let substring = query
            .substring
            .as_deref()
            .filter(|text| hybrid && !text.is_empty());
        let several = [text.is_some(), vector.is_some(), substring.is_some()]
            .into_iter()
            .filter(|used| *used)
            .count()
            > 1;
        let fused_from = query.top_k.saturating_mul(4).max(64);
        let limit = match (hybrid, several) {
            (false, _) => query.top_k,
            (true, false) => fused_from,
            (true, true) => u32::MAX,
        };
        let mut legs = Vec::new();
        if text.is_some() {
            legs.push(self.by_words(host, allowed, query, limit, several).await?);
        }
        if vector.is_some() || substring.is_some() {
            let corpus = self.matching_corpus(host, visibility, query).await?;
            if let Some(vector) = vector {
                legs.push(self.by_vector(host, &corpus, vector, limit).await?);
            }
            if let Some(text) = substring {
                legs.push(
                    self.by_substring(host, &corpus, visibility, text, limit)
                        .await?,
                );
            }
        }
        if !hybrid {
            return Ok(legs.pop().unwrap_or_default());
        }
        Ok(fuse(legs, several, fused_from, query.top_k))
    }

    async fn by_words<H: SegmentHost>(
        &self,
        host: &H,
        allowed: &[DocBits],
        query: &SearchQuery,
        top_k: u32,
        exhaustive: bool,
    ) -> Result<Found, SearchError> {
        let asked = canonical_query_terms(query.text.as_deref().unwrap_or_default());
        let (asked, corrections) = if query.fix_typos {
            self.corrected(host, allowed, asked).await?
        } else {
            (asked, Vec::new())
        };
        let (words, counts): (Vec<String>, Vec<u32>) = asked.into_iter().unzip();
        if words.is_empty() {
            return Ok(Found::default());
        }
        let mut lists: Vec<Vec<Option<Arc<LoadedList>>>> = Vec::with_capacity(self.segments.len());
        for segment in &self.segments {
            lists.push(segment.lists(host, Keyed::Terms, &words).await?);
        }
        let filtered = self.keep_matching(host, allowed, &query.filters).await?;
        let segments: Vec<RankSegment<'_>> = self
            .segments
            .iter()
            .zip(filtered.as_deref().unwrap_or(allowed))
            .map(|(segment, allowed)| RankSegment {
                documents: segment.front().documents(),
                allowed,
            })
            .collect();
        let terms: Vec<RankTerm<'_>> = counts
            .iter()
            .enumerate()
            .map(|(at, query_tf)| RankTerm {
                query_tf: *query_tf,
                lists: lists
                    .iter()
                    .map(|lists| lists.get(at)?.as_deref())
                    .collect(),
            })
            .collect();
        let stats = CorpusStats::measure(
            segments
                .iter()
                .map(|segment| (segment.allowed, segment.documents.doc_lens())),
        );
        let top_k = usize::try_from(top_k).unwrap_or(usize::MAX);
        let ranked = rank(&segments, &terms, stats, top_k, exhaustive)?;
        let mut found = Found {
            total: ranked.total_hits,
            skipped: ranked.intervals_skipped,
            corrections,
            ..Found::default()
        };
        for doc in ranked.top {
            let row = usize::try_from(doc.ordinal).ok().and_then(|ordinal| {
                let segment = segments.get(doc.segment)?;
                segment.documents.row(ordinal)
            });
            let Some(row) = row else {
                continue;
            };
            let hit = SearchHit {
                object_type: row.object_type.to_owned(),
                object_id: row.object_id.to_owned(),
                version: row.version,
                score: doc.score,
                snippet: None,
            };
            if query.include_snippets {
                found.places.insert(key_of(&hit), (doc.segment, row.doc_id));
            }
            found.hits.push(hit);
        }
        Ok(found)
    }

    async fn corrected<H: SegmentHost>(
        &self,
        host: &H,
        allowed: &[DocBits],
        asked: Vec<(String, u32)>,
    ) -> Result<(Vec<(String, u32)>, Vec<Correction>), SearchError> {
        let words: Vec<String> = asked.iter().map(|(word, _)| word.clone()).collect();
        let readable = self.readable_counts(host, allowed, &words).await?;
        let mut kept: BTreeMap<String, u32> = BTreeMap::new();
        let mut corrections = Vec::new();
        let mut left = MOST_WORDS_LOOKED_UP;
        for ((word, times), readable) in asked.into_iter().zip(readable) {
            let read_as = if readable == 0 && left > 0 {
                left = left.saturating_sub(1);
                self.nearest_word(host, allowed, &word).await?
            } else {
                None
            };
            let word = if let Some(read_as) = read_as {
                corrections.push(Correction {
                    word,
                    read_as: read_as.clone(),
                });
                read_as
            } else {
                word
            };
            let total = kept.entry(word).or_insert(0);
            *total = total.saturating_add(times);
        }
        Ok((kept.into_iter().collect(), corrections))
    }

    async fn nearest_word<H: SegmentHost>(
        &self,
        host: &H,
        allowed: &[DocBits],
        word: &str,
    ) -> Result<Option<String>, SearchError> {
        let Some(mut speller) = Speller::new(word) else {
            return Ok(None);
        };
        let mut near: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
        for segment in &self.segments {
            segment.spellings(host, &mut speller, &mut near).await?;
        }
        let mut best: Option<((u64, u64), String)> = None;
        for (edits, words) in near {
            let words: Vec<String> = words.into_iter().collect();
            let readable = self.readable_counts(host, allowed, &words).await?;
            for (word, readable) in words.into_iter().zip(readable) {
                let found = (count(edits), readable);
                let earlier = best.as_ref().is_some_and(|(_, kept)| word < *kept);
                if prefers_spelling(found, best.as_ref().map(|(kept, _)| *kept), earlier) {
                    best = Some((found, word));
                }
            }
            if best.is_some() {
                break;
            }
        }
        Ok(best.map(|(_, word)| word))
    }

    async fn readable_counts<H: SegmentHost>(
        &self,
        host: &H,
        allowed: &[DocBits],
        words: &[String],
    ) -> Result<Vec<u64>, SearchError> {
        let mut out = Vec::with_capacity(words.len());
        for words in words.chunks(MOST_KEYS_AT_ONCE) {
            let mut counts = vec![0_u64; words.len()];
            for (segment, allowed) in self.segments.iter().zip(allowed) {
                let lists = segment.lists(host, Keyed::Terms, words).await?;
                for (count, list) in counts.iter_mut().zip(lists) {
                    if let Some(list) = list {
                        *count = count.saturating_add(list.count_in(allowed)?);
                    }
                }
            }
            out.append(&mut counts);
        }
        Ok(out)
    }

    async fn keep_matching<H: SegmentHost>(
        &self,
        host: &H,
        allowed: &[DocBits],
        filters: &[FilterPredicate],
    ) -> Result<Option<Vec<DocBits>>, SearchError> {
        if filters.is_empty() {
            return Ok(None);
        }
        let mut out = allowed.to_vec();
        for (segment, bits) in self.segments.iter().zip(&mut out) {
            for filter in filters {
                let mut matching = DocBits::new(segment.front().documents().len());
                for values in values_of(filter).chunks(values_at_once(filter.field())) {
                    let keys: Vec<String> = values
                        .iter()
                        .map(|value| filter_key(filter.field(), value))
                        .collect();
                    let lists = segment.lists(host, Keyed::Filters, &keys).await?;
                    for list in lists.iter().flatten() {
                        list.mark(&mut matching)?;
                    }
                }
                bits.keep(&matching);
            }
        }
        Ok(Some(out))
    }

    async fn filter_columns<H: SegmentHost>(
        &self,
        host: &H,
        filters: &[FilterPredicate],
    ) -> Result<Filters, SearchError> {
        let mut out = Filters::with_capacity(self.segments.len());
        for segment in &self.segments {
            let mut columns: BTreeMap<String, FilterColBlock> = BTreeMap::new();
            for filter in filters {
                let field = filter.field();
                let column = columns
                    .entry(field.to_owned())
                    .or_insert_with(|| FilterColBlock {
                        field: field.to_owned(),
                        values: BTreeMap::new(),
                    });
                for values in values_of(filter).chunks(values_at_once(field)) {
                    let keys: Vec<String> = values
                        .iter()
                        .map(|value| filter_key(field, value))
                        .collect();
                    let lists = segment.lists(host, Keyed::Filters, &keys).await?;
                    for (value, list) in values.iter().zip(lists) {
                        if let Some(list) = list {
                            let places = doc_ids(segment, &list)?;
                            column.values.insert((*value).to_owned(), places);
                        }
                    }
                }
            }
            out.push(columns);
        }
        Ok(out)
    }

    async fn by_vector<H: SegmentHost>(
        &self,
        host: &H,
        corpus: &AuthorizedCorpus,
        vector: &[f32],
        top_k: u32,
    ) -> Result<Found, SearchError> {
        let pin = self.manifest.embedding.as_ref();
        let pin = pin.ok_or(SearchError::MissingEmbeddingPin)?;
        if corpus.is_empty() {
            return Ok(Found::default());
        }
        let blocks = self.vector_blocks(host, pin).await?;
        let blocks: Vec<(usize, &VectorBlock)> =
            blocks.iter().map(|(at, block)| (*at, block)).collect();
        let outcome = score_vectors_exact(corpus, pin, vector, &blocks, top_k)?;
        Ok(located(corpus, outcome.hits, outcome.total_hits))
    }

    async fn by_substring<H: SegmentHost>(
        &self,
        host: &H,
        corpus: &AuthorizedCorpus,
        visibility: &VisibilitySet,
        substring: &str,
        top_k: u32,
    ) -> Result<Found, SearchError> {
        if corpus.is_empty() {
            return Ok(Found::default());
        }
        let keys: Vec<String> = extract_trigrams(substring)
            .iter()
            .map(hex::encode)
            .collect();
        let mut trigrams = Vec::with_capacity(self.segments.len());
        for segment in &self.segments {
            let mut lists = BTreeMap::new();
            for (key, list) in keys
                .iter()
                .zip(segment.lists(host, Keyed::Trigrams, &keys).await?)
            {
                if let Some(list) = list {
                    lists.insert(key.clone(), doc_ids(segment, &list)?);
                }
            }
            trigrams.push(lists);
        }
        let candidates = trigram_candidates(corpus, substring, &trigrams);
        let stored = self.stored_fields(host, candidates.iter().copied()).await?;
        let outcome =
            verify_trigram_matches(corpus, substring, &candidates, &stored, visibility, top_k);
        Ok(located(corpus, outcome.hits, outcome.total_hits))
    }

    async fn attach_snippets<H: SegmentHost>(
        &self,
        host: &H,
        visibility: &VisibilitySet,
        query: &SearchQuery,
        found: &mut Found,
    ) -> Result<(), SearchError> {
        let places: BTreeSet<Place> = found
            .hits
            .iter()
            .filter_map(|hit| found.places.get(&key_of(hit)).copied())
            .collect();
        let stored = self.stored_fields(host, places).await?;
        let mut words: Vec<String> = query.text.as_deref().map_or_default(|text| {
            canonical_query_terms(text)
                .into_iter()
                .map(|(word, _)| word)
                .collect()
        });
        words.extend(found.corrections.iter().map(|fix| fix.read_as.clone()));
        for hit in &mut found.hits {
            let fields = found
                .places
                .get(&key_of(hit))
                .and_then(|place| stored.get(place));
            hit.snippet = fields.and_then(|fields| {
                extract_snippet(
                    fields,
                    &hit.object_type,
                    &hit.object_id,
                    visibility,
                    &words,
                    query.substring.as_deref(),
                )
            });
        }
        Ok(())
    }
}

fn values_at_once(field: &str) -> usize {
    LARGEST_KEY_BATCH
        .checked_div(field.len())
        .unwrap_or(LARGEST_KEY_BATCH)
        .clamp(1, MOST_KEYS_AT_ONCE)
}

fn values_of(filter: &FilterPredicate) -> Vec<&str> {
    match filter {
        FilterPredicate::Eq { value, .. } => vec![value],
        FilterPredicate::In { values, .. } => values.iter().map(String::as_str).collect(),
    }
}

fn doc_ids(segment: &OpenSegment, list: &LoadedList) -> Result<Vec<u32>, SearchError> {
    let numbers = segment.front().documents().doc_ids();
    let mut out = Vec::new();
    list.each(|ordinals| {
        out.extend(ordinals.iter().filter_map(|ordinal| {
            let ordinal = usize::try_from(*ordinal).ok()?;
            numbers.get(ordinal).copied()
        }));
    })?;
    out.sort_unstable();
    Ok(out)
}

fn located(corpus: &AuthorizedCorpus, hits: Vec<SearchHit>, total: u64) -> Found {
    let mut places: BTreeMap<Key, Option<Place>> =
        hits.iter().map(|hit| (key_of(hit), None)).collect();
    for (place, doc) in &corpus.by_location {
        let key = (doc.object_type.clone(), doc.object_id.clone());
        if let Some(slot) = places.get_mut(&key) {
            *slot = Some(*place);
        }
    }
    Found {
        places: places
            .into_iter()
            .filter_map(|(key, place)| Some((key, place?)))
            .collect(),
        hits,
        total,
        skipped: 0,
        corrections: Vec::new(),
    }
}

fn fuse(mut legs: Vec<Found>, several: bool, fused_from: u32, top_k: u32) -> Found {
    let mut matched = BTreeSet::new();
    let mut out = Found::default();
    for leg in &mut legs {
        if several {
            matched.extend(leg.hits.iter().map(key_of));
        } else {
            out.total = leg.total;
        }
        leg.hits
            .truncate(usize::try_from(fused_from).unwrap_or(usize::MAX));
        out.places.append(&mut leg.places);
        out.corrections.append(&mut leg.corrections);
        out.skipped = out.skipped.saturating_add(leg.skipped);
    }
    if several {
        out.total = count(matched.len());
    }
    let hits: Vec<&[SearchHit]> = legs.iter().map(|leg| leg.hits.as_slice()).collect();
    out.hits = rrf_fuse(&hits, top_k);
    out
}
