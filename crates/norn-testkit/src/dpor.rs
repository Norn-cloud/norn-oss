use std::collections::BTreeSet;

use norn_kernel::{CellCommit, CommitModel, Consumed, Effect, FactKey};

pub const MAIN_WORLD_KEY: &str = "main";

pub type ObjectIdentity = (Option<String>, String);

pub type FactFootprintKey = (String, ObjectIdentity);

pub type LinkFootprintKey = (String, ObjectIdentity, String, ObjectIdentity);

pub type LinkAdjacencyKey = (String, ObjectIdentity, String);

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
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn global_barrier() -> Self {
        Self {
            global_barrier: true,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn with_read_fact(mut self, object_id: impl Into<String>) -> Self {
        self.read_facts
            .insert((MAIN_WORLD_KEY.to_owned(), (None, object_id.into())));
        self
    }

    #[must_use]
    pub fn with_write_fact(mut self, object_id: impl Into<String>) -> Self {
        self.write_facts
            .insert((MAIN_WORLD_KEY.to_owned(), (None, object_id.into())));
        self
    }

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DporReport<T> {
    pub traces_explored: usize,
    pub total_naive_interleavings: u128,
    pub races_detected: usize,
    pub backtrack_points: usize,
    pub truncated: bool,
    pub outcomes: Vec<T>,
}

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
        let total_naive_interleavings = naive_interleavings(&lengths);
        if self.max_traces == 0 {
            return DporReport {
                traces_explored: 0,
                total_naive_interleavings,
                races_detected: 0,
                backtrack_points: 0,
                truncated: true,
                outcomes: Vec::new(),
            };
        }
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

    fn detect_races_for_last(&mut self) {
        let Some(k) = self.trace.len().checked_sub(1) else {
            return;
        };
        let Some(ev_k) = self.trace.get(k) else {
            return;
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
            if self.truncated {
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
            self.detect_races_for_last();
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
