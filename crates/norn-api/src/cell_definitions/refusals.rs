use http::StatusCode;
use norn_cell::{CellError, MAIN_WORLD};

use super::codes;
use crate::privacy::DisclosedObject;
use crate::refusal::{Refusal, RefusalDiagnostic, RefusalSpan, StoredMisfits};

fn conflict(code: &str, message: &str, explanation: String) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, code, message, explanation)
}

const MISFIT_EXAMPLES: usize = 5;
const SHOWN_VALUE_CHARS: usize = 80;

fn misfit_refusal(misfits: StoredMisfits) -> Refusal {
    let members: Vec<String> = misfits
        .types
        .iter()
        .flat_map(|ty| {
            ty.members
                .iter()
                .map(move |member| format!("{}.{member}", ty.object_type))
        })
        .collect();
    let rules: Vec<String> = misfits
        .repeats
        .iter()
        .map(|rule| format!("{} ({})", rule.object_type, rule.fields.join(", ")))
        .collect();
    let mut needs = Vec::new();
    if !members.is_empty() {
        needs.push(format!(
            "stored records must fit every member this change adds or makes stricter: {}",
            members.join(", ")
        ));
    }
    if !rules.is_empty() {
        needs.push(format!(
            "stored records must not repeat a value that this change makes unique: {}",
            rules.join(", ")
        ));
    }
    let mut refusal = conflict(
        codes::MIGRATION_REFUSED,
        "the candidate definitions cannot carry the cell's live data",
        format!(
            "{}. Correct the records, or give a new field a default. Nothing was changed",
            needs.join("; ")
        ),
    );
    refusal.extra.get_or_insert_with(Box::default).misfits = Some(misfits);
    refusal
}

struct Shown {
    count: usize,
    examples: Vec<RefusalDiagnostic>,
}

impl Shown {
    fn add(
        &mut self,
        records: usize,
        (object_type, id): (&str, &str),
        message: impl FnOnce() -> String,
    ) {
        self.count = self.count.saturating_add(records);
        if self.examples.len() < MISFIT_EXAMPLES {
            self.examples.push(RefusalDiagnostic::error(
                codes::LIVE_DATA_VIOLATION,
                message(),
                format!("/objects/{object_type}/{id}"),
            ));
        }
    }
}

fn shows(row: &DisclosedObject, field: &str) -> bool {
    row.values.contains_key(field) && !row.masked.contains_key(field)
}

fn shown_value(row: &DisclosedObject, field: &str) -> String {
    let text = row
        .values
        .get(field)
        .and_then(|value| value.canonical_json().ok())
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default();
    if text.chars().count() > SHOWN_VALUE_CHARS {
        let start: String = text.chars().take(SHOWN_VALUE_CHARS).collect();
        format!("{field} {start}…")
    } else {
        format!("{field} {text}")
    }
}

pub(crate) fn readable_misfits(
    mut refusal: Refusal,
    read: impl Fn(&str, &str) -> Option<DisclosedObject>,
) -> Refusal {
    let Some(misfits) = refusal
        .extra
        .as_mut()
        .and_then(|extra| extra.misfits.take())
    else {
        return refusal;
    };
    let current = |object_type: &str, world: &str, id: &str, version: u64| {
        (world == MAIN_WORLD)
            .then(|| read(object_type, id))
            .flatten()
            .filter(|row| row.version == version)
    };
    let mut shown = Shown {
        count: 0,
        examples: Vec::new(),
    };
    for ty in &misfits.types {
        let name = ty.object_type.as_str();
        for held in &ty.records {
            if held.fields.is_empty() && held.added.is_empty() {
                continue;
            }
            let Some(row) = current(name, &held.world, &held.id, held.version) else {
                continue;
            };
            let fields: Vec<&str> = held
                .fields
                .iter()
                .filter(|field| shows(&row, field))
                .chain(&held.added)
                .map(String::as_str)
                .collect();
            if !fields.is_empty() {
                shown.add(1, (name, &held.id), || {
                    format!("{name} {} does not fit {}", held.id, fields.join(", "))
                });
            }
        }
    }
    for rule in &misfits.repeats {
        let name = rule.object_type.as_str();
        for group in &rule.groups {
            let rows: Vec<DisclosedObject> = group
                .iter()
                .filter_map(|held| current(name, &held.world, &held.id, held.version))
                .filter(|row| rule.fields.iter().all(|field| shows(row, field)))
                .collect();
            let [first, second, ..] = rows.as_slice() else {
                continue;
            };
            shown.add(rows.len(), (name, &first.id), || {
                let values: Vec<String> = rule
                    .fields
                    .iter()
                    .map(|field| shown_value(first, field))
                    .collect();
                format!(
                    "{} {name} records have {}, such as {} and {}",
                    rows.len(),
                    values.join(", "),
                    first.id,
                    second.id
                )
            });
        }
    }
    if shown.count > 0 {
        let whole = misfits.types.iter().all(|ty| ty.complete)
            && misfits.repeats.iter().all(|rule| rule.complete);
        refusal.explanation = format!(
            "{}. {}{} of the records you can read do not fit; records that you cannot read, or that fail only on a link, are not counted",
            refusal.explanation,
            if whole { "" } else { "At least " },
            shown.count
        );
        refusal.diagnostics = shown.examples;
    }
    refusal
}

#[must_use]
pub fn live_law_refusal(error: &CellError) -> Option<Refusal> {
    if let CellError::DefinitionStoredMisfit { types, repeats } = error {
        return Some(misfit_refusal(StoredMisfits {
            types: types.clone(),
            repeats: repeats.clone(),
        }));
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
