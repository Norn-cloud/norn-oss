#![cfg(feature = "native")]
//! DPOR concurrency verification suites over `CellCommit` interleavings.
//!
//! Uses [`norn_testkit::dpor::DporExplorer`] to explore one representative
//! schedule per Mazurkiewicz equivalence class across `MemoryCell` (ring-0)
//! and `SqliteCell` (ring-1), asserting invariant preservation, deterministic
//! conflict/rejection behavior, ring-0/ring-1 parity, and linearizability.

use super::common;
use norn_cell::{HostStore, SqliteCell};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, CommitError, CommitModel, CommitReceipt, Consumed,
    Effect, FactEvent, FactExpectation, FactKey, FactMutation, FactVersion, FactWrite,
    FreshnessPolicy, Generation, IdempotencyKey, LinkKey, LinkMutation, LinkWrite, LogicalTime,
    ObservationId, Observed, Provenance, Timer, TimerId, TypeCatalog,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::dpor::{DporExplorer, DporReport, DporStep};
use serde_json::json;

type MemHost = MemoryCell<FactEvent, JsonObject, JsonObject>;
type SqlHost = SqliteCell<FactEvent, JsonObject, JsonObject>;
type Commit = CellCommit<FactEvent, JsonObject, JsonObject>;
type Actor = Vec<DporStep<Commit>>;

const ITEM: &str = "dpor.Item";
const SPECIAL: &str = "dpor.SpecialItem";
const AUDIT: &str = "dpor.Audit";
const SLOT: &str = "dpor.Slot";
const PARENT: &str = "parent";
const SLOT_LINK: &str = "slot";

#[track_caller]
fn ok<T, E: std::fmt::Debug>(res: Result<T, E>) -> T {
    res.unwrap_or_else(|e| unreachable!("{e:?}"))
}

#[track_caller]
fn some<T>(opt: Option<T>) -> T {
    opt.unwrap_or_else(|| unreachable!("expected Some"))
}

fn fk(ty: &str, id: &str) -> FactKey {
    FactKey::new(ty, id)
}
fn val(v: i64) -> JsonObject {
    JsonObject::from([("v".to_owned(), JsonValue::from(v))])
}
fn one(c: Commit) -> Actor {
    vec![DporStep::from_commit(c)]
}
fn one_m(m: CommitModel<'_, '_>, c: Commit) -> Actor {
    vec![DporStep::from_commit_with_model(m, c)]
}

fn put(k: &FactKey, exp: u64, v: i64) -> Commit {
    Commit {
        writes: vec![FactWrite {
            key: k.clone(),
            expected: FactVersion(exp),
            mutation: FactMutation::Put { values: val(v) },
        }],
        ..Commit::empty()
    }
}

fn link_add(s: &FactKey, link: &str, d: &FactKey) -> Commit {
    Commit {
        links: vec![LinkWrite {
            key: LinkKey::new(s.clone(), link, d.clone()),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: JsonObject::new(),
            },
        }],
        ..Commit::empty()
    }
}

