use http::StatusCode;
use norn_cell::error::TypeMisfits;
use norn_cell::{CellError, MAIN_WORLD};

use super::codes;
use crate::privacy::DisclosedObject;
use crate::refusal::{Refusal, RefusalDiagnostic, RefusalSpan};

fn conflict(code: &str, message: &str, explanation: String) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, code, message, explanation)
}

pub(crate) const MISFIT_EXAMPLES: usize = 5;

fn misfit_refusal(types: &[TypeMisfits]) -> Refusal {
    let members: Vec<String> = types
        .iter()
        .flat_map(|ty| {
            ty.members
                .iter()
                .map(move |member| format!("{}.{member}", ty.object_type))
        })
        .collect();
    let mut refusal = conflict(
        codes::MIGRATION_REFUSED,
        "the candidate definitions cannot carry the cell's live data",
        format!(
            "stored records must fit every member this change adds or makes stricter: {}. Correct the records, or give a new field a default. Nothing was changed",
            members.join(", ")
        ),
    );
    refusal.extra.get_or_insert_with(Box::default).misfits = Some(types.to_vec());
    refusal
}

pub(crate) fn readable_misfits(
    mut refusal: Refusal,
    read: impl Fn(&str, &str) -> Option<DisclosedObject>,
) -> Refusal {
    let Some(types) = refusal
        .extra
        .as_mut()
        .and_then(|extra| extra.misfits.take())
    else {
        return refusal;
    };
    let mut count = 0_usize;
    for ty in &types {
        for held in ty.records.iter().filter(|held| held.world == MAIN_WORLD) {
            if held.fields.is_empty() && held.added.is_empty() {
                continue;
            }
            let Some(row) =
                read(&ty.object_type, &held.id).filter(|row| row.version == held.version)
            else {
                continue;
            };
            let shown: Vec<&str> = held
                .fields
                .iter()
                .filter(|field| row.values.contains_key(*field) && !row.masked.contains_key(*field))
                .chain(&held.added)
                .map(String::as_str)
                .collect();
            if shown.is_empty() {
                continue;
            }
            count = count.saturating_add(1);
            if count <= MISFIT_EXAMPLES {
                refusal.diagnostics.push(RefusalDiagnostic::error(
                    codes::LIVE_DATA_VIOLATION,
                    format!(
                        "{} {} does not fit {}",
                        ty.object_type,
                        held.id,
                        shown.join(", ")
                    ),
                    format!("/objects/{}/{}", ty.object_type, held.id),
                ));
            }
        }
    }
    if count > 0 {
        let least = if types.iter().all(|ty| ty.complete) {
            ""
        } else {
            "At least "
        };
        refusal.explanation = format!(
            "{}. {least}{count} of the records you can read do not fit; records that you cannot read, or that fail only on a link, are not counted",
            refusal.explanation
        );
    }
    refusal
}

#[must_use]
pub fn live_law_refusal(error: &CellError) -> Option<Refusal> {
    if let CellError::DefinitionStoredMisfit { types } = error {
        return Some(misfit_refusal(types));
    }
    if let CellError::DefinitionLawUnbounded { object_type, limit } = error {
        return Some(conflict(
            codes::LIVE_DATA_UNBOUNDED,
            "the change would need more stored objects checked than one plan evaluates",
            format!(
                "a change that alters the laws of {object_type} or makes its members stricter is checked against at most {limit} stored objects"
            ),
        ));
    }
    let CellError::DefinitionLawRefused { findings, .. } = error else {
        return None;
    };
    let diagnostics: Vec<RefusalDiagnostic> = findings
        .iter()
        .map(|finding| RefusalDiagnostic {
            code: if finding.unchecked {
                codes::LIVE_DATA_UNCHECKED
            } else {
                codes::LIVE_DATA_VIOLATION
            }
            .to_owned(),
            severity: if finding.unchecked {
                "warning"
            } else {
                "error"
            }
            .to_owned(),
            message: finding.message.clone(),
            law: finding.law.clone(),
            span: Some(RefusalSpan {
                pointer: format!("/objects/{}/{}", finding.object_type, finding.id),
            }),
            witness: None,
        })
        .collect();
    Some(
        held_back(&diagnostics)
            .unwrap_or_else(|| Refusal::host("a refused live-law check carried no finding")),
    )
}

fn held_back(findings: &[RefusalDiagnostic]) -> Option<Refusal> {
    let errors: Vec<RefusalDiagnostic> = findings
        .iter()
        .filter(|finding| finding.severity == "error" || finding.code == codes::LIVE_DATA_UNCHECKED)
        .cloned()
        .collect();
    if errors.is_empty() {
        return None;
    }
    let mut refusal = conflict(
        codes::LIVE_DATA_REFUSED,
        "stored objects break the candidate laws; the definitions are held back",
        format!(
            "{} stored object finding(s); correct the objects or the laws, then plan again. Nothing was changed",
            errors.len()
        ),
    );
    refusal.diagnostics = errors;
    Some(refusal)
}
