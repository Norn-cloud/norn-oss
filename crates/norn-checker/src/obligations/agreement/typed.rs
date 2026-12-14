//! Direct, bounded Core-to-affine projection, agreement admission, and evaluation.
use super::{
    Affine, Comparison, Field, INTEGER_LIMIT, Mismatch, Model, Modelled, Operator, Report,
    canonical, finite, model,
};
use crate::lifecycle_guard::{self, Predicate as P};
use norn_ir::v2::core::{Block, CoreProgram, Literal, Op, ReadSource, TrapKind};
use norn_ir::v2::ty::CoreType;
use std::collections::BTreeMap;

/// The typed Core input that agreement evaluates for a rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuleExpression {
    /// A typed Core program (law, invariant, lifecycle guard, or action precondition).
    Program(Box<CoreProgram>),
}

impl RuleExpression {
    /// Wrap a typed Core program as a rule expression.
    #[must_use]
    pub fn program(program: CoreProgram) -> Self {
        Self::Program(Box::new(program))
    }

    /// Borrow the underlying typed Core program.
    #[must_use]
    pub const fn as_program(&self) -> &CoreProgram {
        match self {
            Self::Program(program) => program,
        }
    }

    /// Lower this expression over typed `fields` into the checker's model.
    /// # Errors
    /// The reason the expression has no model.
    pub fn model(&self, fields: &BTreeMap<String, Field>) -> Result<Model, String> {
        model(self.as_program(), fields)
    }
}

/// Admit `program` for agreement evaluation under direct `root` (`self` or `input`).
///
/// Unlike [`lifecycle_guard::admit`], agreement checks both Boolean predicates and
/// numeric expressions over `self` or `input`, and admits full-range arithmetic
/// [`TrapKind::Overflow`] so range-edge points can verify fail-closed refusal
/// without relaxing lifecycle guard admission.
pub(crate) fn admit_agreement(
    program: &CoreProgram,
    root: &str,
) -> Result<norn_core::AdmittedCore, String> {
    let source = match root {
        "self" => ReadSource::Snapshot,
        "input" => ReadSource::Input,
        other => return Err(format!("unsupported agreement read root `{other}`")),
    };
    let env = norn_core::CoreEnv {
        aliases: [(root.to_owned(), source)].into(),
        budget: 10_000,
    };
    let core = norn_core::admit_core(program.clone(), &env).map_err(|error| error.to_string())?;
    if !program.params.is_empty() {
        return Err("agreement program cannot have parameters".to_owned());
    }
    if !core.settings().is_empty() {
        return Err("agreement program cannot read settings".to_owned());
    }
    if !program.tables.is_empty() {
        return Err("agreement program cannot use match tables".to_owned());
    }
    if core.report().cost_bound > core.budget() {
        return Err(format!(
            "agreement program exceeds fuel budget (worst-case fuel {}, budget {})",
            core.report().cost_bound,
            core.budget()
        ));
    }
    if let norn_core::Totality::Fallible { kinds, .. } = core.totality()
        && kinds.iter().any(|kind| *kind != TrapKind::Overflow)
    {
        return Err(format!(
            "agreement program has unsupported traps: {kinds:?}"
        ));
    }
    if !matches!(
        core.range(),
        norn_core::Abs::Bool | norn_core::Abs::Int { .. } | norn_core::Abs::Dec { .. }
    ) {
        return Err("agreement program must return a Boolean or number".to_owned());
    }
    let prefetch = &core.footprints().prefetch;
    if !prefetch.whole_aliases.is_empty()
        || !prefetch.link_hops.is_empty()
        || !prefetch.by_source.iter().all(|(src, fp)| {
            *src == source
                && fp.exists.is_empty()
                && fp
                    .reads
                    .iter()
                    .all(|path| path.alias == root && path.hops.is_empty())
        })
    {
        return Err(format!(
            "agreement program may read only direct `{root}` fields"
        ));
    }
    Ok(core)
}

