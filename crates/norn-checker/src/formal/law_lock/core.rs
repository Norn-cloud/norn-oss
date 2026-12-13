//! Direct `CoreProgram` lowering and runtime counterexample confirmation for the
//! Ring-0 exact integer Octagon law lock.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{LawIR, LawModality, LawResponse};

use super::{BoolFormula, CmpOp, OctTerm};

pub(super) fn confirm_core_law_counterexample(
    old: &LawIR,
    new: &LawIR,
    model: &BTreeMap<String, i128>,
) -> bool {
    let mut row = norn_ir::RuntimeObject::new();
    for (name, value) in model {
        let Some(prop) = name.strip_prefix("self.") else {
            return false;
        };
        let Ok(int_val) = i64::try_from(*value) else {
            return false;
        };
        let Ok(value) = norn_ir::RuntimeValue::from_json_text(int_val.to_string()) else {
            return false;
        };
        row.insert(prop.to_owned(), value);
    }
    let eval_law = |law: &LawIR| -> Option<bool> {
        let mut work = crate::law_core::LAW_CORE_BUDGET;
        if let Some(cond) = &law.condition
            && !crate::law_core::evaluate_runtime_predicate(cond, &row, &mut work).ok()?
        {
            return Some(true);
        }
        for exc in &law.exceptions {
            if crate::law_core::evaluate_runtime_predicate(&exc.condition, &row, &mut work).ok()? {
                return Some(true);
            }
        }
        let LawResponse::Predicate { expression } = &law.response else {
            return None;
        };
        let actual =
            crate::law_core::evaluate_runtime_predicate(expression, &row, &mut work).ok()?;
        Some(match law.modality {
            LawModality::Always {} => actual,
            LawModality::Never {} => !actual,
            LawModality::Eventually {} | LawModality::Until { .. } => return None,
        })
    };
    matches!((eval_law(old), eval_law(new)), (Some(false), Some(true)))
}

pub(super) fn effective_law_formula(
    law: &LawIR,
    vars: &mut BTreeSet<String>,
) -> Result<(BoolFormula, u32), String> {
    let LawResponse::Predicate { expression } = &law.response else {
        return Err("non-predicate law response is outside the octagon law lock".to_owned());
    };
    let mut scale: Option<u32> = None;
    let mut lower_prog = |prog: &norn_ir::v2::core::CoreProgram| -> Result<BoolFormula, String> {
        let admitted = crate::lifecycle_guard::admit(prog)?;
        for ty in admitted.read_types().values() {
            let field_scale = match ty {
                norn_ir::v2::ty::CoreType::Int(_) => 0_u32,
                norn_ir::v2::ty::CoreType::Decimal(dec) => u32::from(dec.scale),
                norn_ir::v2::ty::CoreType::Quantity(qty) => u32::from(qty.amount.scale),
                norn_ir::v2::ty::CoreType::Bool
                | norn_ir::v2::ty::CoreType::Currency
                | norn_ir::v2::ty::CoreType::Text { .. }
                | norn_ir::v2::ty::CoreType::Enum { .. }
                | norn_ir::v2::ty::CoreType::Instant
                | norn_ir::v2::ty::CoreType::Date
                | norn_ir::v2::ty::CoreType::Duration
                | norn_ir::v2::ty::CoreType::Option { .. }
                | norn_ir::v2::ty::CoreType::List { .. }
                | norn_ir::v2::ty::CoreType::Record { .. }
                | norn_ir::v2::ty::CoreType::JsonExt => {
                    return Err("law comparison lacks numeric type evidence".to_owned());
                }
            };
            if let Some(existing) = scale {
                if existing != field_scale {
                    return Err("law comparison mixes decimal scales".to_owned());
                }
            } else {
                scale = Some(field_scale);
            }
        }
        let pred = crate::lifecycle_guard::predicate(prog)
            .ok_or_else(|| "law predicate is outside the octagon core fragment".to_owned())?;
        predicate_to_formula(&pred, scale.unwrap_or(0), vars)
    };
    let response = lower_prog(expression)?;
    let mut allowed = match law.modality {
        LawModality::Always {} => response,
        LawModality::Never {} => BoolFormula::Not(Box::new(response)),
        LawModality::Eventually {} | LawModality::Until { .. } => {
            return Err("progress modality cannot be compared pointwise".to_owned());
        }
    };
    for exc in &law.exceptions {
        if exc.overrides != law.id {
            return Err("nested exception override trees fail closed".to_owned());
        }
        let exc_formula = lower_prog(&exc.condition)?;
        allowed = BoolFormula::Or(Box::new(allowed), Box::new(exc_formula));
    }
    if let Some(cond) = &law.condition {
        let cond_formula = lower_prog(cond)?;
        allowed = BoolFormula::Or(
            Box::new(BoolFormula::Not(Box::new(cond_formula))),
            Box::new(allowed),
        );
    }
    Ok((allowed, scale.unwrap_or(0)))
}

