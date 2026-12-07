//! Lifecycle graph and enum-literal diagnostics.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;

use super::index::{Bundle, get, has, items, string};
use super::usage::Uses;
use super::{BundleMode, Diagnostic, warning};

pub(super) fn check(
    bundle: &Bundle<'_>,
    uses: &Uses,
    mode: BundleMode,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let types: BTreeMap<_, _> = bundle
        .documents
        .iter()
        .flat_map(|document| {
            items(&document.payload, "propertyTypes")
                .iter()
                .filter_map(|ty| Some((string(ty, "name")?, get(ty, "type")?)))
        })
        .collect();
    let objects: BTreeMap<_, _> = bundle
        .documents
        .iter()
        .filter_map(|doc| {
            let object = doc.object()?;
            let enums = object
                .properties
                .iter()
                .filter_map(|property| {
                    let values = enum_values(get(property.declaration, "type")?, &types);
                    (!values.is_empty()).then_some((property.id, values))
                })
                .collect::<BTreeMap<_, _>>();
            Some((object.name, (enums, string(object.root, "extends"))))
        })
        .collect();
    for document in &bundle.documents {
        let Some(object) = document.object() else {
            continue;
        };

        for property in &object.properties {
            let Some(values) = objects
                .get(object.name)
                .and_then(|(enums, _)| enums.get(property.id))
            else {
                continue;
            };
            if mode != BundleMode::AssembledCell {
                continue;
            }
            let observed = uses
                .literals
                .get(&(object.name.to_owned(), property.id.to_owned()));
            for value in values.iter().filter_map(enum_value) {
                if observed.is_none_or(|literals| !has(literals, value)) {
                    diagnostics.push(warning(
                        document.id,
                        "NORN-HYGIENE-DEAD-LITERAL",
                        &property.path,
                        format!(
                            "Enum value `{value}` of `{}.{}` is never set or matched",
                            object.name, property.id
                        ),
                    ));
                }
            }
        }
        check_states(document.id, &object, &objects, diagnostics);
    }
}

type ObjectEnums<'a> = BTreeMap<&'a str, (BTreeMap<&'a str, &'a [JsonValue]>, Option<&'a str>)>;

fn check_states(
    artifact_id: &str,
    object: &super::index::Object<'_>,
    objects: &ObjectEnums<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (index, machine) in items(object.root, "lifecycles").iter().enumerate() {
        let Some(property) = string(machine, "property") else {
            continue;
        };
        let initial = strings(items(machine, "initial"));
        let terminal = strings(items(machine, "terminal"));
        let mut incoming = BTreeSet::new();
        let mut outgoing = BTreeSet::new();
        let mut edges = BTreeMap::<&str, BTreeSet<&str>>::new();
        for transition in items(machine, "transitions") {
            let from = strings(items(transition, "from"));
            if !from.is_empty()
                && let Some(to) = string(transition, "to")
            {
                incoming.insert(to);
                for source in from {
                    outgoing.insert(source);
                    edges.entry(source).or_default().insert(to);
                }
            }
        }
        let mut reachable = initial.clone();
        let mut pending: Vec<&str> = initial.iter().copied().collect();
        while let Some(state) = pending.pop() {
            for &next in edges.get(state).into_iter().flatten() {
                if reachable.insert(next) {
                    pending.push(next);
                }
            }
        }
        let mut declared = BTreeSet::new();
        let mut owner = Some(object.name);
        for _ in 0..objects.len() {
            let Some((enums, parent)) = owner.and_then(|owner| objects.get(owner)) else {
                break;
            };
            if let Some(values) = enums.get(property) {
                declared.extend(values.iter().filter_map(enum_value));
                break;
            }
            owner = *parent;
        }
        declared.extend(
            initial
                .iter()
                .chain(&terminal)
                .chain(&incoming)
                .chain(&outgoing),
        );
        let path = format!("{}/lifecycles/{index}", object.path);
        for state in declared {
            if !has(&reachable, state) {
                let detail = if !has(&incoming, state) {
                    "has no incoming transition"
                } else {
                    "is unreachable from initial states"
                };
                diagnostics.push(warning(
                    artifact_id,
                    "NORN-HYGIENE-UNREACHABLE-STATE",
                    &path,
                    format!(
                        "Lifecycle `{}.{property}` state `{state}` {detail}",
                        object.name
                    ),
                ));
            }
            if !has(&terminal, state) && !has(&outgoing, state) {
                diagnostics.push(warning(
                    artifact_id,
                    "NORN-HYGIENE-DEAD-END-STATE",
                    &path,
                    format!(
                        "Lifecycle `{}.{property}` state `{state}` is non-terminal \
                         and has no outgoing transition",
                        object.name
                    ),
                ));
            }
        }
    }
}

fn enum_values<'a>(
    mut ty: &'a JsonValue,
    types: &BTreeMap<&str, &'a JsonValue>,
) -> &'a [JsonValue] {
    for _ in 0..=types.len() {
        match string(ty, "kind") {
            Some("enum") => return items(ty, "values"),
            Some("ref") => {
                let Some(target) = string(ty, "name").and_then(|name| types.get(name)) else {
                    break;
                };
                ty = target;
            }
            _ => return items(ty, "enum"),
        }
    }
    &[]
}

fn enum_value(value: &JsonValue) -> Option<&str> {
    value.as_string().or_else(|| string(value, "value"))
}

fn strings(values: &[JsonValue]) -> BTreeSet<&str> {
    values.iter().filter_map(JsonValue::as_string).collect()
}
