use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;

use norn_cell::{HostStore, SqliteCell};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::{JsonObject, JsonValue, ObjectTypeName};
use norn_kernel::{
    CellHost, Command, CommitError, CommitModel, CommitReceipt, Consumed, Effect, FactExpectation,
    FactKey, FactMutation, FactVersion, FactWrite, LinkReadExpectation, LogicalTime, ObservationId,
    Observed, PredicateObject, PredicateQuery, PredicateReadExpectation, Provenance, Timer,
    TimerId, TypeCatalog,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::dpor::{
    DporExplorer, DporReport, DporStep, Footprint, MAIN_WORLD_KEY, footprint_of_commit,
    footprint_of_commit_with_model,
};
use serde_json::json;

use super::equivalence::{Schedule, assert_valid_schedule, naive_schedules_for};
use super::{
    Actor, Commit, ITEM, MemHost, PARENT, SLOT, SLOT_LINK, SqlHost, common, fk, link_add, ok, put,
    some,
};

const SUB_ITEM: &str = "dpor.SubItem";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CellTag {
    Ok,
    Conflict,
    LinkCardinality,
    LinkConflict,
    LinkReadConflict,
    PredicateReadConflict,
    DanglingLink,
    NotPending,
    Cycle,
}

fn classify<X: std::fmt::Debug>(res: &Result<CommitReceipt, CommitError<X>>) -> CellTag {
    match res {
        Ok(_) => CellTag::Ok,
        Err(CommitError::Conflict { .. }) => CellTag::Conflict,
        Err(CommitError::LinkCardinality { .. }) => CellTag::LinkCardinality,
        Err(CommitError::LinkConflict { .. }) => CellTag::LinkConflict,
        Err(CommitError::LinkReadConflict { .. }) => CellTag::LinkReadConflict,
        Err(CommitError::PredicateReadConflict { .. }) => CellTag::PredicateReadConflict,
        Err(CommitError::DanglingLink { .. }) => CellTag::DanglingLink,
        Err(CommitError::NotPending { .. }) => CellTag::NotPending,
        Err(CommitError::EffectiveValues { reason, .. })
            if reason.ends_with("would create a cycle") =>
        {
            CellTag::Cycle
        }
        Err(other) => unreachable!("unexpected commit error: {other:?}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CellOutcome {
    tags: Vec<((usize, usize), CellTag)>,
    facts: Vec<(FactVersion, Option<i64>)>,
    links: Vec<Vec<FactKey>>,
}

struct OracleSpec<'a> {
    label: &'a str,
    facts: &'a [FactKey],
    links: &'a [(FactKey, &'a str)],
    expect_strict_reduction: bool,
}

struct CellOracle(Vec<ObjectTypeDef>);

impl CellOracle {
    fn new() -> Self {
        Self(ok(serde_json::from_value(json!([
            {
                "name": ITEM,
                "properties": [{"id": "v", "type": {"kind": "integer"}}],
                "links": [
                    {"id": PARENT, "target": ITEM, "cardinality": {"to": "one", "from": "many"}},
                    {"id": SLOT_LINK, "target": SLOT, "cardinality": {"to": "many", "from": "one"}}
                ]
            },
            {
                "name": SUB_ITEM,
                "extends": ITEM
            },
            {
                "name": SLOT,
                "properties": [{"id": "v", "type": {"kind": "integer"}}]
            }
        ]))))
    }

    fn hosts(&self) -> (MemHost, SqlHost) {
        let mem =
            MemoryCell::new(|c: &Command<JsonObject>| c.payload.clone()).with_types(self.0.clone());
        let sql = ok(SqliteCell::new(
            ok(HostStore::open_in_memory(common::model_of(&self.0))),
            "org_dpor/oracle",
            |c: &Command<JsonObject>| c.payload.clone(),
        ));
        (mem, sql)
    }

