#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::pedantic,
    reason = "integration-test crate: fixture helpers unwrap and index"
)]
#![deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]

//! The decision-result commit path.

use crate::support::*;
use norn_decisions::{AdmittedDecision, DecisionBinding, evaluate, value_from_runtime};
use norn_ir::{
    DecisionOutput as DO, InterfaceDef, ObjectTypeDef, ObjectTypeExtension, ObjectTypeName as OTN,
    PropertyId, PropertyTypeDef, RuntimeValue as RV, ZenExpression,
};
use norn_kernel::cell_host::{JsonObject, JsonValue as JV};
use norn_kernel::{
    DecisionRefusal as DR, EffectiveValuesError as EVE, EnvelopeKind as EK, FactEvent as FE,
    FactKey as FK, FactVersion as FV, RefusalCategory as RC, *,
};
use norn_testkit::expect_test::expect;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt::Write;

const ORDER: &str = "commerce.SalesOrder";
const BIG: &str = "commerce.BigOrder";
const QUICK: &str = "commerce.QuickOrder";

fn fo(fs: &[Value]) -> DO {
    jv(json!({"facts": fs, "commands": [], "timers": []}))
}
fn out(fs: &str) -> DO {
    j(&format!(r#"{{"facts":[{fs}],"commands":[],"timers":[]}}"#))
}
fn cr(ty: &str, id: &str, a: f64) -> Value {
    json!({"op":"create","objectType":ty,"key":id,"values":{"order_no":id,"amount":a,"approver":""}})
}
fn tr(ty: &str, id: &str, n: &str) -> Value {
    json!({"op":"transition","objectType":ty,"key":id,"lifecycle":"status","transition":n})
}
fn set(ty: &str, id: &str, p: &str, v: Value) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("op".into(), "set".into());
    m.insert("objectType".into(), ty.into());
    m.insert("key".into(), id.into());
    m.insert("property".into(), p.into());
    m.insert("value".into(), v);
    Value::Object(m)
}
fn del(ty: &str, id: &str) -> Value {
    json!({"op":"delete","objectType":ty,"key":id})
}
fn types() -> Vec<ObjectTypeDef> {
    j(
        r#"[{"name":"commerce.SalesOrder","properties":[{"id":"order_no","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},{"id":"approver","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"submitted"},{"value":"approved"},{"value":"cancelled"}]},"default":"draft"}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved","cancelled"],"transitions":[{"id":"submit","from":["draft"],"to":"submitted","guards":["self.amount > 0"]},{"id":"approve","from":["submitted"],"to":"approved","guards":["self.amount <= 1000"]},{"id":"cancel","from":["draft","submitted"],"to":"cancelled"}]}]},{"name":"commerce.BigOrder","extends":"commerce.SalesOrder","lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved","cancelled"],"transitions":[{"id":"submit","from":["draft"],"to":"submitted","guards":["self.amount > 0"]},{"id":"approve","from":["submitted"],"to":"approved","guards":["self.amount <= 1000","self.approver != \"\""]},{"id":"cancel","from":["draft","submitted"],"to":"cancelled"}]}]},{"name":"commerce.QuickOrder","extends":"commerce.SalesOrder","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"submitted"},{"value":"cancelled"}]}}]}]"#,
    )
}
fn ts_type(g: &str) -> Vec<ObjectTypeDef> {
    let mut d: Vec<ObjectTypeDef> = j(
        r#"[{"name":"temporal.Guarded","properties":[{"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"accepted"}]}},{"id":"a","type":{"kind":"timestamp","timezone":"offset"}},{"id":"b","type":{"kind":"timestamp","timezone":"offset"}},{"id":"optional_at","type":{"kind":"timestamp","timezone":"offset"},"constraints":{"nullable":true}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["accepted"],"transitions":[{"id":"accept","from":["draft"],"to":"accepted","guards":["true"]}]}]}]"#,
    );
    d[0].lifecycles[0].transitions[0].guards = vec![ZenExpression(g.into())];
    d
}

struct Env<'a> {
    c: Cell,
    cat: TypeCatalog<'a>,
}
impl<'a> Env<'a> {
    fn new(d: &'a [ObjectTypeDef]) -> Self {
        Self {
            c: new_cell(),
            cat: TypeCatalog::new(d),
        }
    }
    fn sl(&self, ks: &[FK]) -> FactSlice {
        load_slice(&self.c, ks.iter().cloned()).unwrap()
    }
    fn go(&mut self, id: &str, sl: &FactSlice, o: &DO) -> Result<usize, Box<DR<Infallible>>> {
        commit_decision(&mut self.c, &self.cat, sl, &tn(id), o)
            .map(|r| r.written.len())
            .map_err(Box::new)
    }
    fn run(&mut self, id: &str, ks: &[FK], fs: &[Value]) -> Result<(), Box<DR<Infallible>>> {
        let sl = self.sl(ks);
        self.go(id, &sl, &fo(fs)).map(|_| ())
    }
    fn seed(&mut self, ty: &str, id: &str, a: f64) -> FK {
        self.run("s", &[], &[cr(ty, id, a)]).unwrap();
        fk(ty, id)
    }
    fn put(&mut self, k: &FK, v: JsonObject) {
        self.c.commit(create_commit(k.clone(), v)).unwrap();
    }
    fn p(
        &self,
        sl: &FactSlice,
        id: &str,
        o: &DO,
    ) -> Result<CellCommit<FE, JsonObject, JsonObject>, Box<DR<Infallible>>> {
        prepare_decision::<Infallible>(&self.cat, sl, &tn(id), o).map_err(Box::new)
    }
    fn cm(
        &mut self,
        sl: &FactSlice,
        id: &str,
        o: &DO,
        m: &mut TurnEnvelopeMeter,
    ) -> Result<(), Box<DR<Infallible>>> {
        commit_decision_with_meter(&mut self.c, &self.cat, sl, &tn(id), o, m)
            .map(|_| ())
            .map_err(Box::new)
    }
    #[track_caller]
    fn bad(&mut self, sl: &FactSlice, t: &DecisionTurn, o: &DO, code: &str) -> DR<Infallible> {
        let ks: Vec<_> = sl.keys().cloned().collect();
        let b = vis(&self.c, &ks);
        let e = commit_decision(&mut self.c, &self.cat, sl, t, o).unwrap_err();
        assert_eq!(e.code(), code, "{e}");
        assert!(!e.to_string().is_empty() && vis(&self.c, &ks) == b);
        e
    }
    fn st(&self, k: &FK) -> Option<JV> {
        fact_value(&self.c, k, "status")
    }
}

