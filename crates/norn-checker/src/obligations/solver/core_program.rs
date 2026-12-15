//! Direct-on-`CoreProgram` Octagon + Simplex/Farkas certified law prover.

use std::collections::BTreeMap;

use norn_core::{AdmittedCore, Dec, EvalExit, ValidatedInputs, Value, eval};
use norn_ir::v2::core::{BinOp, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;

use crate::residual_slicer::{CertBudget, LinearInequality, VerifiedCertificate};

use super::super::explicit::expr::{Compare, Node};
use super::{
    Affine, FarkasFailure, GoalContext, certify_infeasible, extract_integer_witness, overflow,
};

/// Certified proof outcome for a boolean [`AdmittedCore`] law program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreProofOutcome {
    /// Every negated-law branch was refuted and verified by `norn-cert`.
    Proved {
        certificates: Vec<VerifiedCertificate>,
    },
    /// A counterexample assignment replayed through `norn_core::eval` to `false` or trap.
    Refuted { model: Vec<Value> },
    /// Outside the linear fragment, arithmetic overflow, or certificate/budget limit.
    Unknown(String),
}

#[derive(Debug, Clone, Copy)]
struct ParamDomain {
    scale: u8,
    lo: i128,
    hi: i128,
    is_int: bool,
}

fn decimal_mantissa(text: &str, scale: u8) -> Option<i128> {
    let dec = Dec::parse(text)?;
    let target = i32::from(scale);
    let current = i32::from(dec.scale());
    if current > target {
        return None;
    }
    let shift = u32::try_from(target.checked_sub(current)?).ok()?;
    let factor = 10_i128.checked_pow(shift)?;
    dec.mantissa().checked_mul(factor)
}

