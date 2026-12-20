#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::too_many_lines,
    reason = "reference cell host and fault oracle harness"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::marker::PhantomData;
use std::sync::LazyLock;

use hegel::TestCase;
use hegel::generators::{Collection, Integer, integers, weighted_booleans};
use norn_kernel::cell_host::{
    ArtifactEnvelope, ConsumptionMode, InterfaceDef, JsonObject, JsonValue, Link, LinkCardinality,
    LinkId, Multiplicity, ObjectTypeDef, ObjectTypeName, PropertyTypeDef, ResourceStatus,
};
use norn_kernel::serde::{Deserialize, Serialize};
use norn_kernel::{
    BoundedFact, CellCommit, CellHost, Command, CommandId, CommitError, CommitModel, CommitReceipt,
    CommitVersions, CommitView, Consumed, DueTimer, Effect, FactExpectation, FactKey, FactMutation,
    FactState, FactVersion, FactWrite, FreshnessPolicy, Generation, IdempotencyKey, LedgerSeq,
    LinkKey, LinkMutation, LinkReadExpectation, LinkReadTarget, LinkState, LinkWrite, LogicalTime,
    ObservationId, Observed, OwnedRowsCommitProof, Performed, PredicateActionRead, PredicateObject,
    PredicateQuery, PredicateReadExpectation, PredicateReadMember, Proposed, Provenance, Timer,
    TimerId, TypeCatalog, WrittenLinkVersion, WrittenVersion,
};

use crate::runner::{
    Coverage, Failure, MachineTest, ReferenceMachine, Settings, hit_prefixed, panic_message,
    replay_machine, reset_coverage, run_machine, take_coverage,
};

const LAW_LAST: u8 = LAW_UNIVERSE - 1;
const LAW_PAIRS: u8 = LAW_UNIVERSE * LAW_UNIVERSE;

