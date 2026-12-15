//! Closed-world dead declarations and unused pack/connector dependencies.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ArtifactKind, JsonValue};

use super::index::{Bundle, Document, flag, get, has, items, string, table_rows};
use super::usage::{Uses, marked};
use super::{Diagnostic, HygieneConfig, warning};

pub(super) fn check(
    bundle: &Bundle<'_>,
    refs: &[BTreeSet<&str>],
    uses: &Uses,
    config: &HygieneConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    check_dead_declarations(bundle, refs, uses, config, diagnostics);
    check_unused_deps(bundle, refs, diagnostics);
}

fn check_dead_declarations(
    bundle: &Bundle<'_>,
    refs: &[BTreeSet<&str>],
    uses: &Uses,
    config: &HygieneConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let named_refs: BTreeSet<_> = bundle
        .documents
        .iter()
        .enumerate()
        .filter(|(_, d)| d.kind != ArtifactKind::Relation)
        .flat_map(|(i, _)| refs.get(i).into_iter().flatten().copied())
        .collect();
    for doc in &bundle.documents {
        if let Some(obj) = doc.object() {
            if !has(&uses.created, obj.name) {
                diagnostics.push(warning(
                    doc.id,
                    "NORN-HYGIENE-DEAD-OBJECT",
                    obj.path,
                    format!(
                        "Object type `{}` has no declared creator, import, or seed",
                        obj.name
                    ),
                ));
            }
            for prop in &obj.properties {
                let audit = is_audit_only_flag(prop.declaration)
                    || audit_only_list(obj.root, prop.id)
                    || audit_only_list(&doc.payload, prop.id)
                    || has(
                        &config.audit_only,
                        &(obj.name.to_owned(), prop.id.to_owned()),
                    )
                    || has(&config.audit_only, &(doc.id.to_owned(), prop.id.to_owned()));
                let reason = match (
                    marked(&uses.read, obj.name, prop.id),
                    marked(&uses.written, obj.name, prop.id),
                    audit,
                ) {
                    (false, true, false) => "written but never read",
                    (true, false, _) => "read but never written or initialized",
                    _ => continue,
                };
                diagnostics.push(warning(
                    doc.id,
                    "NORN-HYGIENE-DEAD-PROPERTY",
                    &prop.path,
                    format!("Property `{}.{}` is {reason}", obj.name, prop.id),
                ));
            }
            for (idx, link) in items(obj.root, "links").iter().enumerate() {
                if let Some(id) = string(link, "id")
                    && !marked(&uses.traversed, obj.name, id)
                {
                    diagnostics.push(warning(
                        doc.id,
                        "NORN-HYGIENE-DEAD-LINK",
                        &format!("{}/links/{idx}", obj.path),
                        format!("Link `{}.{id}` is never created or traversed", obj.name),
                    ));
                }
            }
        }
        if let Some(action) = doc.action_id()
            && !has(&uses.called, action)
            && !has(&uses.called, doc.id)
        {
            diagnostics.push(warning(
                doc.id,
                "NORN-HYGIENE-DEAD-ACTION",
                "/payload/actionId",
                format!(
                    "Action `{action}` is unreachable from declared grants, flows, and triggers"
                ),
            ));
        }
        if doc.kind == ArtifactKind::Relation && !has(&named_refs, doc.id) {
            diagnostics.push(warning(
                doc.id,
                "NORN-HYGIENE-DEAD-LINK",
                "/payload",
                format!("Relation `{}` is never created or traversed", doc.id),
            ));
        }
    }
}

