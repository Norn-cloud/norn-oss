//! Amount normalization and checked `i128` interval-bound validation.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::quantity_ledger::{LinearAmountIr, MAX_LEDGER_SCALE, checked_pow10};

use super::diagnostic_codes as c;
use super::{LedgerDiagnostics, NormalizedLinear, ParameterModel, fail};

pub(super) fn normalize_amount(
    amt: &LinearAmountIr,
    unit_prec: u8,
    params: &BTreeMap<String, ParameterModel>,
    path: &str,
    d: &mut LedgerDiagnostics,
) -> Option<NormalizedLinear> {
    let before = d.entries.len();
    if amt.result_scale > MAX_LEDGER_SCALE {
        fail!(
            d,
            RESULT_SCALE_OUT_OF_RANGE,
            format!("{path}.resultScale"),
            "result scale {} exceeds maximum {MAX_LEDGER_SCALE}",
            amt.result_scale
        );
    }
    if amt.result_scale > unit_prec {
        fail!(
            d,
            RESULT_SCALE_EXCEEDS_UNIT,
            format!("{path}.resultScale"),
            "result scale {} exceeds unit precision {unit_prec}",
            amt.result_scale
        );
    }
    if amt.constant_scale > amt.result_scale {
        fail!(
            d,
            CONSTANT_SCALE_EXCEEDS_RESULT,
            format!("{path}.constantScale"),
            "constant scale {} exceeds result scale {}",
            amt.constant_scale,
            amt.result_scale
        );
    }
    let constant = d.parse_i128(&amt.constant_unscaled, format!("{path}.constantUnscaled"));
    let unit_mul = unit_prec
        .checked_sub(amt.result_scale)
        .and_then(checked_pow10);
    let const_unit = constant
        .zip(
            amt.result_scale
                .checked_sub(amt.constant_scale)
                .and_then(checked_pow10),
        )
        .and_then(|(v, m)| v.checked_mul(m))
        .zip(unit_mul)
        .and_then(|(v, m)| v.checked_mul(m));
    if constant.is_some() && const_unit.is_none() {
        d.err(
            c::NORMALIZATION_OVERFLOW,
            "constant cannot be normalized to unit precision without i128 overflow",
            format!("{path}.constantUnscaled"),
        );
    }
    let coeffs = normalize_amount_terms(amt, unit_mul, params, path, d);
    let constant = const_unit?;
    validate_normalized_bounds(constant, &coeffs, params, path, d);
    (d.entries.len() == before).then_some(NormalizedLinear {
        constant,
        coefficients: coeffs,
    })
}

fn normalize_amount_terms(
    amt: &LinearAmountIr,
    unit_mul: Option<i128>,
    params: &BTreeMap<String, ParameterModel>,
    path: &str,
    d: &mut LedgerDiagnostics,
) -> BTreeMap<String, i128> {
    let (mut coeffs, mut seen) = (BTreeMap::new(), BTreeSet::new());
    for (ti, t) in amt.terms.iter().enumerate() {
        if d.truncated {
            break;
        }
        let tp = format!("{path}.terms[{ti}]");
        d.id(&t.parameter_id, format!("{tp}.parameterId"));
        if !seen.insert(t.parameter_id.as_str()) {
            fail!(
                d,
                DUPLICATE_TERM,
                format!("{tp}.parameterId"),
                "parameter `{}` appears more than once; normalize it to one coefficient",
                t.parameter_id
            );
            continue;
        }
        let Some(p) = params.get(&t.parameter_id) else {
            fail!(
                d,
                UNKNOWN_PARAMETER,
                format!("{tp}.parameterId"),
                "unknown or invalid parameter `{}`",
                t.parameter_id
            );
            continue;
        };
        let coeff = d.parse_i128(&t.coefficient_unscaled, format!("{tp}.coefficientUnscaled"));
        let Some(src) = p.scale.checked_add(t.coefficient_scale) else {
            d.err(
                c::TERM_SCALE_EXCEEDS_RESULT,
                "parameter and coefficient scales overflow their representation",
                format!("{tp}.coefficientScale"),
            );
            continue;
        };
        let Some(gap) = amt.result_scale.checked_sub(src) else {
            fail!(
                d,
                TERM_SCALE_EXCEEDS_RESULT,
                format!("{tp}.coefficientScale"),
                "parameter scale {} plus coefficient scale {} exceeds result scale {}",
                p.scale,
                t.coefficient_scale,
                amt.result_scale
            );
            continue;
        };
        let Some(fac_res) = coeff
            .zip(checked_pow10(gap))
            .and_then(|(v, m)| v.checked_mul(m))
        else {
            d.err(
                c::NORMALIZATION_OVERFLOW,
                "coefficient cannot be normalized to result scale without i128 overflow",
                format!("{tp}.coefficientUnscaled"),
            );
            continue;
        };
        let Some(fac_unit) = unit_mul.and_then(|m| fac_res.checked_mul(m)) else {
            d.err(
                c::NORMALIZATION_OVERFLOW,
                "coefficient cannot be normalized to unit precision without i128 overflow",
                format!("{tp}.coefficientUnscaled"),
            );
            continue;
        };
        coeffs.insert(t.parameter_id.clone(), fac_unit);
    }
    coeffs
}

fn validate_normalized_bounds(
    constant: i128,
    coeffs: &BTreeMap<String, i128>,
    params: &BTreeMap<String, ParameterModel>,
    path: &str,
    d: &mut LedgerDiagnostics,
) {
    let (mut lo, mut hi) = (Some(constant), Some(constant));
    let tp = format!("{path}.terms");
    for (pid, fac) in coeffs {
        let Some(p) = params.get(pid) else { continue };
        let (Some(a), Some(b)) = (
            fac.checked_mul(p.min_unscaled),
            fac.checked_mul(p.max_unscaled),
        ) else {
            fail!(
                d,
                BOUND_OVERFLOW,
                &tp,
                "runtime coefficient for parameter `{pid}` overflows at a declared bound"
            );
            continue;
        };
        lo = lo.and_then(|v| v.checked_add(a.min(b)));
        hi = hi.and_then(|v| v.checked_add(a.max(b)));
        if lo.is_none() || hi.is_none() {
            fail!(
                d,
                BOUND_OVERFLOW,
                &tp,
                "parameter `{pid}` can overflow the compiled runtime evaluation order"
            );
        }
    }
}

pub(super) fn validate_runtime_prefix_bounds(
    prefix: &NormalizedLinear,
    params: &BTreeMap<String, ParameterModel>,
    leg_id: &str,
    path: &str,
    d: &mut LedgerDiagnostics,
) {
    let (mut lo, mut hi) = (prefix.constant, prefix.constant);
    for (pid, coeff) in &prefix.coefficients {
        if d.truncated {
            break;
        }
        let Some(p) = params.get(pid) else { return };
        let (Some(a), Some(b)) = (
            coeff.checked_mul(p.min_unscaled),
            coeff.checked_mul(p.max_unscaled),
        ) else {
            fail!(
                d,
                BOUND_OVERFLOW,
                path,
                "runtime partition prefix through leg `{leg_id}` can overflow for parameter `{pid}`"
            );
            return;
        };
        let (Some(nlo), Some(nhi)) = (lo.checked_add(a.min(b)), hi.checked_add(a.max(b))) else {
            fail!(
                d,
                BOUND_OVERFLOW,
                path,
                "runtime partition prefix through leg `{leg_id}` can overflow i128"
            );
            return;
        };
        (lo, hi) = (nlo, nhi);
    }
}