fn param_domain(ty: &CoreType) -> Option<ParamDomain> {
    match ty {
        CoreType::Int(range) => Some(ParamDomain {
            scale: 0,
            lo: i128::from(range.lo),
            hi: i128::from(range.hi),
            is_int: true,
        }),
        CoreType::Decimal(dec) if dec.scale <= 18 && dec.rounding.is_none() => {
            let lo = decimal_mantissa(&dec.lo.0, dec.scale)?;
            let hi = decimal_mantissa(&dec.hi.0, dec.scale)?;
            (lo <= hi).then_some(ParamDomain {
                scale: dec.scale,
                lo,
                hi,
                is_int: false,
            })
        }
        CoreType::Quantity(q) if q.amount.scale <= 18 && q.amount.rounding.is_none() => {
            let lo = decimal_mantissa(&q.amount.lo.0, q.amount.scale)?;
            let hi = decimal_mantissa(&q.amount.hi.0, q.amount.scale)?;
            (lo <= hi).then_some(ParamDomain {
                scale: q.amount.scale,
                lo,
                hi,
                is_int: false,
            })
        }
        CoreType::Bool
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn lower_core_op(
    op: &Op,
    env: &BTreeMap<ValueId, Node>,
    scale: u8,
    scale_factor: i128,
) -> Result<Node, String> {
    match op {
        Op::Param { param } => {
            let slot = usize::try_from(param.raw()).map_err(|_error| overflow())?;
            Ok(Node::Slot(slot))
        }
        Op::Const { value } => match value {
            Literal::Bool(flag) => Ok(Node::Bool(*flag)),
            Literal::Int(v) => Ok(Node::Int(
                i128::from(*v)
                    .checked_mul(scale_factor)
                    .ok_or_else(overflow)?,
            )),
            Literal::Decimal(lit) => Ok(Node::Int(
                decimal_mantissa(&lit.0, scale)
                    .ok_or_else(|| "decimal constant is outside common scale".to_owned())?,
            )),
            Literal::Text(_) | Literal::Enum(_) | Literal::Date(_) | Literal::None => {
                Err("non-numeric constant in CoreProgram".to_owned())
            }
        },
        Op::Un { fun, arg } => {
            let inner = env
                .get(arg)
                .cloned()
                .ok_or_else(|| "unbound CoreProgram unary operand".to_owned())?;
            match fun {
                UnOp::Neg => Ok(Node::Neg(Box::new(inner))),
                UnOp::Not => Ok(Node::Not(Box::new(inner))),
                UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim => {
                    Err("unsupported unary op in linear CoreProgram fragment".to_owned())
                }
            }
        }
        Op::Bin { fun, lhs, rhs } => {
            let left = env
                .get(lhs)
                .cloned()
                .ok_or_else(|| "unbound CoreProgram lhs".to_owned())?;
            let right = env
                .get(rhs)
                .cloned()
                .ok_or_else(|| "unbound CoreProgram rhs".to_owned())?;
            match fun {
                BinOp::Add => Ok(Node::Sum(Box::new(left), Box::new(right), false)),
                BinOp::Sub => Ok(Node::Sum(Box::new(left), Box::new(right), true)),
                BinOp::Eq => Ok(Node::Compare(Compare::Eq, Box::new(left), Box::new(right))),
                BinOp::Ne => Ok(Node::Compare(Compare::Ne, Box::new(left), Box::new(right))),
                BinOp::Lt => Ok(Node::Compare(Compare::Lt, Box::new(left), Box::new(right))),
                BinOp::Le => Ok(Node::Compare(Compare::Le, Box::new(left), Box::new(right))),
                BinOp::Gt => Ok(Node::Compare(Compare::Gt, Box::new(left), Box::new(right))),
                BinOp::Ge => Ok(Node::Compare(Compare::Ge, Box::new(left), Box::new(right))),
                BinOp::And => Ok(Node::Logic(true, vec![left, right])),
                BinOp::Or => Ok(Node::Logic(false, vec![left, right])),
                BinOp::Mul | BinOp::Min | BinOp::Max | BinOp::TryMul | BinOp::NearestQuotients => {
                    Err("unsupported binary op in linear CoreProgram fragment".to_owned())
                }
            }
        }
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => env
            .get(value)
            .cloned()
            .ok_or_else(|| "unbound declassify/endorse operand".to_owned()),
        Op::If { .. }
        | Op::Match { .. }
        | Op::Unwrap { .. }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::DateAddMonths { .. }
        | Op::DaysBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::SecondsBetween { .. }
        | Op::IntervalsOverlap { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::ListConcat { .. }
        | Op::Tally { .. }
        | Op::Fold { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => Err("unsupported CoreProgram op in linear fragment".to_owned()),
    }
}

fn lower_core_to_node(core: &AdmittedCore) -> Result<(Vec<ParamDomain>, u8, Node), String> {
    let program = core.program();
    let mut domains = Vec::with_capacity(program.params.len());
    let mut common_scale: Option<u8> = None;
    for param in program.params.iter() {
        let domain = param_domain(&param.ty)
            .ok_or_else(|| format!("parameter `{}` is outside the linear fragment", param.name))?;
        if let Some(seen) = common_scale
            && seen != domain.scale
        {
            return Err("mixed decimal scales in CoreProgram parameters".to_owned());
        }
        common_scale = Some(domain.scale);
        domains.push(domain);
    }
    let scale = common_scale.unwrap_or(0);
    let scale_factor = 10_i128.checked_pow(u32::from(scale)).ok_or_else(overflow)?;
    let mut env: BTreeMap<ValueId, Node> = BTreeMap::new();
    for binding in &program.body.lets {
        let node = lower_core_op(&binding.op, &env, scale, scale_factor)?;
        env.insert(binding.id, node);
    }
    let root = env
        .remove(&program.body.result)
        .ok_or_else(|| "missing CoreProgram result binding".to_owned())?;
    Ok((domains, scale, root))
}

fn affine_to_inequality(affine: &Affine, variables: usize) -> Option<LinearInequality> {
    let mut coefficients = vec![0_i64; variables];
    for (&slot, &coeff) in &affine.terms {
        let neg = coeff.checked_neg()?;
        let cell = coefficients.get_mut(slot)?;
        *cell = i64::try_from(neg).ok()?;
    }
    let constant = i64::try_from(affine.constant.checked_neg()?).ok()?;
    Some(LinearInequality {
        coefficients,
        constant,
    })
}

fn model_values(raw: &[i128], domains: &[ParamDomain]) -> Option<Vec<Value>> {
    raw.iter()
        .zip(domains)
        .map(|(&val, dom)| {
            if dom.is_int {
                i64::try_from(val).ok().map(Value::Int)
            } else {
                Dec::new(val, dom.scale).map(Value::Dec)
            }
        })
        .collect()
}

/// Directly prove or refute an [`AdmittedCore`] boolean law program over its
/// declared parameter ranges using the unified Octagon + Simplex/Farkas solver,
/// admitting proofs exclusively through `norn_cert::verify` and counterexamples
/// exclusively through `norn_core::eval` replay.
#[must_use]
pub fn prove_core_program(
    core: &AdmittedCore,
    context: &GoalContext,
    budget: &CertBudget,
) -> CoreProofOutcome {
    let (domains, _scale, root) = match lower_core_to_node(core) {
        Ok(lowered) => lowered,
        Err(reason) => return CoreProofOutcome::Unknown(reason),
    };
    let n = domains.len();
    let Ok(variables) = u32::try_from(n) else {
        return CoreProofOutcome::Unknown("parameter count exceeds u32".to_owned());
    };
    let mut substitution = BTreeMap::new();
    for slot in 0..n {
        substitution.insert(
            slot,
            Affine {
                constant: 0,
                terms: BTreeMap::from([(slot, 1)]),
            },
        );
    }
    let dnf = match super::super::explicit::linear::dnf(&root, true, &substitution) {
        Ok(dnf) => dnf,
        Err(reason) => return CoreProofOutcome::Unknown(reason),
    };
    let mut domain_affines = Vec::with_capacity(n.saturating_mul(2));
    let mut bounds = Vec::with_capacity(n);
    for (slot, dom) in domains.iter().enumerate() {
        bounds.push((dom.lo, dom.hi));
        domain_affines.push(Affine {
            constant: dom.lo,
            terms: BTreeMap::from([(slot, -1)]),
        });
        let Some(neg_hi) = dom.hi.checked_neg() else {
            return CoreProofOutcome::Unknown(overflow());
        };
        domain_affines.push(Affine {
            constant: neg_hi,
            terms: BTreeMap::from([(slot, 1)]),
        });
    }
    let mut certificates = Vec::with_capacity(dnf.len());
    let mut work = 500_000_u64;
    for mut branch in dnf {
        branch.extend(domain_affines.iter().cloned());
        let Some(rows) = branch
            .iter()
            .map(|affine| affine_to_inequality(affine, n))
            .collect::<Option<Vec<_>>>()
        else {
            return CoreProofOutcome::Unknown(
                "linear constraint exceeds i64 certificate range".to_owned(),
            );
        };
        match certify_infeasible(context, variables, &rows, budget) {
            Ok(verified) => certificates.push(verified),
            Err(FarkasFailure::NoCertificate) => {
                if let Some(raw) = extract_integer_witness(&branch, n, &bounds, &mut work)
                    && let Some(model) = model_values(&raw, &domains)
                    && ValidatedInputs::new(core, model.clone(), BTreeMap::new())
                        .and_then(|inputs| eval(core, &inputs))
                        .is_ok_and(|report| {
                            matches!(
                                report.exit,
                                EvalExit::Value(Value::Bool(false)) | EvalExit::Trap(_)
                            )
                        })
                {
                    return CoreProofOutcome::Refuted { model };
                }
                return CoreProofOutcome::Unknown(
                    "negated law branch neither certified infeasible nor replayed as violation"
                        .to_owned(),
                );
            }
            Err(FarkasFailure::Rejected(error)) => {
                return CoreProofOutcome::Unknown(format!("certificate rejected: {error:?}"));
            }
        }
    }
    CoreProofOutcome::Proved { certificates }
}
