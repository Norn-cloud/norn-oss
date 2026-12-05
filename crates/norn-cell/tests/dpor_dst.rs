//! Dynamic Partial-Order Reduction (DPOR) DST suites over real `SqliteCell` hosts.

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::NativeEngine;
use norn_cell::{CellStore, LedgerHead, Model, SqliteCell, StoreOptions};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, Command, CommandId, CommitModel, Effect, FactExpectation, FactKey,
    FactMutation, FactVersion, FactWrite, FreshnessPolicy, Generation, IdempotencyKey, LinkKey,
    LinkMutation, LinkReadExpectation, LinkWrite, LogicalTime, Timer, TimerId,
};
use norn_testkit::dpor::{
    DporExplorer, DporReport, DporStep, Footprint, footprint_of_commit as fp,
    footprint_of_commit_with_model as fpm,
};
use serde_json::{Value, json};

const ACC: &str = "dst.Account";
const NOTE: &str = "dst.Note";
const V0: FactVersion = FactVersion::ABSENT;
const V1: FactVersion = FactVersion(1);

type Host = SqliteCell<Value, String, String, NativeEngine>;
type Batch = CellCommit<Value, String, String>;
type Dump = BTreeMap<String, Vec<String>>;
type Actors = Vec<Vec<DporStep<Batch>>>;
type Verdict = Result<u64, &'static str>;

#[track_caller]
fn ok<T, E: std::fmt::Debug>(res: Result<T, E>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => unreachable!("{e:?}"),
    }
}

fn model() -> Model {
    let defs: Vec<ObjectTypeDef> = ok(serde_json::from_str(
        r#"[{"name":"dst.Account","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"balance","type":{"kind":"integer"}},{"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"locked"}]},"default":"open"}],"links":[{"id":"peer","target":"dst.Account","cardinality":{"to":"many","from":"many"}},{"id":"parent","target":"dst.Account","cardinality":{"to":"one","from":"many"}},{"id":"sole","target":"dst.Account","cardinality":{"to":"many","from":"one"}}]},{"name":"dst.Note","properties":[{"id":"tag","type":{"kind":"text"}}]},{"name":"dst.Base","properties":[{"id":"label","type":{"kind":"text"}}]},{"name":"dst.Child","extends":"dst.Base","properties":[{"id":"extra","type":{"kind":"text"}}]}]"#,
    ));
    ok(Model::from_definitions(&defs, &[]))
}

fn write_fact(ty: &str, id: &str, expected: FactVersion, vals: Value) -> Batch {
    let mut b = Batch::empty();
    let mutation = FactMutation::Put {
        values: ok(serde_json::from_value(vals)),
    };
    b.writes.push(FactWrite {
        key: FactKey::new(ty, id),
        expected,
        mutation,
    });
    b
}

fn acct(id: &str, v: FactVersion, bal: i64) -> Batch {
    let mut b = write_fact(
        ACC,
        id,
        v,
        json!({"id": id, "balance": bal, "status": "open"}),
    );
    b.events.push(json!(format!("account:{id}:{bal}")));
    b
}

fn lnk(s: &str, rel: &str, d: &str, expected: FactVersion) -> Batch {
    let mut b = Batch::empty();
    let add = LinkMutation::Add {
        values: JsonObject::new(),
    };
    let mutation = if expected == V0 {
        add
    } else {
        LinkMutation::Remove
    };
    let key = LinkKey::new(FactKey::new(ACC, s), rel, FactKey::new(ACC, d));
    b.links.push(LinkWrite {
        key,
        expected,
        mutation,
    });
    b
}

fn rnote(ty: &str, id: &str, note: &str, tag: &str, ev: Option<&str>) -> Batch {
    let mut b = write_fact(NOTE, note, V0, json!({"tag": tag}));
    b.reads.push(FactExpectation {
        key: FactKey::new(ty, id),
        expected: V1,
    });
    b.events.extend(ev.map(|s| json!(s)));
    b
}

fn steps(batches: impl IntoIterator<Item = Batch>) -> Actors {
    batches
        .into_iter()
        .map(|b| vec![DporStep::from_commit(b)])
        .collect()
}

fn bal(c: &Host, id: &str) -> i64 {
    let v = ok(ok(c.load(&FactKey::new(ACC, id))).values.ok_or("missing"));
    ok(ok(v.get("balance").ok_or("missing"))
        .as_i64()
        .ok_or("not i64"))
}

fn has_note(c: &Host, id: &str) -> bool {
    ok(c.load(&FactKey::new(NOTE, id))).exists()
}

fn dump(c: &Host, all: bool) -> Dump {
    let r = c.store().read();
    ok(if all {
        r.dump()
    } else {
        r.dump_filtered(|n| !n.starts_with("_norn_"))
    })
}

