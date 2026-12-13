//! AGREEMENT-1: the checker's symbolic model of an expression gives the value the real
//! evaluator gives.
//!
//! The model is the one the translation queries are built from: `finite::expression`
//! holds every decimal as an integer coefficient at one scale, and
//! [`transition::affine`] reads the result as additive arithmetic. A predicate is a
//! conjunction of comparisons; anything else has no model and stays visible as a reason.
//!
//! Inputs come from a `Solver` when the caller has one: an input making the model true,
//! one making it false, and inputs on each side of every comparison's boundary. Without a
//! solver they come from a finite enumeration around the model's constants. Inputs at the
//! edge of the evaluator's 96-bit decimal range are always added, because the model
//! assumes unbounded decimals: there the evaluator must give the exact value or refuse.
//!
//! Core inputs run through the admitted program. Other inputs run through
//! `norn_expr::Expression`, plain and exact (VAL-EXACT-1). Inside
//! the engine range both must equal the model; beyond it the exact evaluator, the one the
//! runtime uses for decimal reads, must equal the model or refuse. Any other answer is a
//! `Mismatch`. No answer here is a proof: agreement checks the model, not the rule.

use super::finite;
use super::transition::{self, Affine};
use norn_expr::{Evaluation, EvaluationBudget, ExprError, Expression, Number, Value};
use std::collections::{BTreeMap, BTreeSet};

mod rules;
mod typed;
pub use rules::{
    Rule, RuleEnforcement, RuleKind, RuleProtection, Verdict, fields, rules,
    rules_with_base_and_pin_findings, rules_with_pin_findings, verdict, verdict_with,
};
pub use typed::RuleExpression;
pub(super) use typed::{core_comparisons, operand};

/// The largest decimal coefficient the evaluator holds: `2^96 - 1`.
pub const ENGINE_LIMIT: i128 = 79_228_162_514_264_337_593_543_950_335;
/// The largest value of an integer property.
pub const INTEGER_LIMIT: i128 = 9_223_372_036_854_775_807;
/// Solver-chosen inputs stay within this many scaled units, inside the engine range.
const SOLVER_BOUND: i128 = 1_000_000_000_000_000_000;
/// Inputs enumerated for one expression without a solver.
const MAX_POINTS: usize = 4_096;
/// Fields one modelled expression may read.
const MAX_SYMBOLS: usize = 16;

/// The value contract of one field an expression reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Field {
    /// Fraction digits every value is held at.
    pub scale: u32,
    /// The largest magnitude a value may have, in scaled units.
    pub limit: i128,
}

impl Field {
    /// A decimal property at `scale`: any coefficient the engine holds.
    #[must_use]
    pub const fn decimal(scale: u32) -> Self {
        Self {
            scale,
            limit: ENGINE_LIMIT,
        }
    }

    /// A signed 64-bit integer property.
    #[must_use]
    pub const fn integer() -> Self {
        Self {
            scale: 0,
            limit: INTEGER_LIMIT,
        }
    }
}

/// A comparison operator of the modelled fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Operator {
    /// `==`
    Eq,
    /// `!=`
    Ne,
    /// `<=`
    Le,
    /// `>=`
    Ge,
    /// `<`
    Lt,
    /// `>`
    Gt,
}

impl Operator {
    /// Longest token first, so `<=` is never read as `<`.
    const ALL: [Self; 6] = [Self::Eq, Self::Ne, Self::Le, Self::Ge, Self::Lt, Self::Gt];

    /// The ZEN and SMT-LIB token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::Eq => "==",
            Self::Ne => "!=",
            Self::Le => "<=",
            Self::Ge => ">=",
            Self::Lt => "<",
            Self::Gt => ">",
        }
    }

    /// Whether `left <op> right` holds.
    #[must_use]
    pub fn holds(self, left: i128, right: i128) -> bool {
        match self {
            Self::Eq => left == right,
            Self::Ne => left != right,
            Self::Le => left <= right,
            Self::Ge => left >= right,
            Self::Lt => left < right,
            Self::Gt => left > right,
        }
    }
}

/// One modelled comparison of two affine sides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// The operator.
    pub operator: Operator,
    /// Left side, in scaled units.
    pub left: Affine,
    /// Right side, in scaled units.
    pub right: Affine,
}

