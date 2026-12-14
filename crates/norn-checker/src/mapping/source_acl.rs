//! `sourceAcl` checks: a declared source-ACL mirror is fail-closed.

use std::collections::BTreeSet;

use norn_ir::mapping::MappingIr;
use norn_ir::mapping::source_acl::{
    MAX_FRESHNESS_TTL_MS, MIN_FRESHNESS_TTL_MS, SourceAclMapping, freshness_ttl_in_bounds,
    valid_external_id, valid_sensitivity_label,
};
use norn_ir::source_schema::SourceSchemaIr;

use super::{codes, input_fields};
use crate::property_types::error;
use crate::{Diagnostic, Span};

/// A declared source-ACL mirror is not fail-closed.
pub const INVALID_SOURCE_ACL: &str = "mapping.validation.invalid_source_acl";
/// A source-ACL field is not a field of the declared dataset.
pub const UNKNOWN_SOURCE_ACL_FIELD: &str = "mapping.model.unknown_source_acl_field";

fn at(rest: &[&str]) -> Span {
    Span::from_segments(std::iter::once("sourceAcl").chain(rest.iter().copied()))
}

/// Every finding for the mapping's `sourceAcl`, if it declares one; the
/// field checks run only when `source` is given.
pub(super) fn check(mapping: &MappingIr, source: Option<&SourceSchemaIr>) -> Vec<Diagnostic> {
    mapping
        .source_acl
        .as_deref()
        .map_or_else(Vec::new, |acl| check_acl(acl, source))
}

fn check_acl(acl: &SourceAclMapping, source: Option<&SourceSchemaIr>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut fail = |code: &'static str, msg: String, rest: &[&str]| {
        out.push(error(code, msg, at(rest)));
    };
    if !freshness_ttl_in_bounds(acl.freshness_ttl_ms) {
        fail(
            INVALID_SOURCE_ACL,
            format!(
                "freshnessTtlMs {} is outside {MIN_FRESHNESS_TTL_MS}..={MAX_FRESHNESS_TTL_MS}",
                acl.freshness_ttl_ms
            ),
            &["freshnessTtlMs"],
        );
    }
    if !valid_external_id(&acl.connector_id) || !valid_external_id(&acl.source_system) {
        fail(
            INVALID_SOURCE_ACL,
            "connectorId and sourceSystem must be exact, non-public ids".to_owned(),
            &["connectorId"],
        );
    }
    if acl.owner_fields.is_empty() && acl.reader_fields.is_empty() && acl.writer_fields.is_empty() {
        fail(
            INVALID_SOURCE_ACL,
            "declare an owner, reader, or writer field; a source ACL never falls back to public visibility"
                .to_owned(),
            &["readerFields"],
        );
    }
    let mut external_ids = BTreeSet::new();
    for (i, b) in acl.bindings.iter().enumerate() {
        if !valid_external_id(&b.external_id)
            || !valid_external_id(&b.norn_key)
            || b.evidence.trim().is_empty()
            || !external_ids.insert(b.external_id.as_str())
        {
            let idx = i.to_string();
            fail(
                INVALID_SOURCE_ACL,
                format!(
                    "binding {:?} needs a unique exact non-public external id, a Norn key, and review evidence",
                    b.external_id
                ),
                &["bindings", idx.as_str()],
            );
        }
    }
    let mut labels = BTreeSet::new();
    for (i, b) in acl.markings.iter().enumerate() {
        if !valid_sensitivity_label(&b.label) || !labels.insert(b.label.as_str()) {
            let idx = i.to_string();
            fail(
                INVALID_SOURCE_ACL,
                format!(
                    "sensitivity label {:?} is empty, inexact, or duplicated",
                    b.label
                ),
                &["markings", idx.as_str()],
            );
        }
    }
    check_fields(acl, source, &mut out);
    out
}

fn check_fields(
    acl: &SourceAclMapping,
    source: Option<&SourceSchemaIr>,
    out: &mut Vec<Diagnostic>,
) {
    let mut fail = |code: &'static str, msg: String, rest: &[&str]| {
        out.push(error(code, msg, at(rest)));
    };
    let declared = source.map(|s| input_fields(s, &acl.dataset));
    if let Some(None) = declared {
        fail(
            codes::UNKNOWN_DATASET,
            format!(
                "dataset {:?} is not declared by the source schema",
                acl.dataset
            ),
            &["dataset"],
        );
    }
    let roles: [(&str, &[String]); 8] = [
        (
            "sourceObjectIdField",
            std::slice::from_ref(&acl.source_object_id_field),
        ),
        (
            "aclVersionField",
            std::slice::from_ref(&acl.acl_version_field),
        ),
        ("syncedAtField", std::slice::from_ref(&acl.synced_at_field)),
        ("ownerFields", &acl.owner_fields),
        ("readerFields", &acl.reader_fields),
        ("writerFields", &acl.writer_fields),
        ("groupFields", &acl.group_fields),
        ("sensitivityFields", &acl.sensitivity_fields),
    ];
    for (role, names) in roles {
        let mut seen = BTreeSet::new();
        for name in names {
            if name.trim().is_empty() || !seen.insert(name.as_str()) {
                fail(
                    INVALID_SOURCE_ACL,
                    format!("{role} field {name:?} is empty or repeated"),
                    &[role],
                );
            } else if let Some(Some(fields)) = &declared
                && !fields.contains_key(name)
            {
                fail(
                    UNKNOWN_SOURCE_ACL_FIELD,
                    format!(
                        "{role} field {name:?} is not a field of dataset {:?}",
                        acl.dataset
                    ),
                    &[role],
                );
            }
        }
    }
}