fn predicate_to_formula(
    pred: &crate::lifecycle_guard::Predicate,
    scale: u32,
    vars: &mut BTreeSet<String>,
) -> Result<BoolFormula, String> {
    use crate::lifecycle_guard::Predicate as P;
    let cmp =
        |op: CmpOp, lhs: &P, rhs: &P, vars: &mut BTreeSet<String>| -> Result<BoolFormula, String> {
            let mut terms: BTreeMap<String, i128> = BTreeMap::new();
            let mut constant: i128 = 0;
            collect_linear(lhs, 1, scale, &mut terms, &mut constant, vars)?;
            collect_linear(rhs, -1, scale, &mut terms, &mut constant, vars)?;
            terms.retain(|_, coeff| *coeff != 0);
            let term = OctTerm::from_map(&terms)?;
            let rhs_const = constant
                .checked_neg()
                .ok_or_else(|| "integer overflow".to_owned())?;
            Ok(BoolFormula::Atom(term, op, rhs_const))
        };
    match pred {
        P::Bool(flag) => Ok(BoolFormula::Bool(*flag)),
        P::Not(inner) => Ok(BoolFormula::Not(Box::new(predicate_to_formula(
            inner, scale, vars,
        )?))),
        P::And(a, b) => Ok(BoolFormula::And(
            Box::new(predicate_to_formula(a, scale, vars)?),
            Box::new(predicate_to_formula(b, scale, vars)?),
        )),
        P::Or(a, b) => Ok(BoolFormula::Or(
            Box::new(predicate_to_formula(a, scale, vars)?),
            Box::new(predicate_to_formula(b, scale, vars)?),
        )),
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
    pred: &crate::lifecycle_guard::Predicate,
    sign: i128,
    scale: u32,
    terms: &mut BTreeMap<String, i128>,
    constant: &mut i128,
    vars: &mut BTreeSet<String>,
) -> Result<(), String> {
    use crate::lifecycle_guard::Predicate as P;
    match pred {
        P::Read(path) if path.alias == "self" && path.hops.is_empty() => {
            let name = format!("self.{}", path.property.as_str());
            vars.insert(name.clone());
            let entry = terms.entry(name).or_insert(0);
            *entry = entry
                .checked_add(sign)
                .ok_or_else(|| "integer overflow".to_owned())?;
            Ok(())
        }
        P::Int(value) => {
            let mult = 10_i128
                .checked_pow(scale)
                .ok_or_else(|| "decimal scale overflow".to_owned())?;
            let scaled = i128::from(*value)
                .checked_mul(mult)
                .and_then(|v| v.checked_mul(sign))
                .ok_or_else(|| "integer overflow".to_owned())?;
            *constant = constant
                .checked_add(scaled)
                .ok_or_else(|| "integer overflow".to_owned())?;
            Ok(())
        }
        P::Decimal(text) => {
            let scaled = parse_scaled_decimal(text, scale)?
                .checked_mul(sign)
                .ok_or_else(|| "integer overflow".to_owned())?;
            *constant = constant
                .checked_add(scaled)
                .ok_or_else(|| "integer overflow".to_owned())?;
            Ok(())
        }
        P::Add(a, b) => {
            collect_linear(a, sign, scale, terms, constant, vars)?;
            collect_linear(b, sign, scale, terms, constant, vars)
        }
        P::Sub(a, b) => {
            collect_linear(a, sign, scale, terms, constant, vars)?;
            collect_linear(
                b,
                sign.checked_neg()
                    .ok_or_else(|| "octagon coefficient overflow".to_owned())?,
                scale,
                terms,
                constant,
                vars,
            )
        }
        P::Bool(_)
        | P::Read(_)
        | P::Not(_)
        | P::And(..)
        | P::Or(..)
        | P::Eq(..)
        | P::Ne(..)
        | P::Lt(..)
        | P::Le(..)
        | P::Gt(..)
        | P::Ge(..)
        | P::Text(_)
        | P::Enum(_)
        | P::None => Err("non-linear or non-numeric operand in octagon law lock".to_owned()),
    }
}

fn parse_scaled_decimal(text: &str, scale: u32) -> Result<i128, String> {
    let trimmed = text.trim();
    let (neg, body) = match trimmed.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, trimmed.strip_prefix('+').unwrap_or(trimmed)),
    };
    let (whole, frac) = body.split_once('.').unwrap_or((body, ""));
    let frac_len = u32::try_from(frac.len()).map_err(|_error| "decimal scale overflow")?;
    if frac_len > scale {
        return Err("decimal literal exceeds field scale".to_owned());
    }
    let mut digits = String::with_capacity(
        whole
            .len()
            .saturating_add(usize::try_from(scale).unwrap_or(0)),
    );
    digits.push_str(whole);
    digits.push_str(frac);
    for _ in frac_len..scale {
        digits.push('0');
    }
    let magnitude: i128 = digits
        .parse()
        .map_err(|_error| "invalid decimal literal".to_owned())?;
    if neg {
        magnitude
            .checked_neg()
            .ok_or_else(|| "integer overflow".to_owned())
    } else {
        Ok(magnitude)
    }
}
