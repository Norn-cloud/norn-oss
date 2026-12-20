use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;

use norn_testkit::dpor::{DporExplorer, DporReport, DporStep, Footprint};

use super::some;

pub(super) type Schedule = Vec<(usize, usize)>;
type TraceClass = BTreeSet<((usize, usize), (usize, usize))>;

const BIT_X: u8 = 1 << 0;
const BIT_Y: u8 = 1 << 1;
const BIT_Z: u8 = 1 << 2;
const BIT_U: u8 = 1 << 3;
const BIT_V: u8 = 1 << 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpSpec {
    label: &'static str,
    read_mask: u8,
    write_mask: u8,
    barrier: bool,
}

impl OpSpec {
    const fn read(label: &'static str, read_mask: u8) -> Self {
        Self {
            label,
            read_mask,
            write_mask: 0,
            barrier: false,
        }
    }

    const fn write(label: &'static str, write_mask: u8) -> Self {
        Self {
            label,
            read_mask: 0,
            write_mask,
            barrier: false,
        }
    }

    const fn barrier() -> Self {
        Self {
            label: "barrier",
            read_mask: 0,
            write_mask: 0,
            barrier: true,
        }
    }

    fn footprint(self) -> Footprint {
        if self.barrier {
            return Footprint::global_barrier();
        }
        let mut fp = Footprint::empty();
        for (name, bit) in [
            ("x", BIT_X),
            ("y", BIT_Y),
            ("z", BIT_Z),
            ("u", BIT_U),
            ("v", BIT_V),
        ] {
            if (self.read_mask & bit) != 0 {
                fp = fp.with_read_fact(name);
            }
            if (self.write_mask & bit) != 0 {
                fp = fp.with_write_fact(name);
            }
        }
        fp
    }

    const fn conflicts(self, other: Self) -> bool {
        self.barrier
            || other.barrier
            || (self.write_mask & other.write_mask) != 0
            || (self.read_mask & other.write_mask) != 0
            || (self.write_mask & other.read_mask) != 0
    }
}

const RX: OpSpec = OpSpec::read("R(x)", BIT_X);
const RY: OpSpec = OpSpec::read("R(y)", BIT_Y);
const WX: OpSpec = OpSpec::write("W(x)", BIT_X);
const WY: OpSpec = OpSpec::write("W(y)", BIT_Y);
const WXY: OpSpec = OpSpec::write("W(x,y)", BIT_X | BIT_Y);
const WZ: OpSpec = OpSpec::write("W(z)", BIT_Z);
const WYZ: OpSpec = OpSpec::write("W(y,z)", BIT_Y | BIT_Z);
const WU: OpSpec = OpSpec::write("W(u)", BIT_U);
const WXU: OpSpec = OpSpec::write("W(x,u)", BIT_X | BIT_U);
const WZU: OpSpec = OpSpec::write("W(z,u)", BIT_Z | BIT_U);
const WV: OpSpec = OpSpec::write("W(v)", BIT_V);
const BARRIER: OpSpec = OpSpec::barrier();

pub(super) fn naive_schedules_for(lengths: &[usize]) -> Vec<Schedule> {
    let total = lengths.iter().copied().fold(0_usize, usize::saturating_add);
    let mut schedules = vec![Vec::with_capacity(total)];
    for _ in 0..total {
        let mut next = Vec::new();
        for prefix in schedules {
            for (actor, &limit) in lengths.iter().enumerate() {
                let step = prefix.iter().filter(|&&(p, _)| p == actor).count();
                if step < limit {
                    let mut extended = prefix.clone();
                    extended.push((actor, step));
                    next.push(extended);
                }
            }
        }
        schedules = next;
    }
    schedules
}

