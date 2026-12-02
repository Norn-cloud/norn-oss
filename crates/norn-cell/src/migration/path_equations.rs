//! PATH-EQ-1 install proof (HOST-INSTALL-LIVE-1): a definitions install that
//! adds or changes a path equation, or makes an existing one apply to another
//! concrete type, proves it on every live main-world subject before it commits.
//! Each subject is evaluated by the kernel's commit-time check over the stored
//! graph, in bounded pages, as candidate governing laws are.

use norn_ir::ObjectTypeName;
use norn_ir::entity::PathEquation;
use norn_kernel::governing_laws::LawEvaluationError;
use norn_kernel::{CommitError, FactKey, TypeCatalog};

use super::{InvariantScanCursor, MAX_LAW_CHECKED_OBJECTS, query_invariant_object_page};
use crate::engine::{SqlEngine, SqlRow};
use crate::error::{CellError, DefinitionLawFinding};
use crate::host::GuardView;
use crate::model::Model;
use crate::read::StoreReader;

const PAGE: usize = 500;

/// The `(owner, equation)` pairs that apply to concrete type `name` in `model`.
fn applicable<'m>(model: &'m Model, name: &str) -> Vec<(&'m ObjectTypeName, &'m PathEquation)> {
    model
        .path_equations()
        .iter()
        .filter(|(owner, _)| model.is_a(name, owner.as_str()))
        .flat_map(|(owner, equations)| equations.iter().map(move |equation| (owner, equation)))
        .collect()
}

/// Evaluate every candidate path equation the installed model does not
/// already enforce on each live object it newly governs. A violation, or an
/// object it cannot be evaluated on, refuses the install with a finding that
/// names the subject. Returns how many objects were evaluated.
pub(crate) fn validate_candidate_path_equations<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    post_backfill: bool,
) -> Result<u64, CellError> {
    if candidate.path_equations().is_empty() {
        return Ok(0);
    }
    let catalog = candidate.type_catalog();
    // After a backfill the candidate's projection holds the live rows.
    let active = if post_backfill { candidate } else { previous };
    let reader = StoreReader::new(engine, active);
    let view = GuardView(&reader);
    let mut checked: u64 = 0;
    let mut findings = Vec::new();
    for object_type in candidate.object_types() {
        let name = object_type.name.as_str();
        // Before a backfill, a type the installed model lacks has no live objects.
        if !active.has_type(name) {
            continue;
        }
        let enforced = applicable(previous, name);
        let pending: Vec<_> = applicable(candidate, name)
            .into_iter()
            .filter(|pair| !enforced.contains(pair))
            .collect();
        if pending.is_empty() {
            continue;
        }
        let Some(root) = active.tables(name)?.first().copied() else {
            return Err(CellError::DefinitionMigrationRefused(format!(
                "the root table of `{name}` is unavailable for the path equation check"
            )));
        };
        let mut cursor: Option<InvariantScanCursor> = None;
        loop {
            let rows = query_invariant_object_page(
                engine,
                &root.table,
                &[name.to_owned()],
                cursor.as_ref(),
                PAGE,
            )?;
            if rows.is_empty() {
                break;
            }
            for values in rows {
                let row = SqlRow(values);
                let world: String = row.get(0)?;
                let id: String = row.get(1)?;
                cursor = Some(InvariantScanCursor {
                    world: world.clone(),
                    id: id.clone(),
                });
                if world != crate::MAIN_WORLD {
                    continue;
                }
                checked = checked.saturating_add(1);
                if checked > MAX_LAW_CHECKED_OBJECTS {
                    return Err(CellError::DefinitionLawUnbounded {
                        object_type: name.to_owned(),
                        limit: MAX_LAW_CHECKED_OBJECTS,
                    });
                }
                let key = FactKey::new(name, id);
                for (owner, equation) in &pending {
                    findings.extend(evaluate(&catalog, &view, owner, equation, &key));
                }
            }
        }
    }
    if findings.is_empty() {
        Ok(checked)
    } else {
        Err(CellError::DefinitionLawRefused { findings, checked })
    }
}

/// One subject under one equation: `None` when it holds.
fn evaluate<E: SqlEngine>(
    catalog: &TypeCatalog<'_>,
    view: &GuardView<'_, '_, E>,
    owner: &ObjectTypeName,
    equation: &PathEquation,
    key: &FactKey,
) -> Option<DefinitionLawFinding> {
    let (name, id) = (key.object_type.as_str(), key.key.as_str());
    let law = format!("{}.{}", owner.as_str(), equation.id);
    let paths = format!("{} = {}", equation.left.join("."), equation.right.join("."));
    let (message, unchecked) =
        match norn_kernel::check_live_path_equation(catalog, view, owner, equation, key) {
            Ok(()) => return None,
            Err(CommitError::Law {
                reason: LawEvaluationError::PathEquation,
                ..
            }) => (
                format!(
                    "{name} {id} breaks path equation {law} ({paths}): core.graph.invalid_link"
                ),
                false,
            ),
            Err(reason) => (
                format!(
                    "{name} {id} was not evaluated under path equation {law} ({paths}): {reason}"
                ),
                true,
            ),
        };
    Some(DefinitionLawFinding {
        object_type: name.to_owned(),
        id: id.to_owned(),
        law: (!unchecked).then_some(law),
        message,
        unchecked,
    })
}