fn head_ok(c: &Host) -> LedgerHead {
    let h = ok(c.store().verified_head());
    assert_eq!(h, ok(c.store().read().verify_ledger()));
    h
}

fn errs(v: &[Verdict]) -> Vec<&'static str> {
    v.iter().filter_map(|x| x.as_ref().err().copied()).collect()
}

#[track_caller]
fn assert_stats<T>(r: &DporReport<T>, naive: Option<u128>, traces: Option<usize>, trunc: bool) {
    if let Some(n) = naive {
        assert_eq!(r.total_naive_interleavings, n);
    }
    if let Some(t) = traces {
        assert_eq!(r.traces_explored, t);
    }
    assert_eq!(r.truncated, trunc);
}

#[track_caller]
fn assert_set<T: Ord + std::fmt::Debug>(got: Vec<T>, exp: impl IntoIterator<Item = T>) {
    assert_eq!(
        got.into_iter().collect::<BTreeSet<T>>(),
        exp.into_iter().collect()
    );
}

fn run_sched(
    seed: &[Batch],
    actors: &Actors,
    sched: &[(usize, usize)],
) -> (Host, Vec<Verdict>, tempfile::TempDir) {
    let dir = ok(tempfile::tempdir());
    let cid = "00000000000000000000000000000002".to_owned();
    let id = ok(norn_cell::cell_identity::CellId::try_from(cid));
    let p = dir.path().join("cell");
    let eng = ok(NativeEngine::open_unsynced(&p, StoreOptions::default()));
    let id_fn = move |_: &NativeEngine| Ok(id.clone());
    let store = ok(CellStore::from_engine_with_identity_source(
        eng,
        model(),
        id_fn,
    ));
    let mut c = ok(SqliteCell::new(
        store,
        "org_dpor/dev",
        |x: &Command<String>| x.payload.clone(),
    ));
    for b in seed {
        ok(c.commit(b.clone()));
    }
    let mut out = Vec::with_capacity(sched.len());
    for &(a, s) in sched {
        let p = ok(actors.get(a).and_then(|v| v.get(s)).ok_or("oob"))
            .payload
            .clone();
        out.push(c.commit(p).map(|r| r.seq.0).map_err(|e| e.code()));
    }
    (c, out, dir)
}

fn explore<T>(
    cap: usize,
    seed: &[Batch],
    actors: &Actors,
    f: impl Fn(&Host, &[Verdict], &[(usize, usize)]) -> T,
) -> DporReport<T> {
    DporExplorer::new(cap).explore(actors, |s| {
        let (c, v, _d) = run_sched(seed, actors, s);
        f(&c, &v, s)
    })
}

fn replay(seed: &[Batch], actors: &Actors, s: &[(usize, usize)], d: &Dump, h: &LedgerHead) {
    let (c, _, _d) = run_sched(seed, actors, s);
    assert_eq!(
        (dump(&c, true), ok(c.store().verified_head())),
        (d.clone(), h.clone())
    );
}

#[test]
fn dpor_collapses_commuting_disjoint_account_commits() -> Result<(), Box<dyn std::error::Error>> {
    let cases = [
        ("a1", 100),
        ("a2", 200),
        ("a3", 300),
        ("a4", 400),
        ("a5", 500),
        ("a6", 600),
    ];
    let actors = steps(cases.iter().map(|&(id, b)| acct(id, V0, b)));
    let r = explore(256, &[], &actors, |c, v, s| {
        assert!(v.iter().all(Result::is_ok));
        (s.to_vec(), dump(c, true), dump(c, false), head_ok(c))
    });
    assert_stats(&r, Some(720), Some(1), false);
    assert_eq!((r.races_detected, r.backtrack_points), (0, 0));
    let (ds, df, dst, dh) = r.outcomes.first().ok_or("missing dpor outcome")?;
    assert_eq!(dh.commits, 6);
    let shuf = [(5, 0), (2, 0), (0, 0), (4, 0), (1, 0), (3, 0)];
    let (c, v, _d) = run_sched(&[], &actors, &shuf);
    assert!(v.iter().all(Result::is_ok));
    assert_eq!(dump(&c, false), *dst);
    assert_eq!(ok(c.store().verified_head()).commits, 6);
    for (id, want) in cases {
        assert_eq!(bal(&c, id), want);
    }
    replay(&[], &actors, ds, df, dh);
    Ok(())
}