pub(super) fn assert_valid_schedule(label: &str, lengths: &[usize], sched: &[(usize, usize)]) {
    let total = lengths.iter().copied().fold(0_usize, usize::saturating_add);
    assert_eq!(
        sched.len(),
        total,
        "{label}: schedule length mismatch for shapes {lengths:?}: {sched:?}"
    );
    let mut next_pc = vec![0_usize; lengths.len()];
    for &(actor, step) in sched {
        let limit = some(lengths.get(actor).copied());
        let expected_step = some(next_pc.get_mut(actor));
        assert!(
            *expected_step == step && step < limit,
            "{label}: invalid step ({actor},{step}) for shapes {lengths:?} in {sched:?}"
        );
        *expected_step = expected_step.saturating_add(1);
    }
    assert_eq!(
        next_pc, lengths,
        "{label}: incomplete actor steps for shapes {lengths:?} in {sched:?}"
    );
}

fn trace_class(actors: &[Vec<DporStep<OpSpec>>], sched: &[(usize, usize)]) -> TraceClass {
    let mut pairs = BTreeSet::new();
    for (idx, &(a, s)) in sched.iter().enumerate() {
        let cur = some(actors.get(a).and_then(|steps| steps.get(s))).payload;
        if let Some(prefix) = sched.get(..idx) {
            for &(b, t) in prefix {
                if a == b {
                    continue;
                }
                let prev = some(actors.get(b).and_then(|steps| steps.get(t))).payload;
                if prev.conflicts(cur) {
                    pairs.insert(((b, t), (a, s)));
                }
            }
        }
    }
    pairs
}

fn describe_actors(actors: &[Vec<DporStep<OpSpec>>]) -> String {
    let rows: Vec<String> = actors
        .iter()
        .map(|steps| {
            let labels: Vec<&str> = steps.iter().map(|step| step.payload.label).collect();
            format!("[{}]", labels.join(", "))
        })
        .collect();
    format!("[{}]", rows.join(", "))
}

#[derive(Debug, Default, serde::Serialize)]
struct EquivalenceStats {
    naive: usize,
    programs: usize,
    with_races: usize,
    with_backtracks: usize,
    with_strict_reduction: usize,
    total_traces: usize,
    total_races: usize,
    total_backtracks: usize,
    max_backtracks: usize,
}

impl EquivalenceStats {
    fn report(&self, domain: &str) {
        let json = serde_json::json!({"domain":domain, "counts":self});
        assert!(writeln!(std::io::stderr().lock(), "DPOR_COVERAGE {json}").is_ok());
    }

    fn record<T>(&mut self, rep: &DporReport<T>, naive_len: usize) {
        self.programs = self.programs.saturating_add(1);
        self.naive = self.naive.saturating_add(naive_len);
        if rep.races_detected > 0 {
            self.with_races = self.with_races.saturating_add(1);
        }
        if rep.backtrack_points > 0 {
            self.with_backtracks = self.with_backtracks.saturating_add(1);
        }
        if rep.traces_explored > 1 && rep.traces_explored < naive_len {
            self.with_strict_reduction = self.with_strict_reduction.saturating_add(1);
        }
        self.total_traces = self.total_traces.saturating_add(rep.traces_explored);
        self.total_races = self.total_races.saturating_add(rep.races_detected);
        self.total_backtracks = self.total_backtracks.saturating_add(rep.backtrack_points);
        self.max_backtracks = self.max_backtracks.max(rep.backtrack_points);
    }
}

fn assert_replay_and_truncation<T>(
    label: &str,
    spec: &str,
    actors: &[Vec<DporStep<OpSpec>>],
    expected_count: usize,
    schedules: &[Schedule],
    rep: &DporReport<T>,
) {
    let replay = DporExplorer::new(expected_count).explore(actors, <[(_, _)]>::to_vec);
    assert!(
        replay.outcomes == schedules
            && replay.traces_explored == rep.traces_explored
            && replay.races_detected == rep.races_detected
            && replay.backtrack_points == rep.backtrack_points
            && replay.truncated == rep.truncated,
        "{label} ({spec}): nondeterministic replay"
    );
    let short_budget = expected_count.saturating_sub(1);
    let short = DporExplorer::new(short_budget).explore(actors, |_| ());
    assert!(
        short.truncated
            && short.traces_explored == short_budget
            && short.outcomes.len() == short_budget,
        "{label} ({spec}): budget {short_budget} failed to truncate cleanly: traces={} truncated={}",
        short.traces_explored,
        short.truncated
    );
    let zero = DporExplorer::new(0).explore(actors, |_| ());
    assert!(
        zero.truncated
            && zero.traces_explored == 0
            && zero.races_detected == 0
            && zero.backtrack_points == 0
            && zero.outcomes.is_empty(),
        "{label} ({spec}): zero budget must truncate with 0 traces"
    );
}