    fn run_schedule(
        &self,
        spec: &OracleSpec<'_>,
        setup: &impl Fn(&mut MemHost, &mut SqlHost),
        actors: &[Actor],
        sched: &[(usize, usize)],
    ) -> CellOutcome {
        let (mut mem, mut sql) = self.hosts();
        setup(&mut mem, &mut sql);
        let mut tags = Vec::with_capacity(sched.len());
        for &(a, s) in sched {
            let commit = &some(actors.get(a).and_then(|steps| steps.get(s))).payload;
            let mem_tag = classify(&mem.commit(commit.clone()));
            let sql_tag = classify(&sql.commit(commit.clone()));
            assert_eq!(
                mem_tag, sql_tag,
                "{}: ring-0/ring-1 tag divergence at ({a},{s}) on {sched:?}",
                spec.label
            );
            tags.push(((a, s), mem_tag));
        }
        tags.sort();
        let mut facts = Vec::with_capacity(spec.facts.len());
        for key in spec.facts {
            let mem_state = ok(mem.load(key));
            let sql_state = ok(sql.load(key));
            let mem_val = (
                mem_state.version,
                mem_state
                    .values
                    .as_ref()
                    .and_then(|obj| obj.get("v"))
                    .and_then(JsonValue::as_i64),
            );
            let sql_val = (
                sql_state.version,
                sql_state
                    .values
                    .as_ref()
                    .and_then(|obj| obj.get("v"))
                    .and_then(JsonValue::as_i64),
            );
            assert_eq!(
                mem_val, sql_val,
                "{}: ring-0/ring-1 fact divergence for {key} on {sched:?}",
                spec.label
            );
            facts.push(mem_val);
        }
        let mut links = Vec::with_capacity(spec.links.len());
        for (source, link) in spec.links {
            let mut mem_links: Vec<FactKey> =
                some(ok(mem.read_link_targets(source, link, 16, 4096)))
                    .into_iter()
                    .map(|target| target.key.target)
                    .collect();
            mem_links.sort();
            let mut sql_links: Vec<FactKey> =
                some(ok(sql.read_link_targets(source, link, 16, 4096)))
                    .into_iter()
                    .map(|target| target.key.target)
                    .collect();
            sql_links.sort();
            assert_eq!(
                mem_links, sql_links,
                "{}: ring-0/ring-1 link divergence for {source}/{link} on {sched:?}",
                spec.label
            );
            links.push(mem_links);
        }
        CellOutcome { tags, facts, links }
    }
}

fn seed_both(mem: &mut MemHost, sql: &mut SqlHost, keys: &[FactKey]) {
    for key in keys {
        let c = put(key, 0, 1);
        ok(mem.commit(c.clone()));
        ok(sql.commit(c));
    }
}

fn fact_delete(k: &FactKey, exp: u64) -> Commit {
    Commit {
        writes: vec![FactWrite {
            key: k.clone(),
            expected: FactVersion(exp),
            mutation: FactMutation::Delete,
        }],
        ..Commit::empty()
    }
}

fn fact_read_and_put(
    read_key: &FactKey,
    read_exp: u64,
    write_key: &FactKey,
    write_exp: u64,
    v: i64,
) -> Commit {
    Commit {
        reads: vec![FactExpectation {
            key: read_key.clone(),
            expected: FactVersion(read_exp),
        }],
        ..put(write_key, write_exp, v)
    }
}

fn link_read_empty_and_put(src: &FactKey, link: &str, write_key: &FactKey, v: i64) -> Commit {
    Commit {
        link_reads: vec![LinkReadExpectation {
            source: src.clone(),
            link: link.to_owned(),
            targets: Vec::new(),
        }],
        ..put(write_key, 0, v)
    }
}

fn step_with_model(model: CommitModel<'_, '_>, commit: Commit) -> Vec<DporStep<Commit>> {
    vec![DporStep::from_commit_with_model(model, commit)]
}

fn step_mutated(
    model: CommitModel<'_, '_>,
    commit: Commit,
    mutate: impl FnOnce(&mut Footprint),
) -> Vec<DporStep<Commit>> {
    let mut fp = footprint_of_commit_with_model(model, &commit);
    mutate(&mut fp);
    vec![DporStep::new(fp, commit)]
}

fn assert_control_replay_and_truncation<T>(
    label: &str,
    actors: &[Actor],
    expected_scheds: &[Schedule],
    rep: &DporReport<T>,
) {
    let replay = DporExplorer::default().explore(actors, <[(_, _)]>::to_vec);
    assert!(
        replay.outcomes == expected_scheds
            && replay.traces_explored == rep.traces_explored
            && replay.races_detected == rep.races_detected
            && replay.backtrack_points == rep.backtrack_points
            && !replay.truncated,
        "{label}: positive control replay was nondeterministic"
    );
    let short_budget = rep.traces_explored.saturating_sub(1);
    let short = DporExplorer::new(short_budget).explore(actors, |_| ());
    assert!(
        short.truncated && short.traces_explored == short_budget,
        "{label}: truncation failed at budget {short_budget}"
    );
}

