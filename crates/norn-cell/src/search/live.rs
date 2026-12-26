use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::Arc;

use norn_ir::RuntimeValue;

use super::analyzer::{Quality, Term, Token, tokens};
use super::segment::StoredDocFields;
use super::types::VisibilitySet;
use super::visibility_core::{Access, DocumentBinding, include_bound_document};
use crate::disclosure::CallerAuthority;
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::kept_count::{RecordGroup, Which};
use crate::read::{HostReader, ObjectRecord};
use crate::store::{CommitBatch, ReceiptBody};
use crate::{HostStore, MAIN_WORLD, Model, ProofStep};

pub const RECORD_ID_FIELD: &str = "$id";

const WINDOW: usize = 256;
const ROOTS_PER_STEP: usize = 32;
const DIRTY_RECORDS: usize = 4_096;
const POSTINGS: usize = 4_000_000;
const RETRY_MS: u64 = 60_000;
const WORK_PER_CHECK: u32 = 1_024;
const SHED_PER_STEP: usize = 16_384;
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

pub struct Asking<'a> {
    pub wanted: &'a LiveQuery,
    pub scope: &'a SearchScope,
    pub authority: &'a CallerAuthority,
    pub reveals: &'a [String],
    pub proceeds: &'a dyn Fn() -> bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proposal {
    Ranked(Candidates),
    NoIndex,
    Overran,
}

pub trait CandidateSource {
    fn propose(&self, asking: &Asking<'_>) -> Result<Proposal, CellError>;
}

struct Work<'a> {
    proceeds: &'a dyn Fn() -> bool,
    left: Cell<u32>,
    stopped: Cell<bool>,
}

impl<'a> Work<'a> {
    fn new(proceeds: &'a dyn Fn() -> bool) -> Self {
        Self {
            proceeds,
            left: Cell::new(0),
            stopped: Cell::new(false),
        }
    }

    fn goes_on(&self) -> bool {
        if self.stopped.get() {
            return false;
        }
        if let Some(left) = self.left.get().checked_sub(1) {
            self.left.set(left);
        } else {
            self.left.set(WORK_PER_CHECK);
            self.stopped.set(!(self.proceeds)());
        }
        !self.stopped.get()
    }

    fn goes_on_now(&self) -> bool {
        self.left.set(0);
        self.goes_on()
    }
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

#[derive(Debug, Default)]
struct Groups {
    ids: BTreeMap<Arc<RecordGroup>, u32>,
    held: BTreeMap<u32, (Arc<RecordGroup>, usize)>,
    next: u32,
}

impl Groups {
    fn hold(&mut self, group: RecordGroup) -> Result<u32, CellError> {
        if let Some(id) = self.ids.get(&group) {
            if let Some((_, records)) = self.held.get_mut(id) {
                *records = records.saturating_add(1);
            }
            return Ok(*id);
        }
        let id = self.next;
        self.next = id
            .checked_add(1)
            .ok_or(CellError::OutOfRange("search group"))?;
        let group = Arc::new(group);
        self.ids.insert(Arc::clone(&group), id);
        self.held.insert(id, (group, 1));
        Ok(id)
    }

    fn release(&mut self, id: u32) {
        let Some((group, records)) = self.held.get_mut(&id) else {
            return;
        };
        *records = records.saturating_sub(1);
        if *records == 0 {
            self.ids.remove(&*group);
            self.held.remove(&id);
        }
    }
}

struct Found {
    place: Place,
    record: ObjectRecord,
    group: Option<RecordGroup>,
}

#[derive(Default)]
struct ReadRecords {
    found: Vec<Found>,
    unreadable: BTreeSet<Place>,
}

#[derive(Debug)]
struct IndexedRecord {
    place: Place,
    kind: u16,
    group: Option<u32>,
    words: Vec<Arc<str>>,
}

#[derive(Debug, Default)]
struct Index {
    postings: BTreeMap<Arc<str>, BTreeSet<(u32, u16)>>,
    records: BTreeMap<u32, IndexedRecord>,
    places: BTreeMap<Place, u32>,
    skipped: BTreeSet<Place>,
    kinds: Names,
    fields: Names,
    groups: Groups,
    next: u32,
    held: usize,
    full: bool,
}

struct Reach<'a> {
    model: &'a Model,
    scope: &'a SearchScope,
    weights: BTreeMap<(u16, u16), u64>,
    hidden: BTreeSet<u32>,
    work: &'a Work<'a>,
}

impl Reach<'_> {
    fn sees(&self, record: &IndexedRecord) -> bool {
        record
            .group
            .is_none_or(|group| !self.hidden.contains(&group))
    }
}

const fn cannot_be_read(error: &CellError) -> bool {
    matches!(
        error,
        CellError::CorruptValue { .. }
            | CellError::LedgerCorrupt { .. }
            | CellError::Json(_)
            | CellError::Encoding(_)
            | CellError::Value(_)
            | CellError::OutOfRange(_)
    )
}

