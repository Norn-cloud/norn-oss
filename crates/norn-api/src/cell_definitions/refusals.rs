use http::StatusCode;
use norn_cell::error::StrandedType;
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

fn stranded_finding(object_type: &str, message: String) -> RefusalDiagnostic {
    let pointer = format!("/objects/{object_type}");
    RefusalDiagnostic::error(codes::READ_ONLY_UNCONFIRMED, message, pointer)
}

fn stranded_refusal(types: &[StrandedType]) -> Refusal {
    let names: Vec<&str> = types.iter().map(|ty| ty.object_type.as_str()).collect();
    let mut refusal = conflict(
        codes::READ_ONLY_UNCONFIRMED,
        "the change takes away the last action that can change stored records",
        format!(
            "after this change no action could change the records of {}. Keep an action that changes them; after a rename, keep both types, each with its actions. To make the records read-only on purpose, name the type in confirmReadOnly. Nothing was changed",
            names.join(", ")
        ),
    );
    refusal.diagnostics = names
        .iter()
        .map(|name| {
            stranded_finding(
                name,
                format!("Records of {name} could no longer be changed."),
            )
        })
        .collect();
    refusal.extra.get_or_insert_with(Box::default).misfits = Some(StoredMisfits {
        types: Vec::new(),
        repeats: Vec::new(),
        stranded: types.to_vec(),
    });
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
        .map_or_default(|bytes| String::from_utf8_lossy(&bytes).into_owned());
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
    for (ty, finding) in misfits.stranded.iter().zip(&mut refusal.diagnostics) {
        let name = ty.object_type.as_str();
        let count = ty
            .records
            .iter()
            .filter(|held| current(name, &held.world, &held.id, held.version).is_some())
            .count();
        if count > 0 {
            let start = if ty.complete { "" } else { "at least " };
            finding.message = format!(
                "Records of {name} could no longer be changed: {start}{count} of those you can read."
            );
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
            stranded: Vec::new(),
        }));
    }
    if let CellError::DefinitionRecordsStranded { types } = error {
        return Some(stranded_refusal(types));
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{MAIN_WORLD, Refusal, StoredMisfits, misfit_refusal, readable_misfits};
    use crate::objects::NornObjectRecord;
    use crate::privacy::{DisclosedObject, NornMaskMode, NornMaskedProperty};
    use hegel::generators as gs;
    use norn_cell::error::{RecordAt, RepeatedKey, StoredMisfit, TypeMisfits};
    use std::collections::BTreeMap;

    const TYPE: &str = "demo.Item";
    const NAMES: [&str; 2] = ["left", "right"];

    struct Field {
        name: &'static str,
        value: u8,
        masked: bool,
        fails: bool,
    }

    struct Held {
        id: String,
        readable: bool,
        world: &'static str,
        shown_version: u64,
        fields: [Field; 2],
        added: bool,
    }

    impl Held {
        fn draw(tc: &hegel::TestCase, at: usize) -> Self {
            let flag = || tc.draw(gs::booleans());
            Self {
                id: format!("item-{at}"),
                readable: flag(),
                world: if flag() || flag() {
                    MAIN_WORLD
                } else {
                    "trial"
                },
                shown_version: if flag() || flag() { 1 } else { 2 },
                fields: NAMES.map(|name| Field {
                    name,
                    value: tc.draw(crate::ints(0_u8, 1)),
                    masked: flag(),
                    fails: flag(),
                }),
                added: flag(),
            }
        }

        fn row(&self) -> Option<DisclosedObject> {
            let mask = |_field: &Field| NornMaskedProperty {
                mode: NornMaskMode::Pseudonym,
                markings: vec!["demo.private".to_owned()],
                revealable: true,
            };
            let text = |field: &Field| {
                let kind = if field.masked { "secret" } else { "open" };
                format!("{kind}-{}", field.value).as_str().into()
            };
            self.readable.then(|| {
                DisclosedObject::as_projected(NornObjectRecord {
                    object_type: TYPE.to_owned(),
                    id: self.id.clone(),
                    scope: "org_demo/dev".to_owned(),
                    version: self.shown_version,
                    values: self
                        .fields
                        .iter()
                        .map(|field| (field.name.to_owned(), text(field)))
                        .collect(),
                    masked: self
                        .fields
                        .iter()
                        .filter(|field| field.masked)
                        .map(|field| (field.name.to_owned(), mask(field)))
                        .collect(),
                })
            })
        }

        fn current(&self) -> bool {
            self.readable && self.world == MAIN_WORLD && self.shown_version == 1
        }

        fn misfit(&self, visible_only: bool) -> Option<StoredMisfit> {
            if visible_only && !self.current() {
                return None;
            }
            let fields: Vec<String> = self
                .fields
                .iter()
                .filter(|field| field.fails && !(visible_only && field.masked))
                .map(|field| field.name.to_owned())
                .collect();
            let added: Vec<String> = self.added.then(|| "fresh".to_owned()).into_iter().collect();
            (!fields.is_empty() || !added.is_empty()).then(|| StoredMisfit {
                world: self.world.to_owned(),
                id: self.id.clone(),
                version: 1,
                fields,
                added,
                links: Vec::new(),
            })
        }
    }

    fn misfits(
        held: &[Held],
        key: usize,
        complete: bool,
        visible_only: bool,
    ) -> (StoredMisfits, usize) {
        let records: Vec<StoredMisfit> = held
            .iter()
            .filter_map(|item| item.misfit(visible_only))
            .collect();
        let mut groups = BTreeMap::<Vec<u8>, Vec<RecordAt>>::new();
        for item in held {
            let mut keyed = item.fields.iter().take(key);
            if visible_only && (!item.current() || keyed.any(|field| field.masked)) {
                continue;
            }
            let value = item.fields.iter().take(key).map(|field| field.value);
            groups.entry(value.collect()).or_default().push(RecordAt {
                world: item.world.to_owned(),
                id: item.id.clone(),
                version: 1,
            });
        }
        let groups: Vec<_> = groups.into_values().filter(|all| all.len() > 1).collect();
        let repeated: usize = groups.iter().map(Vec::len).sum();
        let count = repeated.saturating_add(records.len());
        let types = vec![TypeMisfits {
            object_type: TYPE.to_owned(),
            members: NAMES.map(str::to_owned).to_vec(),
            records,
            complete,
        }];
        let repeats = vec![RepeatedKey {
            object_type: TYPE.to_owned(),
            fields: NAMES
                .iter()
                .take(key)
                .map(|&name| name.to_owned())
                .collect(),
            groups,
            complete: true,
        }];
        (
            StoredMisfits {
                types,
                repeats,
                stranded: Vec::new(),
            },
            count,
        )
    }

    fn told(held: &[Held], misfits: StoredMisfits) -> Refusal {
        readable_misfits(misfit_refusal(misfits), |object_type, id| {
            held.iter()
                .find(|item| object_type == TYPE && item.id == id)
                .and_then(Held::row)
        })
    }

    #[hegel::test(crate::hegel_cases(256))]
    fn a_refusal_tells_only_what_the_caller_may_see_in_each_field(tc: hegel::TestCase) {
        let size = tc.draw(crate::ints(0_usize, 7));
        let held: Vec<Held> = (0..size).map(|at| Held::draw(&tc, at)).collect();
        let key = tc.draw(crate::ints(1_usize, 2));
        let complete = tc.draw(gs::booleans());
        let (visible, count) = misfits(&held, key, complete, true);
        let found = told(&held, misfits(&held, key, complete, false).0);
        assert_eq!(found, told(&held, visible));
        let text = format!("{found:?}");
        assert!(!text.contains("secret"), "{text}");
        let start = if complete { "" } else { "At least " };
        let counted = format!("Nothing was changed. {start}{count} of the records");
        assert_eq!(found.explanation.contains(&counted), count > 0, "{text}");
        assert_eq!(
            found.explanation.contains("of the records you can read"),
            count > 0
        );
    }
}