fn assert_control_matches_naive_oracle(
    oracle: &CellOracle,
    spec: &OracleSpec<'_>,
    setup: &impl Fn(&mut MemHost, &mut SqlHost),
    control_actors: &[Actor],
) -> (BTreeMap<CellOutcome, Schedule>, usize) {
    let lengths: Vec<usize> = control_actors.iter().map(Vec::len).collect();
    let naive = naive_schedules_for(&lengths);
    let expected_naive = u128::try_from(naive.len()).unwrap_or(u128::MAX);
    let mut naive_outcomes: BTreeMap<CellOutcome, Schedule> = BTreeMap::new();
    for sched in &naive {
        let out = oracle.run_schedule(spec, setup, control_actors, sched);
        naive_outcomes.entry(out).or_insert_with(|| sched.clone());
    }
    assert!(
        naive_outcomes.len() >= 2,
        "{}: expected at least 2 reachable real-cell outcomes, got {}",
        spec.label,
        naive_outcomes.len()
    );
    let rep = DporExplorer::default().explore(control_actors, |sched| {
        assert_valid_schedule(spec.label, &lengths, sched);
        (
            sched.to_vec(),
            oracle.run_schedule(spec, setup, control_actors, sched),
        )
    });
    assert!(
        !rep.truncated
            && rep.total_naive_interleavings == expected_naive
            && rep.races_detected >= 1
            && rep.backtrack_points >= 1,
        "{}: control exploration failed invariants: explored={} naive={} races={} backtracks={} truncated={}",
        spec.label,
        rep.traces_explored,
        rep.total_naive_interleavings,
        rep.races_detected,
        rep.backtrack_points,
        rep.truncated
    );
    if spec.expect_strict_reduction {
        assert!(
            rep.traces_explored < naive.len(),
            "{}: expected strict DPOR reduction, explored={} naive={}",
            spec.label,
            rep.traces_explored,
            naive.len()
        );
    }
    let mut control_outcomes = BTreeSet::new();
    let mut control_scheds = Vec::with_capacity(rep.outcomes.len());
    for (sched, out) in &rep.outcomes {
        control_scheds.push(sched.clone());
        control_outcomes.insert(out.clone());
    }
    for (outcome, witness) in &naive_outcomes {
        assert!(
            control_outcomes.contains(outcome),
            "{}: positive control missed real-cell outcome from naive witness {witness:?}: {outcome:?}",
            spec.label
        );
    }
    assert_eq!(
        control_outcomes.len(),
        naive_outcomes.len(),
        "{}: positive control outcome set mismatch",
        spec.label
    );
    assert_control_replay_and_truncation(spec.label, control_actors, &control_scheds, &rep);
    (naive_outcomes, rep.traces_explored)
}

fn record_defect(mutant: &str, reachable: usize, observed: usize) {
    assert!(
        observed > 0 && observed < reachable,
        "{mutant}: {observed} of {reachable}"
    );
    let report = json!({ "mutant":mutant, "reachable":reachable, "observed":observed });
    assert!(writeln!(std::io::stderr().lock(), "DPOR_MUTANT_COVERAGE {report}").is_ok());
}

fn assert_planted_defect_caught(
    oracle: &CellOracle,
    spec: &OracleSpec<'_>,
    setup: &impl Fn(&mut MemHost, &mut SqlHost),
    control_actors: &[Actor],
    defective_actors: &[Actor],
) {
    let (naive_outcomes, control_traces) =
        assert_control_matches_naive_oracle(oracle, spec, setup, control_actors);
    let defect_rep = DporExplorer::default().explore(defective_actors, |sched| {
        oracle.run_schedule(spec, setup, defective_actors, sched)
    });
    assert!(
        !defect_rep.truncated && defect_rep.traces_explored < control_traces,
        "{}: planted defect must under-explore relative to control (defect={} control={control_traces})",
        spec.label,
        defect_rep.traces_explored
    );
    let defect_outcomes: BTreeSet<CellOutcome> = defect_rep.outcomes.into_iter().collect();
    assert!(
        defect_outcomes
            .iter()
            .all(|out| naive_outcomes.contains_key(out)),
        "{}: defect produced an unreachable outcome",
        spec.label
    );
    record_defect(spec.label, naive_outcomes.len(), defect_outcomes.len());
}

#[test]
fn dpor_planted_fact_cas_defect_vs_real_cell_oracle() {
    let oracle = CellOracle::new();
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);
    let [target, out_fact, bystander] = ["fx", "fout0", "fother"].map(|id| fk(ITEM, id));
    let reader = fact_read_and_put(&target, 1, &out_fact, 0, 1);
    let writer = put(&target, 1, 20);
    let unrelated = put(&bystander, 0, 99);
    let facts = [target.clone(), out_fact, bystander];
    let spec = OracleSpec {
        label: "dropped_fact_read_footprint",
        facts: &facts,
        links: &[],
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &spec,
        &|m, q| seed_both(m, q, std::slice::from_ref(&target)),
        &[
            step_with_model(model, reader.clone()),
            step_with_model(model, writer.clone()),
            step_with_model(model, unrelated.clone()),
        ],
        &[
            step_mutated(model, reader, |fp| fp.read_facts.clear()),
            step_with_model(model, writer),
            step_with_model(model, unrelated),
        ],
    );
}

