mod metered;

use std::collections::BTreeMap;

use norn_core::{
    AdmittedCore, CheckError, CoreEnv, EvalExit, Totality, ValidatedInputs, Value, admit_core, eval,
};
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, Param, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::CoreType;

use super::{
    CertBudget, CoreProofOutcome, GoalContext, TestResult, dec_ty, int_ty, prove_core_program,
};

const TXT: CoreType = CoreType::Text { max_bytes: 32 };
type Witness = fn(&[Value]) -> bool;

fn ety(values: &[&str]) -> CoreType {
    CoreType::Enum {
        values: values.iter().copied().map(str::to_owned).collect(),
    }
}
fn d2(lo: &str, hi: &str) -> CoreType {
    dec_ty(2, lo, hi, None)
}
fn dlit(text: &str) -> Literal {
    Literal::Decimal(DecimalLiteral(text.to_owned()))
}

struct Scope<'a>(&'a mut IdxVec<ParamId, Param>, &'a mut u32, Vec<Let>);

impl Scope<'_> {
    fn emit(&mut self, ty: CoreType, op: Op) -> TestResult<ValueId> {
        let id = ValueId::from_raw(*self.1);
        *self.1 = self.1.checked_add(1).ok_or("id overflow")?;
        self.2.push(Let { id, ty, op });
        Ok(id)
    }
    fn param(&mut self, name: &str, ty: CoreType) -> TestResult<ValueId> {
        let (name, pty) = (name.to_owned(), ty.clone());
        let param = self.0.push(Param { name, ty: pty })?;
        self.emit(ty, Op::Param { param })
    }
    fn lit(&mut self, ty: CoreType, value: Literal) -> TestResult<ValueId> {
        self.emit(ty, Op::Const { value })
    }
    fn un(&mut self, ty: CoreType, fun: UnOp, arg: ValueId) -> TestResult<ValueId> {
        self.emit(ty, Op::Un { fun, arg })
    }
    fn op(&mut self, ty: CoreType, fun: BinOp, lhs: ValueId, rhs: ValueId) -> TestResult<ValueId> {
        self.emit(ty, Op::Bin { fun, lhs, rhs })
    }
    fn cmp(&mut self, fun: BinOp, lhs: ValueId, rhs: ValueId) -> TestResult<ValueId> {
        self.op(CoreType::Bool, fun, lhs, rhs)
    }
    fn blk(
        &mut self,
        build: impl FnOnce(&mut Scope<'_>) -> TestResult<ValueId>,
    ) -> TestResult<Block> {
        let mut child = Scope(self.0, self.1, Vec::new());
        let result = build(&mut child)?;
        let lets = child.2;
        Ok(Block { lets, result })
    }
    fn ite(
        &mut self,
        ty: CoreType,
        cond: ValueId,
        then_fn: impl FnOnce(&mut Scope<'_>) -> TestResult<ValueId>,
        else_fn: impl FnOnce(&mut Scope<'_>) -> TestResult<ValueId>,
    ) -> TestResult<ValueId> {
        let (then, otherwise) = (self.blk(then_fn)?, self.blk(else_fn)?);
        self.emit(
            ty,
            Op::If {
                cond,
                then,
                otherwise,
            },
        )
    }
}

fn admit_prog(
    build: impl FnOnce(&mut Scope<'_>) -> TestResult<ValueId>,
) -> TestResult<Result<AdmittedCore, CheckError>> {
    let (mut params, mut next) = (IdxVec::new(), 0_u32);
    let (lets, result) = {
        let mut root = Scope(&mut params, &mut next, Vec::new());
        let res = build(&mut root)?;
        (root.2, res)
    };
    let (tables, body) = (IdxVec::new(), Block { lets, result });
    let prog = CoreProgram {
        params,
        tables,
        body,
    };
    let env = CoreEnv {
        budget: norn_core::fuel::V2_RULE_FUEL,
        ..CoreEnv::default()
    };
    Ok(admit_core(prog, &env))
}

fn prove(core: &AdmittedCore, arithmetic_scale: u32) -> CoreProofOutcome {
    let ctx = GoalContext {
        definition_digest: [1_u8; 32],
        frame_assumptions_digest: [2_u8; 32],
        semantics_version: 1,
        arithmetic_scale,
    };
    prove_core_program(core, &ctx, &CertBudget::default())
}

fn check(
    scale: u32,
    name: &str,
    witness: Option<Witness>,
    build: impl FnOnce(&mut Scope<'_>) -> TestResult<ValueId>,
) -> TestResult {
    let core = admit_prog(build)??;
    assert_eq!(core.totality(), Totality::Total, "{name}");
    let out = prove(&core, scale);
    if let Some(valid) = witness {
        let CoreProofOutcome::Refuted { model } = out else {
            return Err(format!("expected refutation for {name}: {out:?}").into());
        };
        assert!(valid(&model), "unexpected witness for {name}: {model:?}");
        let inputs = ValidatedInputs::new(&core, model, BTreeMap::new())?;
        assert_eq!(
            eval(&core, &inputs)?.exit,
            EvalExit::Value(Value::Bool(false)),
            "{name}"
        );
    } else {
        let ok =
            matches!(&out, CoreProofOutcome::Proved { certificates } if !certificates.is_empty());
        assert!(ok, "expected proof for {name}: {out:?}");
    }
    Ok(())
}

#[test]
fn proves_and_refutes_nested_signed_amount_conditional() -> TestResult {
    let run = |flip: bool, sc: &mut Scope<'_>| -> TestResult<ValueId> {
        let side = sc.param("side", ety(&["credit", "debit"]))?;
        let big = sc.param("big", CoreType::Bool)?;
        let base = sc.param("base", d2("1.00", "50.00"))?;
        let bonus = sc.param("bonus", d2("1.00", "25.00"))?;
        let credit = sc.lit(ety(&["credit"]), Literal::Enum("credit".to_owned()))?;
        let is_cr = sc.cmp(BinOp::Eq, side, credit)?;
        let tot = sc.op(d2("2.00", "75.00"), BinOp::Add, base, bonus)?;
        let rng = d2("-75.00", "75.00");
        let pos = |th: &mut Scope<'_>| th.ite(d2("1.00", "75.00"), big, |_| Ok(tot), |_| Ok(base));
        let lo = |el: &mut Scope<'_>| el.un(rng.clone(), UnOp::Neg, base);
        let hi = |th: &mut Scope<'_>| {
            if flip {
                Ok(tot)
            } else {
                th.un(rng.clone(), UnOp::Neg, tot)
            }
        };
        let signed = sc.ite(rng.clone(), is_cr, pos, |el| {
            el.ite(rng.clone(), big, hi, lo)
        })?;
        let zero = sc.lit(d2("0.00", "0.00"), dlit("0.00"))?;
        let not_cr = sc.un(CoreType::Bool, UnOp::Not, is_cr)?;
        let (ge_base, lt_zero) = (
            sc.cmp(BinOp::Ge, signed, base)?,
            sc.cmp(BinOp::Lt, signed, zero)?,
        );
        let (cr_ok, db_ok) = (
            sc.cmp(BinOp::Or, not_cr, ge_base)?,
            sc.cmp(BinOp::Or, is_cr, lt_zero)?,
        );
        sc.cmp(BinOp::And, cr_ok, db_ok)
    };
    let bad: Witness = |md| matches!(md, [Value::Text(side), Value::Bool(true), Value::Dec(base), Value::Dec(bon)] if side == "debit" && base.scale() == 2 && bon.scale() == 2);
    check(2, "nested_proved", None, |sc| run(false, sc))?;
    check(2, "nested_refuted", Some(bad), |sc| run(true, sc))
}

#[test]
fn proves_and_refutes_arm_only_text_and_enum_constants() -> TestResult {
    let run = |wrong: bool, sc: &mut Scope<'_>| -> TestResult<ValueId> {
        let (flag, tag) = (sc.param("flag", CoreType::Bool)?, sc.param("tag", TXT)?);
        let status = sc.param("status", ety(&["open", "closed"]))?;
        let alt = if wrong { "other" } else { "std" };
        let t_vip = |th: &mut Scope<'_>| th.lit(TXT, Literal::Text("vip".to_owned()));
        let e_alt = |el: &mut Scope<'_>| el.lit(TXT, Literal::Text(alt.to_owned()));
        let picked = sc.ite(TXT, flag, t_vip, e_alt)?;
        let arm = |br: &mut Scope<'_>, txt: &str, enm: &str| {
            let tl = br.lit(TXT, Literal::Text(txt.to_owned()))?;
            let el = br.lit(ety(&[enm]), Literal::Enum(enm.to_owned()))?;
            let (ne_tag, eq_pick) = (br.cmp(BinOp::Ne, tag, tl)?, br.cmp(BinOp::Eq, picked, tag)?);
            let (tag_ok, st_ok) = (
                br.cmp(BinOp::Or, ne_tag, eq_pick)?,
                br.cmp(BinOp::Ne, status, el)?,
            );
            br.cmp(BinOp::And, tag_ok, st_ok)
        };
        let vip_arm = |th: &mut Scope<'_>| arm(th, "vip", "archived");
        let std_arm = |el: &mut Scope<'_>| arm(el, "std", "voided");
        sc.ite(CoreType::Bool, flag, vip_arm, std_arm)
    };
    let bad: Witness = |md| matches!(md, [Value::Bool(false), Value::Text(tag), Value::Text(st)] if tag == "std" && matches!(st.as_str(), "open" | "closed"));
    check(0, "arm_proved", None, |sc| run(false, sc))?;
    check(0, "arm_refuted", Some(bad), |sc| run(true, sc))
}

