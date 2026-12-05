//! Flanagan-Godefroid Source-DPOR scheduler over `CellCommit` read/write footprints.
//!
//! Uses Mazurkiewicz trace independence (`Footprint::conflicts`) with vector-clock
//! happens-before race detection, backtrack sets, and sleep sets to explore one
//! representative execution per equivalence class while keeping exploration bounded
//! and strictly deterministic.

use std::collections::BTreeSet;

use norn_kernel::{CellCommit, Consumed, Effect, FactKey, LinkKey};

/// Default world key used when extracting a [`Footprint`] from a [`CellCommit`].
pub const MAIN_WORLD_KEY: &str = "main";

/// `(world, object_type, object_id)` key for object-level conflict tracking.
pub type FactFootprintKey = (String, String, String);

/// `(world, link_key)` key for point link conflict tracking.
pub type LinkFootprintKey = (String, LinkKey);

/// `(world, source_key, link_name)` key for adjacency-set phantom read tracking.
pub type LinkAdjacencyKey = (String, FactKey, String);

/// Read/write resource footprint of a single scheduled step.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Footprint {
    /// Object keys read without mutating (e.g. `FactExpectation`).
    pub read_facts: BTreeSet<FactFootprintKey>,
    /// Object keys mutated (e.g. `FactWrite` / `FactMutation`).
    pub write_facts: BTreeSet<FactFootprintKey>,
    /// Point links read (members of `LinkReadExpectation`).
    pub read_links: BTreeSet<LinkFootprintKey>,
    /// Link adjacency sets guarded against phantom adds/removes.
    pub read_link_adjacencies: BTreeSet<LinkAdjacencyKey>,
    /// Links mutated (`LinkWrite` / `LinkMutation`).
    pub write_links: BTreeSet<LinkFootprintKey>,
    /// Timers read/observed without mutating.
    pub read_timers: BTreeSet<String>,
    /// Timers scheduled, cancelled, or consumed.
    pub write_timers: BTreeSet<String>,
    /// Commands read without mutating.
    pub read_commands: BTreeSet<String>,
    /// Commands enqueued or whose results are consumed.
    pub write_commands: BTreeSet<String>,
    /// Idempotency keys and observation identities claimed by the step.
    pub idempotency_keys: BTreeSet<String>,
    /// Conservative barrier that conflicts with every other step.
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

    /// Records an idempotency key on this footprint.
    #[must_use]
    pub fn with_idempotency_key(mut self, key: impl Into<String>) -> Self {
        self.idempotency_keys.insert(key.into());
        self
    }

    /// Records a timer write/consume on this footprint.
    #[must_use]
    pub fn with_write_timer(mut self, timer_id: impl Into<String>) -> Self {
        self.write_timers.insert(timer_id.into());
        self
    }

    /// Returns `true` iff `self` and `other` are dependent (cannot safely commute).
    #[must_use]
    pub fn conflicts(&self, other: &Self) -> bool {
        if self.global_barrier || other.global_barrier {
            return true;
        }
        rw_conflict(
            &self.read_facts,
            &self.write_facts,
            &other.read_facts,
            &other.write_facts,
        ) || rw_conflict(
            &self.read_links,
            &self.write_links,
            &other.read_links,
            &other.write_links,
        ) || adjacency_conflict(&self.read_link_adjacencies, &other.write_links)
            || adjacency_conflict(&other.read_link_adjacencies, &self.write_links)
            || rw_conflict(
                &self.read_timers,
                &self.write_timers,
                &other.read_timers,
                &other.write_timers,
            )
            || rw_conflict(
                &self.read_commands,
                &self.write_commands,
                &other.read_commands,
                &other.write_commands,
            )
            || !self.idempotency_keys.is_disjoint(&other.idempotency_keys)
    }
}

fn rw_conflict<K: Ord>(
    a_read: &BTreeSet<K>,
    a_write: &BTreeSet<K>,
    b_read: &BTreeSet<K>,
    b_write: &BTreeSet<K>,
) -> bool {
    !a_write.is_disjoint(b_write) || !a_read.is_disjoint(b_write) || !a_write.is_disjoint(b_read)
}

fn adjacency_conflict(
    adjacencies: &BTreeSet<LinkAdjacencyKey>,
    writes: &BTreeSet<LinkFootprintKey>,
) -> bool {
    if adjacencies.is_empty() || writes.is_empty() {
        return false;
    }
    writes.iter().any(|(world, link_key)| {
        adjacencies.iter().any(|(adj_world, source, link)| {
            adj_world == world && *source == link_key.source && *link == link_key.link
        })
    })
}

fn fact_key(world: &str, key: &FactKey) -> FactFootprintKey {
    (
        world.to_owned(),
        key.object_type.as_str().to_owned(),
        key.key.clone(),
    )
}

/// Extracts the read/write [`Footprint`] of `commit` in [`MAIN_WORLD_KEY`].
#[must_use]
pub fn footprint_of_commit<E, C, O>(commit: &CellCommit<E, C, O>) -> Footprint {
    footprint_of_commit_in_world(MAIN_WORLD_KEY, commit)
}

