//! Monotone source-ACL guard for [`super`]: a candidate mapping that widens
//! its mirrored source ACL is a security widening requiring approval.

use std::collections::BTreeSet;

use norn_ir::mapping::source_acl::{ExternalSubjectKind, SourceAclMapping};
use serde_json::Value;

use super::{Narrowing, push_narrowing};

/// The distinct members of `from` absent from `kept`, in order.
fn missing<T: Ord + Clone>(
    from: impl IntoIterator<Item = T>,
    kept: impl IntoIterator<Item = T>,
) -> Vec<T> {
    let kept: BTreeSet<T> = kept.into_iter().collect();
    let from: BTreeSet<T> = from.into_iter().collect();
    from.difference(&kept).cloned().collect()
}

fn owned<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    ids.into_iter().map(str::to_owned).collect()
}

fn fields(list: &[String]) -> impl Iterator<Item = &str> {
    list.iter().map(String::as_str)
}

fn markings(acl: &SourceAclMapping) -> impl Iterator<Item = (&str, &str)> {
    let bound = acl.markings.iter();
    bound.map(|binding| (binding.label.as_str(), binding.marking.0.as_str()))
}

fn bindings(acl: &SourceAclMapping) -> impl Iterator<Item = (&str, ExternalSubjectKind, &str)> {
    let bound = acl.bindings.iter();
    bound.map(|binding| {
        (
            binding.external_id.as_str(),
            binding.kind,
            binding.norn_key.as_str(),
        )
    })
}

/// The connector, dataset, and envelope fields that tie envelopes to rows.
fn source(acl: &SourceAclMapping) -> [(&'static str, &str); 6] {
    [
        ("connectorId", acl.connector_id.as_str()),
        ("sourceSystem", acl.source_system.as_str()),
        ("dataset", acl.dataset.as_str()),
        ("sourceObjectIdField", acl.source_object_id_field.as_str()),
        ("aclVersionField", acl.acl_version_field.as_str()),
        ("syncedAtField", acl.synced_at_field.as_str()),
    ]
}

/// Flag a candidate mapping that drops its mirrored source ACL, rebinds the
/// connector, source system, dataset, or an envelope field (object id, ACL
/// version, sync time), lengthens the freshness TTL, drops or rebinds a
/// sensitivity marking (or a sensitivity field), adds or rebinds a principal
/// binding, drops a containing-group field, or adds a grant field. Tightening
/// the TTL, adding markings, and dropping grants or bindings are not flagged.
pub(super) fn diff(artifact_id: &str, old: &Value, new: &Value, out: &mut Vec<Narrowing>) {
    let parse = |payload: &Value| {
        payload
            .get("sourceAcl")
            .and_then(|acl| serde_json::from_value::<SourceAclMapping>(acl.clone()).ok())
    };
    let Some(old) = parse(old) else {
        return;
    };
    let mut widened = |kind: &str, ids: Vec<String>, detail: &str| {
        if !ids.is_empty() {
            push_narrowing(out, kind, artifact_id, None, None, ids, detail.to_owned());
        }
    };
    let Some(new) = parse(new) else {
        let detail = "mapping no longer mirrors its source ACL";
        widened("source_acl_removed", vec![old.connector_id], detail);
        return;
    };
    let rebound = missing(source(&old), source(&new)).into_iter();
    let rebound = owned(rebound.map(|(field, _)| field));
    let detail = "source ACL connector, dataset, or envelope field rebound";
    widened("source_acl_source_rebound", rebound, detail);
    if new.freshness_ttl_ms > old.freshness_ttl_ms {
        let (from, to) = (old.freshness_ttl_ms, new.freshness_ttl_ms);
        let detail = format!("source ACL freshnessTtlMs widened from {from} to {to}");
        widened("source_acl_ttl_widened", vec![to.to_string()], &detail);
    }
    let labels = missing(markings(&old), markings(&new)).into_iter();
    let mut dropped = owned(labels.map(|(label, _)| label));
    let sensitivity = (&old.sensitivity_fields, &new.sensitivity_fields);
    dropped.extend(owned(missing(fields(sensitivity.0), fields(sensitivity.1))));
    let detail = "source ACL sensitivity marking dropped or rebound";
    widened("source_acl_marking_dropped", dropped, detail);
    let added = missing(bindings(&new), bindings(&old)).into_iter();
    let added = owned(added.map(|(external_id, _, _)| external_id));
    let detail = "source ACL principal binding added or rebound";
    widened("source_acl_binding_widened", added, detail);
    let mut scope = owned(missing(
        fields(&old.group_fields),
        fields(&new.group_fields),
    ));
    for (candidate, installed) in [
        (&new.owner_fields, &old.owner_fields),
        (&new.writer_fields, &old.writer_fields),
        (&new.reader_fields, &old.reader_fields),
    ] {
        scope.extend(owned(missing(fields(candidate), fields(installed))));
    }
    let detail = "source ACL group field dropped or grant field added";
    widened("source_acl_scope_widened", scope, detail);
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "fixtures")]
mod tests {
    use serde_json::json;

    #[test]
    fn source_acl_widening_is_flagged_and_tightening_is_not() {
        let bind = |id: &str| json!({"externalId": id, "kind": "principal", "nornKey": id, "evidence": "ok"});
        let mark = |label: &str, marking: &str| json!({"label": label, "marking": marking});
        let acl = json!({"connectorId": "drive", "sourceSystem": "docs", "dataset": "files",
            "freshnessTtlMs": 500, "sourceObjectIdField": "id", "aclVersionField": "v", "syncedAtField": "at",
            "readerFields": ["r"], "groupFields": ["g"], "sensitivityFields": ["s"],
            "markings": [mark("Secret", "pii.contact")], "bindings": [bind("ann")]});
        for case in [
            json!([null, ["source_acl_removed"]]),
            json!([{"freshnessTtlMs": 900}, ["source_acl_ttl_widened"]]),
            json!([{"syncedAtField": "t"}, ["source_acl_source_rebound"]]),
            json!([{"connectorId": "chat", "dataset": "rows"}, ["source_acl_source_rebound"]]),
            json!([{"markings": [], "sensitivityFields": []}, ["source_acl_marking_dropped"]]),
            json!([{"markings": [mark("Secret", "public")]}, ["source_acl_marking_dropped"]]),
            json!([{"bindings": [bind("ann"), bind("bob")]}, ["source_acl_binding_widened"]]),
            json!([{"groupFields": [], "ownerFields": ["o"]}, ["source_acl_scope_widened"]]),
            json!([{"freshnessTtlMs": 100, "readerFields": [], "bindings": [],
                "markings": [mark("Secret", "pii.contact"), mark("T", "pii.top")]}, []]),
        ] {
            let (patch, expected) = (&case[0], &case[1]);
            let mut candidate = json!({});
            if let Some(patch) = patch.as_object() {
                candidate = json!({"sourceAcl": acl});
                let narrowed = candidate["sourceAcl"].as_object_mut().expect("acl");
                narrowed.extend(patch.clone());
            }
            let mut out = Vec::new();
            super::diff("m", &json!({"sourceAcl": acl}), &candidate, &mut out);
            let kinds: Vec<&str> = out.iter().map(|item| item.kind.as_str()).collect();
            assert_eq!(json!(kinds), *expected, "{patch}");
        }
    }
}