impl Comparison {
    /// The SMT-LIB term the translation queries assert.
    #[must_use]
    pub fn smt(&self) -> String {
        let (left, right) = (smt_number(&self.left), smt_number(&self.right));
        match self.operator {
            Operator::Eq => format!("(= {left} {right})"),
            Operator::Ne => format!("(not (= {left} {right}))"),
            Operator::Le | Operator::Ge | Operator::Lt | Operator::Gt => {
                format!("({} {left} {right})", self.operator.token())
            }
        }
    }
}

/// An SMT-LIB integer literal.
pub(super) fn smt_integer(value: i128) -> String {
    if value < 0 {
        format!("(- {})", value.unsigned_abs())
    } else {
        value.to_string()
    }
}

/// An SMT-LIB sum of an affine value.
pub(super) fn smt_number(value: &Affine) -> String {
    let terms: Vec<_> = value
        .coefficients
        .iter()
        .map(|(symbol, factor)| format!("(* {} {symbol})", smt_integer(*factor)))
        .collect();
    format!("(+ {} 0 {})", smt_integer(value.constant), terms.join(" "))
}

fn strip_outer_parens(mut text: &str) -> &str {
    loop {
        text = text.trim();
        let Some(inner) = text.strip_prefix('(').and_then(|s| s.strip_suffix(')')) else {
            return text;
        };
        let mut depth = 0_usize;
        let mut balanced = true;
        for byte in inner.bytes() {
            if byte == b'(' {
                depth = depth.saturating_add(1);
            } else if byte == b')' {
                if depth == 0 {
                    balanced = false;
                    break;
                }
                depth = depth.saturating_sub(1);
            }
        }
        if balanced && depth == 0 {
            text = inner;
        } else {
            return text;
        }
    }
}

fn split_conjuncts<'a>(text: &'a str, out: &mut Vec<&'a str>) {
    let trimmed = strip_outer_parens(text);
    let bytes = trimmed.as_bytes();
    let needle = b" and ";
    let mut depth = 0_usize;
    let mut start = 0_usize;
    let mut split = false;
    let mut idx = 0_usize;
    while idx < bytes.len() {
        match bytes.get(idx).copied() {
            Some(b'(') => depth = depth.saturating_add(1),
            Some(b')') => depth = depth.saturating_sub(1),
            _ if depth == 0
                && bytes
                    .get(idx..idx.saturating_add(needle.len()))
                    .is_some_and(|slice| slice == needle) =>
            {
                if let Some(piece) = trimmed.get(start..idx) {
                    split_conjuncts(piece, out);
                }
                split = true;
                idx = idx.saturating_add(needle.len());
                start = idx;
                continue;
            }
            _ => {}
        }
        idx = idx.saturating_add(1);
    }
    if split {
        if let Some(tail) = trimmed.get(start..) {
            split_conjuncts(tail, out);
        }
    } else {
        out.push(trimmed);
    }
}

/// Reads normalized scaled text as a conjunction of comparisons.
/// # Errors
/// Any other Boolean shape, or arithmetic outside the affine fragment.
pub(super) fn comparisons(
    scaled: &str,
    symbols: &BTreeSet<String>,
) -> Result<Vec<Comparison>, String> {
    let mut parts = Vec::new();
    split_conjuncts(scaled, &mut parts);
    parts
        .into_iter()
        .map(|part| {
            let clean = strip_outer_parens(part);
            let (operator, left, right) = Operator::ALL
                .into_iter()
                .find_map(|operator| {
                    let (left, right) = clean.split_once(&format!(" {} ", operator.token()))?;
                    Some((operator, left, right))
                })
                .ok_or("predicate is not a conjunction of comparisons")?;
            Ok(Comparison {
                operator,
                left: transition::affine(left, symbols)?,
                right: transition::affine(right, symbols)?,
            })
        })
        .collect()
}

/// What the model says an expression is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    /// A conjunction of comparisons.
    Predicate(Vec<Comparison>),
    /// An additive value, in scaled units.
    Number(Affine),
}

/// The checker's symbolic model of one expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Model {
    /// Exact evaluator input.
    pub source: RuleExpression,
    /// The record the expression reads: `self` or `input`.
    pub root: String,
    /// The common scale of every value.
    pub scale: u32,
    /// Each symbol's field and contract.
    pub symbols: BTreeMap<String, (String, Field)>,
    /// The model itself.
    pub shape: Shape,
}