/// Extracts the read/write [`Footprint`] of `commit` scoped to `world`.
#[must_use]
pub fn footprint_of_commit_in_world<E, C, O>(
    world: &str,
    commit: &CellCommit<E, C, O>,
) -> Footprint {
    let mut fp = Footprint::empty();
    for read in &commit.reads {
        fp.read_facts.insert(fact_key(world, &read.key));
    }
    for write in &commit.writes {
        fp.write_facts.insert(fact_key(world, &write.key));
    }
    for link_read in &commit.link_reads {
        fp.read_link_adjacencies.insert((
            world.to_owned(),
            link_read.source.clone(),
            link_read.link.clone(),
        ));
        for target in &link_read.targets {
            fp.read_links.insert((world.to_owned(), target.key.clone()));
        }
    }
    for link_write in &commit.links {
        fp.write_links
            .insert((world.to_owned(), link_write.key.clone()));
    }
    if !commit.predicate_reads.is_empty() {
        fp.global_barrier = true;
    }
    for effect in &commit.effects {
        match effect {
            Effect::Perform(command) => {
                fp.write_commands.insert(command.id.0.clone());
                fp.idempotency_keys
                    .insert(command.idempotency_key.0.clone());
            }
            Effect::Schedule(timer) => {
                fp.write_timers.insert(timer.id.0.clone());
            }
            Effect::CancelTimer(timer_id) => {
                fp.write_timers.insert(timer_id.0.clone());
            }
        }
    }
    if let Some(consumed) = &commit.consumes {
        match consumed {
            Consumed::Timer { id, .. } => {
                fp.write_timers.insert(id.0.clone());
            }
            Consumed::Result { command, .. } => {
                fp.write_commands.insert(command.0.clone());
            }
            Consumed::Observation { id } => {
                fp.idempotency_keys.insert(format!("obs:{}", id.0));
            }
        }
    }
    fp
}

/// One scheduled step belonging to an actor, pairing its [`Footprint`] with payload `S`.
#[derive(Debug, Clone)]
pub struct DporStep<S> {
    /// Resource footprint used for independence and race detection.
    pub footprint: Footprint,
    /// Caller-defined payload executed when this step is scheduled.
    pub payload: S,
}

impl<S> DporStep<S> {
    /// Pairs an explicit [`Footprint`] with `payload`.
    #[must_use]
    pub const fn new(footprint: Footprint, payload: S) -> Self {
        Self { footprint, payload }
    }
}

impl<E, C, O> DporStep<CellCommit<E, C, O>> {
    /// Builds a step whose [`Footprint`] is derived directly from `commit`.
    #[must_use]
    pub fn from_commit(commit: CellCommit<E, C, O>) -> Self {
        let footprint = footprint_of_commit(&commit);
        Self {
            footprint,
            payload: commit,
        }
    }
}

