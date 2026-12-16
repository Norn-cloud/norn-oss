#![doc = " Flanagan-Godefroid Source-DPOR scheduler over `CellCommit` read/write footprints."]
#![doc = ""]
#![doc = " Uses Mazurkiewicz trace independence (`Footprint::conflicts`) with vector-clock"]
#![doc = " happens-before race detection, source backtrack sets, and sleep sets to explore"]
#![doc = " one representative execution per equivalence class while remaining bounded and"]
#![doc = " strictly deterministic."]

use std::collections::BTreeSet;

use norn_kernel::{CellCommit, CommitModel, Consumed, Effect, FactKey};

#[doc = " Default world key used when extracting a [`Footprint`] from a [`CellCommit`]."]
pub const MAIN_WORLD_KEY: &str = "main";

#[doc = " Object identity within a world: `(canonical_root_type, object_id)`."]
#[doc = ""]
#[doc = " With a [`CommitModel`], `canonical_root_type` is `Some(root_type)` matching"]
#[doc = " [`CommitModel::canonical`]; without model hierarchy info it is `None` so"]
#[doc = " subtypes and supertypes sharing `object_id` conservatively conflict."]
pub type ObjectIdentity = (Option<String>, String);

#[doc = " `(world, object_identity)` key for object-level conflict tracking."]
pub type FactFootprintKey = (String, ObjectIdentity);

#[doc = " `(world, source_identity, link_name, target_identity)` key for point link conflict tracking."]
pub type LinkFootprintKey = (String, ObjectIdentity, String, ObjectIdentity);

#[doc = " `(world, endpoint_identity, link_name)` key for directional link adjacency tracking."]
pub type LinkAdjacencyKey = (String, ObjectIdentity, String);

#[doc = " Read/write resource footprint of a single scheduled step."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Footprint {
    #[doc = " Object keys read without mutating (e.g. `FactExpectation` and link endpoint checks)."]
    pub read_facts: BTreeSet<FactFootprintKey>,
    #[doc = " Object keys mutated (e.g. `FactWrite` / `FactMutation`)."]
    pub write_facts: BTreeSet<FactFootprintKey>,
    #[doc = " Point links read (members of `LinkReadExpectation`)."]
    pub read_links: BTreeSet<LinkFootprintKey>,
    #[doc = " Outgoing link adjacency sets guarded against phantom adds/removes."]
    pub read_link_adjacencies: BTreeSet<LinkAdjacencyKey>,
    #[doc = " Outgoing link adjacency slots mutated (`to: one`, required, and adjacency reads)."]
    pub write_link_adjacencies: BTreeSet<LinkAdjacencyKey>,
    #[doc = " Incoming link adjacency slots mutated (`from: one` cardinality checks)."]
    pub write_link_incoming: BTreeSet<LinkAdjacencyKey>,
    #[doc = " Model-free link writes are also barriers because existing paths can close a cycle."]
    #[doc = " Point links mutated (`LinkWrite` / `LinkMutation`)."]
    pub write_links: BTreeSet<LinkFootprintKey>,
    #[doc = " Timers read/observed without mutating."]
    pub read_timers: BTreeSet<String>,
    #[doc = " Timers scheduled, cancelled, or consumed."]
    pub write_timers: BTreeSet<String>,
    #[doc = " Commands read without mutating."]
    pub read_commands: BTreeSet<String>,
    #[doc = " Commands enqueued or whose results are consumed."]
    pub write_commands: BTreeSet<String>,
    #[doc = " Idempotency keys and observation identities claimed by the step."]
    pub idempotency_keys: BTreeSet<String>,
    #[doc = " Conservative barrier that conflicts with every other step."]
    pub global_barrier: bool,
}

impl Footprint {
    #[doc = " An empty footprint that commutes with every non-barrier step."]
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[doc = " A conservative global barrier that conflicts with every step."]
    #[must_use]
    pub fn global_barrier() -> Self {
        Self {
            global_barrier: true,
            ..Self::default()
        }
    }

