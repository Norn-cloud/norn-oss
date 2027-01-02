use std::cmp::Ordering;

use super::doc_bits::{CorpusStats, DocBits};
use super::documents::DocumentTable;
use super::posting_list::PostingList;
use super::postings::{BLOCK_LEN, Block};
use super::scoring::{Bm25WandPlanner, bm25_block_upper_bound, bm25_idf, bm25_term_score};
#[cfg(test)]
use super::segment::PostingEntry;
use super::types::SearchError;

const DENSE: usize = 32;
const MOST_BOUNDED_TERMS: usize = 4_096;
const MOST_SORTED: usize = 128;

#[derive(Debug)]
pub(crate) struct LoadedList {
    list: PostingList,
    bytes: Box<[u8]>,
    dense: Option<DocBits>,
}

impl LoadedList {
    pub(crate) fn load(
        bytes: &[u8],
        doc_count: u32,
        doc_lens: Option<&[u32]>,
        segment_docs: u32,
    ) -> Result<Self, SearchError> {
        let list = PostingList::open(bytes, doc_count, doc_lens.is_some(), segment_docs)?;
        let total = usize::try_from(segment_docs).unwrap_or(usize::MAX);
        let count = usize::try_from(doc_count).unwrap_or(usize::MAX);
        let build_dense = count >= total.div_ceil(DENSE);
        let mut dense = build_dense.then(|| DocBits::new(total));
        if build_dense || doc_lens.is_some() {
            let (mut ordinals_buf, mut frequencies_buf) = ([0; BLOCK_LEN], [0; BLOCK_LEN]);
            for (at, span) in list.spans().iter().enumerate() {
                let ordinals = list.ordinals(bytes, at, &mut ordinals_buf)?;
                if let Some(doc_lens) = doc_lens {
                    for ordinal in ordinals {
                        let actual = usize::try_from(*ordinal)
                            .ok()
                            .and_then(|place| doc_lens.get(place).copied());
                        if actual.is_none_or(|len| len < span.min_doc_len) {
                            return Err(SearchError::InvalidSegment(
                                "posting list: document shorter than block minimum".to_owned(),
                            ));
                        }
                    }
                    let _counts = list.frequencies(bytes, at, &mut frequencies_buf)?;
                }
                if let Some(bits) = &mut dense {
                    for ordinal in ordinals {
                        bits.set(*ordinal);
                    }
                }
            }
        }
        Ok(Self {
            list,
            bytes: bytes.into(),
            dense,
        })
    }

    const fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub(crate) fn size(&self) -> usize {
        let spans = size_of_val(self.list.spans());
        let dense = self.dense.as_ref().map_or(0, DocBits::size);
        self.bytes
            .len()
            .saturating_add(spans)
            .saturating_add(dense)
            .saturating_add(size_of::<Self>())
    }