#[test]
fn dpor_discovers_same_object_cas_races() {
    let seed = [acct("shared", V0, 100)];
    let actors = steps([
        acct("shared", V1, 200),
        acct("shared", V1, 300),
        rnote(ACC, "shared", "audit", "seen-v1", Some("audit")),
    ]);
    let r = explore(64, &seed, &actors, |c, v, s| {
        let (ec, h) = (errs(v), head_ok(c));
        let ok_n = u64::try_from(v.len().saturating_sub(ec.len())).unwrap_or(0);
        assert_eq!(h.commits, ok_n.saturating_add(1));
        (
            s.to_vec(),
            bal(c, "shared"),
            has_note(c, "audit"),
            ec,
            dump(c, true),
            h,
        )
    });
    assert_stats(&r, Some(6), None, false);
    assert!(r.races_detected > 0 && r.backtrack_points > 0);
    let pairs: Vec<_> = r.outcomes.iter().map(|o| (o.1, o.2)).collect();
    assert_set(
        pairs,
        [(200, true), (200, false), (300, true), (300, false)],
    );
    for (s, _, _, ec, d, h) in &r.outcomes {
        assert!(ec.iter().all(|c| *c == "commit.conflict"));
        replay(&seed, &actors, s, d, h);
    }
}

#[test]
fn dpor_mixed_disjoint_contended_and_timer_workload() {
    let seed = [acct("a1", V0, 10)];
    let due = LogicalTime::from_millis(500);
    let mut timer = Batch::empty();
    let t = Timer {
        id: TimerId("reconcile".into()),
        due,
        payload: "tick".into(),
    };
    timer.effects.push(Effect::Schedule(t));
    timer.events.push(json!("schedule:reconcile"));
    let actors = steps([
        acct("a1", V1, 111),
        acct("a1", V1, 222),
        acct("a2", V0, 20),
        acct("a3", V0, 30),
        timer,
    ]);
    let r = explore(64, &seed, &actors, |c, v, _| {
        assert_eq!((bal(c, "a2"), bal(c, "a3")), (20, 30));
        let timers = ok(c.pending_timers());
        let first = timers.first().map(|x| (x.timer.id.0.as_str(), x.timer.due));
        assert_eq!((timers.len(), first), (1, Some(("reconcile", due))));
        assert_eq!(
            (ok(c.store().verified_head()).commits, errs(v).len()),
            (5, 1)
        );
        bal(c, "a1")
    });
    assert_stats(&r, Some(120), Some(2), false);
    assert!(r.races_detected > 0 && r.backtrack_points >= 1);
    assert_set(r.outcomes, [111, 222]);
}

#[test]
fn dpor_sleep_sets_prune_redundant_readers_and_detect_link_and_idempotency_races() {
    let seed = [acct("x", V0, 50)];
    let actors = steps([
        rnote(ACC, "x", "n0", "read", None),
        rnote(ACC, "x", "n1", "read", None),
        acct("x", V1, 99),
    ]);
    let run = |s: &[(usize, usize)]| {
        let (c, _, _d) = run_sched(&seed, &actors, s);
        (bal(&c, "x"), has_note(&c, "n0"), has_note(&c, "n1"))
    };
    let r = DporExplorer::new(32).explore(&actors, run);
    assert_stats(&r, Some(6), Some(4), false);
    let perms = [
        (0, 1, 2),
        (0, 2, 1),
        (1, 0, 2),
        (1, 2, 0),
        (2, 0, 1),
        (2, 1, 0),
    ];
    assert_set(
        r.outcomes,
        perms.map(|(a, b, c)| run(&[(a, 0), (b, 0), (c, 0)])),
    );
    let mut lr = Batch::empty();
    let req = LinkReadExpectation {
        source: FactKey::new(ACC, "a"),
        link: "peer".into(),
        targets: vec![],
    };
    lr.link_reads.push(req);
    assert!(fp(&lr).conflicts(&fp(&lnk("a", "peer", "b", V0))));
    assert!(!fp(&lr).conflicts(&fp(&lnk("b", "peer", "c", V0))));
    let cmd = |id: &str, idem: &str| {
        let mut b = Batch::empty();
        b.effects.push(Effect::Perform(Command {
            id: CommandId(id.into()),
            generation: Generation(0),
            idempotency_key: IdempotencyKey(idem.into()),
            freshness: FreshnessPolicy::AppendOnly,
            deadline: None,
            payload: "run".into(),
        }));
        b
    };
    assert!(fp(&cmd("c1", "same-idem")).conflicts(&fp(&cmd("c2", "same-idem"))));
    assert!(!fp(&cmd("c1", "idem-1")).conflicts(&fp(&cmd("c2", "idem-2"))));
    assert!(Footprint::global_barrier().conflicts(&Footprint::empty()));
}