    #[doc = " Records a conservative object read in [`MAIN_WORLD_KEY`]."]
    #[must_use]
    pub fn with_read_fact(mut self, object_id: impl Into<String>) -> Self {
        self.read_facts
            .insert((MAIN_WORLD_KEY.to_owned(), (None, object_id.into())));
        self
    }

    #[doc = " Records a conservative object write in [`MAIN_WORLD_KEY`]."]
    #[must_use]
    pub fn with_write_fact(mut self, object_id: impl Into<String>) -> Self {
        self.write_facts
            .insert((MAIN_WORLD_KEY.to_owned(), (None, object_id.into())));
        self
    }

    #[doc = " Returns `true` iff `self` and `other` are dependent (cannot safely commute)."]
    #[must_use]
    pub fn conflicts(&self, other: &Self) -> bool {
        let (a, b) = (self, other);
        let feq = |x: &FactFootprintKey, y: &FactFootprintKey| x.0 == y.0 && id_eq(&x.1, &y.1);
        let leq = |x: &LinkFootprintKey, y: &LinkFootprintKey| {
            x.0 == y.0 && x.2 == y.2 && id_eq(&x.1, &y.1) && id_eq(&x.3, &y.3)
        };
        let aeq = |x: &LinkAdjacencyKey, y: &LinkAdjacencyKey| {
            x.0 == y.0 && x.2 == y.2 && id_eq(&x.1, &y.1)
        };
        a.global_barrier
            || b.global_barrier
            || rw_by(
                (&a.read_facts, &a.write_facts),
                (&b.read_facts, &b.write_facts),
                feq,
            )
            || rw_by(
                (&a.read_links, &a.write_links),
                (&b.read_links, &b.write_links),
                leq,
            )
            || rw_by(
                (&a.read_link_adjacencies, &a.write_link_adjacencies),
                (&b.read_link_adjacencies, &b.write_link_adjacencies),
                aeq,
            )
            || overlap_by(&a.write_link_incoming, &b.write_link_incoming, aeq)
            || adj_write_links(&a.read_link_adjacencies, &b.write_links)
            || adj_write_links(&b.read_link_adjacencies, &a.write_links)
            || rw_exact(
                (&a.read_timers, &a.write_timers),
                (&b.read_timers, &b.write_timers),
            )
            || rw_exact(
                (&a.read_commands, &a.write_commands),
                (&b.read_commands, &b.write_commands),
            )
            || !a.idempotency_keys.is_disjoint(&b.idempotency_keys)
    }
}

fn id_eq(a: &ObjectIdentity, b: &ObjectIdentity) -> bool {
    a.1 == b.1 && (a.0.is_none() || b.0.is_none() || a.0 == b.0)
}

fn overlap_by<K: Ord>(a: &BTreeSet<K>, b: &BTreeSet<K>, eq: impl Fn(&K, &K) -> bool) -> bool {
    !a.is_empty()
        && !b.is_empty()
        && (!a.is_disjoint(b) || a.iter().any(|x| b.iter().any(|y| eq(x, y))))
}

fn rw_by<K: Ord>(
    a: (&BTreeSet<K>, &BTreeSet<K>),
    b: (&BTreeSet<K>, &BTreeSet<K>),
    eq: impl Fn(&K, &K) -> bool,
) -> bool {
    overlap_by(a.1, b.1, &eq) || overlap_by(a.0, b.1, &eq) || overlap_by(a.1, b.0, &eq)
}

fn rw_exact<K: Ord>(a: (&BTreeSet<K>, &BTreeSet<K>), b: (&BTreeSet<K>, &BTreeSet<K>)) -> bool {
    !a.1.is_disjoint(b.1) || !a.0.is_disjoint(b.1) || !a.1.is_disjoint(b.0)
}

fn adj_write_links(adj: &BTreeSet<LinkAdjacencyKey>, writes: &BTreeSet<LinkFootprintKey>) -> bool {
    !adj.is_empty()
        && !writes.is_empty()
        && writes.iter().any(|(w, src, l, _)| {
            adj.iter()
                .any(|(aw, asrc, al)| aw == w && al == l && id_eq(asrc, src))
        })
}

