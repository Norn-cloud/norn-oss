//! Exact-duplicate definition detection (`NORN-OBJ-001`).

use std::collections::BTreeMap;

use super::finding;
use super::model::{LintSet, Owned};
use crate::Diagnostic;

/// Diagnostic codes of the duplicate-definition rule.
pub mod codes {
    pub const DUPLICATE_DEFINITION: &str = "ontology.lint.duplicate_definition";
}

#[must_use]
pub(crate) fn lint_duplicates(set: &LintSet<'_>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    duplicates_of(
        "object type",
        &set.object_types,
        |d| d.name.as_str(),
        |d| !d.properties.is_empty() || !d.links.is_empty(),
        |d| serde_json::to_value(d).ok(),
        &mut out,
    );
    duplicates_of(
        "interface",
        &set.interfaces,
        |d| d.name.as_str(),
        |d| !d.properties.is_empty() || !d.links.is_empty(),
        |d| serde_json::to_value(d).ok(),
        &mut out,
    );
    duplicates_of(
        "property type",
        &set.property_types,
        |d| d.name.as_str(),
        |_| true,
        |d| serde_json::to_value(d).ok(),
        &mut out,
    );
    out
}

fn duplicates_of<T>(
    what: &str,
    defs: &[Owned<'_, T>],
    name: impl Fn(&T) -> &str,
    eligible: impl Fn(&T) -> bool,
    serialize: impl Fn(&T) -> Option<serde_json::Value>,
    out: &mut Vec<Diagnostic>,
) {
    let ordered = defs
        .iter()
        .filter(|o| !o.is_candidate())
        .chain(defs.iter().filter(|o| o.is_candidate()));
    let mut first_by_key: BTreeMap<String, &Owned<'_, T>> = BTreeMap::new();
    for owned in ordered {
        if !eligible(&owned.def) {
            continue;
        }
        let Some(key) = serialize(&owned.def).and_then(structure_key) else {
            continue;
        };
        match first_by_key.get(&key) {
            Some(first) if name(&first.def) != name(&owned.def) && owned.is_candidate() => {
                out.push(finding(
                    codes::DUPLICATE_DEFINITION,
                    format!(
                        "{what} {} has exactly the structure of {what} {} (artifact {}); reuse or extend it instead of redefining it",
                        name(&owned.def),
                        name(&first.def),
                        first.artifact.artifact_id
                    ),
                    &owned.artifact.artifact_id,
                    Some(owned.at("/name")),
                ));
            }
            Some(_) => {}
            None => {
                first_by_key.insert(key, owned);
            }
        }
    }
}

fn structure_key(mut value: serde_json::Value) -> Option<String> {
    if let Some(obj) = value.as_object_mut() {
        obj.remove("name");
        obj.remove("status");
    }
    strip_descriptions(&mut value);
    String::from_utf8(norn_canonical::legacy_canonicalize_value(&value).ok()?).ok()
}

fn is_data_member(key: &str) -> bool {
    matches!(key, "default" | "schema" | "extensions")
}

pub(super) fn strip_descriptions(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(obj) => {
            obj.remove("description");
            for (k, child) in obj.iter_mut() {
                if !is_data_member(k) {
                    strip_descriptions(child);
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(strip_descriptions),
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {}
    }
}
