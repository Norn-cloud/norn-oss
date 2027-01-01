mod branches;
mod domains;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use norn_core::{AdmittedCore, EvalExit, TurnFuel, ValidatedInputs, Value, eval};
use norn_ir::v2::core::{BinOp, Literal, Op, UnOp};
use norn_ir::v2::idx::{Idx, ValueId};

use crate::residual_slicer::{
    CertBudget, LawCertificate, LawSite, LinearInequality, VerifiedCertificate,
};

use super::super::agreement::Solver;
use super::super::prove::inductive::{LinearLaw, LinearSystem, certify_law};

use super::super::explicit::expr::Compare;
use super::super::explicit::linear::{Dnf, comparison, product_dnf, union_dnf};
use super::{Affine, FarkasFailure, GoalContext, certify_goal, extract_integer_witness, overflow};
use domains::{
    Labels, ParamDomain, ParamKind, date_number, decimal_mantissa, model_values, param_domain,
};

pub(crate) use domains::sample;

pub(crate) const LAW_FUEL: u64 = 1 << 23;
const OUT_OF_FUEL: &str = "linear proof budget exhausted";

fn charge(fuel: &mut TurnFuel, units: usize) -> Result<(), String> {
    fuel.charge(u64::try_from(units).unwrap_or(u64::MAX))
        .map_err(|_exhausted| OUT_OF_FUEL.to_owned())
}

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

enum BoolExpr {
    Const(bool),
    Param(usize),
    Not(usize),
    Logic { conj: bool, lhs: usize, rhs: usize },
    NumCmp { op: Compare, diff: Affine },
    BoolEq { lhs: usize, rhs: usize, equal: bool },
}

#[derive(Clone)]
enum LinearVal {
    Num(Affine),
    Label(Affine),
    Date(Affine),
    Bool(usize),
}

struct Scope {
    domains: Vec<ParamDomain>,
    labels: Labels,
    scale: u8,
    factor: i128,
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

    fn bool_eq(&mut self, lhs: usize, rhs: usize, equal: bool) -> usize {
        for (side, other) in [(lhs, rhs), (rhs, lhs)] {
            if let Some(BoolExpr::Const(flag)) = self.bools.get(side) {
                return if *flag == equal {
                    other
                } else {
                    self.push(BoolExpr::Not(other))
                };
            }
        }
        self.push(BoolExpr::BoolEq { lhs, rhs, equal })
    }

