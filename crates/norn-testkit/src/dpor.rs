//! Flanagan-Godefroid Source-DPOR scheduler over `CellCommit` read/write footprints.

use std::collections::BTreeSet;

use norn_kernel::{CellCommit, CommitModel, Consumed, Effect, FactKey};

/// Default world key used when extracting a [`Footprint`] from a [`CellCommit`].
pub const MAIN_WORLD_KEY: &str = "main";

/// Object identity within a world: `(canonical_root_type, object_id)`.
pub type ObjectIdentity = (Option<String>, String);
/// `(world, object_identity)` key for object-level conflict tracking.
pub type FactFootprintKey = (String, ObjectIdentity);
/// `(world, source_identity, link_name, target_identity)` key for point link conflict tracking.
pub type LinkFootprintKey = (String, ObjectIdentity, String, ObjectIdentity);
/// `(world, endpoint_identity, link_name)` key for directional link adjacency tracking.
pub type LinkAdjacencyKey = (String, ObjectIdentity, String);

/// Read/write resource footprint of a single scheduled step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Footprint {
    pub read_facts: BTreeSet<FactFootprintKey>,
    pub write_facts: BTreeSet<FactFootprintKey>,
    pub read_links: BTreeSet<LinkFootprintKey>,
    pub read_link_adjacencies: BTreeSet<LinkAdjacencyKey>,
    pub write_link_adjacencies: BTreeSet<LinkAdjacencyKey>,
    pub write_link_incoming: BTreeSet<LinkAdjacencyKey>,
    pub write_links: BTreeSet<LinkFootprintKey>,
    pub read_timers: BTreeSet<String>,
    pub write_timers: BTreeSet<String>,
    pub read_commands: BTreeSet<String>,
    pub write_commands: BTreeSet<String>,
    pub idempotency_keys: BTreeSet<String>,
    pub global_barrier: bool,
}

impl Footprint {
    /// An empty footprint that commutes with every non-barrier step.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// A conservative global barrier that conflicts with every step.
    #[must_use]
    pub fn global_barrier() -> Self {
        Self {
            global_barrier: true,
            ..Self::default()
        }
    }

    /// Records a conservative object read in [`MAIN_WORLD_KEY`].
    #[must_use]
    pub fn with_read_fact(mut self, object_id: impl Into<String>) -> Self {
        self.read_facts
            .insert((MAIN_WORLD_KEY.to_owned(), (None, object_id.into())));
        self
    }

    /// Records a conservative object write in [`MAIN_WORLD_KEY`].
    #[must_use]
    pub fn with_write_fact(mut self, object_id: impl Into<String>) -> Self {
        self.write_facts
            .insert((MAIN_WORLD_KEY.to_owned(), (None, object_id.into())));
        self
    }

