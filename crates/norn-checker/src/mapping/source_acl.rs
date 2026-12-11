//! `sourceAcl` checks: a declared source-ACL mirror is fail-closed.
//!
//! Locally ([`INVALID_SOURCE_ACL`]): `freshnessTtlMs` lies within
//! [`MIN_FRESHNESS_TTL_MS`]`..=`[`MAX_FRESHNESS_TTL_MS`]; the connector id,
//! source system, and every binding id and Norn key are exact ids that are not
//! public-audience tokens; every label is exact (a label named `Public` only
//! adds a marking); binding ids and labels are unique and every binding
//! carries review evidence; at least one owner, reader, or writer field is
//! declared, so no record can fall back to public visibility; and no field
//! name is empty or repeated within its role.
//!
//! Against the bound source schema: the dataset is declared
//! ([`super::codes::UNKNOWN_DATASET`]) and every named field is one of its
//! fields ([`UNKNOWN_SOURCE_ACL_FIELD`]).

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
/// field checks run only when `source` is given. See the module docs.
pub(super) fn check(mapping: &MappingIr, source: Option<&SourceSchemaIr>) -> Vec<Diagnostic> {
    mapping
        .source_acl
        .as_deref()
        .map_or_else(Vec::new, |acl| check_acl(acl, source))
}

fn check_acl(acl: &SourceAclMapping, source: Option<&SourceSchemaIr>) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if !freshness_ttl_in_bounds(acl.freshness_ttl_ms) {
        out.push(error(
            INVALID_SOURCE_ACL,
            format!(
                "freshnessTtlMs {} is outside {MIN_FRESHNESS_TTL_MS}..={MAX_FRESHNESS_TTL_MS}",
                acl.freshness_ttl_ms
            ),
            at(&["freshnessTtlMs"]),
        ));
    }
    if !valid_external_id(&acl.connector_id) || !valid_external_id(&acl.source_system) {
        out.push(error(
            INVALID_SOURCE_ACL,
            "connectorId and sourceSystem must be exact, non-public ids".to_owned(),
            at(&["connectorId"]),
        ));
    }
    if acl.owner_fields.is_empty() && acl.reader_fields.is_empty() && acl.writer_fields.is_empty() {
        out.push(error(
            INVALID_SOURCE_ACL,
            "declare an owner, reader, or writer field; a source ACL never falls back to public visibility"
                .to_owned(),
            at(&["readerFields"]),
        ));
    }
    let mut external_ids = BTreeSet::new();
    for (index, binding) in acl.bindings.iter().enumerate() {
        if !valid_external_id(&binding.external_id)
            || !valid_external_id(&binding.norn_key)
            || binding.evidence.trim().is_empty()
            || !external_ids.insert(binding.external_id.as_str())
        {
            out.push(error(
                INVALID_SOURCE_ACL,
                format!(
                    "binding {:?} needs a unique exact non-public external id, a Norn key, and review evidence",
                    binding.external_id
                ),
                at(&["bindings", index.to_string().as_str()]),
            ));
        }
    }
    let mut labels = BTreeSet::new();
    for (index, binding) in acl.markings.iter().enumerate() {
        if !valid_sensitivity_label(&binding.label) || !labels.insert(binding.label.as_str()) {
            out.push(error(
                INVALID_SOURCE_ACL,
                format!(
                    "sensitivity label {:?} is empty, inexact, or duplicated",
                    binding.label
                ),
                at(&["markings", index.to_string().as_str()]),
            ));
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
    let declared = source.map(|source| input_fields(source, &acl.dataset));
    if let Some(None) = declared {
        out.push(error(
            codes::UNKNOWN_DATASET,
            format!(
                "dataset {:?} is not declared by the source schema",
                acl.dataset
            ),
            at(&["dataset"]),
        ));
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
                out.push(error(
                    INVALID_SOURCE_ACL,
                    format!("{role} field {name:?} is empty or repeated"),
                    at(&[role]),
                ));
            } else if let Some(Some(fields)) = &declared
                && !fields.contains_key(name)
            {
                out.push(error(
                    UNKNOWN_SOURCE_ACL_FIELD,
                    format!(
                        "{role} field {name:?} is not a field of dataset {:?}",
                        acl.dataset
                    ),
                    at(&[role]),
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, from_str, from_value, json};
    type Row = Map<String, Value>;
    const SCHEMA: &str = include_str!("../../../norn-ir/tests/fixtures/source_schema/frappe.json");
    #[test]
    fn source_acl_admission_is_fail_closed() -> Result<(), serde_json::Error> {
        let (mut base, cases): (Row, Vec<(Row, Value)>) = from_value(json!([
            {"connectorId": "erp", "sourceSystem": "frappe", "dataset": "Customer", "freshnessTtlMs": 60000, "sourceObjectIdField": "name", "aclVersionField": "customer_type", "syncedAtField": "customer_name", "readerFields": ["custom_loyalty_tier"], "bindings": [{"externalId": "u1", "kind": "principal", "nornKey": "p1", "evidence": "ok"}]},
            [[{}, []], [{"freshnessTtlMs": 0}, ["mapping.validation.invalid_source_acl"]], [{"freshnessTtlMs": 604_800_001_u64}, ["mapping.validation.invalid_source_acl"]], [{"sourceSystem": "*"}, ["mapping.validation.invalid_source_acl"]], [{"dataset": "Nope"}, ["mapping.model.unknown_dataset"]],
             [{"readerFields": [], "bindings": [{"externalId": "Public", "kind": "group", "nornKey": "g", "evidence": ""}]}, ["mapping.validation.invalid_source_acl", "mapping.validation.invalid_source_acl"]], [{"writerFields": ["missing", "missing"]}, ["mapping.model.unknown_source_acl_field", "mapping.validation.invalid_source_acl"]], [{"markings": [{"label": " Public", "marking": "pii.contact"}]}, ["mapping.validation.invalid_source_acl"]]]]))?;
        for label in ["Public", "Everyone", "*"] {
            let markings = json!([{"label": label, "marking": "pii"}]);
            base.insert("markings".to_owned(), markings);
            for (patch, want) in &cases {
                let acl = Value::Object(base.clone().into_iter().chain(patch.clone()).collect());
                let found = super::check_acl(&from_value(acl)?, Some(&from_str(SCHEMA)?));
                let codes: Value = found.iter().map(|d| d.code.as_str()).collect();
                assert_eq!(&codes, want);
            }
        }
        Ok(())
    }
}
