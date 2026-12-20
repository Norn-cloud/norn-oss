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

mod symbols;

use symbols::Symbols;

const MAX_BRANCHES: u64 = 256;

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
    Symbol,
    Date,
    Bool,
    Int,
    Decimal(u8),
}

impl ParamKind {
    const fn numeric_scale(self) -> Option<u8> {
        match self {
            Self::Bool | Self::Date | Self::Symbol => None,
            Self::Int => Some(0),
            Self::Decimal(scale) => Some(scale),
        }
    }
}

type Intervals = Vec<(i128, i128)>;

#[derive(Debug, Clone)]
struct ParamDomain {
    kind: ParamKind,
    lo: i128,
    hi: i128,
    ranges: Intervals,
}

impl ParamDomain {
    const fn contiguous(kind: ParamKind, lo: i128, hi: i128) -> Self {
        Self {
            kind,
            lo,
            hi,
            ranges: Vec::new(),
        }
    }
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

fn param_domain(ty: &CoreType, symbols: &Symbols<'_>) -> Option<ParamDomain> {
    match ty {
        CoreType::Date => symbols::date_domain(),
        CoreType::Enum { values } => symbols.enum_domain(values),
        CoreType::Text { .. } => symbols.text_domain(),
        CoreType::Bool => Some(ParamDomain::contiguous(ParamKind::Bool, 0, 1)),
        CoreType::Int(range) => (range.lo <= range.hi).then_some(ParamDomain::contiguous(
            ParamKind::Int,
            i128::from(range.lo),
            i128::from(range.hi),
        )),
        CoreType::Decimal(dec) if dec.scale <= 18 && dec.rounding.is_none() => {
            let lo = decimal_mantissa(&dec.lo.0, dec.scale)?;
            let hi = decimal_mantissa(&dec.hi.0, dec.scale)?;
            (lo <= hi).then_some(ParamDomain::contiguous(
                ParamKind::Decimal(dec.scale),
                lo,
                hi,
            ))
        }
        CoreType::Quantity(q) if q.amount.scale <= 18 && q.amount.rounding.is_none() => {
            let lo = decimal_mantissa(&q.amount.lo.0, q.amount.scale)?;
            let hi = decimal_mantissa(&q.amount.hi.0, q.amount.scale)?;
            (lo <= hi).then_some(ParamDomain::contiguous(
                ParamKind::Decimal(q.amount.scale),
                lo,
                hi,
            ))
        }
        CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Instant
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
    Date(Affine),
    Symbol(Affine),
    Bool(usize),
}

struct LinearDag<'a> {
    bools: Vec<BoolExpr>,
    symbols: Symbols<'a>,
}

impl LinearDag<'_> {
    fn compare(
        &mut self,
        left: &LinearVal,
        right: &LinearVal,
        op: Compare,
    ) -> Result<LinearVal, String> {
        let equality = matches!(op, Compare::Eq | Compare::Ne);
        let expr = match (left, right) {
            (LinearVal::Symbol(_), LinearVal::Symbol(_)) if !equality => {
                return Err("unsupported comparison in linear CoreProgram".to_owned());
            }
            (LinearVal::Num(l), LinearVal::Num(r))
            | (LinearVal::Date(l), LinearVal::Date(r))
            | (LinearVal::Symbol(l), LinearVal::Symbol(r)) => BoolExpr::NumCmp {
                op,
                diff: l.add_scaled(r, -1)?,
            },
            (LinearVal::Bool(l), LinearVal::Bool(r)) if equality => BoolExpr::BoolEq {
                lhs: *l,
                rhs: *r,
                equal: matches!(op, Compare::Eq),
            },
            _ => return Err("unsupported comparison in linear CoreProgram".to_owned()),
        };
        Ok(LinearVal::Bool(self.push(expr)))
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
    dag: &mut LinearDag<'_>,
    scale: u8,
    scale_factor: i128,
) -> Result<LinearVal, String> {
    match op {
        Op::Param { param } => {
            let slot = usize::try_from(param.raw()).map_err(|_error| overflow())?;
            let domain = domains
                .get(slot)
                .ok_or_else(|| "unbound CoreProgram parameter".to_owned())?;
            let variable = || Affine {
                constant: 0,
                terms: BTreeMap::from([(slot, 1_i128)]),
            };
            Ok(match domain.kind {
                ParamKind::Bool => LinearVal::Bool(dag.push(BoolExpr::BoolParam(slot))),
                ParamKind::Int | ParamKind::Decimal(_) => LinearVal::Num(variable()),
                ParamKind::Date => LinearVal::Date(variable()),
                ParamKind::Symbol => LinearVal::Symbol(variable()),
            })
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
            Literal::Text(s) | Literal::Enum(s) => Ok(LinearVal::Symbol(Affine::constant(
                dag.symbols
                    .code(s)
                    .ok_or("unbound label in linear CoreProgram")?,
            ))),
            Literal::Date(s) => Ok(LinearVal::Date(Affine::constant(
                norn_core::Date::parse(s)
                    .and_then(symbols::date_number)
                    .ok_or("invalid calendar date")?,
            ))),
            Literal::None => Err("optional value in linear CoreProgram".to_owned()),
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
                (UnOp::Neg | UnOp::Not | UnOp::Abs | UnOp::IsSome | UnOp::Len | UnOp::Trim, _) => {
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
                    _ => Err("arithmetic on a non-numeric value".to_owned()),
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
                    dag.compare(left, right, cmp)
                }
                BinOp::And | BinOp::Or => match (left, right) {
                    (LinearVal::Bool(l), LinearVal::Bool(r)) => {
                        Ok(LinearVal::Bool(dag.push(BoolExpr::Logic {
                            conj: matches!(fun, BinOp::And),
                            lhs: *l,
                            rhs: *r,
                        })))
                    }
                    _ => Err("logical operator on a non-Boolean value".to_owned()),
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
) -> Result<(Vec<ParamDomain>, LinearDag<'_>, usize), String> {
    if core.totality() != Totality::Total {
        return Err("CoreProgram may trap or exceed fuel budget".to_owned());
    }
    let program = core.program();
    let mut domains = Vec::with_capacity(program.params.len());
    let scale = u8::try_from(arithmetic_scale)
        .ok()
        .filter(|s| *s <= 18)
        .ok_or("unsupported arithmetic scale")?;
    let mut dag = LinearDag {
        bools: Vec::new(),
        symbols: Symbols::for_program(program),
    };
    for param in program.params.iter() {
        let domain = param_domain(&param.ty, &dag.symbols)
            .ok_or_else(|| format!("parameter `{}` is outside the linear fragment", param.name))?;
        if domain.kind.numeric_scale().is_some_and(|s| s != scale) {
            return Err("parameter differs from certificate scale".to_owned());
        }
        domains.push(domain);
    }
    let scale_factor = 10_i128.checked_pow(u32::from(scale)).ok_or_else(overflow)?;
    let mut env: BTreeMap<ValueId, LinearVal> = BTreeMap::new();
    for binding in &program.body.lets {
        let exact = matches!(
            binding.ty,
            CoreType::Bool
                | CoreType::Int(_)
                | CoreType::Date
                | CoreType::Text { .. }
                | CoreType::Enum { .. }
        ) || binding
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

fn model_values(
    raw: &[i128],
    domains: &[ParamDomain],
    symbols: &Symbols<'_>,
) -> Option<Vec<Value>> {
    raw.iter()
        .zip(domains)
        .map(|(&val, dom)| match dom.kind {
            ParamKind::Symbol => symbols.decode(val),
            ParamKind::Date => symbols::decode_date(val),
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

struct PendingBranch {
    constraints: BTreeSet<Affine>,
    splits: Vec<usize>,
    next_split: usize,
}

struct BranchBudget<'a> {
    budget: &'a CertBudget,
    max_branches: u64,
    total_branches: u64,
    fuel: &'a mut TurnFuel,
}

impl BranchBudget<'_> {
    fn charge(&mut self, count: usize) -> bool {
        let extra = u64::try_from(count).unwrap_or(u64::MAX);
        let Some(next_total) = self.total_branches.checked_add(extra) else {
            return false;
        };
        if next_total > self.max_branches
            || self
                .fuel
                .charge(self.budget.steps.saturating_mul(extra))
                .is_err()
        {
            return false;
        }
        self.total_branches = next_total;
        true
    }
}

enum BranchStep {
    Split,
    Leaf,
    BudgetExhausted,
    Overflow,
}

fn domain_bounds(domains: &[ParamDomain]) -> Option<(Vec<Affine>, Intervals)> {
    let mut affines = Vec::with_capacity(domains.len().saturating_mul(2));
    let mut bounds = Vec::with_capacity(domains.len());
    for (slot, dom) in domains.iter().enumerate() {
        bounds.push((dom.lo, dom.hi));
        affines.push(Affine {
            constant: dom.lo,
            terms: BTreeMap::from([(slot, -1)]),
        });
        affines.push(Affine {
            constant: dom.hi.checked_neg()?,
            terms: BTreeMap::from([(slot, 1)]),
        });
    }
    Some((affines, bounds))
}

fn add_range_bounds(
    branch: &mut BTreeSet<Affine>,
    slot: usize,
    dom: &ParamDomain,
    lo: i128,
    hi: i128,
) -> bool {
    if lo > dom.lo {
        branch.insert(Affine {
            constant: lo,
            terms: BTreeMap::from([(slot, -1)]),
        });
    }
    if hi < dom.hi {
        let Some(neg_hi) = hi.checked_neg() else {
            return false;
        };
        branch.insert(Affine {
            constant: neg_hi,
            terms: BTreeMap::from([(slot, 1)]),
        });
    }
    true
}

fn branch_splits(branch: &BTreeSet<Affine>, domains: &[ParamDomain]) -> Vec<usize> {
    let mut slots = BTreeSet::new();
    for affine in branch {
        for &slot in affine.terms.keys() {
            if domains.get(slot).is_some_and(|dom| !dom.ranges.is_empty()) {
                slots.insert(slot);
            }
        }
    }
    let mut splits: Vec<usize> = slots.into_iter().collect();
    splits.sort_by_key(|&slot| (domains.get(slot).map_or(0, |dom| dom.ranges.len()), slot));
    splits
}

fn refine_branch(
    branch: &PendingBranch,
    domains: &[ParamDomain],
    branch_budget: &mut BranchBudget<'_>,
    pending: &mut Vec<PendingBranch>,
) -> BranchStep {
    let Some(&slot) = branch.splits.get(branch.next_split) else {
        return BranchStep::Leaf;
    };
    let Some(dom) = domains.get(slot) else {
        return BranchStep::Leaf;
    };
    if !branch_budget.charge(dom.ranges.len()) {
        return BranchStep::BudgetExhausted;
    }
    let Some(next_split) = branch.next_split.checked_add(1) else {
        return BranchStep::Overflow;
    };
    for &(lo, hi) in dom.ranges.iter().rev() {
        let mut constraints = branch.constraints.clone();
        if !add_range_bounds(&mut constraints, slot, dom, lo, hi) {
            return BranchStep::Overflow;
        }
        pending.push(PendingBranch {
            constraints,
            splits: branch.splits.clone(),
            next_split,
        });
    }
    BranchStep::Split
}

fn replay_violation(
    core: &AdmittedCore,
    branch: &BTreeSet<Affine>,
    domains: &[ParamDomain],
    bounds: &[(i128, i128)],
    symbols: &Symbols<'_>,
    work: &mut u64,
) -> Option<Vec<Value>> {
    let raw = extract_integer_witness(branch, domains.len(), bounds, work)?;
    let model = model_values(&raw, domains, symbols)?;
    let inputs = ValidatedInputs::new(core, model.clone(), BTreeMap::new()).ok()?;
    let report = eval(core, &inputs).ok()?;
    matches!(
        report.exit,
        EvalExit::Value(Value::Bool(false)) | EvalExit::Trap(_)
    )
    .then_some(model)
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
    let Some((domain_affines, bounds)) = domain_bounds(&domains) else {
        return CoreProofOutcome::Unknown(overflow());
    };
    let mut branch_budget = BranchBudget {
        budget,
        max_branches: budget.cases.min(MAX_BRANCHES),
        total_branches: 0,
        fuel,
    };
    if dnf.is_empty() || !branch_budget.charge(dnf.len()) {
        return CoreProofOutcome::Unknown("linear proof branch budget exhausted".to_owned());
    }
    let mut pending: Vec<PendingBranch> = dnf
        .into_iter()
        .rev()
        .map(|mut constraints| {
            let splits = branch_splits(&constraints, &domains);
            constraints.extend(domain_affines.iter().cloned());
            PendingBranch {
                constraints,
                splits,
                next_split: 0,
            }
        })
        .collect();
    let mut certificates = Vec::with_capacity(pending.len());
    let mut work = budget.steps.min(500_000);
    while let Some(branch) = pending.pop() {
        let Some(rows) = branch
            .constraints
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
                match refine_branch(&branch, &domains, &mut branch_budget, &mut pending) {
                    BranchStep::Split => continue,
                    BranchStep::BudgetExhausted => {
                        return CoreProofOutcome::Unknown(
                            "linear proof branch budget exhausted".to_owned(),
                        );
                    }
                    BranchStep::Overflow => return CoreProofOutcome::Unknown(overflow()),
                    BranchStep::Leaf => {}
                }
                if let Some(model) = replay_violation(
                    core,
                    &branch.constraints,
                    &domains,
                    &bounds,
                    &dag.symbols,
                    &mut work,
                ) {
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