/// The scale of a constant Core expression: its longest exact literal fraction.
pub(crate) fn literal_scale(program: &CoreProgram) -> Result<u32, String> {
    fn visit(block: &Block, max_digits: &mut usize) {
        for binding in &block.lets {
            if let Op::Const {
                value: Literal::Decimal(dec),
            } = &binding.op
            {
                let digits = dec
                    .as_str()
                    .split_once('.')
                    .map_or(0, |(_, fraction)| fraction.trim_end_matches('0').len());
                *max_digits = (*max_digits).max(digits);
            } else if let Op::If {
                then, otherwise, ..
            } = &binding.op
            {
                visit(then, max_digits);
                visit(otherwise, max_digits);
            } else if let Op::Fold { step, .. } = &binding.op {
                visit(step, max_digits);
            }
        }
    }
    let mut digits = 0_usize;
    visit(&program.body, &mut digits);
    u32::try_from(digits).map_err(|_error| "literal scale".into())
}

/// Whether a Core read type matches a numeric contract at `scale`.
pub(crate) fn core_read_matches_scale(ty: &CoreType, scale: u32) -> bool {
    match ty {
        CoreType::Decimal(dec) => u32::from(dec.scale) == scale,
        CoreType::Quantity(qty) => u32::from(qty.amount.scale) == scale,
        CoreType::Int(_) => scale == 0,
        CoreType::Bool
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => false,
    }
}

/// Whether a Core read type matches `field`: its scale, and an integer read never stands
/// for a contract wider than `i64`, whose range-edge points the read could not hold.
pub(crate) fn core_read_matches_field(ty: &CoreType, field: Field) -> bool {
    core_read_matches_scale(ty, field.scale)
        && (!matches!(ty, CoreType::Int(_)) || field.limit <= INTEGER_LIMIT)
}

/// Evaluate an admitted Boolean Core program against exact `RuntimeValue` bindings
/// under `root` (`self` or `input`), charging its static cost bound to `work`.
pub(crate) fn evaluate_core_bool(
    core: &norn_core::AdmittedCore,
    root: &str,
    row: &BTreeMap<String, norn_ir::RuntimeValue>,
    work: &mut u64,
    budget_error: &str,
) -> Result<Option<bool>, String> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        if path.alias != root || !path.hops.is_empty() {
            return Ok(None);
        }
        if let Some(raw) = row.get(path.property.as_str()) {
            let Some(value) =
                norn_core::persisted::core(ty, raw).and_then(norn_core::Value::into_snapshot_read)
            else {
                return Ok(None);
            };
            reads.insert(path.clone(), value);
        }
    }
    let Ok(inputs) = norn_core::ValidatedInputs::new(core, Vec::new(), reads) else {
        return Ok(None);
    };
    let cost = core.report().cost_bound;
    *work = work
        .checked_sub(cost)
        .ok_or_else(|| budget_error.to_owned())?;
    let Ok(report) = norn_core::eval(core, &inputs) else {
        return Ok(None);
    };
    match report.exit {
        norn_core::EvalExit::Value(norn_core::Value::Bool(flag)) => Ok(Some(flag)),
        norn_core::EvalExit::Value(_)
        | norn_core::EvalExit::Trap(_)
        | norn_core::EvalExit::OutOfFuel => Ok(None),
    }
}

pub(crate) fn operand(
    node: &P,
    scale: u32,
    field: &impl Fn(&str) -> Result<Affine, String>,
) -> Result<Affine, String> {
    let literal = match node {
        P::Read(path) if path.alias == "self" && path.hops.is_empty() => {
            return field(path.property.as_str());
        }
        P::Add(a, b) | P::Sub(a, b) => {
            return operand(a, scale, field)?.combine(
                operand(b, scale, field)?,
                if matches!(node, P::Sub(..)) { -1 } else { 1 },
            );
        }
        P::Decimal(value) => finite::scaled(value, scale)?,
        P::Int(value) => finite::scaled(&value.to_string(), scale)?,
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
        | P::None => return Err("unsupported Core affine operand".into()),
    };
    Ok(Affine {
        constant: i128::from(literal),
        ..Affine::default()
    })
}