/// Scaled integer inputs, keyed by symbol.
pub type Point = BTreeMap<String, i128>;

/// A model value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modelled {
    /// A predicate's truth.
    Bool(bool),
    /// A number, in scaled units.
    Number(i128),
}

fn affine_value(affine: &Affine, point: &Point) -> Option<i128> {
    affine
        .coefficients
        .iter()
        .try_fold(affine.constant, |sum, (symbol, factor)| {
            sum.checked_add(factor.checked_mul(*point.get(symbol)?)?)
        })
}

/// The sum of every term's magnitude: no intermediate result exceeds it.
fn affine_magnitude(affine: &Affine, point: &Point) -> i128 {
    affine
        .coefficients
        .iter()
        .fold(affine.constant.saturating_abs(), |sum, (symbol, factor)| {
            let value = point.get(symbol).copied().unwrap_or(0);
            sum.saturating_add(factor.saturating_mul(value).saturating_abs())
        })
}

impl Model {
    fn affines(&self) -> Vec<&Affine> {
        match &self.shape {
            Shape::Number(affine) => vec![affine],
            Shape::Predicate(comparisons) => comparisons
                .iter()
                .flat_map(|comparison| [&comparison.left, &comparison.right])
                .collect(),
        }
    }

    /// The model's value at `point`, or `None` on a missing symbol or `i128` overflow.
    #[must_use]
    pub fn value(&self, point: &Point) -> Option<Modelled> {
        match &self.shape {
            Shape::Number(affine) => affine_value(affine, point).map(Modelled::Number),
            Shape::Predicate(comparisons) => comparisons
                .iter()
                .try_fold(true, |all, comparison| {
                    let left = affine_value(&comparison.left, point)?;
                    let right = affine_value(&comparison.right, point)?;
                    Some(all && comparison.operator.holds(left, right))
                })
                .map(Modelled::Bool),
        }
    }

    /// Whether some intermediate value at `point` may exceed the engine range.
    #[must_use]
    pub fn beyond_engine(&self, point: &Point) -> bool {
        point
            .values()
            .any(|value| value.saturating_abs() > ENGINE_LIMIT)
            || self
                .affines()
                .iter()
                .any(|affine| affine_magnitude(affine, point) > ENGINE_LIMIT)
    }
}

/// The record root and field names `source` reads.
fn reads(source: &str) -> Result<(String, BTreeSet<String>), String> {
    let pattern = regex_lite::Regex::new(r"\b(self|input)\.([A-Za-z_][A-Za-z_0-9]*)")
        .map_err(|_error| "read pattern")?;
    let mut roots = BTreeSet::new();
    let mut names = BTreeSet::new();
    for found in pattern.captures_iter(source) {
        let (Some(root), Some(name)) = (found.get(1), found.get(2)) else {
            return Err("read pattern".into());
        };
        roots.insert(root.as_str().to_owned());
        names.insert(name.as_str().to_owned());
    }
    let mut roots = roots.into_iter();
    let root = roots.next().unwrap_or_else(|| "self".to_owned());
    if roots.next().is_some() {
        return Err("an expression reading both self and input is unsupported".into());
    }
    Ok((root, names))
}

/// The scale of a constant expression: its longest exact literal fraction.
fn literal_scale(source: &str) -> Result<u32, String> {
    let pattern =
        regex_lite::Regex::new(r"[0-9]+\.([0-9]+)").map_err(|_error| "literal pattern")?;
    let digits = pattern
        .captures_iter(source)
        .filter_map(|found| found.get(1))
        .map(|fraction| fraction.as_str().trim_end_matches('0').len())
        .max()
        .unwrap_or(0);
    u32::try_from(digits).map_err(|_error| "literal scale".into())
}