#[test]
fn dpor_resolves_inherited_object_identity_races() {
    let seed = [write_fact(
        "dst.Child",
        "shared",
        V0,
        json!({"label": "v1", "extra": "init"}),
    )];
    let cw = write_fact(
        "dst.Child",
        "shared",
        V1,
        json!({"label": "v2", "extra": "updated"}),
    );
    let br = rnote("dst.Base", "shared", "seen", "base-v1", None);
    let m = model();
    let cat = m.type_catalog();
    let cm = CommitModel::new(&cat);
    let ms = [cw.clone(), br.clone()].map(|b| vec![DporStep::from_commit_with_model(cm, b)]);
    for actors in [steps([cw.clone(), br.clone()]), ms.to_vec()] {
        let r = explore(16, &seed, &actors, |c, v, _| {
            let n = errs(v).iter().filter(|&&e| e == "commit.conflict").count();
            (has_note(c, "seen"), n)
        });
        assert_stats(&r, None, Some(2), false);
        assert_set(r.outcomes, [(true, 0), (false, 1)]);
    }
    let other = write_fact(NOTE, "shared", V0, json!({"tag": "unrelated"}));
    assert!(fpm(cm, &cw).conflicts(&fpm(cm, &br)));
    assert!(!fpm(cm, &cw).conflicts(&fpm(cm, &other)));
}

#[test]
fn dpor_detects_link_add_endpoint_read_races() {
    let seed = [acct("b", V0, 10)];
    let actors = steps([acct("a", V0, 20), lnk("a", "peer", "b", V0)]);
    let r = explore(16, &seed, &actors, |_, v, _| {
        v.iter().map(|x| x.err()).collect::<Vec<_>>()
    });
    assert_stats(&r, None, Some(2), false);
    assert!(r.races_detected > 0);
    assert_set(
        r.outcomes,
        [vec![None, None], vec![Some("commit.dangling_link"), None]],
    );
}

#[test]
fn dpor_explores_both_orders_of_unguarded_to_one_and_from_one_link_adds() {
    let seed = [acct("a", V0, 1), acct("b", V0, 2), acct("c", V0, 3)];
    let pairs = [
        [lnk("a", "parent", "b", V0), lnk("a", "parent", "c", V0)],
        [lnk("a", "sole", "c", V0), lnk("b", "sole", "c", V0)],
    ];
    for pair in pairs {
        let actors = steps(pair);
        let r = explore(16, &seed, &actors, |_, v, s| {
            (s.first().map_or(usize::MAX, |&(a, _)| a), errs(v))
        });
        assert_stats(&r, None, Some(2), false);
        let exp = [
            (0, vec!["commit.link_cardinality"]),
            (1, vec!["commit.link_cardinality"]),
        ];
        assert_set(r.outcomes, exp);
    }
    assert!(fp(&lnk("a", "parent", "b", V1)).conflicts(&fp(&lnk("a", "parent", "c", V0))));
}

#[test]
fn dpor_explores_all_four_classes_for_multi_step_source_sequence() {
    let w = |k| DporStep::new(Footprint::empty().with_write_fact(k), "W");
    let rd = |k| DporStep::new(Footprint::empty().with_read_fact(k), "R");
    let actors = vec![vec![w("x")], vec![rd("y"), rd("x")], vec![rd("x")]];
    let cls = |s: &[(usize, usize)]| {
        let p = |t| s.iter().position(|&e| e == t).unwrap_or(usize::MAX);
        (p((0, 0)) < p((1, 1)), p((0, 0)) < p((2, 0)))
    };
    let mut all = BTreeSet::new();
    for a in 0..4 {
        for c in (0..4).filter(|&c| c != a) {
            let b1 = (0..4).rfind(|&i| i != a && i != c).unwrap_or(0);
            let s = [0, 1, 2, 3].map(|i| match i {
                x if x == a => (0, 0),
                x if x == c => (2, 0),
                _ => (1, usize::from(i == b1)),
            });
            all.insert(cls(&s));
        }
    }
    assert_eq!(all.len(), 4);
    let r = DporExplorer::new(32).explore(&actors, |s| (cls(s), s.to_vec()));
    assert_stats(&r, Some(12), Some(4), false);
    assert_set(r.outcomes.iter().map(|&(c, _)| c).collect(), all);
    assert!(r.outcomes.iter().any(|(c, _)| *c == (true, false)));
}

#[test]
fn dpor_reports_truncation_only_when_work_remains_and_computes_exact_u128_binomial() {
    let run = |lim, a: &[Vec<DporStep<usize>>]| DporExplorer::new(lim).explore(a, |_| ());
    let empty = DporStep::new(Footprint::empty(), 0);
    assert_stats(&run(1, &[vec![empty.clone()]]), None, Some(1), false);
    let wx = Footprint::empty().with_write_fact("x");
    let two = [
        vec![DporStep::new(wx.clone(), 0)],
        vec![DporStep::new(wx, 1)],
    ];
    assert_stats(&run(1, &two), None, Some(1), true);
    assert_stats(&run(2, &two), None, Some(2), false);
    let rw = run(1, &[vec![empty.clone(); 65], vec![empty; 61]]);
    let want = 5_666_455_265_885_590_046_948_855_593_854_781_050;
    assert_stats(&rw, Some(want), Some(1), false);
}
