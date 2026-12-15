//! Direct `CoreProgram` lowering and runtime counterexample confirmation for the
//! Ring-0 exact integer Octagon law lock.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::ty::CoreType;
use norn_ir::{LawIR, LawModality, LawResponse};

use super::{BoolFormula, CmpOp, OctTerm, add_scaled};
use crate::lifecycle_guard::Predicate as P;

pub(super) fn confirm_core_law_counterexample(
    old: &LawIR,
    new: &LawIR,
    model: &BTreeMap<String, i128>,
) -> bool {
    let mut row = norn_ir::RuntimeObject::new();
    for (name, &value) in model {
        let Some(prop) = name.strip_prefix("self.") else {
            return false;
        };
        let Ok(iv) = i64::try_from(value) else {
            return false;
        };
        let Ok(rv) = norn_ir::RuntimeValue::from_json_text(iv.to_string()) else {
            return false;
        };
        row.insert(prop.to_owned(), rv);
    }
    let eval_law = |law: &LawIR| -> Option<bool> {
        let mut work = crate::law_core::LAW_CORE_BUDGET;
        let eval = |p, w: &mut u64| crate::law_core::evaluate_runtime_predicate(p, &row, w).ok();
        if let Some(cond) = &law.condition
            && !eval(cond, &mut work)?
        {
            return Some(true);
        }
        for exc in &law.exceptions {
            if eval(&exc.condition, &mut work)? {
                return Some(true);
            }
        }
        let LawResponse::Predicate { expression } = &law.response else {
            return None;
        };
        let actual = eval(expression, &mut work)?;
        match law.modality {
            LawModality::Always {} => Some(actual),
            LawModality::Never {} => Some(!actual),
            LawModality::Eventually {} | LawModality::Until { .. } => None,
        }
    };
    matches!((eval_law(old), eval_law(new)), (Some(false), Some(true)))
}

fn numeric_scale(ty: &CoreType) -> Result<u32, String> {
    if let CoreType::Int(_) = ty {
        Ok(0)
    } else if let CoreType::Decimal(dec) = ty {
        Ok(u32::from(dec.scale))
    } else if let CoreType::Quantity(qty) = ty {
        Ok(u32::from(qty.amount.scale))
    } else {
        Err("law comparison lacks numeric type evidence".to_owned())
    }
}

pub(super) fn effective_law_formula(
    law: &LawIR,
    vars: &mut BTreeSet<String>,
) -> Result<(BoolFormula, u32), String> {
    let LawResponse::Predicate { expression } = &law.response else {
        return Err("non-predicate law response is outside the octagon law lock".to_owned());
    };
    let mut scale: Option<u32> = None;
    let mut lower = |prog: &norn_ir::v2::core::CoreProgram| -> Result<BoolFormula, String> {
        let admitted = crate::lifecycle_guard::admit(prog)?;
        for ty in admitted.read_types().values() {
            let s = numeric_scale(ty)?;
            if scale.is_some_and(|e| e != s) {
                return Err("law comparison mixes decimal scales".to_owned());
            }
            scale = Some(s);
        }
        let pred = crate::lifecycle_guard::predicate(prog)
            .ok_or("law predicate is outside the octagon core fragment")?;
        predicate_to_formula(&pred, scale.unwrap_or(0), vars)
    };
    let response = lower(expression)?;
    let mut allowed = match law.modality {
        LawModality::Always {} => response,
        LawModality::Never {} => response.not(),
        LawModality::Eventually {} | LawModality::Until { .. } => {
            return Err("progress modality cannot be compared pointwise".to_owned());
        }
    };
    for exc in &law.exceptions {
        if exc.overrides != law.id {
            return Err("nested exception override trees fail closed".to_owned());
        }
        allowed = allowed.or(lower(&exc.condition)?);
    }
    if let Some(cond) = &law.condition {
        allowed = lower(cond)?.not().or(allowed);
    }
    Ok((allowed, scale.unwrap_or(0)))
}

