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

use norn_checker::transform::{RowArithmetic, RowComparison, RowExpr};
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

/// Lower one admitted ZEN source over `self` and count its row-tree nodes
/// (MANIFEST-LAWS-1 S2) in a single parse.
fn lower_and_count(source: &str, table: &TableSchema) -> (Option<RowPredicate>, u64) {
    let Some(tree) = norn_kernel::governing_laws::law_row_tree(source) else {
        return (None, 0);
    };
    let nodes = tree_nodes(&tree);
    let predicate = lower(&tree).filter(|lowered| lowered.kind(table).is_some());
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

fn tree_nodes(tree: &RowExpr) -> u64 {
    let children = match tree {
        RowExpr::Null
        | RowExpr::Bool(_)
        | RowExpr::Number(_)
        | RowExpr::Text(_)
        | RowExpr::Column(_) => 0,
        RowExpr::Not(inner) | RowExpr::Negate(inner) => tree_nodes(inner),
        RowExpr::Arithmetic(_, a, b)
        | RowExpr::Compare(_, a, b)
        | RowExpr::And(a, b)
        | RowExpr::Or(a, b)
        | RowExpr::Coalesce(a, b) => tree_nodes(a).saturating_add(tree_nodes(b)),
        RowExpr::Conditional(c, a, b) => tree_nodes(c)
            .saturating_add(tree_nodes(a))
            .saturating_add(tree_nodes(b)),
    };
    children.saturating_add(1)
}

fn lower(tree: &RowExpr) -> Option<RowPredicate> {
    use RowPredicate as P;
    let pair = |a: &RowExpr, b: &RowExpr| Some((Box::new(lower(a)?), Box::new(lower(b)?)));
    Some(match tree {
        RowExpr::Null => P::Null,
        RowExpr::Bool(flag) => P::Bool(*flag),
        RowExpr::Number(number) => P::Number(number.canonical()),
        RowExpr::Text(text) => P::Text(text.clone()),
        RowExpr::Column(name) => P::Column(name.clone()),
        RowExpr::Not(inner) => P::Not(Box::new(lower(inner)?)),
        RowExpr::Negate(inner) => P::Negate(Box::new(lower(inner)?)),
        RowExpr::Arithmetic(op, a, b) => {
            let (a, b) = pair(a, b)?;
            match op {
                RowArithmetic::Add => P::Add(a, b),
                RowArithmetic::Subtract => P::Subtract(a, b),
                RowArithmetic::Multiply => P::Multiply(a, b),
            }
        }
        RowExpr::Compare(op, a, b) => {
            let (a, b) = pair(a, b)?;
            match op {
                RowComparison::Equal => P::Equal(a, b),
                RowComparison::NotEqual => P::NotEqual(a, b),
                RowComparison::Less => P::Less(a, b),
                RowComparison::LessOrEqual => P::LessOrEqual(a, b),
                RowComparison::Greater => P::Greater(a, b),
                RowComparison::GreaterOrEqual => P::GreaterOrEqual(a, b),
            }
        }
        RowExpr::And(a, b) => {
            let (a, b) = pair(a, b)?;
            P::And(a, b)
        }
        RowExpr::Or(a, b) => {
            let (a, b) = pair(a, b)?;
            P::Or(a, b)
        }
        RowExpr::Coalesce(a, b) => {
            if matches!(a.as_ref(), RowExpr::Null) {
                lower(b)?
            } else {
                lower(a)?
            }
        }
        RowExpr::Conditional(c, a, b) => P::Conditional(
            Box::new(lower(c)?),
            Box::new(lower(a)?),
            Box::new(lower(b)?),
        ),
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
                    let (lowered, nodes) = lower_and_count(condition.as_str(), table);
                    (lowered.map(Some), nodes)
                }
                None => (Some(None), 0),
            };
            let (expr_pred, expr_nodes) = lower_and_count(expression.as_str(), table);
            let mut nodes = expr_nodes.saturating_add(cond_nodes);
            if law.exceptions.is_empty() {
                match condition {
                    Some(condition) => (condition, expr_pred, nodes, 0),
                    None => (None, None, nodes, 0),
                }
            } else {
                for exception in &law.exceptions {
                    let (_, ex_nodes) = lower_and_count(exception.condition.as_str(), table);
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
            let (condition, predicate, fuel) = lower_law_response(&law, &invariants, table)?;
            let severity = severity_of(law.severity);
            checks.push(RuleCheck {
                rule: rule_key(&rule_ref)?,
                label: format!("law:{}", law.id),
                disposition: RuleDisposition::from_holds(quarantines(&rule_ref, severity)?),
                condition,
                predicate,
                expect: RuleExpectation::from_bool(matches!(law.modality, LawModality::Always {})),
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
