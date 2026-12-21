mod conditional;
mod lattices;
mod symbols;

use norn_core::{CoreEnv, Totality, Value, admit_core};
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, Param, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, Rounding, UnitRef, UnitSystem};

use super::{CertBudget, CoreProofOutcome, GoalContext, prove_core_program};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type RunOut = (Totality, CoreProofOutcome);

const fn int_ty(lo: i64, hi: i64) -> CoreType {
    CoreType::Int(IntRange { lo, hi })
}

fn dec(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> DecimalTy {
    let (lo, hi) = (DecimalLiteral(lo.to_owned()), DecimalLiteral(hi.to_owned()));
    DecimalTy {
        scale,
        lo,
        hi,
        rounding,
    }
}

fn dec_ty(scale: u8, lo: &str, hi: &str, rounding: Option<Rounding>) -> CoreType {
    CoreType::Decimal(Box::new(dec(scale, lo, hi, rounding)))
}

fn qty_ty(lo: &str, hi: &str) -> CoreType {
    let (amount, system, code) = (dec(2, lo, hi, None), UnitSystem::Ucum, "kg".to_owned());
    let unit = UnitRef { system, code };
    CoreType::Quantity(Box::new(QuantityTy { amount, unit }))
}

#[derive(Default)]
struct Builder {
    params: IdxVec<ParamId, Param>,
    lets: Vec<Let>,
}

impl Builder {
    fn emit(&mut self, ty: CoreType, op: Op) -> TestResult<ValueId> {
        let id = ValueId::from_raw(u32::try_from(self.lets.len())?);
        self.lets.push(Let { id, ty, op });
        Ok(id)
    }

    fn param(&mut self, name: &str, ty: CoreType) -> TestResult<ValueId> {
        let (name, pty) = (name.to_owned(), ty.clone());
        let param = self.params.push(Param { name, ty: pty })?;
        self.emit(ty, Op::Param { param })
    }

    fn lit(&mut self, ty: CoreType, value: Literal) -> TestResult<ValueId> {
        self.emit(ty, Op::Const { value })
    }

    fn not(&mut self, arg: ValueId) -> TestResult<ValueId> {
        let fun = UnOp::Not;
        self.emit(CoreType::Bool, Op::Un { fun, arg })
    }

    fn bin(&mut self, fun: BinOp, lhs: ValueId, rhs: ValueId) -> TestResult<ValueId> {
        self.emit(CoreType::Bool, Op::Bin { fun, lhs, rhs })
    }

    fn ge(&mut self, lhs: ValueId, ty: CoreType, value: Literal) -> TestResult<ValueId> {
        let rhs = self.lit(ty, value)?;
        self.bin(BinOp::Ge, lhs, rhs)
    }
}

fn run_with_budget(
    budget: &CertBudget,
    build: impl FnOnce(&mut Builder, ValueId) -> TestResult<ValueId>,
) -> TestResult<RunOut> {
    let mut b = Builder::default();
    let flag = b.param("flag", CoreType::Bool)?;
    let result = build(&mut b, flag)?;
    let (params, tables, lets) = (b.params, IdxVec::new(), b.lets);
    let body = Block { lets, result };
    let program = CoreProgram {
        params,
        tables,
        body,
    };
    let env = CoreEnv {
        budget: norn_core::fuel::V2_RULE_FUEL,
        ..CoreEnv::default()
    };
    let core = admit_core(program, &env)?;
    let context = GoalContext {
        definition_digest: [1_u8; 32],
        frame_assumptions_digest: [2_u8; 32],
        semantics_version: 1,
        arithmetic_scale: core
            .program()
            .params
            .iter()
            .map(|p| &p.ty)
            .chain(core.program().body.lets.iter().map(|b| &b.ty))
            .find_map(|ty| ty.decimal_parts().map(|(d, _)| u32::from(d.scale)))
            .unwrap_or(0),
    };
    let outcome = prove_core_program(&core, &context, budget);
    Ok((core.totality(), outcome))
}

fn run(build: impl FnOnce(&mut Builder, ValueId) -> TestResult<ValueId>) -> TestResult<RunOut> {
    run_with_budget(&CertBudget::default(), build)
}

fn dec_guard(threshold: &str) -> TestResult<RunOut> {
    run(|b, flag| {
        let not_flag = b.not(flag)?;
        let amount = b.param("amount", dec_ty(2, "0.00", "10.00", None))?;
        let lit = Literal::Decimal(DecimalLiteral(threshold.to_owned()));
        let ge = b.ge(amount, dec_ty(2, threshold, threshold, None), lit)?;
        b.bin(BinOp::Or, not_flag, ge)
    })
}

fn taut(extra: Vec<(&str, CoreType)>, trust: Option<bool>) -> TestResult<RunOut> {
    run(|b, mut flag| {
        for (name, ty) in extra {
            b.param(name, ty)?;
        }
        if let Some(endorse) = trust {
            let value = flag;
            let op = if endorse {
                let rule = "approval/checked".to_owned();
                Op::Endorse { value, rule }
            } else {
                let rule = "release".to_owned();
                Op::Declassify { value, rule }
            };
            flag = b.emit(CoreType::Bool, op)?;
        }
        let not_flag = b.not(flag)?;
        b.bin(BinOp::Or, flag, not_flag)
    })
}

#[test]
fn proves_and_refutes_linear_bool_programs() -> TestResult {
    let bool_int = run(|b, flag| {
        let not_flag = b.not(flag)?;
        let x = b.param("x", int_ty(0, 10))?;
        let ge = b.ge(x, int_ty(0, 0), Literal::Int(0))?;
        let lhs = b.bin(BinOp::And, flag, ge)?;
        let rhs = b.bin(BinOp::And, not_flag, ge)?;
        b.bin(BinOp::Or, lhs, rhs)
    })?;
    let bool_qty = run(|b, flag| {
        let eq = b.bin(BinOp::Eq, flag, flag)?;
        let mass = b.param("mass", qty_ty("0.00", "10.00"))?;
        let lit = Literal::Decimal(DecimalLiteral("0.00".to_owned()));
        let ge = b.ge(mass, qty_ty("0.00", "0.00"), lit)?;
        b.bin(BinOp::And, eq, ge)
    })?;
    let bool_const = run(|b, flag| {
        let falsity = b.lit(CoreType::Bool, Literal::Bool(false))?;
        let truth = b.lit(CoreType::Bool, Literal::Bool(true))?;
        let not_false = b.not(falsity)?;
        let lhs = b.bin(BinOp::Or, flag, not_false)?;
        b.bin(BinOp::And, lhs, truth)
    })?;
    let bool_text = taut(vec![("note", CoreType::Text { max_bytes: 16 })], None)?;
    let bool_eq = run(|b, lhs| {
        let rhs = b.param("b", CoreType::Bool)?;
        b.bin(BinOp::Eq, lhs, rhs)
    })?;
    let dec_w: fn(&[Value]) -> bool =
        |m| matches!(m, [Value::Bool(true), Value::Dec(d)] if d.scale() == 2 && d.mantissa() < 500);
    let bool_w: fn(&[Value]) -> bool = |m| matches!(m, [Value::Bool(l), Value::Bool(r)] if l != r);
    for (name, (totality, outcome), witness) in [
        ("bool_int", bool_int, None),
        ("bool_dec", dec_guard("0.00")?, None),
        ("bool_qty", bool_qty, None),
        ("bool_const", bool_const, None),
        ("bool_text", bool_text, None),
        ("dec_refuted", dec_guard("5.00")?, Some(dec_w)),
        ("bool_refuted", bool_eq, Some(bool_w)),
    ] {
        assert_eq!(totality, Totality::Total, "{name}");
        if let Some(check) = witness {
            let CoreProofOutcome::Refuted { model } = outcome else {
                return Err(format!("expected refutation for {name}: {outcome:?}").into());
            };
            assert!(check(&model), "unexpected witness for {name}: {model:?}");
        } else {
            let ok = matches!(outcome, CoreProofOutcome::Proved { certificates } if !certificates.is_empty());
            assert!(ok, "expected checked proof for {name}");
        }
    }
    Ok(())
}

#[test]
fn rejects_out_of_fragment_programs() -> TestResult {
    let trapping = run(|b, flag| {
        let x = b.param("x", int_ty(0, 100))?;
        let (fun, lhs, rhs) = (BinOp::Add, x, x);
        let sum = b.emit(int_ty(0, 100), Op::Bin { fun, lhs, rhs })?;
        let ge = b.ge(sum, int_ty(0, 0), Literal::Int(0))?;
        b.bin(BinOp::Or, flag, ge)
    })?;
    let rounded = run(|b, _| {
        let ty = dec_ty(2, "0.00", "10.00", None);
        let param = b.params.push(Param {
            name: "amount".to_owned(),
            ty: ty.clone(),
        })?;
        let amount = b.emit(ty, Op::Param { param })?;
        let floor = b.emit(
            dec_ty(0, "0", "10", Some(Rounding::Floor)),
            Op::Param { param },
        )?;
        b.bin(BinOp::Eq, amount, floor)
    })?;
    let nested = run(|b, _| {
        let mut floor = |name: &str, lo: &str, hi: &str| {
            let param = b.params.push(Param {
                name: name.to_owned(),
                ty: dec_ty(2, lo, hi, None),
            })?;
            let inner = Box::new(dec_ty(0, "0", "10", Some(Rounding::Floor)));
            b.emit(CoreType::Option { inner }, Op::Param { param })
        };
        let left = floor("left", "1.10", "1.90")?;
        let right = floor("right", "1.00", "1.00")?;
        b.bin(BinOp::Ne, left, right)
    })?;
    let d2 = dec_ty(2, "0.00", "10.00", None);
    let d3 = dec_ty(3, "0.000", "10.000", None);
    let d2r = dec_ty(2, "0.00", "10.00", Some(Rounding::HalfEven));
    for (name, total, (totality, outcome)) in [
        ("mixed_scale", true, taut(vec![("a", d2), ("b", d3)], None)?),
        ("rounding", true, taut(vec![("a", d2r)], None)?),
        (
            "non_numeric",
            true,
            taut(vec![("instant", CoreType::Instant)], None)?,
        ),
        ("declassify", true, taut(Vec::new(), Some(false))?),
        ("endorse", true, taut(Vec::new(), Some(true))?),
        ("rounded_param", true, rounded),
        ("optional_rounding", true, nested),
        ("trapping", false, trapping),
    ] {
        assert_eq!(totality == Totality::Total, total, "{name}");
        assert!(matches!(outcome, CoreProofOutcome::Unknown(_)), "{name}");
    }
    Ok(())
}
