use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactEnvelope, MarkingId};
use serde_json::Value;

use super::{EXT, SLOT, Site, World, array, at, codes, holds};

pub(super) fn check(
    declared: &[(&ArtifactEnvelope, Value)],
    candidate_start: usize,
    world: &World,
    out: &mut Vec<crate::Diagnostic>,
) {
    let mut editors: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    let mut granted: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (_, payload) in declared {
        let ext = at(payload, EXT);
        let contract = at(ext, "/action/contract");
        if let (Some(field), Some(object), Some(action)) = (
            at(ext, "/proseEdit").as_str(),
            at(contract, "/bindings/0/objectType").as_str(),
            at(contract, "/actionId").as_str(),
        ) {
            editors.insert((object, field), action);
        }
        if at(payload, "/policyId").is_string() {
            for rule in array(at(payload, "/rules")) {
                let roles = array(at(rule, "/allOf"))
                    .iter()
                    .flat_map(|condition| array(at(condition, "/role/anyOf")))
                    .filter_map(Value::as_str);
                for action in array(at(rule, "/actions")).iter().filter_map(Value::as_str) {
                    granted.entry(action).or_default().extend(roles.clone());
                }
            }
        }
    }
    for (artifact, payload) in declared.iter().skip(candidate_start) {
        let object = at(at(payload, EXT), "/object");
        let Some(name) = at(object, "/name").as_str() else {
            continue;
        };
        for (field, property) in at(object, "/properties").as_object().into_iter().flatten() {
            if at(property, "/prose").as_bool() != Some(true) {
                continue;
            }
            let editor = editors
                .get(&(name, field.as_str()))
                .and_then(|action| Some((*action, granted.get(*action)?)));
            let finding = editor.map_or_else(
                || {
                    Some(format!(
                        "{name}.{field}: no access policy lets any role edit this T.prose field; grant Norn.edits({}, {field:?}) or state roles",
                        name.rsplit_once('.').map_or(name, |(_, local)| local)
                    ))
                },
                |(action, roles)| unable(world, (name, field), action, roles),
            );
            let Some(finding) = finding else {
                continue;
            };
            Site {
                artifact: &artifact.artifact_id,
                out,
            }
            .push(
                codes::PROSE_NO_EDITOR,
                &format!("{SLOT}/object/properties/{field}/prose"),
                finding,
            );
        }
    }
}

fn unable(
    world: &World,
    (name, field): (&str, &str),
    action: &str,
    roles: &BTreeSet<&str>,
) -> Option<String> {
    let access = world
        .actions
        .get(action)
        .and_then(|edit| at(edit, "/access").as_str());
    let mut markings = world.row_markings(name);
    markings.extend(world.property_markings(name, field));
    let able = |role: &str| {
        markings.iter().all(|marking| {
            [&world.declassifies, &world.policies]
                .into_iter()
                .all(|rights| {
                    access
                        .and_then(|policy| rights.get(policy))
                        .is_some_and(|grants| holds(grants, marking.as_str(), role))
                })
        })
    };
    let unable: Vec<&str> = roles.iter().copied().filter(|role| !able(role)).collect();
    if unable.is_empty() {
        return None;
    }
    let markings: Vec<&str> = markings.iter().map(MarkingId::as_str).collect();
    Some(format!(
        "{name}.{field}: {} may edit this T.prose field but lacks declassify or reveal for {}; state both for each role that edits it, or remove the grant",
        unable.join(", "),
        markings.join(", ")
    ))
}