/// Summary of one [`DporExplorer::explore`] run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DporReport<T> {
    /// Number of complete Mazurkiewicz trace representatives executed.
    pub traces_explored: usize,
    /// Total interleavings naive enumeration would visit (saturating `u128`).
    pub total_naive_interleavings: u128,
    /// Total reversible happens-before races detected during exploration.
    pub races_detected: usize,
    /// Total new backtrack entries added due to detected races.
    pub backtrack_points: usize,
    /// True if exploration stopped early at `max_traces`.
    pub truncated: bool,
    /// Outcomes returned by the caller callback, one per explored trace.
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
    /// Creates an explorer capped at `max_traces` complete schedules.
    #[must_use]
    pub const fn new(max_traces: usize) -> Self {
        Self { max_traces }
    }

    /// Explores Mazurkiewicz equivalence classes of `actors`, invoking `run_trace`
    /// with each complete schedule as `(actor_index, step_index)` pairs.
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
    fn next_footprint<S>(
        &self,
        actors: &'a [Vec<DporStep<S>>],
        actor: usize,
    ) -> Option<&'a Footprint> {
        let step_idx = *self.pc.get(actor)?;
        actors
            .get(actor)
            .and_then(|steps| steps.get(step_idx))
            .map(|step| &step.footprint)
    }

    fn actor_last_clock(&self, actor: usize, actor_count: usize) -> Vec<usize> {
        self.trace
            .iter()
            .rev()
            .find(|ev| ev.actor == actor)
            .map_or_else(|| vec![0_usize; actor_count], |ev| ev.clock.clone())
    }

    fn detect_races<S>(&mut self, actors: &'a [Vec<DporStep<S>>]) {
        let actor_count = actors.len();
        let trace_len = self.trace.len();
        for p in 0..actor_count {
            let Some(fp_p) = self.next_footprint(actors, p) else {
                continue;
            };
            let p_clock = self.actor_last_clock(p, actor_count);
            for i in (0..trace_len).rev() {
                let Some(ev_i) = self.trace.get(i) else {
                    continue;
                };
                if ev_i.actor == p || !ev_i.footprint.conflicts(fp_p) {
                    continue;
                }
                let ev_pos = i.saturating_add(1);
                if p_clock.get(ev_i.actor).copied().unwrap_or(0) >= ev_pos {
                    continue;
                }
                let shadowed = self.trace.get(ev_pos..trace_len).is_some_and(|later| {
                    later.iter().any(|ev_m| {
                        ev_m.clock.get(ev_i.actor).copied().unwrap_or(0) >= ev_pos
                            && ev_m.footprint.conflicts(fp_p)
                    })
                });
                if shadowed {
                    continue;
                }
                self.races_detected = self.races_detected.saturating_add(1);
                let mut initials = BTreeSet::new();
                initials.insert(p);
                if let Some(later) = self.trace.get(ev_pos..trace_len) {
                    for (offset, ev_j) in later.iter().enumerate() {
                        let j_pos = ev_pos.saturating_add(offset).saturating_add(1);
                        if p_clock.get(ev_j.actor).copied().unwrap_or(0) >= j_pos {
                            initials.insert(ev_j.actor);
                        }
                    }
                }
                if let Some(frame_i) = self.frames.get_mut(i)
                    && initials.is_disjoint(&frame_i.backtrack)
                {
                    let chosen = initials
                        .iter()
                        .copied()
                        .find(|cand| !frame_i.sleep.contains(cand))
                        .or_else(|| initials.iter().copied().next());
                    if let Some(actor_id) = chosen {
                        let sleeping = frame_i.sleep.contains(&actor_id);
                        if frame_i.backtrack.insert(actor_id) && !sleeping {
                            self.backtrack_points = self.backtrack_points.saturating_add(1);
                        }
                    }
                }
            }
        }
    }

    fn push_event(
        &mut self,
        actor: usize,
        step: usize,
        footprint: &'a Footprint,
        actor_count: usize,
    ) {
        let mut clock = self.actor_last_clock(actor, actor_count);
        for prev in &self.trace {
            if prev.footprint.conflicts(footprint) {
                for (dst, src) in clock.iter_mut().zip(&prev.clock) {
                    if *src > *dst {
                        *dst = *src;
                    }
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
        if self.traces_explored >= self.max_traces {
            self.truncated = true;
            return;
        }
        self.detect_races(actors);
        let enabled: Vec<usize> = (0..actors.len())
            .filter(|&p| self.next_footprint(actors, p).is_some())
            .collect();
        if enabled.is_empty() {
            let schedule: Vec<(usize, usize)> =
                self.trace.iter().map(|ev| (ev.actor, ev.step)).collect();
            let outcome = run_trace(&schedule);
            self.outcomes.push(outcome);
            self.traces_explored = self.traces_explored.saturating_add(1);
            return;
        }
        let first = self
            .frames
            .get(depth)
            .and_then(|frame| enabled.iter().copied().find(|p| !frame.sleep.contains(p)));
        let Some(first_actor) = first else {
            return;
        };
        if let Some(frame) = self.frames.get_mut(depth) {
            frame.backtrack.insert(first_actor);
        }
        loop {
            if self.traces_explored >= self.max_traces {
                self.truncated = true;
                break;
            }
            let next_actor = self.frames.get(depth).and_then(|frame| {
                frame.backtrack.iter().copied().find(|p| {
                    !frame.done.contains(p)
                        && !frame.sleep.contains(p)
                        && self.next_footprint(actors, *p).is_some()
                })
            });
            let Some(p) = next_actor else {
                break;
            };
            let Some(fp_p) = self.next_footprint(actors, p) else {
                break;
            };
            let step_idx = self.pc.get(p).copied().unwrap_or(0);
            let child_sleep: BTreeSet<usize> = self.frames.get(depth).map_or_default(|frame| {
                frame
                    .sleep
                    .iter()
                    .copied()
                    .filter(|&q| {
                        self.next_footprint(actors, q)
                            .is_some_and(|fp_q| !fp_p.conflicts(fp_q))
                    })
                    .collect()
            });
            self.push_event(p, step_idx, fp_p, actors.len());
            if let Some(slot) = self.pc.get_mut(p) {
                *slot = slot.saturating_add(1);
            }
            self.frames.push(Frame {
                backtrack: BTreeSet::new(),
                done: BTreeSet::new(),
                sleep: child_sleep,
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
    let mut total: u128 = 1;
    let mut prefix: u128 = 0;
    for &len in lengths {
        let len_u128 = u128::try_from(len).unwrap_or(u128::MAX);
        prefix = prefix.saturating_add(len_u128);
        total = total.saturating_mul(binomial_u128(prefix, len_u128));
    }
    total
}

fn binomial_u128(n: u128, k: u128) -> u128 {
    let k = k.min(n.saturating_sub(k));
    let mut acc: u128 = 1;
    let mut i: u128 = 0;
    while i < k {
        let num = n.saturating_sub(i);
        let den = i.saturating_add(1);
        acc = acc
            .checked_mul(num)
            .and_then(|v| v.checked_div(den))
            .unwrap_or(u128::MAX);
        i = den;
    }
    acc
}
