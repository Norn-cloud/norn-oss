use norn_core::{Date, Totality, Value};
use norn_ir::DecimalLiteral;
use norn_ir::v2::core::{BinOp, Literal, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

use super::{
    Builder, CertBudget, CoreProofOutcome, RunOut, TestResult, dec_ty, int_ty, run, run_with_budget,
};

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

fn currency_lit(b: &mut Builder, code: &str) -> TestResult<ValueId> {
    b.lit(CoreType::Currency, Literal::Text(code.to_owned()))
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

#[test]
fn preserves_exact_mixed_enum_sets_in_both_orders() -> TestResult {
    type PairLaw = fn(&mut Builder, ValueId, ValueId) -> TestResult<ValueId>;
    let pair = |wide_first: bool, law: PairLaw| -> TestResult<RunOut> {
        run(|b, _| {
            let (wide, narrow) = if wide_first {
                let w = b.param("wide", enum_ty(&["a", "b", "c"]))?;
                let n = b.param("narrow", enum_ty(&["a", "c"]))?;
                (w, n)
            } else {
                let n = b.param("narrow", enum_ty(&["a", "c"]))?;
                let w = b.param("wide", enum_ty(&["a", "b", "c"]))?;
                (w, n)
            };
            law(b, wide, narrow)
        })
    };
    let member: PairLaw = |b, _, narrow| {
        let (a, c) = (enum_lit(b, "a")?, enum_lit(b, "c")?);
        let (is_a, is_c) = (b.bin(BinOp::Eq, narrow, a)?, b.bin(BinOp::Eq, narrow, c)?);
        b.bin(BinOp::Or, is_a, is_c)
    };
    let not_gap: PairLaw = |b, _, narrow| {
        let mid = enum_lit(b, "b")?;
        b.bin(BinOp::Ne, narrow, mid)
    };
    let shared_not_gap: PairLaw = |b, wide, narrow| {
        let mid = enum_lit(b, "b")?;
        let (ne_pair, ne_mid) = (
            b.bin(BinOp::Ne, wide, narrow)?,
            b.bin(BinOp::Ne, wide, mid)?,
        );
        b.bin(BinOp::Or, ne_pair, ne_mid)
    };
    let false_only_a: PairLaw = |b, wide, narrow| {
        let a = enum_lit(b, "a")?;
        let (ne_pair, is_a) = (
            b.bin(BinOp::Ne, wide, narrow)?,
            b.bin(BinOp::Eq, narrow, a)?,
        );
        b.bin(BinOp::Or, ne_pair, is_a)
    };
    let both_c: Witness =
        |m| matches!(m, [Value::Bool(_), Value::Text(x), Value::Text(y)] if x == "c" && y == "c");
    check([
        ("wide_first_member", pair(true, member)?, None),
        ("narrow_first_member", pair(false, member)?, None),
        ("wide_first_not_gap", pair(true, not_gap)?, None),
        ("narrow_first_not_gap", pair(false, not_gap)?, None),
        ("wide_first_shared", pair(true, shared_not_gap)?, None),
        ("narrow_first_shared", pair(false, shared_not_gap)?, None),
        (
            "wide_first_refuted",
            pair(true, false_only_a)?,
            Some(both_c),
        ),
        (
            "narrow_first_refuted",
            pair(false, false_only_a)?,
            Some(both_c),
        ),
    ])
}

#[test]
fn proves_and_refutes_overlapping_enum_cycle_and_mixed_text() -> TestResult {
    let cycle = |reverse: bool, only_pair_ne: bool| -> TestResult<RunOut> {
        run(|b, _| {
            let (ab, bc, ac) = (
                enum_ty(&["a", "b"]),
                enum_ty(&["b", "c"]),
                enum_ty(&["a", "c"]),
            );
            let (p0, p1, p2) = if reverse {
                (b.param("p0", ac)?, b.param("p1", bc)?, b.param("p2", ab)?)
            } else {
                (b.param("p0", ab)?, b.param("p1", bc)?, b.param("p2", ac)?)
            };
            let ne01 = b.bin(BinOp::Ne, p0, p1)?;
            if only_pair_ne {
                return Ok(ne01);
            }
            let ne12 = b.bin(BinOp::Ne, p1, p2)?;
            b.bin(BinOp::Or, ne01, ne12)
        })
    };
    let mixed_text = |allow_c: bool| -> TestResult<RunOut> {
        run(|b, _| {
            b.param("wide", enum_ty(&["a", "b", "c"]))?;
            let narrow = b.param("narrow", enum_ty(&["a", "c"]))?;
            let tag = b.param("tag", TXT)?;
            let (a, c) = (
                b.lit(TXT, Literal::Text("a".to_owned()))?,
                b.lit(TXT, Literal::Text("c".to_owned()))?,
            );
            let ne_tag = b.bin(BinOp::Ne, tag, narrow)?;
            let is_a = b.bin(BinOp::Eq, tag, a)?;
            let rhs = if allow_c {
                let is_c = b.bin(BinOp::Eq, tag, c)?;
                b.bin(BinOp::Or, is_a, is_c)?
            } else {
                is_a
            };
            b.bin(BinOp::Or, ne_tag, rhs)
        })
    };
    let fwd_w: Witness = |m| {
        matches!(
            m,
            [Value::Bool(_), Value::Text(x), Value::Text(y), Value::Text(z)]
                if x == "b" && y == "b" && (z == "a" || z == "c")
        )
    };
    let rev_w: Witness = |m| {
        matches!(
            m,
            [Value::Bool(_), Value::Text(x), Value::Text(y), Value::Text(z)]
                if x == "c" && y == "c" && (z == "a" || z == "b")
        )
    };
    let text_w: Witness = |m| {
        matches!(
            m,
            [Value::Bool(_), Value::Text(w), Value::Text(n), Value::Text(t)]
                if matches!(w.as_str(), "a" | "b" | "c") && n == "c" && t == "c"
        )
    };
    check([
        ("cycle_fwd_proved", cycle(false, false)?, None),
        ("cycle_rev_proved", cycle(true, false)?, None),
        ("cycle_fwd_refuted", cycle(false, true)?, Some(fwd_w)),
        ("cycle_rev_refuted", cycle(true, true)?, Some(rev_w)),
        ("mixed_text_proved", mixed_text(true)?, None),
        ("mixed_text_refuted", mixed_text(false)?, Some(text_w)),
    ])
}

#[test]
fn respects_branch_budget_on_noncontiguous_enum_splits() -> TestResult {
    let check_budget = |cases: u64| {
        let budget = CertBudget {
            cases,
            ..CertBudget::default()
        };
        run_with_budget(&budget, |b, _| {
            b.param("wide", enum_ty(&["a", "b", "c"]))?;
            let narrow = b.param("narrow", enum_ty(&["a", "c"]))?;
            let mid = enum_lit(b, "b")?;
            b.bin(BinOp::Ne, narrow, mid)
        })
    };
    let (tot_exhausted, exhausted) = check_budget(2)?;
    assert_eq!(tot_exhausted, Totality::Total);
    assert!(matches!(exhausted, CoreProofOutcome::Unknown(_)));
    let (tot_proved, proved) = check_budget(3)?;
    assert_eq!(tot_proved, Totality::Total);
    assert!(matches!(
        proved,
        CoreProofOutcome::Proved { certificates } if certificates.len() == 2
    ));
    Ok(())
}

#[test]
fn proves_and_refutes_iso_currency_codes() -> TestResult {
    let transitive = run(|b, _| {
        let (left, right) = (
            b.param("left", CoreType::Currency)?,
            b.param("right", CoreType::Currency)?,
        );
        let shared = b.param("shared", CoreType::Currency)?;
        let (left_eq, right_eq) = (
            b.bin(BinOp::Eq, left, shared)?,
            b.bin(BinOp::Eq, right, shared)?,
        );
        let premise = b.bin(BinOp::And, left_eq, right_eq)?;
        let (not_premise, eq) = (b.not(premise)?, b.bin(BinOp::Eq, left, right)?);
        b.bin(BinOp::Or, not_premise, eq)
    })?;
    let restricted = run(|b, _| {
        let cur = b.param("currency", CoreType::Currency)?;
        let (usd, eur) = (currency_lit(b, "USD")?, currency_lit(b, "EUR")?);
        let (is_usd, is_eur) = (b.bin(BinOp::Eq, cur, usd)?, b.bin(BinOp::Eq, cur, eur)?);
        b.bin(BinOp::Or, is_usd, is_eur)
    })?;
    let other: Witness = |m| {
        matches!(
            m,
            [Value::Bool(_), Value::Text(code)]
                if code != "USD" && code != "EUR" && norn_ir::is_currency_code(code)
        )
    };
    check([
        ("transitive", transitive, None),
        ("restricted", restricted, Some(other)),
    ])
}