/// Lower `source` over typed `fields` into the checker's model.
/// # Errors
/// The reason the expression has no model: an untyped or mixed-scale read, syntax outside
/// the lowering, or a shape that is neither a comparison conjunction nor additive.
pub fn model(source: &str, fields: &BTreeMap<String, Field>) -> Result<Model, String> {
    let (root, names) = reads(source)?;
    if names.len() > MAX_SYMBOLS {
        return Err("expression reads too many fields".into());
    }
    let mut symbols = BTreeMap::new();
    let mut lowering = BTreeMap::new();
    let mut scale = None;
    for (index, name) in names.iter().enumerate() {
        let field = *fields
            .get(name)
            .ok_or("a read field has no numeric contract")?;
        if *scale.get_or_insert(field.scale) != field.scale {
            return Err("mixed scales are unsupported".into());
        }
        let symbol = format!("s{index}");
        lowering.insert(name.clone(), symbol.clone());
        symbols.insert(symbol, (name.clone(), field));
    }
    let scale = match scale {
        Some(scale) => scale,
        None => literal_scale(source)?,
    };
    let scaled = finite::expression(source, &lowering, scale)?;
    let set: BTreeSet<String> = symbols.keys().cloned().collect();
    let predicate = scaled
        .split(' ')
        .any(|token| Operator::ALL.iter().any(|op| op.token() == token));
    let shape = if predicate {
        Shape::Predicate(comparisons(&scaled, &set)?)
    } else {
        Shape::Number(transition::affine(&scaled, &set)?)
    };
    Ok(Model {
        source: RuleExpression::Source(source.to_owned()),
        root,
        scale,
        symbols,
        shape,
    })
}

/// A decision procedure for linear integer arithmetic, such as z3.
pub trait Solver {
    /// Runs a complete SMT-LIB script and returns its standard output.
    /// # Errors
    /// The solver did not run.
    fn run(&mut self, script: &str) -> Result<String, String>;
}

impl<F: FnMut(&str) -> Result<String, String>> Solver for F {
    fn run(&mut self, script: &str) -> Result<String, String> {
        self(script)
    }
}

/// A kind of input every check tries to reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// The predicate holds.
    True,
    /// The predicate does not hold.
    False,
    /// `left - right == offset` for one comparison.
    Boundary {
        /// The comparison's position in the conjunction.
        comparison: usize,
        /// `-1`, `0` or `1`.
        offset: i8,
    },
    /// The number equals `offset`.
    Value {
        /// `-1`, `0` or `1`.
        offset: i8,
    },
}

const OFFSETS: [i8; 3] = [-1, 0, 1];

fn conjunction(comparisons: &[Comparison]) -> String {
    let terms: Vec<_> = comparisons.iter().map(Comparison::smt).collect();
    format!("(and true {})", terms.join(" "))
}

impl Model {
    /// Every target with its SMT-LIB assertion.
    fn targets(&self) -> Vec<(Target, String)> {
        match &self.shape {
            Shape::Number(affine) => OFFSETS
                .iter()
                .map(|offset| {
                    let term = smt_number(affine);
                    let value = smt_integer(i128::from(*offset));
                    (
                        Target::Value { offset: *offset },
                        format!("(= {term} {value})"),
                    )
                })
                .collect(),
            Shape::Predicate(comparisons) => {
                let all = conjunction(comparisons);
                let mut targets = vec![
                    (Target::True, all.clone()),
                    (Target::False, format!("(not {all})")),
                ];
                for (index, comparison) in comparisons.iter().enumerate() {
                    for offset in OFFSETS {
                        let (left, right) =
                            (smt_number(&comparison.left), smt_number(&comparison.right));
                        let value = smt_integer(i128::from(offset));
                        targets.push((
                            Target::Boundary {
                                comparison: index,
                                offset,
                            },
                            format!("(= {left} (+ {right} {value}))"),
                        ));
                    }
                }
                targets
            }
        }
    }

    /// Whether `point` reaches `target` under the model.
    fn reaches(&self, target: Target, point: &Point) -> bool {
        match (target, &self.shape) {
            (Target::True, _) => self.value(point) == Some(Modelled::Bool(true)),
            (Target::False, _) => self.value(point) == Some(Modelled::Bool(false)),
            (Target::Value { offset }, _) => {
                self.value(point) == Some(Modelled::Number(i128::from(offset)))
            }
            (
                Target::Boundary {
                    comparison: index,
                    offset,
                },
                Shape::Predicate(comparisons),
            ) => comparisons.get(index).is_some_and(|comparison| {
                let left = affine_value(&comparison.left, point);
                let right = affine_value(&comparison.right, point);
                left.zip(right)
                    .and_then(|(left, right)| left.checked_sub(right))
                    == Some(i128::from(offset))
            }),
            (Target::Boundary { .. }, Shape::Number(_)) => false,
        }
    }

