use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::marker::PhantomData;
use std::sync::LazyLock;

use hegel::TestCase;
use norn_kernel::cell_host::{
    ArtifactEnvelope, ConsumptionMode, InterfaceDef, JsonObject, JsonValue, Link, LinkCardinality,
    LinkId, Multiplicity, ObjectTypeDef, ObjectTypeName, PropertyTypeDef, ResourceStatus,
};
use norn_kernel::snapshot_observe::ObservedSourceOwner;
use norn_kernel::{
    BoundedFact, CellCommit, CellHost, Command, CommandId, CommitError as CE, CommitModel,
    CommitReceipt, CommitVersions, CommitView, Consumed, DueTimer, Effect, FactExpectation,
    FactKey, FactMutation, FactState, FactVersion, FactWrite, FreshnessPolicy, Generation,
    IdempotencyKey, LedgerSeq, LinkKey, LinkMutation, LinkReadTarget, LinkState, LinkWrite,
    LogicalTime, ObservationAuthorization, ObservationEvent, ObservationId, Observed,
    OwnedRowsCommitProof, Performed, PredicateActionRead, PredicateObject, PredicateQuery,
    PredicateReadMember, Proposed, Provenance, Timer, TimerId, TypeCatalog, WrittenLinkVersion,
    WrittenVersion,
};

use crate::coverage::{self, Coverage};
use crate::draw;
use crate::runner::{
    Failure, ReferenceMachine, Settings, panic_message, replay_machine, run_machine,
};

mod apply;
use apply::{ReissueAuthorizations, TransitionExpectations};

const LAW_LAST: u8 = LAW_UNIVERSE - 1;
const LAW_PAIRS: u8 = LAW_UNIVERSE * LAW_UNIVERSE;

type Inf<T> = Result<T, Infallible>;
type CRes<T> = Result<T, CE<Infallible>>;
type LawCmd = Command<LawCommand>;
type LawEff = Effect<LawCommand, LawInput>;
type LawDue = DueTimer<LawInput>;
type LawObs = Observed<LawInput>;
type OptFn<'a> = (u32, Box<dyn Fn(&TestCase) -> CellOp + 'a>);