#[test]
fn rejects_unsupported_and_unsafe_conditional_arms() -> TestResult {
    let int_arm = |hi: i64, fun: BinOp| -> TestResult<AdmittedCore> {
        Ok(admit_prog(|sc| {
            let (flag, num) = (
                sc.param("flag", CoreType::Bool)?,
                sc.param("num", int_ty(0, hi))?,
            );
            let op = |th: &mut Scope<'_>| th.op(int_ty(0, 100), fun, num, num);
            let val = sc.ite(int_ty(0, 100), flag, op, |_| Ok(num))?;
            let zero = sc.lit(int_ty(0, 0), Literal::Int(0))?;
            sc.cmp(BinOp::Ge, val, zero)
        })??)
    };
    let scale = admit_prog(|sc| {
        let (flag, amt) = (
            sc.param("flag", CoreType::Bool)?,
            sc.param("amt", d2("0.00", "10.00"))?,
        );
        let d3 = |el: &mut Scope<'_>| {
            let fine = el.lit(dec_ty(3, "1.000", "1.000", None), dlit("1.000"))?;
            el.cmp(BinOp::Eq, fine, fine)
        };
        sc.ite(CoreType::Bool, flag, |th| th.cmp(BinOp::Eq, amt, amt), d3)
    })??;
    let (mul, trap) = (int_arm(10, BinOp::Mul)?, int_arm(100, BinOp::Add)?);
    for (name, core, sc, total) in [
        ("mul", &mul, 0, true),
        ("scale", &scale, 2, true),
        ("trap", &trap, 0, false),
    ] {
        assert_eq!(core.totality() == Totality::Total, total, "{name}");
        assert!(
            matches!(prove(core, sc), CoreProofOutcome::Unknown(_)),
            "{name}"
        );
    }
    let bad_ty = admit_prog(|sc| {
        let flag = sc.param("flag", CoreType::Bool)?;
        let alt = |el: &mut Scope<'_>| el.lit(int_ty(1, 1), Literal::Int(1));
        sc.ite(int_ty(0, 10), flag, |_| Ok(flag), alt)
    })?;
    assert!(bad_ty.is_err());
    Ok(())
}