    /// The SMT-LIB script asking for an input that reaches `assertion`.
    fn script(&self, assertion: &str) -> String {
        let mut lines = vec!["(set-logic QF_LIA)".to_owned()];
        for (symbol, (_, field)) in &self.symbols {
            let bound = field.limit.min(SOLVER_BOUND);
            lines.push(format!("(declare-const {symbol} Int)"));
            lines.push(format!(
                "(assert (<= {} {symbol} {}))",
                smt_integer(0_i128.saturating_sub(bound)),
                smt_integer(bound)
            ));
        }
        lines.push(format!("(assert {assertion})"));
        lines.push("(check-sat)".to_owned());
        let names: Vec<_> = self.symbols.keys().map(String::as_str).collect();
        lines.push(format!("(get-value ({}))", names.join(" ")));
        lines.join("\n")
    }
}

/// `Ok(None)` for `unsat`; the point for `sat`; an error for anything else.
fn parse_point(output: &str, model: &Model) -> Result<Option<Point>, String> {
    let mut lines = output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    match lines.next() {
        Some("unsat") => return Ok(None),
        Some("sat") => {}
        Some(other) => return Err(format!("solver answered {other:?}")),
        None => return Err("solver gave no answer".into()),
    }
    let rest = lines.collect::<Vec<_>>().join(" ");
    let pattern =
        regex_lite::Regex::new(r"\(\s*(s[0-9]+)\s+(?:\(\s*-\s*([0-9]+)\s*\)|([0-9]+))\s*\)")
            .map_err(|_error| "value pattern")?;
    let mut point = Point::new();
    for found in pattern.captures_iter(&rest) {
        let symbol = found.get(1).ok_or("value symbol")?.as_str();
        let (digits, negative) = match (found.get(2), found.get(3)) {
            (Some(digits), _) => (digits.as_str(), true),
            (None, Some(digits)) => (digits.as_str(), false),
            (None, None) => return Err("value digits".into()),
        };
        let magnitude: i128 = digits.parse().map_err(|_error| "value exceeds i128")?;
        let value = if negative {
            magnitude.checked_neg().ok_or("value exceeds i128")?
        } else {
            magnitude
        };
        point.insert(symbol.to_owned(), value);
    }
    if model
        .symbols
        .keys()
        .all(|symbol| point.contains_key(symbol))
    {
        Ok(Some(point))
    } else {
        Err("solver model lacks a symbol".into())
    }
}

impl Model {
    /// Inputs the solver chooses for each target; unknown answers are recorded.
    fn solved<S: Solver + ?Sized>(&self, solver: &mut S, unknown: &mut Vec<String>) -> Vec<Point> {
        if self.symbols.is_empty() {
            return vec![Point::new()];
        }
        let mut points = Vec::new();
        for (target, assertion) in self.targets() {
            match solver
                .run(&self.script(&assertion))
                .and_then(|output| parse_point(&output, self))
            {
                Ok(Some(point)) => points.push(point),
                Ok(None) => {}
                Err(reason) => unknown.push(format!("{target:?}: {reason}")),
            }
        }
        points
    }

    /// Candidate values: zero, one, and every constant's neighbourhood, within `limit`.
    fn candidates(&self, limit: i128) -> BTreeSet<i128> {
        let mut values = BTreeSet::from([-1, 0, 1]);
        for affine in self.affines() {
            for base in [affine.constant, affine.constant.saturating_neg()] {
                for offset in OFFSETS {
                    values.insert(base.saturating_add(i128::from(offset)));
                }
            }
        }
        values.retain(|value| value.saturating_abs() <= limit);
        values
    }

    /// The finite enumeration: the whole product when it fits, else each symbol alone
    /// (the others at zero) and every symbol at once.
    fn enumerated(&self) -> Vec<Point> {
        let product = self
            .symbols
            .iter()
            .try_fold(1_usize, |size, (_, (_, field))| {
                size.checked_mul(self.candidates(field.limit).len())
                    .filter(|size| *size <= MAX_POINTS)
            });
        if product.is_some() {
            let mut points = vec![Point::new()];
            for (symbol, (_, field)) in &self.symbols {
                let values = self.candidates(field.limit);
                points = points
                    .iter()
                    .flat_map(|point| {
                        values.iter().map(move |value| {
                            let mut next = point.clone();
                            next.insert(symbol.clone(), *value);
                            next
                        })
                    })
                    .collect();
            }
            return points;
        }
        let zero: Point = self
            .symbols
            .keys()
            .map(|symbol| (symbol.clone(), 0))
            .collect();
        let mut points = vec![zero.clone()];
        for (symbol, (_, field)) in &self.symbols {
            for value in self.candidates(field.limit) {
                let mut alone = zero.clone();
                alone.insert(symbol.clone(), value);
                points.push(alone);
                let every = self.symbols.keys().map(|other| (other.clone(), value));
                points.push(every.collect());
            }
        }
        points
    }