macro_rules! check {
    ($cond:expr => $err:expr) => {
        if !($cond) {
            return Err($err);
        }
    };
}
macro_rules! cell_api {
    (setters $($f:ident($field:ident: $ty:ty);)*) => {
        $(#[must_use] pub fn $f(mut self, $field: $ty) -> Self { self.$field = $field; self })*
    };
    (cget $($f:ident(&$s:ident) -> $ret:ty => $e:expr;)*) => {
        $(#[must_use] pub const fn $f(&$s) -> $ret { $e })*
    };
    (get $($f:ident(&$s:ident) -> $ret:ty => $e:expr;)*) => {
        $(#[must_use] pub fn $f(&$s) -> $ret { $e })*
    };
    (fwd $($f:ident($($a:ident: $t:ty),*) -> $ret:ty => |$s:ident| $e:expr;)*) => {
        $(fn $f(&$s $(, $a: $t)*) -> $ret { $e })*
    };
    (fwd_mut $($f:ident($($a:ident: $t:ty),*) -> $ret:ty => |$s:ident| $e:expr;)*) => {
        $(fn $f(&mut $s $(, $a: $t)*) -> $ret { $e })*
    };
}

fn bx<T: Clone>(v: &T) -> Box<T> {
    Box::new(v.clone())
}
fn opt<'a>(w: u32, op: impl Fn(&TestCase) -> CellOp + 'a) -> OptFn<'a> {
    (w, Box::new(op))
}
fn choose(tc: &TestCase, opts: &[OptFn<'_>]) -> CellOp {
    let w: Vec<u32> = opts.iter().map(|(w, _)| *w).collect();
    opts.get(draw::pick(tc, &w))
        .map_or_else(|| tc.reject(), |(_, f)| f(tc))
}
fn fdel(key: FactKey, expected: FactVersion) -> FactWrite {
    FactWrite {
        key,
        expected,
        mutation: FactMutation::Delete,
    }
}
fn lrem(key: LinkKey, expected: FactVersion) -> LinkWrite {
    LinkWrite {
        key,
        expected,
        mutation: LinkMutation::Remove,
    }
}
fn c_res(h: &LawCmd) -> Consumed {
    Consumed::Result {
        command: h.id.clone(),
        generation: h.generation,
    }
}
fn c_tim(id: TimerId, inc: u64) -> Consumed {
    Consumed::Timer {
        id,
        incarnation: LedgerSeq(inc),
    }
}
fn materialize_writes(
    cat: &TypeCatalog<'_>,
    writes: &[FactWrite],
) -> CRes<Vec<Option<JsonObject>>> {
    writes
        .iter()
        .map(|w| match &w.mutation {
            FactMutation::Put { values } => cat
                .effective_object_values(&w.key.object_type, values)
                .map(Some)
                .map_err(|e| err_eff(w.key.clone(), e.to_string())),
            FactMutation::Delete => Ok(None),
        })
        .collect()
}
fn fput(key: FactKey, expected: FactVersion, values: JsonObject) -> FactWrite {
    FactWrite {
        key,
        expected,
        mutation: FactMutation::Put { values },
    }
}
fn ladd(key: LinkKey, expected: FactVersion) -> LinkWrite {
    LinkWrite {
        key,
        expected,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    }
}
fn mk_link(id: &str, target: &str, to: Multiplicity) -> Link {
    let card = LinkCardinality {
        to,
        from: Multiplicity::Many,
        required: false,
    };
    Link {
        id: LinkId(id.into()),
        description: None,
        target: ObjectTypeName(target.into()),
        cardinality: card,
        inverse: None,
        acyclic: false,
        properties: Vec::new(),
    }
}
fn mk_ot(name: &str, ext: Option<&str>, links: Vec<Link>) -> ObjectTypeDef {
    ObjectTypeDef {
        immutable: false,
        role: None,
        name: ObjectTypeName(name.into()),
        description: None,
        status: ResourceStatus::default(),
        extends: ext.map(|s| ObjectTypeName(s.into())),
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
    }
}
fn json_bytes(v: &JsonObject) -> u64 {
    let b = JsonValue::Object(v.clone()).canonical_json();
    b.map_or(u64::MAX, |x| u64::try_from(x.len()).unwrap_or(u64::MAX))
}
fn rec_gen(map: &mut BTreeMap<CommandId, BTreeSet<u64>>, id: &CommandId, g: Generation) {
    map.entry(id.clone()).or_default().insert(g.0);
}
fn err_eff(key: FactKey, reason: String) -> CE<Infallible> {
    CE::EffectiveValues { key, reason }
}
fn next_ver(v: FactVersion) -> CRes<FactVersion> {
    v.checked_next().ok_or(CE::Overflow)
}
fn wver(w: &FactWrite) -> CRes<WrittenVersion> {
    Ok(WrittenVersion {
        key: w.key.clone(),
        version: next_ver(w.expected)?,
    })
}
fn lver_w(w: &LinkWrite) -> CRes<WrittenLinkVersion> {
    Ok(WrittenLinkVersion {
        key: w.key.clone(),
        version: next_ver(w.expected)?,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct LedgerEntry<E> {
    pub seq: LedgerSeq,
    pub consumed: Option<Consumed>,
    pub written: Vec<WrittenVersion>,
    pub linked: Vec<WrittenLinkVersion>,
    pub events: Vec<E>,
}

#[derive(Debug, Clone)]
struct CellStore<E, C, I> {
    facts: BTreeMap<FactKey, FactState>,
    concrete: BTreeMap<FactKey, ObjectTypeName>,
    links: BTreeMap<LinkKey, LinkState>,
    outbox: Vec<Command<C>>,
    generations: BTreeMap<CommandId, Generation>,
    timers: BTreeMap<TimerId, DueTimer<I>>,
    inbox: Vec<Observed<I>>,
    seen: BTreeSet<ObservationId>,
    ledger: Vec<LedgerEntry<E>>,
    executions: u64,
}

impl<E, C, I> Default for CellStore<E, C, I> {
    fn default() -> Self {
        Self {
            facts: BTreeMap::new(),
            concrete: BTreeMap::new(),
            links: BTreeMap::new(),
            outbox: Vec::new(),
            generations: BTreeMap::new(),
            timers: BTreeMap::new(),
            inbox: Vec::new(),
            seen: BTreeSet::new(),
            ledger: Vec::new(),
            executions: 0,
        }
    }
}

impl<E, C, I> CellStore<E, C, I> {
    fn fver(&self, k: &FactKey) -> FactVersion {
        self.facts.get(k).map_or(FactVersion::ABSENT, |s| s.version)
    }
    fn lver(&self, k: &LinkKey) -> FactVersion {
        self.links.get(k).map_or(FactVersion::ABSENT, |s| s.version)
    }
    fn inject(&mut self, obs: Observed<I>) -> bool {
        let fresh = self.seen.insert(obs.id.clone());
        if fresh {
            self.inbox.push(obs);
        }
        fresh
    }
    fn is_pending(
        &self,
        c: &Consumed,
        res_ok: impl FnOnce(&CommandId, Generation) -> bool,
    ) -> bool {
        match c {
            Consumed::Timer { id, incarnation } => self
                .timers
                .get(id)
                .is_some_and(|d| d.incarnation == *incarnation),
            Consumed::Result {
                command,
                generation,
            } => res_ok(command, *generation),
            Consumed::Observation { id } => self.inbox.iter().any(|o| o.id == *id),
        }
    }
    fn load_with(
        &self,
        m: CommitModel<'_, '_>,
        k: &FactKey,
    ) -> (FactState, Option<ObjectTypeName>) {
        let c = m.canonical(k);
        let mut st = self.facts.get(&c).cloned().unwrap_or_default();
        let ct = self
            .concrete
            .get(&c)
            .filter(|t| m.is_a(t, &k.object_type))
            .cloned();
        if ct.is_none() {
            st.values = None;
        }
        (st, ct)
    }
    fn consume(
        &mut self,
        c: Option<&Consumed>,
        on_res: impl FnOnce(&mut Vec<Command<C>>, &CommandId),
    ) {
        match c {
            Some(Consumed::Timer { id, .. }) => {
                self.timers.remove(id);
            }
            Some(Consumed::Result { command, .. }) => on_res(&mut self.outbox, command),
            Some(Consumed::Observation { id }) => self.inbox.retain(|o| o.id != *id),
            None => {}
        }
    }
    fn apply_effect(
        &mut self,
        eff: Effect<C, I>,
        seq: LedgerSeq,
        mut on_cmd: impl FnMut(&Command<C>, bool),
    ) {
        match eff {
            Effect::Perform(cmd) => {
                if self
                    .generations
                    .get(&cmd.id)
                    .is_some_and(|k| *k >= cmd.generation)
                {
                    return;
                }
                self.generations.insert(cmd.id.clone(), cmd.generation);
                let head = self.outbox.first().is_some_and(|h| h.id == cmd.id);
                on_cmd(&cmd, head);
                match self.outbox.iter_mut().find(|s| s.id == cmd.id) {
                    Some(slot) => *slot = cmd,
                    None => self.outbox.push(cmd),
                }
            }
            Effect::Schedule(timer) => {
                self.timers.insert(
                    timer.id.clone(),
                    DueTimer {
                        timer,
                        incarnation: seq,
                    },
                );
            }
            Effect::CancelTimer(id) => {
                self.timers.remove(&id);
            }
        }
    }
    fn apply_state(
        &mut self,
        fks: Vec<FactKey>,
        written: &[WrittenVersion],
        fvals: impl IntoIterator<Item = (ObjectTypeName, Option<JsonObject>)>,
        lks: Vec<LinkKey>,
        linked: &[WrittenLinkVersion],
        lvals: impl IntoIterator<Item = Option<JsonObject>>,
    ) {
        for ((key, v), (ty, vals)) in fks.into_iter().zip(written).zip(fvals) {
            if vals.is_some() {
                self.concrete.insert(key.clone(), ty);
            } else {
                self.concrete.remove(&key);
            }
            self.facts.insert(
                key,
                FactState {
                    version: v.version,
                    values: vals,
                },
            );
        }
        for ((key, v), values) in lks.into_iter().zip(linked).zip(lvals) {
            self.links.insert(
                key,
                LinkState {
                    version: v.version,
                    values,
                },
            );
        }
    }
    fn finish(
        &mut self,
        seq: LedgerSeq,
        consumed: Option<Consumed>,
        written: Vec<WrittenVersion>,
        linked: Vec<WrittenLinkVersion>,
        events: Vec<E>,
    ) -> CommitReceipt {
        let entry = LedgerEntry {
            seq,
            consumed,
            written: written.clone(),
            linked: linked.clone(),
            events,
        };
        self.ledger.push(entry);
        CommitReceipt {
            seq,
            written,
            linked,
            attribution: None,
        }
    }
}

impl<E, C, I: Clone> CellStore<E, C, I> {
    fn next_timer(&self, now: LogicalTime) -> Option<DueTimer<I>> {
        let due = self.timers.values().filter(|d| d.timer.due <= now);
        due.min_by(|a, b| (a.timer.due, &a.timer.id).cmp(&(b.timer.due, &b.timer.id)))
            .cloned()
    }
}

pub type Responder<C, I> = Box<dyn FnMut(&Command<C>) -> I>;

pub struct MemoryCell<E, C, I> {
    now: LogicalTime,
    seq: LedgerSeq,
    types: Vec<ObjectTypeDef>,
    interfaces: Vec<InterfaceDef>,
    property_types: Vec<PropertyTypeDef>,
    law_artifacts: Vec<ArtifactEnvelope>,
    store: CellStore<E, C, I>,
    performed: Option<Performed<I>>,
    published: Vec<CommitReceipt>,
    responder: Responder<C, I>,
}

impl<E, C, I> MemoryCell<E, C, I> {
    pub fn new(responder: impl FnMut(&Command<C>) -> I + 'static) -> Self {
        Self {
            now: LogicalTime::EPOCH,
            seq: LedgerSeq::default(),
            types: Vec::new(),
            interfaces: Vec::new(),
            property_types: Vec::new(),
            law_artifacts: Vec::new(),
            store: CellStore::default(),
            performed: None,
            published: Vec::new(),
            responder: Box::new(responder),
        }
    }
    cell_api!(setters
        with_types(types: Vec<ObjectTypeDef>);
        with_interfaces(interfaces: Vec<InterfaceDef>);
        with_property_types(property_types: Vec<PropertyTypeDef>);
        with_governing_laws(law_artifacts: Vec<ArtifactEnvelope>);
    );
    cell_api!(cget
        now(&self) -> LogicalTime => self.now;
        executions(&self) -> u64 => self.store.executions;
        timers(&self) -> &BTreeMap<TimerId, DueTimer<I>> => &self.store.timers;
    );
    cell_api!(get
        ledger(&self) -> &[LedgerEntry<E>] => &self.store.ledger;
        outbox(&self) -> &[Command<C>] => &self.store.outbox;
        published(&self) -> &[CommitReceipt] => &self.published;
    );
    pub fn advance_to(&mut self, now: LogicalTime) {
        self.now = self.now.max(now);
    }
    pub fn inject(&mut self, observed: Observed<I>) -> bool {
        self.store.inject(observed)
    }

    fn catalog(&self) -> TypeCatalog<'_> {
        TypeCatalog::new(&self.types)
            .with_governing_laws(&self.law_artifacts)
            .with_interfaces(&self.interfaces)
            .with_property_types(&self.property_types)
    }
    fn is_pending(&self, c: &Consumed) -> bool {
        let p = self.performed.as_ref();
        self.store.is_pending(c, |id, g| {
            p.is_some_and(|x| x.command == *id && x.generation == g)
        })
    }
    fn predicate_objects(
        &self,
        pred: &PredicateQuery,
        lim: usize,
        max_b: u64,
    ) -> Option<Vec<PredicateObject>> {
        let cat = self.catalog();
        if !cat.contains(&pred.object_type) {
            return None;
        }
        let (m, s) = (CommitModel::new(&cat), &self.store);
        let (mut bytes, mut cands) = (0_u64, Vec::new());
        for (k, st) in &s.facts {
            let (Some(vals), Some(ct)) = (st.values.as_ref(), s.concrete.get(k)) else {
                continue;
            };
            if !m.is_a(ct, &pred.object_type) {
                continue;
            }
            if max_b < u64::MAX {
                bytes = bytes.saturating_add(json_bytes(vals));
                if bytes > max_b {
                    return None;
                }
            }
            cands.push((FactKey::new(ct.as_str(), &k.key), st.version, vals));
        }
        let rows = cands.iter().map(|(k, v, vals)| (k, *v, *vals));
        Some(norn_kernel::predicate_read::select_members(pred, rows, lim))
    }
}

struct MemoryView<'c, E, C, I>(&'c MemoryCell<E, C, I>);

impl<E, C, I> CommitView for MemoryView<'_, E, C, I> {
    type Error = Infallible;
    cell_api!(fwd
        pending(c: &Consumed) -> Inf<bool> => |self| Ok(self.0.is_pending(c));
        version(k: &FactKey) -> Inf<FactVersion> => |self| Ok(self.0.store.fver(k));
        concrete(k: &FactKey) -> Inf<Option<ObjectTypeName>> => |self| Ok(self.0.store.concrete.get(k).cloned());
        object_values(k: &FactKey) -> Inf<Option<JsonObject>> => |self| Ok(self.0.store.facts.get(k).and_then(|s| s.values.clone()));
        can_read_observed_source_owners() -> bool => |self| true;
        observed_source_owner(m: &FactKey) -> Inf<Option<ObservedSourceOwner>> => |self| Ok(self.0.store.facts.get(m).and_then(|s| s.values.as_ref()?.get("owner")).and_then(ObservedSourceOwner::from_value));
        link_version(k: &LinkKey) -> Inf<FactVersion> => |self| Ok(self.0.store.lver(k));
        predicate_members(p: &PredicateQuery, lim: usize) -> Inf<Option<Vec<PredicateReadMember>>> => |self| Ok(self.0.predicate_objects(p, lim, u64::MAX).map(|o| o.iter().map(PredicateObject::member).collect()));
        has_link_target(src: &FactKey, link: &str, ex: &BTreeSet<FactKey>) -> Inf<Option<bool>> => |self| Ok(Some(self.0.store.links.iter().any(|(k, v)| k.source == *src && k.link == link && v.exists() && !ex.contains(&k.target))));
        links_of(k: &FactKey) -> Inf<Vec<LinkKey>> => |self| Ok(self.0.store.links.iter().filter(|(l, s)| s.exists() && (l.source == *k || l.target == *k)).map(|(l, _)| l.clone()).collect());
    );
    fn link_targets(&self, src: &FactKey, link: &str) -> Inf<Option<Vec<LinkReadTarget>>> {
        let (mut reads, mut bytes) = (Vec::new(), 0usize);
        for (k, s) in &self.0.store.links {
            if k.source != *src || k.link != link || !s.exists() {
                continue;
            }
            bytes = bytes.saturating_add(k.target.key.len());
            if reads.len() == 1_000 || bytes > 262_144 {
                return Ok(None);
            }
            reads.push(LinkReadTarget {
                key: k.clone(),
                version: s.version,
            });
        }
        Ok(Some(reads))
    }
    fn has_link_source(
        &self,
        src_ty: &ObjectTypeName,
        tgt: &FactKey,
        link: &str,
        ex: &BTreeSet<FactKey>,
    ) -> Inf<Option<bool>> {
        let cat = self.0.catalog();
        let (m, s) = (CommitModel::new(&cat), &self.0.store);
        let found = s.links.iter().any(|(k, v)| {
            if k.target != *tgt || k.link != link || !v.exists() || ex.contains(&k.source) {
                return false;
            }
            let ct = s.concrete.get(&k.source);
            let owner = ct
                .and_then(|c| m.link_owner(c, link))
                .or_else(|| m.link_owner(&k.source.object_type, link));
            owner.as_ref() == Some(src_ty)
        });
        Ok(Some(found))
    }
}

impl<E: 'static, C, I: Clone + norn_kernel::serde::Serialize> MemoryCell<E, C, I> {
    fn commit_auth(
        &mut self,
        mut c: CellCommit<E, C, I>,
        auth: Option<&ObservationAuthorization>,
        owned: Option<OwnedRowsCommitProof>,
    ) -> CRes<CommitReceipt> {
        let (CommitVersions { written, linked }, fks, lks) = {
            let cat = self.catalog();
            let eff_w = materialize_writes(&cat, &c.writes)?;
            for (w, eff) in c.writes.iter_mut().zip(eff_w) {
                if let (FactMutation::Put { values }, Some(v)) = (&mut w.mutation, eff) {
                    *values = v;
                }
            }
            let m = CommitModel::new(&cat);
            let mut lvs = Vec::with_capacity(c.links.len());
            for w in &c.links {
                let v = match &w.mutation {
                    LinkMutation::Add { values } => {
                        Some(m.effective_link_values(&c, &MemoryView(self), &w.key, values)?)
                    }
                    LinkMutation::Remove => None,
                };
                lvs.push(v);
            }
            for (w, v) in c.links.iter_mut().zip(lvs) {
                if let (LinkMutation::Add { values }, Some(v)) = (&mut w.mutation, v) {
                    *values = v;
                }
            }
            let v = Proposed::new(&c)
                .authorize(auth, owned)?
                .check(&m, &MemoryView(self))?
                .into_versions();
            let fks: Vec<_> = c.writes.iter().map(|w| m.canonical(&w.key)).collect();
            let lks: Vec<_> = c.links.iter().map(|w| m.canonical_link(&w.key)).collect();
            (v, fks, lks)
        };
        let seq = self.seq.checked_next().ok_or(CE::Overflow)?;
        let CellCommit {
            consumes,
            writes,
            events,
            effects,
            links,
            ..
        } = c;
        let perf = &mut self.performed;
        self.store.consume(consumes.as_ref(), |out, cmd| {
            *perf = None;
            out.retain(|p| p.id != *cmd);
        });
        let fvals = writes.into_iter().map(|w| {
            let v = match w.mutation {
                FactMutation::Put { values } => Some(values),
                FactMutation::Delete => None,
            };
            (w.key.object_type, v)
        });
        let lvals = links.into_iter().map(|w| match w.mutation {
            LinkMutation::Add { values } => Some(values),
            LinkMutation::Remove => None,
        });
        self.store
            .apply_state(fks, &written, fvals, lks, &linked, lvals);
        for eff in effects {
            let perf = &mut self.performed;
            self.store.apply_effect(eff, seq, |cmd, _| {
                if perf.as_ref().is_some_and(|p| p.command == cmd.id) {
                    *perf = None;
                }
            });
        }
        self.seq = seq;
        Ok(self.store.finish(seq, consumes, written, linked, events))
    }
}

impl<E: 'static, C, I: Clone + norn_kernel::serde::Serialize> CellHost for MemoryCell<E, C, I> {
    type Event = E;
    type Command = C;
    type Input = I;
    type Error = Infallible;
    cell_api!(fwd
        load(key: &FactKey) -> Inf<FactState> => |self| { let cat = self.catalog(); Ok(self.store.load_with(CommitModel::new(&cat), key).0) };
        load_link(key: &LinkKey) -> Inf<LinkState> => |self| { let cat = self.catalog(); let c = CommitModel::new(&cat).canonical_link(key); Ok(self.store.links.get(&c).cloned().unwrap_or_default()) };
        read_predicate(p: &PredicateQuery, max_m: usize, max_b: u64) -> Inf<Option<Vec<PredicateObject>>> => |self| Ok(self.predicate_objects(p, max_m.saturating_add(1), max_b));
    );
    cell_api!(fwd_mut
        commit(c: CellCommit<E, C, I>) -> CRes<CommitReceipt> => |self| self.commit_auth(c, None, None);
        observe() -> Inf<Option<Observed<I>>> => |self| Ok(self.store.inbox.first().cloned());
        clock() -> Inf<Option<DueTimer<I>>> => |self| Ok(self.store.next_timer(self.now));
        publish(r: &CommitReceipt) -> Inf<()> => |self| { self.published.push(r.clone()); Ok(()) };
    );
    fn load_bounded(&self, key: &FactKey, max_bytes: u64) -> Inf<Option<BoundedFact>> {
        let cat = self.catalog();
        let (state, ct) = self.store.load_with(CommitModel::new(&cat), key);
        if state.values.as_ref().map_or(0, json_bytes) > max_bytes {
            return Ok(None);
        }
        Ok(Some(BoundedFact {
            concrete_type: state.exists().then_some(ct).flatten(),
            state,
        }))
    }
    fn read_predicate_for_action(
        &self,
        p: &PredicateQuery,
        max_m: usize,
        _: u64,
        auth: &mut dyn FnMut(&PredicateObject) -> bool,
    ) -> Inf<PredicateActionRead> {
        let objs = self
            .predicate_objects(p, usize::MAX, u64::MAX)
            .filter(|r| r.iter().all(&mut *auth));
        let Some(mut objs) = objs else {
            return Ok(PredicateActionRead::Concealed);
        };
        objs.truncate(max_m.saturating_add(1));
        Ok(PredicateActionRead::Admitted(objs))
    }
    fn read_link_targets(
        &self,
        src: &FactKey,
        link: &str,
        max_t: usize,
        max_b: u64,
    ) -> Inf<Option<Vec<LinkReadTarget>>> {
        let cat = self.catalog();
        let m = CommitModel::new(&cat);
        let (csrc, mut targets, mut bytes) = (m.canonical(src), Vec::new(), 0_u64);
        for (k, st) in &self.store.links {
            if k.source != csrc || k.link != link || !st.exists() {
                continue;
            }
            bytes = bytes.saturating_add(u64::try_from(k.target.key.len()).unwrap_or(u64::MAX));
            if targets.len() == max_t || bytes > max_b {
                return Ok(None);
            }
            let mut key = k.clone();
            key.source = src.clone();
            let ctgt = m.canonical(&key.target);
            let ct = self.store.concrete.get(&ctgt).cloned();
            key.target.object_type = ct.unwrap_or(ctgt.object_type);
            targets.push(LinkReadTarget {
                key,
                version: st.version,
            });
        }
        Ok(Some(targets))
    }
    fn commit_owned_rows(
        &mut self,
        c: CellCommit<E, C, I>,
        proof: OwnedRowsCommitProof,
    ) -> CRes<CommitReceipt> {
        check!(proof.quantity().is_none() => CE::ObservationAuthorization);
        self.commit_auth(c, None, Some(proof))
    }
    fn commit_observed(
        &mut self,
        mut c: CellCommit<E, C, I>,
        auth: ObservationAuthorization,
    ) -> CRes<CommitReceipt>
    where
        E: From<ObservationEvent>,
    {
        check!(auth.validates(&c) => CE::ObservationAuthorization);
        auth.append_findings(&mut c);
        self.commit_auth(c, Some(&auth), None)
    }
    fn perform(&mut self) -> Inf<Option<Performed<I>>> {
        if let Some(p) = &self.performed {
            return Ok(Some(p.clone()));
        }
        let Some(cmd) = self.store.outbox.first() else {
            return Ok(None);
        };
        let input = (self.responder)(cmd);
        let p = Performed {
            command: cmd.id.clone(),
            generation: cmd.generation,
            input,
        };
        self.store.executions = self.store.executions.saturating_add(1);
        self.performed = Some(p.clone());
        Ok(Some(p))
    }
}

