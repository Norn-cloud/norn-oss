#![cfg(feature = "native")]

use super::common;
use norn_cell::{HostStore, SqliteCell};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::{JsonObject, JsonValue};
use norn_kernel::{
    CellCommit, CellHost, Command, CommitError, CommitModel, CommitReceipt, FactEvent, FactKey,
    FactMutation, FactVersion, FactWrite, LinkKey, LinkMutation, LinkWrite, TypeCatalog,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::dpor::{DporExplorer, DporReport, DporStep, Footprint};
use serde_json::json;
use std::collections::BTreeSet;

#[path = "dpor_cell_interleavings/acyclic.rs"]
mod acyclic;
#[path = "dpor_cell_interleavings/equivalence.rs"]
pub(super) mod equivalence;
#[path = "dpor_cell_interleavings/oracle_defects.rs"]
mod oracle_defects;

type MemHost = MemoryCell<FactEvent, JsonObject, JsonObject>;
type SqlHost = SqliteCell<FactEvent, JsonObject, JsonObject>;
type Commit = CellCommit<FactEvent, JsonObject, JsonObject>;
type Actor = Vec<DporStep<Commit>>;

const ITEM: &str = "dpor.Item";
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
fn put(k: &FactKey, exp: u64, v: i64) -> Commit {
    Commit {
        writes: vec![FactWrite {
            key: k.clone(),
            expected: FactVersion(exp),
            mutation: FactMutation::Put {
                values: JsonObject::from([("v".to_owned(), JsonValue::from(v))]),
            },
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
    LinkCardinality,
    Cycle,
}
fn tag<X: std::fmt::Debug>(res: &Result<CommitReceipt, CommitError<X>>) -> Tag {
    match res {
        Ok(_) => Tag::Ok,
        Err(CommitError::LinkCardinality { .. }) => Tag::LinkCardinality,
        Err(CommitError::EffectiveValues { reason, .. })
            if reason.ends_with("would create a cycle") =>
        {
            Tag::Cycle
        }
        Err(other) => unreachable!("unexpected commit error: {other:?}"),
    }
}

struct Trace {
    sched: Vec<(usize, usize)>,
    tags: Vec<((usize, usize), Tag)>,
    links: Vec<Vec<FactKey>>,
}
impl Trace {
    fn tag(&self, a: usize, s: usize) -> Tag {
        some(self.tags.iter().find(|&&(id, _)| id == (a, s))).1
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
            {"name": SLOT, "properties": [{"id": "v", "type": {"kind": "integer"}}]}
        ]))))
    }
    fn hosts(&self) -> (MemHost, SqlHost) {
        let mem =
            MemoryCell::new(|c: &Command<JsonObject>| c.payload.clone()).with_types(self.0.clone());
        let sql = ok(SqliteCell::new(
            ok(HostStore::open_in_memory(common::model_of(&self.0))),
            "org_dpor/test",
            |c: &Command<JsonObject>| c.payload.clone(),
        ));
        (mem, sql)
    }
    fn explore(
        &self,
        seed_keys: &[FactKey],
        actors: &[Actor],
        queries: &[(FactKey, &str)],
    ) -> DporReport<Trace> {
        DporExplorer::default().explore(actors, |sched| {
            let (mut mem, mut sql) = self.hosts();
            for k in seed_keys {
                let c = put(k, 0, 1);
                ok(mem.commit(c.clone()));
                ok(sql.commit(c));
            }
            let mut tags = Vec::with_capacity(sched.len());
            for &(a, s) in sched {
                let c = &some(actors.get(a).and_then(|v| v.get(s))).payload;
                let (m, q) = (tag(&mem.commit(c.clone())), tag(&sql.commit(c.clone())));
                assert_eq!(m, q, "ring-0/ring-1 divergence at ({a},{s})");
                tags.push(((a, s), m));
            }
            let ml: Vec<Vec<FactKey>> = queries
                .iter()
                .map(|(s, l)| {
                    let mut ts: Vec<_> = some(ok(mem.read_link_targets(s, l, 16, 4096)))
                        .into_iter()
                        .map(|t| t.key.target)
                        .collect();
                    ts.sort();
                    ts
                })
                .collect();
            let sl: Vec<Vec<FactKey>> = queries
                .iter()
                .map(|(s, l)| {
                    let mut ts: Vec<_> = some(ok(sql.read_link_targets(s, l, 16, 4096)))
                        .into_iter()
                        .map(|t| t.key.target)
                        .collect();
                    ts.sort();
                    ts
                })
                .collect();
            assert_eq!(ml, sl, "state divergence on {sched:?}");
            Trace {
                sched: sched.to_vec(),
                tags,
                links: ml,
            }
        })
    }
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

fn assert_laws(rep: &DporReport<Trace>, loser: Tag, check: impl Fn(usize, &Trace)) {
    assert!(
        !rep.truncated
            && rep.traces_explored == 2
            && rep.outcomes.len() == 2
            && rep.races_detected >= 1
    );
    for t in &rep.outcomes {
        match (t.tag(0, 0), t.tag(1, 0)) {
            (Tag::Ok, l) if l == loser => check(0, t),
            (l, Tag::Ok) if l == loser => check(1, t),
            other => unreachable!("expected winner/{loser:?}, got {other:?}"),
        }
    }
}

