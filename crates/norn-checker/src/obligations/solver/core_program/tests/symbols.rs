use norn_core::{Date, Totality, Value};
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{Builder, CoreProofOutcome, RunOut, TestResult, dec_ty, int_ty, run};

const TXT: CoreType = CoreType::Text { max_bytes: 64 };
type Witness = fn(&[Value]) -> bool;

fn enum_ty(v: &[&str]) -> CoreType {
    let values = v.iter().copied().map(str::to_owned).collect();
    CoreType::Enum { values }
}

fn enum_lit(b: &mut Builder, s: &str) -> TestResult<ValueId> {
    b.lit(enum_ty(&[s]), Literal::Enum(s.to_owned()))
}

fn date_lit(b: &mut Builder, s: &str) -> TestResult<ValueId> {
    b.lit(CoreType::Date, Literal::Date(s.to_owned()))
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
            let ok = matches!(&outcome, CoreProofOutcome::Proved { certificates } if !certificates.is_empty());
            assert!(ok, "expected checked proof for {name}: {outcome:?}");
        }
    }
    Ok(())
}

#[test]
fn proves_and_refutes_enum_row_states() -> TestResult {
    let two = run(|b, _| {
        let s = b.param("status", enum_ty(&["active", "closed"]))?;
        let (a, c) = (enum_lit(b, "active")?, enum_lit(b, "closed")?);
        let (is_a, ne_c) = (b.bin(BinOp::Eq, s, a)?, b.bin(BinOp::Ne, s, c)?);
        b.bin(BinOp::Eq, is_a, ne_c)
    })?;
    let three = run(|b, _| {
        let s = b.param("status", enum_ty(&["active", "paused", "closed"]))?;
        let (a, c) = (enum_lit(b, "active")?, enum_lit(b, "closed")?);
        let (is_a, is_c) = (b.bin(BinOp::Eq, s, a)?, b.bin(BinOp::Eq, s, c)?);
        b.bin(BinOp::Or, is_a, is_c)
    })?;
    let paused: Witness = |m| matches!(m, [Value::Bool(_), Value::Text(s)] if s == "paused");
    check([("two", two, None), ("three", three, Some(paused))])
}

#[test]
fn unifies_label_ordinals_across_text_and_enum() -> TestResult {
    let unified = run(|b, _| {
        let s = b.param("status", enum_ty(&["active", "closed"]))?;
        let l = b.param("label", TXT)?;
        let ae = enum_lit(b, "active")?;
        let at = b.lit(TXT, Literal::Text("active".to_owned()))?;
        let ct = b.lit(TXT, Literal::Text("closed".to_owned()))?;
        let (p1, p2) = (b.bin(BinOp::Eq, s, l)?, b.bin(BinOp::Eq, l, at)?);
        let (q1, q2) = (b.bin(BinOp::Eq, s, ae)?, b.bin(BinOp::Ne, s, ct)?);
        let (p, q) = (b.bin(BinOp::And, p1, p2)?, b.bin(BinOp::And, q1, q2)?);
        let np = b.not(p)?;
        b.bin(BinOp::Or, np, q)
    })?;
    let open = run(|b, _| {
        let l = b.param("label", TXT)?;
        let a = b.lit(TXT, Literal::Text("active".to_owned()))?;
        let c = b.lit(TXT, Literal::Text("closed".to_owned()))?;
        let (is_a, is_c) = (b.bin(BinOp::Eq, l, a)?, b.bin(BinOp::Eq, l, c)?);
        b.bin(BinOp::Or, is_a, is_c)
    })?;
    let other: Witness = |m| matches!(m, [Value::Bool(_), Value::Text(s)] if s != "active" && s != "closed" && s.len() <= 64);
    check([("unified", unified, None), ("open", open, Some(other))])
}

#[test]
fn proves_and_refutes_calendar_dates_including_leap_day() -> TestResult {
    let outside = |lo: &str, hi: &str| {
        run(|b, _| {
            let d = b.param("d", CoreType::Date)?;
            let (lo_d, hi_d) = (date_lit(b, lo)?, date_lit(b, hi)?);
            let (le, ge) = (b.bin(BinOp::Le, d, lo_d)?, b.bin(BinOp::Ge, d, hi_d)?);
            b.bin(BinOp::Or, le, ge)
        })
    };
    let leap = run(|b, _| {
        let d = b.param("d", CoreType::Date)?;
        let (f28, f29) = (date_lit(b, "2024-02-28")?, date_lit(b, "2024-02-29")?);
        let m01 = date_lit(b, "2024-03-01")?;
        let (gt, lt) = (b.bin(BinOp::Gt, d, f28)?, b.bin(BinOp::Lt, d, m01)?);
        let between = b.bin(BinOp::And, gt, lt)?;
        let (nb, eq) = (b.not(between)?, b.bin(BinOp::Eq, d, f29)?);
        b.bin(BinOp::Or, nb, eq)
    })?;
    let lw: Witness = |m| matches!(m, [_, Value::Date(d)] if Date::new(2024, 2, 29) == Some(*d));
    let nl = outside("2023-02-28", "2023-03-01")?;
    let ld = outside("2024-02-28", "2024-03-01")?;
    check([("nl", nl, None), ("leap", leap, None), ("ld", ld, Some(lw))])
}

#[test]
fn proves_and_refutes_mixed_status_and_decimal() -> TestResult {
    let guard = |limit: &str| {
        run(|b, _| {
            let s = b.param("status", enum_ty(&["draft", "posted"]))?;
            let amt = b.param("amount", dec_ty(2, "0.00", "100.00", None))?;
            let (draft, posted) = (enum_lit(b, "draft")?, enum_lit(b, "posted")?);
            let (is_d, is_p) = (b.bin(BinOp::Eq, s, draft)?, b.bin(BinOp::Eq, s, posted)?);
            let lit = Literal::Decimal(DecimalLiteral(limit.to_owned()));
            let ge = b.ge(amt, dec_ty(2, limit, limit, None), lit)?;
            let rhs = b.bin(BinOp::And, is_p, ge)?;
            b.bin(BinOp::Or, is_d, rhs)
        })
    };
    let low: Witness = |m| matches!(m, [Value::Bool(_), Value::Text(s), Value::Dec(d)] if s == "posted" && d.scale() == 2 && d.mantissa() < 5_000);
    let (taut, refuted) = (guard("0.00")?, guard("50.00")?);
    check([("taut", taut, None), ("refuted", refuted, Some(low))])
}

#[test]
fn rejects_text_ordering_and_date_arithmetic() -> TestResult {
    let text_le = run(|b, _| b.param("a", TXT).and_then(|a| b.bin(BinOp::Le, a, a)))?;
    let days_between = run(|b, _| {
        let (f, t) = (b.param("f", CoreType::Date)?, b.param("t", CoreType::Date)?);
        let range = int_ty(-4_000_000, 4_000_000);
        let diff = b.emit(range, Op::DaysBetween { from: f, to: t })?;
        b.bin(BinOp::Eq, diff, diff)
    })?;
    let add_days = run(|b, _| {
        let (base, days) = (date_lit(b, "2024-02-28")?, b.param("days", int_ty(0, 1))?);
        let next = b.emit(CoreType::Date, Op::AddDays { date: base, days })?;
        b.bin(BinOp::Ge, next, base)
    })?;
    for (name, (tot, out)) in [("le", text_le), ("days", days_between), ("add", add_days)] {
        assert_eq!(tot, Totality::Total, "{name}");
        assert!(matches!(&out, CoreProofOutcome::Unknown(_)), "{name}");
    }
    Ok(())
}