fn obj_id(model: Option<CommitModel<'_, '_>>, key: &FactKey) -> ObjectIdentity {
    model.map_or_else(
        || (None, key.key.clone()),
        |m| {
            let c = m.canonical(key);
            (Some(c.object_type.as_str().to_owned()), c.key)
        },
    )
}

#[doc = " Extracts the conservative read/write [`Footprint`] of `commit` in [`MAIN_WORLD_KEY`]."]
#[must_use]
pub fn footprint_of_commit<E, C, O>(commit: &CellCommit<E, C, O>) -> Footprint {
    extract_footprint(MAIN_WORLD_KEY, None, commit)
}

#[doc = " Extracts the conservative read/write [`Footprint`] of `commit` scoped to `world`."]
#[must_use]
pub fn footprint_of_commit_in_world<E, C, O>(
    world: &str,
    commit: &CellCommit<E, C, O>,
) -> Footprint {
    extract_footprint(world, None, commit)
}

#[doc = " Extracts a model-aware canonical [`Footprint`] of `commit` in [`MAIN_WORLD_KEY`]."]
#[must_use]
pub fn footprint_of_commit_with_model<E, C, O>(
    model: CommitModel<'_, '_>,
    commit: &CellCommit<E, C, O>,
) -> Footprint {
    extract_footprint(MAIN_WORLD_KEY, Some(model), commit)
}

#[doc = " Extracts a model-aware canonical [`Footprint`] of `commit` scoped to `world`."]
#[must_use]
pub fn footprint_of_commit_in_world_with_model<E, C, O>(
    world: &str,
    model: CommitModel<'_, '_>,
    commit: &CellCommit<E, C, O>,
) -> Footprint {
    extract_footprint(world, Some(model), commit)
}

fn extract_footprint<E, C, O>(
    world: &str,
    model: Option<CommitModel<'_, '_>>,
    commit: &CellCommit<E, C, O>,
) -> Footprint {
    let mut fp = Footprint::empty();
    for read in &commit.reads {
        fp.read_facts
            .insert((world.to_owned(), obj_id(model, &read.key)));
    }
    for write in &commit.writes {
        fp.write_facts
            .insert((world.to_owned(), obj_id(model, &write.key)));
    }
    for lr in &commit.link_reads {
        fp.read_link_adjacencies.insert((
            world.to_owned(),
            obj_id(model, &lr.source),
            lr.link.clone(),
        ));
        for target in &lr.targets {
            fp.read_links.insert((
                world.to_owned(),
                obj_id(model, &target.key.source),
                target.key.link.clone(),
                obj_id(model, &target.key.target),
            ));
        }
    }
    for lw in &commit.links {
        let (src, dst) = (obj_id(model, &lw.key.source), obj_id(model, &lw.key.target));
        fp.read_facts.insert((world.to_owned(), src.clone()));
        fp.read_facts.insert((world.to_owned(), dst.clone()));
        fp.write_links.insert((
            world.to_owned(),
            src.clone(),
            lw.key.link.clone(),
            dst.clone(),
        ));
        fp.write_link_adjacencies
            .insert((world.to_owned(), src, lw.key.link.clone()));
        fp.write_link_incoming
            .insert((world.to_owned(), dst, lw.key.link.clone()));
        if model.is_none_or(|m| {
            m.link(&lw.key.source.object_type, &lw.key.link)
                .is_none_or(|l| l.acyclic)
        }) {
            fp.global_barrier = true;
        }
    }
    if !commit.predicate_reads.is_empty() {
        fp.global_barrier = true;
    }
    for effect in &commit.effects {
        match effect {
            Effect::Perform(cmd) => {
                fp.write_commands.insert(cmd.id.0.clone());
                fp.idempotency_keys.insert(cmd.idempotency_key.0.clone());
            }
            Effect::Schedule(timer) => {
                fp.write_timers.insert(timer.id.0.clone());
            }
            Effect::CancelTimer(timer_id) => {
                fp.write_timers.insert(timer_id.0.clone());
            }
        }
    }
    match &commit.consumes {
        Some(Consumed::Timer { id, .. }) => {
            fp.write_timers.insert(id.0.clone());
        }
        Some(Consumed::Result { command, .. }) => {
            fp.write_commands.insert(command.0.clone());
        }
        Some(Consumed::Observation { id }) => {
            fp.idempotency_keys.insert(format!("obs:{}", id.0));
        }
        None => {}
    }
    fp
}