    /// Range edges: each symbol at its limit alone; every symbol at its limit, and just
    /// past half of it, with one sign or alternating signs, so that a sum or a difference of
    /// two leaves the engine range.
    fn extremes(&self) -> Vec<Point> {
        let zero: Point = self
            .symbols
            .keys()
            .map(|symbol| (symbol.clone(), 0))
            .collect();
        let mut points = Vec::new();
        for half in [false, true] {
            for (even, odd) in [(1_i128, 1_i128), (-1, -1), (1, -1)] {
                let point = self
                    .symbols
                    .iter()
                    .enumerate()
                    .map(|(index, (symbol, (_, field)))| {
                        let edge = if half {
                            field.limit.saturating_div(2).saturating_add(1)
                        } else {
                            field.limit
                        };
                        let sign = if index.is_multiple_of(2) { even } else { odd };
                        (symbol.clone(), edge.saturating_mul(sign))
                    })
                    .collect();
                points.push(point);
            }
        }
        for (symbol, (_, field)) in &self.symbols {
            for sign in [1_i128, -1] {
                let mut alone = zero.clone();
                alone.insert(symbol.clone(), field.limit.saturating_mul(sign));
                points.push(alone);
            }
        }
        points
    }
}

/// An input on which the model and an evaluator answer differently.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// Field values, as decimal text.
    pub input: BTreeMap<String, String>,
    /// `plain`, `exact` or `core`.
    pub evaluator: &'static str,
    /// The model's answer.
    pub model: String,
    /// The evaluator's answer.
    pub answer: String,
}

/// The outcome of checking one model against the evaluator.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// Whether a solver chose the inputs.
    pub solver: bool,
    /// Inputs run through the evaluator.
    pub points: usize,
    /// Inputs on which every required evaluator gave the model's value.
    pub agreed: usize,
    /// Inputs beyond the engine range that the exact evaluator refused.
    pub fail_closed: usize,
    /// Inputs the evaluator cannot represent, and so never receives.
    pub outside: usize,
    /// Targets no evaluated input reached.
    pub uncovered: Vec<Target>,
    /// Solver answers that were neither `sat` nor `unsat`.
    pub unknown: Vec<String>,
    /// Every disagreement.
    pub mismatches: Vec<Mismatch>,
}

impl Report {
    /// No disagreement, and at least one input agreed.
    #[must_use]
    pub fn agrees(&self) -> bool {
        self.mismatches.is_empty() && self.agreed > 0
    }
}

/// `value` at `scale` as exact decimal text, such as `-0.05`.
#[must_use]
pub fn decimal(value: i128, scale: u32) -> String {
    let width = usize::try_from(scale).unwrap_or(0);
    let digits = format!(
        "{:0>pad$}",
        value.unsigned_abs(),
        pad = width.saturating_add(1)
    );
    let sign = if value < 0 { "-" } else { "" };
    match digits.split_at_checked(digits.len().saturating_sub(width)) {
        Some((whole, fraction)) if !fraction.is_empty() => format!("{sign}{whole}.{fraction}"),
        Some(_) | None => format!("{sign}{digits}"),
    }
}

