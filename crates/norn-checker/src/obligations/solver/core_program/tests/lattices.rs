use norn_core::{Totality, Value};
use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;
use norn_ir::{DecimalLiteral, Rounding};

use super::{Builder, CoreProofOutcome, RunOut, TestResult, dec_ty, int_ty, run};

type Witness = fn(&[Value]) -> bool;

fn dec_lit(b: &mut Builder, scale: u8, text: &str) -> TestResult<ValueId> {
    b.lit(
        dec_ty(scale, text, text, None),
        Literal::Decimal(DecimalLiteral(text.to_owned())),
    )
}

fn compare_literal(
    b: &mut Builder,
    op: BinOp,
    lhs: ValueId,
    scale: u8,
    text: &str,
) -> TestResult<ValueId> {
    let rhs = dec_lit(b, scale, text)?;
    b.bin(op, lhs, rhs)
}

fn arith(
    b: &mut Builder,
    ty: CoreType,
    fun: BinOp,
    lhs: ValueId,
    rhs: ValueId,
) -> TestResult<ValueId> {
    b.emit(ty, Op::Bin { fun, lhs, rhs })
}

fn check<const N: usize>(cases: [(&str, RunOut, Option<Witness>); N]) -> TestResult {
    for (name, (totality, outcome), witness) in cases {
        assert_eq!(totality, Totality::Total, "{name}");
        if let Some(valid) = witness {
            let CoreProofOutcome::Refuted { model } = outcome else {
                return Err(format!("expected refutation for {name}: {outcome:?}").into());
            };
            assert!(valid(&model), "unexpected witness for {name}: {model:?}");
        } else {
            let ok = matches!(
                &outcome,
                CoreProofOutcome::Proved { certificates } if !certificates.is_empty()
            );
            assert!(ok, "expected checked proof for {name}: {outcome:?}");
        }
    }
    Ok(())
}

#[test]
fn extra_guard_domains_must_fit_the_native_certificate_rows() {
    use super::super::numeric_domain_fits_certificate as fits;
    let zero = "0.000000000000000000";
    let max = "9.223372036854775807";
    assert!(fits(&dec_ty(18, zero, max, None)));
    assert!(!fits(&dec_ty(18, zero, "9.223372036854775808", None)));
    assert!(!fits(&dec_ty(18, zero, "20.000000000000000000", None)));
    assert!(fits(&dec_ty(18, "-9.223372036854775807", zero, None)));
    assert!(!fits(&dec_ty(18, "-9.223372036854775808", zero, None)));
    assert!(fits(&int_ty(-i64::MAX, i64::MAX)));
    assert!(!fits(&int_ty(i64::MIN, 0)));
}

