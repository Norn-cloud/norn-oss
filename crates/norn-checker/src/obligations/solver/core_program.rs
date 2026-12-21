use std::collections::{BTreeMap, BTreeSet};

use norn_core::{
    AdmittedCore, Dec, EvalExit, Totality, TurnFuel, ValidatedInputs, Value, eval_with_budget,
};
use norn_ir::v2::core::{BinOp, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;

use crate::residual_slicer::{CertBudget, LinearInequality, VerifiedCertificate};

use super::super::explicit::expr::Compare;
use super::{
    Affine, BUDGET, GoalContext, WitnessOutcome, bounded, debit,
    decide_and_extract_integer_witness, metered_farkas, overflow, verify_infeasible,
};

mod branches;
mod dnf;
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

fn linear_product(lhs: &Affine, rhs: &Affine, unit: i128) -> Result<Affine, String> {
    let (value, constant) = if lhs.terms.is_empty() {
        (rhs, lhs.constant)
    } else if rhs.terms.is_empty() {
        (lhs, rhs.constant)
    } else {
        return Err("product of two varying operands in linear expression".into());
    };
    let common = super::gcd_u128(unit, constant.unsigned_abs());
    let divisor = unit.checked_div(common).ok_or_else(overflow)?;
    let numerator = constant.checked_div(common).ok_or_else(overflow)?;
    if divisor == 1 {
        return value.scale(numerator);
    }
    let mut result = value.clone();
    for term in std::iter::once(&mut result.constant).chain(result.terms.values_mut()) {
        if term.checked_rem(divisor) != Some(0) {
            return Err("product cannot be represented at certificate scale".into());
        }
        *term = term
            .checked_div(divisor)
            .and_then(|n| n.checked_mul(numerator))
            .ok_or_else(overflow)?;
    }
    Ok(result)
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

pub(crate) fn numeric_domain_fits_certificate(ty: &CoreType) -> bool {
    let ty = ty.non_optional();
    if let CoreType::Int(range) = ty {
        return range.lo.checked_neg().is_some();
    }
    let Some((dec, _)) = ty.decimal_parts() else {
        return true;
    };
    decimal_mantissa(&dec.lo.0, dec.scale)
        .and_then(i128::checked_neg)
        .is_some_and(|v| i64::try_from(v).is_ok())
        && decimal_mantissa(&dec.hi.0, dec.scale).is_some_and(|v| i64::try_from(v).is_ok())
}

fn param_domain(ty: &CoreType, symbols: &Symbols<'_>) -> Option<ParamDomain> {
    match ty {
        CoreType::Date => symbols::date_domain(),
        CoreType::Enum { values } => symbols.enum_domain(values.iter().map(String::as_str)),
        CoreType::Currency => symbols.enum_domain(norn_ir::ISO_4217.iter().copied()),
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

#[derive(Clone)]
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
            let variable = |coefficient| Affine {
                constant: 0,
                terms: BTreeMap::from([(slot, coefficient)]),
            };
            Ok(match domain.kind {
                ParamKind::Bool => LinearVal::Bool(dag.push(BoolExpr::BoolParam(slot))),
                ParamKind::Int => LinearVal::Num(variable(scale_factor)),
                ParamKind::Decimal(native) => {
                    let shift = scale
                        .checked_sub(native)
                        .ok_or("parameter exceeds certificate scale")?;
                    let coefficient = 10_i128.checked_pow(u32::from(shift)).ok_or_else(overflow)?;
                    LinearVal::Num(variable(coefficient))
                }
                ParamKind::Date => LinearVal::Date(variable(1)),
                ParamKind::Symbol => LinearVal::Symbol(variable(1)),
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
                BinOp::Mul => match (left, right) {
                    (LinearVal::Num(l), LinearVal::Num(r)) => {
                        linear_product(l, r, scale_factor).map(LinearVal::Num)
                    }
                    _ => Err("multiplication on a non-numeric value".into()),
                },
                BinOp::Min | BinOp::Max | BinOp::TryMul | BinOp::NearestQuotients => {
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

fn lower_core_to_dag<'a>(
    core: &'a AdmittedCore,
    arithmetic_scale: u32,
    fuel: &mut TurnFuel,
) -> Result<(Vec<ParamDomain>, LinearDag<'a>, usize), String> {
    if core.totality() != Totality::Total {
        return Err("CoreProgram may trap or exceed fuel budget".to_owned());
    }
    let program = core.program();
    debit(fuel, program.params.len().saturating_add(1))?;
    let mut domains = Vec::with_capacity(program.params.len());
    let scale = u8::try_from(arithmetic_scale)
        .ok()
        .filter(|s| *s <= 18)
        .ok_or("unsupported arithmetic scale")?;
    let mut dag = LinearDag {
        bools: Vec::new(),
        symbols: Symbols::for_program(program, fuel)?,
    };
    for param in program.params.iter() {
        if let CoreType::Enum { values } = &param.ty {
            fuel.charge_sort(values.len())
                .map_err(|_err| BUDGET.to_owned())?;
        } else if param.ty == CoreType::Currency {
            fuel.charge_sort(norn_ir::ISO_4217.len())
                .map_err(|_err| BUDGET.to_owned())?;
        }
        let domain = param_domain(&param.ty, &dag.symbols)
            .ok_or_else(|| format!("parameter `{}` is outside the linear fragment", param.name))?;
        if domain.kind.numeric_scale().is_some_and(|s| s > scale) {
            return Err("parameter exceeds certificate scale".to_owned());
        }
        debit(fuel, domain.ranges.len())?;
        domains.push(domain);
    }
    let scale_factor = 10_i128.checked_pow(u32::from(scale)).ok_or_else(overflow)?;
    let root_id = branches::lower(&program.body, &domains, &mut dag, scale, scale_factor, fuel)?;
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
        if next_total > self.max_branches || self.fuel.charge(extra).is_err() {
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
    let copy_work = branch
        .constraints
        .iter()
        .fold(branch.splits.len(), |cost, row| {
            cost.saturating_add(1).saturating_add(row.terms.len())
        });
    if !branch_budget.charge(dom.ranges.len())
        || debit(
            branch_budget.fuel,
            copy_work.saturating_mul(dom.ranges.len()),
        )
        .is_err()
    {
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
    steps: u64,
    fuel: &mut TurnFuel,
) -> Result<Vec<Value>, String> {
    let incomplete =
        || "negated law branch neither certified infeasible nor replayed as violation".to_owned();
    let witness = bounded(fuel, steps.min(500_000), |work| {
        decide_and_extract_integer_witness(branch, domains.len(), bounds, work)
    })?;
    let WitnessOutcome::Open(Some(raw)) = witness else {
        return Err(incomplete());
    };
    debit(fuel, domains.len())?;
    let model = model_values(&raw, domains, symbols).ok_or_else(incomplete)?;
    let inputs =
        ValidatedInputs::new(core, model.clone(), BTreeMap::new()).map_err(|_err| incomplete())?;
    let budget = core.budget().min(fuel.remaining());
    let report = eval_with_budget(core, &inputs, budget).map_err(|_err| incomplete())?;
    if report.exit == EvalExit::OutOfFuel {
        fuel.charge(budget.saturating_add(1))
            .map_err(|_err| BUDGET.to_owned())?;
        return Err(BUDGET.to_owned());
    }
    fuel.charge(report.fuel_used.max(1))
        .map_err(|_err| BUDGET.to_owned())?;
    matches!(
        report.exit,
        EvalExit::Value(Value::Bool(false)) | EvalExit::Trap(_)
    )
    .then_some(model)
    .ok_or_else(incomplete)
}

fn certify_branch(
    context: &GoalContext,
    variables: u32,
    branch: &BTreeSet<Affine>,
    budget: &CertBudget,
    fuel: &mut TurnFuel,
) -> Result<Option<VerifiedCertificate>, String> {
    let n = usize::try_from(variables).map_err(|_err| overflow())?;
    let cells = branch.len().saturating_mul(n.saturating_add(1));
    if u64::from(variables) > budget.variables
        || u64::try_from(branch.len()).unwrap_or(u64::MAX) > budget.hypotheses
        || u64::try_from(cells).unwrap_or(u64::MAX) > budget.steps
    {
        return Err("linear certificate exceeds the verification budget".to_owned());
    }
    debit(fuel, cells)?;
    let rows = branch
        .iter()
        .map(|affine| affine_to_inequality(affine, n))
        .collect::<Option<Vec<_>>>()
        .ok_or("linear constraint exceeds i64 certificate range")?;
    let Some(certificate) = bounded(fuel, budget.steps, |local| {
        metered_farkas(variables, &rows, local)
    })?
    else {
        return Ok(None);
    };
    debit(fuel, cells)?;
    verify_infeasible(context, variables, &rows, certificate, budget)
        .map(Some)
        .map_err(|error| format!("certificate rejected: {error:?}"))
}

pub(crate) fn prove_core_program_metered(
    core: &AdmittedCore,
    context: &GoalContext,
    budget: &CertBudget,
    fuel: &mut TurnFuel,
) -> CoreProofOutcome {
    let (domains, dag, root_id) = match lower_core_to_dag(core, context.arithmetic_scale, fuel) {
        Ok(lowered) => lowered,
        Err(reason) => return CoreProofOutcome::Unknown(reason),
    };
    let n = domains.len();
    let Ok(variables) = u32::try_from(n) else {
        return CoreProofOutcome::Unknown("parameter count exceeds u32".to_owned());
    };
    let mut memo = BTreeMap::new();
    let dnf = match dag.dnf_memo(root_id, true, &mut memo, fuel) {
        Ok(dnf) => dnf,
        Err(reason) => return CoreProofOutcome::Unknown(reason),
    };
    let domain_work = n
        .saturating_mul(2)
        .saturating_mul(dnf.len().saturating_add(1));
    if debit(fuel, domain_work).is_err() {
        return CoreProofOutcome::Unknown(BUDGET.to_owned());
    }
    let Some((domain_affines, bounds)) = domain_bounds(&domains) else {
        return CoreProofOutcome::Unknown(overflow());
    };
    let mut branch_budget = BranchBudget {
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
    while let Some(branch) = pending.pop() {
        match certify_branch(
            context,
            variables,
            &branch.constraints,
            budget,
            branch_budget.fuel,
        ) {
            Ok(Some(verified)) => certificates.push(verified),
            Ok(None) => {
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
                return match replay_violation(
                    core,
                    &branch.constraints,
                    &domains,
                    &bounds,
                    &dag.symbols,
                    budget.steps,
                    branch_budget.fuel,
                ) {
                    Ok(model) => CoreProofOutcome::Refuted { model },
                    Err(why) => CoreProofOutcome::Unknown(why),
                };
            }
            Err(why) => return CoreProofOutcome::Unknown(why),
        }
    }
    CoreProofOutcome::Proved { certificates }
}

#[cfg(test)]
mod tests;