    fn dnf_memo(
        &self,
        id: usize,
        negate: bool,
        memo: &mut BTreeMap<(usize, bool), Dnf>,
        fuel: &mut TurnFuel,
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
            BoolExpr::Param(slot) => {
                let (constant, coefficient) = if negate { (0, 1) } else { (1, -1) };
                vec![BTreeSet::from([Affine {
                    constant,
                    terms: BTreeMap::from([(*slot, coefficient)]),
                }])]
            }
            BoolExpr::Not(inner) => self.dnf_memo(*inner, !negate, memo, fuel)?,
            BoolExpr::Logic { conj, lhs, rhs } => {
                let left = self.dnf_memo(*lhs, negate, memo, fuel)?;
                let right = self.dnf_memo(*rhs, negate, memo, fuel)?;
                if *conj == negate {
                    union_dnf(left, right)?
                } else {
                    product_dnf(&left, &right, false)?
                }
            }
            BoolExpr::NumCmp { op, diff } => comparison(*op, negate, diff, false)?,
            BoolExpr::BoolEq { lhs, rhs, equal } => {
                let is_eq = *equal != negate;
                let l = self.dnf_memo(*lhs, false, memo, fuel)?;
                let nl = self.dnf_memo(*lhs, true, memo, fuel)?;
                let r = self.dnf_memo(*rhs, false, memo, fuel)?;
                let nr = self.dnf_memo(*rhs, true, memo, fuel)?;
                if is_eq {
                    union_dnf(product_dnf(&l, &r, false)?, product_dnf(&nl, &nr, false)?)?
                } else {
                    union_dnf(product_dnf(&l, &nr, false)?, product_dnf(&nl, &r, false)?)?
                }
            }
        };
        charge(
            fuel,
            result
                .iter()
                .fold(1_usize, |sum, branch| sum.saturating_add(branch.len())),
        )?;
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
    env: &BTreeMap<ValueId, LinearVal>,
    dag: &mut LinearDag,
    scope: &Scope,
) -> Result<LinearVal, String> {
    match op {
        Op::Param { param } => {
            let slot = usize::try_from(param.raw()).map_err(|_error| overflow())?;
            let domain = scope
                .domains
                .get(slot)
                .ok_or_else(|| "unbound CoreProgram parameter".to_owned())?;
            let value = Affine {
                constant: 0,
                terms: BTreeMap::from([(slot, 1_i128)]),
            };
            Ok(match domain.kind {
                ParamKind::Bool => LinearVal::Bool(dag.push(BoolExpr::Param(slot))),
                ParamKind::Int | ParamKind::Decimal => LinearVal::Num(value),
                ParamKind::Label => LinearVal::Label(value),
                ParamKind::Date => LinearVal::Date(value),
            })
        }
        Op::Const { value } => match value {
            Literal::Bool(flag) => Ok(LinearVal::Bool(dag.push(BoolExpr::Const(*flag)))),
            Literal::Int(v) => Ok(LinearVal::Num(Affine::constant(
                i128::from(*v)
                    .checked_mul(scope.factor)
                    .ok_or_else(overflow)?,
            ))),
            Literal::Decimal(lit) => Ok(LinearVal::Num(Affine::constant(
                decimal_mantissa(&lit.0, scope.scale)
                    .ok_or_else(|| "decimal constant is outside common scale".to_owned())?,
            ))),
            Literal::Enum(label) => Ok(LinearVal::Label(Affine::constant(
                scope
                    .labels
                    .code(label)
                    .ok_or_else(|| "unknown enum label in CoreProgram".to_owned())?,
            ))),
            Literal::Date(text) => Ok(LinearVal::Date(Affine::constant(
                date_number(text)
                    .ok_or_else(|| "invalid date constant in CoreProgram".to_owned())?,
            ))),
            Literal::Text(_) | Literal::None => {
                Err("unsupported constant in CoreProgram".to_owned())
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
                (UnOp::Neg, LinearVal::Bool(_) | LinearVal::Label(_) | LinearVal::Date(_)) => {
                    Err("expected a number".to_owned())
                }
                (UnOp::Not, LinearVal::Num(_) | LinearVal::Label(_) | LinearVal::Date(_)) => {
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
                        (LinearVal::Label(_), LinearVal::Label(_))
                            if !matches!(cmp, Compare::Eq | Compare::Ne) =>
                        {
                            Err("ordering of enum labels".to_owned())
                        }
                        (LinearVal::Num(l), LinearVal::Num(r))
                        | (LinearVal::Label(l), LinearVal::Label(r))
                        | (LinearVal::Date(l), LinearVal::Date(r)) => {
                            let diff = l.add_scaled(r, -1)?;
                            Ok(LinearVal::Bool(
                                dag.push(BoolExpr::NumCmp { op: cmp, diff }),
                            ))
                        }
                        (LinearVal::Bool(l), LinearVal::Bool(r)) => match cmp {
                            Compare::Eq | Compare::Ne => Ok(LinearVal::Bool(dag.bool_eq(
                                *l,
                                *r,
                                matches!(cmp, Compare::Eq),
                            ))),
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
                BinOp::Mul => match (left, right) {
                    (LinearVal::Num(l), LinearVal::Num(r)) if l.terms.is_empty() => {
                        let factor = unscaled_const(l.constant, scope.factor)?;
                        Ok(LinearVal::Num(r.scale(factor)?))
                    }
                    (LinearVal::Num(l), LinearVal::Num(r)) if r.terms.is_empty() => {
                        let factor = unscaled_const(r.constant, scope.factor)?;
                        Ok(LinearVal::Num(l.scale(factor)?))
                    }
                    _ => Err("nonlinear multiplication in linear CoreProgram fragment".to_owned()),
                },
                BinOp::Min | BinOp::Max | BinOp::TryMul | BinOp::NearestQuotients => {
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
        | Op::ListQuery { .. }
        | Op::Fold { .. }
        | Op::AgreeBy { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => Err("unsupported CoreProgram op in linear fragment".to_owned()),
    }
}

fn unscaled_const(value: i128, factor: i128) -> Result<i128, String> {
    if factor == 1 {
        return Ok(value);
    }
    if value.checked_rem(factor) == Some(0) {
        value.checked_div(factor).ok_or_else(overflow)
    } else {
        Err("fractional constant multiplication in linear CoreProgram fragment".to_owned())
    }
}

const MAX_LINEAR_BINDINGS: usize = 256;

fn lower_core_to_dag(core: &AdmittedCore) -> Result<(Scope, LinearDag, usize), String> {
    let program = core.program();
    if program.body.lets.len() > MAX_LINEAR_BINDINGS
        || program.params.len() > MAX_LINEAR_BINDINGS
        || !matches!(core.totality(), norn_core::Totality::Total)
    {
        return Err("fallible program or linear DAG budget exceeded".to_owned());
    }
    let labels = Labels::of(program)?;
    let mut domains = Vec::with_capacity(program.params.len());
    let mut common_scale: Option<u8> = None;
    for param in program.params.iter() {
        let domain = param_domain(&param.ty, &labels)
            .ok_or_else(|| format!("parameter `{}` is outside the linear fragment", param.name))?;
        if matches!(domain.kind, ParamKind::Int | ParamKind::Decimal) {
            if common_scale.is_some_and(|seen| seen != domain.scale) {
                return Err("mixed decimal scales in CoreProgram parameters".to_owned());
            }
            common_scale = Some(domain.scale);
        }
        domains.push(domain);
    }
    let scale = common_scale.unwrap_or(0);
    let scope = Scope {
        domains,
        labels,
        scale,
        factor: 10_i128.checked_pow(u32::from(scale)).ok_or_else(overflow)?,
    };
    let mut dag = LinearDag::new();
    let root = branches::lower(&program.body, &scope, &mut dag)?;
    Ok((scope, dag, root))
}

pub(crate) fn lowers(core: &AdmittedCore, fuel: &mut TurnFuel) -> bool {
    lower_core_to_dag(core)
        .is_ok_and(|(_, dag, root)| dag.dnf_memo(root, true, &mut BTreeMap::new(), fuel).is_ok())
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

#[must_use]
pub fn prove_core_program(
    core: &AdmittedCore,
    context: &GoalContext,
    budget: &CertBudget,
) -> CoreProofOutcome {
    prove_core_program_metered(
        core,
        (context, budget),
        None,
        &mut BTreeSet::new(),
        &mut TurnFuel::new(LAW_FUEL),
    )
}

pub(crate) fn prove_core_program_metered(
    core: &AdmittedCore,
    (context, budget): (&GoalContext, &CertBudget),
    mut solver: Option<&mut dyn Solver>,
    expected: &mut BTreeSet<[u8; 32]>,
    fuel: &mut TurnFuel,
) -> CoreProofOutcome {
    let (scope, dag, root_id) = match lower_core_to_dag(core) {
        Ok(lowered) => lowered,
        Err(reason) => return CoreProofOutcome::Unknown(reason),
    };
    let domains = &scope.domains;
    let n = domains.len();
    let Ok(variables) = u32::try_from(n) else {
        return CoreProofOutcome::Unknown("parameter count exceeds u32".to_owned());
    };
    let mut memo = BTreeMap::new();
    let dnf = match dag.dnf_memo(root_id, true, &mut memo, fuel) {
        Ok(dnf) => dnf,
        Err(reason) => return CoreProofOutcome::Unknown(reason),
    };
    let Ok((domain_affines, bounds)) = domain_constraints(domains) else {
        return CoreProofOutcome::Unknown(overflow());
    };
    let mut certificates = Vec::with_capacity(dnf.len());
    let mut work = 500_000_u64;
    for mut branch in dnf {
        branch.extend(domain_affines.iter().cloned());
        if let Err(reason) = charge(fuel, branch.len().saturating_mul(n.saturating_add(1))) {
            return CoreProofOutcome::Unknown(reason);
        }
        let Some(rows) = branch
            .iter()
            .map(|affine| affine_to_inequality(affine, n))
            .collect::<Option<Vec<_>>>()
        else {
            return CoreProofOutcome::Unknown(
                "linear constraint exceeds i64 certificate range".to_owned(),
            );
        };
        let goal = context.linear_goal(variables, &rows);
        expected.insert(goal.canonical_goal_hash());
        match certify_goal(&goal, variables, &rows, budget) {
            Ok(verified) => {
                if let Some(oracle) = solver.as_deref_mut()
                    && !agrees(oracle, variables, &rows)
                {
                    return CoreProofOutcome::Unknown(
                        "linear solver did not confirm infeasibility".into(),
                    );
                }
                certificates.push(verified);
            }
            Err(FarkasFailure::NoCertificate) => {
                if let Some(raw) = extract_integer_witness(&branch, n, &bounds, &mut work)
                    && let Some(model) = model_values(&raw, domains, &scope.labels)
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

type DomainConstraints = (Vec<Affine>, Vec<(i128, i128)>);

fn domain_constraints(domains: &[ParamDomain]) -> Result<DomainConstraints, String> {
    let n = domains.len();
    let mut domain_affines = Vec::with_capacity(n.saturating_mul(2));
    let mut bounds = Vec::with_capacity(n);
    for (slot, dom) in domains.iter().enumerate() {
        bounds.push((dom.lo, dom.hi));
        domain_affines.push(Affine {
            constant: dom.lo,
            terms: BTreeMap::from([(slot, -1)]),
        });
        let Some(neg_hi) = dom.hi.checked_neg() else {
            return Err(overflow());
        };
        domain_affines.push(Affine {
            constant: neg_hi,
            terms: BTreeMap::from([(slot, 1)]),
        });
    }

    Ok((domain_affines, bounds))
}

fn agrees(solver: &mut dyn Solver, variables: u32, rows: &[LinearInequality]) -> bool {
    let mut script = String::from("(set-logic QF_LIA)\n");
    for slot in 0..variables {
        if writeln!(script, "(declare-const x{slot} Int)").is_err() {
            return false;
        }
    }
    for row in rows {
        let mut terms = vec![integer(row.constant)];
        for (slot, &coefficient) in row.coefficients.iter().enumerate() {
            if coefficient != 0 {
                terms.push(format!("(* {} x{slot})", integer(coefficient)));
            }
        }
        let sum = if terms.len() == 1 {
            integer(row.constant)
        } else {
            format!("(+ {})", terms.join(" "))
        };
        if writeln!(script, "(assert (>= {sum} 0))").is_err() {
            return false;
        }
    }
    script.push_str("(check-sat)\n");
    solver
        .run(&script)
        .is_ok_and(|answer| answer.trim() == "unsat")
}

fn integer(value: i64) -> String {
    if value < 0 {
        format!("(- {})", value.unsigned_abs())
    } else {
        value.to_string()
    }
}

pub(crate) fn certify_core(
    core: &AdmittedCore,
    mut site: LawSite,
    solver: &mut dyn Solver,
) -> Option<LawCertificate> {
    let budget = CertBudget::default();
    let version = (site.semantics_version, site.arithmetic_scale);
    let context = GoalContext::for_site(&site, version.0, version.1);
    let mut expected = BTreeSet::new();
    let mut fuel = TurnFuel::new(LAW_FUEL);
    let outcome = prove_core_program_metered(
        core,
        (&context, &budget),
        Some(solver),
        &mut expected,
        &mut fuel,
    );
    let CoreProofOutcome::Proved { mut certificates } = outcome else {
        return None;
    };
    let (scope, dag, root) = lower_core_to_dag(core).ok()?;
    let domains = &scope.domains;
    let positive = dag
        .dnf_memo(root, false, &mut BTreeMap::new(), &mut fuel)
        .ok()?;
    if let [conjunction] = positive.as_slice()
        && !conjunction.is_empty()
    {
        let width = domains.len();
        let lower = |row| affine_to_inequality(row, width);
        let conjuncts = conjunction.iter().map(lower).collect::<Option<Vec<_>>>()?;
        let (bounds, _) = domain_constraints(domains).ok()?;
        let init = bounds.iter().map(lower).collect::<Option<Vec<_>>>()?;
        let arbitrary_post = init
            .iter()
            .map(|row| LinearInequality {
                coefficients: std::iter::repeat_n(0, width)
                    .chain(row.coefficients.iter().copied())
                    .collect(),
                constant: row.constant,
            })
            .collect();
        let system = LinearSystem {
            variables: u32::try_from(width).ok()?,
            init,
            writers: vec![arbitrary_post],
        };
        let law = LinearLaw {
            site: site.clone(),
            conjuncts,
        };
        let induction = certify_law(&system, &law, &law.conjuncts, version, &budget).ok()?;
        expected.extend(&induction.site().expected_goals);
        certificates.extend_from_slice(induction.certificates());
    }
    if site.expected_goals.is_empty() {
        site.expected_goals = expected;
    } else if site.expected_goals != expected {
        return None;
    }
    LawCertificate::seal(site, certificates)
}
