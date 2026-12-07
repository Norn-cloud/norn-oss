//! Closed-world dead declarations in an assembled cell.

use std::collections::BTreeSet;

use norn_ir::{ArtifactKind, JsonValue};

use super::index::{Bundle, flag, get, has, items, references, string};
use super::usage::{Uses, marked};
use super::{Diagnostic, HygieneConfig, warning};

pub(super) fn check(
    bundle: &Bundle<'_>,
    uses: &Uses,
    config: &HygieneConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let named_refs: BTreeSet<_> = bundle
        .documents
        .iter()
        .filter(|document| document.kind != ArtifactKind::Relation)
        .flat_map(|document| references(&document.payload))
        .collect();
    for document in &bundle.documents {
        if let Some(object) = document.object() {
            if !has(&uses.created, object.name) {
                diagnostics.push(warning(
                    document.id,
                    "NORN-HYGIENE-DEAD-OBJECT",
                    object.path,
                    format!(
                        "Object type `{}` has no declared creator, import, or seed",
                        object.name
                    ),
                ));
            }
            for property in &object.properties {
                let audit = is_audit_only_flag(property.declaration)
                    || audit_only_list(object.root, property.id)
                    || audit_only_list(&document.payload, property.id)
                    || has(
                        &config.audit_only,
                        &(object.name.to_owned(), property.id.to_owned()),
                    )
                    || has(
                        &config.audit_only,
                        &(document.id.to_owned(), property.id.to_owned()),
                    );
                let read = marked(&uses.read, object.name, property.id);
                let written = marked(&uses.written, object.name, property.id);
                let reason = match (read, written, audit) {
                    (false, true, false) => "written but never read",
                    (true, false, _) => "read but never written or initialized",
                    _ => continue,
                };
                diagnostics.push(warning(
                    document.id,
                    "NORN-HYGIENE-DEAD-PROPERTY",
                    &property.path,
                    format!("Property `{}.{}` is {reason}", object.name, property.id),
                ));
            }
            for (index, link) in items(object.root, "links").iter().enumerate() {
                if let Some(id) = string(link, "id")
                    && !marked(&uses.traversed, object.name, id)
                {
                    diagnostics.push(warning(
                        document.id,
                        "NORN-HYGIENE-DEAD-LINK",
                        &format!("{}/links/{index}", object.path),
                        format!("Link `{}.{id}` is never created or traversed", object.name),
                    ));
                }
            }
        }
        if let Some(action) = document.action_id()
            && !has(&uses.called, action)
            && !has(&uses.called, document.id)
        {
            diagnostics.push(warning(
                document.id,
                "NORN-HYGIENE-DEAD-ACTION",
                "/payload/actionId",
                format!(
                    "Action `{action}` is unreachable from declared grants, flows, and triggers"
                ),
            ));
        }
        if document.kind == ArtifactKind::Relation && !has(&named_refs, document.id) {
            diagnostics.push(warning(
                document.id,
                "NORN-HYGIENE-DEAD-LINK",
                "/payload",
                format!("Relation `{}` is never created or traversed", document.id),
            ));
        }
    }
}

fn is_audit_only_flag(declaration: &JsonValue) -> bool {
    let direct = ["auditOnly", "audit_only"]
        .into_iter()
        .any(|key| flag(declaration, key));
    if direct {
        return true;
    }
    get(declaration, "extensions")
        .and_then(|ext| get(ext, "hygiene/1.0.0"))
        .is_some_and(|hygiene| {
            ["auditOnly", "audit_only"]
                .into_iter()
                .any(|key| flag(hygiene, key))
        })
}

fn audit_only_list(container: &JsonValue, property: &str) -> bool {
    let Some(extensions) = get(container, "extensions") else {
        return false;
    };
    let Some(hygiene) = get(extensions, "hygiene/1.0.0") else {
        return false;
    };
    ["auditOnly", "audit_only"].iter().any(|key| {
        items(hygiene, key)
            .iter()
            .any(|entry| entry.as_string() == Some(property))
    })
}