fn verify_equivalence(
    label: &str,
    actors: &[Vec<DporStep<OpSpec>>],
    naive: &[Schedule],
    stats: &mut EquivalenceStats,
) {
    let lengths: Vec<usize> = actors.iter().map(Vec::len).collect();
    let expected_naive = u128::try_from(naive.len()).unwrap_or(u128::MAX);
    let mut naive_classes: BTreeMap<TraceClass, &Schedule> = BTreeMap::new();
    for sched in naive {
        naive_classes
            .entry(trace_class(actors, sched))
            .or_insert(sched);
    }
    let expected_count = naive_classes.len();
    assert!(
        expected_count >= 1,
        "{label}: naive schedule domain must be nonempty"
    );
    let rep = DporExplorer::new(expected_count)
        .explore(actors, |sched| (sched.to_vec(), trace_class(actors, sched)));
    let spec = describe_actors(actors);
    assert!(
        !rep.truncated
            && rep.total_naive_interleavings == expected_naive
            && rep.traces_explored == expected_count
            && rep.outcomes.len() == expected_count,
        "{label} ({spec}): explored={}, expected={expected_count}, naive={}, races={}, backtracks={}, truncated={}",
        rep.traces_explored,
        rep.total_naive_interleavings,
        rep.races_detected,
        rep.backtrack_points,
        rep.truncated
    );
    let mut dpor_classes: BTreeMap<TraceClass, Schedule> = BTreeMap::new();
    let mut schedules = Vec::with_capacity(rep.outcomes.len());
    for (sched, class) in &rep.outcomes {
        assert_valid_schedule(label, &lengths, sched);
        let prior = dpor_classes.insert(class.clone(), sched.clone());
        assert!(
            prior.is_none(),
            "{label} ({spec}): duplicate equivalence class between {prior:?} and {sched:?}"
        );
        schedules.push(sched.clone());
    }
    for (class, witness) in &naive_classes {
        assert!(
            dpor_classes.contains_key(class),
            "{label} ({spec}): DPOR missed naive witness {witness:?} (explored={}, expected={expected_count}, races={}, backtracks={})",
            rep.traces_explored,
            rep.races_detected,
            rep.backtrack_points
        );
    }
    for (class, sched) in &dpor_classes {
        assert!(
            naive_classes.contains_key(class),
            "{label} ({spec}): DPOR produced class absent from naive oracle at {sched:?}"
        );
    }
    if expected_count > 1 {
        assert!(
            rep.races_detected >= 1 && rep.backtrack_points >= 1,
            "{label} ({spec}): multi-class workload ({expected_count}) must report races and backtracks, got races={} backtracks={}",
            rep.races_detected,
            rep.backtrack_points
        );
    } else {
        assert!(
            rep.races_detected == 0 && rep.backtrack_points == 0,
            "{label} ({spec}): conflict-free workload reported races={} backtracks={}",
            rep.races_detected,
            rep.backtrack_points
        );
    }
    assert_replay_and_truncation(label, &spec, actors, expected_count, &schedules, &rep);
    stats.record(&rep, naive.len());
}

fn build_actors(spec: &[&[OpSpec]]) -> Vec<Vec<DporStep<OpSpec>>> {
    spec.iter()
        .map(|steps| {
            steps
                .iter()
                .copied()
                .map(|op| DporStep::new(op.footprint(), op))
                .collect()
        })
        .collect()
}

