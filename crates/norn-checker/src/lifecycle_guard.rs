//! Admission facts for typed lifecycle transition guards.
//!
//! Lifecycle guards are Core programs over one object's pre-transition
//! snapshot. This module is the shared boundary used by checker analyses:
//! callers reason from admitted types and read paths and never reconstruct a
//! source expression from the program.

use std::collections::BTreeMap;

use norn_core::{
    Abs, AdmittedCore, CoreEnv, EvalExit, Totality, ValidatedInputs, Value, admit_core, eval,
};
use norn_ir::RuntimeObject;
use norn_ir::v2::core::ReadSource;
use norn_ir::v2::core::{BinOp, CoreProgram, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::CoreType;

/// Admit a lifecycle guard as a total Boolean program over direct `self`
/// snapshot fields.
///
/// # Errors
/// Returns a reason when the program is ill-typed, partial, non-Boolean,
/// parameterized, setting-dependent, or reads outside the object's direct
/// state.
pub fn admit(program: &CoreProgram) -> Result<AdmittedCore, String> {
    let core = admit_snapshot(program)?;
    if core.range() != &Abs::Bool {
        return Err("lifecycle guard must return a Boolean".to_owned());
    }
    Ok(core)
}

pub(crate) fn admit_snapshot(program: &CoreProgram) -> Result<AdmittedCore, String> {
    let env = CoreEnv {
        aliases: [("self".to_owned(), ReadSource::Snapshot)].into(),
        budget: 10_000,
    };
    let core = admit_core(program.clone(), &env).map_err(|error| error.to_string())?;
    if !program.params.is_empty() {
        return Err("snapshot program cannot have parameters".to_owned());
    }
    if !core.settings().is_empty() {
        return Err("snapshot program cannot read settings".to_owned());
    }
    if let Totality::Fallible { kinds, .. } = core.totality() {
        return Err(format!(
            "snapshot program must be total within its declared fuel bound (worst-case fuel {}, budget {}, possible traps {kinds:?})",
            core.report().cost_bound,
            core.budget()
        ));
    }
    if !core.has_only_direct_snapshot_reads() {
        return Err("snapshot program may read only direct `self` snapshot fields".to_owned());
    }
    Ok(core)
}

/// A typed Boolean fact that lightweight proofs can consume without
/// reconstructing a source string. Unsupported Core operations return
/// `None`; consumers must preserve their unknown/refused outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Predicate {
    /// A Boolean literal.
    Bool(bool),
    /// A read from a typed self path.
    Read(ReadPath),
    /// Exact addition, restricted to admitted total operands.
    Add(Box<Self>, Box<Self>),
    /// Exact subtraction, restricted to admitted total operands.
    Sub(Box<Self>, Box<Self>),
    /// Logical negation.
    Not(Box<Self>),
    /// Conjunction.
    And(Box<Self>, Box<Self>),
    /// Disjunction.
    Or(Box<Self>, Box<Self>),
    /// Equality comparison.
    Eq(Box<Self>, Box<Self>),
    /// Inequality comparison.
    Ne(Box<Self>, Box<Self>),
    /// Less-than comparison.
    Lt(Box<Self>, Box<Self>),
    /// Less-than-or-equal comparison.
    Le(Box<Self>, Box<Self>),
    /// Greater-than comparison.
    Gt(Box<Self>, Box<Self>),
    /// Greater-than-or-equal comparison.
    Ge(Box<Self>, Box<Self>),
    /// Integer literal.
    Int(i64),
    /// Exact decimal literal text.
    Decimal(String),
    /// Text literal.
    Text(String),
    /// Enum literal.
    Enum(String),
    /// `None` literal.
    None,
}