    /// Returns `true` iff `self` and `other` are dependent (cannot safely commute).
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
        && writes.iter().any(|(w, s, l, _)| {
            adj.iter()
                .any(|(aw, asrc, al)| aw == w && al == l && id_eq(asrc, s))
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

#[must_use]
pub fn footprint_of_commit<E, C, O>(commit: &CellCommit<E, C, O>) -> Footprint {
    extract_footprint(MAIN_WORLD_KEY, None, commit)
}
#[must_use]
pub fn footprint_of_commit_in_world<E, C, O>(
    world: &str,
    commit: &CellCommit<E, C, O>,
) -> Footprint {
    extract_footprint(world, None, commit)
}
#[must_use]
pub fn footprint_of_commit_with_model<E, C, O>(
    model: CommitModel<'_, '_>,
    commit: &CellCommit<E, C, O>,
) -> Footprint {
    extract_footprint(MAIN_WORLD_KEY, Some(model), commit)
}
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
    let w = world.to_owned();
    fp.read_facts.extend(
        commit
            .reads
            .iter()
            .map(|r| (w.clone(), obj_id(model, &r.key))),
    );
    fp.write_facts.extend(
        commit
            .writes
            .iter()
            .map(|wr| (w.clone(), obj_id(model, &wr.key))),
    );
    for lr in &commit.link_reads {
        fp.read_link_adjacencies
            .insert((w.clone(), obj_id(model, &lr.source), lr.link.clone()));
        for t in &lr.targets {
            fp.read_links.insert((
                w.clone(),
                obj_id(model, &t.key.source),
                t.key.link.clone(),
                obj_id(model, &t.key.target),
            ));
        }
    }
    for lw in &commit.links {
        let (src, dst) = (obj_id(model, &lw.key.source), obj_id(model, &lw.key.target));
        fp.read_facts.insert((w.clone(), src.clone()));
        fp.read_facts.insert((w.clone(), dst.clone()));
        fp.write_links
            .insert((w.clone(), src.clone(), lw.key.link.clone(), dst.clone()));
        fp.write_link_adjacencies
            .insert((w.clone(), src, lw.key.link.clone()));
        fp.write_link_incoming
            .insert((w.clone(), dst, lw.key.link.clone()));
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
    for eff in &commit.effects {
        match eff {
            Effect::Perform(cmd) => {
                fp.write_commands.insert(cmd.id.0.clone());
                fp.idempotency_keys.insert(cmd.idempotency_key.0.clone());
            }
            Effect::Schedule(timer) => {
                fp.write_timers.insert(timer.id.0.clone());
            }
            Effect::CancelTimer(id) => {
                fp.write_timers.insert(id.0.clone());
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

/// One scheduled step belonging to an actor, pairing its [`Footprint`] with payload `S`.
#[derive(Debug, Clone)]
pub struct DporStep<S> {
    pub footprint: Footprint,
    pub payload: S,
}

impl<S> DporStep<S> {
    #[must_use]
    pub const fn new(footprint: Footprint, payload: S) -> Self {
        Self { footprint, payload }
    }
}

impl<E, C, O> DporStep<CellCommit<E, C, O>> {
    #[must_use]
    pub fn from_commit(commit: CellCommit<E, C, O>) -> Self {
        Self {
            footprint: footprint_of_commit(&commit),
            payload: commit,
        }
    }
    #[must_use]
    pub fn from_commit_with_model(model: CommitModel<'_, '_>, commit: CellCommit<E, C, O>) -> Self {
        Self {
            footprint: footprint_of_commit_with_model(model, &commit),
            payload: commit,
        }
    }
}

/// Summary of one [`DporExplorer::explore`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DporReport<T> {
    pub traces_explored: usize,
    pub total_naive_interleavings: u128,
    pub races_detected: usize,
    pub backtrack_points: usize,
    pub truncated: bool,
    pub outcomes: Vec<T>,
}

/// Bounded, deterministic Flanagan-Godefroid Source-DPOR explorer with sleep sets.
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
    #[must_use]
    pub const fn new(max_traces: usize) -> Self {
        Self { max_traces }
    }

    #[must_use]
    pub fn explore<S, T>(
        &self,
        actors: &[Vec<DporStep<S>>],
        mut run_trace: impl FnMut(&[(usize, usize)]) -> T,
    ) -> DporReport<T> {
        let lengths: Vec<usize> = actors.iter().map(Vec::len).collect();
        let cap: usize = lengths.iter().sum();
        let total_naive_interleavings = naive_interleavings(&lengths);
        let mut st = SearchState {
            max_traces: self.max_traces,
            pc: vec![0; actors.len()],
            trace: Vec::with_capacity(cap),
            frames: {
                let mut f = Vec::with_capacity(cap.saturating_add(1));
                f.push(Frame::default());
                f
            },
            races_detected: 0,
            backtrack_points: 0,
            traces_explored: 0,
            truncated: false,
            outcomes: Vec::new(),
        };
        st.explore_depth(actors, 0, &mut run_trace);
        DporReport {
            traces_explored: st.traces_explored,
            total_naive_interleavings,
            races_detected: st.races_detected,
            backtrack_points: st.backtrack_points,
            truncated: st.truncated,
            outcomes: st.outcomes,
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
            .map(|s| &s.footprint)
    }

    fn happens_before(&self, earlier: usize, later: usize) -> bool {
        let (Some(e), Some(l)) = (self.trace.get(earlier), self.trace.get(later)) else {
            return false;
        };
        l.clock.get(e.actor).copied().unwrap_or(0) >= earlier.saturating_add(1)
    }

    fn race_initials(&self, first: usize, second: usize) -> BTreeSet<usize> {
        let mut idxs: Vec<usize> = (first.saturating_add(1)..second)
            .filter(|&j| !self.happens_before(first, j))
            .collect();
        idxs.push(second);
        let mut initials = BTreeSet::new();
        for (pos, &idx) in idxs.iter().enumerate() {
            let has_pred = idxs
                .get(..pos)
                .is_some_and(|pre| pre.iter().any(|&p| self.happens_before(p, idx)));
            if !has_pred && let Some(ev) = self.trace.get(idx) {
                initials.insert(ev.actor);
            }
        }
        initials
    }

    fn detect_races(&mut self) {
        for k in 0..self.trace.len() {
            let Some(ev_k) = self.trace.get(k) else {
                continue;
            };
            let (actor_k, fp_k) = (ev_k.actor, ev_k.footprint);
            for i in (0..k).rev() {
                let Some(ev_i) = self.trace.get(i) else {
                    continue;
                };
                if ev_i.actor == actor_k
                    || !ev_i.footprint.conflicts(fp_k)
                    || (i.saturating_add(1)..k)
                        .any(|m| self.happens_before(i, m) && self.happens_before(m, k))
                {
                    continue;
                }
                self.races_detected = self.races_detected.saturating_add(1);
                let initials = self.race_initials(i, k);
                if let Some(frame) = self.frames.get_mut(i)
                    && initials.is_disjoint(&frame.backtrack)
                    && initials.is_disjoint(&frame.sleep)
                    && let Some(&aid) = initials.iter().next()
                    && frame.backtrack.insert(aid)
                {
                    self.backtrack_points = self.backtrack_points.saturating_add(1);
                }
            }
        }
    }

    fn push_event(&mut self, actor: usize, step: usize, footprint: &'a Footprint, n: usize) {
        let mut clock = self
            .trace
            .iter()
            .rev()
            .find(|ev| ev.actor == actor)
            .map_or_else(|| vec![0; n], |ev| ev.clock.clone());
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
            self.detect_races();
            let sched: Vec<_> = self.trace.iter().map(|ev| (ev.actor, ev.step)).collect();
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
            let sleep: BTreeSet<usize> = self.frames.get(depth).map_or_default(|f| {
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
                sleep,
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
        let l = u128::try_from(len).unwrap_or(u128::MAX);
        prefix = prefix.saturating_add(l);
        total = total.saturating_mul(binomial_u128(prefix, l));
    }
    total
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while let Some(rem) = a.checked_rem(b) {
        (a, b) = (b, rem);
    }
    a
}

fn binomial_u128(n: u128, k: u128) -> u128 {
    let k = k.min(n.saturating_sub(k));
    let (mut acc, mut i) = (1_u128, 0_u128);
    while i < k {
        let (rnum, rden) = (n.saturating_sub(i), i.saturating_add(1));
        let g1 = gcd_u128(rnum, rden);
        let (num, d1) = (
            rnum.checked_div(g1).unwrap_or(rnum),
            rden.checked_div(g1).unwrap_or(rden),
        );
        let g2 = gcd_u128(acc, d1);
        let (ad, den) = (
            acc.checked_div(g2).unwrap_or(acc),
            d1.checked_div(g2).unwrap_or(d1),
        );
        let Some(next) = ad.checked_mul(num) else {
            return u128::MAX;
        };
        acc = next.checked_div(den).unwrap_or(u128::MAX);
        i = rden;
    }
    acc
}