#[test]
fn dpor_planted_subtype_canonicalization_defect_vs_real_cell_oracle() {
    let oracle = CellOracle::new();
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);
    let sub_key = fk(SUB_ITEM, "s1");
    let root_key = fk(ITEM, "s1");
    let mark = fk(ITEM, "sub-mark");
    let bystander = fk(ITEM, "sub-bystander");
    let sub_write = put(&sub_key, 1, 2);
    let root_read = fact_read_and_put(&root_key, 1, &mark, 0, 1);
    let unrelated = put(&bystander, 0, 7);
    let mut sub_defect_fp = Footprint::empty();
    sub_defect_fp.write_facts.insert((
        MAIN_WORLD_KEY.to_owned(),
        (Some(SUB_ITEM.to_owned()), "s1".to_owned()),
    ));
    let mut root_defect_fp = Footprint::empty();
    root_defect_fp.read_facts.insert((
        MAIN_WORLD_KEY.to_owned(),
        (Some(ITEM.to_owned()), "s1".to_owned()),
    ));
    root_defect_fp.write_facts.insert((
        MAIN_WORLD_KEY.to_owned(),
        (Some(ITEM.to_owned()), "sub-mark".to_owned()),
    ));
    let facts = [sub_key.clone(), mark, bystander];
    let spec = OracleSpec {
        label: "dropped_subtype_root_canonicalization",
        facts: &facts,
        links: &[],
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &spec,
        &|m, q| seed_both(m, q, std::slice::from_ref(&sub_key)),
        &[
            step_with_model(model, sub_write.clone()),
            step_with_model(model, root_read.clone()),
            step_with_model(model, unrelated.clone()),
        ],
        &[
            vec![DporStep::new(sub_defect_fp, sub_write.clone())],
            vec![DporStep::new(root_defect_fp, root_read.clone())],
            step_with_model(model, unrelated.clone()),
        ],
    );
    let conservative_spec = OracleSpec {
        label: "conservative_modelless_subtype_control",
        facts: &facts,
        links: &[],
        expect_strict_reduction: true,
    };
    let (_, conservative_traces) = assert_control_matches_naive_oracle(
        &oracle,
        &conservative_spec,
        &|m, q| seed_both(m, q, std::slice::from_ref(&sub_key)),
        &[
            vec![DporStep::from_commit(sub_write)],
            vec![DporStep::from_commit(root_read)],
            vec![DporStep::from_commit(unrelated)],
        ],
    );
    assert_eq!(conservative_traces, 2);

    let item_shared = fk(ITEM, "shared-id");
    let slot_shared = fk(SLOT, "shared-id");
    let shared_facts = [item_shared.clone(), slot_shared.clone()];
    let disjoint_spec = OracleSpec {
        label: "disjoint_root_same_key",
        facts: &shared_facts,
        links: &[],
        expect_strict_reduction: false,
    };
    let disjoint_actors = [
        step_with_model(model, put(&item_shared, 0, 11)),
        step_with_model(model, put(&slot_shared, 0, 22)),
    ];
    let rep_disjoint = DporExplorer::default().explore(&disjoint_actors, |sched| {
        oracle.run_schedule(&disjoint_spec, &|_, _| {}, &disjoint_actors, sched)
    });
    let naive_disjoint: BTreeSet<_> = naive_schedules_for(&[1, 1])
        .iter()
        .map(|sched| oracle.run_schedule(&disjoint_spec, &|_, _| {}, &disjoint_actors, sched))
        .collect();
    assert!(
        !rep_disjoint.truncated
            && rep_disjoint.traces_explored == 1
            && rep_disjoint.races_detected == 0
            && rep_disjoint.backtrack_points == 0
            && naive_disjoint.len() == 1
            && rep_disjoint.outcomes.into_iter().collect::<BTreeSet<_>>() == naive_disjoint
    );
}