/// Project the straight-line Boolean fragment of `program` into typed facts.
///
/// This is deliberately not a source renderer. Core constructs outside this
/// fragment produce `None`, allowing callers to retain an explicit unknown
/// result until their proof engine supports those constructs.
#[must_use]
pub fn predicate(program: &CoreProgram) -> Option<Predicate> {
    const MAX_DEPTH: usize = 64;
    const MAX_EXPANDED_NODES: usize = 4096;
    const MAX_CUMULATIVE_NODES: usize = 16_384;

    fn value(
        id: ValueId,
        lets: &BTreeMap<ValueId, (Predicate, usize, usize)>,
    ) -> Option<(Predicate, usize, usize)> {
        lets.get(&id).cloned()
    }

    if !program.tables.is_empty() {
        return None;
    }
    let mut lets = BTreeMap::new();
    let mut cumulative_nodes = 0usize;
    for binding in &program.body.lets {
        let (fact, nodes, depth) = match &binding.op {
            Op::Const { value: literal } => match literal {
                Literal::Bool(value) => (Predicate::Bool(*value), 1, 1),
                Literal::Int(value) => (Predicate::Int(*value), 1, 1),
                Literal::Decimal(value) => (Predicate::Decimal(value.0.clone()), 1, 1),
                Literal::Text(value) => (Predicate::Text(value.clone()), 1, 1),
                Literal::Enum(value) => (Predicate::Enum(value.clone()), 1, 1),
                Literal::None => (Predicate::None, 1, 1),
                Literal::Date(_) => return None,
            },
            Op::Read { path } => (Predicate::Read(path.clone()), 1, 1),
            Op::Un {
                fun: UnOp::Not,
                arg,
            } => {
                let (arg, arg_nodes, arg_depth) = value(*arg, &lets)?;
                let nodes = 1usize.checked_add(arg_nodes)?;
                let depth = 1usize.checked_add(arg_depth)?;
                (Predicate::Not(Box::new(arg)), nodes, depth)
            }
            Op::Bin { fun, lhs, rhs } => {
                let (lhs_fact, lhs_nodes, lhs_depth) = value(*lhs, &lets)?;
                let (rhs_fact, rhs_nodes, rhs_depth) = value(*rhs, &lets)?;
                let nodes = 1usize.checked_add(lhs_nodes)?.checked_add(rhs_nodes)?;
                let depth = 1usize.checked_add(lhs_depth.max(rhs_depth))?;
                let lhs = Box::new(lhs_fact);
                let rhs = Box::new(rhs_fact);
                let fact = match fun {
                    BinOp::Add => Predicate::Add(lhs, rhs),
                    BinOp::Sub => Predicate::Sub(lhs, rhs),
                    BinOp::And => Predicate::And(lhs, rhs),
                    BinOp::Or => Predicate::Or(lhs, rhs),
                    BinOp::Eq => Predicate::Eq(lhs, rhs),
                    BinOp::Ne => Predicate::Ne(lhs, rhs),
                    BinOp::Lt => Predicate::Lt(lhs, rhs),
                    BinOp::Le => Predicate::Le(lhs, rhs),
                    BinOp::Gt => Predicate::Gt(lhs, rhs),
                    BinOp::Ge => Predicate::Ge(lhs, rhs),
                    BinOp::Mul | BinOp::Min | BinOp::Max => return None,
                };
                (fact, nodes, depth)
            }
            Op::Param { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Div { .. }
            | Op::DateAddMonths { .. }
            | Op::If { .. }
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Unwrap { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return None,
        };
        cumulative_nodes = cumulative_nodes.checked_add(nodes)?;
        if nodes > MAX_EXPANDED_NODES
            || cumulative_nodes > MAX_CUMULATIVE_NODES
            || depth > MAX_DEPTH
        {
            return None;
        }
        lets.insert(binding.id, (fact, nodes, depth));
    }
    let (fact, nodes, depth) = value(program.body.result, &lets)?;
    (nodes <= MAX_EXPANDED_NODES && depth <= MAX_DEPTH).then_some(fact)
}

/// Evaluate an admitted lifecycle guard against a finite row of typed JSON
/// values, charging the Core cost bound to `work`.
///
/// `Ok(false)` is an authoritative disabled edge. Any unsupported value,
/// missing required read, Core trap, or exhausted budget is an error and must
/// remain unknown to a static analysis.
pub fn evaluate_json_row(
    program: &CoreProgram,
    row: &serde_json::Map<String, serde_json::Value>,
    work: &mut u64,
) -> Result<bool, String> {
    let core = admit(program)?;
    evaluate_admitted_json_row(&core, row, work)
}

/// Evaluate an already admitted guard against JSON-shaped values, avoiding
/// repeated Core admission for finite analyses. Decimal strings are accepted
/// to preserve exact decimal representation across JSON adapters.
pub fn evaluate_admitted_json_row(
    core: &AdmittedCore,
    row: &serde_json::Map<String, serde_json::Value>,
    work: &mut u64,
) -> Result<bool, String> {
    fn value(json: &serde_json::Value, ty: &CoreType) -> Option<Value> {
        let stored = norn_ir::RuntimeValue::from_json(json.clone()).ok()?;
        norn_core::persisted::core(ty, &stored)
    }

    evaluate_admitted_with(
        core,
        |property, ty| {
            row.get(property)
                .map(|raw| {
                    value(raw, ty).ok_or_else(|| {
                        format!("state property `{property}` is outside the guard's type")
                    })
                })
                .transpose()
        },
        work,
    )
}

/// Evaluate an admitted lifecycle guard against values produced by the legacy
/// checker row enumerator. This does not parse or execute the legacy source
/// language; it only converts its JSON-shaped values to the declared Core
/// read types.
pub fn evaluate_expr_row(
    program: &CoreProgram,
    row: &BTreeMap<String, norn_expr::Value>,
    work: &mut u64,
) -> Result<bool, String> {
    fn value(raw: &norn_expr::Value, ty: &CoreType) -> Option<Value> {
        use norn_ir::RuntimeValue;
        let stored = match raw {
            norn_expr::Value::Null => RuntimeValue::Null,
            norn_expr::Value::Bool(flag) => RuntimeValue::Bool(*flag),
            norn_expr::Value::Number(number) => {
                RuntimeValue::from_json_text(number.as_str()).ok()?
            }
            norn_expr::Value::String(text) => RuntimeValue::String(text.clone()),
            norn_expr::Value::Object(_) | norn_expr::Value::Array(_) => return None,
        };
        norn_core::persisted::core(ty, &stored)
    }

    evaluate_with(
        program,
        |property, ty| {
            row.get(property)
                .map(|raw| {
                    value(raw, ty).ok_or_else(|| {
                        format!("state property `{property}` is outside the guard's type")
                    })
                })
                .transpose()
        },
        work,
    )
}

/// Evaluate an admitted guard directly against runtime values. This path
/// keeps decimal amounts exact and does not round through JSON `f64` values.
pub fn evaluate_runtime_row(
    program: &CoreProgram,
    row: &RuntimeObject,
    work: &mut u64,
) -> Result<bool, String> {
    let core = admit(program)?;
    evaluate_admitted_runtime_row(&core, row, work)
}

/// Evaluate an already admitted guard against runtime values. This path keeps
/// decimal amounts exact and avoids repeated Core admission for finite analyses.
pub fn evaluate_admitted_runtime_row(
    core: &AdmittedCore,
    row: &RuntimeObject,
    work: &mut u64,
) -> Result<bool, String> {
    evaluate_admitted_with(
        core,
        |property, ty| {
            row.get(property)
                .map(|raw| {
                    norn_core::persisted::core(ty, raw).ok_or_else(|| {
                        format!("state property `{property}` is outside the guard's type")
                    })
                })
                .transpose()
        },
        work,
    )
}

fn evaluate_with(
    program: &CoreProgram,
    read: impl FnMut(&str, &CoreType) -> Result<Option<Value>, String>,
    work: &mut u64,
) -> Result<bool, String> {
    let core = admit(program)?;
    evaluate_admitted_with(&core, read, work)
}

fn evaluate_admitted_with(
    core: &AdmittedCore,
    mut read: impl FnMut(&str, &CoreType) -> Result<Option<Value>, String>,
    work: &mut u64,
) -> Result<bool, String> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        if path.alias != "self" || !path.hops.is_empty() {
            return Err("lifecycle guard read is not a direct self path".to_owned());
        }
        if let Some(value) = read(path.property.as_str(), ty)?.and_then(Value::into_snapshot_read) {
            reads.insert(path.clone(), value);
        }
    }
    let inputs =
        ValidatedInputs::new(core, Vec::new(), reads).map_err(|error| error.to_string())?;
    let cost = core.report().cost_bound;
    *work = work
        .checked_sub(cost)
        .ok_or("lifecycle guard analysis budget exhausted")?;
    match eval(core, &inputs).map_err(|error| error.to_string())?.exit {
        EvalExit::Value(Value::Bool(enabled)) => Ok(enabled),
        EvalExit::Value(_) => Err("lifecycle guard returned a non-Boolean value".to_owned()),
        EvalExit::Trap(trap) => Err(format!("lifecycle guard trapped: {trap:?}")),
        EvalExit::OutOfFuel => Err("lifecycle guard exhausted its Core budget".to_owned()),
    }
}

/// Fingerprint exact typed bytes because UTF-8 length can distinguish canonically equivalent text.
///
/// The prefix separates lifecycle-guard identities from other canonical
/// program digests when stored in lockfiles and evidence.
///
/// # Errors
/// Returns an error if canonical serialization refuses the program.
pub fn fingerprint(program: &CoreProgram) -> Result<String, String> {
    use sha2::{Digest, Sha256};

    let bytes =
        norn_canonical::serialize_json_verbatim(program).map_err(|error| error.to_string())?;
    let digest = Sha256::digest(&bytes);
    Ok(format!(
        "lifecycle-guard:core-json-verbatim-v1:{}",
        norn_canonical::hex::encode(&digest)
    ))
}
