//! Ordered-fold oracle replay (independent generated 1008 FIFO histories,
//! 648 moving-average histories, transfers, returns, capacity),
//! independent signed-integer scaled/rescale oracles, sticky shared fuel,
//! excess-precision & scaled-profile bypass refusals, and bundle-aware tzdb.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_core::scaled::{
    QuotientRefusal as QR, ScaledRefusal as SR, binary as sbin, coefficient as scoeff,
    rescale as sres,
};
use norn_core::{CoreEnv, Dec, MAX_MANTISSA, ValidatedInputs, Value as CV, admit_core};
use norn_expr::decision::{AdmissionError, AdmittedDecision, DecisionError, evaluate, evaluate_in};
use norn_expr::temporal::TzdbBundle;
use norn_expr::{
    EvaluationBudget as EB, Number, TurnFuel, Value, evaluate_core_metered_in, rescale_decimal,
    to_core_value,
};
use norn_ir::jdm::{
    FoldArithmetic, FoldOrderKey, FoldOrderKind, JdmEdge, JdmExpression, JdmExpressionContent,
    JdmGraph, JdmNode, JdmSubDecisionContent, OrderedFold,
};
use norn_ir::members::WholeNumber;
use norn_ir::v2::core::{
    BinOp as BO, Block, CoreProgram, Let, Literal, Op, Param, ReadPath, ScaledOp as SO, UnOp,
};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::{CoreType as CT, DecimalTy};
use norn_ir::{
    DecimalLiteral, LinkId, PropertyAdditivity, PropertyId, PropertyType, RULE_IR_V2_VERSION,
    Rounding as R, RuleContractV2, RuleRoot, RuntimeValue,
};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{Hegel, Settings, generators as gs};
use serde_json::{Value as Json, json};

use super::decision_support::{binding, run, value};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
const MODES: [R; 5] = [
    R::Refuse,
    R::TowardZero,
    R::HalfEven,
    R::HalfAwayFromZero,
    R::Floor,
];
const OPS: [SO; 4] = [SO::Add, SO::Subtract, SO::Multiply, SO::Divide];

struct F {
    n: u32,
    l: Vec<Let>,
}
#[rustfmt::skip]
impl F {
    const fn new() -> Self { Self { n: 0, l: Vec::new() } }
    fn id(&mut self) -> ValueId { let id = ValueId::from_raw(self.n); self.n = self.n.saturating_add(1); id }
    fn e(&mut self, ty: CT, op: Op) -> ValueId { let id = self.id(); self.l.push(Let { id, ty, op }); id }
    fn sub(&mut self, f: impl FnOnce(&mut Self) -> ValueId) -> Block { let mut s = Self { n: self.n, l: Vec::new() }; let result = f(&mut s); self.n = s.n; Block { lets: s.l, result } }
    fn r(&mut self, ty: CT, a: &str, p: &str) -> ValueId { self.e(ty, Op::Read { path: ReadPath { alias: a.into(), hops: Vec::new(), property: PropertyId(p.into()) } }) }
    fn rh(&mut self, ty: CT, a: &str, h: &str, p: &str) -> ValueId { self.e(ty, Op::Read { path: ReadPath { alias: a.into(), hops: vec![LinkId(h.into())], property: PropertyId(p.into()) } }) }
    fn d(&mut self, s: &str) -> ValueId { self.e(d0(), Op::Const { value: Literal::Decimal(DecimalLiteral(s.into())) }) }
    fn t(&mut self, s: &str) -> ValueId { self.e(txt(), Op::Const { value: Literal::Text(s.into()) }) }
    fn b(&mut self, fun: BO, lhs: ValueId, rhs: ValueId) -> ValueId { self.e(CT::Bool, Op::Bin { fun, lhs, rhs }) }
    fn eq_t(&mut self, lhs: ValueId, lit: &str) -> ValueId { let r = self.t(lit); self.b(BO::Eq, lhs, r) }
    fn s(&mut self, fun: SO, lhs: ValueId, rhs: ValueId) -> ValueId { self.e(d0(), Op::ScaledBinary { fun, lhs, rhs, scale: 0, rounding: R::HalfAwayFromZero }) }
    fn f(&mut self, ty: CT, record: ValueId, field: &str) -> ValueId { self.e(ty, Op::Field { record, field: field.into() }) }
    fn ite(&mut self, ty: CT, cond: ValueId, then: Block, otherwise: Block) -> ValueId { self.e(ty, Op::If { cond, then, otherwise }) }
    fn rec(&mut self, ty: CT, fs: &[(&str, ValueId)]) -> ValueId { self.e(ty, Op::Record { fields: fs.iter().map(|&(k, v)| (k.into(), v)).collect() }) }
    fn trap(&mut self, ty: CT) -> Block { self.sub(|s| { let n = s.e(CT::Option { inner: Box::new(ty.clone()) }, Op::Const { value: Literal::None }); s.e(ty, Op::Unwrap { value: n }) }) }
    fn push1(&mut self, ty: CT, list: ValueId, item: ValueId) -> ValueId { let one = self.e(ty.clone(), Op::List { items: vec![item] }); self.e(ty, Op::ListConcat { lhs: list, rhs: one }) }
    fn prg(self, result: ValueId) -> CoreProgram { CoreProgram { params: IdxVec::new(), tables: IdxVec::new(), body: Block { lets: self.l, result } } }
}