pub(crate) fn core_comparisons(
    program: &CoreProgram,
    scale: u32,
    field: impl Fn(&str) -> Result<Affine, String>,
) -> Result<Vec<Comparison>, String> {
    lifecycle_guard::admit(program)?;
    let root = lifecycle_guard::predicate(program).ok_or("unsupported Core predicate")?;
    let mut pending = vec![&root];
    let mut terms = Vec::new();
    while let Some(node) = pending.pop() {
        let (operator, left, right) = match node {
            P::And(a, b) => {
                pending.push(b);
                pending.push(a);
                continue;
            }
            P::Eq(a, b) => (Operator::Eq, a, b),
            P::Ne(a, b) => (Operator::Ne, a, b),
            P::Le(a, b) => (Operator::Le, a, b),
            P::Lt(a, b) => (Operator::Lt, a, b),
            P::Ge(a, b) => (Operator::Ge, a, b),
            P::Gt(a, b) => (Operator::Gt, a, b),
            P::Bool(_)
            | P::Read(_)
            | P::Add(..)
            | P::Sub(..)
            | P::Not(_)
            | P::Or(..)
            | P::Int(_)
            | P::Decimal(_)
            | P::Text(_)
            | P::Enum(_)
            | P::None => return Err("Core model requires a conjunction of comparisons".into()),
        };

        terms.push(Comparison {
            operator,
            left: operand(left, scale, &field)?,
            right: operand(right, scale, &field)?,
        });
    }
    Ok(terms)
}

fn core_matches(expected: Modelled, scale: u32, actual: &norn_core::Value) -> bool {
    match (expected, actual) {
        (Modelled::Bool(want), norn_core::Value::Bool(got)) => want == *got,
        (Modelled::Number(want), norn_core::Value::Int(got)) => {
            10_i128
                .checked_pow(scale)
                .and_then(|factor| i128::from(*got).checked_mul(factor))
                == Some(want)
        }
        (Modelled::Number(want), norn_core::Value::Dec(got)) => {
            let got_scale = u32::from(got.scale());
            match got_scale.cmp(&scale) {
                std::cmp::Ordering::Equal => got.mantissa() == want,
                std::cmp::Ordering::Less => {
                    10_i128
                        .checked_pow(scale.saturating_sub(got_scale))
                        .and_then(|factor| got.mantissa().checked_mul(factor))
                        == Some(want)
                }
                std::cmp::Ordering::Greater => {
                    10_i128
                        .checked_pow(got_scale.saturating_sub(scale))
                        .and_then(|factor| want.checked_mul(factor))
                        == Some(got.mantissa())
                }
            }
        }
        (
            Modelled::Bool(_),
            norn_core::Value::Int(_)
            | norn_core::Value::Dec(_)
            | norn_core::Value::Text(_)
            | norn_core::Value::Date(_)
            | norn_core::Value::Instant(_)
            | norn_core::Value::Duration(_)
            | norn_core::Value::None
            | norn_core::Value::Some(_)
            | norn_core::Value::List(_)
            | norn_core::Value::Record(_)
            | norn_core::Value::Json(_),
        )
        | (
            Modelled::Number(_),
            norn_core::Value::Bool(_)
            | norn_core::Value::Text(_)
            | norn_core::Value::Date(_)
            | norn_core::Value::Instant(_)
            | norn_core::Value::Duration(_)
            | norn_core::Value::None
            | norn_core::Value::Some(_)
            | norn_core::Value::List(_)
            | norn_core::Value::Record(_)
            | norn_core::Value::Json(_),
        ) => false,
    }
}

fn format_modelled(expected: Modelled, scale: u32) -> String {
    match expected {
        Modelled::Bool(flag) => flag.to_string(),
        Modelled::Number(value) => canonical(value, scale),
    }
}