fn predicate_to_formula(
    pred: &P,
    scale: u32,
    vars: &mut BTreeSet<String>,
) -> Result<BoolFormula, String> {
    let cmp = |op: CmpOp, l: &P, r: &P, vars: &mut BTreeSet<String>| -> Result<_, String> {
        let (mut terms, mut constant) = (BTreeMap::new(), 0_i128);
        collect_linear(l, 1, scale, &mut terms, &mut constant, vars)?;
        collect_linear(r, -1, scale, &mut terms, &mut constant, vars)?;
        terms.retain(|_, c| *c != 0);
        let rhs = constant.checked_neg().ok_or("integer overflow")?;
        Ok(BoolFormula::Atom(OctTerm::from_map(&terms)?, op, rhs))
    };
    match pred {
        P::Bool(flag) => Ok(BoolFormula::Bool(*flag)),
        P::Not(a) => Ok(predicate_to_formula(a, scale, vars)?.not()),
        P::And(a, b) => {
            Ok(predicate_to_formula(a, scale, vars)?.and(predicate_to_formula(b, scale, vars)?))
        }
        P::Or(a, b) => {
            Ok(predicate_to_formula(a, scale, vars)?.or(predicate_to_formula(b, scale, vars)?))
        }
        P::Le(a, b) => cmp(CmpOp::Le, a, b, vars),
        P::Lt(a, b) => cmp(CmpOp::Lt, a, b, vars),
        P::Ge(a, b) => cmp(CmpOp::Ge, a, b, vars),
        P::Gt(a, b) => cmp(CmpOp::Gt, a, b, vars),
        P::Eq(a, b) => cmp(CmpOp::Eq, a, b, vars),
        P::Ne(a, b) => cmp(CmpOp::Ne, a, b, vars),
        P::Read(_)
        | P::Add(..)
        | P::Sub(..)
        | P::Int(_)
        | P::Decimal(_)
        | P::Text(_)
        | P::Enum(_)
        | P::None => Err("unsupported predicate construct in octagon law lock".to_owned()),
    }
}

fn collect_linear(
    pred: &P,
    sign: i128,
    scale: u32,
    terms: &mut BTreeMap<String, i128>,
    constant: &mut i128,
    vars: &mut BTreeSet<String>,
) -> Result<(), String> {
    if let P::Read(path) = pred
        && path.alias == "self"
        && path.hops.is_empty()
    {
        let name = format!("self.{}", path.property.as_str());
        vars.insert(name.clone());
        return add_scaled(terms.entry(name).or_insert(0), sign, 1);
    }
    if let P::Int(v) = pred {
        let mult = 10_i128.checked_pow(scale).ok_or("decimal scale overflow")?;
        let scaled = i128::from(*v).checked_mul(mult).ok_or("integer overflow")?;
        return add_scaled(constant, scaled, sign);
    }
    if let P::Decimal(text) = pred {
        return add_scaled(constant, parse_scaled_decimal(text, scale)?, sign);
    }
    if let P::Add(a, b) = pred {
        collect_linear(a, sign, scale, terms, constant, vars)?;
        return collect_linear(b, sign, scale, terms, constant, vars);
    }
    if let P::Sub(a, b) = pred {
        collect_linear(a, sign, scale, terms, constant, vars)?;
        let neg = sign.checked_neg().ok_or("octagon coefficient overflow")?;
        return collect_linear(b, neg, scale, terms, constant, vars);
    }
    Err("non-linear or non-numeric operand in octagon law lock".to_owned())
}

fn parse_scaled_decimal(text: &str, scale: u32) -> Result<i128, String> {
    let trimmed = text.trim();
    let (neg, body) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
    let frac_len = u32::try_from(frac.len())
        .ok()
        .ok_or("decimal scale overflow")?;
    if frac_len > scale {
        return Err("decimal literal exceeds field scale".to_owned());
    }
    if !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || (whole.is_empty() && frac.is_empty() && scale == 0)
    {
        return Err("invalid decimal literal".to_owned());
    }
    let parse = |s: &str| {
        if s.is_empty() {
            Ok(0_i128)
        } else {
            s.parse::<i128>().ok().ok_or("invalid decimal literal")
        }
    };
    let (wv, fv) = (parse(whole)?, parse(frac)?);
    let p10 = 10_i128.checked_pow(scale).ok_or("decimal scale overflow")?;
    let shift = 10_i128
        .checked_pow(scale.saturating_sub(frac_len))
        .ok_or("invalid decimal literal")?;
    let mag = wv
        .checked_mul(p10)
        .and_then(|w| w.checked_add(fv.checked_mul(shift)?))
        .ok_or("invalid decimal literal")?;
    if neg {
        mag.checked_neg().ok_or_else(|| "integer overflow".into())
    } else {
        Ok(mag)
    }
}