#[test]
fn dpor_planted_link_cardinality_defects_vs_real_cell_oracle() {
    let oracle = CellOracle::new();
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);
    let [src_one, src_two, dst_one, dst_two, dst_three, bystander] =
        ["na", "nb", "t1", "t2", "t3", "lbys"].map(|id| fk(ITEM, id));
    let slot_key = fk(SLOT, "sx");
    let seed_keys = vec![
        src_one.clone(),
        src_two.clone(),
        dst_one.clone(),
        dst_two.clone(),
        dst_three.clone(),
        slot_key.clone(),
    ];

    let first_parent = link_add(&src_one, PARENT, &dst_one);
    let second_parent = link_add(&src_one, PARENT, &dst_two);
    let other_parent = link_add(&src_two, PARENT, &dst_three);
    let parent_links = [(src_one.clone(), PARENT), (src_two.clone(), PARENT)];
    let to_one_spec = OracleSpec {
        label: "dropped_outgoing_link_adjacency",
        facts: &[],
        links: &parent_links,
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &to_one_spec,
        &|m, q| seed_both(m, q, &seed_keys),
        &[
            step_with_model(model, first_parent.clone()),
            step_with_model(model, second_parent.clone()),
            step_with_model(model, other_parent.clone()),
        ],
        &[
            step_mutated(model, first_parent, |fp| fp.write_link_adjacencies.clear()),
            step_mutated(model, second_parent, |fp| fp.write_link_adjacencies.clear()),
            step_with_model(model, other_parent),
        ],
    );

    let first_slot = link_add(&src_one, SLOT_LINK, &slot_key);
    let second_slot = link_add(&src_two, SLOT_LINK, &slot_key);
    let unrelated = put(&bystander, 0, 5);
    let slot_facts = [bystander];
    let slot_links = [(src_one, SLOT_LINK), (src_two, SLOT_LINK)];
    let from_one_spec = OracleSpec {
        label: "dropped_incoming_link_cardinality",
        facts: &slot_facts,
        links: &slot_links,
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &from_one_spec,
        &|m, q| seed_both(m, q, &seed_keys),
        &[
            step_with_model(model, first_slot.clone()),
            step_with_model(model, second_slot.clone()),
            step_with_model(model, unrelated.clone()),
        ],
        &[
            step_mutated(model, first_slot, |fp| fp.write_link_incoming.clear()),
            step_mutated(model, second_slot, |fp| fp.write_link_incoming.clear()),
            step_with_model(model, unrelated),
        ],
    );
}

#[test]
fn dpor_planted_link_read_and_delete_endpoint_defects_vs_real_cell_oracle() {
    let oracle = CellOracle::new();
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);
    let [source, target, mark, bystander] = ["la", "lt", "lmark", "lbys"].map(|id| fk(ITEM, id));
    let seed_keys = vec![source.clone(), target.clone()];
    let link_read = link_read_empty_and_put(&source, PARENT, &mark, 1);
    let link_write = link_add(&source, PARENT, &target);
    let unrelated = put(&bystander, 0, 5);
    let read_facts = [mark, bystander.clone()];
    let queried_links = [(source, PARENT)];
    let link_read_spec = OracleSpec {
        label: "dropped_link_read_adjacency",
        facts: &read_facts,
        links: &queried_links,
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &link_read_spec,
        &|m, q| seed_both(m, q, &seed_keys),
        &[
            step_with_model(model, link_read.clone()),
            step_with_model(model, link_write.clone()),
            step_with_model(model, unrelated.clone()),
        ],
        &[
            step_mutated(model, link_read, |fp| fp.read_link_adjacencies.clear()),
            step_with_model(model, link_write.clone()),
            step_with_model(model, unrelated.clone()),
        ],
    );

    let delete_target = fact_delete(&target, 1);
    let delete_facts = [target, bystander];
    let delete_spec = OracleSpec {
        label: "dropped_link_endpoint_fact_read",
        facts: &delete_facts,
        links: &queried_links,
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &delete_spec,
        &|m, q| seed_both(m, q, &seed_keys),
        &[
            step_with_model(model, delete_target.clone()),
            step_with_model(model, link_write.clone()),
            step_with_model(model, unrelated.clone()),
        ],
        &[
            step_with_model(model, delete_target),
            step_mutated(model, link_write, |fp| fp.read_facts.clear()),
            step_with_model(model, unrelated),
        ],
    );
}

