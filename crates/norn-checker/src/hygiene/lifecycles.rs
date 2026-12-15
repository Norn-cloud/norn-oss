//! Lifecycle graph and enum-literal diagnostics.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;

use super::index::{Bundle, Object, get, has, items, string};
use super::usage::Uses;
use super::{BundleMode, Diagnostic, warning};

type ObjectEnums<'a> = BTreeMap<&'a str, (BTreeMap<&'a str, &'a [JsonValue]>, Option<&'a str>)>;

pub(super) fn check(
    bundle: &Bundle<'_>,
    uses: &Uses,
    mode: BundleMode,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let types: BTreeMap<_, _> = bundle
        .documents
        .iter()
        .flat_map(|d| {
            items(&d.payload, "propertyTypes")
                .iter()
                .filter_map(|t| Some((string(t, "name")?, get(t, "type")?)))
        })
        .collect();
    let objects: ObjectEnums<'_> = bundle
        .documents
        .iter()
        .filter_map(|d| {
            let obj = d.object()?;
            let enums = obj
                .properties
                .iter()
                .filter_map(|p| {
                    let vals = enum_values(get(p.declaration, "type")?, &types);
                    (!vals.is_empty()).then_some((p.id, vals))
                })
                .collect();
            Some((obj.name, (enums, string(obj.root, "extends"))))
        })
        .collect();
    for doc in &bundle.documents {
        let Some(obj) = doc.object() else { continue };
        if mode == BundleMode::AssembledCell {
            for prop in &obj.properties {
                let Some(vals) = objects.get(obj.name).and_then(|(e, _)| e.get(prop.id)) else {
                    continue;
                };
                let observed = uses
                    .literals
                    .get(&(obj.name.to_owned(), prop.id.to_owned()));
                for val in vals.iter().filter_map(enum_value) {
                    if observed.is_none_or(|l| !has(l, val)) {
                        diagnostics.push(warning(
                            doc.id,
                            "NORN-HYGIENE-DEAD-LITERAL",
                            &prop.path,
                            format!(
                                "Enum value `{val}` of `{}.{}` is never set or matched",
                                obj.name, prop.id
                            ),
                        ));
                    }
                }
            }
        }
        check_states(doc.id, &obj, &objects, diagnostics);
    }
}

fn check_states(
    artifact_id: &str,
    obj: &Object<'_>,
    objects: &ObjectEnums<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for (idx, machine) in items(obj.root, "lifecycles").iter().enumerate() {
        let Some(prop) = string(machine, "property") else {
            continue;
        };
        let initial = strings(items(machine, "initial"));
        let terminal = strings(items(machine, "terminal"));
        let (mut incoming, mut outgoing) = (BTreeSet::new(), BTreeSet::new());
        let mut edges = BTreeMap::<&str, BTreeSet<&str>>::new();
        for tr in items(machine, "transitions") {
            let from = strings(items(tr, "from"));
            if !from.is_empty()
                && let Some(to) = string(tr, "to")
            {
                incoming.insert(to);
                for src in from {
                    outgoing.insert(src);
                    edges.entry(src).or_default().insert(to);
                }
            }
        }
        let mut reachable = initial.clone();
        let mut pending: Vec<&str> = initial.iter().copied().collect();
        while let Some(st) = pending.pop() {
            for &next in edges.get(st).into_iter().flatten() {
                if reachable.insert(next) {
                    pending.push(next);
                }
            }
        }
        let mut declared = BTreeSet::new();
        let mut owner = Some(obj.name);
        for _ in 0..objects.len() {
            let Some((enums, parent)) = owner.and_then(|o| objects.get(o)) else {
                break;
            };
            if let Some(vals) = enums.get(prop) {
                declared.extend(vals.iter().filter_map(enum_value));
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
        let path = format!("{}/lifecycles/{idx}", obj.path);
        for st in declared {
            if !has(&reachable, st) {
                let detail = if has(&incoming, st) {
                    "is unreachable from initial states"
                } else {
                    "has no incoming transition"
                };
                diagnostics.push(warning(
                    artifact_id,
                    "NORN-HYGIENE-UNREACHABLE-STATE",
                    &path,
                    format!("Lifecycle `{}.{prop}` state `{st}` {detail}", obj.name),
                ));
            }
            if !has(&terminal, st) && !has(&outgoing, st) {
                diagnostics.push(warning(
                    artifact_id,
                    "NORN-HYGIENE-DEAD-END-STATE",
                    &path,
                    format!("Lifecycle `{}.{prop}` state `{st}` is non-terminal and has no outgoing transition", obj.name),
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
                let Some(t) = string(ty, "name").and_then(|n| types.get(n)) else {
                    break;
                };
                ty = t;
            }
            _ => return items(ty, "enum"),
        }
    }
    &[]
}

fn enum_value(v: &JsonValue) -> Option<&str> {
    v.as_string().or_else(|| string(v, "value"))
}

fn strings(values: &[JsonValue]) -> BTreeSet<&str> {
    values.iter().filter_map(JsonValue::as_string).collect()
}
