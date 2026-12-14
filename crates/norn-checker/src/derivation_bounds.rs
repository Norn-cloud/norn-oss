//! Author-declared bounds on pure integer derivations.
//!
//! A `RuleIR` v3 rule with an integer output may declare
//! `bound: Norn.bounded(lo, hi)` or `Norn.nonNegative()`
//! ([`DerivationBound`]). `norn check` discharges it in Ring 0, with no
//! external solver, and reports one honest verdict:
//!
//! - [`BoundVerdict::Proved`]: every result lies within the bound, shown by
//!   `norn-core`'s interval analysis of a total program, by the relational
//!   octagon ([`OctagonDomain`]) over its straight-line integer bindings, or
//!   by evaluating every input of a finite domain (`exhaustive-finite`).
//! - [`BoundVerdict::Refuted`]: only with parameters and a read snapshot that
//!   [`replay`] runs through the real `norn-core` evaluator to an integer
//!   outside the bound. A `Norn.rule` body reads its inputs through the
//!   `input` alias, so the search covers reads as well as parameters.
//! - [`BoundVerdict::Unknown`]: anything else. Unknown fails closed: the
//!   bound is reported unproved and is never promoted to proved.
//!
//! Runtime checks stay on by default. Only a proved bound carries the
//! program's [`ElisionCertificate`], which lets
//! [`norn_core::eval_elided`] skip exactly the range checks admission proved;
//! no other verdict carries one, so every check stays enforced.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use norn_core::{Abs, AdmittedCore, EvalExit, Totality, ValidatedInputs, Value, eval};
use norn_ir::DiagnosticSeverity;
use norn_ir::v2::core::{
    BinOp, DerivationBound, ElisionCertificate, Literal, Op, ReadPath, RulePayloadV3, UnOp,
};
use norn_ir::v2::idx::{Idx, ValueId};
use norn_ir::v2::ty::CoreType;
use serde_json::Value as Json;

use crate::formal::{OctagonConstraint, OctagonDomain, VarId};
use crate::ifc::v2::admission::ProgramFacts;
use crate::v2_ext::{SLOT, array, at, codes::CORE_ADMIT, decode, env_of};
use crate::{Diagnostic, DiagnosticCode, DiagnosticRemediation, RemediationHint, Span};

/// A derivation returns a value outside its declared bound on a
/// counterexample the real evaluator replays.
pub const BOUND_REFUTED: &str = "v2.bound.refuted";
/// A derivation's declared bound is neither proved nor refuted.
pub const BOUND_UNKNOWN: &str = "v2.bound.unknown";

/// The most integer bindings the octagon relates; its closure is cubic.
const MAX_TRACKED: usize = 24;
/// The most inputs one counterexample search evaluates.
const MAX_CASES: u64 = 4096;
/// An integer parameter spanning fewer values than this is enumerated whole.
const MAX_ENUMERATED: i128 = 256;

/// How a proved bound was discharged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundMethod {
    /// `norn-core`'s interval analysis of a total program's result.
    Interval,
    /// The relational octagon over a total program's integer bindings.
    Octagon,
    /// Every input of a finite domain returned in range.
    ExhaustiveFinite { cases: u64 },
}

/// The verdict on one declared bound.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundVerdict {
    /// Every result lies in `lo..=hi`, a range within the bound.
    Proved {
        lo: i64,
        hi: i64,
        method: BoundMethod,
        certificate: ElisionCertificate,
    },
    /// The real evaluator returns `result`, outside the bound, on these
    /// parameters (in parameter order) and this read snapshot.
    Refuted {
        params: Vec<Value>,
        reads: BTreeMap<ReadPath, Value>,
        result: i64,
    },
    /// Neither proved nor refuted: the bound is not established.
    Unknown { reason: String },
}