fn draw_int<T: Integer>(tc: &TestCase, lo: T, hi: T) -> T {
    tc.draw_silent(integers::<T>().min_value(lo).max_value(hi))
}
fn draw_any<T: Integer>(tc: &TestCase) -> T {
    tc.draw_silent(integers::<T>())
}
fn draw_flag(tc: &TestCase, p: f64) -> bool {
    tc.draw_silent(weighted_booleans(p))
}
fn draw_pick(tc: &TestCase, weights: &[u32]) -> usize {
    let total = weights.iter().fold(0_u32, |s, w| s.saturating_add(*w));
    let mut roll = draw_int(tc, 0, total.saturating_sub(1));
    for (ix, weight) in weights.iter().enumerate() {
        if roll < *weight {
            return ix;
        }
        roll = roll.saturating_sub(*weight);
    }
    weights.len().saturating_sub(1)
}
fn draw_select<T: Clone>(tc: &TestCase, items: &[T]) -> T {
    match items.get(draw_int(tc, 0, items.len().saturating_sub(1))) {
        Some(item) => item.clone(),
        None => tc.reject(),
    }
}
fn draw_many<T>(
    tc: &TestCase,
    min: usize,
    max: usize,
    mut f: impl FnMut(&TestCase) -> T,
) -> Vec<T> {
    let mut col = Collection::new(tc, min, Some(max));
    let mut out = Vec::new();
    while col.more() {
        out.push(f(tc));
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct LedgerEntry<E> {
    pub seq: LedgerSeq,
    pub consumed: Option<Consumed>,
    pub written: Vec<WrittenVersion>,
    pub linked: Vec<WrittenLinkVersion>,
    pub events: Vec<E>,
}

pub type Responder<C, I> = Box<dyn FnMut(&Command<C>) -> I>;

#[derive(Debug, Clone)]
struct StoredLink {
    target_type: ObjectTypeName,
    state: LinkState,
}

impl StoredLink {
    fn read(&self, source: &FactKey, key: &LinkKey) -> LinkReadTarget {
        LinkReadTarget {
            key: LinkKey::new(
                source.clone(),
                key.link.clone(),
                FactKey::new(self.target_type.as_str(), &key.target.key),
            ),
            version: self.state.version,
        }
    }
}

#[derive(Debug, Clone)]
struct CellCore<E, C, I> {
    now: LogicalTime,
    seq: LedgerSeq,
    types: Vec<ObjectTypeDef>,
    interfaces: Vec<InterfaceDef>,
    property_types: Vec<PropertyTypeDef>,
    law_artifacts: Vec<ArtifactEnvelope>,
    facts: BTreeMap<FactKey, FactState>,
    concrete: BTreeMap<FactKey, ObjectTypeName>,
    links: BTreeMap<LinkKey, StoredLink>,
    ledger: Vec<LedgerEntry<E>>,
    outbox: Vec<Command<C>>,
    generations: BTreeMap<CommandId, Generation>,
    timers: BTreeMap<TimerId, DueTimer<I>>,
    inbox: Vec<Observed<I>>,
    seen: BTreeSet<ObservationId>,
    executions: u64,
}

impl<E, C, I> Default for CellCore<E, C, I> {
    fn default() -> Self {
        Self {
            now: LogicalTime::EPOCH,
            seq: LedgerSeq::default(),
            types: Vec::new(),
            interfaces: Vec::new(),
            property_types: Vec::new(),
            law_artifacts: Vec::new(),
            facts: BTreeMap::new(),
            concrete: BTreeMap::new(),
            links: BTreeMap::new(),
            ledger: Vec::new(),
            outbox: Vec::new(),
            generations: BTreeMap::new(),
            timers: BTreeMap::new(),
            inbox: Vec::new(),
            seen: BTreeSet::new(),
            executions: 0,
        }
    }
}

impl<E, C, I> CellCore<E, C, I> {
    fn catalog(&self) -> TypeCatalog<'_> {
        TypeCatalog::new(&self.types)
            .with_governing_laws(&self.law_artifacts)
            .with_interfaces(&self.interfaces)
            .with_property_types(&self.property_types)
    }

    fn load_with_concrete(&self, key: &FactKey) -> (FactState, Option<ObjectTypeName>) {
        let catalog = self.catalog();
        let model = CommitModel::new(&catalog);
        let canonical = model.canonical(key);
        let mut state = self.facts.get(&canonical).cloned().unwrap_or_default();
        let concrete = self
            .concrete
            .get(&canonical)
            .filter(|c| model.is_a(c, &key.object_type))
            .cloned();
        if concrete.is_none() {
            state.values = None;
        }
        (state, concrete)
    }

    fn predicate_objects(
        &self,
        predicate: &PredicateQuery,
        limit: usize,
        max_bytes: u64,
    ) -> Option<Vec<PredicateObject>> {
        let catalog = self.catalog();
        if !catalog.contains(&predicate.object_type) {
            return None;
        }
        let model = CommitModel::new(&catalog);
        let (mut bytes, mut candidates) = (0_u64, Vec::new());
        for (key, state) in &self.facts {
            let (Some(values), Some(concrete)) = (state.values.as_ref(), self.concrete.get(key))
            else {
                continue;
            };
            if !model.is_a(concrete, &predicate.object_type) {
                continue;
            }
            if max_bytes < u64::MAX {
                bytes = bytes.saturating_add(canonical_json_bytes(values));
                if bytes > max_bytes {
                    return None;
                }
            }
            candidates.push((
                FactKey::new(concrete.as_str(), &key.key),
                state.version,
                values,
            ));
        }
        let rows = candidates.iter().map(|(k, v, vals)| (k, *v, *vals));
        Some(norn_kernel::predicate_read::select_members(
            predicate, rows, limit,
        ))
    }

    fn apply_writes_and_links(
        &mut self,
        writes: Vec<FactWrite>,
        written: &[WrittenVersion],
        fact_keys: Vec<FactKey>,
        links: Vec<LinkWrite>,
        linked: &[WrittenLinkVersion],
        link_keys: Vec<LinkKey>,
    ) {
        for ((w, v), canonical) in writes.into_iter().zip(written).zip(fact_keys) {
            let values = match w.mutation {
                FactMutation::Put { values } => {
                    self.concrete.insert(canonical.clone(), w.key.object_type);
                    Some(values)
                }
                FactMutation::Delete => {
                    self.concrete.remove(&canonical);
                    None
                }
            };
            self.facts.insert(
                canonical,
                FactState {
                    version: v.version,
                    values,
                },
            );
        }
        for ((w, v), canonical) in links.into_iter().zip(linked).zip(link_keys) {
            let values = match w.mutation {
                LinkMutation::Add { values } => Some(values),
                LinkMutation::Remove => None,
            };
            self.links.insert(
                canonical,
                StoredLink {
                    target_type: w.key.target.object_type,
                    state: LinkState {
                        version: v.version,
                        values,
                    },
                },
            );
        }
    }

    fn expected_link_targets(&self, source: &FactKey, link: &str) -> Vec<LinkReadTarget> {
        let catalog = self.catalog();
        let model = CommitModel::new(&catalog);
        let canonical_source = model.canonical(source);
        let mut targets = Vec::new();
        for (key, slot) in &self.links {
            if key.source != canonical_source || key.link != link || !slot.state.exists() {
                continue;
            }
            targets.push(slot.read(source, key));
        }
        targets
    }

    fn next_timer(&self) -> Option<DueTimer<I>>
    where
        I: Clone,
    {
        self.timers
            .values()
            .filter(|d| d.timer.due <= self.now)
            .min_by(|a, b| (a.timer.due, &a.timer.id).cmp(&(b.timer.due, &b.timer.id)))
            .cloned()
    }
}

fn canonical_json_bytes(values: &JsonObject) -> u64 {
    JsonValue::Object(values.clone())
        .canonical_json()
        .map_or(u64::MAX, |v| u64::try_from(v.len()).unwrap_or(u64::MAX))
}

struct CoreView<'a, E, C, I> {
    core: &'a CellCore<E, C, I>,
    pending_result: Option<(&'a CommandId, Generation)>,
}

impl<E, C, I> CommitView for CoreView<'_, E, C, I> {
    type Error = Infallible;
    fn pending(&self, consumed: &Consumed) -> Result<bool, Infallible> {
        Ok(match consumed {
            Consumed::Timer { id, incarnation } => self
                .core
                .timers
                .get(id)
                .is_some_and(|d| d.incarnation == *incarnation),
            Consumed::Result {
                command,
                generation,
            } => self
                .pending_result
                .is_some_and(|(id, g)| id == command && g == *generation),
            Consumed::Observation { id } => self.core.inbox.iter().any(|o| o.id == *id),
        })
    }
    fn version(&self, k: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(self
            .core
            .facts
            .get(k)
            .map_or(FactVersion::ABSENT, |s| s.version))
    }
    fn concrete(&self, k: &FactKey) -> Result<Option<ObjectTypeName>, Infallible> {
        Ok(self.core.concrete.get(k).cloned())
    }
    fn object_values(&self, k: &FactKey) -> Result<Option<JsonObject>, Infallible> {
        Ok(self.core.facts.get(k).and_then(|s| s.values.clone()))
    }
    fn link_version(&self, k: &LinkKey) -> Result<FactVersion, Infallible> {
        Ok(self
            .core
            .links
            .get(k)
            .map_or(FactVersion::ABSENT, |slot| slot.state.version))
    }
    fn link_targets(
        &self,
        source: &FactKey,
        link: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, Infallible> {
        let catalog = self.core.catalog();
        let canonical_source = CommitModel::new(&catalog).canonical(source);
        let (mut reads, mut bytes) = (Vec::new(), 0usize);
        for (key, slot) in self
            .core
            .links
            .iter()
            .filter(|(k, s)| k.source == canonical_source && k.link == link && s.state.exists())
        {
            bytes = bytes.saturating_add(key.target.key.len());
            if reads.len() == 1_000 || bytes > 262_144 {
                return Ok(None);
            }
            reads.push(LinkReadTarget {
                key: key.clone(),
                version: slot.state.version,
            });
        }
        Ok(Some(reads))
    }
    fn predicate_members(
        &self,
        predicate: &PredicateQuery,
        limit: usize,
    ) -> Result<Option<Vec<PredicateReadMember>>, Infallible> {
        Ok(self
            .core
            .predicate_objects(predicate, limit, u64::MAX)
            .map(|o| o.iter().map(PredicateObject::member).collect()))
    }
    fn has_link_target(
        &self,
        source: &FactKey,
        link: &str,
        excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        Ok(Some(self.core.links.iter().any(|(k, s)| {
            k.source == *source
                && k.link == link
                && s.state.exists()
                && !excluded.contains(&k.target)
        })))
    }
    fn has_link_source(
        &self,
        source_type: &ObjectTypeName,
        target: &FactKey,
        link: &str,
        excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        let catalog = self.core.catalog();
        let model = CommitModel::new(&catalog);
        Ok(Some(self.core.links.iter().any(|(k, s)| {
            if k.target != *target
                || k.link != link
                || !s.state.exists()
                || excluded.contains(&k.source)
            {
                return false;
            }
            let owner = self
                .core
                .concrete
                .get(&k.source)
                .and_then(|c| model.link_owner(c, link))
                .or_else(|| model.link_owner(&k.source.object_type, link));
            owner.as_ref() == Some(source_type)
        })))
    }
    fn links_of(&self, k: &FactKey) -> Result<Vec<LinkKey>, Infallible> {
        Ok(self
            .core
            .links
            .iter()
            .filter(|(l, s)| s.state.exists() && (l.source == *k || l.target == *k))
            .map(|(l, _)| l.clone())
            .collect())
    }
}

pub struct MemoryCell<E, C, I> {
    core: CellCore<E, C, I>,
    performed: Option<Performed<I>>,
    published: Vec<CommitReceipt>,
    responder: Responder<C, I>,
}

impl<E, C, I> MemoryCell<E, C, I> {
    pub fn new(responder: impl FnMut(&Command<C>) -> I + 'static) -> Self {
        Self {
            core: CellCore::default(),
            performed: None,
            published: Vec::new(),
            responder: Box::new(responder),
        }
    }
    #[must_use]
    pub fn with_types(mut self, types: Vec<ObjectTypeDef>) -> Self {
        self.core.types = types;
        self
    }
    #[must_use]
    pub fn with_interfaces(mut self, interfaces: Vec<InterfaceDef>) -> Self {
        self.core.interfaces = interfaces;
        self
    }
    #[must_use]
    pub fn with_property_types(mut self, property_types: Vec<PropertyTypeDef>) -> Self {
        self.core.property_types = property_types;
        self
    }
    #[must_use]
    pub fn with_governing_laws(mut self, artifacts: Vec<ArtifactEnvelope>) -> Self {
        self.core.law_artifacts = artifacts;
        self
    }
    #[must_use]
    pub const fn now(&self) -> LogicalTime {
        self.core.now
    }
    pub fn advance_to(&mut self, now: LogicalTime) {
        self.core.now = self.core.now.max(now);
    }
    pub fn inject(&mut self, observed: Observed<I>) -> bool {
        if self.core.seen.insert(observed.id.clone()) {
            self.core.inbox.push(observed);
            true
        } else {
            false
        }
    }
    #[must_use]
    pub const fn executions(&self) -> u64 {
        self.core.executions
    }
    #[must_use]
    pub fn ledger(&self) -> &[LedgerEntry<E>] {
        &self.core.ledger
    }
    #[must_use]
    pub fn outbox(&self) -> &[Command<C>] {
        &self.core.outbox
    }
    #[must_use]
    pub const fn timers(&self) -> &BTreeMap<TimerId, DueTimer<I>> {
        &self.core.timers
    }
    #[must_use]
    pub fn published(&self) -> &[CommitReceipt] {
        &self.published
    }

    fn commit_inner(
        &mut self,
        mut commit: CellCommit<E, C, I>,
        owned_rows: Option<OwnedRowsCommitProof>,
    ) -> Result<CommitReceipt, CommitError<Infallible>>
    where
        E: 'static,
        I: Clone + norn_kernel::serde::Serialize,
    {
        let (CommitVersions { written, linked }, fact_keys, link_keys) = {
            let catalog = self.core.catalog();
            for w in &mut commit.writes {
                if let FactMutation::Put { values } = &mut w.mutation {
                    *values = catalog
                        .effective_object_values(&w.key.object_type, values)
                        .map_err(|e| CommitError::EffectiveValues {
                            key: w.key.clone(),
                            reason: e.to_string(),
                        })?;
                }
            }
            let model = CommitModel::new(&catalog);
            let pending_result = self.performed.as_ref().map(|p| (&p.command, p.generation));
            let view = CoreView {
                core: &self.core,
                pending_result,
            };
            let versions = Proposed::new(&commit)
                .authorize(owned_rows, None)?
                .check(&model, &view)?
                .into_versions();
            let fks = commit
                .writes
                .iter()
                .map(|w| model.canonical(&w.key))
                .collect();
            let lks = commit
                .links
                .iter()
                .map(|w| model.canonical_link(&w.key))
                .collect();
            (versions, fks, lks)
        };
        let seq = self.core.seq.checked_next().ok_or(CommitError::Overflow)?;
        match &commit.consumes {
            Some(Consumed::Timer { id, .. }) => {
                self.core.timers.remove(id);
            }
            Some(Consumed::Result { command, .. }) => {
                self.performed = None;
                self.core.outbox.retain(|p| p.id != *command);
            }
            Some(Consumed::Observation { id }) => self.core.inbox.retain(|o| o.id != *id),
            None => {}
        }
        self.core.apply_writes_and_links(
            commit.writes,
            &written,
            fact_keys,
            commit.links,
            &linked,
            link_keys,
        );
        for effect in commit.effects {
            match effect {
                Effect::Perform(cmd) => {
                    if self
                        .core
                        .generations
                        .get(&cmd.id)
                        .is_some_and(|k| *k >= cmd.generation)
                    {
                        continue;
                    }
                    self.core.generations.insert(cmd.id.clone(), cmd.generation);
                    if self.performed.as_ref().is_some_and(|p| p.command == cmd.id) {
                        self.performed = None;
                    }
                    if let Some(slot) = self.core.outbox.iter_mut().find(|s| s.id == cmd.id) {
                        *slot = cmd;
                    } else {
                        self.core.outbox.push(cmd);
                    }
                }
                Effect::Schedule(timer) => {
                    self.core.timers.insert(
                        timer.id.clone(),
                        DueTimer {
                            timer,
                            incarnation: seq,
                        },
                    );
                }
                Effect::CancelTimer(id) => {
                    self.core.timers.remove(&id);
                }
            }
        }
        self.core.seq = seq;
        self.core.ledger.push(LedgerEntry {
            seq,
            consumed: commit.consumes,
            written: written.clone(),
            linked: linked.clone(),
            events: commit.events,
        });
        Ok(CommitReceipt {
            seq,
            written,
            linked,
        })
    }
}

impl<E: 'static, C, I: Clone + norn_kernel::serde::Serialize> CellHost for MemoryCell<E, C, I> {
    type Event = E;
    type Command = C;
    type Input = I;
    type Error = Infallible;

    fn load(&self, key: &FactKey) -> Result<FactState, Infallible> {
        Ok(self.core.load_with_concrete(key).0)
    }
    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Infallible> {
        let (state, concrete) = self.core.load_with_concrete(key);
        if state.values.as_ref().map_or(0, canonical_json_bytes) > max_bytes {
            return Ok(None);
        }
        Ok(Some(BoundedFact {
            concrete_type: state.exists().then_some(concrete).flatten(),
            state,
        }))
    }
    fn load_link(&self, key: &LinkKey) -> Result<LinkState, Infallible> {
        let catalog = self.core.catalog();
        let canonical = CommitModel::new(&catalog).canonical_link(key);
        Ok(self
            .core
            .links
            .get(&canonical)
            .map_or_else(LinkState::default, |slot| slot.state.clone()))
    }
    fn read_predicate(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        max_bytes: u64,
    ) -> Result<Option<Vec<PredicateObject>>, Infallible> {
        Ok(self
            .core
            .predicate_objects(predicate, max_members.saturating_add(1), max_bytes))
    }
    fn read_predicate_for_action(
        &self,
        predicate: &PredicateQuery,
        max_members: usize,
        _max_bytes: u64,
        authorize: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Result<PredicateActionRead, Infallible> {
        let Some(mut objects) = self
            .core
            .predicate_objects(predicate, usize::MAX, u64::MAX)
            .filter(|rows| rows.iter().all(&mut *authorize))
        else {
            return Ok(PredicateActionRead::Concealed);
        };
        objects.truncate(max_members.saturating_add(1));
        Ok(PredicateActionRead::Admitted(objects))
    }
    fn read_link_targets(
        &self,
        source: &FactKey,
        link: &str,
        max_targets: usize,
        max_key_bytes: u64,
    ) -> Result<Option<Vec<LinkReadTarget>>, Infallible> {
        let catalog = self.core.catalog();
        let model = CommitModel::new(&catalog);
        let canonical_source = model.canonical(source);
        let (mut targets, mut key_bytes) = (Vec::new(), 0_u64);
        for (key, slot) in &self.core.links {
            if key.source != canonical_source || key.link != link || !slot.state.exists() {
                continue;
            }
            key_bytes =
                key_bytes.saturating_add(u64::try_from(key.target.key.len()).unwrap_or(u64::MAX));
            if targets.len() == max_targets || key_bytes > max_key_bytes {
                return Ok(None);
            }
            targets.push(slot.read(source, key));
        }
        Ok(Some(targets))
    }
    fn commit(
        &mut self,
        commit: CellCommit<E, C, I>,
    ) -> Result<CommitReceipt, CommitError<Infallible>> {
        self.commit_inner(commit, None)
    }
    fn commit_owned_rows(
        &mut self,
        commit: CellCommit<E, C, I>,
        proof: OwnedRowsCommitProof,
    ) -> Result<CommitReceipt, CommitError<Infallible>> {
        if proof.quantity().is_some() {
            return Err(CommitError::ObservationAuthorization);
        }
        self.commit_inner(commit, Some(proof))
    }
    fn perform(&mut self) -> Result<Option<Performed<I>>, Infallible> {
        if let Some(p) = &self.performed {
            return Ok(Some(p.clone()));
        }
        let Some(cmd) = self.core.outbox.first() else {
            return Ok(None);
        };
        let p = Performed {
            command: cmd.id.clone(),
            generation: cmd.generation,
            input: (self.responder)(cmd),
        };
        self.core.executions = self.core.executions.saturating_add(1);
        self.performed = Some(p.clone());
        Ok(Some(p))
    }
    fn observe(&mut self) -> Result<Option<Observed<I>>, Infallible> {
        Ok(self.core.inbox.first().cloned())
    }
    fn clock(&mut self) -> Result<Option<DueTimer<I>>, Infallible> {
        Ok(self.core.next_timer())
    }
    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), Infallible> {
        self.published.push(receipt.clone());
        Ok(())
    }
}

pub type LawEvent = u8;
pub type LawCommand = u8;
pub type LawCommit = CellCommit<LawEvent, LawCommand, LawInput>;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde")]
pub enum LawInput {
    Timer(u8),
    Result(u8),
    Observed(u8),
}

pub const LAW_UNIVERSE: u8 = 3;
pub const LAW_THING: &str = "law.Thing";
pub const LAW_CHILD: &str = "law.Child";
pub const LAW_LINK: &str = "rel";
pub const LAW_OWNER: &str = "owner";
pub const LAW_STRAY: &str = "stray";
pub const LAW_LINKS: u8 = 3 * LAW_UNIVERSE * LAW_UNIVERSE;
pub const LAW_DECLARED_LINKS: u8 = 2 * LAW_UNIVERSE * LAW_UNIVERSE;

#[must_use]
pub fn law_object_types() -> Vec<ObjectTypeDef> {
    let link = |id: &str, to: Multiplicity| Link {
        id: LinkId(id.to_owned()),
        description: None,
        target: ObjectTypeName(LAW_THING.to_owned()),
        cardinality: LinkCardinality {
            to,
            from: Multiplicity::Many,
            required: false,
        },
        inverse: None,
        acyclic: false,
        properties: Vec::new(),
    };
    let ty = |name: &str, extends: Option<&str>, links: Vec<Link>| ObjectTypeDef {
        immutable: false,
        role: None,
        name: ObjectTypeName(name.to_owned()),
        description: None,
        status: ResourceStatus::default(),
        extends: extends.map(|n| ObjectTypeName(n.to_owned())),
        implements: Vec::new(),
        markings: Vec::new(),
        properties: Vec::new(),
        links,
        owned_collections: Vec::new(),
        identity: Vec::new(),
        invariants: Vec::new(),
        lifecycles: Vec::new(),
        accounting_leg: None,
        distinct_from: Vec::new(),
        consumption: ConsumptionMode::Unrestricted,
    };
    vec![
        ty(
            LAW_THING,
            None,
            vec![
                link(LAW_LINK, Multiplicity::Many),
                link(LAW_OWNER, Multiplicity::One),
            ],
        ),
        ty(LAW_CHILD, Some(LAW_THING), Vec::new()),
    ]
}

