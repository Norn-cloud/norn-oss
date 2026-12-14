//! MANIFEST-LAWS-1: the laws and invariants of a dataset run set-based.
//!
//! Every invariant and governing law of the dataset's type becomes one
//! [`RuleCheck`]. Each admitted Core invariant or law row tree lowers
//! into a typed [`RowPredicate`] that the engine evaluates over the
//! whole dataset in one pass. The engine decides a row only where its SQL
//! and the per-row evaluator provably agree. That is the case when every
//! value the rule reads is present, every number stays within the range the
//! per-row decimal holds exactly, every text is in NFC (the form the per-row
//! evaluator compares by), and the predicate is in the typed subset
//! ([`RowPredicate::kind`]). Every other row is residue. A rule outside the
//! subset makes every row residue. The cell decides residue rows with the
//! per-row path's own evaluator ([`HostStore::residue_findings`]), so the held-back set
//! and the findings are the per-row path's by construction.
//!
//! The held-back rule is the per-row one (DATA-QUARANTINE,
//! `snapshot_observe::finding_quarantines`). A row that fails a rule that
//! holds is held back as a set. Clean rows are trusted in the same commit.

use std::collections::BTreeMap;

use norn_ir::v2::core::{BinOp, Block, CoreProgram, Literal, Op, UnOp};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, DecimalTy};
use norn_ir::{
    DataQualityRuleRef, DataQualitySeverity, LawModality, LawResponse, LawSeverity, ObjectTypeName,
    RuntimeValue,
};
use norn_kernel::{FactKey, TypeCatalog};

use crate::analytics::{
    ColumnKind, RULE_FUEL, ResidueRow, RowFinding, RowPredicate, RuleCheck, RuleDisposition,
    RuleExpectation, TableSchema, Value, rule_fuel,
};
use crate::engine::SqlEngine;
use crate::model::Model;
use crate::{CellError, HostStore};

fn refused(detail: impl Into<String>) -> CellError {
    CellError::DatasetRefused {
        code: "bulk.unsupported_law",
        detail: detail.into(),
    }
}

pub(crate) fn false_core_program() -> CoreProgram {
    use norn_ir::v2::{
        core::{Let, Literal},
        idx::{Idx as _, IdxVec},
    };
    let id = ValueId::from_raw(0);
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![Let {
                id,
                ty: CoreType::Bool,
                op: Op::Const {
                    value: Literal::Bool(false),
                },
            }],
            result: id,
        },
    }
}

/// The rule identity findings carry, as the engine and the manifest name it.
///
/// # Errors
/// The reference cannot be canonicalized.
pub fn rule_key(rule_ref: &DataQualityRuleRef) -> Result<String, CellError> {
    let bytes = norn_ir::canonical::canonical_json_of(rule_ref)
        .map_err(|error| CellError::Encoding(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| CellError::Encoding(error.to_string()))
}

/// The catalog the per-row observation path evaluates `model` with.
fn catalog(model: &Model) -> TypeCatalog<'_> {
    TypeCatalog::new(model.object_types())
        .with_interfaces(model.interfaces())
        .with_property_types(model.property_types())
        .with_governing_laws(model.law_artifacts())
        .with_settings(model.setting_artifacts())
}

fn widest_decimal(dec: &DecimalTy) -> bool {
    const MAX_MANTISSA: &str = "79228162514264337593543950335";
    let Some(split) = MAX_MANTISSA.len().checked_sub(usize::from(dec.scale)) else {
        return false;
    };
    let Some((whole, frac)) = MAX_MANTISSA.split_at_checked(split) else {
        return false;
    };
    let hi = if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    };
    dec.lo.0 == format!("-{hi}") && dec.hi.0 == hi
}