/// Check `bound` against the result of `core`.
#[must_use]
pub fn check_bound(core: &AdmittedCore, bound: DerivationBound) -> BoundVerdict {
    let (lo, hi) = bound.interval();
    let &Abs::Int {
        lo: range_lo,
        hi: range_hi,
    } = core.range()
    else {
        return unknown("the derivation's result is not an integer");
    };
    if lo > hi {
        return unknown("the bound is an empty range");
    }
    let proved = |(lo, hi): (i64, i64), method| BoundVerdict::Proved {
        lo,
        hi,
        method,
        certificate: core.elision_certificate(),
    };
    let within = |(a, b): (i64, i64)| lo <= a && b <= hi;
    let total = core.totality() == Totality::Total;
    if total && within((range_lo, range_hi)) {
        return proved((range_lo, range_hi), BoundMethod::Interval);
    }
    if total && let Some(range) = octagon_range(core).filter(|range| within(*range)) {
        return proved(range, BoundMethod::Octagon);
    }
    match search(core, (lo, hi)) {
        Search::Witness((params, reads), result)
            if replay(core, &params, &reads) == Some(Value::Int(result))
                && !(lo..=hi).contains(&result) =>
        {
            BoundVerdict::Refuted {
                params,
                reads,
                result,
            }
        }
        Search::Witness(..) => unknown("the counterexample did not replay"),
        Search::Exhausted { cases, range } => {
            proved(range, BoundMethod::ExhaustiveFinite { cases })
        }
        Search::Inconclusive(reason) if total => unknown(reason),
        Search::Inconclusive(reason) => unknown(&format!(
            "{reason}, and the derivation is not total: it may trap or exceed its fuel"
        )),
    }
}

/// Admit every `Norn.rule` derivation of one `norn.v2/1.0.0` extension that
/// declares a bound, and report each bound it does not prove.
#[must_use]
pub fn check(artifact_id: &str, ext: &Json) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (index, definition) in array(at(ext, "/definitions")).iter().enumerate() {
        let rule = at(definition, "/rule");
        if at(rule, "/bound").is_null() {
            continue;
        }
        let pointer = format!("{SLOT}/definitions/{index}/rule");
        let reported = match decode(rule).and_then(|payload| admitted(payload, rule)) {
            Ok((payload, facts)) => finding(&payload, &facts),
            Err(message) => Some((CORE_ADMIT, message)),
        };
        if let Some((code, message)) = reported {
            let span = if code == CORE_ADMIT {
                pointer
            } else {
                format!("{pointer}/bound")
            };
            let severity = crate::codes::lookup(code)
                .map_or(DiagnosticSeverity::Error, |entry| entry.severity.clone());
            out.push(Diagnostic {
                code: DiagnosticCode::new(code),
                severity,
                message,
                span: Some(Span::pointer(span)),
                artifact_id: Some(artifact_id.to_owned()),
                remediation: RemediationHint::Suggested(DiagnosticRemediation::FixDefinition),
                witness: None,
            });
        }
    }
    out
}

fn admitted(payload: RulePayloadV3, rule: &Json) -> Result<(RulePayloadV3, ProgramFacts), String> {
    match ProgramFacts::admit_rule(&payload, &env_of(rule)) {
        Ok(facts) => Ok((payload, facts)),
        Err(refusal) => Err(format!("{}: {refusal}", payload.rule_id)),
    }
}

/// The code and message of a declared bound `facts` does not prove.
fn finding(payload: &RulePayloadV3, facts: &ProgramFacts) -> Option<(&'static str, String)> {
    let bound = payload.bound?;
    let (lo, hi) = bound.interval();
    let rule_id = &payload.rule_id;
    match check_bound(facts.admitted(), bound) {
        BoundVerdict::Proved { .. } => None,
        BoundVerdict::Refuted {
            params,
            reads,
            result,
        } => {
            let names = facts.admitted().program().params.iter();
            let inputs: Vec<String> = names
                .map(|param| param.name.clone())
                .zip(&params)
                .chain(reads.iter().map(|(path, value)| (path_name(path), value)))
                .map(|(name, value)| format!("{name} = {}", shown(value)))
                .collect();
            let inputs = inputs.join(", ");
            Some((
                BOUND_REFUTED,
                format!("{rule_id}: returns {result}, outside {lo}..={hi}, on {inputs}"),
            ))
        }
        BoundVerdict::Unknown { reason } => Some((
            BOUND_UNKNOWN,
            format!(
                "{rule_id}: bound {lo}..={hi} is not proved ({reason}); declare a narrower output or simplify the body"
            ),
        )),
    }
}

/// Evaluate `core` on `params` and the `reads` snapshot through the real
/// `norn-core` evaluator: `Some(result)` when it returns a value.
#[must_use]
pub fn replay(
    core: &AdmittedCore,
    params: &[Value],
    reads: &BTreeMap<ReadPath, Value>,
) -> Option<Value> {
    let inputs = ValidatedInputs::new(core, params.to_vec(), reads.clone()).ok()?;
    match eval(core, &inputs).ok()?.exit {
        EvalExit::Value(value) => Some(value),
        EvalExit::Trap(_) | EvalExit::OutOfFuel => None,
    }
}