#[doc = " One scheduled step belonging to an actor, pairing its [`Footprint`] with payload `S`."]
#[derive(Debug, Clone)]
pub struct DporStep<S> {
    #[doc = " Resource footprint used for independence and race detection."]
    pub footprint: Footprint,
    #[doc = " Caller-defined payload executed when this step is scheduled."]
    pub payload: S,
}

impl<S> DporStep<S> {
    #[doc = " Pairs an explicit [`Footprint`] with `payload`."]
    #[must_use]
    pub const fn new(footprint: Footprint, payload: S) -> Self {
        Self { footprint, payload }
    }
}

impl<E, C, O> DporStep<CellCommit<E, C, O>> {
    #[doc = " Builds a step whose conservative [`Footprint`] is derived from `commit`."]
    #[must_use]
    pub fn from_commit(commit: CellCommit<E, C, O>) -> Self {
        Self {
            footprint: footprint_of_commit(&commit),
            payload: commit,
        }
    }

    #[doc = " Builds a step whose model-aware canonical [`Footprint`] is derived from `commit`."]
    #[must_use]
    pub fn from_commit_with_model(model: CommitModel<'_, '_>, commit: CellCommit<E, C, O>) -> Self {
        Self {
            footprint: footprint_of_commit_with_model(model, &commit),
            payload: commit,
        }
    }
}

#[doc = " Summary of one [`DporExplorer::explore`] run."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DporReport<T> {
    #[doc = " Number of complete Mazurkiewicz trace representatives executed."]
    pub traces_explored: usize,
    #[doc = " Total interleavings naive enumeration would visit (saturating `u128`)."]
    pub total_naive_interleavings: u128,
    #[doc = " Total reversible happens-before races detected during exploration."]
    pub races_detected: usize,
    #[doc = " Total new backtrack entries added due to detected races."]
    pub backtrack_points: usize,
    #[doc = " True if exploration stopped early at `max_traces` with remaining work."]
    pub truncated: bool,
    #[doc = " Outcomes returned by the caller callback, one per explored trace."]
    pub outcomes: Vec<T>,
}

#[doc = " Bounded, deterministic Flanagan-Godefroid Source-DPOR explorer with sleep sets."]
#[derive(Debug, Clone, Copy)]
pub struct DporExplorer {
    max_traces: usize,
}

impl Default for DporExplorer {
    fn default() -> Self {
        Self { max_traces: 1_024 }
    }
}

impl DporExplorer {
    #[doc = " Creates an explorer capped at `max_traces` complete schedules."]
    #[must_use]
    pub const fn new(max_traces: usize) -> Self {
        Self { max_traces }
    }

    #[doc = " Explores Mazurkiewicz equivalence classes of `actors`, invoking `run_trace`"]
    #[doc = " with each complete schedule as `(actor_index, step_index)` pairs."]
    #[must_use]
    pub fn explore<S, T>(
        &self,
        actors: &[Vec<DporStep<S>>],
        mut run_trace: impl FnMut(&[(usize, usize)]) -> T,
    ) -> DporReport<T> {
        let lengths: Vec<usize> = actors.iter().map(Vec::len).collect();
        let total_naive_interleavings = naive_interleavings(&lengths);
        let mut state = SearchState {
            max_traces: self.max_traces,
            pc: vec![0_usize; actors.len()],
            trace: Vec::new(),
            frames: vec![Frame::default()],
            races_detected: 0,
            backtrack_points: 0,
            traces_explored: 0,
            truncated: false,
            outcomes: Vec::new(),
        };
        state.explore_depth(actors, 0, &mut run_trace);
        DporReport {
            traces_explored: state.traces_explored,
            total_naive_interleavings,
            races_detected: state.races_detected,
            backtrack_points: state.backtrack_points,
            truncated: state.truncated,
            outcomes: state.outcomes,
        }
    }
}

