//! Find pack declarations and connector operations with no bundle consumer.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ArtifactKind;

use super::index::{Bundle, items, references, string, table_rows};
use super::{Diagnostic, warning};

pub(super) fn check(bundle: &Bundle<'_>, diagnostics: &mut Vec<Diagnostic>) {
    let mut users = BTreeMap::<String, BTreeSet<&str>>::new();
    let mut packs = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    for document in &bundle.documents {
        let name = document
            .object()
            .map(|object| object.name)
            .or_else(|| document.action_id())
            .or_else(|| string(&document.payload, "ruleId"));
        if let Some(name) = name {
            aliases.insert(name, document.id);
        }
    }
    for document in &bundle.documents {
        for reference in references(&document.payload) {
            users
                .entry(
                    aliases
                        .get(reference)
                        .copied()
                        .unwrap_or(reference)
                        .to_owned(),
                )
                .or_default()
                .insert(document.id);
        }
        collect_operations(document, &mut users);
        if document.kind == ArtifactKind::BusinessPack {
            let members = items(&document.payload, "artifacts")
                .iter()
                .filter_map(|member| string(member, "artifactId"))
                .collect::<BTreeSet<_>>();
            packs.insert(document.id, (string(&document.payload, "packId"), members));
        }
    }

    for document in &bundle.documents {
        if document.kind == ArtifactKind::Connector {
            let operations = items(&document.payload, "resources")
                .iter()
                .chain(items(&document.payload, "operations"))
                .filter_map(|operation| {
                    string(operation, "resourceId").or_else(|| string(operation, "operationId"))
                });
            if !used_by_other(&users, document.id, document.id)
                && !operations.into_iter().any(|operation| {
                    used_by_other(&users, &format!("{}.{operation}", document.id), document.id)
                })
            {
                diagnostics.push(warning(
                    document.id,
                    "NORN-HYGIENE-UNUSED-CONNECTOR",
                    "/payload",
                    format!(
                        "Connector `{}` has no consumer in the assembled cell",
                        document.id
                    ),
                ));
            }
        }
        for (index, port) in items(&document.payload, "toolPorts").iter().enumerate() {
            if let Some(id) = string(port, "id").or_else(|| string(port, "toolPortId"))
                && !used_by_other(&users, id, document.id)
            {
                diagnostics.push(warning(
                    document.id,
                    "NORN-HYGIENE-UNUSED-CONNECTOR",
                    &format!("/payload/toolPorts/{index}"),
                    format!("Tool port `{id}` has no consumer in the assembled cell"),
                ));
            }
        }
        for (index, dependency) in document.artifact.dependencies.iter().enumerate() {
            if dependency.kind != ArtifactKind::BusinessPack {
                continue;
            }
            let id = dependency.artifact_id.as_str();
            let (alias_used, member_used) =
                packs.get(id).map_or((false, false), |(alias, members)| {
                    (
                        alias.is_some_and(|alias| used_by_other(&users, alias, id)),
                        pack_member_used(&users, members, id),
                    )
                });
            if !used_by_other(&users, id, id) && !member_used && !alias_used {
                diagnostics.push(warning(
                    document.id,
                    "NORN-HYGIENE-UNUSED-PACK",
                    &format!("/dependencies/{index}"),
                    format!(
                        "Pack dependency `{id}` has no referenced member in the assembled cell"
                    ),
                ));
            }
        }
    }
}

fn collect_operations<'a>(
    document: &super::index::Document<'a>,
    users: &mut BTreeMap<String, BTreeSet<&'a str>>,
) {
    for (_, content, _, row) in table_rows(&document.payload) {
        for column in items(content, "outputs")
            .iter()
            .filter(|column| matches!(string(column, "field"), Some("commands" | "effects")))
        {
            if let Some(cell_val) = string(column, "id").and_then(|id| super::index::get(row, id))
                && let Some(program) = crate::core_expr::decode_core_program(cell_val)
            {
                for record in norn_expr::object_literals(&program) {
                    for slot in ["connector", "function", "toolPort"] {
                        if let Some(norn_expr::FieldValue::String(id)) = record.fields.get(slot) {
                            users.entry(id.clone()).or_default().insert(document.id);
                        }
                    }
                }
            }
        }
    }
}

fn used_by_other(users: &BTreeMap<String, BTreeSet<&str>>, id: &str, owner: &str) -> bool {
    users
        .get(id)
        .is_some_and(|users| users.iter().any(|user| *user != owner))
}

fn pack_member_used(
    users: &BTreeMap<String, BTreeSet<&str>>,
    members: &BTreeSet<&str>,
    pack: &str,
) -> bool {
    members.iter().any(|member| {
        users.get(*member).is_some_and(|users| {
            users
                .iter()
                .any(|user| *user != pack && !members.contains(user))
        })
    })
}