    pub(crate) fn each(&self, mut visit: impl FnMut(&[u32])) -> Result<(), SearchError> {
        let mut block = [0; BLOCK_LEN];
        for at in 0..self.list.spans().len() {
            visit(self.list.ordinals(self.bytes(), at, &mut block)?);
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn entries(&self, doc_lens: &[u32]) -> Result<Vec<PostingEntry>, SearchError> {
        let mut out = Vec::new();
        for (at, span) in self.list.spans().iter().enumerate() {
            let (mut places, mut counts) = ([0; BLOCK_LEN], [0; BLOCK_LEN]);
            let places = self.list.ordinals(&self.bytes, at, &mut places)?;
            if span.max_tf > 0 {
                self.list.frequencies(&self.bytes, at, &mut counts)?;
            }
            for (doc_id, tf) in places.iter().zip(counts) {
                let doc_len = usize::try_from(*doc_id)
                    .ok()
                    .and_then(|at| doc_lens.get(at));
                assert!(span.max_tf >= tf && doc_len.is_some_and(|len| *len >= span.min_doc_len));
                out.push(PostingEntry {
                    doc_id: *doc_id,
                    tf,
                });
            }
        }
        Ok(out)
    }

    pub(crate) fn mark(&self, into: &mut DocBits) -> Result<(), SearchError> {
        if let Some(dense) = &self.dense {
            into.add(dense);
            return Ok(());
        }
        self.each(|ordinals| {
            for ordinal in ordinals {
                into.set(*ordinal);
            }
        })
    }

    pub(crate) fn count_in(&self, allowed: &DocBits) -> Result<u64, SearchError> {
        if let Some(dense) = &self.dense {
            return Ok(dense.count_shared(allowed));
        }
        let mut count = 0_u64;
        self.each(|ordinals| {
            for ordinal in ordinals {
                count = count.saturating_add(u64::from(allowed.contains(*ordinal)));
            }
        })?;
        Ok(count)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct RankSegment<'a> {
    pub(crate) documents: &'a DocumentTable,
    pub(crate) allowed: &'a DocBits,
}

#[derive(Debug)]
pub(crate) struct RankTerm<'a> {
    pub(crate) query_tf: u32,
    pub(crate) lists: Vec<Option<&'a LoadedList>>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RankedDoc {
    pub(crate) score: f64,
    pub(crate) segment: usize,
    pub(crate) ordinal: u32,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Ranked {
    pub(crate) top: Vec<RankedDoc>,
    pub(crate) total_hits: u64,
    pub(crate) intervals_scored: u64,
    pub(crate) intervals_skipped: u64,
}

pub(crate) fn rank(
    segments: &[RankSegment<'_>],
    terms: &[RankTerm<'_>],
    stats: CorpusStats,
    top_k: usize,
    exhaustive: bool,
) -> Result<Ranked, SearchError> {
    let mut ranking = Ranking {
        segments,
        planner: Bm25WandPlanner {
            top_k,
            prune: !exhaustive && terms.len() <= MOST_BOUNDED_TERMS,
            lowest: None,
        },
        out: Ranked::default(),
    };
    let mut weights = Vec::with_capacity(terms.len());
    for term in terms {
        let mut df_auth = 0_u64;
        for (segment, list) in segments.iter().zip(&term.lists) {
            if let Some(list) = list {
                df_auth = df_auth.saturating_add(list.count_in(segment.allowed)?);
            }
        }
        ranking.out.total_hits = df_auth;
        weights.push((f64::from(term.query_tf), bm25_idf(stats.n_auth, df_auth)));
    }
    if terms.len() > 1 {
        ranking.out.total_hits = count_any(segments, terms)?;
    }
    if top_k == 0 {
        return Ok(ranking.out);
    }
    for at in 0..segments.len() {
        let mut cursors = Vec::with_capacity(terms.len());
        for (term, (query_tf, idf)) in terms.iter().zip(&weights) {
            if let Some(list) = term.lists.get(at).copied().flatten() {
                cursors.push(Cursor::new(list, *query_tf, *idf, stats.avgdl));
            }
        }
        ranking.scan(at, &mut cursors)?;
    }
    ranking.settle();
    Ok(ranking.out)
}

fn count_any(segments: &[RankSegment<'_>], terms: &[RankTerm<'_>]) -> Result<u64, SearchError> {
    let mut total = 0_u64;
    for (at, segment) in segments.iter().enumerate() {
        let mut any = DocBits::new(segment.documents.len());
        for list in terms.iter().filter_map(|term| *term.lists.get(at)?) {
            list.mark(&mut any)?;
        }
        total = total.saturating_add(any.count_shared(segment.allowed));
    }
    Ok(total)
}

struct Cursor<'a> {
    list: &'a LoadedList,
    query_tf: f64,
    idf: f64,
    avgdl: f64,
    at: usize,
    last: u32,
    min_doc_len: u32,
    bound: f64,
    essential: bool,
    count: usize,
    position: usize,
    ordinals: Block,
    frequencies: Option<Block>,
}

impl<'a> Cursor<'a> {
    const fn new(list: &'a LoadedList, query_tf: f64, idf: f64, avgdl: f64) -> Self {
        Self {
            list,
            query_tf,
            idf,
            avgdl,
            at: usize::MAX,
            last: 0,
            min_doc_len: 0,
            bound: 0.0,
            essential: true,
            count: 0,
            position: 0,
            ordinals: [0; BLOCK_LEN],
            frequencies: None,
        }
    }

    fn enter(&mut self, ordinal: u32) -> bool {
        if self.at != usize::MAX && ordinal <= self.last {
            return true;
        }
        let next = self.at.wrapping_add(1);
        let spans = self.list.list.spans().get(next..).unwrap_or_default();
        let Some((ahead, span)) = spans
            .iter()
            .enumerate()
            .find(|(_, span)| span.last >= ordinal)
        else {
            return false;
        };
        self.at = next.saturating_add(ahead);
        self.last = span.last;
        self.min_doc_len = span.min_doc_len;
        self.bound = self.query_tf
            * bm25_block_upper_bound(self.idf, span.max_tf, span.min_doc_len, self.avgdl);
        self.count = 0;
        self.position = 0;
        self.frequencies = None;
        true
    }

    fn seek(&mut self, ordinal: u32) -> Result<Option<u32>, SearchError> {
        if self.count == 0 {
            self.count = self
                .list
                .list
                .ordinals(self.list.bytes(), self.at, &mut self.ordinals)?
                .len();
        }
        let ahead = self
            .ordinals
            .get(self.position..self.count)
            .unwrap_or_default();
        let skipped = match ahead {
            [here, ..] if *here >= ordinal => 0,
            [_, next, ..] if *next >= ordinal => 1,
            _ => ahead.partition_point(|here| *here < ordinal),
        };
        self.position = self.position.saturating_add(skipped);
        Ok(ahead.get(skipped).copied())
    }

    fn score(&mut self, ordinal: u32, doc_len: u32) -> Result<Option<f64>, SearchError> {
        if self.seek(ordinal)? != Some(ordinal) {
            return Ok(None);
        }
        if doc_len < self.min_doc_len {
            return Err(SearchError::InvalidSegment(
                "posting list: document shorter than block minimum".to_owned(),
            ));
        }
        let frequencies = if let Some(frequencies) = &self.frequencies {
            frequencies
        } else {
            let mut block = [0; BLOCK_LEN];
            self.list
                .list
                .frequencies(self.list.bytes(), self.at, &mut block)?;
            self.frequencies.insert(block)
        };
        let tf = frequencies.get(self.position).copied().unwrap_or(0);
        Ok(Some(
            self.query_tf * bm25_term_score(self.idf, tf, doc_len, self.avgdl),
        ))
    }
}

struct Ranking<'a> {
    segments: &'a [RankSegment<'a>],
    planner: Bm25WandPlanner,
    out: Ranked,
}

impl Ranking<'_> {
    fn cannot_enter(&self, bound: f64) -> bool {
        self.planner.can_prune(self.out.top.len(), bound)
    }

    fn scan(&mut self, segment: usize, cursors: &mut Vec<Cursor<'_>>) -> Result<(), SearchError> {
        let mut start = 0_u32;
        loop {
            cursors.retain_mut(|cursor| cursor.enter(start));
            let Some(end) = cursors.iter().map(|cursor| cursor.last).min() else {
                return Ok(());
            };
            let bound = cursors.iter().fold(0.0, |sum, cursor| sum + cursor.bound);
            if self.cannot_enter(bound) {
                self.out.intervals_skipped = self.out.intervals_skipped.saturating_add(1);
            } else {
                self.out.intervals_scored = self.out.intervals_scored.saturating_add(1);
                self.score_interval(segment, start, end, cursors)?;
            }
            let Some(next) = end.checked_add(1) else {
                return Ok(());
            };
            start = next;
        }
    }

    fn mark_essential(&self, cursors: &mut [Cursor<'_>]) -> f64 {
        for cursor in cursors.iter_mut() {
            cursor.essential = true;
        }
        let mut optional = 0.0;
        loop {
            let smallest = cursors
                .iter_mut()
                .filter(|cursor| cursor.essential)
                .min_by(|a, b| a.bound.total_cmp(&b.bound));
            let Some(cursor) = smallest else {
                return optional;
            };
            if !self.cannot_enter(optional + cursor.bound) {
                return optional;
            }
            cursor.essential = false;
            optional += cursor.bound;
        }
    }

    fn score_interval(
        &mut self,
        segment: usize,
        start: u32,
        end: u32,
        cursors: &mut [Cursor<'_>],
    ) -> Result<(), SearchError> {
        let Some(view) = self.segments.get(segment).copied() else {
            return Ok(());
        };
        let optional = self.mark_essential(cursors);
        let mut from = start;
        loop {
            let mut next: Option<u32> = None;
            for cursor in cursors.iter_mut().filter(|cursor| cursor.essential) {
                if let Some(here) = cursor.seek(from)?.filter(|here| *here <= end) {
                    next = Some(next.map_or(here, |next| next.min(here)));
                }
            }
            let Some(ordinal) = next else {
                return Ok(());
            };
            if view.allowed.contains(ordinal) {
                self.score_doc(view, segment, ordinal, optional, cursors)?;
            }
            let Some(after) = ordinal.checked_add(1) else {
                return Ok(());
            };
            from = after;
        }
    }

    fn score_doc(
        &mut self,
        view: RankSegment<'_>,
        segment: usize,
        ordinal: u32,
        optional: f64,
        cursors: &mut [Cursor<'_>],
    ) -> Result<(), SearchError> {
        let doc_len = usize::try_from(ordinal)
            .ok()
            .and_then(|at| view.documents.doc_lens().get(at).copied())
            .ok_or_else(|| {
                SearchError::InvalidSegment("posting list: document outside the segment".to_owned())
            })?;
        if optional > 0.0 {
            let mut known = optional;
            for cursor in cursors.iter_mut().filter(|cursor| cursor.essential) {
                known += cursor.score(ordinal, doc_len)?.unwrap_or(0.0);
            }
            if self.cannot_enter(known) {
                return Ok(());
            }
        }
        let mut score = 0.0;
        for cursor in cursors {
            if let Some(part) = cursor.score(ordinal, doc_len)? {
                score += part;
            }
        }
        self.offer(RankedDoc {
            score,
            segment,
            ordinal,
        });
        Ok(())
    }

    fn compare(&self, a: &RankedDoc, b: &RankedDoc) -> Ordering {
        let key = |doc: &RankedDoc| {
            let row = self.segments.get(doc.segment)?;
            let row = row.documents.row(usize::try_from(doc.ordinal).ok()?)?;
            Some((row.object_type, row.object_id))
        };
        b.score.total_cmp(&a.score).then_with(|| {
            if a.segment == b.segment {
                a.ordinal.cmp(&b.ordinal)
            } else {
                key(a).cmp(&key(b))
            }
        })
    }

    fn offer(&mut self, doc: RankedDoc) {
        if self.planner.top_k > MOST_SORTED {
            self.out.top.push(doc);
            if self.out.top.len() >= self.planner.top_k.saturating_mul(2) {
                self.settle();
            }
            return;
        }
        let at = self
            .out
            .top
            .partition_point(|kept| self.compare(kept, &doc).is_lt());
        if at < self.planner.top_k {
            self.out.top.insert(at, doc);
            self.keep_best();
        }
    }

    fn settle(&mut self) {
        let mut top = std::mem::take(&mut self.out.top);
        top.sort_unstable_by(|a, b| self.compare(a, b));
        self.out.top = top;
        self.keep_best();
    }

    fn keep_best(&mut self) {
        self.out.top.truncate(self.planner.top_k);
        if self.out.top.len() == self.planner.top_k {
            self.planner.lowest = self.out.top.last().map(|lowest| lowest.score);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use hegel::generators as gs;

    use super::super::scoring::ROUNDING;
    use super::{LoadedList, MOST_BOUNDED_TERMS, RankSegment, RankTerm, Ranked, rank};
    use crate::hegel_support::{TestCase, cases};
    use crate::search::doc_bits::{CorpusStats, DocBits};
    use crate::search::packed::{Keyed, PackedSegment};
    use crate::search::packed_writer::encode_packed;
    use crate::search::scoring::u64_to_f64;
    use crate::search::{
        AnalyzerPin, SearchDocument, SearchHit, bm25_block_upper_bound, bm25_idf, bm25_term_score,
        canonical_query_terms, cmp_hits, tokenize,
    };

    type Shown = (SearchDocument, bool);

    fn answer(segments: &[Vec<Shown>], query: &str, top_k: usize, exhaustive: bool) -> Ranked {
        let segments: Vec<(PackedSegment, BTreeSet<u32>)> = segments
            .iter()
            .map(|docs| {
                let shown = docs.iter().filter(|(_, shown)| *shown);
                let shown = shown.map(|(doc, _)| doc.doc_id).collect();
                let docs: Vec<_> = docs.iter().map(|(doc, _)| doc.clone()).collect();
                let bytes = encode_packed("s", &AnalyzerPin::default(), None, &docs, false);
                (PackedSegment::open(bytes.unwrap()).unwrap(), shown)
            })
            .collect();
        let allowed: Vec<DocBits> = segments
            .iter()
            .map(|(segment, shown)| {
                let mut bits = DocBits::new(segment.documents().len());
                for (ordinal, doc_id) in (0..).zip(segment.documents().doc_ids()) {
                    if shown.contains(doc_id) {
                        bits.set(ordinal);
                    }
                }
                bits
            })
            .collect();
        let terms = canonical_query_terms(query);
        let lists: Vec<Vec<Option<LoadedList>>> = terms
            .iter()
            .map(|(term, _)| {
                let lists = segments
                    .iter()
                    .map(|(segment, _)| segment.list(Keyed::Terms, term).map(|(list, _)| list));
                lists.collect()
            })
            .collect();
        let terms: Vec<RankTerm<'_>> = terms
            .iter()
            .zip(&lists)
            .map(|((_, query_tf), lists)| RankTerm {
                query_tf: *query_tf,
                lists: lists.iter().map(Option::as_ref).collect(),
            })
            .collect();
        let views: Vec<RankSegment<'_>> = segments
            .iter()
            .zip(&allowed)
            .map(|((segment, _), allowed)| RankSegment {
                documents: segment.documents(),
                allowed,
            })
            .collect();
        let stats = CorpusStats::measure(
            views
                .iter()
                .map(|view| (view.allowed, view.documents.doc_lens())),
        );
        rank(&views, &terms, stats, top_k, exhaustive).unwrap()
    }

    fn brute(segments: &[Vec<Shown>], query: &str) -> Vec<SearchHit> {
        let docs: Vec<(&SearchDocument, BTreeMap<String, u32>, u32)> = segments
            .iter()
            .flatten()
            .filter(|(_, shown)| *shown)
            .map(|(doc, _)| {
                let words = tokenize(&doc.text_fields["body"]);
                let mut counts = BTreeMap::new();
                for word in &words {
                    let count: &mut u32 = counts.entry(word.clone()).or_default();
                    *count = count.saturating_add(1);
                }
                (doc, counts, u32::try_from(words.len()).unwrap())
            })
            .collect();
        let n_auth = u64::try_from(docs.len()).unwrap();
        let tokens = docs.iter().map(|(_, _, len)| u64::from(*len)).sum();
        let avgdl = if n_auth == 0 {
            1.0
        } else {
            (u64_to_f64(tokens) / u64_to_f64(n_auth)).max(1.0)
        };
        let mut hits = BTreeMap::new();
        for (term, query_tf) in canonical_query_terms(query) {
            let having = docs
                .iter()
                .filter(|(_, counts, _)| counts.contains_key(&term));
            let idf = bm25_idf(n_auth, u64::try_from(having.count()).unwrap());
            for (doc, counts, len) in &docs {
                if let Some(tf) = counts.get(&term) {
                    let score: &mut f64 = hits.entry(doc.object_id.clone()).or_default();
                    *score += f64::from(query_tf) * bm25_term_score(idf, *tf, *len, avgdl);
                }
            }
        }
        let mut hits: Vec<_> = hits
            .into_iter()
            .map(|(object_id, score)| SearchHit {
                object_type: "Case".to_owned(),
                object_id,
                version: 1,
                score,
                snippet: None,
            })
            .collect();
        hits.sort_by(cmp_hits);
        hits
    }

    fn texts(tc: &TestCase) -> String {
        let words = vec!["a", "a", "a", "b", "b", "c", "d", "e"];
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(6));
        let repeat = tc.draw(gs::sampled_from(vec![1_usize, 1, 1, 9]));
        (0..count)
            .map(|_| tc.draw(gs::sampled_from(words.clone())).to_owned() + " ")
            .collect::<String>()
            .repeat(repeat)
    }

    #[hegel::test(cases(200))]
    fn a_regrouped_bound_never_falls_below_the_score(tc: TestCase) {
        let count = tc.draw(gs::sampled_from(vec![
            1_usize,
            2,
            7,
            300,
            MOST_BOUNDED_TERMS,
        ]));
        let most_tf = tc.draw(gs::sampled_from(vec![1_u32, 9, 70_000, u32::MAX]));
        let most_docs = tc.draw(gs::sampled_from(vec![1_u64, 1_000, 1 << 40]));
        let mut state = tc.draw(gs::integers::<u64>().min_value(1).max_value(u64::MAX));
        let mut next = |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.checked_rem(below).unwrap()
        };
        let avgdl = u64_to_f64(next(1 << 20)) / 7.0 + 1.0;
        let doc_len = u32::try_from(next(1 << 32)).unwrap();
        let slack = tc.draw(gs::sampled_from(vec![1_u64, 3]));
        let mut parts: Vec<(u64, f64, f64)> = (0..count)
            .map(|_| {
                let df = next(most_docs);
                let idf = bm25_idf(most_docs, df);
                let tf = u32::try_from(next(u64::from(most_tf))).unwrap();
                let query_tf = f64::from(u32::try_from(next(5)).unwrap());
                let above = u32::try_from(next(slack)).unwrap();
                let shorter = doc_len.saturating_sub(above);
                let score = query_tf * bm25_term_score(idf, tf, doc_len, avgdl);
                let most = query_tf
                    * bm25_block_upper_bound(idf, tf.saturating_add(above), shorter, avgdl);
                (next(u64::MAX), score, most)
            })
            .collect();
        let score = parts.iter().fold(0.0, |sum, (_, score, _)| sum + score);
        parts.sort_by_key(|(order, _, _)| *order);
        let bound = parts.iter().fold(0.0, |sum, (_, _, most)| sum + most);
        assert!(bound * ROUNDING >= score);
        let known = usize::try_from(next(1 << 20)).unwrap();
        let (known, optional) = parts.split_at(known.checked_rem(count).unwrap());
        let optional = optional.iter().fold(0.0, |sum, (_, _, most)| sum + most);
        let mixed = known
            .iter()
            .fold(optional, |sum, (_, score, _)| sum + score);
        assert!(mixed * ROUNDING >= score);
    }

    #[hegel::test(cases(80))]
    fn ranking_equals_brute_force_and_ignores_hidden_records(tc: TestCase) {
        let deep = tc.draw(gs::integers::<u32>().min_value(0).max_value(4)) == 0;
        let most = tc.draw(gs::sampled_from(vec![3_u32, 40, 400]));
        let count = if deep {
            900
        } else {
            tc.draw(gs::integers::<u32>().min_value(0).max_value(most))
        };
        let open = if deep {
            vec![5, 10]
        } else {
            vec![0_u32, 5, 10]
        };
        let open = tc.draw(gs::sampled_from(open));
        let pool: Vec<String> = (0..11).map(|_| texts(&tc)).collect();
        let text = |at: u32| {
            let common = if deep {
                let at = usize::try_from(at).unwrap();
                pool[at.checked_rem(pool.len()).unwrap()].clone()
            } else {
                texts(&tc)
            };
            common + if at.is_multiple_of(61) { "rare" } else { "" }
        };
        let mut segments: Vec<Vec<Shown>> = vec![Vec::new(), Vec::new()];
        for at in 0..count {
            let doc = SearchDocument {
                doc_id: at,
                object_type: "Case".to_owned(),
                object_id: format!("{:x}", at.wrapping_mul(0x9E37_79B1)),
                version: 1,
                commit_seq: u64::from(at),
                text_fields: BTreeMap::from([("body".to_owned(), text(at))]),
                filter_fields: BTreeMap::new(),
                embedding: None,
            };
            let shown = tc.draw(gs::integers::<u32>().min_value(0).max_value(9)) < open;
            let segment =
                usize::from(tc.draw(gs::integers::<u32>().min_value(0).max_value(3)) == 0);
            segments[segment].push((doc, shown));
        }
        let query = texts(&tc) + tc.draw(gs::sampled_from(vec!["", "rare"]));
        let top_k = if deep {
            129
        } else {
            tc.draw(gs::sampled_from(vec![0_usize, 1, 3, 10, 129, 1_000]))
        };
        let wanted = brute(&segments, &query);
        let pruned = answer(&segments, &query, top_k, false);
        let full = answer(&segments, &query, top_k, true);
        assert_eq!(
            (&pruned.top, pruned.total_hits),
            (&full.top, full.total_hits)
        );
        assert_eq!(pruned.total_hits, u64::try_from(wanted.len()).unwrap());
        let scores = |top: &[super::RankedDoc]| -> Vec<u64> {
            top.iter().map(|doc| doc.score.to_bits()).collect()
        };
        let names = |segments: &[Vec<Shown>], ranked: &Ranked| -> Vec<String> {
            ranked
                .top
                .iter()
                .map(|doc| {
                    let mut ids: Vec<_> = segments[doc.segment]
                        .iter()
                        .map(|(doc, _)| doc.object_id.clone())
                        .collect();
                    ids.sort();
                    ids.swap_remove(usize::try_from(doc.ordinal).unwrap())
                })
                .collect()
        };
        let wanted: Vec<_> = wanted.into_iter().take(top_k).collect();
        let wanted_scores: Vec<u64> = wanted.iter().map(|hit| hit.score.to_bits()).collect();
        let wanted_names: Vec<String> = wanted.into_iter().map(|hit| hit.object_id).collect();
        assert_eq!(scores(&pruned.top), wanted_scores);
        assert_eq!(names(&segments, &pruned), wanted_names);

        for (doc, shown) in segments.iter_mut().flatten() {
            if !*shown {
                doc.text_fields.insert("body".to_owned(), texts(&tc));
            }
        }
        let other = answer(&segments, &query, top_k, false);
        assert_eq!(
            (other.top, other.total_hits),
            (pruned.top, pruned.total_hits)
        );
        for docs in &mut segments {
            docs.retain(|(_, shown)| *shown);
        }
        let alone = answer(&segments, &query, top_k, false);
        assert_eq!(alone.total_hits, other.total_hits);
        assert_eq!(scores(&alone.top), wanted_scores);
        assert_eq!(names(&segments, &alone), wanted_names);
    }
}