fn check_unused_deps(
    bundle: &Bundle<'_>,
    refs: &[BTreeSet<&str>],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut users = BTreeMap::<String, BTreeSet<&str>>::new();
    let mut packs = BTreeMap::new();
    let mut aliases = BTreeMap::new();
    for doc in &bundle.documents {
        let name = doc
            .object()
            .map(|o| o.name)
            .or_else(|| doc.action_id())
            .or_else(|| string(&doc.payload, "ruleId"));
        if let Some(n) = name {
            aliases.insert(n, doc.id);
        }
    }
    for (idx, doc) in bundle.documents.iter().enumerate() {
        for &r in refs.get(idx).into_iter().flatten() {
            users
                .entry(aliases.get(r).copied().unwrap_or(r).to_owned())
                .or_default()
                .insert(doc.id);
        }
        collect_operations(doc, &mut users);
        if doc.kind == ArtifactKind::BusinessPack {
            let members: BTreeSet<_> = items(&doc.payload, "artifacts")
                .iter()
                .filter_map(|m| string(m, "artifactId"))
                .collect();
            packs.insert(doc.id, (string(&doc.payload, "packId"), members));
        }
    }
    for doc in &bundle.documents {
        if doc.kind == ArtifactKind::Connector {
            let mut ops = items(&doc.payload, "resources")
                .iter()
                .chain(items(&doc.payload, "operations"))
                .filter_map(|o| string(o, "resourceId").or_else(|| string(o, "operationId")));
            if !used_by_other(&users, doc.id, doc.id)
                && !ops.any(|op| used_by_other(&users, &format!("{}.{op}", doc.id), doc.id))
            {
                diagnostics.push(warning(
                    doc.id,
                    "NORN-HYGIENE-UNUSED-CONNECTOR",
                    "/payload",
                    format!(
                        "Connector `{}` has no consumer in the assembled cell",
                        doc.id
                    ),
                ));
            }
        }
        for (i, port) in items(&doc.payload, "toolPorts").iter().enumerate() {
            if let Some(id) = string(port, "id").or_else(|| string(port, "toolPortId"))
                && !used_by_other(&users, id, doc.id)
            {
                diagnostics.push(warning(
                    doc.id,
                    "NORN-HYGIENE-UNUSED-CONNECTOR",
                    &format!("/payload/toolPorts/{i}"),
                    format!("Tool port `{id}` has no consumer in the assembled cell"),
                ));
            }
        }
        for (i, dep) in doc.artifact.dependencies.iter().enumerate() {
            if dep.kind != ArtifactKind::BusinessPack {
                continue;
            }
            let id = dep.artifact_id.as_str();
            let (alias_used, member_used) =
                packs.get(id).map_or((false, false), |(alias, members)| {
                    (
                        alias.is_some_and(|a| used_by_other(&users, a, id)),
                        pack_member_used(&users, members, id),
                    )
                });
            if !used_by_other(&users, id, id) && !member_used && !alias_used {
                diagnostics.push(warning(
                    doc.id,
                    "NORN-HYGIENE-UNUSED-PACK",
                    &format!("/dependencies/{i}"),
                    format!(
                        "Pack dependency `{id}` has no referenced member in the assembled cell"
                    ),
                ));
            }
        }
    }
}

fn collect_operations<'a>(doc: &Document<'a>, users: &mut BTreeMap<String, BTreeSet<&'a str>>) {
    for (_, content, _, row) in table_rows(&doc.payload) {
        for col in items(content, "outputs")
            .iter()
            .filter(|c| matches!(string(c, "field"), Some("commands" | "effects")))
        {
            if let Some(prog) = string(col, "id")
                .and_then(|id| get(row, id))
                .and_then(crate::core_expr::decode_core_program)
            {
                for rec in norn_expr::object_literals(&prog) {
                    for slot in ["connector", "function", "toolPort"] {
                        if let Some(norn_expr::FieldValue::String(id)) = rec.fields.get(slot) {
                            users.entry(id.clone()).or_default().insert(doc.id);
                        }
                    }
                }
            }
        }
    }
}

fn used_by_other(users: &BTreeMap<String, BTreeSet<&str>>, id: &str, owner: &str) -> bool {
    users.get(id).is_some_and(|u| u.iter().any(|x| *x != owner))
}

fn pack_member_used(
    users: &BTreeMap<String, BTreeSet<&str>>,
    members: &BTreeSet<&str>,
    pack: &str,
) -> bool {
    members.iter().any(|m| {
        users
            .get(*m)
            .is_some_and(|u| u.iter().any(|x| *x != pack && !members.contains(x)))
    })
}

fn is_audit_only_flag(decl: &JsonValue) -> bool {
    let has_flag = |v: &JsonValue| flag(v, "auditOnly") || flag(v, "audit_only");
    has_flag(decl)
        || get(decl, "extensions")
            .and_then(|e| get(e, "hygiene/1.0.0"))
            .is_some_and(has_flag)
}

fn audit_only_list(container: &JsonValue, property: &str) -> bool {
    get(container, "extensions")
        .and_then(|e| get(e, "hygiene/1.0.0"))
        .is_some_and(|h| {
            ["auditOnly", "audit_only"]
                .iter()
                .any(|k| items(h, k).iter().any(|e| e.as_string() == Some(property)))
        })
}