#[rustfmt::skip]
fn build(f: impl FnOnce(&mut F) -> ValueId) -> CoreProgram { let mut b = F::new(); let r = f(&mut b); b.prg(r) }
#[rustfmt::skip]
fn txt() -> CT { CT::Text { max_bytes: 64 } }
#[rustfmt::skip]
fn dty(scale: u8, rounding: R) -> CT { CT::Decimal(Box::new(DecimalTy { scale, lo: DecimalLiteral("-999999999999".into()), hi: DecimalLiteral("999999999999".into()), rounding: Some(rounding) })) }
#[rustfmt::skip]
fn d0() -> CT { dty(0, R::HalfAwayFromZero) }
#[rustfmt::skip]
fn rty(fs: &[(&str, CT)]) -> CT { CT::Record { members: fs.iter().map(|(k, v)| ((*k).into(), v.clone())).collect() } }
#[rustfmt::skip]
fn lty(elem: CT, max_len: u32) -> CT { CT::List { elem: Box::new(elem), max_len } }
#[rustfmt::skip]
fn lay_ty() -> CT { rty(&[("id", txt()), ("quantity", d0()), ("value", d0())]) }
#[rustfmt::skip]
fn iss_ty() -> CT { rty(&[("id", txt()), ("quantity", d0()), ("rq", d0()), ("rv", d0()), ("value", d0())]) }
#[rustfmt::skip]
fn pure(result: ValueId) -> Block { Block { lets: Vec::new(), result } }
#[rustfmt::skip]
fn pj(s: &str) -> Res<Json> { Ok(serde_json::from_str(s)?) }
#[rustfmt::skip]
fn jg<'a>(v: &'a Json, k: &str) -> Res<&'a Json> { v.get(k).ok_or_else(|| format!("missing `{k}`").into()) }
#[rustfmt::skip]
fn emp_list() -> CoreProgram { build(|b| b.e(lty(rty(&[("id", txt())]), 1), Op::List { items: Vec::new() })) }
#[rustfmt::skip]
fn enode(id: &str, exprs: Vec<(&str, CoreProgram)>) -> JdmNode {
    let expressions = exprs.into_iter().map(|(k, value)| JdmExpression { id: k.into(), key: k.into(), value }).collect();
    JdmNode::ExpressionNode { id: id.into(), name: id.into(), position: None, content: JdmExpressionContent { expressions, input_field: None, output_path: None, execution_mode: None, pass_through: Some(false) } }
}
#[rustfmt::skip]
fn graph_of(mid: Vec<JdmNode>) -> JdmGraph {
    let mut nodes = vec![JdmNode::InputNode { id: "in".into(), name: "in".into(), position: None, content: None }];
    let (mut edges, mut prev) = (Vec::new(), "in".to_owned());
    for (i, node) in mid.into_iter().enumerate() { let id = node.id().to_owned(); edges.push(JdmEdge { id: format!("e{i}"), source_id: prev, target_id: id.clone(), source_handle: None, edge_type: None }); prev = id; nodes.push(node); }
    nodes.push(JdmNode::OutputNode { id: "out".into(), name: "out".into(), position: None, content: None });
    edges.push(JdmEdge { id: "eo".into(), source_id: prev, target_id: "out".into(), source_handle: None, edge_type: None });
    JdmGraph { content_type: None, nodes, edges, imports: Vec::new(), settings: None }
}
#[rustfmt::skip]
fn mk_rule(id: &str, ct: RuleContractV2, ins: &Json, outs: &Json, g: JdmGraph) -> Res<RuleRoot> {
    let c = if ct == RuleContractV2::Decide { "decide" } else { "sub_decision" };
    let mut r: RuleRoot = serde_json::from_value(json!({"ruleId":id,"ruleVersion":RULE_IR_V2_VERSION,"contract":c,"scopeRequired":[],"inputSchema":ins,"outputSchema":outs,"graph":{"nodes":[],"edges":[]}}))?;
    r.graph = Some(g);
    Ok(r)
}
#[rustfmt::skip]
fn fold_rule(id: &str, it: &Json, st: &Json, st_ty: CT, arith: FoldArithmetic, step_exprs: Vec<(&str, CoreProgram)>, check_fifo: bool) -> Res<(RuleRoot, BTreeMap<String, RuleRoot>)> {
    let (ev, rec) = (pj(r#"{"type":"object","properties":{"kind":{"type":"string"}},"required":["kind"],"additionalProperties":false}"#)?, pj(r#"{"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}"#)?);
    let sl = json!({"type":"object","properties":{"items":{"type":"array","items":it},"initial":st},"required":["items","initial"],"additionalProperties":false});
    let r_in = json!({"type":"object","properties":{"slice":sl,"event":ev},"required":["slice","event"],"additionalProperties":false});
    let c_it = json!({"type":"object","properties":{"actionId":{"type":"string"},"state":st},"required":["actionId","state"],"additionalProperties":false});
    let r_out = json!({"type":"object","properties":{"facts":{"type":"array","items":rec},"commands":{"type":"array","items":c_it},"timers":{"type":"array","items":rec}},"required":["facts","commands","timers"],"additionalProperties":false});
    let ofold = OrderedFold { semantics_version: "1.0".into(), order: vec![FoldOrderKey { property: "id".into(), kind: FoldOrderKind::String }], identity: "id".into(), item_schema: serde_json::from_value(it.clone())?, accumulator_schema: serde_json::from_value(st.clone())?, initial: build(|b| b.r(st_ty.clone(), "slice", "initial")), max_items: 4096, max_accumulator_bytes: 1_048_576, arithmetic: arith };
    let fnode = JdmNode::DecisionNode { id: "fold".into(), name: "fold".into(), position: None, content: JdmSubDecisionContent { key: "oracle.step".into(), input_field: Some("slice.items".into()), output_path: Some("result".into()), execution_mode: None, pass_through: Some(true), ordered_fold: Some(ofold) } };
    let (mut cb, mut params) = (F::new(), IdxVec::new());
    params.push(Param { name: "result".into(), ty: st_ty.clone() })?;
    let (res, aid) = (cb.e(st_ty.clone(), Op::Param { param: ParamId::from_raw(0) }), cb.t("result"));
    let CT::Record { members } = &st_ty else { return Err("expected record accumulator".into()) };
    let projection = members.iter().map(|(key, ty)| (key.as_str(), build(|b| b.r(ty.clone(), "input", key)))).collect();
    let step_graph = graph_of(vec![enode("s0", step_exprs), enode("project", projection)]);
    let cty = rty(&[("actionId", txt()), ("state", st_ty)]);
    let (crec, list_ty) = (cb.rec(cty.clone(), &[("actionId", aid), ("state", res)]), lty(cty, 1));
    let clist = cb.e(list_ty.clone(), Op::List { items: vec![crec] });
    let cfin = if check_fifo { let (id0, rd, z) = (cb.rh(d0(), "slice", "initial", "demand"), cb.f(d0(), res, "demand"), cb.d("0")); let (g1, g2) = (cb.b(BO::Gt, id0, z), cb.b(BO::Eq, rd, z)); let (ok, tr) = (cb.b(BO::And, g1, g2), cb.trap(list_ty.clone())); cb.ite(list_ty, ok, pure(clist), tr) } else { clist };
    let cmd_p = CoreProgram { params, tables: IdxVec::new(), body: Block { lets: cb.l, result: cfin } };
    let root = mk_rule(id, RuleContractV2::Decide, &r_in, &r_out, graph_of(vec![fnode, enode("emit", vec![("facts", emp_list()), ("commands", cmd_p), ("timers", emp_list())])]))?;
    let s_in = json!({"type":"object","properties":{"accumulator":st,"item":it,"index":{"type":"integer"}},"required":["accumulator","item","index"],"additionalProperties":false});
    Ok((root, BTreeMap::from([("oracle.step".into(), mk_rule("oracle.step", RuleContractV2::SubDecision, &s_in, st, step_graph)?)])))
}
#[rustfmt::skip]
fn fifo_decision() -> Res<AdmittedDecision> {
    let fl = pj(r#"{"type":"object","properties":{"id":{"type":"string"},"quantity":{"type":"integer"},"value":{"type":"integer"}},"required":["id","quantity","value"],"additionalProperties":false}"#)?;
    let fls = json!({"type":"array","items":fl});
    let st = json!({"type":"object","properties":{"demand":{"type":"integer"},"value":{"type":"integer"},"layers":fls,"allocations":fls},"required":["demand","value","layers","allocations"],"additionalProperties":false});
    let ls = lty(lay_ty(), 16);
    let st_ty = rty(&[("allocations", ls.clone()), ("demand", d0()), ("layers", ls.clone()), ("value", d0())]);
    let taken = build(|b| { let (ad, iq) = (b.r(d0(), "accumulator", "demand"), b.r(d0(), "item", "quantity")); let lt = b.b(BO::Lt, ad, iq); b.ite(d0(), lt, pure(ad), pure(iq)) });
    let cost = build(|b| { let (tk, iq, iv) = (b.r(d0(), "$", "taken"), b.r(d0(), "item", "quantity"), b.r(d0(), "item", "value")); let eq = b.b(BO::Eq, tk, iq); let o = b.sub(|s| { let p = s.s(SO::Multiply, tk, iv); s.s(SO::Divide, p, iq) }); b.ite(d0(), eq, pure(iv), o) });
    let demand = build(|b| { let (ad, iq, iv, tk, z) = (b.r(d0(), "accumulator", "demand"), b.r(d0(), "item", "quantity"), b.r(d0(), "item", "value"), b.r(d0(), "$", "taken"), b.d("0")); let (c1, c2, c3) = (b.b(BO::Gt, iq, z), b.b(BO::Ge, iv, z), b.b(BO::Ge, ad, z)); let c12 = b.b(BO::And, c1, c2); let ok = b.b(BO::And, c12, c3); let t = b.sub(|s| s.s(SO::Subtract, ad, tk)); let tr = b.trap(d0()); b.ite(d0(), ok, t, tr) });
    let val = build(|b| { let (av, c) = (b.r(d0(), "accumulator", "value"), b.r(d0(), "$", "cost")); b.s(SO::Add, av, c) });
    let layers = build(|b| { let (al, iid, iq, iv, tk, c) = (b.r(ls.clone(), "accumulator", "layers"), b.r(txt(), "item", "id"), b.r(d0(), "item", "quantity"), b.r(d0(), "item", "value"), b.r(d0(), "$", "taken"), b.r(d0(), "$", "cost")); let full = b.b(BO::Eq, tk, iq); let o = b.sub(|s| { let (rq, rv) = (s.s(SO::Subtract, iq, tk), s.s(SO::Subtract, iv, c)); let rec = s.rec(lay_ty(), &[("id", iid), ("quantity", rq), ("value", rv)]); s.push1(ls.clone(), al, rec) }); b.ite(ls.clone(), full, pure(al), o) });
    let allocs = build(|b| { let (aa, iid, tk, c, z) = (b.r(ls.clone(), "accumulator", "allocations"), b.r(txt(), "item", "id"), b.r(d0(), "$", "taken"), b.r(d0(), "$", "cost"), b.d("0")); let none = b.b(BO::Eq, tk, z); let o = b.sub(|s| { let rec = s.rec(lay_ty(), &[("id", iid), ("quantity", tk), ("value", c)]); s.push1(ls.clone(), aa, rec) }); b.ite(ls.clone(), none, pure(aa), o) });
    let (root, subs) = fold_rule("oracle.fifo", &fl, &st, st_ty, FoldArithmetic { scale: 0, rounding: R::HalfAwayFromZero }, vec![("taken", taken), ("cost", cost), ("demand", demand), ("value", val), ("layers", layers), ("allocations", allocs)], true)?;
    Ok(AdmittedDecision::admit(&root, &subs, binding())?)
}
#[rustfmt::skip]
fn average_decision() -> Res<AdmittedDecision> {
    let iss = pj(r#"{"type":"object","properties":{"id":{"type":"string"},"quantity":{"type":"integer"},"value":{"type":"integer"},"rq":{"type":"integer"},"rv":{"type":"integer"}},"required":["id","quantity","value","rq","rv"],"additionalProperties":false}"#)?;
    let it = pj(r#"{"type":"object","properties":{"id":{"type":"string"},"eventId":{"type":"string"},"kind":{"type":"string","enum":["receipt","delivery","return","transfer"]},"reference":{"type":"string"},"expected":{"type":["integer","null"]},"quantity":{"type":"integer"},"value":{"type":"integer"}},"required":["id","eventId","kind","reference","expected","quantity","value"],"additionalProperties":false}"#)?;
    let st = json!({"type":"object","properties":{"quantity":{"type":"integer"},"value":{"type":"integer"},"allocation":{"type":"integer"},"issues":{"type":"array","items":iss}},"required":["quantity","value","allocation","issues"],"additionalProperties":false});
    let is = lty(iss_ty(), 16);
    let st_ty = rty(&[("allocation", d0()), ("issues", is.clone()), ("quantity", d0()), ("value", d0())]);
    let prior = build(|b| { let (list, rf, e, z) = (b.r(is.clone(), "accumulator", "issues"), b.r(txt(), "item", "reference"), b.t(""), b.d("0")); let init = b.rec(iss_ty(), &[("id", e), ("quantity", z), ("rq", z), ("rv", z), ("value", z)]); let (acc, elem) = (b.id(), b.id()); let step = b.sub(|s| { let eid = s.f(txt(), elem, "id"); let m = s.b(BO::Eq, eid, rf); s.ite(iss_ty(), m, pure(elem), pure(acc)) }); b.e(iss_ty(), Op::Fold { list, init, acc, elem, step }) });
    let dup = build(|b| { let (list, ev) = (b.r(is.clone(), "accumulator", "issues"), b.r(txt(), "item", "eventId")); let init = b.e(CT::Bool, Op::Const { value: Literal::Bool(false) }); let (acc, elem) = (b.id(), b.id()); let step = b.sub(|s| { let eid = s.f(txt(), elem, "id"); let eq = s.b(BO::Eq, eid, ev); s.b(BO::Or, acc, eq) }); b.e(CT::Bool, Op::Fold { list, init, acc, elem, step }) });
    let cost = build(|b| {
        let (kind, iq, iv, aq, av, pr) = (b.r(txt(), "item", "kind"), b.r(d0(), "item", "quantity"), b.r(d0(), "item", "value"), b.r(d0(), "accumulator", "quantity"), b.r(d0(), "accumulator", "value"), b.r(iss_ty(), "$", "prior"));
        let (is_r, is_ret) = (b.eq_t(kind, "receipt"), b.eq_t(kind, "return"));
        let rb = b.sub(|s| { let (pq, pv, prq, prv) = (s.f(d0(), pr, "quantity"), s.f(d0(), pr, "value"), s.f(d0(), pr, "rq"), s.f(d0(), pr, "rv")); let (rem_q, rem_v) = (s.s(SO::Subtract, pq, prq), s.s(SO::Subtract, pv, prv)); let (full, rd) = (s.b(BO::Eq, iq, rem_q), s.sub(|d| { let p = d.s(SO::Multiply, iq, pv); d.s(SO::Divide, p, pq) })); let raw = s.ite(d0(), full, pure(rem_v), rd); let cap = s.b(BO::Gt, raw, rem_v); s.ite(d0(), cap, pure(rem_v), pure(raw)) });
        let db = b.sub(|s| { let (full, od) = (s.b(BO::Eq, iq, aq), s.sub(|d| { let p = d.s(SO::Multiply, iq, av); d.s(SO::Divide, p, aq) })); s.ite(d0(), full, pure(av), od) });
        let non_r = b.sub(|s| s.ite(d0(), is_ret, rb, db));
        b.ite(d0(), is_r, pure(iv), non_r)
    });
    let qty = build(|b| {
        let (kind, iq, iv, exp, aq, pr, dp, c, z) = (b.r(txt(), "item", "kind"), b.r(d0(), "item", "quantity"), b.r(d0(), "item", "value"), b.r(CT::Option { inner: Box::new(d0()) }, "item", "expected"), b.r(d0(), "accumulator", "quantity"), b.r(iss_ty(), "$", "prior"), b.r(CT::Bool, "$", "dup"), b.r(d0(), "$", "cost"), b.d("0"));
        let (is_r, is_ret, is_d, is_t) = (b.eq_t(kind, "receipt"), b.eq_t(kind, "return"), b.eq_t(kind, "delivery"), b.eq_t(kind, "transfer"));
        let (is_out, pos_q, rcpt_ok, pq, prq) = (b.b(BO::Or, is_d, is_t), b.b(BO::Gt, iq, z), b.b(BO::Ge, iv, z), b.f(d0(), pr, "quantity"), b.f(d0(), pr, "rq"));
        let rem_q = b.s(SO::Subtract, pq, prq);
        let (ret_ok, ndup, ole) = (b.b(BO::Le, iq, rem_q), b.e(CT::Bool, Op::Un { fun: UnOp::Not, arg: dp }), b.b(BO::Le, iq, aq));
        let out_ok = b.b(BO::And, ole, ndup);
        let n_ok = b.ite(CT::Bool, is_ret, pure(ret_ok), pure(out_ok));
        let (b_ok, has_e, eb, tr_c) = (b.ite(CT::Bool, is_r, pure(rcpt_ok), pure(n_ok)), b.e(CT::Bool, Op::Un { fun: UnOp::IsSome, arg: exp }), b.sub(|s| { let ev = s.e(d0(), Op::Unwrap { value: exp }); s.b(BO::Eq, c, ev) }), b.e(CT::Bool, Op::Const { value: Literal::Bool(true) }));
        let (e_ok, v1) = (b.ite(CT::Bool, has_e, eb, pure(tr_c)), b.b(BO::And, pos_q, b_ok));
        let (valid, tb, trap) = (b.b(BO::And, v1, e_ok), b.sub(|s| { let (sq, addq) = (s.s(SO::Subtract, aq, iq), s.s(SO::Add, aq, iq)); s.ite(d0(), is_out, pure(sq), pure(addq)) }), b.trap(d0()));
        b.ite(d0(), valid, tb, trap)
    });
    let val = build(|b| { let (kind, av, c) = (b.r(txt(), "item", "kind"), b.r(d0(), "accumulator", "value"), b.r(d0(), "$", "cost")); let (d1, d2) = (b.eq_t(kind, "delivery"), b.eq_t(kind, "transfer")); let out = b.b(BO::Or, d1, d2); let (sv, adv) = (b.s(SO::Subtract, av, c), b.s(SO::Add, av, c)); b.ite(d0(), out, pure(sv), pure(adv)) });
    let alloc = build(|b| b.r(d0(), "$", "cost"));
    let issues = build(|b| {
        let (list, kind, ev, rf, iq, c, z) = (b.r(is.clone(), "accumulator", "issues"), b.r(txt(), "item", "kind"), b.r(txt(), "item", "eventId"), b.r(txt(), "item", "reference"), b.r(d0(), "item", "quantity"), b.r(d0(), "$", "cost"), b.d("0"));
        let (is_d, is_t, is_r) = (b.eq_t(kind, "delivery"), b.eq_t(kind, "transfer"), b.eq_t(kind, "return"));
        let (is_out, ob) = (b.b(BO::Or, is_d, is_t), b.sub(|s| { let rq = s.ite(d0(), is_t, pure(z), pure(iq)); let rec = s.rec(iss_ty(), &[("id", ev), ("quantity", rq), ("rq", z), ("rv", z), ("value", c)]); s.push1(is.clone(), list, rec) }));
        let rb = b.sub(|s| { let (emp, acc, elem) = (s.e(is.clone(), Op::List { items: Vec::new() }), s.id(), s.id()); let step = s.sub(|st| { let eid = st.f(txt(), elem, "id"); let m = st.b(BO::Eq, eid, rf); let ub = st.sub(|u| { let (eq, evv, erq, erv) = (u.f(d0(), elem, "quantity"), u.f(d0(), elem, "value"), u.f(d0(), elem, "rq"), u.f(d0(), elem, "rv")); let (nrq, nrv) = (u.s(SO::Add, erq, iq), u.s(SO::Add, erv, c)); u.rec(iss_ty(), &[("id", eid), ("quantity", eq), ("rq", nrq), ("rv", nrv), ("value", evv)]) }); let chosen = st.ite(iss_ty(), m, ub, pure(elem)); st.push1(is.clone(), acc, chosen) }); s.e(is.clone(), Op::Fold { list, init: emp, acc, elem, step }) });
        let non_o = b.ite(is.clone(), is_r, rb, pure(list));
        b.ite(is.clone(), is_out, ob, pure(non_o))
    });
    let (root, subs) = fold_rule("oracle.avg", &it, &st, st_ty, FoldArithmetic { scale: 0, rounding: R::HalfAwayFromZero }, vec![("prior", prior), ("dup", dup), ("cost", cost), ("quantity", qty), ("value", val), ("allocation", alloc), ("issues", issues)], false)?;
    Ok(AdmittedDecision::admit(&root, &subs, binding())?)
}
#[rustfmt::skip]
fn run_fold(d: &AdmittedDecision, init: &Json, items: &Json) -> Result<Json, DecisionError> {
    let res = run(d, value(&json!({"items": items, "initial": init})), Value::object([("kind", Value::from("k"))]), EB::new(2_000_000))?;
    let err = |reason: String| DecisionError::OutputSchema { path: "state".into(), reason };
    let st = res.output.commands.first().and_then(|c| c.get("state")).ok_or_else(|| err("missing".into()))?;
    serde_json::from_slice(&st.canonical_json().map_err(|e| err(e.to_string()))?).map_err(|e| err(e.to_string()))
}
#[rustfmt::skip]
fn ref_quot(num: i128, den: i128, mode: R) -> Result<i128, QR> {
    if den == 0 { return Err(QR::ZeroDivisor); }
    let (q, rem) = (num.checked_div(den).ok_or(QR::Overflow)?, num.checked_rem(den).ok_or(QR::Overflow)?);
    if rem == 0 { return Ok(q); }
    let cmp = rem.unsigned_abs().checked_mul(2).map_or(Ordering::Greater, |t| t.cmp(&den.unsigned_abs()));
    let same = (num < 0) == (den < 0);
    let bump = match mode { R::Refuse => return Err(QR::Inexact), R::TowardZero => false, R::Floor => !same, R::HalfAwayFromZero => cmp != Ordering::Less, R::HalfEven => cmp == Ordering::Greater || (cmp == Ordering::Equal && q.checked_rem(2) != Some(0)) };
    if bump { q.checked_add(if same { 1 } else { -1 }).ok_or(QR::Overflow) } else { Ok(q) }
}
#[rustfmt::skip]
fn ref_bin(op: SO, a: i128, b: i128, scale: u8, mode: R) -> Option<i128> {
    let f = 10_i128.checked_pow(u32::from(scale))?;
    let out = match op { SO::Add => a.checked_add(b)?, SO::Subtract => a.checked_sub(b)?, SO::Multiply => ref_quot(a.checked_mul(b)?, f, mode).ok()?, SO::Divide => ref_quot(a.checked_mul(f)?, b, mode).ok()? };
    (out.unsigned_abs() <= u128::try_from(MAX_MANTISSA).ok()?).then_some(out)
}

type Layer = (&'static str, i64, i64);
#[rustfmt::skip]
struct FifoCase { receipts: Vec<Layer>, deliveries: Vec<i64>, layers: Vec<Layer>, allocs: Vec<Layer> }
#[rustfmt::skip]
struct AvgStep { id: String, kind: &'static str, qty: i64, val: i64, reference: &'static str, bal_qty: i64, bal_val: i64, alloc_val: i64 }
#[rustfmt::skip]
fn ref_half_away(lhs: i64, rhs: i64, den: i64) -> Res<i64> { Ok(i64::try_from(ref_quot(i128::from(lhs).checked_mul(i128::from(rhs)).ok_or("mul")?, i128::from(den), R::HalfAwayFromZero).map_err(|err| format!("{err:?}"))?)?) }
#[rustfmt::skip]
fn fifo_oracle_step(layers: &[Layer], demand: i64) -> Res<(Vec<Layer>, Vec<Layer>)> {
    let (mut rem, mut next, mut allocs) = (demand, Vec::new(), Vec::new());
    for &(id, qty, val) in layers {
        let taken = rem.min(qty);
        let cost = if taken == qty { val } else { ref_half_away(taken, val, qty)? };
        rem = rem.checked_sub(taken).ok_or("rem")?;
        if taken < qty { next.push((id, qty.checked_sub(taken).ok_or("q")?, val.checked_sub(cost).ok_or("v")?)); }
        if taken > 0 { allocs.push((id, taken, cost)); }
    }
    (rem == 0).then_some((next, allocs)).ok_or_else(|| "unsatisfied fifo demand".into())
}
#[rustfmt::skip]
fn fifo_oracle_cases() -> Res<Vec<FifoCase>> {
    let mut out = Vec::with_capacity(1008);
    for first_q in 1_i64..=3 { for second_q in 1_i64..=3 { for first_v in 0_i64..=3 { for second_v in 0_i64..=3 {
        let (total, init) = (first_q.checked_add(second_q).ok_or("tot")?, vec![("a", first_q, first_v), ("b", second_q, second_v)]);
        for ship in 1_i64..=total {
            let (after_ship, ship_allocs) = fifo_oracle_step(&init, ship)?;
            out.push(FifoCase { receipts: init.clone(), deliveries: vec![ship], layers: after_ship.clone(), allocs: ship_allocs });
            if ship < total { let fin = total.checked_sub(ship).ok_or("fin")?; let (after_fin, fin_allocs) = fifo_oracle_step(&after_ship, fin)?; out.push(FifoCase { receipts: init.clone(), deliveries: vec![ship, fin], layers: after_fin, allocs: fin_allocs }); }
        }
    } } } }
    Ok(out)
}
#[rustfmt::skip]
fn average_oracle_cases() -> Res<Vec<Vec<AvgStep>>> {
    let mut out = Vec::with_capacity(648);
    for first_q in 1_i64..=8 { for first_v in 0_i64..=8 { for second_v in 0_i64..=8 {
        let mut evs = vec![("a".into(), "receipt", first_q, first_v, ""), ("b".into(), "receipt", 2, second_v, ""), ("d".into(), "delivery", first_q, 0, ""), ("reprice".into(), "receipt", 1, 3, "")];
        for idx in 0..first_q { evs.push((format!("r{idx}"), "return", 1, 0, "d")); }
        evs.push(("final".into(), "delivery", first_q.checked_add(3).ok_or("fq")?, 0, ""));
        let (mut qty, mut val, mut iss, mut steps) = (0_i64, 0_i64, BTreeMap::<String, (i64, i64, i64, i64)>::new(), Vec::with_capacity(evs.len()));
        for (id, kind, eq, ev, reference) in evs {
            let alloc_val = match kind {
                "receipt" => { qty = qty.checked_add(eq).ok_or("rq")?; val = val.checked_add(ev).ok_or("rv")?; ev }
                "delivery" => { let c = if eq == qty { val } else { ref_half_away(eq, val, qty)? }; qty = qty.checked_sub(eq).ok_or("dq")?; val = val.checked_sub(c).ok_or("dv")?; iss.insert(id.clone(), (eq, c, 0, 0)); c }
                "return" => { let &(pq, pv, rq, rv) = iss.get(reference).ok_or("ref")?; let (rem_q, rem_v) = (pq.checked_sub(rq).ok_or("rq")?, pv.checked_sub(rv).ok_or("rv")?); let c = if eq == rem_q { rem_v } else { ref_half_away(eq, pv, pq)? }.min(rem_v); qty = qty.checked_add(eq).ok_or("tq")?; val = val.checked_add(c).ok_or("tv")?; iss.insert(reference.into(), (pq, pv, rq.checked_add(eq).ok_or("nrq")?, rv.checked_add(c).ok_or("nrv")?)); c }
                _ => return Err("kind".into()),
            };
            steps.push(AvgStep { id, kind, qty: eq, val: ev, reference, bal_qty: qty, bal_val: val, alloc_val });
        }
        out.push(steps);
    } } }
    Ok(out)
}

#[test]
#[rustfmt::skip]
fn fifo_and_average_oracles_replay_through_typed_decision_evaluator() -> Res {
    let (fifo, fcases) = (fifo_decision()?, fifo_oracle_cases()?);
    assert_eq!(fcases.len(), 1008);
    let mk_l = |id: &str, q: i64, v: i64| json!({"id": id, "quantity": q, "value": v});
    let mk_ls = |xs: &[Layer]| Json::Array(xs.iter().map(|&(id, q, v)| mk_l(id, q, v)).collect());
    let fi = |d: i64| json!({"demand": d, "value": 0, "layers": [], "allocations": []});
    for case in &fcases {
        let (mut ls, mut last) = (case.receipts.iter().map(|&(id, q, v)| mk_l(id, q, v)).collect::<Vec<_>>(), None);
        for &dq in &case.deliveries {
            let r = run_fold(&fifo, &fi(dq), &Json::Array(ls))?;
            assert_eq!(jg(&r, "demand")?, &json!(0));
            ls = jg(&r, "layers")?.as_array().ok_or("layers")?.clone();
            last = Some(r);
        }
        assert_eq!((Json::Array(ls), jg(&last.ok_or("del")?, "allocations")?.clone()), (mk_ls(&case.layers), mk_ls(&case.allocs)));
    }
    let cp1 = json!([mk_l("a", 2, 20), mk_l("b", 3, 60)]);
    let mut rev = cp1.as_array().ok_or("arr")?.clone(); rev.reverse();
    let r_cp1 = run_fold(&fifo, &fi(4), &cp1)?;
    assert_eq!(r_cp1, run_fold(&fifo, &fi(4), &Json::Array(rev))?);
    assert_eq!((jg(&r_cp1, "value")?, jg(&r_cp1, "layers")?), (&json!(60), &json!([mk_l("b", 1, 20)])));
    crate::check_property([(2, 1, 10), (0, 1, 10), (-1, 1, 10), (1, 0, 10), (1, 1, -1)], |(d, q, v)| { assert!(run_fold(&fifo, &fi(d), &json!([mk_l("a", q, v)])).is_err()); });
    let cap = run_fold(&fifo, &fi(7), &json!([mk_l("c2", 5, 5), mk_l("c1", 5, 5)]))?;
    assert_eq!((jg(&cap, "allocations")?, jg(&cap, "layers")?), (&json!([mk_l("c1", 5, 5), mk_l("c2", 2, 2)]), &json!([mk_l("c2", 3, 3)])));
    assert!(run_fold(&fifo, &fi(7), &json!([mk_l("c1", 5, 5), mk_l("c2", -1, 0)])).is_err());
    let (avg, acases, ainit) = (average_decision()?, average_oracle_cases()?, json!({"quantity": 0, "value": 0, "allocation": 0, "issues": []}));
    assert_eq!(acases.len(), 648);
    let mv = |i: usize, id: &str, k: &str, q: i64, v: i64, rf: &str, ex: Option<i64>| json!({"id": format!("{i:03}"), "eventId": id, "kind": k, "quantity": q, "value": v, "reference": rf, "expected": ex});
    for hist in &acases {
        let mut items = Vec::new();
        for (i, st) in hist.iter().enumerate() {
            items.push(mv(i, &st.id, st.kind, st.qty, st.val, st.reference, None));
            let r = run_fold(&avg, &ainit, &Json::Array(items.clone()))?;
            assert_eq!((jg(&r, "quantity")?, jg(&r, "value")?, jg(&r, "allocation")?), (&json!(st.bal_qty), &json!(st.bal_val), &json!(st.alloc_val)));
        }
    }
    let tr = run_fold(&avg, &ainit, &json!([mv(0, "r", "receipt", 5, 3, "", None), mv(1, "t", "transfer", 3, 0, "", None)]))?;
    assert_eq!((jg(&tr, "quantity")?, jg(&tr, "value")?, jg(&tr, "allocation")?), (&json!(2), &json!(1), &json!(2)));
    assert!(run_fold(&avg, &ainit, &json!([mv(0, "r", "receipt", 5, 3, "", None), mv(1, "t", "transfer", 3, 0, "", None), mv(2, "ret", "return", 1, 0, "t", None)])).is_err());
    let ret = run_fold(&avg, &ainit, &json!([mv(0, "r", "receipt", 5, 3, "", None), mv(1, "d", "delivery", 3, 0, "", None), mv(2, "ret", "return", 1, 0, "d", None)]))?;
    assert_eq!((jg(&ret, "quantity")?, jg(&ret, "value")?, jg(&ret, "allocation")?), (&json!(3), &json!(2), &json!(1)));
    assert!(run_fold(&avg, &ainit, &json!([mv(0, "r", "receipt", 5, 3, "", None), mv(1, "d", "delivery", 1, 0, "", Some(17))])).is_err());
    assert!(run_fold(&avg, &ainit, &json!([mv(0, "r", "receipt", 5, 3, "", None), mv(1, "d", "delivery", 1, 0, "", None), mv(2, "d", "transfer", 1, 0, "", None)])).is_err());
    Ok(())
}

#[test]
#[rustfmt::skip]
fn scaled_arithmetic_rescale_oracle_bypass_fuel_and_tzdb_bundles() -> Res {
    for scale in 0_u8..=4 { for mode in MODES {
        let site = PropertyType::Decimal { additivity: PropertyAdditivity::default(), scale: WholeNumber(u64::from(scale)), rounding: Some(mode), unit: None, currency_source: None, per_unit: None, unit_source: Vec::new() };
        for raw in i8::MIN..=i8::MAX {
            let d = Dec::new(i128::from(raw), 2).ok_or("d")?;
            let num: Number = d.to_string().parse()?;
            let want = if scale >= 2 { Ok(i128::from(raw).saturating_mul(10_i128.pow(u32::from(scale.saturating_sub(2))))) } else { ref_quot(i128::from(raw), 10_i128.pow(u32::from(2_u8.saturating_sub(scale))), mode) };
            assert_eq!(sres(d, scale, mode).ok().map(Dec::mantissa), want.ok());
            assert_eq!(rescale_decimal(&site, &num).ok().and_then(|n| Dec::parse(n.as_str())).and_then(|x| scoeff(scale, x).ok()), want.ok());
        }
    } }
    let (big, one) = (Dec::new(1_000_000_000_000_000, 2).ok_or("big")?, Dec::new(1, 0).ok_or("1")?);
    assert_eq!(sbin(SO::Multiply, big, big, 2, R::Refuse)?, Dec::new(10_000_000_000_000_000_000_000_000_000, 2).ok_or("w")?);
    for s in [19_u8, 28, u8::MAX] { assert_eq!(sbin(SO::Add, one, one, s, R::Refuse), Err(SR::OutsideDeclaredScale)); assert_eq!(sres(one, s, R::Refuse), Err(SR::OutsideDeclaredScale)); }
    assert_eq!(sbin(SO::Divide, one, Dec::new(0, 0).ok_or("0")?, 2, R::HalfEven), Err(SR::Quotient(QR::ZeroDivisor)));
    assert_eq!(sbin(SO::Divide, one, Dec::new(3, 0).ok_or("3")?, 2, R::Refuse), Err(SR::Quotient(QR::Inexact)));
    assert_eq!(sbin(SO::Add, Dec::new(MAX_MANTISSA, 0).ok_or("m")?, one, 0, R::Refuse), Err(SR::DecimalRange));
    for (num, den, mode, want) in [(1005, 10, R::HalfEven, 100), (-1005, 10, R::HalfEven, -100), (1015, 10, R::HalfEven, 102), (-1015, 10, R::HalfEven, -102), (1005, 10, R::HalfAwayFromZero, 101), (-1005, 10, R::HalfAwayFromZero, -101), (5, -2, R::Floor, -3), (-5, -2, R::Floor, 2), (-5, 2, R::Floor, -3), (5, -2, R::TowardZero, -2)] {
        assert_eq!(sbin(SO::Divide, Dec::new(num, 0).ok_or("n")?, Dec::new(den, 0).ok_or("d")?, 0, mode)?.mantissa(), want);
    }
    #[cfg(not(target_arch = "wasm32"))]
    Hegel::new(|tc| {
        let scale = tc.draw(gs::integers::<u8>().min_value(0).max_value(18));
        let (Some(&mode), Some(&op)) = (MODES.get(tc.draw(gs::integers::<usize>().min_value(0).max_value(4))), OPS.get(tc.draw(gs::integers::<usize>().min_value(0).max_value(3)))) else { return };
        let (a, b) = (i128::from(tc.draw(gs::integers::<i32>().min_value(-50_000).max_value(50_000))), i128::from(tc.draw(gs::integers::<i32>().min_value(-50_000).max_value(50_000))));
        let (Some(da), Some(db)) = (Dec::new(a, scale), Dec::new(b, scale)) else { return };
        assert_eq!(sbin(op, da, db, scale, mode).ok().map(Dec::mantissa), ref_bin(op, a, b, scale, mode));
    }).settings(Settings::new().test_cases(256)).run();
    let d2 = dty(2, R::Refuse);
    let nty = rty(&[("inner", rty(&[("x", d2.clone())]))]);
    assert!(to_core_value(&Value::object([("inner", Value::object([("x", Value::Number("1.005".parse()?))]))]), &nty).is_err());
    assert!(scoeff(2, Dec::new(1005, 3).ok_or("x")?).is_err() && scoeff(2, Dec::new(-1005, 3).ok_or("x")?).is_err());
    let (sit, sst, sty, v0, v1) = (pj(r#"{"type":"object","properties":{"id":{"type":"string"},"n":{"type":"number"}},"required":["id","n"],"additionalProperties":false}"#)?, pj(r#"{"type":"object","properties":{"total":{"type":"number"}},"required":["total"],"additionalProperties":false}"#)?, rty(&[("total", d2.clone())]), ValueId::from_raw(0), ValueId::from_raw(1));
    for (op, ty, code) in [
        (Op::Bin { fun: BO::Mul, lhs: v0, rhs: v1 }, d2.clone(), "decision.fold.unprofiled_arithmetic"),
        (Op::Div { num: v0, den: v1, rounding: R::Refuse, scale: 2 }, d2.clone(), "decision.fold.unprofiled_division"),
        (Op::ScaledBinary { fun: SO::Add, lhs: v0, rhs: v1, scale: 3, rounding: R::Refuse }, d2.clone(), "decision.fold.scaled_profile_mismatch"),
        (Op::Const { value: Literal::Decimal(DecimalLiteral("1.005".into())) }, d2.clone(), "decision.fold.excess_precision_literal"),
        (Op::Un { fun: UnOp::Neg, arg: v0 }, dty(3, R::Refuse), "decision.fold.excess_precision_type"),
    ] {
        let sp = build(|b| { let _ = (b.r(d2.clone(), "accumulator", "total"), b.r(d2.clone(), "item", "n")); b.e(ty, op) });
        let (r, s) = fold_rule("oracle.bypass", &sit, &sst, sty.clone(), FoldArithmetic { scale: 2, rounding: R::Refuse }, vec![("total", sp)], false)?;
        assert!(matches!(AdmittedDecision::admit(&r, &s, binding()), Err(AdmissionError::InvalidExpression { code: ref c, .. }) if c == code));
    }
    let (r_ok, s_ok) = fold_rule("oracle.scale2", &sit, &sst, sty, FoldArithmetic { scale: 2, rounding: R::Refuse }, vec![("total", build(|b| { let (a, n) = (b.r(d2.clone(), "accumulator", "total"), b.r(d2.clone(), "item", "n")); b.e(d2.clone(), Op::ScaledBinary { fun: SO::Add, lhs: a, rhs: n, scale: 2, rounding: R::Refuse }) }))], false)?;
    let d_s2 = AdmittedDecision::admit(&r_ok, &s_ok, binding())?;
    assert!(run_fold(&d_s2, &json!({"total": 1}), &json!([{"id": "a", "n": 1.005}])).is_err());
    assert!(run_fold(&d_s2, &json!({"total": 1.005}), &json!([])).is_err());
    let (fifo, sl, ev) = (fifo_decision()?, value(&pj(r#"{"items":[{"id":"a","quantity":1,"value":10},{"id":"b","quantity":1,"value":20}],"initial":{"demand":2,"value":0,"layers":[],"allocations":[]}}"#)?), Value::object([("kind", Value::from("k"))]));
    let full = run(&fifo, sl.clone(), ev.clone(), EB::new(2_000_000))?;
    assert!(matches!(run(&fifo, sl, ev.clone(), EB::new(full.units_used.saturating_sub(1))), Err(DecisionError::BudgetExhausted { .. })));
    let mut tf = TurnFuel::new(10);
    assert!(tf.charge(11).is_err() && tf.remaining() == 0 && tf.charge(1).is_err());
    let (pol_ty, mut tb, mut params) = (CT::Enum { values: BTreeSet::from(["reject".into(), "earlier".into(), "later".into()]) }, F::new(), IdxVec::new());
    let (loc, zn) = (tb.t("2026-12-31T23:30:00"), tb.t("America/Edmonton"));
    params.push(Param { name: "policy".into(), ty: pol_ty.clone() })?;
    let pol = tb.e(pol_ty.clone(), Op::Param { param: ParamId::from_raw(0) });
    let ins = tb.e(CT::Instant, Op::ResolveLocalTimestamp { local: loc, zone: zn, policy: pol });
    let ac = admit_core(CoreProgram { params, tables: IdxVec::new(), body: Block { lets: tb.l, result: ins } }, &CoreEnv { aliases: BTreeMap::new(), budget: 1_000 })?;
    let (vi, b25, b26) = (ValidatedInputs::new(&ac, vec![CV::Text("reject".into())], BTreeMap::new())?, TzdbBundle::v2025b(), TzdbBundle::v2026c());
    assert_eq!(evaluate_core_metered_in(&ac, &vi, EB::new(1_000), b25).result?.value(), &Value::from("2027-01-01T06:30:00Z"));
    assert_eq!(evaluate_core_metered_in(&ac, &vi, EB::new(1_000), b26).result?.value(), &Value::from("2027-01-01T05:30:00Z"));
    let r_in = pj(r#"{"type":"object","properties":{"slice":{"type":"object","properties":{"policy":{"type":"string","enum":["reject","earlier","later"]}},"required":["policy"],"additionalProperties":false},"event":{"type":"object","properties":{"kind":{"type":"string"}},"required":["kind"],"additionalProperties":false}},"required":["slice","event"],"additionalProperties":false}"#)?;
    let r_out = pj(r#"{"type":"object","properties":{"facts":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}},"commands":{"type":"array","items":{"type":"object","properties":{"actionId":{"type":"string"},"starts_at":{"type":"string"}},"required":["actionId","starts_at"],"additionalProperties":false}},"timers":{"type":"array","items":{"type":"object","properties":{"id":{"type":"string"}},"required":["id"],"additionalProperties":false}}},"required":["facts","commands","timers"],"additionalProperties":false}"#)?;
    let tz_cmd = build(|db| { let (dloc, dzn, dpol) = (db.t("2026-12-31T23:30:00"), db.t("America/Edmonton"), db.r(pol_ty, "slice", "policy")); let dins = db.e(CT::Instant, Op::ResolveLocalTimestamp { local: dloc, zone: dzn, policy: dpol }); let daid = db.t("tz"); let dcty = rty(&[("actionId", txt()), ("starts_at", CT::Instant)]); let drec = db.rec(dcty.clone(), &[("actionId", daid), ("starts_at", dins)]); db.e(lty(dcty, 1), Op::List { items: vec![drec] }) });
    let tz_r = mk_rule("oracle.tz", RuleContractV2::Decide, &r_in, &r_out, graph_of(vec![enode("x", vec![("facts", emp_list()), ("commands", tz_cmd), ("timers", emp_list())])]))?;
    for (bundle, wrong, want) in [(b25, b26, "2027-01-01T06:30:00Z"), (b26, b25, "2027-01-01T05:30:00Z")] {
        let (d, count) = (AdmittedDecision::admit_in(&tz_r, &BTreeMap::new(), binding(), bundle)?, AdmittedDecision::compiled_count());
        let d2 = AdmittedDecision::admit_in(&tz_r, &BTreeMap::new(), binding(), bundle)?;
        assert_eq!((d2.tzdb_sha256(), AdmittedDecision::compiled_count()), (d.tzdb_sha256(), count));
        let (vsl, vev) = (d.validate_slice(Value::object([("policy", Value::from("reject"))]))?, d.type_event(ev.clone())?);
        let out = evaluate_in(&d, &vsl, &vev, EB::default(), bundle)?;
        assert_eq!(out.output.commands.first().and_then(|c| c.get("starts_at")), Some(&RuntimeValue::String(want.into())));
        assert!(matches!(evaluate_in(&d, &vsl, &vev, EB::default(), wrong), Err(DecisionError::TzdbMismatch { .. })));
        if bundle.sha256() == b26.sha256() { assert!(matches!(evaluate(&d, &vsl, &vev, EB::default()), Err(DecisionError::TzdbMismatch { .. }))); }
    }
    Ok(())
}