#[test]
fn proves_and_refutes_branch_narrowed_total_arithmetic() -> TestResult {
    let run = |min: i64, sc: &mut Scope<'_>| -> TestResult<ValueId> {
        let x = sc.param("x", int_ty(0, 10))?;
        let five = sc.lit(int_ty(5, 5), Literal::Int(5))?;
        let le_five = sc.cmp(BinOp::Le, x, five)?;
        let val = sc.ite(
            int_ty(0, 10),
            le_five,
            |th| th.op(int_ty(0, 10), BinOp::Add, x, five),
            |el| el.lit(int_ty(0, 0), Literal::Int(0)),
        )?;
        let (lo, hi) = (
            sc.lit(int_ty(min, min), Literal::Int(min))?,
            sc.lit(int_ty(10, 10), Literal::Int(10))?,
        );
        let (ge_lo, le_hi) = (sc.cmp(BinOp::Ge, val, lo)?, sc.cmp(BinOp::Le, val, hi)?);
        sc.cmp(BinOp::And, ge_lo, le_hi)
    };
    let bad: Witness = |md| matches!(md, [Value::Int(x)] if (6..=10).contains(x));
    check(0, "narrow_proved", None, |sc| run(0, sc))?;
    check(0, "narrow_refuted", Some(bad), |sc| run(1, sc))
}
