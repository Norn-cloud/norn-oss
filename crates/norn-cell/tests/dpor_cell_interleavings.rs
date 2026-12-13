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
    CellCommit, CellHost, Command, CommitError, CommitModel, CommitReceipt, FactEvent, FactKey,
    FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation, LinkWrite, TypeCatalog,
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

    /// Runs `explorer` on both `MemoryCell` and `SqliteCell`, asserting
    /// ring-0/ring-1 parity and linearizability against serial replay.
    fn explore(
        &self,
        explorer: DporExplorer,
        setup: impl Fn(&mut MemHost, &mut SqlHost),
        actors: &[Actor],
        facts: &[FactKey],
        links: &[(FactKey, &str)],
    ) -> DporReport<Trace> {
        explorer.explore(actors, |sched| {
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
    let rep = s.explore(
        DporExplorer::default(),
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
    let rep = s.explore(DporExplorer::default(), init, &from_one, &[], &q_from);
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
        let rep = s.explore(
            DporExplorer::default(),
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