/// `value` as a counterexample message shows it.
fn shown(value: &Value) -> String {
    match value {
        Value::Bool(flag) => flag.to_string(),
        Value::Int(number) => number.to_string(),
        Value::Text(text) => format!("{text:?}"),
        Value::None => "none".to_owned(),
        Value::Some(inner) => shown(inner),
        Value::Dec(_)
        | Value::Date(_)
        | Value::Instant(_)
        | Value::Duration(_)
        | Value::List(_)
        | Value::Record(_)
        | Value::Json(_) => format!("{value:?}"),
    }
}

/// `path` as `alias.hop.property`.
fn path_name(path: &ReadPath) -> String {
    let hops = path.hops.iter().map(norn_ir::LinkId::as_str);
    std::iter::once(path.alias.as_str())
        .chain(hops)
        .chain(std::iter::once(path.property.as_str()))
        .collect::<Vec<_>>()
        .join(".")
}

fn unknown(reason: &str) -> BoundVerdict {
    BoundVerdict::Unknown {
        reason: reason.to_owned(),
    }
}

/// The result interval the octagon proves for a total program: each
/// top-level integer binding at its declared range, related to its operands
/// by constants, negation, `+`, `-`, `min`, `max` and declassification.
fn octagon_range(core: &AdmittedCore) -> Option<(i64, i64)> {
    let program = core.program();
    let mut domain = OctagonDomain::new();
    let mut vars: BTreeMap<ValueId, VarId> = BTreeMap::new();
    for binding in &program.body.lets {
        let CoreType::Int(range) = &binding.ty else {
            continue;
        };
        if vars.len() >= MAX_TRACKED {
            return None;
        }
        let z = domain.intern_var(&binding.id.raw().to_string()).ok()?;
        let mut facts = vec![lower(z)(range.lo.into()), upper(z)(range.hi.into())];
        facts.extend(relations(&domain, &vars, z, &binding.op));
        for fact in facts {
            domain.add_constraint(fact).ok()?;
        }
        vars.insert(binding.id, z);
    }
    let result = *vars.get(&program.body.result)?;
    if !domain.is_satisfiable() {
        return None;
    }
    let lo = i64::try_from(domain.lower_bound(result)?).ok()?;
    let hi = i64::try_from(domain.upper_bound(result)?).ok()?;
    Some((lo, hi))
}

/// What `z = op` adds to the octagon over the already-tracked bindings.
fn relations(
    domain: &OctagonDomain,
    vars: &BTreeMap<ValueId, VarId>,
    z: VarId,
    op: &Op,
) -> Vec<OctagonConstraint> {
    let var = |id: &ValueId| vars.get(id).copied();
    match op {
        Op::Const {
            value: Literal::Int(value),
        } => {
            let bound = i128::from(*value);
            vec![lower(z)(bound), upper(z)(bound)]
        }
        Op::Un {
            fun: UnOp::Neg,
            arg,
        } => var(arg).map_or_else(Vec::new, |x| vec![sum(z, x)(0), neg_sum(z, x)(0)]),
        Op::Declassify { value, .. } | Op::Endorse { value, .. } => {
            var(value).map_or_else(Vec::new, |x| vec![diff(z, x)(0), diff(x, z)(0)])
        }
        Op::Bin { fun, lhs, rhs } => match (var(lhs), var(rhs)) {
            (Some(x), Some(y)) => binary(domain, *fun, z, (x, y)),
            (None, _) | (Some(_), None) => Vec::new(),
        },
        Op::Const { .. }
        | Op::Param { .. }
        | Op::Read { .. }
        | Op::Exists { .. }
        | Op::Un { .. }
        | Op::Div { .. }
        | Op::ScaledBinary { .. }
        | Op::Tally { .. }
        | Op::DateAddMonths { .. }
        | Op::IntervalsOverlap { .. }
        | Op::StartsWith { .. }
        | Op::Take { .. }
        | Op::Tokens { .. }
        | Op::DaysBetween { .. }
        | Op::SecondsBetween { .. }
        | Op::AddDays { .. }
        | Op::AddSeconds { .. }
        | Op::ResolveLocalTimestamp { .. }
        | Op::If { .. }
        | Op::Match { .. }
        | Op::Fold { .. }
        | Op::Unwrap { .. }
        | Op::Record { .. }
        | Op::List { .. }
        | Op::ListConcat { .. }
        | Op::Field { .. }
        | Op::ReadSetting { .. } => Vec::new(),
    }
}