fn decode_actors(
    mut code: usize,
    ops: &[OpSpec; 4],
    lengths: &[usize],
) -> Vec<Vec<DporStep<OpSpec>>> {
    lengths
        .iter()
        .map(|&len| {
            let mut steps = Vec::with_capacity(len);
            for _ in 0..len {
                let idx = code.checked_rem(4).unwrap_or(0);
                code = code.checked_div(4).unwrap_or(0);
                let op = some(ops.get(idx).copied());
                steps.push(DporStep::new(op.footprint(), op));
            }
            steps
        })
        .collect()
}

pub(crate) fn fixed_orders() {
    let mut actors = build_actors(&[&[RX, WZ], &[WX, WU], &[WZU]]);
    let naive = naive_schedules_for(&[2, 2, 1]);
    let mut stats = EquivalenceStats::default();
    verify_equivalence("read and two final writes", &actors, &naive, &mut stats);
    assert_eq!((stats.naive, stats.total_traces), (30, 8));

    some(actors.first_mut().and_then(|actor| actor.first_mut()))
        .footprint
        .read_facts
        .clear();
    let reduced = DporExplorer::new(4).explore(&actors, |schedule| {
        assert_valid_schedule("missing read", &[2, 2, 1], schedule);
        trace_class(&actors, schedule)
    });
    assert!(!reduced.truncated);
    let observed: BTreeSet<_> = reduced.outcomes.into_iter().collect();
    let expected: BTreeSet<_> = naive
        .iter()
        .map(|order| trace_class(&actors, order))
        .collect();
    assert_eq!((observed.len(), expected.len()), (4, 8));
    assert!(observed.is_subset(&expected));
}

#[test]
fn dpor_curated_multi_key_asymmetric_and_sleep_blocking_topologies() {
    let cases: [(&str, &[&[OpSpec]]); 10] = [
        (
            "non_transitive_multi_key_four_actor",
            &[&[WXY], &[WY], &[WU], &[WX]],
        ),
        (
            "two_readers_unrelated_writer_four_actor",
            &[&[RX], &[RX], &[WU], &[WX]],
        ),
        (
            "three_readers_one_writer_four_actor",
            &[&[RX], &[RX], &[RX], &[WX]],
        ),
        (
            "cross_coupled_with_bystander",
            &[&[WX, WZ], &[WU], &[WZ, WX]],
        ),
        (
            "nested_backtrack_three_actor",
            &[&[WX, WZU], &[WZ, WXU], &[WU]],
        ),
        (
            "asymmetric_three_two_one_ssb_pressure",
            &[&[WX, WZU], &[WZ, WX, WU], &[WU]],
        ),
        ("four_actor_conflict_chain", &[&[WX], &[WXY], &[WYZ], &[WZ]]),
        (
            "read_write_asymmetric_two_one_one_one",
            &[&[RX, WY], &[WX], &[RY], &[WXY]],
        ),
        (
            "all_independent_prunes_to_single_trace",
            &[&[WX, WY], &[WZ, WU], &[WV]],
        ),
        (
            "global_barrier_matches_all_naive_schedules",
            &[&[BARRIER], &[WX], &[WX]],
        ),
    ];
    let mut stats = EquivalenceStats::default();
    for (name, spec) in cases {
        let actors = build_actors(spec);
        let lengths: Vec<usize> = actors.iter().map(Vec::len).collect();
        let naive = naive_schedules_for(&lengths);
        verify_equivalence(name, &actors, &naive, &mut stats);
    }
    stats.report("curated");
    assert!(
        stats.programs == 10
            && stats.with_races == 9
            && stats.with_backtracks == 9
            && stats.with_strict_reduction == 8
            && stats.total_traces >= 30
            && stats.max_backtracks >= 4,
        "insufficient curated DPOR coverage: {stats:?}"
    );
}