#[test]
fn proves_and_refutes_mixed_scale_2_and_6_relations() -> TestResult {
    let proved_cmp = run(|b, _| {
        let fine = b.param("fine", dec_ty(6, "0.000000", "10.000000", None))?;
        let coarse = b.param("coarse", dec_ty(2, "0.00", "10.00", None))?;
        let p1 = compare_literal(b, BinOp::Ge, coarse, 2, "1.25")?;
        let p2 = b.bin(BinOp::Ge, fine, coarse)?;
        let premise = b.bin(BinOp::And, p1, p2)?;
        let not_p = b.not(premise)?;
        let concl = compare_literal(b, BinOp::Ge, fine, 6, "1.250000")?;
        b.bin(BinOp::Or, not_p, concl)
    })?;
    let proved_sum = run(|b, _| {
        let fine = b.param("fine", dec_ty(6, "0.000000", "10.000000", None))?;
        let coarse = b.param("coarse", dec_ty(2, "0.00", "10.00", None))?;
        let sum = arith(
            b,
            dec_ty(6, "0.000000", "20.000000", None),
            BinOp::Add,
            coarse,
            fine,
        )?;
        let p1 = compare_literal(b, BinOp::Ge, coarse, 2, "1.25")?;
        let p2 = compare_literal(b, BinOp::Ge, fine, 6, "0.000050")?;
        let premise = b.bin(BinOp::And, p1, p2)?;
        let not_p = b.not(premise)?;
        let concl = compare_literal(b, BinOp::Ge, sum, 6, "1.250050")?;
        b.bin(BinOp::Or, not_p, concl)
    })?;
    let refuted = run(|b, _| {
        let fine = b.param("fine", dec_ty(6, "0.000000", "10.000000", None))?;
        let coarse = b.param("coarse", dec_ty(2, "0.00", "10.00", None))?;
        let gt = b.bin(BinOp::Gt, fine, coarse)?;
        let ge = compare_literal(b, BinOp::Ge, coarse, 2, "1.00")?;
        let lt = compare_literal(b, BinOp::Lt, fine, 6, "1.010000")?;
        let both = b.bin(BinOp::And, gt, ge)?;
        let bad = b.bin(BinOp::And, both, lt)?;
        b.not(bad)
    })?;
    let native_w: Witness = |m| {
        matches!(
            m,
            [Value::Bool(_), Value::Dec(f), Value::Dec(c)]
                if f.scale() == 6
                    && (1_000_001..=1_009_999).contains(&f.mantissa())
                    && c.scale() == 2
                    && c.mantissa() == 100
        )
    };
    check([
        ("proved_cmp", proved_cmp, None),
        ("proved_sum", proved_sum, None),
        ("refuted_native", refuted, Some(native_w)),
    ])
}

#[test]
fn proves_and_refutes_int_and_decimal_mixed_relations() -> TestResult {
    let proved = run(|b, _| {
        let amt = b.param("amt", dec_ty(2, "0.00", "10.00", None))?;
        let whole = b.param("whole", int_ty(0, 10))?;
        let p1 = b.ge(whole, int_ty(3, 3), Literal::Int(3))?;
        let p2 = b.bin(BinOp::Ge, amt, whole)?;
        let premise = b.bin(BinOp::And, p1, p2)?;
        let not_p = b.not(premise)?;
        let concl = compare_literal(b, BinOp::Ge, amt, 2, "3.00")?;
        b.bin(BinOp::Or, not_p, concl)
    })?;
    let refuted = run(|b, _| {
        let amt = b.param("amt", dec_ty(2, "0.00", "10.00", None))?;
        let whole = b.param("whole", int_ty(0, 10))?;
        let gt = b.bin(BinOp::Gt, amt, whole)?;
        let ge = b.ge(whole, int_ty(2, 2), Literal::Int(2))?;
        let lt = compare_literal(b, BinOp::Lt, amt, 2, "3.00")?;
        let both = b.bin(BinOp::And, gt, ge)?;
        let bad = b.bin(BinOp::And, both, lt)?;
        b.not(bad)
    })?;
    let mixed_w: Witness = |m| {
        matches!(
            m,
            [Value::Bool(_), Value::Dec(a), Value::Int(2)]
                if a.scale() == 2 && (201..=299).contains(&a.mantissa())
        )
    };
    check([
        ("proved_int_dec", proved, None),
        ("refuted_int_dec", refuted, Some(mixed_w)),
    ])
}