#[test]
fn dpor_planted_timer_and_observation_defects_vs_real_cell_oracle() {
    let oracle = CellOracle::new();
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);
    let payload = |v: i64| JsonObject::from([("v".to_owned(), JsonValue::from(v))]);

    let [fired, cancelled, timer_other] =
        ["t-fired", "t-cancelled", "t-bys"].map(|id| fk(ITEM, id));
    let sched_timer = Commit {
        effects: vec![Effect::Schedule(Timer {
            id: TimerId("t-race".to_owned()),
            due: LogicalTime::from_millis(100),
            payload: payload(1),
        })],
        ..Commit::empty()
    };
    let (mut probe, _) = oracle.hosts();
    ok(probe.commit(sched_timer.clone()));
    probe.advance_to(LogicalTime::from_millis(100));
    let due_cons = some(ok(probe.clock())).consumed();
    let consume_timer = put(&fired, 0, 1).consuming(due_cons);
    let cancel_timer = Commit {
        effects: vec![Effect::CancelTimer(TimerId("t-race".to_owned()))],
        ..put(&cancelled, 0, 1)
    };
    let timer_bystander = put(&timer_other, 0, 3);
    let timer_facts = [fired, cancelled, timer_other];
    let timer_spec = OracleSpec {
        label: "dropped_timer_write_footprint",
        facts: &timer_facts,
        links: &[],
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &timer_spec,
        &|m, q| {
            ok(m.commit(sched_timer.clone()));
            ok(q.commit(sched_timer.clone()));
            m.advance_to(LogicalTime::from_millis(100));
            q.advance_to(LogicalTime::from_millis(100));
        },
        &[
            step_with_model(model, consume_timer.clone()),
            step_with_model(model, cancel_timer.clone()),
            step_with_model(model, timer_bystander.clone()),
        ],
        &[
            step_with_model(model, consume_timer),
            step_mutated(model, cancel_timer, |fp| fp.write_timers.clear()),
            step_with_model(model, timer_bystander),
        ],
    );

    let [first_win, second_win, obs_other] = ["obs-w0", "obs-w1", "obs-bys"].map(|id| fk(ITEM, id));
    let oid = ObservationId("obs-race".to_owned());
    let obs = Observed {
        id: oid.clone(),
        provenance: Provenance {
            source: "dpor-oracle".to_owned(),
            source_id: "src-1".to_owned(),
            observed_at: LogicalTime::from_millis(50),
            mapping_version: "v1".to_owned(),
        },
        input: payload(42),
    };
    let first_consumer = put(&first_win, 0, 1).consuming(Consumed::Observation { id: oid.clone() });
    let second_consumer = put(&second_win, 0, 2).consuming(Consumed::Observation { id: oid });
    let obs_bystander = put(&obs_other, 0, 9);
    let obs_facts = [first_win, second_win, obs_other];
    let obs_spec = OracleSpec {
        label: "dropped_observation_idempotency_footprint",
        facts: &obs_facts,
        links: &[],
        expect_strict_reduction: true,
    };
    assert_planted_defect_caught(
        &oracle,
        &obs_spec,
        &|m, q| assert!(m.inject(obs.clone()) && ok(q.inject(&obs))),
        &[
            step_with_model(model, first_consumer.clone()),
            step_with_model(model, second_consumer.clone()),
            step_with_model(model, obs_bystander.clone()),
        ],
        &[
            step_mutated(model, first_consumer, |fp| fp.idempotency_keys.clear()),
            step_mutated(model, second_consumer, |fp| fp.idempotency_keys.clear()),
            step_with_model(model, obs_bystander),
        ],
    );
}

#[test]
fn dpor_planted_predicate_read_barrier_defect_vs_real_cell_oracle() {
    let oracle = CellOracle::new();
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);
    let [seeded, inserted, marker] = ["pred-a", "pred-b", "pred-mark"].map(|id| fk(ITEM, id));
    let query = PredicateQuery {
        object_type: ObjectTypeName(ITEM.to_owned()),
        filter: BTreeMap::from([("v".to_owned(), JsonValue::from(1))]),
        window: None,
    };
    let (mut mem_probe, mut sql_probe) = oracle.hosts();
    seed_both(
        &mut mem_probe,
        &mut sql_probe,
        std::slice::from_ref(&seeded),
    );
    let mem_members: Vec<_> = some(ok(mem_probe.read_predicate(&query, 16, u64::MAX)))
        .iter()
        .map(PredicateObject::member)
        .collect();
    let sql_members: Vec<_> = some(ok(sql_probe.read_predicate(&query, 16, u64::MAX)))
        .iter()
        .map(PredicateObject::member)
        .collect();
    assert_eq!(mem_members, sql_members);
    assert_eq!(mem_members.len(), 1);
    let pred_commit = Commit {
        predicate_reads: vec![PredicateReadExpectation {
            predicate: query,
            members: mem_members,
        }],
        ..put(&marker, 0, 7)
    };
    let insert_matching = put(&inserted, 0, 1);
    let facts = [seeded.clone(), inserted, marker];
    let spec = OracleSpec {
        label: "dropped_predicate_read_global_barrier",
        facts: &facts,
        links: &[],
        expect_strict_reduction: false,
    };
    assert_planted_defect_caught(
        &oracle,
        &spec,
        &|m, q| seed_both(m, q, std::slice::from_ref(&seeded)),
        &[
            step_with_model(model, pred_commit.clone()),
            step_with_model(model, insert_matching.clone()),
        ],
        &[
            step_mutated(model, pred_commit, |fp| fp.global_barrier = false),
            step_with_model(model, insert_matching),
        ],
    );
}