fn format_core_value(value: &norn_core::Value) -> String {
    match value {
        norn_core::Value::Bool(flag) => flag.to_string(),
        norn_core::Value::Int(number) => number.to_string(),
        norn_core::Value::Dec(dec) => dec.to_string(),
        norn_core::Value::Text(_)
        | norn_core::Value::Date(_)
        | norn_core::Value::Instant(_)
        | norn_core::Value::Duration(_)
        | norn_core::Value::None
        | norn_core::Value::Some(_)
        | norn_core::Value::List(_)
        | norn_core::Value::Record(_)
        | norn_core::Value::Json(_) => format!("{value:?}"),
    }
}

enum PreparedInputs {
    Ready(Box<norn_core::ValidatedInputs>),
    Outside,
    Mismatch(String),
}

fn prepare_core_inputs(
    model: &Model,
    core: &norn_core::AdmittedCore,
    input: &BTreeMap<String, String>,
) -> PreparedInputs {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        if path.alias != model.root || !path.hops.is_empty() {
            return PreparedInputs::Mismatch(format!(
                "unexpected read path `{}.{}`",
                path.alias,
                path.property.as_str()
            ));
        }
        let Some(text) = input.get(path.property.as_str()) else {
            return PreparedInputs::Outside;
        };
        let Ok(stored) = norn_ir::RuntimeValue::from_json_text(text) else {
            return PreparedInputs::Outside;
        };
        let Some(value) =
            norn_core::persisted::core(ty, &stored).and_then(norn_core::Value::into_snapshot_read)
        else {
            return PreparedInputs::Outside;
        };
        reads.insert(path.clone(), value);
    }
    match norn_core::ValidatedInputs::new(core, Vec::new(), reads) {
        Ok(inputs) => PreparedInputs::Ready(Box::new(inputs)),
        Err(norn_core::ContractError::ReadValue(_)) => PreparedInputs::Outside,
        Err(error) => PreparedInputs::Mismatch(format!("refused: {error}")),
    }
}

impl Report {
    pub(super) fn run_core(
        &mut self,
        model: &Model,
        core: &norn_core::AdmittedCore,
        input: BTreeMap<String, String>,
        expected: Modelled,
        beyond: bool,
    ) -> bool {
        let inputs = match prepare_core_inputs(model, core, &input) {
            PreparedInputs::Ready(inputs) => inputs,
            PreparedInputs::Outside => {
                self.outside = self.outside.saturating_add(1);
                return false;
            }
            PreparedInputs::Mismatch(answer) => {
                self.points = self.points.saturating_add(1);
                self.mismatches.push(Mismatch {
                    input,
                    evaluator: "core",
                    model: format_modelled(expected, model.scale),
                    answer,
                });
                return true;
            }
        };
        self.points = self.points.saturating_add(1);
        match norn_core::eval(core, &inputs) {
            Ok(report) => match report.exit {
                norn_core::EvalExit::Value(actual) => {
                    if core_matches(expected, model.scale, &actual) {
                        self.agreed = self.agreed.saturating_add(1);
                    } else {
                        self.mismatches.push(Mismatch {
                            input,
                            evaluator: "core",
                            model: format_modelled(expected, model.scale),
                            answer: format_core_value(&actual),
                        });
                    }
                }
                norn_core::EvalExit::Trap(site) => {
                    if beyond && site.kind == TrapKind::Overflow {
                        self.fail_closed = self.fail_closed.saturating_add(1);
                    } else {
                        self.mismatches.push(Mismatch {
                            input,
                            evaluator: "core",
                            model: format_modelled(expected, model.scale),
                            answer: format!("refused: trap {:?}", site.kind),
                        });
                    }
                }
                norn_core::EvalExit::OutOfFuel => {
                    self.mismatches.push(Mismatch {
                        input,
                        evaluator: "core",
                        model: format_modelled(expected, model.scale),
                        answer: "refused: out of fuel".to_owned(),
                    });
                }
            },
            Err(error) => {
                self.mismatches.push(Mismatch {
                    input,
                    evaluator: "core",
                    model: format_modelled(expected, model.scale),
                    answer: format!("refused: {error}"),
                });
            }
        }
        true
    }
}