type Bounds = BTreeMap<u32, u64>;

fn raise(bounds: &mut Bounds, record: u32, score: u64) {
    let best = bounds.entry(record).or_default();
    *best = (*best).max(score);
}

fn both(left: &Bounds, right: &Bounds, work: &Work<'_>) -> Bounds {
    left.iter()
        .take_while(|_| work.goes_on())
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
        if let Some(group) = record.group {
            self.groups.release(group);
        }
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

    fn admit(&mut self, read: ReadRecords) -> Result<(), CellError> {
        self.skipped.extend(read.unreadable);
        read.found
            .into_iter()
            .try_for_each(|found| self.insert(found))
    }

    fn shed(&mut self) -> bool {
        (0..SHED_PER_STEP).all(|_| {
            let word = self.postings.pop_first().is_some();
            let place = self.places.pop_first().is_some();
            self.records.pop_first().is_some() || word || place
        })
    }

    fn insert(&mut self, found: Found) -> Result<(), CellError> {
        let Found {
            place,
            record,
            group,
        } = found;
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
        for (field, text) in text_fields(&record) {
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
        let group = group.map(|group| self.groups.hold(group)).transpose()?;
        self.places.insert(place.clone(), slot);
        self.records.insert(
            slot,
            IndexedRecord {
                place,
                kind,
                group,
                words: words.into_iter().collect(),
            },
        );
        Ok(())
    }

    fn words(&self, term: &Term, work: &Work<'_>) -> BTreeMap<&Arc<str>, Quality> {
        if term.scans() {
            return self
                .postings
                .keys()
                .take_while(|_| work.goes_on())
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
                    work.goes_on()
                        && word.starts_with(form.as_str())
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

    fn term_bounds(&self, term: &Term, reach: &Reach<'_>, only: Option<u16>) -> Bounds {
        let mut bounds = Bounds::new();
        for (word, quality) in self.words(term, reach.work) {
            for (slot, field) in self.postings.get(word).into_iter().flatten() {
                if !reach.work.goes_on() {
                    return bounds;
                }
                if only.is_some_and(|only| only != *field) {
                    continue;
                }
                let weight = self
                    .records
                    .get(slot)
                    .filter(|record| reach.sees(record))
                    .and_then(|record| reach.weights.get(&(record.kind, *field)));
                if let Some(weight) = weight {
                    raise(&mut bounds, *slot, earned(quality, *weight));
                }
            }
        }
        bounds
    }

    fn text_bounds(&self, terms: &[Term], reach: &Reach<'_>, only: Option<u16>) -> Option<Bounds> {
        terms
            .iter()
            .map(|term| self.term_bounds(term, reach, only))
            .reduce(|left, right| both(&left, &right, reach.work))
    }

    fn of_kind(
        &self,
        reach: &Reach<'_>,
        admits: &dyn Fn(&str) -> bool,
    ) -> impl Iterator<Item = u32> {
        let kinds = self
            .kinds
            .ids
            .iter()
            .filter(|(name, _)| admits(name))
            .map(|(_, kind)| *kind)
            .collect::<BTreeSet<_>>();
        self.records
            .iter()
            .take_while(move |_| reach.work.goes_on())
            .filter(move |(_, record)| kinds.contains(&record.kind) && reach.sees(record))
            .map(|(slot, _)| *slot)
    }

    fn slot_bounds(&self, meanings: &[Meaning], reach: &Reach<'_>) -> Bounds {
        let Reach { model, scope, .. } = reach;
        let mut bounds = Bounds::new();
        for meaning in meanings {
            match meaning {
                Meaning::Type { object_type } => {
                    let admits =
                        |name: &str| scope.reads(name) && model.is_a(name, object_type.as_str());
                    for record in self.of_kind(reach, &admits) {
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
                        self.text_bounds(&value_terms(value), reach, Some(*field))
                    });
                    for record in self.of_kind(reach, &admits) {
                        if holding
                            .as_ref()
                            .is_none_or(|holding| holding.contains_key(&record))
                        {
                            raise(&mut bounds, record, VALUE_SCORE);
                        }
                    }
                }
                Meaning::Text(terms) => {
                    for (record, score) in
                        self.text_bounds(terms, reach, None).into_iter().flatten()
                    {
                        raise(&mut bounds, record, score);
                    }
                }
            }
        }
        bounds
    }

    fn candidates(&self, wanted: &LiveQuery, reach: &Reach<'_>) -> Vec<Candidate> {
        wanted
            .slots
            .iter()
            .map(|meanings| self.slot_bounds(meanings, reach))
            .reduce(|left, right| both(&left, &right, reach.work))
            .into_iter()
            .flatten()
            .take_while(|_| reach.work.goes_on())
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
    retired: Vec<Index>,
}

impl LiveSearch {
    fn follows(&self, external: u64, rules: &str, head: u64) -> bool {
        self.external == Some(external) && self.rules == rules && self.through == head
    }

    fn restart(&mut self, external: Option<u64>, rules: String, through: u64) {
        let mut retired = std::mem::take(&mut self.retired);
        let index = std::mem::take(&mut self.index);
        if !(index.records.is_empty() && index.skipped.is_empty()) {
            retired.push(index);
        }
        *self = Self {
            external,
            rules,
            through,
            resume_at: self.resume_at,
            retired,
            ..Self::default()
        };
    }

    fn shed(&mut self) -> bool {
        let Some(index) = self.retired.last_mut() else {
            return false;
        };
        if !index.shed() {
            drop(self.retired.pop());
        }
        true
    }

    fn complete(&self) -> bool {
        matches!(self.walk, Walk::Finished) && !self.index.full && self.index.skipped.is_empty()
    }

    fn note(&mut self, model: &Model, batch: &CommitBatch, body: &ReceiptBody) -> Option<()> {
        if self.through.checked_add(1) != Some(body.commit_seq) {
            return None;
        }
        self.through = body.commit_seq;
        if body.world != MAIN_WORLD {
            return Some(());
        }
        let released = batch
            .marking_declassifications
            .iter()
            .map(|change| (&change.object_type, &change.key));
        let written = body.written.iter().map(|row| (&row.object_type, &row.key));
        for (object_type, key) in written.chain(released) {
            if !crate::kept_count::counted_type(object_type) {
                continue;
            }
            let chain = model.chain(object_type).ok()?;
            let root = crate::history_selection::storage_root(object_type, chain)?;
            self.dirty.insert(Place {
                root: root.to_owned(),
                id: key.clone(),
            });
        }
        (self.dirty.len() <= DIRTY_RECORDS).then_some(())
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn records_of(&self, root: &str, ids: &[&str]) -> Result<Vec<Found>, CellError> {
        let records = self.governed_objects(MAIN_WORLD, root, ids)?;
        let known = records.iter().map(|record| record.id.clone()).collect();
        let mut groups = self
            .record_groups(root, &Which::These(&known))?
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        Ok(records
            .into_iter()
            .map(|record| Found {
                place: Place {
                    root: root.to_owned(),
                    id: record.id.clone(),
                },
                group: groups.remove(&record.id).flatten(),
                record,
            })
            .collect())
    }

    fn records_at(&self, places: &BTreeSet<Place>) -> Result<ReadRecords, CellError> {
        let mut roots = BTreeMap::<&str, Vec<&str>>::new();
        for place in places {
            roots.entry(&place.root).or_default().push(&place.id);
        }
        let mut read = ReadRecords::default();
        for (root, ids) in roots {
            match self.records_of(root, &ids) {
                Ok(found) => read.found.extend(found),
                Err(error) if cannot_be_read(&error) => {
                    for id in ids {
                        match self.records_of(root, &[id]) {
                            Ok(found) => read.found.extend(found),
                            Err(error) if cannot_be_read(&error) => {
                                read.unreadable.insert(Place {
                                    root: root.to_owned(),
                                    id: id.to_owned(),
                                });
                            }
                            Err(error) => return Err(error),
                        }
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(read)
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn note_written(&self, batch: &CommitBatch, body: &ReceiptBody) {
        let Ok(mut live) = self.live_search.try_borrow_mut() else {
            return;
        };
        let marks = live.external.is_some() || live.rules == self.model.model_hash();
        if marks && live.note(&self.model, batch, body).is_some() {
            return;
        }
        let before = body.commit_seq.saturating_sub(1);
        live.restart(None, self.model.model_hash().to_owned(), before);
        if live.note(&self.model, batch, body).is_none() {
            live.restart(None, String::new(), 0);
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
        if live.external.is_none() && live.rules == self.model.model_hash() && live.through == head
        {
            live.external = Some(external);
            live.rules = rules;
        } else if !live.follows(external, &rules, head) {
            live.restart(Some(external), rules, head);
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
            && live.retired.is_empty()
            && self.counting_rules().is_ok_and(|rules| live.rules == rules))
    }

    pub(crate) fn index_next_records(&self, now_ms: u64) -> Result<Option<ProofStep>, CellError> {
        self.served_reader().check_live()?;
        if self.live_search.borrow_mut().shed() {
            return Ok(Some(ProofStep::More));
        }
        if now_ms < self.live_search.borrow().resume_at {
            return Ok(None);
        }
        match self
            .conn
            .read_snapshot(|| Ok::<_, CellError>(self.follow_records()? && self.index_step()?))
        {
            Ok(worked) => Ok(worked.then_some(ProofStep::More)),
            Err(error) => {
                let mut live = self.live_search.borrow_mut();
                live.restart(None, String::new(), 0);
                live.resume_at = now_ms.saturating_add(RETRY_MS);
                drop(live);
                let _reported = self.enforce_invariant_failed_fmt(
                    "CELL-LIVE-SEARCH-1",
                    format_args!("search could not follow the records and starts again: {error}"),
                );
                Ok(None)
            }
        }
    }

    fn admit_records(
        &self,
        reader: &HostReader<'_, E>,
        places: &BTreeSet<Place>,
    ) -> Result<(), CellError> {
        let read = reader.records_at(places)?;
        if !read.unreadable.is_empty() {
            let _reported = self.enforce_invariant_failed_fmt(
                "CELL-LIVE-SEARCH-2",
                format_args!(
                    "search leaves out {} records it cannot read",
                    read.unreadable.len()
                ),
            );
        }
        let mut live = self.live_search.borrow_mut();
        for place in places {
            live.index.remove(place);
            live.index.skipped.remove(place);
            live.dirty.remove(place);
        }
        live.index.admit(read)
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
            self.admit_records(&reader, &written)?;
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
            self.admit_records(&reader, &places)?;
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

impl<E: SqlEngine> HostStore<E> {
    fn hidden_groups(
        &self,
        asking: &Asking<'_>,
        groups: &Groups,
        work: &Work<'_>,
    ) -> Result<BTreeSet<u32>, CellError> {
        let held = groups.held.values().map(|(group, _)| &**group);
        let decided = self.permitted_groups(
            (asking.authority, asking.reveals),
            held.take_while(|_| work.goes_on()),
        )?;
        Ok(groups
            .held
            .keys()
            .zip(decided)
            .filter(|(_, permitted)| !permitted)
            .map(|(id, _)| *id)
            .collect())
    }

    fn written_candidates(
        &self,
        asking: &Asking<'_>,
        dirty: &BTreeSet<Place>,
        work: &Work<'_>,
    ) -> Result<Vec<Candidate>, CellError> {
        let mut roots = BTreeMap::<&str, Vec<&str>>::new();
        for place in dirty {
            roots.entry(&place.root).or_default().push(&place.id);
        }
        let reader = self.served_reader();
        let mut proposed = Vec::with_capacity(dirty.len());
        for (root, ids) in roots {
            for window in ids.chunks(WINDOW) {
                if !work.goes_on_now() {
                    return Ok(proposed);
                }
                let asked = window.iter().map(|id| (*id).to_owned()).collect();
                let known = match reader.record_groups(root, &Which::These(&asked)) {
                    Ok(known) => known,
                    Err(error) if cannot_be_read(&error) => {
                        asked.iter().map(|id| (id.clone(), None)).collect()
                    }
                    Err(error) => return Err(error),
                };
                let groups = known.iter().filter_map(|(_, group)| group.as_ref());
                let mut decided = self
                    .permitted_groups((asking.authority, asking.reveals), groups)?
                    .into_iter();
                for (id, group) in &known {
                    let shown = group.as_ref().is_none_or(|group| {
                        decided.next() == Some(true) && asking.scope.reads(&group.object_type)
                    });
                    if shown {
                        proposed.push(Candidate {
                            root: root.to_owned(),
                            object_type: String::new(),
                            id: id.clone(),
                            bound: u64::MAX,
                        });
                    }
                }
            }
        }
        Ok(proposed)
    }
}

impl<E: SqlEngine> CandidateSource for HostStore<E> {
    fn propose(&self, asking: &Asking<'_>) -> Result<Proposal, CellError> {
        self.served_reader().check_live()?;
        if !self.follow_records()? {
            return Ok(Proposal::NoIndex);
        }
        let work = Work::new(asking.proceeds);
        let live = self.live_search.borrow();
        let reach = Reach {
            model: &self.model,
            scope: asking.scope,
            weights: live.index.weights(asking.scope),
            hidden: self.hidden_groups(asking, &live.index.groups, &work)?,
            work: &work,
        };
        let mut ranked = live.index.candidates(asking.wanted, &reach);
        ranked.retain(|candidate| {
            !live.dirty.contains(&Place {
                root: candidate.root.clone(),
                id: candidate.id.clone(),
            })
        });
        if !asking.wanted.slots.is_empty() {
            ranked.extend(self.written_candidates(asking, &live.dirty, &work)?);
        }
        if !work.goes_on_now() {
            return Ok(Proposal::Overran);
        }
        ranked.sort_by(|left, right| {
            right
                .bound
                .cmp(&left.bound)
                .then_with(|| left.object_type.cmp(&right.object_type))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(Proposal::Ranked(Candidates {
            ranked,
            complete: live.complete(),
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
                        field,
                        text,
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