fn run_acyclic_graph_oracle(
    edges: &[(usize, usize)],
    sched: &[(usize, usize)],
) -> Vec<((usize, usize), bool)> {
    let mut adj: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut outcome = Vec::with_capacity(sched.len());
    for &(actor, step) in sched {
        let (src, dst) = some(edges.get(actor).copied());
        let mut stack = vec![dst];
        let mut seen = BTreeSet::new();
        let mut creates_cycle = false;
        while let Some(node) = stack.pop() {
            if node == src {
                creates_cycle = true;
                break;
            }
            if !seen.insert(node) {
                continue;
            }
            if let Some(nexts) = adj.get(&node) {
                stack.extend(nexts.iter().copied());
            }
        }
        if !creates_cycle {
            adj.entry(src).or_default().push(dst);
        }
        outcome.push(((actor, step), !creates_cycle));
    }
    outcome.sort_unstable();
    outcome
}

#[test]
fn dpor_planted_acyclic_three_edge_cycle_defect_vs_graph_oracle() {
    let mut oracle = CellOracle::new();
    some(oracle.0.get_mut(0).and_then(|ty| ty.links.get_mut(0))).acyclic = true;
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);
    let [node_a, node_b, node_c] = ["ca", "cb", "cc"].map(|id| fk(ITEM, id));
    let commits = [
        link_add(&node_a, PARENT, &node_b),
        link_add(&node_b, PARENT, &node_c),
        link_add(&node_c, PARENT, &node_a),
    ];
    let graph_edges = [(0_usize, 1_usize), (1, 2), (2, 0)];
    let naive = naive_schedules_for(&[1, 1, 1]);
    let naive_outcomes: BTreeSet<_> = naive
        .iter()
        .map(|sched| run_acyclic_graph_oracle(&graph_edges, sched))
        .collect();
    assert_eq!(naive_outcomes.len(), 3);

    let model_control: Vec<Actor> = commits
        .iter()
        .cloned()
        .map(|commit| step_with_model(model, commit))
        .collect();
    let modelless_control: Vec<Actor> = commits
        .iter()
        .cloned()
        .map(|commit| vec![DporStep::new(footprint_of_commit(&commit), commit)])
        .collect();
    let nodes = [node_a, node_b, node_c];
    let reads = nodes.clone().map(|key| (key, PARENT));
    let spec = OracleSpec {
        label: "three-edge cycle",
        facts: &nodes,
        links: &reads,
        expect_strict_reduction: false,
    };
    let setup = |mem: &mut MemHost, sql: &mut SqlHost| seed_both(mem, sql, &nodes);
    for schedule in &naive {
        let expected = run_acyclic_graph_oracle(&graph_edges, schedule);
        let actual = oracle.run_schedule(&spec, &setup, &model_control, schedule);
        for ((actor, step), accepted) in expected {
            let tag = if accepted {
                CellTag::Ok
            } else {
                CellTag::Cycle
            };
            assert_eq!(
                actual.tags.get(actor),
                Some(&((actor, step), tag)),
                "{schedule:?}"
            );
            let (_, target) = some(graph_edges.get(actor));
            let targets = if accepted {
                vec![some(nodes.get(*target)).clone()]
            } else {
                Vec::new()
            };
            assert_eq!(actual.links.get(actor), Some(&targets), "{schedule:?}");
        }
    }
    for (label, control) in [
        ("acyclic_model_control", &model_control),
        ("acyclic_modelless_control", &modelless_control),
    ] {
        let rep = DporExplorer::default().explore(control, |sched| {
            run_acyclic_graph_oracle(&graph_edges, sched)
        });
        assert!(
            !rep.truncated
                && rep.traces_explored == 6
                && rep.races_detected >= 1
                && rep.backtrack_points >= 1
                && rep.outcomes.into_iter().collect::<BTreeSet<_>>() == naive_outcomes,
            "{label}: failed to cover all 3 losing edges of 3-node cycle"
        );
    }

    let defective: Vec<Actor> = commits
        .into_iter()
        .map(|commit| step_mutated(model, commit, |fp| fp.global_barrier = false))
        .collect();
    let defect_rep = DporExplorer::default().explore(&defective, |sched| {
        run_acyclic_graph_oracle(&graph_edges, sched)
    });
    let defect_outcomes: BTreeSet<_> = defect_rep.outcomes.into_iter().collect();
    assert!(
        !defect_rep.truncated
            && defect_rep.traces_explored == 1
            && defect_rep.races_detected == 0
            && defect_outcomes.len() == 1
            && defect_outcomes.len() < naive_outcomes.len(),
        "dropped acyclic barrier should miss 2 of 3 cycle losers, got traces={} outcomes={}",
        defect_rep.traces_explored,
        defect_outcomes.len()
    );
    record_defect(
        "dropped_acyclic_global_barrier",
        naive_outcomes.len(),
        defect_outcomes.len(),
    );
}