pub type LawEvent = u8;
pub type LawCommand = u8;
pub type LawCommit = CellCommit<LawEvent, LawCommand, LawInput>;

#[derive(Debug, Clone, PartialEq, Eq, Hash, norn_kernel::serde::Serialize)]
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
    let ls = vec![
        mk_link(LAW_LINK, LAW_THING, Multiplicity::Many),
        mk_link(LAW_OWNER, LAW_THING, Multiplicity::One),
    ];
    vec![
        mk_ot(LAW_THING, None, ls),
        mk_ot(LAW_CHILD, Some(LAW_THING), Vec::new()),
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
    let ls = [LAW_LINK, LAW_OWNER, LAW_STRAY];
    let link = ls
        .get(usize::from(n / LAW_PAIRS))
        .copied()
        .unwrap_or(LAW_STRAY);
    let m = n % LAW_PAIRS;
    LinkKey::new(law_key(m % LAW_UNIVERSE), link, law_key(m / LAW_UNIVERSE))
}
pub fn record_write<H: CellHost>(
    host: &H,
    key: &FactKey,
    step: Option<(&str, Vec<JsonValue>)>,
    observe: impl FnOnce(FactState) -> JsonObject,
) -> Result<JsonValue, H::Error> {
    let st = JsonValue::Object(observe(host.load(key)?));
    let mut row = JsonObject::from([("state".into(), st)]);
    if let Some((action, args)) = step {
        row.insert("action".into(), JsonValue::from(action));
        row.insert("args".into(), JsonValue::Array(args));
    }
    Ok(JsonValue::Object(row))
}
#[must_use]
pub fn law_values(value: u8) -> JsonObject {
    JsonObject::from([("v".into(), JsonValue::from(i64::from(value)))])
}
#[must_use]
pub fn law_command(n: u8, generation: u64, payload: u8) -> LawCmd {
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
pub fn law_observed(n: u8, payload: u8) -> LawObs {
    let prov = Provenance {
        source: "law".into(),
        source_id: format!("record-{n}"),
        observed_at: LogicalTime::EPOCH,
        mapping_version: "law/1".into(),
    };
    Observed {
        id: ObservationId(format!("o{n}")),
        provenance: prov,
        input: LawInput::Observed(payload),
    }
}
#[must_use]
pub fn law_responder(command: &LawCmd) -> LawInput {
    LawInput::Result(command.payload)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultKind {
    Crash,
    IoError,
    CommitFails,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    fn sim_arm_fault(&mut self, _plan: FaultPlan) {}
    fn sim_disarm_fault(&mut self) -> bool {
        false
    }
    fn sim_dispatch(&mut self) -> Result<Option<LawCmd>, String> {
        Ok(None)
    }
    fn sim_deliver(&mut self, _command: &LawCmd, _input: &LawInput) -> Result<bool, String> {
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
    fn sim_inject(&mut self, observed: LawObs);
    fn sim_executions(&self) -> u64;
    fn sim_outbox(&self) -> Vec<LawCmd>;
    fn sim_timers(&self) -> Vec<LawDue>;
    fn sim_ledger(&self) -> Vec<LedgerEntry<LawEvent>>;
}

impl SimulatedCell for MemoryCell<LawEvent, LawCommand, LawInput> {
    fn sim_new() -> Self {
        Self::new(law_responder).with_types(law_object_types())
    }
    cell_api!(fwd_mut
        sim_advance_to(now: LogicalTime) -> () => |self| self.advance_to(now);
        sim_inject(obs: LawObs) -> () => |self| { self.inject(obs); };
    );
    cell_api!(fwd
        sim_executions() -> u64 => |self| self.executions();
        sim_outbox() -> Vec<LawCmd> => |self| self.outbox().to_vec();
        sim_timers() -> Vec<LawDue> => |self| self.timers().values().cloned().collect();
        sim_ledger() -> Vec<LedgerEntry<LawEvent>> => |self| self.ledger().to_vec();
    );
}

#[derive(Debug, Clone, PartialEq)]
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
#[derive(Debug, Clone, PartialEq)]
pub struct Reinjecting {
    pub id: u8,
    pub payload: u8,
    pub consume: LawCommit,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Exchange {
    pub prepare: Option<LawCommit>,
    pub reissue: LawCommit,
    pub first: LawCmd,
    pub second: LawCmd,
}
impl Exchange {
    fn tail(&self) -> [Option<Delivery>; 4] {
        let mk = |c: &LawCmd, route| {
            Some(Delivery {
                command: c.clone(),
                input: law_responder(c),
                route,
            })
        };
        [
            mk(&self.second, Route::OutOfOrder),
            mk(&self.second, Route::Duplicate),
            None,
            mk(&self.first, Route::Duplicate),
        ]
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct Dispatching {
    pub prepare: Option<LawCommit>,
    pub reissue: Option<LawCommit>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    pub command: LawCmd,
    pub input: LawInput,
    pub route: Route,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    InOrder,
    OutOfOrder,
    Duplicate,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Faulted {
    pub plan: FaultPlan,
    pub prepare: Option<LawCommit>,
    pub target: FaultTarget,
}
#[derive(Debug, Clone, PartialEq)]
pub enum FaultTarget {
    Commit(Box<LawCommit>),
    Perform,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliverKind {
    Recorded,
    Stale,
    Duplicate,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InjectKind {
    Fresh,
    Duplicate,
    Late,
}
#[derive(Debug, Clone, PartialEq)]
enum Expect {
    Commit(CRes<CommitReceipt>),
    Perform {
        delivered: Option<Performed<LawInput>>,
        executed: bool,
    },
    Observe(Option<LawObs>),
    Clock(Option<LawDue>),
    Failed,
    Dispatch(Option<LawCmd>),
    Deliver {
        kind: DeliverKind,
        delayed: bool,
    },
    Inject(InjectKind),
    Nothing,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Firing {
    Fires,
    Never,
    Either,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ArmedFault {
    plan: FaultPlan,
    firing: Firing,
}
#[derive(Debug, Clone, PartialEq, Eq)]
struct ReissueAuth {
    command: CommandId,
    from: Generation,
    next: Generation,
}
struct ChainPlan {
    chain: Vec<Expect>,
    auth_prepare: Option<ReissueAuth>,
    auth_reissue: Option<ReissueAuth>,
}

#[derive(Debug, Clone, PartialEq)]
struct Snapshot {
    facts: Vec<Result<FactState, String>>,
    links: Vec<Result<LinkState, String>>,
    clock: Result<Option<LawDue>, String>,
    observe: Result<Option<LawObs>, String>,
    outbox: Vec<LawCmd>,
    timers: Vec<LawDue>,
    ledger: Vec<LedgerEntry<LawEvent>>,
    executions: u64,
    prior_outcomes: Vec<(CommandId, Vec<u64>)>,
}

static LAW_TYPES: LazyLock<Vec<ObjectTypeDef>> = LazyLock::new(law_object_types);

#[derive(Debug, Clone, Default)]
pub struct CellModel {
    now: u64,
    seq: u64,
    commits_perform_claims: bool,
    unknown: Option<BTreeMap<FactKey, bool>>,
    store: CellStore<LawEvent, LawCommand, LawInput>,
    head: HeadOutcome,
    enqueued_payloads: BTreeMap<(CommandId, Generation), LawCommand>,
    dispatched_in_epoch: BTreeMap<CommandId, BTreeSet<u64>>,
    all_dispatched: BTreeMap<CommandId, BTreeSet<u64>>,
    settled_generations: BTreeMap<CommandId, BTreeSet<u64>>,
    prior_outcomes: Option<BTreeMap<CommandId, BTreeSet<u64>>>,
    consumed_in_epoch: BTreeSet<CommandId>,
    in_flight: Vec<(LawCmd, LawInput, u64)>,
    sent: Vec<(LawCmd, LawInput, u64)>,
    steps: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum HeadOutcome {
    #[default]
    Fresh,
    Claimed,
    Recorded,
}

impl CellModel {
    fn with_model<R>(f: impl FnOnce(CommitModel<'_, '_>) -> R) -> R {
        let cat = TypeCatalog::new(&*LAW_TYPES);
        f(CommitModel::new(&cat))
    }
    cell_api!(fwd
        version(k: &FactKey) -> FactVersion => |self| Self::with_model(|m| self.store.fver(&m.canonical(k)));
        link_version(k: &LinkKey) -> FactVersion => |self| Self::with_model(|m| self.store.lver(&m.canonical_link(k)));
        fresh_head() -> bool => |self| !self.store.outbox.is_empty() && self.head == HeadOutcome::Fresh;
        claimed_head() -> Option<&LawCmd> => |self| self.store.outbox.first().filter(|_| self.head == HeadOutcome::Claimed);
        next_timer() -> Option<LawDue> => |self| self.store.next_timer(LogicalTime::from_millis(self.now));
    );
    cell_api!(fwd_mut
        claim() -> () => |self| { self.seq = self.seq.saturating_add(1); self.store.finish(LedgerSeq(self.seq), None, Vec::new(), Vec::new(), Vec::new()); };
        record_dispatched(id: &CommandId, g: Generation) -> () => |self| { rec_gen(&mut self.dispatched_in_epoch, id, g); rec_gen(&mut self.all_dispatched, id, g); };
        authorize_if_needed(c: &LawCommit) -> Option<ReissueAuth> => |self| { let t = self.reissue_target(c)?; if self.commits_perform_claims { self.claim(); } Some(t) };
    );
    fn pending(&self, c: &Consumed) -> bool {
        let ob = &self.store.outbox;
        let ok = |id: &CommandId, g| {
            self.head == HeadOutcome::Recorded
                && ob.first().is_some_and(|h| h.id == *id && h.generation == g)
        };
        self.store.is_pending(c, ok)
    }
    fn concrete_after(
        &self,
        c: &LawCommit,
        m: CommitModel<'_, '_>,
        key: &FactKey,
    ) -> Option<ObjectTypeName> {
        match c.writes.iter().find(|f| m.canonical(&f.key) == *key) {
            Some(f) => {
                matches!(f.mutation, FactMutation::Put { .. }).then(|| f.key.object_type.clone())
            }
            None => self.store.concrete.get(key).cloned(),
        }
    }

    fn admit(&self, c: &LawCommit, m: CommitModel<'_, '_>) -> CRes<CommitVersions> {
        let (mut keys, mut lset) = (BTreeSet::new(), BTreeSet::new());
        let rw = c
            .reads
            .iter()
            .map(|r| (&r.key, r.expected))
            .chain(c.writes.iter().map(|w| (&w.key, w.expected)));
        for (k, _) in rw.clone() {
            check!(keys.insert(m.canonical(k)) => CE::DuplicateKey { key: k.clone() });
        }
        for w in &c.links {
            check!(lset.insert(m.canonical_link(&w.key)) => CE::DuplicateLink { key: bx(&w.key) });
        }
        for w in &c.links {
            let ok = m
                .link(&w.key.source.object_type, &w.key.link)
                .is_some_and(|l| m.is_a(&w.key.target.object_type, &l.target));
            check!(ok => CE::LinkTarget { key: bx(&w.key) });
        }
        if let Some(cs) = &c.consumes {
            check!(self.pending(cs) => CE::NotPending { consumed: cs.clone() });
        }
        self.admit_versions(c, m, rw)?;
        self.admit_links(c, m)?;
        let written = c.writes.iter().map(wver).collect::<CRes<_>>()?;
        let linked = c.links.iter().map(lver_w).collect::<CRes<_>>()?;
        Ok(CommitVersions { written, linked })
    }

    fn admit_versions<'a>(
        &self,
        c: &LawCommit,
        m: CommitModel<'_, '_>,
        rw: impl Iterator<Item = (&'a FactKey, FactVersion)>,
    ) -> CRes<()> {
        let s = &self.store;
        let puts = || {
            c.writes
                .iter()
                .filter(|w| matches!(w.mutation, FactMutation::Put { .. }))
        };
        for w in puts() {
            let k = m.canonical(&w.key);
            check!(s.fver(&k) == FactVersion::ABSENT || s.concrete.contains_key(&k) => CE::IdentityReuse);
        }
        for (k, expected) in rw {
            let current = s.fver(&m.canonical(k));
            check!(current == expected => CE::Conflict { key: k.clone(), expected, current });
        }
        for w in puts() {
            if let Some(ct) = s.concrete.get(&m.canonical(&w.key)) {
                check!(*ct == w.key.object_type => CE::TypeMismatch { key: w.key.clone(), concrete: ct.clone() });
            }
        }
        for w in &c.links {
            let current = s.lver(&m.canonical_link(&w.key));
            check!(current == w.expected => CE::LinkConflict { key: bx(&w.key), expected: w.expected, current });
        }
        Ok(())
    }

    fn admit_links(&self, c: &LawCommit, m: CommitModel<'_, '_>) -> CRes<()> {
        let mut after: BTreeSet<LinkKey> = self
            .store
            .links
            .iter()
            .filter(|(_, s)| s.exists())
            .map(|(k, _)| k.clone())
            .collect();
        for w in &c.links {
            let k = m.canonical_link(&w.key);
            if matches!(w.mutation, LinkMutation::Add { .. }) {
                after.insert(k);
            } else {
                after.remove(&k);
            }
        }
        let adds = || {
            c.links
                .iter()
                .filter(|w| !matches!(w.mutation, LinkMutation::Remove))
        };
        for w in adds() {
            let mut eps = Vec::with_capacity(2);
            for ep in [&w.key.source, &w.key.target] {
                let ct = self
                    .concrete_after(c, m, &m.canonical(ep))
                    .filter(|ct| m.is_a(ct, &ep.object_type));
                let Some(ct) = ct else {
                    return Err(CE::DanglingLink {
                        key: bx(&w.key),
                        missing: ep.clone(),
                    });
                };
                eps.push(ct);
            }
            if let [src, dst] = eps.as_slice() {
                let ok = m
                    .link(src, &w.key.link)
                    .is_some_and(|l| m.is_a(dst, &l.target));
                check!(ok => CE::LinkTarget { key: bx(&w.key) });
            }
        }
        for w in c
            .writes
            .iter()
            .filter(|w| matches!(w.mutation, FactMutation::Delete))
        {
            let ck = m.canonical(&w.key);
            if let Some(l) = after.iter().find(|l| l.source == ck || l.target == ck) {
                return Err(CE::DanglingLink {
                    key: bx(l),
                    missing: w.key.clone(),
                });
            }
        }
        for w in adds() {
            let k = m.canonical_link(&w.key);
            let Some(decl) = self
                .concrete_after(c, m, &k.source)
                .and_then(|s| m.link(&s, &w.key.link))
            else {
                continue;
            };
            for (mult, out) in [(decl.cardinality.to, true), (decl.cardinality.from, false)] {
                if mult != Multiplicity::One {
                    continue;
                }
                let ep = if out { &k.source } else { &k.target };
                let cnt = after
                    .iter()
                    .filter(|l| {
                        l.link == k.link && *(if out { &l.source } else { &l.target }) == *ep
                    })
                    .count();
                check!(cnt <= 1 => CE::LinkCardinality { key: bx(&w.key), endpoint: ep.clone() });
            }
        }
        Ok(())
    }

    fn check_lineage(
        &mut self,
        m: CommitModel<'_, '_>,
        c: &LawCommit,
        fks: &[FactKey],
        lks: &[LinkKey],
    ) -> CRes<()> {
        let Some(unk) = &mut self.unknown else {
            return Ok(());
        };
        let s = &self.store;
        let tainted = c.reads.iter().any(|r| {
            let k = m.canonical(&r.key);
            r.expected != FactVersion::ABSENT
                && (!s.concrete.contains_key(&k) || unk.contains_key(&k))
        });
        let ep_unk = lks
            .iter()
            .flat_map(|k| [&k.source, &k.target])
            .any(|k| unk.get(k) == Some(&true) && s.concrete.contains_key(k));
        check!(lks.is_empty() || !(tainted || ep_unk) => CE::ClassifiedLinkMutation);
        if tainted {
            for (k, w) in fks.iter().zip(&c.writes) {
                let cur = s.facts.get(k).and_then(|x| x.values.as_ref());
                let same =
                    matches!(&w.mutation, FactMutation::Put { values } if cur == Some(values));
                *unk.entry(k.clone()).or_default() |= w.expected == FactVersion::ABSENT || same;
            }
        }
        Ok(())
    }

    fn commit(&mut self, c: &LawCommit) -> CRes<CommitReceipt> {
        let cat = TypeCatalog::new(&*LAW_TYPES);
        let m = CommitModel::new(&cat);
        let eff_w = materialize_writes(&cat, &c.writes)?;
        let mut eff_l = Vec::with_capacity(c.links.len());
        for w in &c.links {
            let v = match &w.mutation {
                LinkMutation::Add { values } => {
                    let src = self
                        .concrete_after(c, m, &m.canonical(&w.key.source))
                        .unwrap_or_else(|| w.key.source.object_type.clone());
                    let r = cat.effective_link_values(&src, &w.key.link, values);
                    Some(r.map_err(|e| {
                        err_eff(w.key.source.clone(), format!("link `{}`: {e}", w.key.link))
                    })?)
                }
                LinkMutation::Remove => None,
            };
            eff_l.push(v);
        }
        let fks: Vec<_> = c.writes.iter().map(|w| m.canonical(&w.key)).collect();
        let lks: Vec<_> = c.links.iter().map(|w| m.canonical_link(&w.key)).collect();
        let CommitVersions { written, linked } = self.admit(c, m)?;
        let seq = self.seq.checked_add(1).ok_or(CE::Overflow)?;
        self.check_lineage(m, c, &fks, &lks)?;
        self.store.consume(c.consumes.as_ref(), |out, cmd| {
            self.head = HeadOutcome::Fresh;
            self.consumed_in_epoch.insert(cmd.clone());
            if !out.is_empty() {
                out.remove(0);
            }
        });
        let fvals = c
            .writes
            .iter()
            .zip(eff_w)
            .map(|(w, eff)| {
                let v = match &w.mutation {
                    FactMutation::Put { .. } => Some(eff.ok_or_else(|| {
                        err_eff(
                            w.key.clone(),
                            "the effective object was not materialized".into(),
                        )
                    })?),
                    FactMutation::Delete => None,
                };
                Ok((w.key.object_type.clone(), v))
            })
            .collect::<CRes<Vec<_>>>()?;
        self.store
            .apply_state(fks, &written, fvals, lks, &linked, eff_l);
        for eff in &c.effects {
            self.store
                .apply_effect(eff.clone(), LedgerSeq(seq), |cmd, head| {
                    if self.consumed_in_epoch.remove(&cmd.id) {
                        self.dispatched_in_epoch.remove(&cmd.id);
                        if let Some(p) = &mut self.prior_outcomes {
                            p.remove(&cmd.id);
                        }
                    }
                    self.enqueued_payloads
                        .insert((cmd.id.clone(), cmd.generation), cmd.payload);
                    if head {
                        self.head = HeadOutcome::Fresh;
                    }
                });
        }
        self.seq = seq;
        Ok(self.store.finish(
            LedgerSeq(seq),
            c.consumes.clone(),
            written,
            linked,
            c.events.clone(),
        ))
    }

    fn perform(&mut self) -> Expect {
        let Some(h) = self.store.outbox.first() else {
            return Expect::Perform {
                delivered: None,
                executed: false,
            };
        };
        if self.head == HeadOutcome::Claimed {
            return Expect::Failed;
        }
        let delivered = Performed {
            command: h.id.clone(),
            generation: h.generation,
            input: law_responder(h),
        };
        let executed = self.head != HeadOutcome::Recorded;
        if executed {
            if self.commits_perform_claims {
                self.claim();
            }
            rec_gen(
                &mut self.settled_generations,
                &delivered.command,
                delivered.generation,
            );
            self.store.executions = self.store.executions.saturating_add(1);
            self.head = HeadOutcome::Recorded;
        }
        Expect::Perform {
            delivered: Some(delivered),
            executed,
        }
    }
    fn reissue_head(&self) -> Option<LawCommit> {
        let h = self.claimed_head()?;
        let g = self
            .store
            .generations
            .get(&h.id)
            .map_or(h.generation.0, |k| k.0)
            .saturating_add(1);
        let cmd = Command {
            generation: Generation(g),
            idempotency_key: IdempotencyKey(format!("{}/{g}", h.id.0)),
            ..h.clone()
        };
        Some(CellCommit {
            effects: vec![Effect::Perform(cmd)],
            ..CellCommit::empty()
        })
    }
    fn dispatch(&mut self) -> Expect {
        let Some(h) = self
            .store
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
        self.record_dispatched(&h.id, h.generation);
        self.head = HeadOutcome::Claimed;
        let inp = law_responder(&h);
        self.in_flight.push((h.clone(), inp.clone(), self.steps));
        self.sent.push((h.clone(), inp, self.steps));
        Expect::Dispatch(Some(h))
    }
    fn reissue_target(&self, c: &LawCommit) -> Option<ReissueAuth> {
        let h = self.claimed_head()?;
        c.effects.iter().find_map(|e| {
            let Effect::Perform(cmd) = e else { return None };
            let ok = cmd.id == h.id && cmd.generation > h.generation;
            ok.then(|| ReissueAuth {
                command: h.id.clone(),
                from: h.generation,
                next: cmd.generation,
            })
        })
    }
    fn normalize_effects(&self, consumes: Option<&Consumed>, effects: Vec<LawEff>) -> Vec<LawEff> {
        let mut known = self.enqueued_payloads.clone();
        let active = self.store.outbox.first().filter(|h| {
            self.head != HeadOutcome::Fresh
                && !matches!(consumes, Some(Consumed::Result { command, generation }) if *command == h.id && *generation == h.generation)
        });
        effects
            .into_iter()
            .map(|e| {
                let Effect::Perform(mut cmd) = e else {
                    return e;
                };
                if let Some(h) = active
                    && cmd.id == h.id
                    && cmd.generation > h.generation
                {
                    cmd.generation = h.generation;
                    cmd.idempotency_key =
                        IdempotencyKey(format!("{}/{}", cmd.id.0, h.generation.0));
                }
                cmd.payload = *known
                    .entry((cmd.id.clone(), cmd.generation))
                    .or_insert(cmd.payload);
                Effect::Perform(cmd)
            })
            .collect()
    }
    fn dispatch_chain(
        &mut self,
        prepare: Option<&LawCommit>,
        reissue: Option<&LawCommit>,
        tick: bool,
    ) -> ChainPlan {
        let mut chain = Vec::new();
        let auth_prepare = prepare.and_then(|c| {
            let a = self.authorize_if_needed(c);
            chain.push(Expect::Commit(self.commit(c)));
            a
        });
        chain.push(self.dispatch());
        let auth_reissue = reissue.and_then(|c| {
            let a = self.authorize_if_needed(c);
            chain.push(Expect::Commit(self.commit(c)));
            if tick {
                self.steps = self.steps.saturating_add(1);
            }
            chain.push(self.dispatch());
            a
        });
        ChainPlan {
            chain,
            auth_prepare,
            auth_reissue,
        }
    }
    fn dispatch_op(&self, tc: &TestCase, twice: bool) -> CellOp {
        let prepare = self.prepare_perform(tc);
        let reissue = twice
            .then(|| {
                let mut after = self.clone();
                if let Some(c) = &prepare {
                    after.commit(c).ok();
                }
                after.dispatch();
                after.reissue_head()
            })
            .flatten();
        CellOp::Dispatch(Box::new(Dispatching { prepare, reissue }))
    }
    fn deliver(&mut self, d: &Delivery) -> Expect {
        let (id, g) = (&d.command.id, d.command.generation);
        let eq = |(c, i, _): &&(LawCmd, LawInput, u64)| *c == d.command && *i == d.input;
        let mut sent_at = self.sent.iter().find(eq).map(|x| x.2);
        if d.route != Route::Duplicate
            && let Some(ix) = self.in_flight.iter().position(|x| eq(&x))
        {
            sent_at = Some(self.in_flight.remove(ix).2);
        }
        let delayed = sent_at.is_some_and(|at| self.steps.saturating_sub(at) > 1);
        let cur = self
            .store
            .outbox
            .first()
            .is_some_and(|h| h.id == *id && h.generation == g);
        if cur && self.head != HeadOutcome::Recorded {
            self.head = HeadOutcome::Recorded;
            rec_gen(&mut self.settled_generations, id, g);
            self.store.executions = self.store.executions.saturating_add(1);
            return Expect::Deliver {
                kind: DeliverKind::Recorded,
                delayed,
            };
        }
        let stale = self.store.generations.get(id).is_some_and(|k| *k > g);
        let disp = self
            .all_dispatched
            .get(id)
            .is_some_and(|s| s.contains(&g.0));
        if stale
            && disp
            && self
                .settled_generations
                .entry(id.clone())
                .or_default()
                .insert(g.0)
        {
            if self.prior_outcomes.is_some() && self.commits_perform_claims {
                self.claim();
            }
            let in_ep = self
                .dispatched_in_epoch
                .get(id)
                .is_some_and(|s| s.contains(&g.0));
            if let Some(prior) = &mut self.prior_outcomes
                && in_ep
            {
                rec_gen(prior, id, g);
            }
        }
        let kind = if stale {
            DeliverKind::Stale
        } else {
            DeliverKind::Duplicate
        };
        Expect::Deliver { kind, delayed }
    }
    fn inject(&mut self, id: u8, payload: u8) -> Expect {
        let obs = law_observed(id, payload);
        let late =
            self.store.seen.contains(&obs.id) && !self.store.inbox.iter().any(|p| p.id == obs.id);
        let kind = if self.store.inject(obs) {
            InjectKind::Fresh
        } else if late {
            InjectKind::Late
        } else {
            InjectKind::Duplicate
        };
        Expect::Inject(kind)
    }
    fn network_options(&self, mix: &[u32; 10]) -> Vec<OptFn<'_>> {
        let mk_d = |(command, input): (LawCmd, LawInput), route| {
            CellOp::Deliver(Box::new(Delivery {
                command,
                input,
                route,
            }))
        };
        let mut opts = vec![
            opt(mix[0], |tc| self.dispatch_op(tc, false)),
            opt(mix[1], |tc| self.dispatch_op(tc, true)),
        ];
        let fly: Vec<_> = self
            .in_flight
            .iter()
            .map(|(c, i, _)| (c.clone(), i.clone()))
            .collect();
        if let Some(oldest) = fly.first().cloned() {
            opts.push(opt(mix[2], move |_| mk_d(oldest.clone(), Route::InOrder)));
            let last = u8::try_from(fly.len()).unwrap_or(u8::MAX).saturating_sub(1);
            opts.push(opt(mix[5], move |tc| CellOp::Lose(draw::int(tc, 0, last))));
        }
        if let Some(later) = fly.get(1..).filter(|s| !s.is_empty()).map(<[_]>::to_vec) {
            opts.push(opt(mix[3], move |tc| {
                mk_d(draw::select(tc, &later), Route::OutOfOrder)
            }));
        }
        if !self.sent.is_empty() {
            let sent: Vec<_> = self
                .sent
                .iter()
                .map(|(c, i, _)| (c.clone(), i.clone()))
                .collect();
            opts.push(opt(mix[4], move |tc| {
                mk_d(draw::select(tc, &sent), Route::Duplicate)
            }));
        }
        if let Some(reissue) = self.reissue_head() {
            opts.push(opt(mix[6], move |_| CellOp::Commit(reissue.clone())));
        }
        let seen: Vec<u8> = (0..=LAW_UNIVERSE)
            .filter(|n| self.store.seen.contains(&law_observed(*n, 0).id))
            .collect();
        if !seen.is_empty() {
            opts.push(opt(mix[7], move |tc| CellOp::Inject {
                id: draw::select(tc, &seen),
                payload: draw::any(tc),
            }));
        }
        opts.push(opt(mix[8], |tc| {
            CellOp::Reinject(Box::new(self.reinjecting(draw::any(tc))))
        }));
        opts.push(opt(mix[9], |tc| {
            self.exchange(draw::int(tc, 0, LAW_LAST), draw::any(tc))
                .map_or_else(|| tc.reject(), |e| CellOp::Exchange(Box::new(e)))
        }));
        opts
    }
    fn faulted(&mut self, target: &FaultTarget, plan: FaultPlan) -> (Expect, Firing) {
        match target {
            FaultTarget::Commit(c) if plan.transaction != 0 => {
                (Expect::Commit(self.commit(c)), Firing::Never)
            }
            FaultTarget::Commit(c) => match self.clone().commit(c) {
                Ok(_) => (Expect::Failed, Firing::Fires),
                Err(r) => (Expect::Commit(Err(r)), Firing::Either),
            },
            FaultTarget::Perform => match plan.transaction {
                0 if self.fresh_head() => (Expect::Failed, Firing::Fires),
                1 if self.fresh_head() => {
                    self.claim();
                    if let Some((id, g)) = self
                        .store
                        .outbox
                        .first()
                        .map(|h| (h.id.clone(), h.generation))
                    {
                        self.record_dispatched(&id, g);
                    }
                    self.head = HeadOutcome::Claimed;
                    (Expect::Failed, Firing::Fires)
                }
                _ => (self.perform(), Firing::Never),
            },
        }
    }
    fn prepare_perform(&self, tc: &TestCase) -> Option<LawCommit> {
        if self.fresh_head() || self.reissue_head().is_some() {
            return self.prepare_perform_with(0, 0);
        }
        self.prepare_perform_with(draw::int(tc, 0, LAW_LAST), draw::any(tc))
    }
    fn prepare_perform_with(&self, n: u8, payload: u8) -> Option<LawCommit> {
        if self.fresh_head() {
            return None;
        }
        if let Some(r) = self.reissue_head() {
            return Some(r);
        }
        let g = self
            .store
            .generations
            .get(&CommandId(format!("c{n}")))
            .map_or(0, |k| k.0.saturating_add(1));
        let consumes = self.store.outbox.first().map(c_res);
        Some(CellCommit {
            consumes,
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
            .store
            .outbox
            .first()
            .filter(|_| after.fresh_head())
            .cloned()?;
        after.dispatch();
        let reissue = after.reissue_head()?;
        after.commit(&reissue).ok()?;
        let second = after.store.outbox.first().cloned()?;
        Some(Exchange {
            prepare,
            reissue,
            first,
            second,
        })
    }
    fn exchanging(&mut self, ex: &Exchange) -> ChainPlan {
        let mut plan = self.dispatch_chain(ex.prepare.as_ref(), Some(&ex.reissue), true);
        for step in ex.tail() {
            self.steps = self.steps.saturating_add(1);
            let exp = if let Some(d) = step {
                self.deliver(&d)
            } else {
                let mut dropped = false;
                self.in_flight.retain(|(c, _, _)| {
                    if !dropped && *c == ex.first {
                        dropped = true;
                        false
                    } else {
                        true
                    }
                });
                Expect::Nothing
            };
            plan.chain.push(exp);
        }
        plan
    }
    fn reinjecting(&self, payload: u8) -> Reinjecting {
        let id = (0..=u8::MAX)
            .find(|n| {
                let oid = law_observed(*n, 0).id;
                !self.store.seen.contains(&oid) || self.store.inbox.iter().any(|o| o.id == oid)
            })
            .unwrap_or_default();
        let consume = CellCommit {
            consumes: Some(law_observed(id, 0).consumed()),
            ..CellCommit::empty()
        };
        Reinjecting {
            id,
            payload,
            consume,
        }
    }
    fn snapshot(&self) -> Snapshot {
        let s = &self.store;
        let (facts, links) = Self::with_model(|m| {
            let f = law_fact_keys()
                .iter()
                .map(|k| Ok(s.load_with(m, k).0))
                .collect();
            let l = (0..LAW_DECLARED_LINKS)
                .map(|n| {
                    Ok(s.links
                        .get(&m.canonical_link(&law_link_key(n)))
                        .cloned()
                        .unwrap_or_default())
                })
                .collect();
            (f, l)
        });
        let prior = self
            .prior_outcomes
            .iter()
            .flatten()
            .map(|(id, g)| (id.clone(), g.iter().copied().collect()))
            .collect();
        Snapshot {
            facts,
            links,
            clock: Ok(self.next_timer()),
            observe: Ok(s.inbox.first().cloned()),
            outbox: s.outbox.clone(),
            timers: s.timers.values().cloned().collect(),
            ledger: s.ledger.clone(),
            executions: s.executions,
            prior_outcomes: prior,
        }
    }
    fn consume_candidates(&self) -> Vec<Option<Consumed>> {
        let mut cs = vec![None, None, None];
        for d in self.store.timers.values() {
            cs.push(Some(d.consumed()));
            cs.push(Some(c_tim(
                d.timer.id.clone(),
                d.incarnation.0.saturating_sub(1),
            )));
        }
        if let Some(h) = self.store.outbox.first() {
            cs.push(Some(c_res(h)));
        }
        cs.extend(self.store.inbox.iter().map(|o| Some(o.consumed())));
        cs.extend([
            Some(c_tim(law_timer_id(LAW_UNIVERSE), 0)),
            Some(Consumed::Result {
                command: CommandId("c-unknown".into()),
                generation: Generation(0),
            }),
            Some(Consumed::Observation {
                id: ObservationId("o-unknown".into()),
            }),
        ]);
        cs
    }
    fn effect(&self, tc: &TestCase) -> LawEff {
        match draw::pick(tc, &[1, 1, 1]) {
            0 => Effect::Perform(law_command(
                draw::int(tc, 0, LAW_LAST),
                draw::int(tc, 0_u64, 2),
                draw::any(tc),
            )),
            1 => {
                let due =
                    LogicalTime::from_millis(self.now.saturating_add(draw::int(tc, 0_u64, 19)));
                Effect::Schedule(Timer {
                    id: law_timer_id(draw::int(tc, 0, LAW_LAST)),
                    due,
                    payload: LawInput::Timer(draw::any(tc)),
                })
            }
            _ => Effect::CancelTimer(law_timer_id(draw::int(tc, 0, LAW_LAST))),
        }
    }
    fn admissible_commit(&self, tc: &TestCase) -> LawCommit {
        let mut cs = vec![None];
        cs.extend(
            self.consume_candidates()
                .into_iter()
                .flatten()
                .filter(|c| self.pending(c))
                .map(Some),
        );
        let consumes = draw::select(tc, &cs);
        let (src, first, step) = (
            draw::int(tc, 0, LAW_LAST),
            draw::int(tc, 0, LAW_LAST),
            draw::int(tc, 1, LAW_LAST),
        );
        let (two, val) = (draw::flag(tc, 0.5), draw::any::<u8>(tc));
        let effects = self.normalize_effects(
            consumes.as_ref(),
            draw::many(tc, 0, 2, |tc| self.effect(tc)),
        );
        let mut targets = vec![first];
        if two {
            targets.push(first.wrapping_add(step) % LAW_UNIVERSE);
        }
        let mut objs = targets.clone();
        objs.push(src);
        objs.sort_unstable();
        objs.dedup();
        let writes = objs
            .into_iter()
            .map(|n| fput(law_key(n), self.version(&law_key(n)), law_values(val)))
            .collect();
        let links = targets
            .into_iter()
            .map(|t| {
                let k = law_link_key(
                    LAW_PAIRS
                        .wrapping_add(t.wrapping_mul(LAW_UNIVERSE))
                        .wrapping_add(src),
                );
                ladd(k.clone(), self.link_version(&k))
            })
            .collect();
        CellCommit {
            consumes,
            writes,
            effects,
            links,
            ..CellCommit::empty()
        }
    }
    fn expectation(&self, tc: &TestCase) -> (FactKey, FactVersion) {
        let n = draw::int(tc, 0, LAW_LAST);
        let exp = if draw::flag(tc, 0.5) {
            self.version(&law_key(n))
        } else {
            FactVersion(draw::int(tc, 0, 2))
        };
        (
            if draw::flag(tc, 0.2) {
                law_alias(n)
            } else {
                law_key(n)
            },
            exp,
        )
    }
    fn generic_commit(&self, tc: &TestCase) -> LawCommit {
        let consumes = draw::select(tc, &self.consume_candidates());
        let reads = draw::many(tc, 0, 1, |tc| {
            let (key, expected) = self.expectation(tc);
            FactExpectation { key, expected }
        });
        let writes = draw::many(tc, 0, 2, |tc| {
            let (key, expected) = self.expectation(tc);
            match draw::maybe(tc, 0.8, draw::any::<u8>) {
                Some(v) => fput(key, expected, law_values(v)),
                None => fdel(key, expected),
            }
        });
        let events = draw::many(tc, 0, 2, draw::any::<u8>);
        let raw_eff = draw::many(tc, 0, 2, |tc| self.effect(tc));
        let links = draw::many(tc, 0, 2, |tc| {
            let n = match draw::pick(tc, &[3, 4, 1]) {
                0 => draw::int(tc, 0, LAW_PAIRS - 1),
                1 => draw::int(tc, LAW_PAIRS, 2 * LAW_PAIRS - 1),
                _ => draw::int(tc, 2 * LAW_PAIRS, LAW_LINKS - 1),
            };
            let k = law_link_key(n);
            let exp = if draw::flag(tc, 0.8) {
                self.link_version(&k)
            } else {
                FactVersion(draw::int(tc, 0, 2))
            };
            if draw::flag(tc, 0.7) {
                ladd(k, exp)
            } else {
                lrem(k, exp)
            }
        });
        let effects = self.normalize_effects(consumes.as_ref(), raw_eff);
        CellCommit {
            consumes,
            reads,
            writes,
            events,
            effects,
            links,
            ..CellCommit::empty()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Swarm {
    ops: [u32; 7],
    faults: [u32; 3],
    network: Option<[u32; 10]>,
}

impl Swarm {
    fn draw(tc: &TestCase, kinds: &'static [FaultKind], network: bool) -> Self {
        let w = || draw::maybe(tc, 0.75, |tc| draw::int(tc, 1_u32, 4)).unwrap_or_default();
        let mut ops = std::array::from_fn(|_| w());
        let [io, crash] = std::array::from_fn(|_| w());
        if ops.iter().all(|&x| x == 0) {
            ops[0] = 1;
        }
        let en = |k, v| if kinds.contains(&k) { v } else { 0 };
        let faults = [
            en(FaultKind::IoError, io),
            en(FaultKind::Crash, crash),
            en(FaultKind::CommitFails, io),
        ];
        let network = network.then(|| std::array::from_fn(|_| draw::int(tc, 1_u32, 4)));
        Self {
            ops,
            faults,
            network,
        }
    }
    fn transition(&self, m: &CellModel, tc: &TestCase) -> CellOp {
        let mut opts: Vec<OptFn<'_>> = vec![
            opt(self.ops[0], |tc| CellOp::Commit(m.generic_commit(tc))),
            opt(self.ops[1], |tc| CellOp::Commit(m.admissible_commit(tc))),
            opt(self.ops[2], |_| CellOp::Perform),
            opt(self.ops[3], |_| CellOp::Observe),
            opt(self.ops[4], |_| CellOp::Clock),
            opt(self.ops[5], |tc| CellOp::Advance(draw::int(tc, 0_u64, 11))),
            opt(self.ops[6], |tc| CellOp::Inject {
                id: draw::int(tc, 0, LAW_UNIVERSE),
                payload: draw::any(tc),
            }),
        ];
        for (w, k) in self.faults.into_iter().zip([
            FaultKind::IoError,
            FaultKind::Crash,
            FaultKind::CommitFails,
        ]) {
            opts.push(opt(w, move |tc| fault_op(m, k, tc)));
        }
        if let Some(mix) = &self.network {
            opts.extend(m.network_options(mix));
        }
        opts.retain(|(w, _)| *w > 0);
        choose(tc, &opts)
    }
}

fn fault_op(m: &CellModel, kind: FaultKind, tc: &TestCase) -> CellOp {
    let stmt = |tc: &TestCase| {
        if draw::pick(tc, &[3, 1]) == 0 {
            draw::int(tc, 0_u8, 15)
        } else {
            draw::any(tc)
        }
    };
    let mk = |tx, at, prepare, target| {
        let plan = FaultPlan {
            kind,
            transaction: tx,
            at_statement: at,
        };
        CellOp::Faulted(Box::new(Faulted {
            plan,
            prepare,
            target,
        }))
    };
    let choices: &[u32] = if m.head == HeadOutcome::Claimed {
        &[1, 1, 1, 1]
    } else {
        &[1, 1]
    };
    match draw::pick(tc, choices) {
        0 => {
            let tx = u8::from(draw::pick(tc, &[4, 1]) != 0);
            let at = stmt(tc);
            let c = if draw::pick(tc, &[1, 1]) == 0 {
                m.admissible_commit(tc)
            } else {
                m.generic_commit(tc)
            };
            mk(tx, at, None, FaultTarget::Commit(Box::new(c)))
        }
        1 => mk(
            draw::int(tc, 0_u8, 1),
            stmt(tc),
            m.prepare_perform(tc),
            FaultTarget::Perform,
        ),
        _ => CellOp::Perform,
    }
}

#[derive(Debug, Clone, Default)]
pub struct CellReference {
    model: CellModel,
    transition: TransitionExpectations,
    authorizations: ReissueAuthorizations,
    swarm: Option<Swarm>,
}

pub struct CellHostMachine<H>(PhantomData<fn() -> H>);

impl<H: SimulatedCell> ReferenceMachine for CellHostMachine<H> {
    type State = CellReference;
    type Transition = CellOp;
    fn init_state(tc: &TestCase) -> CellReference {
        let initial = Self::fresh_reference();
        if H::FAULT_KINDS.is_empty() && !H::NETWORK {
            return initial;
        }
        CellReference {
            swarm: Some(Swarm::draw(tc, H::FAULT_KINDS, H::NETWORK)),
            ..initial
        }
    }
    fn note(state: &CellReference, settings: &Settings) -> Option<String> {
        let seed = settings.effective_seed();
        state
            .swarm
            .as_ref()
            .map(|s| format!("swarm: {s:?}\nseed: {seed} (replay the run with HEGEL_SEED={seed})"))
    }
    fn preconditions(state: &CellReference, op: &CellOp) -> bool {
        let commit = if let CellOp::Commit(c) = op {
            c
        } else if let CellOp::Faulted(f) = op
            && let FaultTarget::Commit(c) = &f.target
        {
            c.as_ref()
        } else {
            return true;
        };
        commit.effects.iter().all(|e| {
            let Effect::Perform(c) = e else { return true };
            state
                .model
                .enqueued_payloads
                .get(&(c.id.clone(), c.generation))
                .is_none_or(|p| *p == c.payload)
        })
    }
    fn transitions(state: &CellReference, tc: &TestCase) -> CellOp {
        if let Some(swarm) = &state.swarm {
            return swarm.transition(&state.model, tc);
        }
        match draw::pick(tc, &[5, 2, 2, 1, 2, 2, 2]) {
            0 => CellOp::Commit(state.model.generic_commit(tc)),
            1 => CellOp::Commit(state.model.admissible_commit(tc)),
            2 => CellOp::Perform,
            3 => CellOp::Observe,
            4 => CellOp::Clock,
            5 => CellOp::Advance(draw::int(tc, 0_u64, 11)),
            _ => CellOp::Inject {
                id: draw::int(tc, 0, LAW_UNIVERSE),
                payload: draw::any(tc),
            },
        }
    }
    fn apply(mut state: CellReference, op: &CellOp) -> CellReference {
        state.transition = TransitionExpectations::default();
        state.authorizations = ReissueAuthorizations::default();
        let m = &mut state.model;
        m.steps = m.steps.saturating_add(1);
        let mut plan = |p: ChainPlan| {
            state.transition.chain = p.chain;
            state.authorizations.prepare = p.auth_prepare;
            state.authorizations.reissue = p.auth_reissue;
            Expect::Nothing
        };
        let expected = match op {
            CellOp::Commit(c) => {
                if m.reissue_target(c).is_some() && m.clone().commit(c).is_ok() {
                    state.authorizations.commit = m.authorize_if_needed(c);
                }
                Expect::Commit(m.commit(c))
            }
            CellOp::Perform => m.perform(),
            CellOp::Observe => Expect::Observe(m.store.inbox.first().cloned()),
            CellOp::Clock => Expect::Clock(m.next_timer()),
            CellOp::Advance(ms) => {
                m.now = m.now.saturating_add(*ms);
                Expect::Nothing
            }
            CellOp::Inject { id, payload } => m.inject(*id, *payload),
            CellOp::Dispatch(d) => {
                plan(m.dispatch_chain(d.prepare.as_ref(), d.reissue.as_ref(), false))
            }
            CellOp::Exchange(e) => plan(m.exchanging(e)),
            CellOp::Reinject(r) => {
                let (i1, i2, cm, i3) = (
                    m.inject(r.id, r.payload),
                    m.inject(r.id, r.payload),
                    Expect::Commit(m.commit(&r.consume)),
                    m.inject(r.id, r.payload),
                );
                state.transition.chain = vec![i1, i2, cm, i3];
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
                state.transition.prepared = f.prepare.as_ref().map(|c| {
                    state.authorizations.prepare = m.authorize_if_needed(c);
                    Expect::Commit(m.commit(c))
                });
                let (exp, firing) = m.faulted(&f.target, f.plan);
                state.transition.fault = Some(ArmedFault {
                    plan: f.plan,
                    firing,
                });
                exp
            }
        };
        state.transition.expected = Some(expected);
        state
    }
}

fn snapshot<H: SimulatedCell>(h: &mut H) -> Snapshot {
    let e = |x: H::Error| x.to_string();
    let facts = law_fact_keys()
        .iter()
        .map(|k| h.load(k).map_err(e))
        .collect();
    let links = (0..LAW_DECLARED_LINKS)
        .map(|n| h.load_link(&law_link_key(n)).map_err(e))
        .collect();
    let prior = if H::TRACKS_LATE_OUTCOMES {
        h.sim_prior_outcomes()
    } else {
        Vec::new()
    };
    Snapshot {
        facts,
        links,
        clock: h.clock().map_err(e),
        observe: h.observe().map_err(e),
        outbox: h.sim_outbox(),
        timers: h.sim_timers(),
        ledger: h.sim_ledger(),
        executions: h.sim_executions(),
        prior_outcomes: prior,
    }
}

impl<H: SimulatedCell> CellHostMachine<H> {
    fn fresh_reference() -> CellReference {
        let model = CellModel {
            commits_perform_claims: H::COMMITS_PERFORM_CLAIMS,
            prior_outcomes: H::TRACKS_LATE_OUTCOMES.then(BTreeMap::new),
            unknown: H::CHECKS_LINK_LINEAGE.then(BTreeMap::new),
            ..CellModel::default()
        };
        CellReference {
            model,
            ..CellReference::default()
        }
    }
    fn construction_case() -> Vec<CellOp> {
        let (mut r, mut ops) = (Self::fresh_reference(), Vec::new());
        let mut push = |op: CellOp, r: &mut CellReference| {
            *r = <Self as ReferenceMachine>::apply(std::mem::take(r), &op);
            ops.push(op);
        };
        for (n, kind) in (0_u8..).zip(H::FAULT_KINDS) {
            let prepare = r.model.prepare_perform_with(n % LAW_UNIVERSE, n);
            let plan = FaultPlan {
                kind: *kind,
                transaction: 0,
                at_statement: 0,
            };
            push(
                CellOp::Faulted(Box::new(Faulted {
                    plan,
                    prepare,
                    target: FaultTarget::Perform,
                })),
                &mut r,
            );
        }
        if let Some(ex) = r.model.exchange(0, 1) {
            push(CellOp::Exchange(Box::new(ex)), &mut r);
        }
        ops.push(CellOp::Reinject(Box::new(r.model.reinjecting(2))));
        ops
    }
    fn refines(mut host: H, reference: &CellReference) -> H {
        assert_eq!(
            snapshot(&mut host),
            reference.model.snapshot(),
            "host state does not refine the cell model"
        );
        host
    }
}

pub const OVERRIDE_BASE: &str = "override.Base";
pub const OVERRIDE_CHILD: &str = "override.Child";

#[must_use]
pub fn override_object_types() -> Vec<ObjectTypeDef> {
    vec![
        mk_ot(
            OVERRIDE_BASE,
            None,
            vec![mk_link(LAW_OWNER, OVERRIDE_BASE, Multiplicity::Many)],
        ),
        mk_ot(
            OVERRIDE_CHILD,
            Some(OVERRIDE_BASE),
            vec![mk_link(LAW_OWNER, OVERRIDE_CHILD, Multiplicity::One)],
        ),
    ]
}

pub fn check_link_override<H: CellHost>(cell: &mut H)
where
    H::Error: std::fmt::Debug,
{
    let objs = [
        (OVERRIDE_CHILD, "s"),
        (OVERRIDE_BASE, "t"),
        (OVERRIDE_CHILD, "u"),
        (OVERRIDE_CHILD, "v"),
        (OVERRIDE_BASE, "b"),
    ];
    let writes = objs
        .into_iter()
        .map(|(ty, id)| fput(FactKey::new(ty, id), FactVersion::ABSENT, JsonObject::new()))
        .collect();
    let created = cell.commit(CellCommit {
        writes,
        ..CellCommit::empty()
    });
    assert!(created.is_ok(), "creates the objects: {created:?}");
    let key = |s: &str, d: &str| {
        LinkKey::new(
            FactKey::new(OVERRIDE_BASE, s),
            LAW_OWNER,
            FactKey::new(OVERRIDE_BASE, d),
        )
    };
    let apply = |cell: &mut H, pairs: &[(&str, &str)]| {
        let links = pairs
            .iter()
            .map(|&(s, d)| ladd(key(s, d), FactVersion::ABSENT))
            .collect();
        cell.commit(CellCommit {
            links,
            ..CellCommit::empty()
        })
        .map(|_| ())
        .map_err(|e| e.code())
    };
    assert_eq!(apply(cell, &[("s", "t")]), Err("commit.link_target"));
    assert_eq!(
        apply(cell, &[("s", "u"), ("s", "v")]),
        Err("commit.link_cardinality")
    );
    assert_eq!(apply(cell, &[("s", "u")]), Ok(()));
    assert_eq!(apply(cell, &[("b", "t"), ("b", "u")]), Ok(()));
    for (s, d, present) in [
        ("s", "t", false),
        ("s", "v", false),
        ("s", "u", true),
        ("b", "t", true),
        ("b", "u", true),
    ] {
        assert_eq!(
            cell.load_link(&key(s, d)).map(|v| v.values.is_some()).ok(),
            Some(present),
            "link {s}->{d}"
        );
    }
}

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
            "a host that injects faults must commit perform claims (law 6)"
        );
        assert!(
            !H::NETWORK || H::COMMITS_PERFORM_CLAIMS,
            "a host behind a network must commit perform claims (law 7)"
        );
    }
    coverage::reset();
    if H::NETWORK {
        let transitions = CellHostMachine::<H>::construction_case();
        if let Err(reason) = run_sequence::<H>(transitions.clone()) {
            coverage::take();
            return Err(Failure {
                reason: format!("construction case: {reason}"),
                transitions,
            });
        }
    }
    let result = run_machine::<CellHostMachine<H>>(settings);
    let counts = coverage::take();
    result.map(|()| counts)
}
pub fn run_cell_host_sequence<H: SimulatedCell>(transitions: Vec<CellOp>) -> Result<(), String> {
    run_sequence::<H>(transitions)
}
fn run_sequence<H: SimulatedCell>(transitions: Vec<CellOp>) -> Result<(), String> {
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