#[must_use]
pub fn law_key(n: u8) -> FactKey {
    FactKey::new(if n == 2 { LAW_CHILD } else { LAW_THING }, format!("k{n}"))
}
#[must_use]
pub fn law_alias(n: u8) -> FactKey {
    FactKey::new(LAW_THING, format!("k{n}"))
}
#[must_use]
pub fn law_fact_keys() -> Vec<FactKey> {
    (0..LAW_UNIVERSE)
        .map(law_key)
        .chain([law_alias(2)])
        .collect()
}
#[must_use]
pub fn law_link_key(n: u8) -> LinkKey {
    let link = match n / LAW_PAIRS {
        0 => LAW_LINK,
        1 => LAW_OWNER,
        _ => LAW_STRAY,
    };
    let m = n % LAW_PAIRS;
    LinkKey::new(law_key(m % LAW_UNIVERSE), link, law_key(m / LAW_UNIVERSE))
}
pub fn record_write<H: CellHost>(
    host: &H,
    key: &FactKey,
    step: Option<(&str, Vec<JsonValue>)>,
    observe: impl FnOnce(FactState) -> JsonObject,
) -> Result<JsonValue, H::Error> {
    let mut row = JsonObject::from([("state".into(), JsonValue::Object(observe(host.load(key)?)))]);
    if let Some((action, args)) = step {
        row.insert("action".into(), JsonValue::from(action));
        row.insert("args".into(), JsonValue::Array(args));
    }
    Ok(JsonValue::Object(row))
}
#[must_use]
pub fn law_values(value: u8) -> JsonObject {
    JsonObject::from([("v".to_owned(), JsonValue::from(i64::from(value)))])
}
#[must_use]
pub fn law_command(n: u8, generation: u64, payload: u8) -> Command<LawCommand> {
    Command {
        id: CommandId(format!("c{n}")),
        generation: Generation(generation),
        idempotency_key: IdempotencyKey(format!("c{n}/{generation}")),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload,
    }
}
#[must_use]
pub fn law_timer_id(n: u8) -> TimerId {
    TimerId(format!("t{n}"))
}
#[must_use]
pub fn law_observed(n: u8, payload: u8) -> Observed<LawInput> {
    Observed {
        id: ObservationId(format!("o{n}")),
        provenance: Provenance {
            source: "law".to_owned(),
            source_id: format!("record-{n}"),
            observed_at: LogicalTime::EPOCH,
            mapping_version: "law/1".to_owned(),
        },
        input: LawInput::Observed(payload),
    }
}
#[must_use]
pub fn law_responder(command: &Command<LawCommand>) -> LawInput {
    LawInput::Result(command.payload)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub enum FaultKind {
    Crash,
    IoError,
    CommitFails,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub struct FaultPlan {
    pub kind: FaultKind,
    pub transaction: u8,
    pub at_statement: u8,
}

pub trait SimulatedCell:
    CellHost<Event = LawEvent, Command = LawCommand, Input = LawInput> + 'static
{
    const COMMITS_PERFORM_CLAIMS: bool = false;
    const FAULT_KINDS: &'static [FaultKind] = &[];
    const CHECKS_LINK_LINEAGE: bool = false;
    const NETWORK: bool = false;
    const TRACKS_LATE_OUTCOMES: bool = false;

    fn sim_unresolved_claim(&self) -> Result<Option<(CommandId, Generation)>, String> {
        Ok(None)
    }
    fn sim_arm_fault(&mut self, _plan: FaultPlan) {}
    fn sim_disarm_fault(&mut self) -> bool {
        false
    }
    fn sim_dispatch(&mut self) -> Result<Option<Command<LawCommand>>, String> {
        Ok(None)
    }
    fn sim_deliver(&mut self, _cmd: &Command<LawCommand>, _in: &LawInput) -> Result<bool, String> {
        Ok(false)
    }
    fn sim_authorize_reissue(
        &mut self,
        _cmd: &CommandId,
        _from: Generation,
        _next: Generation,
    ) -> Result<(), String> {
        Ok(())
    }
    fn sim_prior_outcomes(&self) -> Vec<(CommandId, Vec<u64>)> {
        Vec::new()
    }
    fn sim_new() -> Self;
    fn sim_advance_to(&mut self, now: LogicalTime);
    fn sim_inject(&mut self, observed: Observed<LawInput>);
    fn sim_executions(&self) -> u64;
    fn sim_outbox(&self) -> Vec<Command<LawCommand>>;
    fn sim_timers(&self) -> Vec<DueTimer<LawInput>>;
    fn sim_ledger(&self) -> Vec<LedgerEntry<LawEvent>>;
}

impl SimulatedCell for MemoryCell<LawEvent, LawCommand, LawInput> {
    fn sim_new() -> Self {
        Self::new(law_responder).with_types(law_object_types())
    }
    fn sim_advance_to(&mut self, now: LogicalTime) {
        self.advance_to(now);
    }
    fn sim_inject(&mut self, observed: Observed<LawInput>) {
        self.inject(observed);
    }
    fn sim_executions(&self) -> u64 {
        self.executions()
    }
    fn sim_outbox(&self) -> Vec<Command<LawCommand>> {
        self.outbox().to_vec()
    }
    fn sim_timers(&self) -> Vec<DueTimer<LawInput>> {
        self.timers().values().cloned().collect()
    }
    fn sim_ledger(&self) -> Vec<LedgerEntry<LawEvent>> {
        self.ledger().to_vec()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub enum CellOp {
    Commit(LawCommit),
    Perform,
    Observe,
    Clock,
    Advance(u64),
    Inject { id: u8, payload: u8 },
    Faulted(Box<Faulted>),
    Dispatch(Box<Dispatching>),
    Deliver(Box<Delivery>),
    Lose(u8),
    Reinject(Box<Reinjecting>),
    Exchange(Box<Exchange>),
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub struct Reinjecting {
    pub id: u8,
    pub payload: u8,
    pub consume: LawCommit,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub struct Exchange {
    pub prepare: Option<LawCommit>,
    pub reissue: LawCommit,
    pub first: Command<LawCommand>,
    pub second: Command<LawCommand>,
}
impl Exchange {
    fn tail(&self) -> [Option<Delivery>; 4] {
        let d = |c: &Command<LawCommand>, route| {
            Some(Delivery {
                command: c.clone(),
                input: law_responder(c),
                route,
            })
        };
        [
            d(&self.second, Route::OutOfOrder),
            d(&self.second, Route::Duplicate),
            None,
            d(&self.first, Route::Duplicate),
        ]
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub struct Dispatching {
    pub prepare: Option<LawCommit>,
    pub reissue: Option<LawCommit>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub struct Delivery {
    pub command: Command<LawCommand>,
    pub input: LawInput,
    pub route: Route,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub enum Route {
    InOrder,
    OutOfOrder,
    Duplicate,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub struct Faulted {
    pub plan: FaultPlan,
    pub prepare: Option<LawCommit>,
    pub target: FaultTarget,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(crate = "norn_kernel::serde", deny_unknown_fields)]
pub enum FaultTarget {
    Commit(Box<LawCommit>),
    Perform,
}

#[derive(Debug, Clone, PartialEq)]
enum Expect {
    Commit(Result<CommitReceipt, CommitError<Infallible>>),
    Perform {
        delivered: Option<Performed<LawInput>>,
        executed: bool,
    },
    Observe(Option<Observed<LawInput>>),
    Clock(Option<DueTimer<LawInput>>),
    Failed,
    Dispatch(Option<Command<LawCommand>>),
    Deliver {
        recorded: bool,
        stale: bool,
        delayed: bool,
    },
    Inject {
        duplicate: bool,
        late: bool,
    },
    Nothing,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Firing {
    Fires,
    Never,
    Either,
}
type ReissueAuth = (CommandId, Generation, Generation);
type ArmedFault = (FaultPlan, Firing);

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    facts: Vec<Result<FactState, String>>,
    links: Vec<Result<LinkState, String>>,
    clock: Result<Option<DueTimer<LawInput>>, String>,
    observe: Result<Option<Observed<LawInput>>, String>,
    outbox: Vec<Command<LawCommand>>,
    unresolved_claim: Result<Option<(CommandId, Generation)>, String>,
    timers: Vec<DueTimer<LawInput>>,
    ledger: Vec<LedgerEntry<LawEvent>>,
    executions: u64,
    prior_outcomes: Vec<(CommandId, Vec<u64>)>,
}

static LAW_TYPES: LazyLock<Vec<ObjectTypeDef>> = LazyLock::new(law_object_types);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Head {
    #[default]
    Fresh,
    Claimed,
    Recorded,
}

#[derive(Debug, Clone)]
pub struct CellModel {
    core: CellCore<LawEvent, LawCommand, LawInput>,
    commits_perform_claims: bool,
    unknown: Option<BTreeMap<FactKey, bool>>,
    head: Head,
    enqueued_payloads: BTreeMap<(CommandId, Generation), LawCommand>,
    dispatched_in_epoch: BTreeMap<CommandId, BTreeSet<u64>>,
    all_dispatched: BTreeMap<CommandId, BTreeSet<u64>>,
    settled_generations: BTreeMap<CommandId, BTreeSet<u64>>,
    prior_outcomes: Option<BTreeMap<CommandId, BTreeSet<u64>>>,
    consumed_in_epoch: BTreeSet<CommandId>,
    in_flight: Vec<(Command<LawCommand>, LawInput, u64)>,
    sent: Vec<(Command<LawCommand>, LawInput, u64)>,
    steps: u64,
}

impl Default for CellModel {
    fn default() -> Self {
        Self {
            core: CellCore {
                types: LAW_TYPES.clone(),
                ..CellCore::default()
            },
            commits_perform_claims: false,
            unknown: None,
            head: Head::Fresh,
            enqueued_payloads: BTreeMap::new(),
            dispatched_in_epoch: BTreeMap::new(),
            all_dispatched: BTreeMap::new(),
            settled_generations: BTreeMap::new(),
            prior_outcomes: None,
            consumed_in_epoch: BTreeSet::new(),
            in_flight: Vec::new(),
            sent: Vec::new(),
            steps: 0,
        }
    }
}

impl CellModel {
    fn view(&self) -> CoreView<'_, LawEvent, LawCommand, LawInput> {
        let pending_result = (self.head == Head::Recorded)
            .then(|| self.core.outbox.first().map(|h| (&h.id, h.generation)))
            .flatten();
        CoreView {
            core: &self.core,
            pending_result,
        }
    }
    fn version(&self, key: &FactKey) -> FactVersion {
        let cat = self.core.catalog();
        self.core
            .facts
            .get(&CommitModel::new(&cat).canonical(key))
            .map_or(FactVersion::ABSENT, |s| s.version)
    }
    fn link_version(&self, key: &LinkKey) -> FactVersion {
        let cat = self.core.catalog();
        self.core
            .links
            .get(&CommitModel::new(&cat).canonical_link(key))
            .map_or(FactVersion::ABSENT, |slot| slot.state.version)
    }
    fn commit(&mut self, commit: &LawCommit) -> Result<CommitReceipt, CommitError<Infallible>> {
        let (CommitVersions { written, linked }, fact_keys, link_keys) = {
            let catalog = self.core.catalog();
            let model = CommitModel::new(&catalog);
            let versions = Proposed::new(commit)
                .authorize(None, None)?
                .check(&model, &self.view())?
                .into_versions();
            let fks: Vec<_> = commit
                .writes
                .iter()
                .map(|w| model.canonical(&w.key))
                .collect();
            let lks: Vec<_> = commit
                .links
                .iter()
                .map(|w| model.canonical_link(&w.key))
                .collect();
            if let Some(unknown) = &self.unknown {
                let tainted = commit.reads.iter().any(|r| {
                    let k = model.canonical(&r.key);
                    r.expected != FactVersion::ABSENT
                        && (!self.core.concrete.contains_key(&k) || unknown.contains_key(&k))
                });
                if !lks.is_empty()
                    && (tainted
                        || lks.iter().flat_map(|k| [&k.source, &k.target]).any(|k| {
                            unknown.get(k) == Some(&true) && self.core.concrete.contains_key(k)
                        }))
                {
                    return Err(CommitError::ClassifiedLinkMutation);
                }
            }
            (versions, fks, lks)
        };
        let seq = self.core.seq.checked_next().ok_or(CommitError::Overflow)?;
        if let Some(unknown) = &mut self.unknown {
            let catalog = self.core.catalog();
            let model = CommitModel::new(&catalog);
            if commit.reads.iter().any(|r| {
                let k = model.canonical(&r.key);
                r.expected != FactVersion::ABSENT
                    && (!self.core.concrete.contains_key(&k) || unknown.contains_key(&k))
            }) {
                for (k, w) in fact_keys.iter().zip(&commit.writes) {
                    let occ = w.expected == FactVersion::ABSENT
                        || matches!(&w.mutation, FactMutation::Put { values } if self.core.facts.get(k).and_then(|s| s.values.as_ref()) == Some(values));
                    *unknown.entry(k.clone()).or_default() |= occ;
                }
            }
        }
        match &commit.consumes {
            Some(Consumed::Timer { id, .. }) => {
                self.core.timers.remove(id);
            }
            Some(Consumed::Result { command, .. }) => {
                self.head = Head::Fresh;
                self.consumed_in_epoch.insert(command.clone());
                if !self.core.outbox.is_empty() {
                    self.core.outbox.remove(0);
                }
            }
            Some(Consumed::Observation { id }) => self.core.inbox.retain(|o| o.id != *id),
            None => {}
        }
        self.core.apply_writes_and_links(
            commit.writes.clone(),
            &written,
            fact_keys,
            commit.links.clone(),
            &linked,
            link_keys,
        );
        for effect in &commit.effects {
            match effect {
                Effect::Perform(cmd) => {
                    if self
                        .core
                        .generations
                        .get(&cmd.id)
                        .is_some_and(|k| *k >= cmd.generation)
                    {
                        continue;
                    }
                    if self.consumed_in_epoch.remove(&cmd.id) {
                        self.dispatched_in_epoch.remove(&cmd.id);
                        if let Some(p) = &mut self.prior_outcomes {
                            p.remove(&cmd.id);
                        }
                    }
                    self.core.generations.insert(cmd.id.clone(), cmd.generation);
                    self.enqueued_payloads
                        .insert((cmd.id.clone(), cmd.generation), cmd.payload);
                    let pos = self.core.outbox.iter().position(|s| s.id == cmd.id);
                    if pos == Some(0) {
                        self.head = Head::Fresh;
                    }
                    match pos.and_then(|ix| self.core.outbox.get_mut(ix)) {
                        Some(slot) => *slot = cmd.clone(),
                        None => self.core.outbox.push(cmd.clone()),
                    }
                }
                Effect::Schedule(timer) => {
                    self.core.timers.insert(
                        timer.id.clone(),
                        DueTimer {
                            timer: timer.clone(),
                            incarnation: seq,
                        },
                    );
                }
                Effect::CancelTimer(id) => {
                    self.core.timers.remove(id);
                }
            }
        }
        self.core.seq = seq;
        self.core.ledger.push(LedgerEntry {
            seq,
            consumed: commit.consumes.clone(),
            written: written.clone(),
            linked: linked.clone(),
            events: commit.events.clone(),
        });
        Ok(CommitReceipt {
            seq,
            written,
            linked,
        })
    }

    fn claim(&mut self) {
        self.core.seq = LedgerSeq(self.core.seq.0.saturating_add(1));
        self.core.ledger.push(LedgerEntry {
            seq: self.core.seq,
            consumed: None,
            written: Vec::new(),
            linked: Vec::new(),
            events: Vec::new(),
        });
    }
    fn fresh_head(&self) -> bool {
        !self.core.outbox.is_empty() && self.head == Head::Fresh
    }
    fn perform(&mut self) -> Expect {
        let Some(head) = self.core.outbox.first() else {
            return Expect::Perform {
                delivered: None,
                executed: false,
            };
        };
        if self.head == Head::Claimed {
            return Expect::Failed;
        }
        let delivered = Performed {
            command: head.id.clone(),
            generation: head.generation,
            input: law_responder(head),
        };
        let executed = self.head != Head::Recorded;
        if executed {
            if self.commits_perform_claims {
                self.claim();
            }
            self.settled_generations
                .entry(delivered.command.clone())
                .or_default()
                .insert(delivered.generation.0);
            self.core.executions = self.core.executions.saturating_add(1);
            self.head = Head::Recorded;
        }
        Expect::Perform {
            delivered: Some(delivered),
            executed,
        }
    }
    fn reissue_head(&self) -> Option<LawCommit> {
        let h = self
            .core
            .outbox
            .first()
            .filter(|_| self.head == Head::Claimed)?;
        let g = self
            .core
            .generations
            .get(&h.id)
            .map_or(h.generation.0, |k| k.0)
            .saturating_add(1);
        Some(CellCommit {
            effects: vec![Effect::Perform(Command {
                generation: Generation(g),
                idempotency_key: IdempotencyKey(format!("{}/{g}", h.id.0)),
                ..h.clone()
            })],
            ..CellCommit::empty()
        })
    }
    fn dispatch(&mut self) -> Expect {
        let Some(h) = self
            .core
            .outbox
            .first()
            .filter(|_| self.fresh_head())
            .cloned()
        else {
            return Expect::Dispatch(None);
        };
        if self.commits_perform_claims {
            self.claim();
        }
        self.dispatched_in_epoch
            .entry(h.id.clone())
            .or_default()
            .insert(h.generation.0);
        self.all_dispatched
            .entry(h.id.clone())
            .or_default()
            .insert(h.generation.0);
        self.head = Head::Claimed;
        let input = law_responder(&h);
        self.in_flight.push((h.clone(), input.clone(), self.steps));
        self.sent.push((h.clone(), input, self.steps));
        Expect::Dispatch(Some(h))
    }
    fn authorize_if_needed(&mut self, commit: &LawCommit) -> Option<ReissueAuth> {
        let h = self
            .core
            .outbox
            .first()
            .filter(|_| self.head == Head::Claimed)?;
        let target = commit.effects.iter().find_map(|e| match e {
            Effect::Perform(c) if c.id == h.id && c.generation > h.generation => {
                Some((h.id.clone(), h.generation, c.generation))
            }
            Effect::Perform(_) | Effect::Schedule(_) | Effect::CancelTimer(_) => None,
        })?;
        if self.commits_perform_claims {
            self.claim();
        }
        Some(target)
    }
    fn deliver(&mut self, d: &Delivery) -> Expect {
        let mut sent_at = self
            .sent
            .iter()
            .find(|(c, i, _)| *c == d.command && *i == d.input)
            .map(|(_, _, at)| *at);
        if d.route != Route::Duplicate
            && let Some(ix) = self
                .in_flight
                .iter()
                .position(|(c, i, _)| *c == d.command && *i == d.input)
        {
            sent_at = Some(self.in_flight.remove(ix).2);
        }
        let delayed = sent_at.is_some_and(|at| self.steps.saturating_sub(at) > 1);
        let current = self
            .core
            .outbox
            .first()
            .is_some_and(|h| h.id == d.command.id && h.generation == d.command.generation);
        if current && self.head != Head::Recorded {
            self.head = Head::Recorded;
            self.settled_generations
                .entry(d.command.id.clone())
                .or_default()
                .insert(d.command.generation.0);
            self.core.executions = self.core.executions.saturating_add(1);
            return Expect::Deliver {
                recorded: true,
                stale: false,
                delayed,
            };
        }
        let stale = self
            .core
            .generations
            .get(&d.command.id)
            .is_some_and(|k| *k > d.command.generation);
        if stale
            && self
                .all_dispatched
                .get(&d.command.id)
                .is_some_and(|gs| gs.contains(&d.command.generation.0))
            && self
                .settled_generations
                .entry(d.command.id.clone())
                .or_default()
                .insert(d.command.generation.0)
        {
            if self.prior_outcomes.is_some() && self.commits_perform_claims {
                self.claim();
            }
            if let Some(prior) = &mut self.prior_outcomes
                && self
                    .dispatched_in_epoch
                    .get(&d.command.id)
                    .is_some_and(|gs| gs.contains(&d.command.generation.0))
            {
                prior
                    .entry(d.command.id.clone())
                    .or_default()
                    .insert(d.command.generation.0);
            }
        }
        Expect::Deliver {
            recorded: false,
            stale,
            delayed,
        }
    }
    fn inject(&mut self, id: u8, payload: u8) -> Expect {
        let obs = law_observed(id, payload);
        let duplicate = self.core.seen.contains(&obs.id);
        let late = duplicate && !self.core.inbox.iter().any(|p| p.id == obs.id);
        if !duplicate {
            self.core.seen.insert(obs.id.clone());
            self.core.inbox.push(obs);
        }
        Expect::Inject { duplicate, late }
    }
    fn faulted(&mut self, target: &FaultTarget, plan: FaultPlan) -> (Expect, Firing) {
        match target {
            FaultTarget::Commit(c) => {
                if plan.transaction != 0 {
                    return (Expect::Commit(self.commit(c)), Firing::Never);
                }
                match self.clone().commit(c) {
                    Ok(_) => (Expect::Failed, Firing::Fires),
                    Err(r) => (Expect::Commit(Err(r)), Firing::Either),
                }
            }
            FaultTarget::Perform => match plan.transaction {
                0 if self.fresh_head() => (Expect::Failed, Firing::Fires),
                1 if self.fresh_head() => {
                    self.claim();
                    if let Some(h) = self.core.outbox.first() {
                        self.dispatched_in_epoch
                            .entry(h.id.clone())
                            .or_default()
                            .insert(h.generation.0);
                        self.all_dispatched
                            .entry(h.id.clone())
                            .or_default()
                            .insert(h.generation.0);
                    }
                    self.head = Head::Claimed;
                    (Expect::Failed, Firing::Fires)
                }
                _ => (self.perform(), Firing::Never),
            },
        }
    }
    fn prepare_perform_with(&self, n: u8, payload: u8) -> Option<LawCommit> {
        if self.fresh_head() {
            return None;
        }
        if let Some(r) = self.reissue_head() {
            return Some(r);
        }
        let g = self
            .core
            .generations
            .get(&CommandId(format!("c{n}")))
            .map_or(0, |k| k.0.saturating_add(1));
        Some(CellCommit {
            consumes: self.core.outbox.first().map(|h| Consumed::Result {
                command: h.id.clone(),
                generation: h.generation,
            }),
            effects: vec![Effect::Perform(law_command(n, g, payload))],
            ..CellCommit::empty()
        })
    }
    fn exchange(&self, n: u8, payload: u8) -> Option<Exchange> {
        let prepare = self.prepare_perform_with(n, payload);
        let mut after = self.clone();
        if let Some(c) = &prepare {
            after.commit(c).ok()?;
        }
        let first = after
            .core
            .outbox
            .first()
            .filter(|_| after.fresh_head())
            .cloned()?;
        after.dispatch();
        let reissue = after.reissue_head()?;
        after.commit(&reissue).ok()?;
        let second = after.core.outbox.first().cloned()?;
        Some(Exchange {
            prepare,
            reissue,
            first,
            second,
        })
    }
    fn reinjecting(&self, payload: u8) -> Reinjecting {
        let id = (0..=u8::MAX)
            .find(|n| {
                let id = law_observed(*n, 0).id;
                !self.core.seen.contains(&id) || self.core.inbox.iter().any(|o| o.id == id)
            })
            .unwrap_or_default();
        Reinjecting {
            id,
            payload,
            consume: CellCommit {
                consumes: Some(law_observed(id, 0).consumed()),
                ..CellCommit::empty()
            },
        }
    }
    fn snapshot(&self) -> Snapshot {
        let cat = self.core.catalog();
        let m = CommitModel::new(&cat);
        Snapshot {
            facts: law_fact_keys()
                .iter()
                .map(|k| Ok(self.core.load_with_concrete(k).0))
                .collect(),
            links: (0..LAW_DECLARED_LINKS)
                .map(|n| {
                    Ok(self
                        .core
                        .links
                        .get(&m.canonical_link(&law_link_key(n)))
                        .map_or_else(LinkState::default, |slot| slot.state.clone()))
                })
                .collect(),
            clock: Ok(self.core.next_timer()),
            observe: Ok(self.core.inbox.first().cloned()),
            outbox: self.core.outbox.clone(),
            unresolved_claim: Ok(self
                .core
                .outbox
                .first()
                .filter(|_| self.commits_perform_claims && self.head == Head::Claimed)
                .map(|c| (c.id.clone(), c.generation))),
            timers: self.core.timers.values().cloned().collect(),
            ledger: self.core.ledger.clone(),
            executions: self.core.executions,
            prior_outcomes: self
                .prior_outcomes
                .iter()
                .flatten()
                .map(|(id, gs)| (id.clone(), gs.iter().copied().collect()))
                .collect(),
        }
    }
    fn consume_candidates(&self) -> Vec<Option<Consumed>> {
        let mut c = vec![None, None, None];
        c.extend(self.core.timers.values().map(|d| Some(d.consumed())));
        c.extend(self.core.timers.values().map(|d| {
            Some(Consumed::Timer {
                id: d.timer.id.clone(),
                incarnation: LedgerSeq(d.incarnation.0.saturating_sub(1)),
            })
        }));
        if let Some(h) = self.core.outbox.first() {
            c.push(Some(Consumed::Result {
                command: h.id.clone(),
                generation: h.generation,
            }));
        }
        c.extend(self.core.inbox.iter().map(|o| Some(o.consumed())));
        c.extend([
            Some(Consumed::Timer {
                id: law_timer_id(LAW_UNIVERSE),
                incarnation: LedgerSeq(0),
            }),
            Some(Consumed::Result {
                command: CommandId("c-unknown".to_owned()),
                generation: Generation(0),
            }),
            Some(Consumed::Observation {
                id: ObservationId("o-unknown".to_owned()),
            }),
        ]);
        c
    }
    fn normalize_effects(
        &self,
        consumes: Option<&Consumed>,
        effects: Vec<Effect<LawCommand, LawInput>>,
    ) -> Vec<Effect<LawCommand, LawInput>> {
        let mut known = self.enqueued_payloads.clone();
        let blocked = self
            .core
            .outbox
            .first()
            .filter(|_| self.head != Head::Fresh)
            .map(|h| (&h.id, h.generation))
            .filter(|(id, g)| !matches!(consumes, Some(Consumed::Result { command, generation }) if command == *id && generation == g));
        effects
            .into_iter()
            .map(|e| match e {
                Effect::Perform(mut cmd) => {
                    if let Some((hid, hg)) = blocked
                        && &cmd.id == hid
                        && cmd.generation > hg
                    {
                        cmd.generation = hg;
                        cmd.idempotency_key = IdempotencyKey(format!("{}/{}", cmd.id.0, hg.0));
                    }
                    cmd.payload = *known
                        .entry((cmd.id.clone(), cmd.generation))
                        .or_insert(cmd.payload);
                    Effect::Perform(cmd)
                }
                other @ (Effect::Schedule(_) | Effect::CancelTimer(_)) => other,
            })
            .collect()
    }
    fn concrete_key(&self, n: u8) -> FactKey {
        let base = law_alias(n);
        match self.core.concrete.get(&base) {
            Some(ty) => FactKey::new(ty.as_str(), &base.key),
            None => law_key(n),
        }
    }
    fn existing_links(&self) -> Vec<LinkKey> {
        let catalog = self.core.catalog();
        let model = CommitModel::new(&catalog);
        self.core
            .links
            .iter()
            .filter(|(_, s)| s.state.exists())
            .map(|(k, _)| {
                let src = self
                    .core
                    .concrete
                    .get(&model.canonical(&k.source))
                    .cloned()
                    .unwrap_or_else(|| k.source.object_type.clone());
                let tgt = self
                    .core
                    .concrete
                    .get(&model.canonical(&k.target))
                    .cloned()
                    .unwrap_or_else(|| k.target.object_type.clone());
                LinkKey::new(
                    FactKey::new(src.as_str(), &k.source.key),
                    k.link.clone(),
                    FactKey::new(tgt.as_str(), &k.target.key),
                )
            })
            .collect()
    }
    fn draw_link_read(&self, tc: &TestCase, fresh: bool) -> LinkReadExpectation {
        let src = draw_int(tc, 0, LAW_LAST);
        let source = if draw_flag(tc, 0.25) {
            law_alias(src)
        } else {
            law_key(src)
        };
        let link = if draw_flag(tc, 0.5) {
            LAW_LINK
        } else {
            LAW_OWNER
        };
        let mut targets = self.core.expected_link_targets(&source, link);
        if !fresh {
            if let Some(first) = targets.first_mut() {
                first.version = FactVersion(first.version.0.saturating_add(1));
            } else {
                targets.push(LinkReadTarget {
                    key: LinkKey::new(source.clone(), link, law_key(draw_int(tc, 0, LAW_LAST))),
                    version: FactVersion(1),
                });
            }
        }
        LinkReadExpectation {
            source,
            link: link.to_owned(),
            targets,
        }
    }
    fn draw_predicate_read(&self, tc: &TestCase, fresh: bool) -> PredicateReadExpectation {
        let ty = if draw_flag(tc, 0.6) {
            LAW_THING
        } else {
            LAW_CHILD
        };
        let predicate = law_predicate(ty);
        let mut members: Vec<PredicateReadMember> = self
            .core
            .predicate_objects(&predicate, 16, u64::MAX)
            .unwrap_or_default()
            .iter()
            .map(PredicateObject::member)
            .collect();
        if !fresh {
            if let Some(first) = members.first_mut() {
                first.version = FactVersion(first.version.0.saturating_add(1));
            } else {
                members.push(PredicateReadMember {
                    key: if ty == LAW_CHILD {
                        law_key(2)
                    } else {
                        law_key(0)
                    },
                    version: FactVersion(1),
                });
            }
        }
        PredicateReadExpectation { predicate, members }
    }
    fn draw_effect(&self, tc: &TestCase) -> Effect<LawCommand, LawInput> {
        match draw_pick(tc, &[1, 1, 1]) {
            0 => {
                let n = draw_int(tc, 0, LAW_LAST);
                let current = self
                    .core
                    .generations
                    .get(&CommandId(format!("c{n}")))
                    .map(|g| g.0);
                let generation = match (current, draw_pick(tc, &[3, 2, 1])) {
                    (Some(g), 0) => g.saturating_add(1),
                    (Some(g), 1) => draw_int(tc, 0_u64, g),
                    (None, 0) => 0,
                    _ => draw_int(tc, 0_u64, current.map_or(2, |g| g.saturating_add(2))),
                };
                Effect::Perform(law_command(n, generation, draw_any(tc)))
            }
            1 => Effect::Schedule(Timer {
                id: law_timer_id(draw_int(tc, 0, LAW_LAST)),
                due: LogicalTime::from_millis(
                    self.core
                        .now
                        .as_millis()
                        .saturating_add(draw_int(tc, 0_u64, 19)),
                ),
                payload: LawInput::Timer(draw_any(tc)),
            }),
            _ => Effect::CancelTimer(law_timer_id(draw_int(tc, 0, LAW_LAST))),
        }
    }
    fn draw_expectation(&self, tc: &TestCase) -> (FactKey, FactVersion) {
        let n = draw_int(tc, 0, LAW_LAST);
        let current = self.version(&law_key(n));
        let expected = match draw_pick(tc, &[5, 2, 2, 1]) {
            0 => current,
            1 => FactVersion(current.0.saturating_sub(1)),
            2 => FactVersion(current.0.saturating_add(1)),
            _ => FactVersion(draw_int(tc, 0, 2)),
        };
        (
            if draw_flag(tc, 0.25) {
                law_alias(n)
            } else {
                law_key(n)
            },
            expected,
        )
    }
    fn generic_commit(&self, tc: &TestCase) -> LawCommit {
        let consumes = draw_select(tc, &self.consume_candidates());
        let reads = draw_many(tc, 0, 1, |tc| {
            let (key, expected) = self.draw_expectation(tc);
            FactExpectation { key, expected }
        });
        let writes = draw_many(tc, 0, 2, |tc| {
            let (key, expected) = self.draw_expectation(tc);
            let mutation = if draw_flag(tc, 0.8) {
                FactMutation::Put {
                    values: law_values(draw_any(tc)),
                }
            } else {
                FactMutation::Delete
            };
            FactWrite {
                key,
                expected,
                mutation,
            }
        });
        let events = draw_many(tc, 0, 2, draw_any::<u8>);
        let effects = self.normalize_effects(
            consumes.as_ref(),
            draw_many(tc, 0, 2, |tc| self.draw_effect(tc)),
        );
        let links = draw_many(tc, 0, 2, |tc| {
            let n = match draw_pick(tc, &[3, 4, 1]) {
                0 => draw_int(tc, 0, LAW_PAIRS.saturating_sub(1)),
                1 => draw_int(tc, LAW_PAIRS, LAW_DECLARED_LINKS.saturating_sub(1)),
                _ => draw_int(tc, LAW_DECLARED_LINKS, LAW_LINKS.saturating_sub(1)),
            };
            let key = law_link_key(n);
            let current = self.link_version(&key);
            let expected = match draw_pick(tc, &[7, 1, 1, 1]) {
                0 => current,
                1 => FactVersion(current.0.saturating_sub(1)),
                2 => FactVersion(current.0.saturating_add(1)),
                _ => FactVersion(draw_int(tc, 0, 2)),
            };
            let mutation = if draw_flag(tc, 0.7) {
                LinkMutation::Add {
                    values: JsonObject::new(),
                }
            } else {
                LinkMutation::Remove
            };
            LinkWrite {
                key,
                expected,
                mutation,
            }
        });
        let clean_pins = (writes.is_empty() && links.is_empty())
            || self.unknown.as_ref().is_none_or(BTreeMap::is_empty);
        let link_reads = if clean_pins && draw_flag(tc, 0.15) {
            vec![self.draw_link_read(tc, draw_flag(tc, 0.5))]
        } else {
            Vec::new()
        };
        let predicate_reads = if clean_pins && draw_flag(tc, 0.15) {
            vec![self.draw_predicate_read(tc, draw_flag(tc, 0.5))]
        } else {
            Vec::new()
        };
        CellCommit {
            consumes,
            reads,
            writes,
            events,
            effects,
            links,
            link_reads,
            predicate_reads,
        }
    }
    fn admissible_commit(&self, tc: &TestCase, allow_stale_pin: bool) -> LawCommit {
        let view = self.view();
        let mut cands = vec![None];
        for cand in self
            .consume_candidates()
            .into_iter()
            .flatten()
            .filter(|c| view.pending(c) == Ok(true))
        {
            if matches!(cand, Consumed::Result { .. }) {
                cands.push(Some(cand.clone()));
            }
            cands.push(Some(cand));
        }
        let consumes = draw_select(tc, &cands);
        let value: u8 = draw_any(tc);
        let events = draw_many(tc, 0, 2, draw_any::<u8>);
        let effects = self.normalize_effects(
            consumes.as_ref(),
            draw_many(tc, 0, 2, |tc| self.draw_effect(tc)),
        );
        let existing_links = self.existing_links();
        let shape = draw_pick(
            tc,
            &[3, 3, if existing_links.is_empty() { 0 } else { 2 }, 2],
        );
        let (reads, writes, links) = match shape {
            0 | 1 => {
                let (src, first, step) = (
                    draw_int(tc, 0, LAW_LAST),
                    draw_int(tc, 0, LAW_LAST),
                    draw_int(tc, 1, LAW_LAST),
                );
                let mut targets = vec![first];
                if (shape == 0 || allow_stale_pin) && draw_flag(tc, 0.5) {
                    targets.push(first.wrapping_add(step) % LAW_UNIVERSE);
                }
                let mut objects = targets.clone();
                objects.push(src);
                objects.sort_unstable();
                objects.dedup();
                let writes = objects
                    .into_iter()
                    .map(|n| {
                        let key = self.concrete_key(n);
                        FactWrite {
                            expected: self.version(&key),
                            key,
                            mutation: FactMutation::Put {
                                values: law_values(value),
                            },
                        }
                    })
                    .collect();
                let base = if shape == 0 { 0_u8 } else { LAW_PAIRS };
                let links = targets
                    .into_iter()
                    .map(|t| {
                        let key = law_link_key(
                            base.wrapping_add(t.wrapping_mul(LAW_UNIVERSE))
                                .wrapping_add(src),
                        );
                        LinkWrite {
                            expected: self.link_version(&key),
                            key,
                            mutation: LinkMutation::Add {
                                values: JsonObject::new(),
                            },
                        }
                    })
                    .collect();
                (Vec::new(), writes, links)
            }
            2 => {
                let key = draw_select(tc, &existing_links);
                let links = vec![LinkWrite {
                    expected: self.link_version(&key),
                    key,
                    mutation: LinkMutation::Remove,
                }];
                (Vec::new(), Vec::new(), links)
            }
            _ => {
                let n = draw_int(tc, 0, LAW_LAST);
                let key = self.concrete_key(n);
                let canonical = {
                    let cat = self.core.catalog();
                    CommitModel::new(&cat).canonical(&key)
                };
                if self.core.concrete.contains_key(&canonical) && draw_flag(tc, 0.45) {
                    let links: Vec<LinkWrite> = existing_links
                        .into_iter()
                        .filter(|lk| {
                            let cat = self.core.catalog();
                            let m = CommitModel::new(&cat);
                            m.canonical(&lk.source) == canonical
                                || m.canonical(&lk.target) == canonical
                        })
                        .map(|lk| LinkWrite {
                            expected: self.link_version(&lk),
                            key: lk,
                            mutation: LinkMutation::Remove,
                        })
                        .collect();
                    let writes = vec![FactWrite {
                        expected: self.version(&key),
                        key,
                        mutation: FactMutation::Delete,
                    }];
                    (Vec::new(), writes, links)
                } else {
                    let other = n.wrapping_add(1) % LAW_UNIVERSE;
                    let other_key = if draw_flag(tc, 0.35) {
                        law_alias(other)
                    } else {
                        self.concrete_key(other)
                    };
                    let reads = vec![FactExpectation {
                        expected: self.version(&other_key),
                        key: other_key,
                    }];
                    let writes = vec![FactWrite {
                        expected: self.version(&key),
                        key,
                        mutation: FactMutation::Put {
                            values: law_values(value),
                        },
                    }];
                    (reads, writes, Vec::new())
                }
            }
        };
        let (link_reads, predicate_reads) = if self.unknown.as_ref().is_none_or(BTreeMap::is_empty)
        {
            match draw_pick(tc, &[4, 2, 2]) {
                1 => (
                    vec![self.draw_link_read(tc, !allow_stale_pin || draw_flag(tc, 0.6))],
                    Vec::new(),
                ),
                2 => (
                    Vec::new(),
                    vec![self.draw_predicate_read(tc, !allow_stale_pin || draw_flag(tc, 0.6))],
                ),
                _ => (Vec::new(), Vec::new()),
            }
        } else {
            (Vec::new(), Vec::new())
        };
        CellCommit {
            consumes,
            reads,
            writes,
            events,
            effects,
            links,
            link_reads,
            predicate_reads,
        }
    }
    fn draw_fault(&self, kind: FaultKind, tc: &TestCase) -> CellOp {
        let stmt = if draw_pick(tc, &[3, 1]) == 0 {
            draw_int(tc, 0_u8, 15)
        } else {
            draw_any(tc)
        };
        let choices: &[u32] = if self.head == Head::Claimed {
            &[1, 1, 1, 1]
        } else {
            &[1, 1]
        };
        match draw_pick(tc, choices) {
            0 => CellOp::Faulted(Box::new(Faulted {
                plan: FaultPlan {
                    kind,
                    transaction: u8::from(draw_pick(tc, &[4, 1]) != 0),
                    at_statement: stmt,
                },
                prepare: None,
                target: FaultTarget::Commit(Box::new(if draw_pick(tc, &[2, 1]) == 0 {
                    self.admissible_commit(tc, false)
                } else {
                    self.generic_commit(tc)
                })),
            })),
            1 => CellOp::Faulted(Box::new(Faulted {
                plan: FaultPlan {
                    kind,
                    transaction: draw_int(tc, 0_u8, 1),
                    at_statement: stmt,
                },
                prepare: if self.fresh_head() || self.reissue_head().is_some() {
                    self.prepare_perform_with(0, 0)
                } else {
                    self.prepare_perform_with(draw_int(tc, 0, LAW_LAST), draw_any(tc))
                },
                target: FaultTarget::Perform,
            })),
            _ => CellOp::Perform,
        }
    }
    fn draw_network(&self, tc: &TestCase) -> CellOp {
        let mut choices: Vec<(u32, u8)> = Vec::with_capacity(10);
        choices.push((if self.in_flight.is_empty() { 3 } else { 2 }, 0));
        choices.push((3, 1));
        if !self.in_flight.is_empty() {
            choices.push((3, 2));
            choices.push((2, 5));
        }
        if self.in_flight.len() >= 2 {
            choices.push((4, 3));
        }
        if !self.sent.is_empty() {
            choices.push((3, 4));
        }
        if self.reissue_head().is_some() {
            choices.push((2, 6));
        }
        choices.push((2, 7));
        choices.push((2, 8));
        if self.head == Head::Recorded && !self.core.outbox.is_empty() {
            choices.push((3, 9));
        }
        let weights: Vec<u32> = choices.iter().map(|(w, _)| *w).collect();
        let picked = choices
            .get(draw_pick(tc, &weights))
            .map_or(0, |(_, tag)| *tag);
        match picked {
            p @ (0 | 1) => {
                let prepare = if self.fresh_head() || self.reissue_head().is_some() {
                    self.prepare_perform_with(0, 0)
                } else {
                    self.prepare_perform_with(draw_int(tc, 0, LAW_LAST), draw_any(tc))
                };
                let reissue = (p == 1)
                    .then(|| {
                        let mut a = self.clone();
                        if let Some(c) = &prepare {
                            drop(a.commit(c));
                        }
                        a.dispatch();
                        a.reissue_head()
                    })
                    .flatten();
                CellOp::Dispatch(Box::new(Dispatching { prepare, reissue }))
            }
            2 => match self.in_flight.first().cloned() {
                Some((command, input, _)) => CellOp::Deliver(Box::new(Delivery {
                    command,
                    input,
                    route: Route::InOrder,
                })),
                None => CellOp::Commit(self.admissible_commit(tc, true)),
            },
            3 => match self.in_flight.get(1..).filter(|s| !s.is_empty()) {
                Some(later) => {
                    let (command, input, _) = draw_select(tc, later);
                    CellOp::Deliver(Box::new(Delivery {
                        command,
                        input,
                        route: Route::OutOfOrder,
                    }))
                }
                None => CellOp::Commit(self.admissible_commit(tc, true)),
            },
            4 if !self.sent.is_empty() => {
                let (command, input, _) = draw_select(tc, &self.sent);
                CellOp::Deliver(Box::new(Delivery {
                    command,
                    input,
                    route: Route::Duplicate,
                }))
            }
            5 if !self.in_flight.is_empty() => CellOp::Lose(draw_int(
                tc,
                0,
                u8::try_from(self.in_flight.len())
                    .unwrap_or(u8::MAX)
                    .saturating_sub(1),
            )),
            6 => match self.reissue_head() {
                Some(r) => CellOp::Commit(r),
                None => CellOp::Commit(self.admissible_commit(tc, true)),
            },
            7 => CellOp::Reinject(Box::new(self.reinjecting(draw_any(tc)))),
            8 => self
                .exchange(draw_int(tc, 0, LAW_LAST), draw_any(tc))
                .map_or(CellOp::Perform, |ex| CellOp::Exchange(Box::new(ex))),
            9 => match self.core.outbox.first() {
                Some(h) if self.head == Head::Recorded => CellOp::Commit(CellCommit {
                    consumes: Some(Consumed::Result {
                        command: h.id.clone(),
                        generation: h.generation,
                    }),
                    ..CellCommit::empty()
                }),
                Some(_) | None => CellOp::Commit(self.admissible_commit(tc, true)),
            },
            _ => CellOp::Commit(self.admissible_commit(tc, true)),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CellReference {
    model: CellModel,
    expected: Option<Expect>,
    prepared: Option<Expect>,
    fault: Option<ArmedFault>,
    chain: Vec<Expect>,
    auth_prepare: Option<ReissueAuth>,
    auth_commit: Option<ReissueAuth>,
    auth_reissue: Option<ReissueAuth>,
}

pub struct CellHostMachine<H>(PhantomData<fn() -> H>);

impl<H: SimulatedCell> ReferenceMachine for CellHostMachine<H> {
    type State = CellReference;
    type Transition = CellOp;

    fn init_state(_tc: &TestCase) -> CellReference {
        Self::fresh_reference()
    }
    fn preconditions(state: &CellReference, op: &CellOp) -> bool {
        let commit = match op {
            CellOp::Commit(c) => c,
            CellOp::Faulted(f) => match &f.target {
                FaultTarget::Commit(c) => c.as_ref(),
                FaultTarget::Perform => return true,
            },
            CellOp::Perform
            | CellOp::Observe
            | CellOp::Clock
            | CellOp::Advance(_)
            | CellOp::Inject { .. }
            | CellOp::Dispatch(_)
            | CellOp::Deliver(_)
            | CellOp::Lose(_)
            | CellOp::Reinject(_)
            | CellOp::Exchange(_) => return true,
        };
        commit.effects.iter().all(|e| match e {
            Effect::Perform(c) => state
                .model
                .enqueued_payloads
                .get(&(c.id.clone(), c.generation))
                .is_none_or(|p| *p == c.payload),
            Effect::Schedule(_) | Effect::CancelTimer(_) => true,
        })
    }
    fn transitions(state: &CellReference, tc: &TestCase) -> CellOp {
        let fault_w = if H::FAULT_KINDS.is_empty() { 0 } else { 6 };
        let net_w = if H::NETWORK { 10 } else { 0 };
        match draw_pick(tc, &[5, 2, 2, 1, 2, 2, 2, fault_w, net_w]) {
            0 => CellOp::Commit(state.model.generic_commit(tc)),
            1 => CellOp::Commit(state.model.admissible_commit(tc, true)),
            2 => CellOp::Perform,
            3 => CellOp::Observe,
            4 => CellOp::Clock,
            5 => CellOp::Advance(draw_int(tc, 0_u64, 11)),
            6 => CellOp::Inject {
                id: draw_int(tc, 0, LAW_UNIVERSE),
                payload: draw_any(tc),
            },
            7 => state.model.draw_fault(draw_select(tc, H::FAULT_KINDS), tc),
            _ => state.model.draw_network(tc),
        }
    }
    fn apply(mut state: CellReference, op: &CellOp) -> CellReference {
        (state.expected, state.prepared, state.fault) = (None, None, None);
        (state.auth_prepare, state.auth_commit, state.auth_reissue) = (None, None, None);
        state.chain.clear();
        let m = &mut state.model;
        m.steps = m.steps.saturating_add(1);
        let expected = match op {
            CellOp::Commit(c) => {
                if m.clone().commit(c).is_ok() {
                    state.auth_commit = m.authorize_if_needed(c);
                }
                Expect::Commit(m.commit(c))
            }
            CellOp::Perform => m.perform(),
            CellOp::Observe => Expect::Observe(m.core.inbox.first().cloned()),
            CellOp::Clock => Expect::Clock(m.core.next_timer()),
            CellOp::Advance(ms) => {
                m.core.now = LogicalTime::from_millis(m.core.now.as_millis().saturating_add(*ms));
                Expect::Nothing
            }
            CellOp::Inject { id, payload } => m.inject(*id, *payload),
            CellOp::Dispatch(d) => {
                if let Some(c) = &d.prepare {
                    state.auth_prepare = m.authorize_if_needed(c);
                    state.chain.push(Expect::Commit(m.commit(c)));
                }
                state.chain.push(m.dispatch());
                if let Some(c) = &d.reissue {
                    state.auth_reissue = m.authorize_if_needed(c);
                    state.chain.push(Expect::Commit(m.commit(c)));
                    state.chain.push(m.dispatch());
                }
                Expect::Nothing
            }
            CellOp::Reinject(r) => {
                state.chain = vec![
                    m.inject(r.id, r.payload),
                    m.inject(r.id, r.payload),
                    Expect::Commit(m.commit(&r.consume)),
                    m.inject(r.id, r.payload),
                ];
                Expect::Nothing
            }
            CellOp::Exchange(ex) => {
                if let Some(c) = &ex.prepare {
                    state.auth_prepare = m.authorize_if_needed(c);
                    state.chain.push(Expect::Commit(m.commit(c)));
                }
                state.chain.push(m.dispatch());
                state.auth_reissue = m.authorize_if_needed(&ex.reissue);
                state.chain.push(Expect::Commit(m.commit(&ex.reissue)));
                m.steps = m.steps.saturating_add(1);
                state.chain.push(m.dispatch());
                for step in ex.tail() {
                    m.steps = m.steps.saturating_add(1);
                    let exp = if let Some(deliv) = step {
                        m.deliver(&deliv)
                    } else {
                        if let Some(ix) = m.in_flight.iter().position(|(c, _, _)| *c == ex.first) {
                            m.in_flight.remove(ix);
                        }
                        Expect::Nothing
                    };
                    state.chain.push(exp);
                }
                Expect::Nothing
            }
            CellOp::Deliver(d) => m.deliver(d),
            CellOp::Lose(ix) => {
                if usize::from(*ix) < m.in_flight.len() {
                    m.in_flight.remove(usize::from(*ix));
                }
                Expect::Nothing
            }
            CellOp::Faulted(f) => {
                state.prepared = f.prepare.as_ref().map(|c| {
                    state.auth_prepare = m.authorize_if_needed(c);
                    Expect::Commit(m.commit(c))
                });
                let (exp, firing) = m.faulted(&f.target, f.plan);
                state.fault = Some((f.plan, firing));
                exp
            }
        };
        state.expected = Some(expected);
        state
    }
}

macro_rules! rehost {
    ($error:expr; $($variant:ident $({ $($field:ident),* })?),* $(,)?) => {
        match $error {
            $(CommitError::$variant $({ $($field),* })? => CommitError::$variant $({ $($field),* })?,)*
            CommitError::Host(error) => return Err(error),
        }
    };
}

fn without_host<X>(error: CommitError<X>) -> Result<CommitError<Infallible>, X> {
    Ok(rehost!(error;
        ClassifiedLinkMutation, IdentityReuse, AtomicBoundary { key }, AtomicDeliveryBoundary { consumed }, ImmutableObject { key },
        IdentityCollision { owner, key, conflicts },
        OwnedRowsProtected { key }, DuplicateKey { key }, NotPending { consumed }, ReceiptNotAccepted { consumed },
        Conflict { key, expected, current }, DuplicateLink { key }, IdentifierTooLong { field, actual_bytes, max_bytes },
        LinkConflict { key, expected, current }, LinkReadConflict { source_key, link },
        UnsupportedLinkRead { source_key, link }, DuplicateLinkRead { source_key, link },
        LinkReadTooLarge { source_key, link, actual, max }, InvalidLinkRead { source_key, link },
        PredicateReadConflict { object_type }, UnsupportedPredicateRead { object_type },
        InvalidPredicateRead { object_type, reason }, DanglingLink { key, missing },
        LinkTarget { key }, LinkCardinality { key, endpoint }, LinkRequired { parent, link },
        TypeMismatch { key, concrete }, EffectiveValues { key, reason },
        TraversalLimitExceeded { key, reason }, AccountingPosting { key, reason },
        InvariantViolation { key, owner, version, id, message, outcome },
        InvariantBudgetExceeded { key, limit }, InvariantModel { key, interface },
        ObservationAuthorization, EventLimitExceeded { limit, actual }, Overflow,
    ))
}

fn fault_fired<H: SimulatedCell>(host: &mut H, (plan, firing): ArmedFault) -> bool {
    let fired = host.sim_disarm_fault();
    match firing {
        Firing::Fires => assert!(fired, "law violated: armed fault did not fire: {plan:?}"),
        Firing::Never => assert!(!fired, "law violated: unexpected fault fired: {plan:?}"),
        Firing::Either => {}
    }
    hit_prefixed(
        "cell",
        if fired {
            match plan.kind {
                FaultKind::Crash => "fault.crash",
                FaultKind::IoError => "fault.io_error",
                FaultKind::CommitFails => "fault.commit_failed",
            }
        } else {
            "fault.unfired"
        },
    );
    fired
}

fn apply_commit<H: SimulatedCell>(
    host: &mut H,
    commit: &LawCommit,
    expected: &Expect,
    fault: Option<ArmedFault>,
) {
    let before = snapshot(host);
    if let Some((plan, _)) = fault {
        host.sim_arm_fault(plan);
    }
    let actual = match host.commit(commit.clone()) {
        Ok(r) => Ok(Ok(r)),
        Err(e) => without_host(e).map(Err).map_err(|e| e.to_string()),
    };
    if fault.is_some_and(|f| fault_fired(host, f)) {
        hit_prefixed("cell", "fault.commit");
        assert!(
            actual.is_err(),
            "law violated: a faulted commit did not fail with a host error\ncommit: {commit:?}\noutcome: {actual:?}"
        );
        return;
    }
    assert_eq!(
        actual.clone().map(Expect::Commit),
        Ok(expected.clone()),
        "law violated: commit outcome differs from check-then-apply\ncommit: {commit:?}"
    );
    match actual {
        Ok(Ok(receipt)) => {
            hit_prefixed(
                "cell",
                match commit.consumes.as_ref() {
                    None => "commit.accepted",
                    Some(Consumed::Timer { .. }) => "commit.accepted.consumed_timer",
                    Some(Consumed::Result { .. }) => "commit.accepted.consumed_result",
                    Some(Consumed::Observation { .. }) => "commit.accepted.consumed_observation",
                },
            );
            if !receipt.linked.is_empty() {
                hit_prefixed("cell", "commit.accepted.linked");
            }
            if !commit.link_reads.is_empty() {
                hit_prefixed("cell", "commit.accepted.link_read");
            }
            if !commit.predicate_reads.is_empty() {
                hit_prefixed("cell", "commit.accepted.predicate_read");
            }
            assert_eq!(host.publish(&receipt).map_err(|e| e.to_string()), Ok(()));
        }
        Ok(Err(refusal)) => {
            hit_prefixed("cell", refusal.code());
            assert_eq!(
                snapshot(host),
                before,
                "law violated: a refused commit changed the cell\ncommit: {commit:?}"
            );
        }
        Err(_) => {}
    }
}

fn apply_perform<H: SimulatedCell>(host: &mut H, expected: Expect, fault: Option<ArmedFault>) {
    let execs = host.sim_executions();
    if let Some((plan, _)) = fault {
        host.sim_arm_fault(plan);
    }
    let delivered = host.perform().map_err(|e| e.to_string());
    let fired = fault.is_some_and(|f| fault_fired(host, f));
    let executed = host.sim_executions() != execs;
    if expected == Expect::Failed {
        hit_prefixed(
            "cell",
            match fault {
                Some((plan, _)) if fired && plan.transaction == 0 => "fault.perform.claim",
                Some(_) if fired => "fault.perform.result",
                Some(_) | None => "perform.outcome_unknown",
            },
        );
        assert!(
            delivered.is_err() && !executed,
            "law violated: a perform whose claim or result is lost delivered or executed\noutcome: {delivered:?}, executed: {executed}"
        );
        return;
    }
    hit_prefixed(
        "cell",
        match (&delivered, executed) {
            (Ok(None), _) => "perform.empty",
            (_, true) => "perform.executed",
            (_, false) => "perform.redelivered",
        },
    );
    assert_eq!(
        delivered.map(|delivered| Expect::Perform {
            delivered,
            executed
        }),
        Ok(expected),
        "law violated: perform is not exactly-once per generation"
    );
}

fn apply_inject<H: SimulatedCell>(host: &mut H, id: u8, payload: u8, expected: &Expect) {
    host.sim_inject(law_observed(id, payload));
    if let Expect::Inject {
        duplicate: true,
        late,
    } = *expected
    {
        hit_prefixed(
            "cell",
            if late {
                "observe.late_ignored"
            } else {
                "observe.duplicate_ignored"
            },
        );
    }
}

fn authorize_reissue<H: SimulatedCell>(host: &mut H, target: Option<&ReissueAuth>) {
    if let Some((cmd, from, next)) = target {
        assert_eq!(
            host.sim_authorize_reissue(cmd, *from, *next),
            Ok(()),
            "durable reissue authorization failed"
        );
    }
}

fn dispatch_once<H: SimulatedCell>(host: &mut H, expected: Expect) {
    let d = host.sim_dispatch();
    hit_prefixed(
        "cell",
        if matches!(d, Ok(Some(_))) {
            "network.dispatched"
        } else {
            "network.dispatch_idle"
        },
    );
    assert_eq!(
        d.map(Expect::Dispatch),
        Ok(expected),
        "law violated: dispatch mismatch"
    );
}

fn apply_network<H: SimulatedCell>(host: &mut H, op: &CellOp, expected: &Expect) {
    match op {
        CellOp::Deliver(d) => {
            let rec = host.sim_deliver(&d.command, &d.input);
            if let Expect::Deliver { stale, delayed, .. } = *expected {
                hit_prefixed(
                    "cell",
                    match (&rec, stale) {
                        (Ok(true), _) => "network.delivered",
                        (_, true) => "result.stale_refused",
                        (_, false) => "network.duplicate_ignored",
                    },
                );
                if delayed {
                    hit_prefixed("cell", "network.delayed");
                }
            }
            match d.route {
                Route::InOrder => {}
                Route::OutOfOrder => hit_prefixed("cell", "network.out_of_order"),
                Route::Duplicate => hit_prefixed("cell", "network.duplicate"),
            }
            assert_eq!(
                rec,
                Ok(matches!(expected, Expect::Deliver { recorded: true, .. })),
                "law violated: a result is recorded only as the current head's first result at its generation\ndelivery: {d:?}"
            );
        }
        CellOp::Lose(_) => hit_prefixed("cell", "network.dropped"),
        CellOp::Commit(_)
        | CellOp::Perform
        | CellOp::Observe
        | CellOp::Clock
        | CellOp::Advance(_)
        | CellOp::Inject { .. }
        | CellOp::Faulted(_)
        | CellOp::Dispatch(_)
        | CellOp::Reinject(_)
        | CellOp::Exchange(_) => {}
    }
}

impl<H: SimulatedCell> MachineTest for CellHostMachine<H> {
    type SystemUnderTest = H;
    type Reference = Self;

    fn init_test(_: &CellReference) -> H {
        H::sim_new()
    }
    fn apply(mut host: H, reference: &CellReference, op: CellOp) -> H {
        let expected = reference.expected.clone().unwrap_or(Expect::Nothing);
        match op {
            CellOp::Commit(c) => {
                authorize_reissue(&mut host, reference.auth_commit.as_ref());
                apply_commit(&mut host, &c, &expected, None);
            }
            CellOp::Perform => apply_perform(&mut host, expected, None),
            CellOp::Observe => {
                let obs = host.observe().map_err(|e| e.to_string());
                if matches!(obs, Ok(Some(_))) {
                    hit_prefixed("cell", "observe.delivered");
                }
                assert_eq!(obs.map(Expect::Observe), Ok(expected));
            }
            CellOp::Clock => {
                let due = host.clock().map_err(|e| e.to_string());
                if matches!(due, Ok(Some(_))) {
                    hit_prefixed("cell", "clock.due");
                }
                assert_eq!(due.map(Expect::Clock), Ok(expected));
            }
            CellOp::Advance(_) => host.sim_advance_to(reference.model.core.now),
            CellOp::Inject { id, payload } => apply_inject(&mut host, id, payload, &expected),
            CellOp::Reinject(r) => {
                let mut it = reference.chain.iter().cloned();
                let mut next = || it.next().unwrap_or(Expect::Nothing);
                apply_inject(&mut host, r.id, r.payload, &next());
                apply_inject(&mut host, r.id, r.payload, &next());
                apply_commit(&mut host, &r.consume, &next(), None);
                apply_inject(&mut host, r.id, r.payload, &next());
            }
            CellOp::Exchange(ex) => {
                let mut it = reference.chain.iter().cloned();
                let mut next = || it.next().unwrap_or(Expect::Nothing);
                if let Some(c) = &ex.prepare {
                    authorize_reissue(&mut host, reference.auth_prepare.as_ref());
                    apply_commit(&mut host, c, &next(), None);
                }
                dispatch_once(&mut host, next());
                authorize_reissue(&mut host, reference.auth_reissue.as_ref());
                apply_commit(&mut host, &ex.reissue, &next(), None);
                dispatch_once(&mut host, next());
                for step in ex.tail() {
                    let net_op = step.map_or(CellOp::Lose(0), |d| CellOp::Deliver(Box::new(d)));
                    apply_network(&mut host, &net_op, &next());
                }
            }
            CellOp::Dispatch(d) => {
                let mut it = reference.chain.iter().cloned();
                let mut next = || it.next().unwrap_or(Expect::Nothing);
                if let Some(c) = &d.prepare {
                    authorize_reissue(&mut host, reference.auth_prepare.as_ref());
                    apply_commit(&mut host, c, &next(), None);
                }
                dispatch_once(&mut host, next());
                if let Some(c) = &d.reissue {
                    authorize_reissue(&mut host, reference.auth_reissue.as_ref());
                    apply_commit(&mut host, c, &next(), None);
                    dispatch_once(&mut host, next());
                }
            }
            CellOp::Deliver(_) | CellOp::Lose(_) => apply_network(&mut host, &op, &expected),
            CellOp::Faulted(f) => {
                if let Some(c) = f.prepare {
                    authorize_reissue(&mut host, reference.auth_prepare.as_ref());
                    apply_commit(
                        &mut host,
                        &c,
                        &reference.prepared.clone().unwrap_or(Expect::Nothing),
                        None,
                    );
                }
                match f.target {
                    FaultTarget::Commit(c) => {
                        apply_commit(&mut host, &c, &expected, reference.fault);
                    }
                    FaultTarget::Perform => apply_perform(&mut host, expected, reference.fault),
                }
            }
        }
        host
    }

    fn check_invariants(host: &mut H, reference: &CellReference) {
        let actual = snapshot(host);
        let expected = reference.model.snapshot();
        assert_eq!(
            actual.unresolved_claim, expected.unresolved_claim,
            "host state does not refine the cell model: unresolved claim"
        );
        assert_eq!(
            actual, expected,
            "host state does not refine the cell model"
        );
        check_snapshot_laws(&actual, reference.model.core.now);
        check_independent_reads(host, &reference.model, &actual);
    }
}

fn law_predicate(object_type: &str) -> PredicateQuery {
    PredicateQuery {
        object_type: ObjectTypeName(object_type.to_owned()),
        filter: BTreeMap::new(),
        window: None,
    }
}

fn check_snapshot_laws(snap: &Snapshot, now: LogicalTime) {
    for (ix, entry) in snap.ledger.iter().enumerate() {
        let expected_seq = u64::try_from(ix).unwrap_or(u64::MAX).saturating_add(1);
        assert_eq!(
            entry.seq.0, expected_seq,
            "independent law violated: non-contiguous ledger sequence"
        );
    }
    let max_seq = u64::try_from(snap.ledger.len()).unwrap_or(u64::MAX);
    for fact in &snap.facts {
        assert!(
            fact.as_ref().is_ok_and(|state| state.version.0 <= max_seq),
            "fact read failed or version exceeded ledger length {max_seq}: {fact:?}"
        );
    }
    for link in &snap.links {
        assert!(
            link.as_ref().is_ok_and(|state| state.version.0 <= max_seq),
            "link read failed or version exceeded ledger length {max_seq}: {link:?}"
        );
    }
    if let (Some(Ok(child)), Some(Ok(alias))) = (snap.facts.get(2), snap.facts.get(3)) {
        assert_eq!(
            child.version, alias.version,
            "independent law violated: subtype and supertype alias disagree on version"
        );
        if child.exists() {
            assert_eq!(
                child.values, alias.values,
                "independent law violated: subtype and supertype alias disagree on values"
            );
        }
    }
    let mut outbox_ids = BTreeSet::new();
    for cmd in &snap.outbox {
        assert!(
            outbox_ids.insert(&cmd.id),
            "independent law violated: duplicate command id in outbox: {:?}",
            cmd.id
        );
    }
    let mut timer_ids = BTreeSet::new();
    for due in &snap.timers {
        assert!(
            timer_ids.insert(&due.timer.id),
            "independent law violated: duplicate timer id: {:?}",
            due.timer.id
        );
    }
    let expected_due = snap
        .timers
        .iter()
        .filter(|d| d.timer.due <= now)
        .min_by(|a, b| (a.timer.due, &a.timer.id).cmp(&(b.timer.due, &b.timer.id)))
        .cloned();
    assert_eq!(
        snap.clock,
        Ok(expected_due),
        "independent law violated: clock disagrees with pending timers at {now:?}"
    );
    let fact_live = |n: u8| -> bool {
        let ix = if n == 2 { 3 } else { usize::from(n) };
        snap.facts
            .get(ix)
            .is_some_and(|r| r.as_ref().is_ok_and(FactState::exists))
    };
    let mut owner_sources = BTreeSet::new();
    for n in 0..LAW_DECLARED_LINKS {
        if let Some(Ok(state)) = snap.links.get(usize::from(n))
            && state.exists()
        {
            let m = n % LAW_PAIRS;
            let src = m % LAW_UNIVERSE;
            let tgt = m / LAW_UNIVERSE;
            assert!(
                fact_live(src) && fact_live(tgt),
                "independent law violated: dangling live link index {n}"
            );
            if n >= LAW_PAIRS {
                assert!(
                    owner_sources.insert(src),
                    "independent law violated: owner cardinality exceeded for source k{src}"
                );
            }
        }
    }
}

fn check_independent_reads<H: SimulatedCell>(host: &H, model: &CellModel, snap: &Snapshot) {
    let keys = law_fact_keys();
    assert_eq!(keys.len(), snap.facts.len());
    for (key, loaded) in keys.iter().zip(&snap.facts) {
        let (state, concrete_type) = model.core.load_with_concrete(key);
        assert_eq!(loaded.as_ref(), Ok(&state), "load disagrees for {key:?}");
        assert_eq!(
            host.load_bounded(key, u64::MAX).map_err(|e| e.to_string()),
            Ok(Some(BoundedFact {
                state,
                concrete_type
            })),
            "bounded read disagrees for {key:?}"
        );
    }
    for source in (0..LAW_UNIVERSE).map(law_key) {
        for link in [LAW_LINK, LAW_OWNER] {
            let targets = model.core.expected_link_targets(&source, link);
            assert!(link != LAW_OWNER || targets.len() <= 1);
            assert_eq!(
                host.read_link_targets(&source, link, 16, 4096)
                    .map_err(|e| e.to_string()),
                Ok(Some(targets)),
                "link targets disagree for {source:?}.{link}"
            );
        }
    }
    for ty in [LAW_THING, LAW_CHILD] {
        let query = law_predicate(ty);
        let expected = model.core.predicate_objects(&query, 17, u64::MAX);
        assert!(expected.is_some());
        assert_eq!(
            host.read_predicate(&query, 16, u64::MAX)
                .map_err(|e| e.to_string()),
            Ok(expected),
            "predicate read disagrees for {ty}"
        );
    }
}

fn snapshot<H: SimulatedCell>(host: &mut H) -> Snapshot {
    Snapshot {
        facts: law_fact_keys()
            .iter()
            .map(|k| host.load(k).map_err(|e| e.to_string()))
            .collect(),
        links: (0..LAW_DECLARED_LINKS)
            .map(|n| host.load_link(&law_link_key(n)).map_err(|e| e.to_string()))
            .collect(),
        clock: host.clock().map_err(|e| e.to_string()),
        observe: host.observe().map_err(|e| e.to_string()),
        outbox: host.sim_outbox(),
        unresolved_claim: host.sim_unresolved_claim(),
        timers: host.sim_timers(),
        ledger: host.sim_ledger(),
        executions: host.sim_executions(),
        prior_outcomes: if H::TRACKS_LATE_OUTCOMES {
            host.sim_prior_outcomes()
        } else {
            Vec::new()
        },
    }
}

impl<H: SimulatedCell> CellHostMachine<H> {
    fn fresh_reference() -> CellReference {
        CellReference {
            model: CellModel {
                commits_perform_claims: H::COMMITS_PERFORM_CLAIMS,
                prior_outcomes: H::TRACKS_LATE_OUTCOMES.then(BTreeMap::new),
                unknown: H::CHECKS_LINK_LINEAGE.then(BTreeMap::new),
                ..CellModel::default()
            },
            ..CellReference::default()
        }
    }
}

pub const CELL_READ_PIN_LABELS: &[&str] = &[
    "cell:commit.accepted.link_read",
    "cell:commit.accepted.predicate_read",
    "cell:commit.link_read_conflict",
    "cell:commit.predicate_read_conflict",
];
pub const CELL_HOST_LABELS: &[&str] = &[
    "cell:commit.accepted",
    "cell:commit.accepted.consumed_timer",
    "cell:commit.accepted.consumed_result",
    "cell:commit.accepted.consumed_observation",
    "cell:commit.conflict",
    "cell:commit.not_pending",
    "cell:commit.duplicate_key",
    "cell:commit.accepted.linked",
    "cell:commit.link_conflict",
    "cell:commit.dangling_link",
    "cell:commit.duplicate_link",
    "cell:commit.link_target",
    "cell:commit.link_cardinality",
    "cell:commit.type_mismatch",
    "cell:perform.executed",
    "cell:perform.redelivered",
    "cell:perform.empty",
    "cell:observe.delivered",
    "cell:clock.due",
];
pub const CELL_FAULT_LABELS: &[&str] = &[
    "cell:fault.commit",
    "cell:fault.perform.claim",
    "cell:fault.perform.result",
    "cell:fault.unfired",
    "cell:perform.outcome_unknown",
];
pub const CELL_NETWORK_LABELS: &[&str] = &[
    "cell:network.dispatched",
    "cell:network.delivered",
    "cell:network.out_of_order",
    "cell:network.delayed",
    "cell:network.duplicate",
    "cell:network.dropped",
    "cell:network.duplicate_ignored",
    "cell:result.stale_refused",
    "cell:observe.duplicate_ignored",
    "cell:observe.late_ignored",
];

pub fn run_cell_host<H: SimulatedCell>(settings: &Settings) -> Result<Coverage, Failure<CellOp>> {
    const {
        assert!(
            H::FAULT_KINDS.is_empty() || H::COMMITS_PERFORM_CLAIMS,
            "a host that injects faults must commit perform claims"
        );
        assert!(
            !H::NETWORK || H::COMMITS_PERFORM_CLAIMS,
            "a host behind a network must commit perform claims"
        );
    }
    reset_coverage();
    let result = run_machine::<CellHostMachine<H>>(settings);
    match result {
        Ok(stats) => Ok(take_coverage().with_stats(stats)),
        Err(failure) => {
            take_coverage();
            Err(failure)
        }
    }
}

pub fn run_cell_host_sequence<H: SimulatedCell>(transitions: Vec<CellOp>) -> Result<(), String> {
    let initial = CellHostMachine::<H>::fresh_reference();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        replay_machine::<CellHostMachine<H>>(initial, transitions);
    }))
    .map_err(|panic| panic_message(panic.as_ref()))
}

#[must_use = "assert the coverage with `Coverage::assert_covered`"]
#[track_caller]
#[expect(clippy::panic, reason = "test-support entry point")]
pub fn check_cell_host<H: SimulatedCell>(settings: &Settings) -> Coverage {
    match run_cell_host::<H>(settings) {
        Ok(coverage) => coverage,
        Err(failure) => panic!("{failure}"),
    }
}