fn is_widest_decimal_ty(ty: &CoreType) -> bool {
    match ty {
        CoreType::Decimal(dec) => widest_decimal(dec),
        CoreType::Quantity(qty) => widest_decimal(&qty.amount),
        CoreType::Bool
        | CoreType::Int(_)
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

fn core_type_aligned(ty: &CoreType, kind: ColumnKind) -> bool {
    match (ty, kind) {
        (CoreType::Option { inner }, kind) => core_type_aligned(inner, kind),
        (CoreType::Bool, ColumnKind::Boolean) => true,
        (CoreType::Int(range), ColumnKind::Integer) => range.lo == i64::MIN && range.hi == i64::MAX,
        (CoreType::Decimal(dec), ColumnKind::Decimal { scale }) => {
            u32::from(dec.scale) == scale && widest_decimal(dec)
        }
        (CoreType::Quantity(qty), ColumnKind::Decimal { scale }) => {
            u32::from(qty.amount.scale) == scale && widest_decimal(&qty.amount)
        }
        (CoreType::Text { max_bytes }, ColumnKind::Text) => {
            u64::from(*max_bytes) >= norn_ir::ValueLimits::DEFAULT.default_string_max_bytes
        }
        (
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt,
            ColumnKind::Boolean
            | ColumnKind::Integer
            | ColumnKind::Decimal { .. }
            | ColumnKind::Text
            | ColumnKind::Timestamp
            | ColumnKind::Date
            | ColumnKind::Opaque,
        ) => false,
    }
}

fn core_block_nodes(block: &Block) -> u64 {
    block.lets.iter().fold(0_u64, |acc, binding| {
        let nested = match &binding.op {
            Op::If {
                then, otherwise, ..
            } => core_block_nodes(then).saturating_add(core_block_nodes(otherwise)),
            Op::Fold { step, .. } => core_block_nodes(step),
            Op::Const { .. }
            | Op::Param { .. }
            | Op::Read { .. }
            | Op::Exists { .. }
            | Op::Un { .. }
            | Op::Bin { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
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
            | Op::Match { .. }
            | Op::Unwrap { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tally { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => 0,
        };
        acc.saturating_add(1).saturating_add(nested)
    })
}

fn core_program_nodes(program: &CoreProgram) -> u64 {
    let tables = program.tables.iter().fold(0_u64, |acc, table| {
        table.arms.iter().fold(acc, |acc, arm| {
            let guard = arm.guard.as_ref().map_or(0, core_block_nodes);
            acc.saturating_add(guard)
                .saturating_add(core_block_nodes(&arm.body))
        })
    });
    core_block_nodes(&program.body).saturating_add(tables)
}

fn lower_core_block(
    block: &Block,
    outer: &BTreeMap<ValueId, RowPredicate>,
    columns: &BTreeMap<&str, ColumnKind>,
) -> Option<RowPredicate> {
    use RowPredicate as P;
    let mut env = outer.clone();
    for binding in &block.lets {
        let node = match &binding.op {
            Op::Const { value } => match value {
                Literal::Bool(flag) => P::Bool(*flag),
                Literal::Int(n) => P::Number(n.to_string()),
                Literal::Decimal(dec) => {
                    P::Number(norn_ir::Decimal::parse(&dec.0).ok()?.canonical())
                }
                Literal::Text(text) | Literal::Enum(text) => P::Text(text.clone()),
                Literal::None => P::Null,
                Literal::Date(_) => return None,
            },
            Op::Read { path } if path.alias == "self" && path.hops.is_empty() => {
                let kind = *columns.get(path.property.as_str())?;
                if !core_type_aligned(&binding.ty, kind) {
                    return None;
                }
                P::Column(path.property.as_str().to_owned())
            }
            Op::Un { fun, arg } => {
                let inner = env.get(arg)?.clone();
                match fun {
                    UnOp::Not => P::Not(Box::new(inner)),
                    UnOp::Neg if is_widest_decimal_ty(&binding.ty) => P::Negate(Box::new(inner)),
                    UnOp::IsSome => P::NotEqual(Box::new(inner), Box::new(P::Null)),
                    UnOp::Neg | UnOp::Abs | UnOp::Len | UnOp::Trim => return None,
                }
            }
            Op::Unwrap { value } => {
                let inner = env.get(value)?.clone();
                if matches!(inner, P::Null) {
                    return None;
                }
                inner
            }
            Op::Bin { fun, lhs, rhs } => {
                let a = Box::new(env.get(lhs)?.clone());
                let b = Box::new(env.get(rhs)?.clone());
                match fun {
                    BinOp::Add if is_widest_decimal_ty(&binding.ty) => P::Add(a, b),
                    BinOp::Sub if is_widest_decimal_ty(&binding.ty) => P::Subtract(a, b),
                    BinOp::Mul if is_widest_decimal_ty(&binding.ty) => P::Multiply(a, b),
                    BinOp::Eq => P::Equal(a, b),
                    BinOp::Ne => P::NotEqual(a, b),
                    BinOp::Lt => P::Less(a, b),
                    BinOp::Le => P::LessOrEqual(a, b),
                    BinOp::Gt => P::Greater(a, b),
                    BinOp::Ge => P::GreaterOrEqual(a, b),
                    BinOp::And => P::And(a, b),
                    BinOp::Or => P::Or(a, b),
                    BinOp::Add
                    | BinOp::Sub
                    | BinOp::Mul
                    | BinOp::TryMul
                    | BinOp::NearestQuotients
                    | BinOp::Min
                    | BinOp::Max => return None,
                }
            }
            Op::If {
                cond,
                then,
                otherwise,
            } => P::Conditional(
                Box::new(env.get(cond)?.clone()),
                Box::new(lower_core_block(then, &env, columns)?),
                Box::new(lower_core_block(otherwise, &env, columns)?),
            ),
            Op::Read { .. }
            | Op::Param { .. }
            | Op::Exists { .. }
            | Op::Div { .. }
            | Op::ScaledBinary { .. }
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
            | Op::Match { .. }
            | Op::Fold { .. }
            | Op::Record { .. }
            | Op::List { .. }
            | Op::ListConcat { .. }
            | Op::Tally { .. }
            | Op::Field { .. }
            | Op::Declassify { .. }
            | Op::Endorse { .. }
            | Op::ReadSetting { .. } => return None,
        };
        env.insert(binding.id, node);
    }
    env.get(&block.result).cloned()
}

/// Lower one admitted Core law program over `self` and count its bindings
/// (MANIFEST-LAWS-1 S2).
fn lower_core_program(program: &CoreProgram, table: &TableSchema) -> (Option<RowPredicate>, u64) {
    let nodes = core_program_nodes(program);
    if !program.params.is_empty() || !program.tables.is_empty() {
        return (None, nodes);
    }
    let columns: BTreeMap<&str, ColumnKind> = table
        .columns
        .iter()
        .map(|col| (col.id.as_str(), col.kind))
        .collect();
    let predicate = lower_core_block(&program.body, &BTreeMap::new(), &columns).filter(|lowered| {
        lowered.kind(table) == Some(crate::analytics::PredicateKind::Bool)
            && lowered.reads().len() == program.read_paths().len()
    });
    (predicate, nodes)
}

fn lower_invariant(
    invariant: &norn_ir::Invariant,
    table: &TableSchema,
) -> Result<(Option<RowPredicate>, u64), CellError> {
    use norn_checker::lifecycle_guard::{admit, predicate};
    use norn_ir::v2::ty::CoreType as T;
    let program = &invariant.rule.program;
    let core =
        admit(program).map_err(|detail| refused(format!("{}: {detail}", invariant.id.as_str())))?;
    let fuel = core.report().cost_bound.saturating_add(1);
    let aligned = core.read_types().iter().all(|(path, ty)| {
        table
            .columns
            .iter()
            .find(|c| c.id == path.property.as_str())
            .is_some_and(|c| {
                matches!((ty, c.kind), (T::Bool, ColumnKind::Boolean))
                    || matches!((ty,c.kind),(T::Int(range),ColumnKind::Integer)
                    if range.lo == i64::MIN && range.hi == i64::MAX)
            })
    });
    let lowered = if aligned {
        predicate(program).and_then(lower_fact).filter(|p| {
            p.kind(table) == Some(crate::analytics::PredicateKind::Bool)
                && p.reads().len() == core.read_types().len()
        })
    } else {
        None
    };
    Ok((lowered, fuel))
}

/// Keep arithmetic on the Core evaluator. The bulk decimal bound allows
/// intermediate results beyond the signed integer domain.
fn lower_fact(fact: norn_checker::lifecycle_guard::Predicate) -> Option<RowPredicate> {
    use RowPredicate as P;
    use norn_checker::lifecycle_guard::Predicate as F;
    let child = |f| lower_fact(f).map(Box::new);
    Some(match fact {
        F::Bool(b) => P::Bool(b),
        F::Read(path) if path.alias == "self" && path.hops.is_empty() => {
            P::Column(path.property.as_str().to_owned())
        }
        F::Read(_) | F::None | F::Add(..) | F::Sub(..) => return None,
        F::Int(n) => P::Number(n.to_string()),
        F::Decimal(s) => P::Number(norn_ir::Decimal::parse(&s).ok()?.canonical()),
        F::Text(s) | F::Enum(s) => P::Text(s),
        F::Not(a) => P::Not(child(*a)?),
        F::And(a, b) => P::And(child(*a)?, child(*b)?),
        F::Or(a, b) => P::Or(child(*a)?, child(*b)?),
        F::Eq(a, b) => P::Equal(child(*a)?, child(*b)?),
        F::Ne(a, b) => P::NotEqual(child(*a)?, child(*b)?),
        F::Lt(a, b) => P::Less(child(*a)?, child(*b)?),
        F::Le(a, b) => P::LessOrEqual(child(*a)?, child(*b)?),
        F::Gt(a, b) => P::Greater(child(*a)?, child(*b)?),
        F::Ge(a, b) => P::GreaterOrEqual(child(*a)?, child(*b)?),
    })
}

const fn severity_of(law: LawSeverity) -> DataQualitySeverity {
    match law {
        LawSeverity::Error => DataQualitySeverity::Error,
        LawSeverity::Warning => DataQualitySeverity::Warning,
    }
}

/// Lower one governing law's response (and optional `when` condition) into the
/// engine's typed row predicates plus its static fuel bound. Predicate laws
/// with `exceptions` return `(None, None)` so every row settles via the
/// per-row evaluator's `law_exceptions::fold`, charging `RULE_FUEL` per
/// exception condition for its eager per-row `TurnFuel` evaluation.
fn lower_law_response(
    law: &norn_ir::LawIR,
    invariants: &[(norn_ir::InvariantOwner, &norn_ir::Invariant)],
    table: &TableSchema,
) -> Result<(Option<RowPredicate>, Option<RowPredicate>, u64), CellError> {
    let (condition, predicate, nodes, extra_fuel) = match &law.response {
        LawResponse::Predicate { expression } => {
            let (condition, cond_nodes) = match &law.condition {
                Some(condition) => {
                    let (lowered, nodes) = lower_core_program(condition, table);
                    (lowered.map(Some), nodes)
                }
                None => (Some(None), 0),
            };
            let (expr_pred, expr_nodes) = lower_core_program(expression, table);
            let mut nodes = expr_nodes.saturating_add(cond_nodes);
            if law.exceptions.is_empty() {
                match condition {
                    Some(condition) => (condition, expr_pred, nodes, 0),
                    None => (None, None, nodes, 0),
                }
            } else {
                for exception in &law.exceptions {
                    let (_, ex_nodes) = lower_core_program(&exception.condition, table);
                    nodes = nodes.saturating_add(ex_nodes);
                }
                let extra = u64::try_from(law.exceptions.len())
                    .unwrap_or(u64::MAX)
                    .saturating_mul(RULE_FUEL);
                (None, None, nodes, extra)
            }
        }
        LawResponse::Invariant { invariant_id, .. } => {
            let (_, invariant) = invariants
                .iter()
                .find(|(_, invariant)| invariant.id.as_str() == invariant_id)
                .ok_or_else(|| refused(format!("{}: missing invariant {invariant_id}", law.id)))?;
            let (predicate, fuel) = lower_invariant(invariant, table)?;
            return Ok((None, predicate, RULE_FUEL.saturating_add(fuel)));
        }
        LawResponse::Action { .. }
        | LawResponse::Transition { .. }
        | LawResponse::TranslationPreserves { .. } => {
            return Err(refused(format!("{}: unsupported law semantics", law.id)));
        }
    };
    Ok((
        condition,
        predicate,
        rule_fuel(nodes).saturating_add(extra_fuel),
    ))
}

impl<E: SqlEngine> HostStore<E> {
    /// MANIFEST-LAWS-1: every invariant and governing law of `object_type`,
    /// as the engine checks it over a dataset of `table`. The first check's
    /// fuel also carries the row's typed-property charge
    /// (`snapshot_observe::observation_typed_fuel`), so the checks' fuel
    /// together bounds what the per-row evaluator charges a row.
    ///
    /// # Errors
    /// `bulk.unsupported_law` for a law the per-row evaluator refuses or one
    /// that reads a link (a dataset row has none), or an unknown type.
    pub fn dataset_checks(
        &self,
        object_type: &str,
        table: &TableSchema,
    ) -> Result<Vec<RuleCheck>, CellError> {
        let model = self.model();
        let catalog = catalog(model);
        let name = ObjectTypeName(object_type.to_owned());
        let invariants = catalog
            .effective_invariants(&name)
            .map_err(|missing| refused(format!("interface {} is missing", missing.as_str())))?;
        let quarantines = |rule_ref: &DataQualityRuleRef, severity| {
            norn_kernel::snapshot_observe::finding_quarantines(&catalog, rule_ref, severity)
                .map_err(|error| CellError::Encoding(error.to_string()))
        };
        let mut checks = Vec::new();
        for (owner, invariant) in &invariants {
            let version = catalog
                .invariant_owner_version(owner)
                .map_err(|error| CellError::Encoding(error.to_string()))?
                .ok_or_else(|| refused("an invariant owner is not retained"))?;
            let rule_ref = DataQualityRuleRef::Invariant {
                owner: owner.clone(),
                invariant_id: invariant.id.clone(),
                version,
            };
            let severity = match invariant.classification {
                norn_ir::ConstraintClass::Integrity => DataQualitySeverity::Error,
                norn_ir::ConstraintClass::Quality => DataQualitySeverity::Warning,
            };
            let (predicate, fuel) = lower_invariant(invariant, table)?;
            checks.push(RuleCheck {
                rule: rule_key(&rule_ref)?,
                label: format!("invariant:{}", invariant.id.as_str()),
                disposition: RuleDisposition::from_holds(quarantines(&rule_ref, severity)?),
                condition: None,
                predicate,
                expect: RuleExpectation::Always,
                fuel,
            });
        }
        let laws = catalog
            .governing_laws(&name)
            .map_err(|error| refused(error.to_string()))?;
        for artifact in laws {
            let (law, rule_ref) = norn_kernel::governing_laws::law_rule(&catalog, &name, artifact)
                .map_err(|error| refused(error.to_string()))?;
            let expect = match &law.modality {
                LawModality::Always {} => RuleExpectation::Always,
                LawModality::Never {} => RuleExpectation::Never,
                LawModality::Eventually {} | LawModality::Until { .. } => {
                    return Err(refused(format!("{}: unsupported law semantics", law.id)));
                }
            };
            let (condition, predicate, fuel) = lower_law_response(&law, &invariants, table)?;
            let severity = severity_of(law.severity);
            checks.push(RuleCheck {
                rule: rule_key(&rule_ref)?,
                label: format!("law:{}", law.id),
                disposition: RuleDisposition::from_holds(quarantines(&rule_ref, severity)?),
                condition,
                predicate,
                expect,
                fuel,
            });
        }
        if let Some(first) = checks.first_mut() {
            first.fuel =
                first
                    .fuel
                    .saturating_add(norn_kernel::snapshot_observe::observation_typed_fuel(
                        &catalog, &name,
                    ));
        }
        Ok(checks)
    }

    /// MANIFEST-LAWS-1: the findings of residue rows, by the per-row
    /// observation path's own evaluation of each row's values
    /// (`snapshot_observe::observation_rule_findings`). LAW-04: only the
    /// rules the engine left to a row are taken from it; the engine's own
    /// decisions of the row's other rules stand.
    ///
    /// # Errors
    /// A row the per-row path cannot evaluate, which refuses the dataset.
    pub fn residue_findings(
        &self,
        object_type: &str,
        table: &TableSchema,
        rows: &[ResidueRow],
    ) -> Result<Vec<RowFinding>, CellError> {
        let model = self.model();
        let catalog = catalog(model);
        let labels: BTreeMap<String, String> = self
            .dataset_checks(object_type, table)?
            .into_iter()
            .map(|check| (check.rule, check.label))
            .collect();
        let mut findings = Vec::new();
        for row in rows {
            let values = row_values(table, &row.values)?;
            let key = FactKey::new(object_type, row.row.to_string());
            for found in
                norn_kernel::snapshot_observe::observation_rule_findings(&catalog, &key, &values)
                    .map_err(|error| refused(error.to_string()))?
            {
                let rule = rule_key(&found.rule_ref)?;
                if !row.rules.contains(&rule) {
                    continue;
                }
                findings.push(RowFinding {
                    row: row.row,
                    label: labels.get(&rule).cloned().unwrap_or_else(|| rule.clone()),
                    rule,
                    holds: found.quarantines,
                });
            }
        }
        Ok(findings)
    }
}

/// A residue row's values as the per-row path stores them.
fn row_values(
    table: &TableSchema,
    values: &BTreeMap<String, Value>,
) -> Result<norn_ir::RuntimeObject, CellError> {
    let mut object = norn_ir::RuntimeObject::new();
    for column in &table.columns {
        let Some(value) = values.get(&column.id) else {
            continue;
        };
        let runtime = match (column.kind, value) {
            (ColumnKind::Integer | ColumnKind::Decimal { .. }, Value::Number(text)) => {
                RuntimeValue::from(
                    norn_ir::Decimal::parse(text)
                        .map_err(|error| CellError::Encoding(error.to_string()))?,
                )
            }
            (ColumnKind::Boolean, Value::Bool(flag)) => RuntimeValue::from(*flag),
            (ColumnKind::Text, Value::Text(text))
            | (ColumnKind::Timestamp | ColumnKind::Date, Value::Instant { text, .. }) => {
                RuntimeValue::from(text.as_str())
            }
            (ColumnKind::Opaque, Value::Json(text)) => RuntimeValue::from_json_text(text)
                .map_err(|error| CellError::Encoding(error.to_string()))?,
            (
                ColumnKind::Text
                | ColumnKind::Integer
                | ColumnKind::Decimal { .. }
                | ColumnKind::Boolean
                | ColumnKind::Timestamp
                | ColumnKind::Date
                | ColumnKind::Opaque,
                _,
            ) => {
                return Err(CellError::Encoding(format!(
                    "a residue value of {} does not match its column",
                    column.id
                )));
            }
        };
        object.insert(column.id.clone(), runtime);
    }
    Ok(object)
}