#[test]
fn dpor_multi_step_real_cell_oracle_matches_naive_exhaustive_schedules() {
    let oracle = CellOracle::new();
    let catalog = TypeCatalog::new(&oracle.0);
    let model = CommitModel::new(&catalog);

    let [item_x, item_y, item_z, item_w] = ["mx", "my", "mz", "mw"].map(|id| fk(ITEM, id));
    let slot_one = fk(SLOT, "ms1");
    let cas_seed = vec![
        item_x.clone(),
        item_y.clone(),
        item_z.clone(),
        slot_one.clone(),
    ];
    let cas_actors = [
        vec![
            DporStep::from_commit_with_model(model, put(&item_x, 1, 10)),
            DporStep::from_commit_with_model(model, link_add(&item_x, SLOT_LINK, &slot_one)),
        ],
        vec![
            DporStep::from_commit_with_model(model, fact_read_and_put(&item_x, 1, &item_w, 0, 20)),
            DporStep::from_commit_with_model(model, link_add(&item_y, SLOT_LINK, &slot_one)),
        ],
        vec![DporStep::from_commit_with_model(model, put(&item_z, 1, 30))],
    ];
    let cas_facts = [item_x.clone(), item_y.clone(), item_z, item_w];
    let cas_links = [(item_x, SLOT_LINK), (item_y, SLOT_LINK)];
    let cas_spec = OracleSpec {
        label: "multi_step_cas_and_from_one_slot",
        facts: &cas_facts,
        links: &cas_links,
        expect_strict_reduction: true,
    };
    let (cas_outcomes, cas_traces) = assert_control_matches_naive_oracle(
        &oracle,
        &cas_spec,
        &|m, q| seed_both(m, q, &cas_seed),
        &cas_actors,
    );
    assert!(
        cas_outcomes.len() == 4 && cas_traces == 4,
        "expected 4 distinct real-cell outcomes and 4 reduced traces out of 30, got outcomes={} traces={cas_traces}",
        cas_outcomes.len()
    );

    let [node_a, node_b, node_c, flag, derived] =
        ["ba", "bb", "bc", "bflag", "bd"].map(|id| fk(ITEM, id));
    let delete_seed = vec![node_a.clone(), node_b.clone(), node_c.clone()];
    let delete_actors = [
        vec![
            DporStep::from_commit_with_model(model, link_add(&node_a, PARENT, &node_b)),
            DporStep::from_commit_with_model(model, put(&node_c, 1, 2)),
        ],
        vec![DporStep::from_commit_with_model(
            model,
            fact_delete(&node_b, 1),
        )],
        vec![
            DporStep::from_commit_with_model(
                model,
                link_read_empty_and_put(&node_a, PARENT, &flag, 1),
            ),
            DporStep::from_commit_with_model(model, fact_read_and_put(&node_c, 1, &derived, 0, 1)),
        ],
    ];
    let delete_facts = [node_a.clone(), node_b, node_c, flag, derived];
    let delete_links = [(node_a, PARENT)];
    let delete_spec = OracleSpec {
        label: "multi_step_delete_link_read_and_cas",
        facts: &delete_facts,
        links: &delete_links,
        expect_strict_reduction: true,
    };
    let (delete_outcomes, delete_traces) = assert_control_matches_naive_oracle(
        &oracle,
        &delete_spec,
        &|m, q| seed_both(m, q, &delete_seed),
        &delete_actors,
    );
    assert!(
        delete_outcomes.len() == 6 && delete_traces == 8,
        "expected 6 distinct real-cell outcomes and 8 reduced traces out of 30, got outcomes={} traces={delete_traces}",
        delete_outcomes.len()
    );
}