#[test]
fn proves_and_refutes_exact_constant_multiplication() -> TestResult {
    let proved_dec = run(|b, _| {
        let total = b.param("total", dec_ty(6, "0.000000", "20.000000", None))?;
        let base = b.param("base", dec_ty(2, "0.00", "10.00", None))?;
        let rate = dec_lit(b, 4, "1.0750")?;
        let scaled = arith(
            b,
            dec_ty(6, "0.000000", "10.750000", None),
            BinOp::Mul,
            base,
            rate,
        )?;
        let p1 = compare_literal(b, BinOp::Ge, base, 2, "4.00")?;
        let p2 = b.bin(BinOp::Ge, total, scaled)?;
        let premise = b.bin(BinOp::And, p1, p2)?;
        let not_p = b.not(premise)?;
        let concl = compare_literal(b, BinOp::Ge, total, 6, "4.300000")?;
        b.bin(BinOp::Or, not_p, concl)
    })?;
    let refuted_dec = run(|b, _| {
        let total = b.param("total", dec_ty(6, "0.000000", "20.000000", None))?;
        let base = b.param("base", dec_ty(2, "0.00", "10.00", None))?;
        let rate = dec_lit(b, 4, "1.0750")?;
        let scaled = arith(
            b,
            dec_ty(6, "0.000000", "10.750000", None),
            BinOp::Mul,
            base,
            rate,
        )?;
        let p1 = compare_literal(b, BinOp::Le, base, 2, "4.00")?;
        let p2 = compare_literal(b, BinOp::Ge, total, 6, "4.299999")?;
        let p3 = b.bin(BinOp::Lt, total, scaled)?;
        let both = b.bin(BinOp::And, p1, p2)?;
        let bad = b.bin(BinOp::And, both, p3)?;
        b.not(bad)
    })?;
    let int_mul = |min_qty: i64, min_cost: &str| {
        run(|b, _| {
            let qty = b.param("qty", int_ty(0, 10))?;
            let unit = dec_lit(b, 2, "1.25")?;
            let cost = arith(b, dec_ty(2, "0.00", "12.50", None), BinOp::Mul, unit, qty)?;
            let ge_q = b.ge(qty, int_ty(min_qty, min_qty), Literal::Int(min_qty))?;
            let not_q = b.not(ge_q)?;
            let ge_c = compare_literal(b, BinOp::Ge, cost, 2, min_cost)?;
            b.bin(BinOp::Or, not_q, ge_c)
        })
    };
    let dec_mul_w: Witness = |m| {
        matches!(
            m,
            [Value::Bool(_), Value::Dec(t), Value::Dec(x)]
                if t.scale() == 6
                    && t.mantissa() == 4_299_999
                    && x.scale() == 2
                    && x.mantissa() == 400
        )
    };
    let int_mul_w: Witness = |m| matches!(m, [Value::Bool(_), Value::Int(3)]);
    check([
        ("proved_dec_mul", proved_dec, None),
        ("refuted_dec_mul", refuted_dec, Some(dec_mul_w)),
        ("proved_int_mul", int_mul(4, "5.00")?, None),
        ("refuted_int_mul", int_mul(3, "4.00")?, Some(int_mul_w)),
    ])
}

#[test]
fn multiplication_reduces_the_whole_expression_exactly_or_stops() -> TestResult {
    use super::super::{Affine, linear_product};
    let form = |c, k| Affine {
        constant: c,
        terms: std::collections::BTreeMap::from([(0, k)]),
    };
    let half = Affine::constant(-50);
    let exact = form(8, -12);
    assert_eq!(linear_product(&exact, &half, 100)?, form(-4, 6));
    assert_eq!(linear_product(&half, &exact, 100)?, form(-4, 6));
    assert_eq!(
        linear_product(&exact, &Affine::constant(0), 100)?,
        Affine::constant(0)
    );
    for off_grid in [form(7, -12), form(8, -11)] {
        assert!(linear_product(&off_grid, &half, 100).is_err());
    }
    let limit = form(i128::MAX, 1);
    assert_eq!(linear_product(&limit, &Affine::constant(100), 100)?, limit);
    assert!(linear_product(&limit, &Affine::constant(200), 100).is_err());
    assert!(linear_product(&exact, &exact, 100).is_err());
    Ok(())
}