/// `value` at `scale` in the evaluator's canonical form: no trailing fraction zeros.
fn canonical(value: i128, scale: u32) -> String {
    let text = decimal(value, scale);
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

fn answer(result: &Result<Value, ExprError>) -> String {
    match result {
        Ok(Value::Bool(flag)) => flag.to_string(),
        Ok(Value::Number(number)) => number.as_str().to_owned(),
        Ok(other) => format!("{other:?}"),
        Err(error) => format!("refused: {error}"),
    }
}

fn equal(expected: Modelled, scale: u32, result: &Result<Value, ExprError>) -> bool {
    match (expected, result) {
        (Modelled::Bool(flag), Ok(Value::Bool(found))) => flag == *found,
        (Modelled::Number(value), Ok(Value::Number(found))) => {
            canonical(value, scale) == found.as_str()
        }
        (Modelled::Bool(_) | Modelled::Number(_), _) => false,
    }
}

enum Execution {
    Source(Expression),
    Core(Box<norn_core::AdmittedCore>),
}

impl Report {
    /// Runs one input through the selected evaluator and records the outcome.
    fn run(&mut self, model: &Model, execution: &Execution, point: &Point) -> bool {
        let mut record = BTreeMap::new();
        let mut input = BTreeMap::new();
        for (symbol, (field, contract)) in &model.symbols {
            let value = point.get(symbol).copied().unwrap_or(0);
            let text = decimal(value, contract.scale);
            if matches!(execution, Execution::Source(_)) {
                let Ok(number) = text.parse::<Number>() else {
                    self.outside = self.outside.saturating_add(1);
                    return false;
                };
                record.insert(field.clone(), Value::Number(number));
            }
            input.insert(field.clone(), text);
        }
        let Some(expected) = model.value(point) else {
            self.outside = self.outside.saturating_add(1);
            return false;
        };
        let compiled = match execution {
            Execution::Core(core) => return self.run_core(core, input, expected),
            Execution::Source(compiled) => compiled,
        };
        self.points = self.points.saturating_add(1);
        let context = Value::object([(model.root.clone(), Value::Object(record))]);
        let budget = EvaluationBudget::default();
        let exact = compiled
            .evaluate_exact_metered(&context, budget, None)
            .result
            .map(Evaluation::into_value);
        let mut results = vec![("exact", exact)];
        let beyond = model.beyond_engine(point);
        if !beyond {
            let plain = compiled
                .evaluate(&context, budget)
                .map(Evaluation::into_value);
            results.push(("plain", plain));
        }
        let mut agreed = true;
        for (evaluator, result) in results {
            if equal(expected, model.scale, &result) {
                continue;
            }
            agreed = false;
            if beyond && result.is_err() {
                self.fail_closed = self.fail_closed.saturating_add(1);
                continue;
            }
            self.mismatches.push(Mismatch {
                input: input.clone(),
                evaluator,
                model: match expected {
                    Modelled::Bool(flag) => flag.to_string(),
                    Modelled::Number(value) => canonical(value, model.scale),
                },
                answer: answer(&result),
            });
        }
        if agreed {
            self.agreed = self.agreed.saturating_add(1);
        }
        true
    }
}

/// Check `model` against the evaluator on the finite enumeration and the range edges.
#[must_use]
pub fn check(model: &Model) -> Report {
    checked(model, None::<&mut dyn Solver>)
}

/// Check `model` against the evaluator on inputs `solver` chooses and the range edges.
#[must_use]
pub fn check_with<S: Solver + ?Sized>(model: &Model, solver: &mut S) -> Report {
    checked(model, Some(solver))
}

fn checked<S: Solver + ?Sized>(model: &Model, solver: Option<&mut S>) -> Report {
    let mut report = Report::default();
    let prepared = match &model.source {
        RuleExpression::Source(text) => Expression::compile(text)
            .map(Execution::Source)
            .map_err(|error| error.to_string()),
        RuleExpression::Program(program) => crate::lifecycle_guard::admit(program)
            .map(Box::new)
            .map(Execution::Core),
    };
    let compiled = match prepared {
        Ok(compiled) => compiled,
        Err(error) => {
            report.mismatches.push(Mismatch {
                input: BTreeMap::new(),
                evaluator: "compile",
                model: "a modelled expression".into(),
                answer: error,
            });
            return report;
        }
    };
    let mut points = model.extremes();
    match solver {
        Some(solver) => {
            report.solver = true;
            let mut unknown = Vec::new();
            points.extend(model.solved(solver, &mut unknown));
            report.unknown = unknown;
        }
        None => points.extend(model.enumerated()),
    }
    let points: BTreeSet<Point> = points.into_iter().collect();
    let mut evaluated = Vec::new();
    for point in &points {
        if report.run(model, &compiled, point) {
            evaluated.push(point);
        }
    }
    report.uncovered = model
        .targets()
        .into_iter()
        .map(|(target, _)| target)
        .filter(|target| !evaluated.iter().any(|point| model.reaches(*target, point)))
        .collect();
    report
}