/// `z = x fun y` as octagonal facts: the pair's exact closed bounds and the
/// differences `z - x`, `z - y` each operand's range fixes.
fn binary(
    domain: &OctagonDomain,
    fun: BinOp,
    z: VarId,
    (x, y): (VarId, VarId),
) -> Vec<OctagonConstraint> {
    let lb = |var| domain.lower_bound(var);
    let ub = |var| domain.upper_bound(var);
    let neg = |bound: Option<i128>| bound.and_then(i128::checked_neg);
    let mut facts = Vec::new();
    let mut add = |bound: Option<i128>, fact: &dyn Fn(i128) -> OctagonConstraint| {
        facts.extend(bound.map(fact));
    };
    match fun {
        BinOp::Add => {
            add(domain.sum_upper_bound(x, y), &upper(z));
            add(neg(domain.neg_sum_upper_bound(x, y)), &lower(z));
            for (operand, other) in [(x, y), (y, x)] {
                add(ub(other), &diff(z, operand));
                add(neg(lb(other)), &diff(operand, z));
            }
        }
        BinOp::Sub => {
            add(domain.difference_upper_bound(x, y), &upper(z));
            add(neg(domain.difference_upper_bound(y, x)), &lower(z));
            add(neg(lb(y)), &diff(z, x));
            add(ub(y), &diff(x, z));
            add(ub(x), &sum(z, y));
            add(neg(lb(x)), &neg_sum(z, y));
        }
        BinOp::Min => {
            add(Some(0), &diff(z, x));
            add(Some(0), &diff(z, y));
            add(
                lb(x).zip(lb(y)).map(|(left, right)| left.min(right)),
                &lower(z),
            );
        }
        BinOp::Max => {
            add(Some(0), &diff(x, z));
            add(Some(0), &diff(y, z));
            add(
                ub(x).zip(ub(y)).map(|(left, right)| left.max(right)),
                &upper(z),
            );
        }
        BinOp::TryMul
        | BinOp::NearestQuotients
        | BinOp::Mul
        | BinOp::Eq
        | BinOp::Ne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge
        | BinOp::And
        | BinOp::Or => {}
    }
    facts
}

/// `var <= bound`.
fn upper(var: VarId) -> impl Fn(i128) -> OctagonConstraint {
    move |bound| OctagonConstraint::UpperBound { var, bound }
}

/// `var >= bound`.
fn lower(var: VarId) -> impl Fn(i128) -> OctagonConstraint {
    move |bound| OctagonConstraint::LowerBound { var, bound }
}

/// `lhs - rhs <= bound`.
fn diff(lhs: VarId, rhs: VarId) -> impl Fn(i128) -> OctagonConstraint {
    move |bound| OctagonConstraint::DiffLe { lhs, rhs, bound }
}

/// `lhs + rhs <= bound`.
fn sum(lhs: VarId, rhs: VarId) -> impl Fn(i128) -> OctagonConstraint {
    move |bound| OctagonConstraint::SumLe { lhs, rhs, bound }
}

/// `-lhs - rhs <= bound`.
fn neg_sum(lhs: VarId, rhs: VarId) -> impl Fn(i128) -> OctagonConstraint {
    move |bound| OctagonConstraint::NegSumLe { lhs, rhs, bound }
}

/// Why a search that met no value outside the bound proves nothing.
const NO_VALUE: &str = "the derivation returns no value on some input searched";
const TOO_WIDE: &str =
    "no input searched leaves the bound, but the domain is too wide to enumerate";

/// One searched input: parameters in order, and a read snapshot.
type Case = (Vec<Value>, BTreeMap<ReadPath, Value>);