#[test]
fn decision_result_envelope_and_refusals() {
    let mut defs = types();
    defs.push(jv(json!({"name": ACTION_CALL_TYPE})));
    let mut h = Env::new(&defs);
    let k = h.seed(ORDER, "SO-1", 500.0);
    let sl = h.sl(std::slice::from_ref(&k));
    let prop: DO = j(
        r#"{"facts":[{"op":"transition","objectType":"commerce.SalesOrder","key":"SO-1","lifecycle":"status","transition":"submit"}],"commands":[{"kind":"notify","order":"SO-1"}],"timers":[{"afterMillis":86400000,"kind":"remind","order":"SO-1"}]}"#,
    );
    let p = h.p(&sl, "t2", &prop).unwrap();
    assert_eq!(h.p(&sl, "t2", &prop).unwrap(), p);
    let w = serde_json::to_value(&p).unwrap();
    let mut snap = String::new();
    for f in ["consumes", "reads", "writes", "events", "effects"] {
        writeln!(snap, "{f}:").unwrap();
        match w[f].as_array() {
            Some(a) => a.iter().for_each(|x| writeln!(snap, "{x}").unwrap()),
            None => writeln!(snap, "{}", w[f]).unwrap(),
        }
    }
    expect![[r#"
        consumes:
        null
        reads:
        writes:
        {"key":{"objectType":"commerce.SalesOrder","key":"SO-1"},"expected":1,"mutation":{"put":{"values":{"amount":500,"approver":"","order_no":"SO-1","status":"submitted"}}}}
        events:
        {"op":"transitioned","key":{"objectType":"commerce.SalesOrder","key":"SO-1"},"lifecycle":"status","transition":"submit","from":"draft","to":"submitted"}
        {"op":"modified","key":{"objectType":"commerce.SalesOrder","key":"SO-1"},"beforeVersion":1,"afterVersion":2,"before":{"amount":500,"approver":"","order_no":"SO-1","status":"draft"},"after":{"amount":500,"approver":"","order_no":"SO-1","status":"submitted"},"changedProperties":["status"]}
        effects:
        {"perform":{"id":"t2/command/0","generation":0,"idempotency_key":"t2/command/0","freshness":"append_only","deadline":null,"payload":{"kind":"notify","order":"SO-1"}}}
        {"schedule":{"id":"t2/timer/0","due":86401000,"payload":{"afterMillis":86400000,"kind":"remind","order":"SO-1"}}}
    "#]]
    .assert_eq(&snap);
    assert!(p.links.is_empty() && p.link_reads.is_empty() && p.predicate_reads.is_empty());
    let r = commit_decision(&mut h.c, &h.cat, &sl, &tn("t2"), &prop).unwrap();
    let le = h.c.ledger().last().unwrap();
    assert_eq!(
        (le.seq, le.seq.0, h.c.load(&k).unwrap().version),
        (r.seq, 2, FV(2))
    );
    assert_eq!(
        (&le.events, h.st(&k)),
        (&p.events, Some("submitted".into()))
    );

    let (mut h, emp) = (Env::new(&defs), FactSlice::new());
    let env = |f, cm, tm, pfx: &str| -> DO {
        let fs: Vec<_> = (0..f)
            .map(|i| cr(ORDER, &format!("{pfx}-f-{i}"), 500.0))
            .collect();
        let ts: Vec<_> = (0..tm)
            .map(|i| json!({"afterMillis":0,"timerId":format!("{pfx}-t-{i}")}))
            .collect();
        jv(json!({"facts":fs,"commands":vec![json!({"kind":"notify"});cm],"timers":ts}))
    };
    assert_eq!(h.go("cap", &emp, &env(32, 32, 32, "cap")).unwrap(), 32);
    assert_eq!((h.c.outbox().len(), h.c.timers().len()), (32, 32));
    let mtr = |n| {
        TurnEnvelopeMeter::new(TurnEnvelopeLimits {
            max_events: n,
            max_commands: n,
            max_timers: n,
        })
    };
    for (i, kind) in [EK::Events, EK::Commands, EK::Timers]
        .into_iter()
        .enumerate()
    {
        let mk = |n, id| {
            let [f, cm, tm] = std::array::from_fn(|j| if j == i { n } else { 0 });
            env(f, cm, tm, id)
        };
        let e = h.bad(&emp, &tn("o"), &mk(33, "o"), "decision.envelope_exceeded");
        assert!(matches!(e, DR::EnvelopeExceeded { kind: k, limit: 32, actual: 33 } if k == kind));
        assert_eq!(e.category(), RC::Limit);
        let (mut m, f1, f2) = (mtr(1), format!("m-{i}-1"), format!("m-{i}-2"));
        h.cm(&emp, &f1, &mk(1, &f1), &mut m).unwrap();
        let u = m.used();
        assert_eq!(
            [u.events, u.commands, u.timers],
            std::array::from_fn(|j| u64::from(j == i))
        );
        let e = h.cm(&emp, &f2, &mk(1, &f2), &mut m).unwrap_err();
        assert!(
            matches!(*e, DR::TurnEnvelopeExceeded { kind: k, limit: 1, actual: 2 } if k == kind)
        );
        assert_eq!((e.category(), m.used()), (RC::Limit, u));
    }
    let row = h.seed(ORDER, "st", 500.0);
    let st_sl = h.sl(std::slice::from_ref(&row));
    h.run("a", &[row], &[set(ORDER, "st", "amount", json!(600))])
        .unwrap();
    let mut m = mtr(10);
    let e = h.cm(&st_sl, "st", &fo(&[tr(ORDER, "st", "submit")]), &mut m);
    assert!(matches!(e.map_err(|x| *x), Err(DR::Stale { .. })) && m.used() == Default::default());
    let mr = h.seed(ORDER, "me", 500.0);
    let (msl, upd) = (
        h.sl(std::slice::from_ref(&mr)),
        fo(&[set(ORDER, "me", "amount", json!(501))]),
    );
    let lim = EnvelopeLimits {
        max_events: 1,
        ..EnvelopeLimits::V1
    };
    let e1 = prepare_decision_with_limits::<Infallible>(&h.cat, &msl, &tn("m1"), &upd, &lim);
    assert!(matches!(
        e1,
        Err(DR::EnvelopeExceeded {
            kind: EK::Events,
            limit: 1,
            actual: 2
        })
    ));
    let mut m2 = mtr(1);
    let e2 = h.cm(&msl, "m2", &upd, &mut m2);
    assert!(matches!(
        e2.map_err(|x| *x),
        Err(DR::TurnEnvelopeExceeded {
            kind: EK::Events,
            limit: 1,
            actual: 2
        })
    ));
    assert_eq!(
        (m2.used(), h.st(&mr)),
        (Default::default(), Some("draft".into()))
    );

    let (obs, nat) = (h.seed(ORDER, "OBS-1", 5.0), h.seed(ORDER, "NAT-1", 6.0));
    let (sl, prot) = (h.sl(&[obs.clone(), nat]), BTreeSet::from([obs.clone()]));
    let so = |fs: &[Value]| {
        let o = fo(fs);
        prepare_decision_with_source_owned_targets::<Infallible>(&h.cat, &sl, &tn("so"), &o, &prot)
            .map_err(Box::new)
    };
    for op in [
        set(ORDER, "OBS-1", "amount", json!(10)),
        del(ORDER, "OBS-1"),
        tr(ORDER, "OBS-1", "submit"),
        cr(ORDER, "OBS-1", 10.0),
    ] {
        assert!(
            matches!(so(&[op]).map_err(|e| *e), Err(DR::SourceOwnedTarget { ref key }) if *key == obs)
        );
    }
    assert!(so(&[set(ORDER, "NAT-1", "amount", json!(11))]).is_ok());
    assert!(
        serde_json::from_value::<DO>(
            json!({"facts":[cr(ORDER,"H",1e300)],"commands":[],"timers":[]})
        )
        .is_err()
    );
    for raw in [
        r#"{"facts":[],"commands":[],"timers":[{"kind":"r"}]}"#,
        r#"{"facts":[],"commands":[],"timers":[{"afterMillis":-5}]}"#,
        r#"{"facts":[],"commands":[],"timers":[{"afterMillis":1.5}]}"#,
        r#"{"facts":[],"commands":[],"timers":[{"afterMillis":5,"timerId":""}]}"#,
    ] {
        h.bad(&sl, &tn("b"), &j(raw), "decision.invalid_output");
    }
    for (fs, code) in [
        (
            vec![set(ORDER, "OBS-1", "status", json!("approved"))],
            "artifact_set.lifecycle.direct_write",
        ),
        (vec![cr(ORDER, "OBS-1", 1.0)], "decision.object_exists"),
        (vec![del(ORDER, "SO-2")], "decision.not_in_slice"),
        (
            vec![cr("commerce.Unknown", "U-1", 1.0)],
            "decision.unknown_type",
        ),
        (
            vec![
                json!({"op":"create","objectType":ORDER,"key":"SO-9","values":{"status":"approved"}}),
            ],
            "lifecycle.validation.undeclared_write",
        ),
        (
            vec![
                set(ORDER, "OBS-1", "amount", json!(7)),
                tr(ORDER, "OBS-1", "approve"),
            ],
            "lifecycle.validation.undeclared_write",
        ),
    ] {
        h.bad(&sl, &tn("b"), &fo(&fs), code);
    }
    let fg = out(&format!(
        r#"{{"op":"create","objectType":"{ACTION_CALL_TYPE}","key":"fg","values":{{"effectKind":"{ACTION_EFFECT_MUTATE_PARENT_WITH_ROWS}"}}}}"#
    ));
    assert_eq!(
        h.p(&emp, "fg", &fg).unwrap_err().code(),
        "decision.invalid_output"
    );
    let (mut fork, mut hist) = (tn("w1"), tn("w2"));
    fork.world = World::Fork {
        id: WorldId("sc".into()),
    };
    hist.world = World::Historical {
        commit: CommitId("c1".into()),
    };
    h.bad(
        &emp,
        &fork,
        &j(r#"{"facts":[],"commands":[{"kind":"notify"}],"timers":[]}"#),
        "decision.perform_outside_main",
    );
    h.bad(&emp, &hist, &fo(&[]), "decision.read_only_world");
    h.go(
        "tc1",
        &emp,
        &j(r#"{"facts":[],"commands":[],"timers":[{"afterMillis":0,"timerId":"tick"}]}"#),
    )
    .unwrap();
    h.c.advance_to(LogicalTime::from_millis(1_000));
    let mut fired = tn("tc2");
    fired.consumes = Some(h.c.clock().unwrap().unwrap().consumed());
    commit_decision(&mut h.c, &h.cat, &emp, &fired, &fo(&[])).unwrap();
    h.bad(&emp, &fired, &fo(&[]), "decision.not_pending");
    assert!(matches!(fired.consumes, Some(Consumed::Timer { .. })));
}

#[derive(Clone, Copy, Debug)]
enum Act {
    Set(i32),
    Sub,
    App,
    AApp,
    Can,
    Unk,
    Wlc,
}

fn check_history(kind: &str, imm: bool, init: i32, steps: &[Act]) {
    let mut defs = types();
    if imm {
        defs[0].lifecycles[0].immutable = vec!["submitted".into()];
    }
    let mut h = Env::new(&defs);
    let k = h.seed(kind, "order", f64::from(init));
    let (mut cur, mut amt, mut appr, mut ver, mut eff) = ("draft", init, "", FV(1), 0_usize);
    for (i, &st) in steps.iter().enumerate() {
        let fs = match st {
            Act::Set(a) => vec![set(kind, "order", "amount", json!(a))],
            Act::Sub => vec![tr(kind, "order", "submit")],
            Act::App => vec![tr(kind, "order", "approve")],
            Act::AApp => vec![
                set(kind, "order", "approver", json!("ops")),
                tr(kind, "order", "approve"),
            ],
            Act::Can => vec![tr(kind, "order", "cancel")],
            Act::Unk => vec![tr(kind, "order", "ship")],
            Act::Wlc => vec![
                json!({"op":"transition","objectType":kind,"key":"order","lifecycle":"amount","transition":"submit"}),
            ],
        };
        let exp = match (cur, st) {
            (_, Act::Unk) => Err(("artifact_set.lifecycle.unknown_transition", "")),
            (_, Act::Wlc) => Err(("artifact_set.lifecycle.not_a_lifecycle", "")),
            ("submitted", Act::Set(_) | Act::AApp) if imm => {
                Err(("lifecycle.validation.immutable_state_write", ""))
            }
            (_, Act::Set(_)) => Ok(cur),
            ("draft", Act::Sub) if amt <= 0 => Err(("decision.guard_false", "self.amount > 0")),
            ("draft", Act::Sub) => Ok("submitted"),
            ("submitted", Act::App | Act::AApp) if amt > 1000 => {
                Err(("decision.guard_false", "self.amount <= 1000"))
            }
            ("submitted", Act::App) if kind == BIG && appr.is_empty() => {
                Err(("decision.guard_false", "approver"))
            }
            ("submitted", Act::App | Act::AApp) => Ok("approved"),
            ("draft" | "submitted", Act::Can) => Ok("cancelled"),
            _ => Err(("lifecycle.validation.undeclared_write", "")),
        };
        let sl = h.sl(std::slice::from_ref(&k));
        let prop: DO =
            jv(json!({"facts":fs,"commands":[{"kind":"notify"}],"timers":[{"afterMillis":5}]}));
        let tid = format!("s-{i}");
        match exp {
            Err((code, ev)) => {
                let e = h.bad(&sl, &tn(&tid), &prop, code);
                assert!(e.to_string().contains(ev));
                if matches!(st, Act::App | Act::AApp)
                    && code == "lifecycle.validation.undeclared_write"
                {
                    let w = e.refusal();
                    let r = w.reason.unwrap();
                    assert_eq!(
                        (&r.values["allowed"], &r.values["current"]),
                        (&jv(json!(["submitted"])), &JV::from(cur))
                    );
                    assert!(!w.message.contains("Some("));
                }
            }
            Ok(nxt) => {
                assert_eq!(h.go(&tid, &sl, &prop).unwrap(), 1);
                ver = ver.checked_next().unwrap();
                eff = eff.saturating_add(1);
                cur = nxt;
                if let Act::Set(a) = st {
                    amt = a;
                }
                if matches!(st, Act::AApp) {
                    appr = "ops";
                }
            }
        }
        let v = h.c.load(&k).unwrap();
        let want = rec(json!({"order_no":"order","amount":amt,"approver":appr,"status":cur}));
        assert_eq!((v.version, v.values), (ver, Some(want)));
        assert_eq!(
            (h.c.ledger().len(), h.c.outbox().len(), h.c.timers().len()),
            (eff.saturating_add(1), eff, eff)
        );
    }
}

#[test]
fn decision_history_timestamps_and_race_laws() {
    check_history(
        ORDER,
        true,
        5,
        &[Act::App, Act::Sub, Act::Set(900), Act::Can],
    );
    check_history(ORDER, false, 0, &[Act::Sub, Act::Unk, Act::Wlc]);
    check_history(BIG, false, 10, &[Act::Sub, Act::App, Act::AApp]);
    hegel::Hegel::new(|tc| {
        let (k, imm) = tc.draw(gs::sampled_from(vec![
            (ORDER, false),
            (ORDER, true),
            (BIG, false),
        ]));
        let init = tc.draw(gs::sampled_from(vec![0, 1, 1000, 1001]));
        let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(14));
        let mut steps = Vec::with_capacity(n);
        for _ in 0..n {
            let a = tc.draw(gs::integers::<i32>().min_value(-10).max_value(1_010));
            let s = vec![
                Act::Set(a),
                Act::Sub,
                Act::App,
                Act::AApp,
                Act::Can,
                Act::Unk,
                Act::Wlc,
            ];
            steps.push(tc.draw(gs::sampled_from(s)));
        }
        check_history(k, imm, init, &steps);
    })
    .run();

    let mut defs = types();
    let pc = norn_checker::lifecycles::codes::PUBLICATION_GUARD;
    defs[0].lifecycles[0].transitions[0].guard_refusal_code = Some(pc.into());
    for amt in [-5, 0, 1, 50] {
        let mut h = Env::new(&defs);
        let row = fk(ORDER, "d");
        h.put(
            &row,
            rec(json!({"order_no":"d","status":"draft","approver":"","amount":amt})),
        );
        let r = h.p(&h.sl(&[row]), "a", &fo(&[tr(ORDER, "d", "submit")]));
        assert_eq!(r.is_ok(), amt > 0);
        if let Err(e) = r {
            let rs = e.refusal().reason.unwrap();
            assert_eq!(
                (e.code(), &rs.values["underlyingCode"], &rs.values["guard"]),
                (
                    pc,
                    &"decision.guard_false".into(),
                    &"self.amount > 0".into()
                )
            );
        }
    }

    let (ty, utc) = ("temporal.Guarded", "2024-02-29T12:00:00Z");
    for (wt, sa) in [(true, false), (false, true)] {
        for off in [-11_i32, -5, 0, 5, 11] {
            let sgn = if off < 0 { '-' } else { '+' };
            let src = format!(
                "2024-02-29T{:02}:00:00{sgn}{:02}:00",
                12 + off,
                off.unsigned_abs()
            );
            for eq in [true, false] {
                let ds = ts_type(if eq {
                    "self.a == self.b"
                } else {
                    "self.a != self.b"
                });
                let mut h = Env::new(&ds);
                if wt {
                    h.c = new_cell().with_types(ds.clone());
                }
                let row = fk(ty, "row");
                let b = if sa { utc } else { &src };
                h.put(&row, rec(json!({"status":"draft","a":utc,"b":b})));
                let sl = h.sl(std::slice::from_ref(&row));
                let mut fs = Vec::new();
                if sa {
                    fs.push(set(ty, "row", "a", json!(src)));
                    let evs = h.p(&sl, "s", &fo(&fs)).unwrap().events;
                    assert!(
                        matches!(evs.as_slice(), [FE::Set { value: JV::String(v), .. }] if v == utc)
                    );
                }
                fs.push(tr(ty, "row", "accept"));
                if eq {
                    h.go("ok", &sl, &fo(&fs)).unwrap();
                    assert_eq!(
                        (h.st(&row), fact_values(&h.c, &row).get("optional_at")),
                        (Some("accepted".into()), wt.then_some(&JV::Null))
                    );
                } else {
                    h.bad(&sl, &tn("no"), &fo(&fs), "decision.guard_false");
                    assert_eq!(h.st(&row), Some("draft".into()));
                }
            }
        }
    }
    let check_fold = |edits: &[(bool, u8)]| {
        let (ds, orig) = (ts_type("true"), "2024-02-29T10:00:00Z");
        let (mut h, k) = (Env::new(&ds), fk(ty, "row"));
        h.put(&k, rec(json!({"status":"draft","a":orig,"b":orig})));
        let (sl, bef) = (h.sl(std::slice::from_ref(&k)), fact_values(&h.c, &k));
        let (mut aft, mut fs) = (bef.clone(), Vec::new());
        for &(b, d) in edits {
            let f = if b { "b" } else { "a" };
            let t = if d == 0 {
                orig.into()
            } else {
                format!("2024-03-{d:02}T10:00:00Z")
            };
            aft.insert(f.into(), JV::from(t.as_str()));
            fs.push(set(ty, "row", f, json!(t)));
        }
        let (cur, nxt) = (sl[&k].version, sl[&k].version.checked_next().unwrap());
        let mut chg = Vec::new();
        for f in ["a", "b"] {
            if bef.get(f) != aft.get(f) {
                chg.push(PropertyId(f.into()));
            }
        }
        let o = fo(&fs);
        let mods: Vec<_> = h
            .p(&sl, "f", &o)
            .unwrap()
            .events
            .into_iter()
            .filter(|e| matches!(e, FE::Modified { .. }))
            .collect();
        if chg.is_empty() {
            assert!(mods.is_empty());
        } else {
            let (mut bv, mut av) = (bef, aft.clone());
            bv.insert("optional_at".into(), JV::Null);
            av.insert("optional_at".into(), JV::Null);
            let want = FE::Modified {
                key: k.clone(),
                before_version: cur,
                after_version: nxt,
                before: bv,
                after: av,
                changed_properties: chg,
            };
            assert_eq!(mods, [want]);
        }
        h.go("f", &sl, &o).unwrap();
        assert_eq!(
            h.c.load(&k).unwrap(),
            FactState {
                values: Some(aft),
                version: nxt
            }
        );
    };
    check_fold(&[(false, 1), (true, 2), (false, 3)]);
    check_fold(&[(false, 4), (false, 0)]);
    hegel::Hegel::new(|tc| {
        let n = tc.draw(gs::integers::<usize>().min_value(1).max_value(16));
        let mut es = Vec::with_capacity(n);
        for _ in 0..n {
            es.push((
                tc.draw(gs::booleans()),
                tc.draw(gs::integers::<u8>().max_value(28)),
            ));
        }
        check_fold(&es);
    })
    .run();

    let defs = types();
    let (ords, crs) = (
        ["SO-0", "SO-1"].map(|i| fk(ORDER, i)),
        ["ROW-0", "ROW-1"].map(|i| fk(ORDER, i)),
    );
    let sel = |m: u8| {
        ords.iter()
            .zip([1, 2])
            .filter_map(move |(k, b)| (m & b != 0).then_some(k))
    };
    let op = |k: &FK, tm, n, a| {
        if tm {
            tr(ORDER, &k.key, n)
        } else {
            set(ORDER, &k.key, "amount", json!(a))
        }
    };
    let (seeds, all) = (
        ords.each_ref().map(|o| cr(ORDER, &o.key, 1.0)),
        [ords.clone(), crs.clone()].concat(),
    );
    for tm in [false, true] {
        for a in 0..16_u8 {
            for b in 0..16_u8 {
                let ((ra, wa), (rb, wb)) = ((a >> 2, a & 3), (b >> 2, b & 3));
                let mut h = Env::new(&defs);
                h.run("s", &[], &seeds).unwrap();
                let sa = load_slice(&h.c, sel(ra | wa).cloned()).unwrap();
                let sb = load_slice(&h.c, sel(rb | wb).cloned()).unwrap();
                let fa: Vec<_> = sel(wa).map(|k| op(k, tm, "submit", 10)).collect();
                h.go("a", &sa, &fo(&fa)).unwrap();
                let mut fb: Vec<_> = sel(wb).map(|k| op(k, tm, "cancel", 20)).collect();
                for (k, bit) in crs.iter().zip([1, 2]) {
                    if wb & bit != 0 {
                        fb.push(cr(ORDER, &k.key, 1.0));
                    }
                }
                let prop: DO = jv(
                    json!({"facts":fb,"commands":[{"kind":"notify"}],"timers":[{"afterMillis":5}]}),
                );
                let p = h.p(&sb, "b", &prop).unwrap();
                let rds: Vec<_> = sel(rb & !wb)
                    .map(|k| FactExpectation {
                        key: k.clone(),
                        expected: FV(1),
                    })
                    .collect();
                assert_eq!((p.reads, p.writes.len()), (rds, sel(wb).count() * 2));
                let (bef, raced) = (vis(&h.c, &all), wa & (rb | wb));
                let res = h.go("b", &sb, &prop);
                if raced != 0 {
                    let e = res.unwrap_err();
                    assert_eq!((e.code(), vis(&h.c, &all)), ("decision.stale_state", bef));
                    assert!(
                        matches!(*e, DR::Stale { key: k, expected: FV(1), current: FV(2) } if sel(raced).any(|c| c == &k))
                    );
                } else {
                    res.unwrap();
                    assert_eq!((h.c.outbox().len(), h.c.timers().len()), (1, 1));
                    for ((o, cr), bit) in ords.iter().zip(&crs).zip([1, 2]) {
                        let (aa, ab) = (wa & bit != 0, wb & bit != 0);
                        assert_eq!(h.c.load(cr).unwrap().exists(), ab);
                        let (f, v) = if tm {
                            let s = match (aa, ab) {
                                (_, true) => "cancelled",
                                (true, false) => "submitted",
                                _ => "draft",
                            };
                            ("status", JV::from(s))
                        } else {
                            let n = match (aa, ab) {
                                (_, true) => 20,
                                (true, false) => 10,
                                _ => 1,
                            };
                            ("amount", JV::from(n))
                        };
                        assert_eq!(fact_value(&h.c, o, f), Some(v));
                    }
                }
            }
        }
    }
}

#[test]
fn decision_fixtures_subtypes_extensions_fold_and_immutability() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let rd = |p: &std::path::Path| -> Value { j(&std::fs::read_to_string(p).unwrap()) };
    let mut cs: Vec<_> = std::fs::read_dir(dir.join("ir/action-firing"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().ends_with(".case.json"))
        .collect();
    cs.sort();
    assert!(cs.len() >= 3);
    for path in cs {
        let case = rd(&path);
        let arts: Vec<_> = case["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| rd(&dir.join(a.as_str().unwrap())))
            .collect();
        let ds: Vec<ObjectTypeDef> = arts
            .iter()
            .filter(|a| a["kind"] == "entity")
            .map(|a| jv(a["payload"]["objectType"].clone()))
            .collect();
        let eff = &arts
            .iter()
            .find(|a| a["artifactId"] == case["action"])
            .unwrap()["payload"]["effectProgram"];
        let (ty, id) = (
            eff["objectKind"].as_str().unwrap(),
            case["object"]["values"][eff["objectIdField"].as_str().unwrap()]
                .as_str()
                .unwrap(),
        );
        let (mut h, obj) = (Env::new(&ds), fk(ty, id));
        h.put(&obj, jv(case["object"]["values"].clone()));
        let fire = json!({"op":"transition","objectType":ty,"key":id,"lifecycle":eff["lifecycle"],"transition":eff["transition"]});
        let exp: Vec<_> = case["expect"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f[0].as_str().unwrap())
            .collect();
        match (h.run("c", &[obj], &[fire]), exp.as_slice()) {
            (Ok(()), []) => {}
            (Err(e), [code]) => assert_eq!(e.code(), *code),
            (r, e) => panic!("{}: {r:?} != {e:?}", path.display()),
        }
    }

    let defs = types();
    let mut cnt = 0;
    for line in include_str!("../../../verification/kernel-l1/corpus.tsv").lines() {
        let Some(rest) = line.strip_prefix("lifecycle\t") else {
            continue;
        };
        let f: Vec<_> = rest.split('\t').collect();
        let (amt, ok): (i64, bool) = (f[1].parse().unwrap(), f[2].parse().unwrap());
        let (mut h, o) = (Env::new(&defs), fk(ORDER, "lean"));
        h.put(
            &o,
            rec(json!({"order_no":"lean","amount":amt,"approver":"","status":f[0]})),
        );
        let b = vis(&h.c, std::slice::from_ref(&o));
        assert_eq!(
            h.run(
                "l",
                std::slice::from_ref(&o),
                &[tr(ORDER, "lean", "submit")]
            )
            .is_ok(),
            ok
        );
        if ok {
            assert_eq!(h.st(&o), Some("submitted".into()));
        } else {
            assert_eq!(vis(&h.c, &[o]), b);
        }
        cnt += 1;
    }
    assert_eq!(cnt, 20);

    let mut h = Env::new(&defs);
    let q = h.seed(QUICK, "Q-1", 5.0);
    h.run(
        "t2",
        std::slice::from_ref(&q),
        &[tr(QUICK, "Q-1", "submit")],
    )
    .unwrap();
    h.bad(
        &h.sl(&[q]),
        &tn("t3"),
        &fo(&[tr(QUICK, "Q-1", "approve")]),
        "artifact_set.lifecycle.unknown_transition",
    );
    let x = fk(ORDER, "SO-X");
    h.put(&x, j(r#"{"order_no":"SO-X","amount":5}"#));
    let xsl = h.sl(&[x]);
    for n in ["ship", "submit"] {
        h.bad(
            &xsl,
            &tn("m"),
            &fo(&[tr(ORDER, "SO-X", n)]),
            "lifecycle.validation.undeclared_write",
        );
    }
    for ex in [false, true] {
        let (mut h, row) = (Env::new(&defs), fk(BIG, "row"));
        let (mut fs, exp) = if ex {
            h.seed(BIG, "row", 5.0);
            (vec![], FV(1))
        } else {
            (vec![cr(BIG, "row", 5.0)], FV::ABSENT)
        };
        let ty = if ex { ORDER } else { BIG };
        fs.extend([set(ty, "row", "amount", json!(6)), tr(ty, "row", "submit")]);
        let (sl, o) = (
            load_slice(&h.c, ex.then_some(row.clone())).unwrap(),
            fo(&fs),
        );
        let p = h.p(&sl, "w", &o).unwrap();
        assert_eq!(
            (p.writes.len(), &p.writes[0].key, p.writes[0].expected),
            (1, &row, exp)
        );
        h.go("w", &sl, &o).unwrap();
        assert_eq!(h.st(&row), Some("submitted".into()));
        assert_eq!(
            h.p(&sl, "u", &fo(&[set(ORDER, "unread", "amount", json!(1))]))
                .unwrap_err()
                .code(),
            "decision.not_in_slice"
        );
    }
    let (row, base, mut h) = (fk(BIG, "new"), fk(ORDER, "new"), Env::new(&defs));
    for ra in [false, true] {
        let sl = load_slice(&h.c, ra.then_some(row.clone())).unwrap();
        for ch in [
            set(ORDER, "new", "amount", json!(6)),
            tr(ORDER, "new", "submit"),
        ] {
            h.bad(
                &sl,
                &tn("a"),
                &fo(&[cr(BIG, "new", 5.0), ch]),
                "decision.not_in_slice",
            );
            assert!(!h.c.load(&row).unwrap().exists() && !h.c.load(&base).unwrap().exists());
        }
    }
    let p = h
        .p(&h.sl(&[row]), "b", &fo(&[cr(ORDER, "new", 5.0)]))
        .unwrap();
    assert_eq!((p.writes.len(), &p.writes[0].key), (1, &base));

    let t_defs: Vec<ObjectTypeDef> = j(
        r#"[{"name":"commerce.Ticket","properties":[{"id":"title","type":{"kind":"text"}},{"id":"tier","type":{"kind":"ref","name":"commerce.tier"}}]},{"name":"commerce.AcmeTicket","extends":"commerce.Ticket","lifecycles":[{"property":"acme__stage","initial":["open"],"terminal":["closed"],"transitions":[{"id":"triage","from":["open"],"to":"triaged"},{"id":"close","from":["open","triaged"],"to":"closed","guards":["self.title != \"\""]}]}]},{"name":"commerce.TieredTicket","extends":"commerce.Ticket","lifecycles":[{"property":"tier","initial":["bronze"],"transitions":[{"id":"upgrade","from":["bronze"],"to":"gold"}]}]}]"#,
    );
    let ext: ObjectTypeExtension = j(
        r#"{"namespace":"acme","target":"commerce.Ticket","properties":[{"id":"acme__stage","type":{"kind":"enum","values":[{"value":"open"},{"value":"triaged"},{"value":"closed"}]},"default":"open"}]}"#,
    );
    let mut h = Env {
        c: new_cell(),
        cat: TypeCatalog::new(&t_defs).with_extensions([&ext]),
    };
    let t1 = fk("commerce.AcmeTicket", "T-1");
    h.go("t1", &FactSlice::new(), &out(r#"{"op":"create","objectType":"commerce.AcmeTicket","key":"T-1","values":{"title":"p"}}"#)).unwrap();
    assert_eq!(fact_value(&h.c, &t1, "acme__stage"), Some("open".into()));
    let sl1 = h.sl(&[t1]);
    h.bad(&sl1, &tn("t2"), &out(r#"{"op":"set","objectType":"commerce.AcmeTicket","key":"T-1","property":"acme__stage","value":"closed"}"#), "artifact_set.lifecycle.direct_write");
    h.go("t2", &sl1, &out(r#"{"op":"transition","objectType":"commerce.AcmeTicket","key":"T-1","lifecycle":"acme__stage","transition":"triage"}"#)).unwrap();
    let t2 = fk("commerce.TieredTicket", "T-2");
    h.put(&t2, j(r#"{"title":"x","tier":"bronze"}"#));
    let sl2 = h.sl(&[t2]);
    for (f, code) in [
        (
            r#"{"op":"set","objectType":"commerce.TieredTicket","key":"T-2","property":"tier","value":"gold"}"#,
            "artifact_set.lifecycle.direct_write",
        ),
        (
            r#"{"op":"transition","objectType":"commerce.TieredTicket","key":"T-2","lifecycle":"tier","transition":"upgrade"}"#,
            "decision.unresolved_lifecycle",
        ),
        (
            r#"{"op":"create","objectType":"commerce.TieredTicket","key":"T-3","values":{"tier":"bronze"}}"#,
            "decision.unresolved_lifecycle",
        ),
    ] {
        h.bad(&sl2, &tn("u"), &out(f), code);
    }
    let cr_bad = out(
        r#"{"op":"create","objectType":"commerce.AcmeTicket","key":"T-9","values":{"acme__stage":"closed"}}"#,
    );
    assert_eq!(
        commit_decision(
            &mut h.c,
            &TypeCatalog::new(&t_defs),
            &FactSlice::new(),
            &tn("u2"),
            &cr_bad
        )
        .unwrap_err()
        .code(),
        "decision.unresolved_lifecycle"
    );

    let (src, utc) = ("2024-02-29T12:30:00+02:30", "2024-02-29T10:00:00Z");
    let pts: [PropertyTypeDef; 1] = [j(
        r#"{"name":"shared.instant","type":{"kind":"timestamp","timezone":"offset"}}"#,
    )];
    let edefs: Vec<ObjectTypeDef> = j(
        r#"[{"name":"effective.Base","properties":[{"id":"amount","type":{"kind":"integer"},"default":"-1"},{"id":"inherited_at","type":{"kind":"timestamp","timezone":"utc"},"default":"2024-02-29T12:30:00+02:30"},{"id":"shared_at","type":{"kind":"ref","name":"shared.instant"},"default":"2024-02-29T12:30:00+02:30"}]},{"name":"effective.Sub","extends":"effective.Base","properties":[{"id":"amount","type":{"kind":"integer"}}]}]"#,
    );
    let eext: ObjectTypeExtension = j(
        r#"{"namespace":"acme","target":"effective.Base","properties":[{"id":"acme__level","type":{"kind":"text"},"default":"gold"},{"id":"acme__occurred_at","type":{"kind":"timestamp","timezone":"offset"},"default":"2024-02-29T12:30:00+02:30"}]}"#,
    );
    let ecat = TypeCatalog::new(&edefs)
        .with_extensions([&eext])
        .with_property_types(&pts);
    let want_e = rec(
        json!({"amount":-1,"acme__level":"gold","inherited_at":utc,"shared_at":utc,"acme__occurred_at":utc}),
    );
    assert_eq!(
        ecat.effective_object_values(&OTN("effective.Sub".into()), &JsonObject::new())
            .unwrap(),
        want_e
    );
    let lname = OTN("effective.LinkSource".into());
    let mk_ls = |def: &str| -> ObjectTypeDef {
        let mut d: ObjectTypeDef = j(
            r#"{"name":"effective.LinkSource","links":[{"id":"events","target":"effective.LinkTarget","cardinality":{"to":"many","from":"many"},"properties":[{"id":"occurred_at","type":{"kind":"timestamp","timezone":"offset"},"default":"x"},{"id":"on_date","type":{"kind":"date"},"default":"2024-02-29"},{"id":"optional_at","type":{"kind":"timestamp","timezone":"offset"},"constraints":{"nullable":true}}]}]}"#,
        );
        d.links[0].properties[0].default = Some(jv(json!(def)));
        d
    };
    let (valid, invalid, tgt): (ObjectTypeDef, ObjectTypeDef, ObjectTypeDef) = (
        mk_ls(src),
        mk_ls("bad"),
        j(r#"{"name":"effective.LinkTarget"}"#),
    );
    for (def, sub, exp) in [
        (&valid, "{}", Ok("2024-02-29")),
        (
            &valid,
            r#"{"occurred_at":"2024-02-29T11:00:00+01:00","on_date":"2024-02-28"}"#,
            Ok("2024-02-28"),
        ),
        (
            &valid,
            r#"{"occurred_at":"bad"}"#,
            Err(("occurred_at", "valid timestamp")),
        ),
        (
            &valid,
            r#"{"on_date":"2024-02-30"}"#,
            Err(("on_date", "valid date")),
        ),
        (&invalid, "{}", Err(("occurred_at", "valid timestamp"))),
    ] {
        let r = TypeCatalog::new([def, &tgt]).effective_link_values(&lname, "events", &j(sub));
        match exp {
            Ok(d) => assert_eq!(
                r.unwrap(),
                rec(json!({"occurred_at":utc,"on_date":d,"optional_at":null}))
            ),
            Err((f, l)) => assert!(
                matches!(r, Err(EVE::ValueType { property, expected }) if property == f && expected == l)
            ),
        }
    }

    let arts: Vec<Value> = j(include_str!(
        "../../norn-decisions/tests/fixtures/typed-ordered-fold.json"
    ));
    let mut rules: BTreeMap<String, norn_ir::RuleRoot> = BTreeMap::new();
    for a in &arts {
        if a["kind"] == "rule" {
            rules.insert(
                a["artifactId"].as_str().unwrap().into(),
                jv(a["payload"].clone()),
            );
        }
    }
    let step = BTreeMap::from([(
        "example.fold.step.rule".into(),
        rules["example.fold.step.rule"].clone(),
    )]);
    let db = DecisionBinding {
        profile_id: "norn-zen/7".into(),
        environment_hash: "fm".into(),
    };
    let dec = AdmittedDecision::admit(&rules["example.fold.total.rule"], &step, db).unwrap();
    let mut def: ObjectTypeDef = jv(arts
        .iter()
        .find_map(|a| a["payload"].get("objectType"))
        .unwrap()
        .clone());
    def.links.push(j(r#"{"id":"members","target":"example.Accumulation","cardinality":{"from":"many","to":"many"}}"#));
    let (fdefs, ks) = (
        vec![def],
        ["pool", "a", "b", "unrelated"].map(|i| fk("example.Accumulation", i)),
    );
    let (fcat, part, lims) = (
        TypeCatalog::new(&fdefs),
        [(ks[0].clone(), "members".into())],
        ResourceLimitProfile::norn_limits_v1().slice,
    );
    let edge = |t: &FK| {
        add_link(
            LinkKey::new(ks[0].clone(), "members", t.clone()),
            FV::ABSENT,
            JsonObject::new(),
        )
    };
    for (cnt, psz, race) in [
        (0, None, "none"),
        (0, Some(1), "insert"),
        (1, None, "insert"),
        (2, None, "none"),
        (2, None, "insert"),
        (2, None, "remove"),
        (2, None, "update"),
        (2, Some(0), "none"),
        (2, Some(1), "none"),
    ] {
        let mut h = HookCell::with_page_size(new_cell().with_types(fdefs.clone()), psz);
        let ws = ks
            .iter()
            .zip([99, 2, 3, 99])
            .map(|(k, t)| {
                put_fact(
                    k.clone(),
                    FV::ABSENT,
                    rec(json!({"id":k.key,"total":t,"count":0})),
                )
            })
            .collect();
        h.cell_mut()
            .commit(commit_writes_and_links(
                ws,
                ks[1..=cnt].iter().map(edge).collect(),
            ))
            .unwrap();
        let (b, lb) = (vis(&h.cell(), &ks), h.cell().ledger().len());
        if cnt > 0 {
            let mut s = lims;
            s.max_records = 1;
            assert!(load_partition_slice(&*h.cell(), &fcat, [], &part, s).is_err());
        }
        let mut tiny = lims;
        tiny.max_canonical_bytes = 1;
        assert!(load_partition_slice(&*h.cell(), &fcat, [ks[3].clone()], &[], tiny).is_err());
        let sl = load_partition_slice(&h, &fcat, [ks[3].clone()], &part, lims);
        assert_eq!(h.prefix_seen(), psz.map(|s| s.min(cnt)));
        if cnt == 2 && psz.is_some() {
            assert_eq!(
                (
                    sl.unwrap_err().code(),
                    h.commit_calls(),
                    vis(&h.cell(), &ks)
                ),
                ("decision.invalid_output", 0, b)
            );
            continue;
        }
        let sl = sl.unwrap();
        let [rd] = sl.partition_reads() else {
            panic!("one read")
        };
        assert!(rd.targets.iter().map(|m| &m.key.target).eq(&ks[1..=cnt]));
        let items: Vec<_> = rd.targets.iter().map(|m| json!({"id":m.key.target.key,"amount":sl.facts()[&m.key.target].values.as_ref().unwrap()["total"]})).collect();
        let inp: RV =
            jv(json!({"items":items,"initial":{"total":0,"count":0,"ids":[],"segments":[]}}));
        let vs = dec
            .validate_slice(value_from_runtime(&inp).unwrap())
            .unwrap();
        let ve = dec
            .type_event(norn_expr::Value::object([("kind", "allocate".into())]))
            .unwrap();
        let ev = evaluate(&dec, &vs, &ve, norn_expr::EvaluationBudget::new(2_000_000)).unwrap();
        assert_eq!(
            ev.output.commands[0]["state"].as_object().unwrap()["total"],
            RV::from([0_i64, 2, 5][cnt])
        );
        let mut eff = ev.output;
        eff.facts.push(jv(set(
            "example.Accumulation",
            "unrelated",
            "total",
            json!(0),
        )));
        eff.timers.push(rec(json!({"afterMillis": 10})));
        let p = sl
            .prepare::<Infallible>(&fcat, &tn("fm"), &eff, &EnvelopeLimits::V1)
            .unwrap();
        assert_eq!(p.link_reads, sl.partition_reads());
        if race != "none" {
            let conc = match race {
                "insert" => commit_links(vec![edge(&ks[cnt + 1])]),
                "remove" => commit_links(vec![remove_link(edge(&ks[1]).key, FV(1))]),
                _ => commit_writes(vec![put_fact(
                    ks[1].clone(),
                    FV(1),
                    j(r#"{"id":"a","total":4,"count":0}"#),
                )]),
            };
            h.cell_mut().commit(conc).unwrap();
            let b2 = vis(&h.cell(), &ks);
            assert!(h.commit(p).is_err() && vis(&h.cell(), &ks) == b2);
        } else {
            h.commit(p).unwrap();
            assert_eq!(
                (
                    h.cell().ledger().len(),
                    h.cell().outbox().len(),
                    h.cell().timers().len()
                ),
                (lb + 1, 1, 1)
            );
            assert_eq!(fact_value(&*h.cell(), &ks[3], "total"), Some(0_i64.into()));
        }
        assert_eq!(h.commit_calls(), 1);
    }

    let check_imm = |imm: bool, amt: i64| {
        let mut ds = types();
        ds[0].immutable = imm;
        let h = Env::new(&ds);
        for ty in [ORDER, BIG] {
            let v: JsonObject =
                j(r#"{"order_no":"row","amount":1,"status":"draft","approver":""}"#);
            let ex = FactSlice::from([(
                fk(ty, "row"),
                FactState {
                    version: FV(1),
                    values: Some(v),
                },
            )]);
            for ch in [
                set(ty, "row", "amount", json!(amt)),
                tr(ty, "row", "submit"),
                del(ty, "row"),
            ] {
                assert!(
                    h.p(
                        &FactSlice::new(),
                        "n",
                        &fo(&[cr(ty, "row", 1.0), ch.clone()])
                    )
                    .is_ok()
                );
                let r = h.p(&ex, "e", &fo(&[ch]));
                if imm {
                    assert!(
                        r.as_ref().unwrap_err().code() == "decision.invalid_output"
                            && r.unwrap_err().to_string().contains("immutable")
                    );
                } else {
                    assert!(r.is_ok());
                }
            }
        }
    };
    hegel::Hegel::new(|tc| {
        check_imm(
            tc.draw(gs::booleans()),
            tc.draw(gs::integers::<i64>().min_value(0).max_value(999)),
        )
    })
    .run();
    let mut idefs = types();
    idefs[0].immutable = true;
    let (mut host, ak) = (new_cell().with_types(idefs), fk(BIG, "ao"));
    let vals: JsonObject = j(r#"{"order_no":"ao","amount":1,"status":"draft","approver":""}"#);
    host.commit(create_commit(ak.clone(), vals.clone()))
        .unwrap();
    let b = vis(&host, std::slice::from_ref(&ak));
    for (exp, code) in [
        (b.0[0].version, "commit.immutable_object"),
        (FV::ABSENT, "commit.conflict"),
    ] {
        for m in [
            FactMutation::Put {
                values: vals.clone(),
            },
            FactMutation::Delete,
        ] {
            let w = FactWrite {
                key: ak.clone(),
                expected: exp,
                mutation: m,
            };
            assert_eq!(
                host.commit(commit_writes(vec![w])).unwrap_err().code(),
                code
            );
            assert_eq!(vis(&host, std::slice::from_ref(&ak)), b);
        }
    }

    let bt = OTN("budget.T0000".into());
    let mk_bt = |n: usize| -> Vec<ObjectTypeDef> {
        (0..n)
            .map(|i| jv(json!({"name": format!("budget.T{i:04}")})))
            .collect()
    };
    let (ok_d, bad_d) = (mk_bt(4_096), mk_bt(4_097));
    let (ok_c, bad_c) = (TypeCatalog::new(&ok_d), TypeCatalog::new(&bad_d));
    assert!(
        ok_c.effective_refusal().is_none()
            && ok_c
                .effective_object_values(&bt, &JsonObject::new())
                .is_ok()
    );
    let rf = bad_c.effective_refusal().unwrap();
    assert_eq!((rf.dimension, rf.limit), ("registered types", 4_096));
    assert!(
        matches!(
            bad_c.effective_object_values(&bt, &JsonObject::new()),
            Err(EVE::ViewRefused(_))
        ) && bad_c
            .effective_link_values(&bt, "any", &JsonObject::new())
            .is_err()
    );

    let iface: InterfaceDef = j(
        r#"{"name":"core.Commitment","properties":[{"id":"order_no","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},{"id":"status","type":{"kind":"enum","values":[{"value":"proposed"},{"value":"active"},{"value":"fulfilled"},{"value":"cancelled"}]}}],"lifecycles":[{"property":"status","initial":["proposed"],"terminal":["fulfilled","cancelled"],"immutable":["active","fulfilled"],"transitions":[{"id":"activate","from":["proposed"],"to":"active","guards":["self.amount > 0"]},{"id":"fulfill","from":["active"],"to":"fulfilled","mode":"fact"},{"id":"cancel","from":["proposed","active"],"to":"cancelled"}]}]}"#,
    );
    let itype: ObjectTypeDef = j(
        r#"{"name":"sales.SupplyCommitment","implements":["core.Commitment"],"properties":[{"id":"order_no","type":{"kind":"text"}},{"id":"amount","type":{"kind":"integer"}},{"id":"approver","type":{"kind":"text"}},{"id":"status","type":{"kind":"enum","values":[{"value":"proposed"},{"value":"active"},{"value":"fulfilled"},{"value":"cancelled"}]},"default":"proposed"}]}"#,
    );
    const IMPL: &str = "sales.SupplyCommitment";
    let (ts, ifs) = ([itype], [iface]);
    let mut h = Env {
        c: new_cell(),
        cat: TypeCatalog::new(&ts).with_interfaces(&ifs),
    };
    let k0 = h.seed(IMPL, "CM-0", 0.0);
    let ks = [k0.clone()];
    assert_eq!(h.st(&k0), Some("proposed".into()));
    for (id, fs, exp) in [
        (
            "c1",
            vec![tr(IMPL, "CM-0", "activate")],
            Err("decision.guard_false"),
        ),
        (
            "c2",
            vec![tr(IMPL, "CM-0", "fulfill")],
            Err("lifecycle.validation.undeclared_write"),
        ),
        (
            "c3",
            vec![set(IMPL, "CM-0", "status", json!("active"))],
            Err("artifact_set.lifecycle.direct_write"),
        ),
        (
            "c4",
            vec![
                set(IMPL, "CM-0", "amount", json!(100)),
                tr(IMPL, "CM-0", "activate"),
            ],
            Ok("active"),
        ),
        (
            "c5",
            vec![set(IMPL, "CM-0", "amount", json!(200))],
            Err("lifecycle.validation.immutable_state_write"),
        ),
        ("c6", vec![tr(IMPL, "CM-0", "fulfill")], Ok("fulfilled")),
    ] {
        match exp {
            Ok(s) => {
                h.run(id, &ks, &fs).unwrap();
                assert_eq!(h.st(&k0), Some(s.into()));
            }
            Err(c) => assert_eq!(h.run(id, &ks, &fs).unwrap_err().code(), c),
        }
    }
    let sl = h.sl(&ks);
    let bad = commit_decision(
        &mut h.c,
        &TypeCatalog::new(&ts),
        &sl,
        &tn("c7"),
        &fo(&[set(IMPL, "CM-0", "status", json!("proposed"))]),
    )
    .unwrap_err();
    assert!(matches!(bad, DR::InvalidOutput { .. }));
}