fn cmd(id: &str, generation: u64, idem: &str, v: i64, audit: Option<&str>) -> Commit {
    let writes = audit.map_or_default(|k| put(&fk(AUDIT, k), 0, v).writes);
    Commit {
        writes,
        effects: vec![Effect::Perform(Command {
            id: CommandId(id.to_owned()),
            generation: Generation(generation),
            idempotency_key: IdempotencyKey(idem.to_owned()),
            freshness: FreshnessPolicy::AppendOnly,
            deadline: None,
            payload: val(v),
        })],
        ..Commit::empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tag {
    Ok,
    Conflict,
    LinkCardinality,
    Cycle,
    NotPending,
}

fn tag<X: std::fmt::Debug>(res: &Result<CommitReceipt, CommitError<X>>) -> Tag {
    match res {
        Ok(_) => Tag::Ok,
        Err(CommitError::Conflict { .. }) => Tag::Conflict,
        Err(CommitError::LinkCardinality { .. }) => Tag::LinkCardinality,
        Err(CommitError::NotPending { .. }) => Tag::NotPending,
        Err(CommitError::EffectiveValues { reason, .. })
            if reason.ends_with("would create a cycle") =>
        {
            Tag::Cycle
        }
        Err(other) => unreachable!("unexpected commit error: {other:?}"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snap {
    facts: Vec<(FactKey, FactVersion, Option<i64>)>,
    links: Vec<(FactKey, String, Vec<FactKey>)>,
    due_timer: Option<String>,
    pending_obs: Option<String>,
}

fn snap<H: CellHost>(h: &mut H, facts: &[FactKey], links: &[(FactKey, &str)]) -> Snap {
    let facts = facts
        .iter()
        .map(|k| {
            let st = ok(h.load(k));
            let v = st
                .values
                .and_then(|m| m.get("v").and_then(JsonValue::as_i64));
            (k.clone(), st.version, v)
        })
        .collect();
    let links = links
        .iter()
        .map(|(s, l)| {
            let mut ts: Vec<FactKey> = some(ok(h.read_link_targets(s, l, 16, 4096)))
                .into_iter()
                .map(|t| t.key.target)
                .collect();
            ts.sort();
            (s.clone(), (*l).to_owned(), ts)
        })
        .collect();
    Snap {
        facts,
        links,
        due_timer: ok(h.clock()).map(|d| d.timer.id.0),
        pending_obs: ok(h.observe()).map(|o| o.id.0),
    }
}

struct Trace {
    sched: Vec<(usize, usize)>,
    tags: Vec<((usize, usize), Tag)>,
    snap: Snap,
}

impl Trace {
    fn tag(&self, a: usize, s: usize) -> Tag {
        some(self.tags.iter().find(|&&(id, _)| id == (a, s))).1
    }
    fn val(&self, k: &FactKey) -> Option<i64> {
        self.snap
            .facts
            .iter()
            .find(|(x, _, _)| x == k)
            .and_then(|(_, _, v)| *v)
    }
}

struct Suite(Vec<ObjectTypeDef>);

impl Suite {
    fn new() -> Self {
        Self(ok(serde_json::from_value(json!([
            {"name": ITEM, "properties": [{"id": "v", "type": {"kind": "integer"}}], "links": [
                {"id": PARENT, "target": ITEM, "cardinality": {"to": "one", "from": "many"}},
                {"id": SLOT_LINK, "target": SLOT, "cardinality": {"to": "many", "from": "one"}}
            ]},
            {"name": SPECIAL, "extends": ITEM},
            {"name": AUDIT, "properties": [{"id": "v", "type": {"kind": "integer"}}]},
            {"name": SLOT, "properties": [{"id": "v", "type": {"kind": "integer"}}]}
        ]))))
    }

    fn hosts(&self) -> (MemHost, SqlHost) {
        let mem =
            MemoryCell::new(|c: &Command<JsonObject>| c.payload.clone()).with_types(self.0.clone());
        let store = ok(HostStore::open_in_memory(common::model_of(&self.0)));
        let sql = ok(SqliteCell::new(
            store,
            "org_dpor/test",
            |c: &Command<JsonObject>| c.payload.clone(),
        ));
        (mem, sql)
    }

    /// Runs `DporExplorer` on both `MemoryCell` and `SqliteCell`, asserting
    /// ring-0/ring-1 parity and linearizability against serial replay.
    fn assert_oracle(
        &self,
        setup: impl Fn(&mut MemHost, &mut SqlHost),
        actors: &[Actor],
        facts: &[FactKey],
        links: &[(FactKey, &str)],
    ) -> DporReport<Trace> {
        DporExplorer::default().explore(actors, |sched| {
            let (mut mem, mut sql) = self.hosts();
            setup(&mut mem, &mut sql);
            let (mut tags, mut accepted) = (Vec::with_capacity(sched.len()), Vec::new());
            for &(a, s) in sched {
                let c = &some(actors.get(a).and_then(|v| v.get(s))).payload;
                let (m, q) = (tag(&mem.commit(c.clone())), tag(&sql.commit(c.clone())));
                assert_eq!(m, q, "ring-0/ring-1 divergence at ({a},{s}) in {sched:?}");
                if m == Tag::Ok {
                    accepted.push(c);
                }
                tags.push(((a, s), m));
            }
            let (ms, ss) = (snap(&mut mem, facts, links), snap(&mut sql, facts, links));
            assert_eq!(ms, ss, "state divergence on {sched:?}");
            let (mut rm, mut rs) = self.hosts();
            setup(&mut rm, &mut rs);
            for c in accepted {
                ok(rm.commit(c.clone()));
                ok(rs.commit(c.clone()));
            }
            assert_eq!(ms, snap(&mut rm, facts, links), "mem not linearizable");
            assert_eq!(ss, snap(&mut rs, facts, links), "sql not linearizable");
            Trace {
                sched: sched.to_vec(),
                tags,
                snap: ms,
            }
        })
    }

    fn competing_consume(
        &self,
        setup: impl Fn(&mut MemHost, &mut SqlHost),
        consumed: Consumed,
        pfx: &str,
    ) {
        let (w0, w1) = (
            fk(AUDIT, &format!("{pfx}-0")),
            fk(AUDIT, &format!("{pfx}-1")),
        );
        let actors = [
            one(put(&w0, 0, 1).consuming(consumed.clone())),
            one(put(&w1, 0, 2).consuming(consumed)),
        ];
        let rep = self.assert_oracle(setup, &actors, &[w0.clone(), w1.clone()], &[]);
        assert_exclusive(&rep, Tag::NotPending, |w, t| {
            assert_eq!(t.snap.pending_obs, None);
            assert_eq!(t.val(&w0), (w == 0).then_some(1));
            assert_eq!(t.val(&w1), (w == 1).then_some(2));
        });
    }
}

fn seed(mem: &mut MemHost, sql: &mut SqlHost, keys: &[&FactKey]) {
    for &k in keys {
        let c = put(k, 0, 1);
        ok(mem.commit(c.clone()));
        ok(sql.commit(c));
    }
}

fn assert_exclusive(rep: &DporReport<Trace>, loser: Tag, check: impl Fn(usize, &Trace)) {
    assert!(!rep.truncated);
    assert_eq!(rep.traces_explored, 2);
    assert!(rep.races_detected >= 1);
    for t in &rep.outcomes {
        match (t.tag(0, 0), t.tag(1, 0)) {
            (Tag::Ok, l) if l == loser => check(0, t),
            (l, Tag::Ok) if l == loser => check(1, t),
            other => unreachable!("expected exclusive winner/{loser:?}, got {other:?}"),
        }
    }
}

/// Negative/regression sanity: independent footprints collapse to 1 class,
/// conflicting footprints explore both orders, and `CommitModel` distinguishes
/// unrelated root types while preserving subtype/supertype conflicts.
#[test]
fn dpor_reduction_sanity_independent_vs_conflicting_and_model_canonicalization() {
    let s = Suite::new();
    let cat = TypeCatalog::new(&s.0);
    let model = CommitModel::new(&cat);

    let ks = ["a1", "a2", "b1", "b2", "c1", "c2"].map(|id| fk(ITEM, id));
    let indep: Vec<Actor> = ks
        .as_chunks::<2>()
        .0
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let b = i64::try_from(i * 2 + 1).expect("idx");
            vec![
                DporStep::from_commit(put(&p[0], 0, b)),
                DporStep::from_commit(put(&p[1], 0, b + 1)),
            ]
        })
        .collect();
    let rep = Suite::assert_oracle(&s, |_, _| {}, &indep, &ks, &[]);
    assert_eq!(rep.total_naive_interleavings, 90);
    assert_eq!(
        (rep.traces_explored, rep.races_detected, rep.truncated),
        (1, 0, false)
    );
    for (i, k) in ks.iter().enumerate() {
        assert_eq!(
            rep.outcomes[0].val(k),
            Some(i64::try_from(i + 1).expect("i"))
        );
    }

    let sh = fk(ITEM, "shared");
    let rep = Suite::assert_oracle(
        &s,
        |_, _| {},
        &[one(put(&sh, 0, 10)), one(put(&sh, 0, 20))],
        std::slice::from_ref(&sh),
        &[],
    );
    assert_exclusive(&rep, Tag::Conflict, |w, t| {
        assert_eq!(t.val(&sh), Some(if w == 0 { 10 } else { 20 }));
    });
    let scheds: Vec<&[(usize, usize)]> = rep.outcomes.iter().map(|t| t.sched.as_slice()).collect();
    assert!(scheds.contains(&&[(0, 0), (1, 0)][..]) && scheds.contains(&&[(1, 0), (0, 0)][..]));

    let (ki, ka) = (fk(ITEM, "same-id"), fk(AUDIT, "same-id"));
    let pair = [ki.clone(), ka.clone()];
    assert_eq!(
        Suite::assert_oracle(
            &s,
            |_, _| {},
            &[one(put(&ki, 0, 1)), one(put(&ka, 0, 2))],
            &pair,
            &[]
        )
        .traces_explored,
        2
    );
    let ma = Suite::assert_oracle(
        &s,
        |_, _| {},
        &[one_m(model, put(&ki, 0, 1)), one_m(model, put(&ka, 0, 2))],
        &pair,
        &[],
    );
    assert_eq!((ma.traces_explored, ma.races_detected), (1, 0));

    let (sup, sub) = (fk(ITEM, "sub-1"), fk(SPECIAL, "sub-1"));
    let hr = Suite::assert_oracle(
        &s,
        |_, _| {},
        &[
            one_m(model, put(&sup, 0, 11)),
            one_m(model, put(&sub, 0, 22)),
        ],
        std::slice::from_ref(&sup),
        &[],
    );
    assert_eq!(hr.traces_explored, 2);
    assert!(hr.races_detected >= 1);
}

/// Concurrent CAS updates with an independent actor and read-expectation conflict.
#[test]
fn dpor_fact_cas_and_read_expectation_interleavings() {
    let s = Suite::new();
    let (a1, a2, aud) = (fk(ITEM, "acct-1"), fk(ITEM, "acct-2"), fk(AUDIT, "audit-1"));
    let cas = [
        one(put(&a1, 1, 100)),
        one(put(&a1, 1, 200)),
        one(put(&a2, 1, 300)),
    ];
    let rep = Suite::assert_oracle(
        &s,
        |m, q| seed(m, q, &[&a1, &a2]),
        &cas,
        &[a1.clone(), a2.clone()],
        &[],
    );
    assert_eq!(rep.total_naive_interleavings, 6);
    assert_exclusive(&rep, Tag::Conflict, |w, t| {
        assert_eq!((t.tag(2, 0), t.val(&a2)), (Tag::Ok, Some(300)));
        assert_eq!(t.val(&a1), Some(if w == 0 { 100 } else { 200 }));
    });

    let reader = Commit {
        reads: vec![FactExpectation {
            key: a1.clone(),
            expected: FactVersion(1),
        }],
        ..put(&aud, 0, 99)
    };
    let rep = Suite::assert_oracle(
        &s,
        |m, q| seed(m, q, &[&a1]),
        &[one(reader), one(put(&a1, 1, 50))],
        &[a1.clone(), aud.clone()],
        &[],
    );
    assert_eq!(rep.traces_explored, 2);
    for t in &rep.outcomes {
        assert_eq!((t.tag(1, 0), t.val(&a1)), (Tag::Ok, Some(50)));
        let exp = if t.sched[0].0 == 0 {
            (Tag::Ok, Some(99))
        } else {
            (Tag::Conflict, None)
        };
        assert_eq!((t.tag(0, 0), t.val(&aud)), exp);
    }
}

/// Concurrent `to: one` and `from: one` link cardinality races.
#[test]
fn dpor_link_cardinality_to_one_and_from_one_interleavings() {
    let s = Suite::new();
    let (na, nb) = (fk(ITEM, "node-a"), fk(ITEM, "node-b"));
    let (t1, t2, t3, sx) = (
        fk(ITEM, "t1"),
        fk(ITEM, "t2"),
        fk(ITEM, "t3"),
        fk(SLOT, "sx"),
    );
    let init = |m: &mut MemHost, q: &mut SqlHost| seed(m, q, &[&na, &nb, &t1, &t2, &t3, &sx]);

    let catalog = TypeCatalog::new(&s.0);
    let model = CommitModel::new(&catalog);
    let to_one = [
        one_m(model, link_add(&na, PARENT, &t1)),
        one_m(model, link_add(&na, PARENT, &t2)),
        one_m(model, link_add(&nb, PARENT, &t3)),
    ];
    let rep = Suite::assert_oracle(
        &s,
        init,
        &to_one,
        &[],
        &[(na.clone(), PARENT), (nb.clone(), PARENT)],
    );
    assert_eq!(rep.total_naive_interleavings, 6);
    assert_exclusive(&rep, Tag::LinkCardinality, |w, t| {
        assert_eq!(t.tag(2, 0), Tag::Ok);
        assert_eq!(t.snap.links[1].2, vec![t3.clone()]);
        assert_eq!(
            t.snap.links[0].2,
            vec![if w == 0 { t1.clone() } else { t2.clone() }]
        );
    });

    let from_one = [
        one_m(model, link_add(&na, SLOT_LINK, &sx)),
        one_m(model, link_add(&nb, SLOT_LINK, &sx)),
    ];
    let q_from = [(na.clone(), SLOT_LINK), (nb.clone(), SLOT_LINK)];
    let rep = Suite::assert_oracle(&s, init, &from_one, &[], &q_from);
    assert_exclusive(&rep, Tag::LinkCardinality, |w, t| {
        let (la, lb) = (&t.snap.links[0].2, &t.snap.links[1].2);
        assert_eq!(la.len() + lb.len(), 1, "from: one violated");
        let (win, lose) = if w == 0 { (la, lb) } else { (lb, la) };
        assert_eq!(
            (win.as_slice(), lose.as_slice()),
            (std::slice::from_ref(&sx), &[][..])
        );
    });
}

/// Shared idempotency keys, command generation monotonicity, and competing result consumers.
#[test]
fn dpor_idempotency_keys_and_command_interleavings() {
    let s = Suite::new();
    let idem = [
        one(cmd("cmd-a", 1, "idem-1", 10, Some("a"))),
        one(cmd("cmd-b", 1, "idem-1", 20, Some("b"))),
    ];
    let rep = Suite::assert_oracle(&s, |_, _| {}, &idem, &[fk(AUDIT, "a"), fk(AUDIT, "b")], &[]);
    assert_eq!(rep.traces_explored, 2);
    assert!(rep.races_detected >= 1);

    let gens = [
        one(cmd("cmd-x", 1, "x/1", 10, None)),
        one(cmd("cmd-x", 2, "x/2", 20, None)),
    ];
    let rep = DporExplorer::default().explore(&gens, |sched| {
        let (mut mem, mut sql) = s.hosts();
        for &(a, st) in sched {
            mem.commit(gens[a][st].payload.clone()).expect("mem");
            sql.commit(gens[a][st].payload.clone()).expect("sql");
        }
        let (mp, sp) = (
            mem.perform().expect("m").expect("p"),
            sql.perform().expect("s").expect("p"),
        );
        assert_eq!(mp, sp);
        assert_eq!((mem.executions(), sql.executions().expect("e")), (1, 1));
        mp
    });
    assert_eq!(rep.traces_explored, 2);
    for p in &rep.outcomes {
        assert_eq!(
            (&p.command, p.generation, &p.input),
            (&CommandId("cmd-x".to_owned()), Generation(2), &val(20))
        );
    }

    s.competing_consume(
        |m, q| {
            let c = cmd("cmd-r", 1, "r/1", 7, None);
            m.commit(c.clone()).expect("m");
            q.commit(c).expect("q");
            assert!(m.perform().expect("m").is_some() && q.perform().expect("q").is_some());
        },
        Consumed::Result {
            command: CommandId("cmd-r".to_owned()),
            generation: Generation(1),
        },
        "res-w",
    );
}

/// Timer consume-vs-cancel and competing observation consumer interleavings.
#[test]
fn dpor_timer_consume_vs_cancel_and_observation_interleavings() {
    let s = Suite::new();
    let (fired, cancelled) = (fk(AUDIT, "t-fired"), fk(AUDIT, "t-cancelled"));
    let sched_timer = Commit {
        effects: vec![Effect::Schedule(Timer {
            id: TimerId("t-1".to_owned()),
            due: LogicalTime::from_millis(100),
            payload: val(1),
        })],
        ..Commit::empty()
    };
    let (mut probe, _) = s.hosts();
    probe.commit(sched_timer.clone()).expect("probe");
    probe.advance_to(LogicalTime::from_millis(100));
    let due_cons = probe.clock().expect("clock").expect("due").consumed();

    let cancel = Commit {
        effects: vec![Effect::CancelTimer(TimerId("t-1".to_owned()))],
        ..put(&cancelled, 0, 1)
    };
    let rep = Suite::assert_oracle(
        &s,
        |m, q| {
            m.commit(sched_timer.clone()).expect("m");
            q.commit(sched_timer.clone()).expect("q");
            m.advance_to(LogicalTime::from_millis(100));
            q.advance_to(LogicalTime::from_millis(100));
        },
        &[one(put(&fired, 0, 1).consuming(due_cons)), one(cancel)],
        &[fired.clone(), cancelled.clone()],
        &[],
    );
    assert_eq!(rep.traces_explored, 2);
    for t in &rep.outcomes {
        assert_eq!(
            (&t.snap.due_timer, t.tag(1, 0), t.val(&cancelled)),
            (&None, Tag::Ok, Some(1))
        );
        let exp = if t.sched[0].0 == 0 {
            (Tag::Ok, Some(1))
        } else {
            (Tag::NotPending, None)
        };
        assert_eq!((t.tag(0, 0), t.val(&fired)), exp);
    }

    let oid = ObservationId("obs-1".to_owned());
    let obs = Observed {
        id: oid.clone(),
        provenance: Provenance {
            source: "dpor-test".to_owned(),
            source_id: "src-1".to_owned(),
            observed_at: LogicalTime::from_millis(50),
            mapping_version: "v1".to_owned(),
        },
        input: val(42),
    };
    s.competing_consume(
        |m, q| assert!(m.inject(obs.clone()) && q.inject(&obs).expect("inject")),
        Consumed::Observation { id: oid },
        "obs-w",
    );
}

fn oracle_schedules(actors: usize, steps: usize) -> Vec<Vec<(usize, usize)>> {
    let mut naive = vec![vec![]];
    for _ in 0..actors.saturating_mul(steps) {
        naive = naive
            .into_iter()
            .flat_map(|prefix| {
                (0..actors).filter_map(move |a| {
                    let step = prefix.iter().filter(|&&(p, _)| p == a).count();
                    (step < steps).then(|| [prefix.clone(), vec![(a, step)]].concat())
                })
            })
            .collect();
    }
    naive
}

#[test]
fn dpor_opposite_acyclic_edges_have_both_winners() {
    let mut s = Suite::new();
    s.0[0].links[0].acyclic = true;
    let catalog = TypeCatalog::new(&s.0);
    let model = CommitModel::new(&catalog);
    let [a, b] = ["a", "b"].map(|id| fk(ITEM, id));
    let edges = [link_add(&a, PARENT, &b), link_add(&b, PARENT, &a)];
    for actors in [edges.clone().map(one), edges.map(|c| one_m(model, c))] {
        let rep = Suite::assert_oracle(
            &s,
            |m, q| seed(m, q, &[&a, &b]),
            &actors,
            &[],
            &[(a.clone(), PARENT), (b.clone(), PARENT)],
        );
        let orders: Vec<_> = rep.outcomes.iter().map(|t| t.sched.clone()).collect();
        assert_eq!(orders, oracle_schedules(2, 1));
        assert_exclusive(&rep, Tag::Cycle, |winner, t| {
            assert_eq!(t.tag(t.sched[0].0, 0), Tag::Ok);
            assert_eq!(
                t.snap.links[winner].2,
                vec![if winner == 0 { b.clone() } else { a.clone() }]
            );
            assert_eq!(t.snap.links[1 - winner].2, Vec::<FactKey>::new());
        });
    }
}

/// Enumerate all six-event shuffles and compare their dependent pair orders
/// for every assignment of reads of x, writes of x and writes of y.
#[test]
fn dpor_matches_naive_dependency_orders() {
    use norn_testkit::dpor::Footprint;
    use std::collections::BTreeSet;
    let naive = oracle_schedules(3, 2);
    assert_eq!(naive.len(), 90);
    let ops = [
        Footprint::empty().with_read_fact("x"),
        Footprint::empty().with_write_fact("x"),
        Footprint::empty().with_write_fact("y"),
    ];
    norn_testkit::finite::check_property(0_usize..3_usize.pow(6), |mut code| {
        let actors = [(); 3].map(|()| {
            [(); 2]
                .map(|()| {
                    let op = code % 3;
                    code /= 3;
                    DporStep::new(ops[op].clone(), op)
                })
                .to_vec()
        });
        let class = |schedule: &[(usize, usize)]| {
            let mut pairs = BTreeSet::new();
            for (i, &(a, s)) in schedule.iter().enumerate() {
                for &(b, t) in &schedule[..i] {
                    if a != b
                        && matches!(
                            (actors[a][s].payload, actors[b][t].payload),
                            (0, 1) | (1, 0 | 1) | (2, 2)
                        )
                    {
                        pairs.insert(((b, t), (a, s)));
                    }
                }
            }
            pairs
        };
        let expected: BTreeSet<_> = naive.iter().map(|s| class(s)).collect();
        let rep = DporExplorer::new(expected.len()).explore(&actors, class);
        assert!(!rep.truncated, "{actors:?}");
        assert_eq!(rep.total_naive_interleavings, 90);
        assert_eq!(rep.traces_explored, expected.len(), "{actors:?}");
        assert_eq!(rep.outcomes.into_iter().collect::<BTreeSet<_>>(), expected);
        let short = DporExplorer::new(expected.len() - 1).explore(&actors, |_| ());
        assert!(short.truncated);
        assert_eq!(short.traces_explored, expected.len() - 1);
    });
}