#[test]
fn dpor_link_cardinality_to_one_and_from_one_interleavings() {
    let s = Suite::new();
    let [na, nb, t1, t2, t3] = ["na", "nb", "t1", "t2", "t3"].map(|id| fk(ITEM, id));
    let sx = fk(SLOT, "sx");
    let keys = vec![
        na.clone(),
        nb.clone(),
        t1.clone(),
        t2.clone(),
        t3.clone(),
        sx.clone(),
    ];
    let cat = TypeCatalog::new(&s.0);
    let m = CommitModel::new(&cat);
    let one_m = |c| vec![DporStep::from_commit_with_model(m, c)];
    let rep = s.explore(
        &keys,
        &[
            one_m(link_add(&na, PARENT, &t1)),
            one_m(link_add(&na, PARENT, &t2)),
            one_m(link_add(&nb, PARENT, &t3)),
        ],
        &[(na.clone(), PARENT), (nb.clone(), PARENT)],
    );
    assert_eq!(rep.total_naive_interleavings, 6);
    assert_laws(&rep, Tag::LinkCardinality, |w, t| {
        assert_eq!(t.tag(2, 0), Tag::Ok);
        assert_eq!(
            t.links[0],
            vec![if w == 0 { t1.clone() } else { t2.clone() }]
        );
        assert_eq!(t.links[1], vec![t3.clone()]);
    });
    let rep2 = s.explore(
        &keys,
        &[
            one_m(link_add(&na, SLOT_LINK, &sx)),
            one_m(link_add(&nb, SLOT_LINK, &sx)),
        ],
        &[(na, SLOT_LINK), (nb, SLOT_LINK)],
    );
    assert_laws(&rep2, Tag::LinkCardinality, |w, t| {
        assert_eq!(t.links[w], vec![sx.clone()]);
        assert_eq!(t.links[1 - w], Vec::<FactKey>::new());
    });
}

pub(super) fn acyclic_commit_regression() {
    acyclic::inherited_role_regression();
    let mut suite = Suite::new();
    some(suite.0.first_mut().and_then(|ty| ty.links.first_mut())).acyclic = true;
    let [a, b, c] = ["a", "b", "c"].map(|id| fk(ITEM, id));
    let mut cycle = link_add(&a, PARENT, &b);
    cycle.links.extend(link_add(&b, PARENT, &c).links);
    cycle.links.extend(link_add(&c, PARENT, &a).links);
    let mut reverse = link_add(&b, PARENT, &a);
    reverse.links.push(LinkWrite {
        key: LinkKey::new(a.clone(), PARENT, b.clone()),
        expected: FactVersion(1),
        mutation: LinkMutation::Remove,
    });
    let (mut mem, mut sql) = suite.hosts();
    let mut commit = |request: Commit, expected| {
        assert_eq!(tag(&mem.commit(request.clone())), expected);
        assert_eq!(tag(&sql.commit(request)), expected);
    };
    for key in [&a, &b, &c] {
        commit(put(key, 0, 1), Tag::Ok);
    }
    commit(cycle.clone(), Tag::Cycle);
    commit(link_add(&a, PARENT, &a), Tag::Cycle);
    commit(link_add(&a, PARENT, &b), Tag::Ok);
    commit(link_add(&b, PARENT, &a), Tag::Cycle);
    commit(reverse, Tag::Ok);
    for (source, expected) in [(a.clone(), Vec::new()), (b.clone(), vec![a.clone()])] {
        let actual = some(ok(sql.read_link_targets(&source, PARENT, 3, 4096)));
        assert_eq!(
            some(ok(mem.read_link_targets(&source, PARENT, 3, 4096))),
            actual
        );
        assert_eq!(
            actual.into_iter().map(|t| t.key.target).collect::<Vec<_>>(),
            expected
        );
    }
    let (mut mem, mut sql) = Suite::new().hosts();
    for key in [&a, &b, &c] {
        ok(mem.commit(put(key, 0, 1)));
        ok(sql.commit(put(key, 0, 1)));
    }
    ok(mem.commit(cycle.clone()));
    ok(sql.commit(cycle));
}

#[test]
fn dpor_opposite_acyclic_edges_have_both_winners() {
    let mut s = Suite::new();
    s.0[0].links[0].acyclic = true;
    let cat = TypeCatalog::new(&s.0);
    let m = CommitModel::new(&cat);
    let [a, b] = ["a", "b"].map(|id| fk(ITEM, id));
    let edges = [link_add(&a, PARENT, &b), link_add(&b, PARENT, &a)];
    for actors in [
        edges.clone().map(|c| vec![DporStep::from_commit(c)]),
        edges.map(|c| vec![DporStep::from_commit_with_model(m, c)]),
    ] {
        let rep = s.explore(
            &[a.clone(), b.clone()],
            &actors,
            &[(a.clone(), PARENT), (b.clone(), PARENT)],
        );
        let orders: Vec<_> = rep.outcomes.iter().map(|t| t.sched.clone()).collect();
        assert_eq!(orders, oracle_schedules(2, 1));
        assert_laws(&rep, Tag::Cycle, |w, t| {
            assert_eq!(t.links[w], vec![if w == 0 { b.clone() } else { a.clone() }]);
            assert_eq!(t.links[1 - w], Vec::<FactKey>::new());
        });
    }
}

#[test]
fn dpor_matches_naive_dependency_orders() {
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
        assert!(
            !rep.truncated
                && rep.total_naive_interleavings == 90
                && rep.traces_explored == expected.len()
        );
        assert_eq!(rep.outcomes.into_iter().collect::<BTreeSet<_>>(), expected);
        let short = DporExplorer::new(expected.len() - 1).explore(&actors, |_| ());
        assert!(short.truncated && short.traces_explored == expected.len() - 1);
    });
}
