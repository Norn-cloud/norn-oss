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
use norn_ir::{
    DecisionOutput as DO, InterfaceDef, ObjectTypeDef, ObjectTypeName as OTN, PropertyId,
    ZenExpression,
};
use norn_kernel::cell_host::{JsonObject, JsonValue as JV};
use norn_kernel::{
    DecisionRefusal as DR, EffectiveValuesError as EVE, FactEvent as FE, FactKey as FK,
    FactVersion as FV, *,
};
use norn_testkit::hegel::{self, generators as gs};
use serde_json::{Value, json};
use std::convert::Infallible;
const ORDER: &str = "commerce.SalesOrder";
const BIG: &str = "commerce.BigOrder";
#[rustfmt::skip]
fn fo(fs: &[Value]) -> DO { jv(json!({"facts": fs, "commands": [], "timers": []})) }
#[rustfmt::skip]
fn cr(ty: &str, id: &str, a: f64) -> Value { json!({"op":"create","objectType":ty,"key":id,"values":{"order_no":id,"amount":a,"approver":""}}) }
#[rustfmt::skip]
fn tr(ty: &str, id: &str, n: &str) -> Value { json!({"op":"transition","objectType":ty,"key":id,"lifecycle":"status","transition":n}) }
#[rustfmt::skip]
fn set(ty: &str, id: &str, p: &str, v: &Value) -> Value { json!({"op":"set","objectType":ty,"key":id,"property":p,"value":v}) }
#[rustfmt::skip]
fn del(ty: &str, id: &str) -> Value { json!({"op":"delete","objectType":ty,"key":id}) }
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
    #[track_caller]
    fn assert_bad_facts(&mut self, slice: &FactSlice, turn: &str, facts: &[Value], code: &str) {
        self.bad(slice, &tn(turn), &fo(facts), code);
    }
    fn st(&self, k: &FK) -> Option<JV> {
        fact_value(&self.c, k, "status")
    }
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
            Act::Set(a) => vec![set(kind, "order", "amount", &json!(a))],
            Act::Sub => vec![tr(kind, "order", "submit")],
            Act::App => vec![tr(kind, "order", "approve")],
            Act::AApp => vec![
                set(kind, "order", "approver", &json!("ops")),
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
    let ty = "temporal.Guarded";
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
            fs.push(set(ty, "row", f, &json!(t)));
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
}
#[test]
fn decision_fixtures_subtypes_extensions_fold_and_immutability() {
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
                set(ty, "row", "amount", &json!(amt)),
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
            vec![set(IMPL, "CM-0", "status", &json!("active"))],
            Err("artifact_set.lifecycle.direct_write"),
        ),
        (
            "c4",
            vec![
                set(IMPL, "CM-0", "amount", &json!(100)),
                tr(IMPL, "CM-0", "activate"),
            ],
            Ok("active"),
        ),
        (
            "c5",
            vec![set(IMPL, "CM-0", "amount", &json!(200))],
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
        &fo(&[set(IMPL, "CM-0", "status", &json!("proposed"))]),
    )
    .unwrap_err();
    assert!(matches!(bad, DR::InvalidOutput { .. }));
}

#[rustfmt::skip]
#[test]
fn limit_profile_value_bounds_refuse_overflow_and_honor_explicit_caps() {
    let defs: Vec<ObjectTypeDef> = j(r#"[{"name":"example.Task","properties":[{"id":"id","type":{"kind":"text"}},{"id":"title","type":{"kind":"text"}},{"id":"code","type":{"kind":"text"},"constraints":{"maxLength":8}},{"id":"tags","type":{"kind":"json-ext"},"constraints":{"nullable":true}}]}]"#);
    let (cat, ty) = (TypeCatalog::new(&defs), OTN("example.Task".into()));
    for (vals, ok) in [(json!({"id":"t-1","title":"Normal CRUD task","code":"OK-1","tags":["a","b"]}), true), (json!({"id":"t-2","title":"x".repeat(65_537),"code":"OK-1"}), false), (json!({"id":"t-3","title":"ok","code":"TOO-LONG-9"}), false), (json!({"id":"t-4","title":"ok","code":"OK-1","tags":vec!["a"; 1_001]}), false), (json!({"id":"t-5","title":"ok","code":"OK-1","tags":vec!["x".repeat(40_000); 8]}), false)] {
        assert_eq!(cat.effective_object_values(&ty, &serde_json::from_value::<JsonObject>(vals).unwrap()).is_ok(), ok);
    }
}