/// The outcome of one counterexample search.
enum Search {
    /// An input on which the evaluator returned this integer outside the bound.
    Witness(Case, i64),
    /// Every input of a finite domain returned an integer within the bound,
    /// together spanning `range`.
    Exhausted { cases: u64, range: (i64, i64) },
    /// No witness among the inputs tried.
    Inconclusive(&'static str),
}

/// Search the parameters and typed reads for a result outside `lo..=hi`:
/// whole finite domains, and the corners of wide integer ranges, up to
/// [`MAX_CASES`]. An optional read is searched absent and present. The domain
/// is whole only without settings, presence checks or undeclared aliases,
/// whose inputs the search does not vary.
fn search(core: &AdmittedCore, (lo, hi): (i64, i64)) -> Search {
    let prefetch = &core.footprints().prefetch;
    let mut whole = core.settings().is_empty()
        && prefetch.whole_aliases.is_empty()
        && prefetch
            .by_source
            .values()
            .all(|footprint| footprint.exists.is_empty());
    let params = core.program().params.iter().map(|param| (&param.ty, None));
    let reads = core.read_types().iter().map(|(path, ty)| (ty, Some(path)));
    let (mut slots, mut columns) = (Vec::new(), Vec::new());
    for (ty, slot) in params.chain(reads) {
        let Some((values, all)) = candidates(ty) else {
            return Search::Inconclusive("an input type is outside the finite search");
        };
        whole &= all;
        let column: Vec<Option<Value>> = values
            .into_iter()
            .map(|value| match (slot, value) {
                (Some(_), Value::None) => None,
                (Some(_), Value::Some(inner)) => Some(*inner),
                (_, value) => Some(value),
            })
            .collect();
        slots.push(slot);
        columns.push(column);
    }
    let mut odometer = vec![0_usize; columns.len()];
    let (mut cases, mut seen, mut silent) = (0_u64, None::<(i64, i64)>, false);
    loop {
        if cases >= MAX_CASES {
            whole = false;
            break;
        }
        cases = cases.saturating_add(1);
        let mut model: Case = (Vec::new(), BTreeMap::new());
        for ((slot, column), index) in slots.iter().zip(&columns).zip(&odometer) {
            match (slot, column.get(*index).cloned().flatten()) {
                (None, Some(value)) => model.0.push(value),
                (Some(path), Some(value)) => {
                    model.1.insert((*path).clone(), value);
                }
                (_, None) => {}
            }
        }
        match replay(core, &model.0, &model.1) {
            Some(Value::Int(result)) if !RangeInclusive::contains(&(lo..=hi), &result) => {
                return Search::Witness(model, result);
            }
            Some(Value::Int(result)) => {
                seen = Some(seen.map_or((result, result), |(a, b)| (a.min(result), b.max(result))));
            }
            Some(_) | None => silent = true,
        }
        if !advance(&mut odometer, &columns) {
            break;
        }
    }
    match seen {
        Some(range) if whole && !silent => Search::Exhausted { cases, range },
        Some(_) | None if silent => Search::Inconclusive(NO_VALUE),
        Some(_) | None => Search::Inconclusive(TOO_WIDE),
    }
}

/// Step the mixed-radix `odometer` over `columns`; `false` once it wraps.
fn advance<T>(odometer: &mut [usize], columns: &[Vec<T>]) -> bool {
    for (digit, column) in odometer.iter_mut().zip(columns) {
        *digit = digit.saturating_add(1);
        if *digit < column.len() {
            return true;
        }
        *digit = 0;
    }
    false
}

/// The values a parameter of `ty` is searched over, and whether they are
/// every value it admits.
fn candidates(ty: &CoreType) -> Option<(Vec<Value>, bool)> {
    match ty {
        CoreType::Bool => Some((vec![Value::Bool(false), Value::Bool(true)], true)),
        CoreType::Int(range) => {
            let (lo, hi) = (i128::from(range.lo), i128::from(range.hi));
            if hi.saturating_sub(lo) < MAX_ENUMERATED {
                return Some(((range.lo..=range.hi).map(Value::Int).collect(), true));
            }
            let mut corners: Vec<i64> =
                [lo, lo.saturating_add(1), -1, 0, 1, hi.saturating_sub(1), hi]
                    .into_iter()
                    .filter(|value| RangeInclusive::contains(&(lo..=hi), value))
                    .filter_map(|value| i64::try_from(value).ok())
                    .collect();
            corners.sort_unstable();
            corners.dedup();
            Some((corners.into_iter().map(Value::Int).collect(), false))
        }
        CoreType::Enum { values } => {
            Some((values.iter().cloned().map(Value::Text).collect(), true))
        }
        CoreType::Option { inner } => {
            let (values, all) = candidates(inner)?;
            let present = values.into_iter().map(|value| Value::Some(Box::new(value)));
            Some((std::iter::once(Value::None).chain(present).collect(), all))
        }
        CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}
