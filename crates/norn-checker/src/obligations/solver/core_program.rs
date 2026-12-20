use std::collections::{BTreeMap, BTreeSet};

use norn_core::{AdmittedCore, Dec, EvalExit, Totality, TurnFuel, ValidatedInputs, Value, eval};
use norn_ir::v2::core::{BinOp, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;

use crate::residual_slicer::{CertBudget, LinearInequality, VerifiedCertificate};

use super::super::explicit::expr::Compare;
use super::super::explicit::linear::{Dnf, comparison, product_dnf, union_dnf};
use super::{
    Affine, FarkasFailure, GoalContext, certify_infeasible, extract_integer_witness, overflow,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreProofOutcome {
    Proved {
        certificates: Vec<VerifiedCertificate>,
    },
    Refuted {
        model: Vec<Value>,
    },
    Unknown(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParamKind {
    Bool,
    Int,
    Decimal(u8),
}

impl ParamKind {
    const fn numeric_scale(self) -> Option<u8> {
        match self {
            Self::Bool => None,
            Self::Int => Some(0),
            Self::Decimal(scale) => Some(scale),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ParamDomain {
    kind: ParamKind,
    lo: i128,
    hi: i128,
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
        CoreType::Bool => Some(ParamDomain {
            kind: ParamKind::Bool,
            lo: 0,
            hi: 1,
        }),
        CoreType::Int(range) => (range.lo <= range.hi).then_some(ParamDomain {
            kind: ParamKind::Int,
            lo: i128::from(range.lo),
            hi: i128::from(range.hi),
        }),
        CoreType::Decimal(dec) if dec.scale <= 18 && dec.rounding.is_none() => {
            let lo = decimal_mantissa(&dec.lo.0, dec.scale)?;
            let hi = decimal_mantissa(&dec.hi.0, dec.scale)?;
            (lo <= hi).then_some(ParamDomain {
                kind: ParamKind::Decimal(dec.scale),
                lo,
                hi,
            })
        }
        CoreType::Quantity(q) if q.amount.scale <= 18 && q.amount.rounding.is_none() => {
            let lo = decimal_mantissa(&q.amount.lo.0, q.amount.scale)?;
            let hi = decimal_mantissa(&q.amount.hi.0, q.amount.scale)?;
            (lo <= hi).then_some(ParamDomain {
                kind: ParamKind::Decimal(q.amount.scale),
                lo,
                hi,
            })
        }
        CoreType::Decimal(_)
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

enum BoolExpr {
    Const(bool),
    BoolParam(usize),
    Not(usize),
    Logic { conj: bool, lhs: usize, rhs: usize },
    NumCmp { op: Compare, diff: Affine },
    BoolEq { lhs: usize, rhs: usize, equal: bool },
}

enum LinearVal {
    Num(Affine),
    Bool(usize),
}

struct LinearDag {
    bools: Vec<BoolExpr>,
}

impl LinearDag {
    fn new() -> Self {
        Self { bools: Vec::new() }
    }

    fn push(&mut self, expr: BoolExpr) -> usize {
        let id = self.bools.len();
        self.bools.push(expr);
        id
    }

    fn dnf_memo(
        &self,
        id: usize,
        negate: bool,
        memo: &mut BTreeMap<(usize, bool), Dnf>,
    ) -> Result<Dnf, String> {
        if let Some(cached) = memo.get(&(id, negate)) {
            return Ok(cached.clone());
        }
        let expr = self
            .bools
            .get(id)
            .ok_or_else(|| "invalid boolean DAG reference".to_owned())?;
        let result = match expr {
            BoolExpr::Const(flag) => {
                if *flag == negate {
                    vec![BTreeSet::from([Affine::constant(1)])]
                } else {
                    vec![BTreeSet::new()]
                }
            }
            BoolExpr::BoolParam(slot) => {
                let diff = Affine {
                    constant: if negate { 0 } else { -1 },
                    terms: BTreeMap::from([(*slot, 1_i128)]),
                };
                comparison(Compare::Eq, false, &diff, false)?
            }
            BoolExpr::Not(inner) => self.dnf_memo(*inner, !negate, memo)?,
            BoolExpr::Logic { conj, lhs, rhs } => {
                let left = self.dnf_memo(*lhs, negate, memo)?;
                let right = self.dnf_memo(*rhs, negate, memo)?;
                if *conj == negate {
                    union_dnf(left, right)?
                } else {
                    product_dnf(&left, &right, false)?
                }
            }
            BoolExpr::NumCmp { op, diff } => comparison(*op, negate, diff, false)?,
            BoolExpr::BoolEq { lhs, rhs, equal } => {
                let is_eq = *equal != negate;
                let l = self.dnf_memo(*lhs, false, memo)?;
                let nl = self.dnf_memo(*lhs, true, memo)?;
                let r = self.dnf_memo(*rhs, false, memo)?;
                let nr = self.dnf_memo(*rhs, true, memo)?;
                if is_eq {
                    union_dnf(product_dnf(&l, &r, false)?, product_dnf(&nl, &nr, false)?)?
                } else {
                    union_dnf(product_dnf(&l, &nr, false)?, product_dnf(&nl, &r, false)?)?
                }
            }
        };
        memo.insert((id, negate), result.clone());
        Ok(result)
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "single-pass ANF lowering over all CoreProgram op variants"
)]
fn lower_core_op_dag(
    op: &Op,
    domains: &[ParamDomain],
    env: &BTreeMap<ValueId, LinearVal>,
    dag: &mut LinearDag,
    scale: u8,
    scale_factor: i128,
) -> Result<LinearVal, String> {
    match op {
        Op::Param { param } => {
            let slot = usize::try_from(param.raw()).map_err(|_error| overflow())?;
            let domain = domains
                .get(slot)
                .ok_or_else(|| "unbound CoreProgram parameter".to_owned())?;
            match domain.kind {
                ParamKind::Bool => Ok(LinearVal::Bool(dag.push(BoolExpr::BoolParam(slot)))),
                ParamKind::Int | ParamKind::Decimal(_) => Ok(LinearVal::Num(Affine {
                    constant: 0,
                    terms: BTreeMap::from([(slot, 1_i128)]),
                })),
            }
        }
        Op::Const { value } => match value {
            Literal::Bool(flag) => Ok(LinearVal::Bool(dag.push(BoolExpr::Const(*flag)))),
            Literal::Int(v) => Ok(LinearVal::Num(Affine::constant(
                i128::from(*v)
                    .checked_mul(scale_factor)
                    .ok_or_else(overflow)?,
            ))),
            Literal::Decimal(lit) => Ok(LinearVal::Num(Affine::constant(
                decimal_mantissa(&lit.0, scale)
                    .ok_or_else(|| "decimal constant is outside common scale".to_owned())?,
            ))),
            Literal::Text(_) | Literal::Enum(_) | Literal::Date(_) | Literal::None => {
                Err("non-numeric constant in CoreProgram".to_owned())
            }
        },
        Op::Un { fun, arg } => {
            let inner = env
                .get(arg)
                .ok_or_else(|| "unbound CoreProgram unary operand".to_owned())?;
            match (fun, inner) {
                (UnOp::Neg, LinearVal::Num(aff)) => Ok(LinearVal::Num(aff.scale(-1)?)),
                (UnOp::Not, LinearVal::Bool(bid)) => {
                    Ok(LinearVal::Bool(dag.push(BoolExpr::Not(*bid))))
                }
                (UnOp::Neg, LinearVal::Bool(_)) => {
                    Err("a Boolean where a number was expected".to_owned())
                }
                (UnOp::Not, LinearVal::Num(_)) => {
                    Err("a number where a Boolean was expected".to_owned())
                }
                (UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim, _) => {
                    Err("unsupported unary op in linear CoreProgram fragment".to_owned())
                }
            }
        }
        Op::Bin { fun, lhs, rhs } => {
            let left = env
                .get(lhs)
                .ok_or_else(|| "unbound CoreProgram lhs".to_owned())?;
            let right = env
                .get(rhs)
                .ok_or_else(|| "unbound CoreProgram rhs".to_owned())?;
            match fun {
                BinOp::Add | BinOp::Sub => match (left, right) {
                    (LinearVal::Num(l), LinearVal::Num(r)) => Ok(LinearVal::Num(
                        l.add_scaled(r, if matches!(fun, BinOp::Sub) { -1 } else { 1 })?,
                    )),
                    _ => Err("a Boolean where a number was expected".to_owned()),
                },
                BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                    let Some(cmp) = (match fun {
                        BinOp::Eq => Some(Compare::Eq),
                        BinOp::Ne => Some(Compare::Ne),
                        BinOp::Lt => Some(Compare::Lt),
                        BinOp::Le => Some(Compare::Le),
                        BinOp::Gt => Some(Compare::Gt),
                        BinOp::Ge => Some(Compare::Ge),
                        BinOp::Add
                        | BinOp::Sub
                        | BinOp::Mul
                        | BinOp::TryMul
                        | BinOp::NearestQuotients
                        | BinOp::Min
                        | BinOp::Max
                        | BinOp::And
                        | BinOp::Or => None,
                    }) else {
                        return Err(
                            "unsupported binary op in linear CoreProgram fragment".to_owned()
                        );
                    };
                    match (left, right) {
                        (LinearVal::Num(l), LinearVal::Num(r)) => {
                            let diff = l.add_scaled(r, -1)?;
                            Ok(LinearVal::Bool(
                                dag.push(BoolExpr::NumCmp { op: cmp, diff }),
                            ))
                        }
                        (LinearVal::Bool(l), LinearVal::Bool(r)) => match cmp {
                            Compare::Eq | Compare::Ne => {
                                Ok(LinearVal::Bool(dag.push(BoolExpr::BoolEq {
                                    lhs: *l,
                                    rhs: *r,
                                    equal: matches!(cmp, Compare::Eq),
                                })))
                            }
                            Compare::Lt | Compare::Le | Compare::Gt | Compare::Ge => {
                                Err("ordering of Booleans".to_owned())
                            }
                        },
                        _ => Err("a Boolean where a number was expected".to_owned()),
                    }
                }
                BinOp::And | BinOp::Or => match (left, right) {
                    (LinearVal::Bool(l), LinearVal::Bool(r)) => {
                        Ok(LinearVal::Bool(dag.push(BoolExpr::Logic {
                            conj: matches!(fun, BinOp::And),
                            lhs: *l,
                            rhs: *r,
                        })))
                    }
                    _ => Err("a number where a Boolean was expected".to_owned()),
                },
                BinOp::Mul | BinOp::Min | BinOp::Max | BinOp::TryMul | BinOp::NearestQuotients => {
                    Err("unsupported binary op in linear CoreProgram fragment".to_owned())
                }
            }
        }
        Op::Declassify { .. } | Op::Endorse { .. } => {
            Err("trust boundary op in linear CoreProgram fragment".to_owned())
        }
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
        | Op::ListQuery { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => Err("unsupported CoreProgram op in linear fragment".to_owned()),
    }
}

fn lower_core_to_dag(
    core: &AdmittedCore,
    arithmetic_scale: u32,
) -> Result<(Vec<ParamDomain>, LinearDag, usize), String> {
    if core.totality() != Totality::Total {
        return Err("CoreProgram may trap or exceed fuel budget".to_owned());
    }
    let program = core.program();
    let mut domains = Vec::with_capacity(program.params.len());
    let scale = u8::try_from(arithmetic_scale)
        .ok()
        .filter(|s| *s <= 18)
        .ok_or("unsupported arithmetic scale")?;
    for param in program.params.iter() {
        let domain = param_domain(&param.ty)
            .ok_or_else(|| format!("parameter `{}` is outside the linear fragment", param.name))?;
        if domain.kind.numeric_scale().is_some_and(|s| s != scale) {
            return Err("parameter differs from certificate scale".to_owned());
        }
        domains.push(domain);
    }
    let scale_factor = 10_i128.checked_pow(u32::from(scale)).ok_or_else(overflow)?;
    let mut dag = LinearDag::new();
    let mut env: BTreeMap<ValueId, LinearVal> = BTreeMap::new();
    for binding in &program.body.lets {
        let exact = matches!(binding.ty, CoreType::Bool | CoreType::Int(_))
            || binding
                .ty
                .decimal_parts()
                .is_some_and(|(ty, _)| ty.scale == scale && ty.rounding.is_none());
        if !exact {
            return Err("unsupported, rounded or rescaled binding in linear expression".to_owned());
        }
        let val = lower_core_op_dag(&binding.op, &domains, &env, &mut dag, scale, scale_factor)?;
        env.insert(binding.id, val);
    }
    let root = env
        .remove(&program.body.result)
        .ok_or_else(|| "missing CoreProgram result binding".to_owned())?;
    let LinearVal::Bool(root_id) = root else {
        return Err("a number where a Boolean was expected".to_owned());
    };
    Ok((domains, dag, root_id))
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
        .map(|(&val, dom)| match dom.kind {
            ParamKind::Bool => match val {
                0 => Some(Value::Bool(false)),
                1 => Some(Value::Bool(true)),
                _ => None,
            },
            ParamKind::Int => i64::try_from(val).ok().map(Value::Int),
            ParamKind::Decimal(scale) => Dec::new(val, scale).map(Value::Dec),
        })
        .collect()
}

#[must_use]
pub fn prove_core_program(
    core: &AdmittedCore,
    context: &GoalContext,
    budget: &CertBudget,
) -> CoreProofOutcome {
    let mut fuel = TurnFuel::new(budget.steps.saturating_mul(budget.cases));
    prove_core_program_metered(core, context, budget, &mut fuel)
}

pub(crate) fn prove_core_program_metered(
    core: &AdmittedCore,
    context: &GoalContext,
    budget: &CertBudget,
    fuel: &mut TurnFuel,
) -> CoreProofOutcome {
    let (domains, dag, root_id) = match lower_core_to_dag(core, context.arithmetic_scale) {
        Ok(lowered) => lowered,
        Err(reason) => return CoreProofOutcome::Unknown(reason),
    };
    let n = domains.len();
    let Ok(variables) = u32::try_from(n) else {
        return CoreProofOutcome::Unknown("parameter count exceeds u32".to_owned());
    };
    let mut memo = BTreeMap::new();
    let dnf = match dag.dnf_memo(root_id, true, &mut memo) {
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
    let branches = u64::try_from(dnf.len()).unwrap_or(u64::MAX);
    if branches == 0
        || branches > budget.cases
        || fuel.charge(budget.steps.saturating_mul(branches)).is_err()
    {
        return CoreProofOutcome::Unknown("linear proof branch budget exhausted".to_owned());
    }
    let mut certificates = Vec::with_capacity(dnf.len());
    let mut work = budget.steps.min(500_000);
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

#[cfg(test)]
mod tests;
