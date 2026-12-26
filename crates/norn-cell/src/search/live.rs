use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::Arc;

use norn_ir::RuntimeValue;

use super::analyzer::{Quality, Term, Token, tokens};
use super::segment::StoredDocFields;
use super::types::VisibilitySet;
use super::visibility_core::{Access, DocumentBinding, include_bound_document};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::read::{HostReader, ObjectRecord};
use crate::store::ReceiptBody;
use crate::{HostStore, MAIN_WORLD, Model, ProofStep};

pub const RECORD_ID_FIELD: &str = "$id";

const WINDOW: usize = 256;
const ROOTS_PER_STEP: usize = 32;
const DIRTY_RECORDS: usize = 4_096;
const POSTINGS: usize = 4_000_000;
const RETRY_MS: u64 = 60_000;
const SNIPPET_BEFORE: usize = 40;
const SNIPPET_AFTER: usize = 120;
const TYPE_SCORE: u64 = 8;
const VALUE_SCORE: u64 = 16;
const FIELD_WEIGHT: u64 = 2;
const IDENTITY_WEIGHT: u64 = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Meaning {
    Type {
        object_type: String,
    },
    Value {
        object_type: String,
        property: String,
        value: String,
    },
    Text(Vec<Term>),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LiveQuery {
    pub slots: Vec<Vec<Meaning>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchScope {
    readable: BTreeMap<String, BTreeMap<String, u64>>,
}

impl SearchScope {
    pub fn allow(
        &mut self,
        object_type: &str,
        properties: impl IntoIterator<Item = String>,
        identity: &BTreeSet<String>,
    ) {
        let mut fields = properties
            .into_iter()
            .map(|property| {
                let weight = if identity.contains(&property) {
                    IDENTITY_WEIGHT
                } else {
                    FIELD_WEIGHT
                };
                (property, weight)
            })
            .collect::<BTreeMap<_, _>>();
        fields.insert(RECORD_ID_FIELD.to_owned(), IDENTITY_WEIGHT);
        self.readable.insert(object_type.to_owned(), fields);
    }

    #[must_use]
    pub fn reads(&self, object_type: &str) -> bool {
        self.readable.contains_key(object_type)
    }

    #[must_use]
    pub fn matches(&self, object_type: &str, property: &str) -> bool {
        self.weight(object_type, property).is_some()
    }

    fn weight(&self, object_type: &str, property: &str) -> Option<u64> {
        self.readable.get(object_type)?.get(property).copied()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    root: String,
    object_type: String,
    id: String,
    bound: u64,
}

impl Candidate {
    #[must_use]
    pub fn root(&self) -> &str {
        &self.root
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn outranked_by(&self, hit: &LiveHit) -> bool {
        (Reverse(hit.score), &hit.object_type, &hit.id)
            <= (Reverse(self.bound), &self.object_type, &self.id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidates {
    ranked: Vec<Candidate>,
    complete: bool,
}

impl Candidates {
    #[must_use]
    pub fn ranked(&self) -> &[Candidate] {
        &self.ranked
    }

    #[must_use]
    pub const fn complete(&self) -> bool {
        self.complete
    }
}

pub trait CandidateSource {
    fn propose(
        &self,
        wanted: &LiveQuery,
        scope: &SearchScope,
    ) -> Result<Option<Candidates>, CellError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    field: String,
    text: String,
}

impl Snippet {
    #[must_use]
    pub fn field(&self) -> &str {
        &self.field
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveHit {
    object_type: String,
    id: String,
    version: u64,
    score: u64,
    snippet: Option<Snippet>,
}

impl LiveHit {
    #[must_use]
    pub fn object_type(&self) -> &str {
        &self.object_type
    }

    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub const fn version(&self) -> u64 {
        self.version
    }

    #[must_use]
    pub const fn score(&self) -> u64 {
        self.score
    }

    #[must_use]
    pub const fn snippet(&self) -> Option<&Snippet> {
        self.snippet.as_ref()
    }

    #[must_use]
    pub fn ranks_before(&self, other: &Self) -> bool {
        (Reverse(self.score), &self.object_type, &self.id)
            < (Reverse(other.score), &other.object_type, &other.id)
    }
}

pub struct Disclosed<'a> {
    pub version: u64,
    pub values: &'a BTreeMap<String, RuntimeValue>,
    pub restricted: &'a BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    root: String,
    id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Walk {
    #[default]
    Start,
    After {
        root: String,
        id: Option<String>,
    },
    Finished,
}

#[derive(Debug, Default)]
struct Names {
    names: Vec<String>,
    ids: BTreeMap<String, u16>,
}

impl Names {
    fn intern(&mut self, name: &str) -> Result<u16, CellError> {
        if let Some(id) = self.ids.get(name) {
            return Ok(*id);
        }
        let id = u16::try_from(self.names.len())
            .map_err(|_error| CellError::OutOfRange("search name"))?;
        self.names.push(name.to_owned());
        self.ids.insert(name.to_owned(), id);
        Ok(id)
    }

    fn name(&self, id: u16) -> &str {
        self.names.get(usize::from(id)).map_or("", String::as_str)
    }
}

#[derive(Debug)]
struct IndexedRecord {
    place: Place,
    kind: u16,
    words: Vec<Arc<str>>,
}

#[derive(Debug, Default)]
struct Index {
    postings: BTreeMap<Arc<str>, BTreeSet<(u32, u16)>>,
    records: BTreeMap<u32, IndexedRecord>,
    places: BTreeMap<Place, u32>,
    kinds: Names,
    fields: Names,
    next: u32,
    held: usize,
    full: bool,
}

type Bounds = BTreeMap<u32, u64>;

fn raise(bounds: &mut Bounds, record: u32, score: u64) {
    let best = bounds.entry(record).or_default();
    *best = (*best).max(score);
}

fn both(left: &Bounds, right: &Bounds) -> Bounds {
    left.iter()
        .filter_map(|(record, score)| {
            let other = right.get(record)?;
            Some((*record, score.saturating_add(*other)))
        })
        .collect()
}

const fn earned(quality: Quality, weight: u64) -> u64 {
    let quality: u64 = match quality {
        Quality::Typo => 1,
        Quality::Prefix => 2,
        Quality::Exact => 4,
    };
    quality.saturating_mul(weight)
}

fn value_terms(value: &str) -> Vec<Term> {
    tokens(value).into_iter().map(Term::whole).collect()
}

fn text_fields(record: &ObjectRecord) -> BTreeMap<String, String> {
    record
        .values
        .iter()
        .filter_map(|(field, value)| Some((field.clone(), value.as_str()?.to_owned())))
        .chain([(RECORD_ID_FIELD.to_owned(), record.id.clone())])
        .collect()
}

impl Index {
    fn remove(&mut self, place: &Place) {
        let Some(slot) = self.places.remove(place) else {
            return;
        };
        let Some(record) = self.records.remove(&slot) else {
            return;
        };
        for word in record.words {
            let Some(listed) = self.postings.get_mut(&word) else {
                continue;
            };
            let gone = listed
                .range((slot, u16::MIN)..=(slot, u16::MAX))
                .copied()
                .collect::<Vec<_>>();
            for entry in &gone {
                listed.remove(entry);
            }
            self.held = self.held.saturating_sub(gone.len());
            if listed.is_empty() {
                self.postings.remove(&word);
            }
        }
    }

    fn insert(&mut self, place: Place, record: &ObjectRecord) -> Result<(), CellError> {
        self.remove(&place);
        if self.held >= POSTINGS {
            self.full = true;
            return Ok(());
        }
        let slot = self.next;
        self.next = slot
            .checked_add(1)
            .ok_or(CellError::OutOfRange("search record"))?;
        let kind = self.kinds.intern(&record.object_type)?;
        let mut words = BTreeSet::new();
        for (field, text) in text_fields(record) {
            let field = self.fields.intern(&field)?;
            for form in tokens(&text).into_iter().flat_map(|token| token.forms) {
                let word = self
                    .postings
                    .get_key_value(form.as_str())
                    .map_or_else(|| Arc::from(form), |(word, _)| Arc::clone(word));
                if self
                    .postings
                    .entry(Arc::clone(&word))
                    .or_default()
                    .insert((slot, field))
                {
                    self.held = self.held.saturating_add(1);
                }
                words.insert(word);
            }
        }
        self.places.insert(place.clone(), slot);
        self.records.insert(
            slot,
            IndexedRecord {
                place,
                kind,
                words: words.into_iter().collect(),
            },
        );
        Ok(())
    }

    fn words(&self, term: &Term) -> BTreeMap<&Arc<str>, Quality> {
        if term.scans() {
            return self
                .postings
                .keys()
                .filter_map(|word| Some((word, term.quality(word)?)))
                .collect();
        }
        let mut found = BTreeMap::new();
        for form in term.forms() {
            let start = (Bound::Included(form.as_str()), Bound::Unbounded);
            for (word, _) in self
                .postings
                .range::<str, _>(start)
                .take_while(|(word, _)| {
                    word.starts_with(form.as_str())
                        && (term.prefix() || word.len() == form.len())
                })
            {
                if let Some(quality) = term.quality(word) {
                    found.insert(word, quality);
                }
            }
        }
        found
    }

    fn weights(&self, scope: &SearchScope) -> BTreeMap<(u16, u16), u64> {
        let mut weights = BTreeMap::new();
        for (kind, kind_id) in &self.kinds.ids {
            for (field, field_id) in &self.fields.ids {
                if let Some(weight) = scope.weight(kind, field) {
                    weights.insert((*kind_id, *field_id), weight);
                }
            }
        }
        weights
    }

    fn term_bounds(
        &self,
        term: &Term,
        weights: &BTreeMap<(u16, u16), u64>,
        only: Option<u16>,
    ) -> Bounds {
        let mut bounds = Bounds::new();
        for (word, quality) in self.words(term) {
            for (slot, field) in self.postings.get(word).into_iter().flatten() {
                if only.is_some_and(|only| only != *field) {
                    continue;
                }
                let weight = self
                    .records
                    .get(slot)
                    .and_then(|record| weights.get(&(record.kind, *field)));
                if let Some(weight) = weight {
                    raise(&mut bounds, *slot, earned(quality, *weight));
                }
            }
        }
        bounds
    }

    fn text_bounds(
        &self,
        terms: &[Term],
        weights: &BTreeMap<(u16, u16), u64>,
        only: Option<u16>,
    ) -> Option<Bounds> {
        terms
            .iter()
            .map(|term| self.term_bounds(term, weights, only))
            .reduce(|left, right| both(&left, &right))
    }

    fn of_kind(&self, admits: &dyn Fn(&str) -> bool) -> impl Iterator<Item = u32> {
        let kinds = self
            .kinds
            .ids
            .iter()
            .filter(|(name, _)| admits(name))
            .map(|(_, kind)| *kind)
            .collect::<BTreeSet<_>>();
        self.records
            .iter()
            .filter(move |(_, record)| kinds.contains(&record.kind))
            .map(|(slot, _)| *slot)
    }

    fn slot_bounds(
        &self,
        meanings: &[Meaning],
        model: &Model,
        scope: &SearchScope,
        weights: &BTreeMap<(u16, u16), u64>,
    ) -> Bounds {
        let mut bounds = Bounds::new();
        for meaning in meanings {
            match meaning {
                Meaning::Type { object_type } => {
                    let admits =
                        |name: &str| scope.reads(name) && model.is_a(name, object_type.as_str());
                    for record in self.of_kind(&admits) {
                        raise(&mut bounds, record, TYPE_SCORE);
                    }
                }
                Meaning::Value {
                    object_type,
                    property,
                    value,
                } => {
                    let admits = |name: &str| {
                        scope.matches(name, property) && model.is_a(name, object_type.as_str())
                    };
                    let holding = self.fields.ids.get(property).and_then(|field| {
                        self.text_bounds(&value_terms(value), weights, Some(*field))
                    });
                    for record in self.of_kind(&admits) {
                        if holding
                            .as_ref()
                            .is_none_or(|holding| holding.contains_key(&record))
                        {
                            raise(&mut bounds, record, VALUE_SCORE);
                        }
                    }
                }
                Meaning::Text(terms) => {
                    for (record, score) in self
                        .text_bounds(terms, weights, None)
                        .into_iter()
                        .flatten()
                    {
                        raise(&mut bounds, record, score);
                    }
                }
            }
        }
        bounds
    }

    fn candidates(
        &self,
        wanted: &LiveQuery,
        model: &Model,
        scope: &SearchScope,
    ) -> Vec<Candidate> {
        let weights = self.weights(scope);
        wanted
            .slots
            .iter()
            .map(|meanings| self.slot_bounds(meanings, model, scope, &weights))
            .reduce(|left, right| both(&left, &right))
            .into_iter()
            .flatten()
            .filter_map(|(slot, bound)| {
                let record = self.records.get(&slot)?;
                Some(Candidate {
                    root: record.place.root.clone(),
                    object_type: self.kinds.name(record.kind).to_owned(),
                    id: record.place.id.clone(),
                    bound,
                })
            })
            .collect()
    }
}

#[derive(Debug, Default)]
pub(crate) struct LiveSearch {
    external: Option<u64>,
    rules: String,
    through: u64,
    dirty: BTreeSet<Place>,
    walk: Walk,
    resume_at: u64,
    index: Index,
}

impl LiveSearch {
    fn follows(&self, external: u64, rules: &str, head: u64) -> bool {
        self.external == Some(external) && self.rules == rules && self.through == head
    }

    fn note(&mut self, model: &Model, body: &ReceiptBody) -> Option<()> {
        if self.through.checked_add(1) != Some(body.commit_seq) {
            return None;
        }
        self.through = body.commit_seq;
        if body.world != MAIN_WORLD {
            return Some(());
        }
        for row in &body.written {
            if !crate::kept_count::counted_type(&row.object_type) {
                continue;
            }
            let chain = model.chain(&row.object_type).ok()?;
            let root = crate::history_selection::storage_root(&row.object_type, chain)?;
            self.dirty.insert(Place {
                root: root.to_owned(),
                id: row.key.clone(),
            });
        }
        (self.dirty.len() <= DIRTY_RECORDS).then_some(())
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn records_at(
        &self,
        places: &BTreeSet<Place>,
    ) -> Result<Vec<(Place, ObjectRecord)>, CellError> {
        let mut roots = BTreeMap::<&str, Vec<&str>>::new();
        for place in places {
            roots.entry(&place.root).or_default().push(&place.id);
        }
        let mut found = Vec::with_capacity(places.len());
        for (root, ids) in roots {
            for record in self.governed_objects(MAIN_WORLD, root, &ids)? {
                let place = Place {
                    root: root.to_owned(),
                    id: record.id.clone(),
                };
                found.push((place, record));
            }
        }
        Ok(found)
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn note_written(&self, body: &ReceiptBody) {
        let Ok(mut live) = self.live_search.try_borrow_mut() else {
            return;
        };
        if live.external.is_some() && live.note(&self.model, body).is_none() {
            let resume_at = live.resume_at;
            *live = LiveSearch {
                resume_at,
                ..LiveSearch::default()
            };
        }
    }

    fn follow_records(&self) -> Result<bool, CellError> {
        if self.fork.is_some() {
            return Ok(false);
        }
        let Some(external) = self.conn.external_data_version()? else {
            return Ok(false);
        };
        let rules = self.counting_rules()?;
        let head = self.served_reader().head_commit_seq()?;
        let mut live = self.live_search.borrow_mut();
        if !live.follows(external, &rules, head) {
            *live = LiveSearch {
                external: Some(external),
                rules,
                through: head,
                resume_at: live.resume_at,
                ..LiveSearch::default()
            };
        }
        Ok(true)
    }

    pub(crate) fn has_unindexed_records(&self) -> bool {
        if self.fork.is_some() {
            return false;
        }
        let live = self.live_search.borrow();
        !(live.walk == Walk::Finished
            && live.dirty.is_empty()
            && self.counting_rules().is_ok_and(|rules| live.rules == rules))
    }

    pub(crate) fn index_next_records(&self, now_ms: u64) -> Result<Option<ProofStep>, CellError> {
        self.served_reader().check_live()?;
        if now_ms < self.live_search.borrow().resume_at {
            return Ok(None);
        }
        match self
            .conn
            .read_snapshot(|| Ok::<_, CellError>(self.follow_records()? && self.index_step()?))
        {
            Ok(worked) => Ok(worked.then_some(ProofStep::More)),
            Err(error) => {
                self.live_search.replace(LiveSearch {
                    resume_at: now_ms.saturating_add(RETRY_MS),
                    ..LiveSearch::default()
                });
                let _reported = self.enforce_invariant_failed_fmt(
                    "CELL-LIVE-SEARCH-1",
                    format_args!("search could not follow the records and starts again: {error}"),
                );
                Ok(None)
            }
        }
    }

    fn index_step(&self) -> Result<bool, CellError> {
        let reader = self.served_reader();
        let written = self
            .live_search
            .borrow()
            .dirty
            .iter()
            .take(WINDOW)
            .cloned()
            .collect::<BTreeSet<_>>();
        if !written.is_empty() {
            let records = reader.records_at(&written)?;
            let mut live = self.live_search.borrow_mut();
            for place in &written {
                live.index.remove(place);
                live.dirty.remove(place);
            }
            for (place, record) in records {
                live.index.insert(place, &record)?;
            }
            return Ok(true);
        }
        let mut walk = self.live_search.borrow().walk.clone();
        if walk == Walk::Finished {
            return Ok(false);
        }
        let roots = reader.counted_roots();
        for _ in 0..ROOTS_PER_STEP {
            let (root, after) = match walk {
                Walk::Start => (roots.first().cloned(), None),
                Walk::After { root, id: None } => (
                    roots
                        .range::<str, _>((Bound::Excluded(root.as_str()), Bound::Unbounded))
                        .next()
                        .cloned(),
                    None,
                ),
                Walk::After { root, id } => (Some(root), id),
                Walk::Finished => (None, None),
            };
            let Some(root) = root else {
                walk = Walk::Finished;
                break;
            };
            let ids = reader.type_ids_after(MAIN_WORLD, &root, after.as_deref(), WINDOW)?;
            let full = ids.len() >= WINDOW;
            let last = ids.last().cloned();
            let places = ids
                .into_iter()
                .map(|id| Place {
                    root: root.clone(),
                    id,
                })
                .collect::<BTreeSet<_>>();
            let records = reader.records_at(&places)?;
            let mut live = self.live_search.borrow_mut();
            for (place, record) in records {
                live.index.insert(place, &record)?;
            }
            drop(live);
            walk = Walk::After {
                root,
                id: last.filter(|_| full),
            };
            if !places.is_empty() {
                break;
            }
        }
        self.live_search.borrow_mut().walk = walk;
        Ok(true)
    }
}

impl<E: SqlEngine> CandidateSource for HostStore<E> {
    fn propose(
        &self,
        wanted: &LiveQuery,
        scope: &SearchScope,
    ) -> Result<Option<Candidates>, CellError> {
        self.served_reader().check_live()?;
        if !self.follow_records()? {
            return Ok(None);
        }
        let live = self.live_search.borrow();
        let written = live.dirty.iter().map(|place| Candidate {
            root: place.root.clone(),
            object_type: String::new(),
            id: place.id.clone(),
            bound: u64::MAX,
        });
        let mut ranked = live.index.candidates(wanted, &self.model, scope);
        ranked.retain(|candidate| {
            !live.dirty.contains(&Place {
                root: candidate.root.clone(),
                id: candidate.id.clone(),
            })
        });
        if !wanted.slots.is_empty() {
            ranked.extend(written);
        }
        ranked.sort_by(|left, right| {
            right
                .bound
                .cmp(&left.bound)
                .then_with(|| left.object_type.cmp(&right.object_type))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(Some(Candidates {
            ranked,
            complete: live.walk == Walk::Finished && !live.index.full,
        }))
    }
}

struct Shown<'a> {
    object_type: &'a str,
    fields: BTreeMap<&'a str, (&'a str, u64, Vec<Token>)>,
}

struct Match<'a> {
    score: u64,
    field: &'a str,
    text: &'a str,
    start: usize,
}

impl<'a> Shown<'a> {
    fn best(&self, term: &Term) -> Option<Match<'a>> {
        let mut best: Option<Match<'a>> = None;
        for (field, (text, weight, tokens)) in &self.fields {
            for token in tokens {
                let score = token
                    .forms
                    .iter()
                    .filter_map(|form| term.quality(form))
                    .max()
                    .map(|quality| earned(quality, *weight));
                if let Some(score) = score
                    && best.as_ref().is_none_or(|best| best.score < score)
                {
                    best = Some(Match {
                        score,
                        field: *field,
                        text: *text,
                        start: token.start,
                    });
                }
            }
        }
        best
    }

    fn holds(&self, property: &str, value: &str) -> bool {
        self.fields
            .get(property)
            .is_some_and(|(text, ..)| *text == value)
    }

    fn slot(
        &self,
        meanings: &[Meaning],
        model: &Model,
        cited: &mut Option<Match<'a>>,
    ) -> Option<u64> {
        let mut best = None;
        for meaning in meanings {
            let score = match meaning {
                Meaning::Type { object_type } => model
                    .is_a(self.object_type, object_type)
                    .then_some(TYPE_SCORE),
                Meaning::Value {
                    object_type,
                    property,
                    value,
                } => (model.is_a(self.object_type, object_type) && self.holds(property, value))
                    .then_some(VALUE_SCORE),
                Meaning::Text(terms) => {
                    let found = terms
                        .iter()
                        .map(|term| self.best(term))
                        .collect::<Option<Vec<_>>>()
                        .filter(|found| !found.is_empty());
                    found.map(|found| {
                        let score = found
                            .iter()
                            .fold(0_u64, |sum, one| sum.saturating_add(one.score));
                        for one in found {
                            if cited.as_ref().is_none_or(|cited| cited.score < one.score) {
                                *cited = Some(one);
                            }
                        }
                        score
                    })
                }
            };
            best = best.max(score);
        }
        best
    }
}

fn snippet(cited: &Match<'_>) -> Option<Snippet> {
    let before = cited.text.get(..cited.start)?;
    let after = cited.text.get(cited.start..)?;
    let mut text = before
        .chars()
        .rev()
        .take(SNIPPET_BEFORE)
        .collect::<Vec<_>>();
    if before.chars().nth(SNIPPET_BEFORE).is_some() {
        text.push('…');
    }
    text.reverse();
    text.extend(after.chars().take(SNIPPET_AFTER));
    if after.chars().nth(SNIPPET_AFTER).is_some() {
        text.push('…');
    }
    Some(Snippet {
        field: cited.field.to_owned(),
        text: text.into_iter().collect(),
    })
}

#[must_use]
pub fn confirm_candidate(
    (wanted, scope): (&LiveQuery, &SearchScope),
    model: &Model,
    ordinal: u32,
    stored: &ObjectRecord,
    disclosed: &Disclosed<'_>,
) -> Option<LiveHit> {
    let key = (stored.object_type.clone(), stored.id.clone());
    let indexed = StoredDocFields {
        doc_id: ordinal,
        text_fields: text_fields(stored),
        filter_fields: BTreeMap::new(),
    };
    let mut values = disclosed.values.clone();
    values.insert(
        RECORD_ID_FIELD.to_owned(),
        RuntimeValue::from(stored.id.as_str()),
    );
    let mut visible = VisibilitySet::empty();
    visible.bind_projection(
        key.clone(),
        (0, ordinal),
        disclosed.version,
        &indexed,
        &values,
        disclosed.restricted,
    );
    let access = match (
        visible.permits_key(&key),
        visible.allowed_fields.contains_key(&key),
    ) {
        (false, _) => Access::Denied,
        (true, true) => Access::Limited,
        (true, false) => Access::Full,
    };
    let shown = Shown {
        object_type: &stored.object_type,
        fields: values
            .iter()
            .filter(|(field, _)| visible.permits_field(&key.0, &key.1, field))
            .filter_map(|(field, value)| {
                let weight = scope.weight(&key.0, field)?;
                let text = value.as_str()?;
                Some((field.as_str(), (text, weight, tokens(text))))
            })
            .collect(),
    };
    let mut cited = None;
    let score = wanted
        .slots
        .iter()
        .map(|meanings| shown.slot(meanings, model, &mut cited))
        .try_fold(0_u64, |sum, score| Some(sum.saturating_add(score?)))
        .filter(|_| scope.reads(&key.0) && !wanted.slots.is_empty());
    let actual = DocumentBinding {
        segment_idx: 0,
        doc_id: ordinal,
        version: stored.version,
    };
    let expected = visible.bound_document(&key);
    if !include_bound_document(access, score.is_some(), true, expected, actual) {
        return None;
    }
    Some(LiveHit {
        score: score?,
        version: disclosed.version,
        snippet: cited.as_ref().and_then(snippet),
        object_type: key.0,
        id: key.1,
    })
}