#[derive(Default)]
struct Frame {
    backtrack: BTreeSet<usize>,
    done: BTreeSet<usize>,
    sleep: BTreeSet<usize>,
}

struct TraceEvent<'a> {
    actor: usize,
    step: usize,
    footprint: &'a Footprint,
    clock: Vec<usize>,
}

struct SearchState<'a, T> {
    max_traces: usize,
    pc: Vec<usize>,
    trace: Vec<TraceEvent<'a>>,
    frames: Vec<Frame>,
    races_detected: usize,
    backtrack_points: usize,
    traces_explored: usize,
    truncated: bool,
    outcomes: Vec<T>,
}

impl<'a, T> SearchState<'a, T> {
    fn next_fp<S>(&self, actors: &'a [Vec<DporStep<S>>], actor: usize) -> Option<&'a Footprint> {
        actors
            .get(actor)?
            .get(*self.pc.get(actor)?)
            .map(|step| &step.footprint)
    }

    fn actor_last_clock(&self, actor: usize, actor_count: usize) -> Vec<usize> {
        self.trace
            .iter()
            .rev()
            .find(|ev| ev.actor == actor)
            .map_or_else(|| vec![0_usize; actor_count], |ev| ev.clock.clone())
    }

    fn happens_before(&self, earlier_idx: usize, later_idx: usize) -> bool {
        let (Some(earlier), Some(later)) = (self.trace.get(earlier_idx), self.trace.get(later_idx))
        else {
            return false;
        };
        later.clock.get(earlier.actor).copied().unwrap_or(0) >= earlier_idx.saturating_add(1)
    }

    fn race_initials(&self, first: usize, second: usize) -> BTreeSet<usize> {
        let mut v_indices: Vec<usize> = (first.saturating_add(1)..second)
            .filter(|&j| !self.happens_before(first, j))
            .collect();
        v_indices.push(second);
        let mut initials = BTreeSet::new();
        for (pos, &idx) in v_indices.iter().enumerate() {
            let has_pred = v_indices
                .get(..pos)
                .is_some_and(|pre| pre.iter().any(|&prev| self.happens_before(prev, idx)));
            if !has_pred && let Some(ev) = self.trace.get(idx) {
                initials.insert(ev.actor);
            }
        }
        initials
    }

    fn detect_races_on_trace(&mut self) {
        for k in 0..self.trace.len() {
            let Some(ev_k) = self.trace.get(k) else {
                continue;
            };
            let (actor_k, fp_k) = (ev_k.actor, ev_k.footprint);
            for i in (0..k).rev() {
                let Some(ev_i) = self.trace.get(i) else {
                    continue;
                };
                if ev_i.actor == actor_k || !ev_i.footprint.conflicts(fp_k) {
                    continue;
                }
                if (i.saturating_add(1)..k)
                    .any(|m| self.happens_before(i, m) && self.happens_before(m, k))
                {
                    continue;
                }
                self.races_detected = self.races_detected.saturating_add(1);
                let initials = self.race_initials(i, k);
                if let Some(frame_i) = self.frames.get_mut(i)
                    && initials.is_disjoint(&frame_i.backtrack)
                    && initials.is_disjoint(&frame_i.sleep)
                    && let Some(&actor_id) = initials.iter().next()
                    && frame_i.backtrack.insert(actor_id)
                {
                    self.backtrack_points = self.backtrack_points.saturating_add(1);
                }
            }
        }
    }

    fn push_event(&mut self, actor: usize, step: usize, footprint: &'a Footprint, n: usize) {
        let mut clock = self.actor_last_clock(actor, n);
        for prev in &self.trace {
            if prev.footprint.conflicts(footprint) {
                for (dst, src) in clock.iter_mut().zip(&prev.clock) {
                    *dst = (*dst).max(*src);
                }
            }
        }
        let pos = self.trace.len().saturating_add(1);
        if let Some(slot) = clock.get_mut(actor) {
            *slot = pos;
        }
        self.trace.push(TraceEvent {
            actor,
            step,
            footprint,
            clock,
        });
    }

    fn explore_depth<S>(
        &mut self,
        actors: &'a [Vec<DporStep<S>>],
        depth: usize,
        run_trace: &mut impl FnMut(&[(usize, usize)]) -> T,
    ) {
        let enabled: Vec<usize> = (0..actors.len())
            .filter(|&p| self.next_fp(actors, p).is_some())
            .collect();
        if enabled.is_empty() {
            if self.traces_explored >= self.max_traces {
                self.truncated = true;
                return;
            }
            self.detect_races_on_trace();
            let sched: Vec<(usize, usize)> =
                self.trace.iter().map(|ev| (ev.actor, ev.step)).collect();
            self.outcomes.push(run_trace(&sched));
            self.traces_explored = self.traces_explored.saturating_add(1);
            return;
        }
        let Some(first) = self
            .frames
            .get(depth)
            .and_then(|f| enabled.iter().copied().find(|p| !f.sleep.contains(p)))
        else {
            return;
        };
        if let Some(frame) = self.frames.get_mut(depth) {
            frame.backtrack.insert(first);
        }
        while let Some(p) = self.frames.get(depth).and_then(|f| {
            f.backtrack.iter().copied().find(|p| {
                !f.done.contains(p) && !f.sleep.contains(p) && self.next_fp(actors, *p).is_some()
            })
        }) {
            if self.traces_explored >= self.max_traces {
                self.truncated = true;
                break;
            }
            let Some(fp_p) = self.next_fp(actors, p) else {
                break;
            };
            let step_idx = self.pc.get(p).copied().unwrap_or(0);
            let child_sleep: BTreeSet<usize> = self.frames.get(depth).map_or_default(|f| {
                f.sleep
                    .iter()
                    .copied()
                    .filter(|&q| {
                        self.next_fp(actors, q)
                            .is_some_and(|fp_q| !fp_p.conflicts(fp_q))
                    })
                    .collect()
            });
            self.push_event(p, step_idx, fp_p, actors.len());
            if let Some(slot) = self.pc.get_mut(p) {
                *slot = slot.saturating_add(1);
            }
            self.frames.push(Frame {
                sleep: child_sleep,
                ..Frame::default()
            });
            self.explore_depth(actors, depth.saturating_add(1), run_trace);
            self.frames.pop();
            if let Some(slot) = self.pc.get_mut(p) {
                *slot = slot.saturating_sub(1);
            }
            self.trace.pop();
            if let Some(frame) = self.frames.get_mut(depth) {
                frame.done.insert(p);
                frame.sleep.insert(p);
            }
        }
    }
}

fn naive_interleavings(lengths: &[usize]) -> u128 {
    let (mut total, mut prefix) = (1_u128, 0_u128);
    for &len in lengths {
        let len_u128 = u128::try_from(len).unwrap_or(u128::MAX);
        prefix = prefix.saturating_add(len_u128);
        total = total.saturating_mul(binomial_u128(prefix, len_u128));
    }
    total
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let Some(rem) = a.checked_rem(b) else {
            break;
        };
        (a, b) = (b, rem);
    }
    a
}

fn binomial_u128(n: u128, k: u128) -> u128 {
    let k = k.min(n.saturating_sub(k));
    let (mut acc, mut i) = (1_u128, 0_u128);
    while i < k {
        let (raw_num, raw_den) = (n.saturating_sub(i), i.saturating_add(1));
        let g1 = gcd_u128(raw_num, raw_den);
        let (num, den1) = (
            raw_num.checked_div(g1).unwrap_or(raw_num),
            raw_den.checked_div(g1).unwrap_or(raw_den),
        );
        let g2 = gcd_u128(acc, den1);
        let (acc_div, den) = (
            acc.checked_div(g2).unwrap_or(acc),
            den1.checked_div(g2).unwrap_or(den1),
        );
        let Some(next) = acc_div.checked_mul(num) else {
            return u128::MAX;
        };
        acc = next.checked_div(den).unwrap_or(u128::MAX);
        i = raw_den;
    }
    acc
}