#[test]
fn implicit_widening_uses_the_parameter_scale_and_keeps_native_steps() -> TestResult {
    use norn_ir::v2::core::Param;
    let build = |b: &mut Builder, bound: &str| -> TestResult<ValueId> {
        let t = dec_ty(6, "0.000000", "2.000000", None);
        let full = b.param("full", t.clone())?;
        let param = b.params.push(Param {
            name: "cents".to_owned(),
            ty: dec_ty(2, "0.00", "2.00", None),
        })?;
        let cents = b.emit(t, Op::Param { param })?;
        let gt = compare_literal(b, BinOp::Gt, cents, 6, "1.000000")?;
        let le = b.bin(BinOp::Le, cents, full)?;
        let premise = b.bin(BinOp::And, gt, le)?;
        let skip = b.not(premise)?;
        let conclusion = compare_literal(b, BinOp::Ge, full, 6, bound)?;
        b.bin(BinOp::Or, skip, conclusion)
    };
    let valid = run(|b, _| build(b, "1.010000"))?;
    let invalid = run(|b, _| build(b, "1.010001"))?;
    let witness: Witness = |m| {
        matches!(m, [Value::Bool(_), Value::Dec(fine), Value::Dec(cents)]
            if fine.scale() == 6 && fine.mantissa() == 1_010_000
             && cents.scale() == 2 && cents.mantissa() == 101)
    };
    check([
        ("cent boundary", valid, None),
        ("one millionth over", invalid, Some(witness)),
    ])
}

#[test]
fn rejects_variable_multiplication_and_rounding_refusals() -> TestResult {
    let var_mul_int = run(|b, _| {
        let x = b.param("x", int_ty(0, 10))?;
        let y = b.param("y", int_ty(0, 10))?;
        let prod = arith(b, int_ty(0, 100), BinOp::Mul, x, y)?;
        b.ge(prod, int_ty(0, 0), Literal::Int(0))
    })?;
    let var_mul_dec = run(|b, _| {
        let cap = b.param("cap", dec_ty(4, "0.0000", "100.0000", None))?;
        let x = b.param("x", dec_ty(2, "0.00", "10.00", None))?;
        let y = b.param("y", dec_ty(2, "0.00", "10.00", None))?;
        let prod = arith(b, dec_ty(4, "0.0000", "100.0000", None), BinOp::Mul, x, y)?;
        let p_ok = compare_literal(b, BinOp::Ge, prod, 4, "0.0000")?;
        let c_ok = compare_literal(b, BinOp::Ge, cap, 4, "0.0000")?;
        b.bin(BinOp::And, p_ok, c_ok)
    })?;
    let mul_exceeds_scale = run(|b, _| {
        let base = b.param("base", dec_ty(2, "0.00", "10.00", None))?;
        let rate = dec_lit(b, 2, "1.25")?;
        let prod = arith(
            b,
            dec_ty(4, "0.0000", "12.5000", None),
            BinOp::Mul,
            base,
            rate,
        )?;
        compare_literal(b, BinOp::Ge, prod, 4, "0.0000")
    })?;
    let mul_drop = |rounding: Option<Rounding>| {
        run(|b, _| {
            let cap = b.param("cap", dec_ty(6, "0.000000", "20.000000", None))?;
            let base = b.param("base", dec_ty(2, "0.00", "10.00", None))?;
            let rate = dec_lit(b, 4, "1.0750")?;
            let out = arith(
                b,
                dec_ty(2, "0.00", "11.00", rounding),
                BinOp::Mul,
                base,
                rate,
            )?;
            let o_ok = compare_literal(b, BinOp::Ge, out, 2, "0.00")?;
            let c_ok = compare_literal(b, BinOp::Ge, cap, 6, "0.000000")?;
            b.bin(BinOp::And, o_ok, c_ok)
        })
    };
    for (name, total, (totality, outcome)) in [
        ("var_mul_int", true, var_mul_int),
        ("var_mul_dec", true, var_mul_dec),
        ("mul_exceeds_scale", true, mul_exceeds_scale),
        (
            "rounded_const_mul",
            true,
            mul_drop(Some(Rounding::HalfEven))?,
        ),
        ("unrounded_scale_drop_mul", false, mul_drop(None)?),
    ] {
        assert_eq!(totality == Totality::Total, total, "{name}");
        assert!(matches!(outcome, CoreProofOutcome::Unknown(_)), "{name}");
    }
    Ok(())
}