#[test]
fn dpor_exhaustive_four_actor_multi_key_domain() {
    let lengths = [1_usize, 1, 1, 1];
    let naive = naive_schedules_for(&lengths);
    assert_eq!(naive.len(), 24);
    let ops = [RX, WX, WY, WXY];
    let mut stats = EquivalenceStats::default();
    norn_testkit::finite::check_property(0_usize..256, |code| {
        let actors = decode_actors(code, &ops, &lengths);
        let label = format!("four_actor_multi_key[{code}]");
        verify_equivalence(&label, &actors, &naive, &mut stats);
    });
    stats.report("four-actors");
    assert!(
        stats.programs == 256
            && stats.with_races >= 200
            && stats.with_backtracks >= 200
            && stats.with_strict_reduction >= 100
            && stats.total_races >= 400
            && stats.total_backtracks >= 250
            && stats.max_backtracks >= 3,
        "unexpected four-actor coverage: {stats:?}"
    );
}

#[test]
fn dpor_exhaustive_asymmetric_multi_step_multi_key_domain() {
    let lengths = [2_usize, 2, 1];
    let naive = naive_schedules_for(&lengths);
    assert_eq!(naive.len(), 30);
    let ops = [RX, WX, WY, WXY];
    let mut stats = EquivalenceStats::default();
    norn_testkit::finite::check_property(0_usize..1_024, |code| {
        let actors = decode_actors(code, &ops, &lengths);
        let label = format!("asymmetric_2_2_1[{code}]");
        verify_equivalence(&label, &actors, &naive, &mut stats);
    });
    stats.report("asymmetric");
    assert!(
        stats.programs == 1_024
            && stats.with_races >= 900
            && stats.with_backtracks >= 900
            && stats.with_strict_reduction >= 600
            && stats.total_races >= 1_000
            && stats.total_backtracks >= 1_000
            && stats.max_backtracks >= 5,
        "unexpected asymmetric coverage: {stats:?}"
    );
}

#[test]
fn dpor_empty_and_zero_budget_boundaries() {
    let empty_actors: [Vec<DporStep<OpSpec>>; 0] = [];
    let rep_empty = DporExplorer::new(1).explore(&empty_actors, <[(_, _)]>::to_vec);
    assert!(
        !rep_empty.truncated
            && rep_empty.total_naive_interleavings == 1
            && rep_empty.traces_explored == 1
            && rep_empty.races_detected == 0
            && rep_empty.backtrack_points == 0
            && rep_empty.outcomes == vec![Vec::new()]
    );
    let rep_empty_zero = DporExplorer::new(0).explore(&empty_actors, <[(_, _)]>::to_vec);
    assert!(
        rep_empty_zero.truncated
            && rep_empty_zero.total_naive_interleavings == 1
            && rep_empty_zero.traces_explored == 0
            && rep_empty_zero.races_detected == 0
            && rep_empty_zero.backtrack_points == 0
            && rep_empty_zero.outcomes.is_empty()
    );

    let zero_step_actors: [Vec<DporStep<OpSpec>>; 2] = [Vec::new(), Vec::new()];
    let rep_zero_steps = DporExplorer::new(1).explore(&zero_step_actors, <[(_, _)]>::to_vec);
    assert!(
        !rep_zero_steps.truncated
            && rep_zero_steps.total_naive_interleavings == 1
            && rep_zero_steps.traces_explored == 1
            && rep_zero_steps.outcomes == vec![Vec::new()]
    );

    let mixed = build_actors(&[&[WX], &[]]);
    let rep_mixed = DporExplorer::new(1).explore(&mixed, <[(_, _)]>::to_vec);
    assert!(
        !rep_mixed.truncated
            && rep_mixed.total_naive_interleavings == 1
            && rep_mixed.traces_explored == 1
            && rep_mixed.outcomes == vec![vec![(0, 0)]]
    );

    let conflicting = build_actors(&[&[WX], &[WX]]);
    let rep_zero_budget = DporExplorer::new(0).explore(&conflicting, <[(_, _)]>::to_vec);
    assert!(
        rep_zero_budget.truncated
            && rep_zero_budget.total_naive_interleavings == 2
            && rep_zero_budget.traces_explored == 0
            && rep_zero_budget.races_detected == 0
            && rep_zero_budget.backtrack_points == 0
            && rep_zero_budget.outcomes.is_empty()
    );
}
