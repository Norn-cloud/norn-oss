//! Compact `SourceSchemaIR` checks: validates datasets, fields, constraints,
//! code sets, timestamps, and source identity.

use std::collections::BTreeSet;

use norn_ir::TimezonePolicy;
use norn_ir::source_schema::{
    CodeSet, ConstraintKind, EvidenceRef, Origin, SourceConstraint, SourceSchemaIr,
};

use crate::object_types::valid_timestamp;
use crate::property_types::error;
use crate::{Diagnostic, Span};

/// Stable `source_schema.validation.*` codes.
pub mod codes {
    /// The document does not decode as a `SourceSchemaIR` document.
    pub const INVALID_DOCUMENT: &str = "source_schema.validation.invalid_document";
    /// A source namespace component contains a control character.
    pub const INVALID_SOURCE_IDENTITY: &str = "source_schema.validation.invalid_source_identity";
    /// A required name or id is blank.
    pub const BLANK_VALUE: &str = "source_schema.validation.blank_value";
    /// Two entries of one list share an id.
    pub const DUPLICATE_ID: &str = "source_schema.validation.duplicate_id";
    /// A dataset id names no declared dataset.
    pub const UNKNOWN_DATASET: &str = "source_schema.validation.unknown_dataset";
    /// Two fields of one dataset share a name or an ordinal.
    pub const DUPLICATE_FIELD: &str = "source_schema.validation.duplicate_field";
    /// A field name names no field of its dataset.
    pub const UNKNOWN_FIELD: &str = "source_schema.validation.unknown_field";
    /// An origin the list does not admit.
    pub const PROMOTED_INFERENCE: &str = "source_schema.validation.promoted_inference";
    /// A constraint's target or expression does not fit its kind.
    pub const CONSTRAINT_SHAPE: &str = "source_schema.validation.constraint_shape";
    /// A code set is empty or repeats a value.
    pub const DUPLICATE_CODE: &str = "source_schema.validation.duplicate_code";
    /// An evidence reference is malformed.
    pub const INVALID_EVIDENCE: &str = "source_schema.validation.invalid_evidence";
    /// A timestamp is not RFC 3339 with an explicit offset.
    pub const INVALID_TIMESTAMP: &str = "source_schema.validation.invalid_timestamp";
}

/// Decode a `SourceSchemaIR` document from its wire JSON and check it.
pub fn decode_source_schema(value: &serde_json::Value) -> Result<SourceSchemaIr, Vec<Diagnostic>> {
    let document: SourceSchemaIr = serde_json::from_value(value.clone()).map_err(|decode| {
        vec![error(
            codes::INVALID_DOCUMENT,
            format!("the document is not a SourceSchemaIR document: {decode}"),
            Span::pointer(""),
        )]
    })?;
    let findings = check_source_schema(&document);
    if findings.is_empty() {
        Ok(document)
    } else {
        Err(findings)
    }
}

/// Check a decoded `SourceSchemaIR` document.
#[must_use]
pub fn check_source_schema(document: &SourceSchemaIr) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    check_source_identity(document, &mut out);
    for (field, value) in [
        ("source/system", document.source.system.as_str()),
        ("source/instance", document.source.instance.as_str()),
        ("adapter/name", document.adapter.name.as_str()),
        ("adapter/version", document.adapter.version.as_str()),
    ] {
        if value.trim().is_empty() {
            out.push(error(
                codes::BLANK_VALUE,
                format!("{field} must not be blank"),
                Span::pointer(format!("/{field}")),
            ));
        }
    }
    if !valid_timestamp(&document.observed_at, TimezonePolicy::Offset) {
        out.push(error(
            codes::INVALID_TIMESTAMP,
            "observedAt must be RFC 3339 with an explicit offset".into(),
            Span::pointer("/observedAt"),
        ));
    }
    check_evidence(&document.raw_metadata, "/rawMetadata", &mut out);

    let mut datasets = BTreeSet::new();
    for (index, ds) in document.datasets.iter().enumerate() {
        check_id(&ds.id, "datasets", index, &mut datasets, &mut out);
    }

    let mut fields_by_ds: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut ordinals: BTreeSet<(&str, u64)> = BTreeSet::new();
    for (index, field) in document.fields.iter().enumerate() {
        let base = format!("/fields/{index}");
        if !datasets.contains(field.dataset.as_str()) {
            out.push(error(
                codes::UNKNOWN_DATASET,
                format!("unknown dataset {:?}", field.dataset),
                Span::pointer(format!("{base}/dataset")),
            ));
        }
        if field.name.trim().is_empty() {
            out.push(error(
                codes::BLANK_VALUE,
                "field name must not be blank".into(),
                Span::pointer(format!("{base}/name")),
            ));
        } else if !fields_by_ds.insert((field.dataset.as_str(), field.name.as_str())) {
            out.push(error(
                codes::DUPLICATE_FIELD,
                format!(
                    "duplicate field {:?} in dataset {:?}",
                    field.name, field.dataset
                ),
                Span::pointer(format!("{base}/name")),
            ));
        }
        if !ordinals.insert((field.dataset.as_str(), field.ordinal.0)) {
            out.push(error(
                codes::DUPLICATE_FIELD,
                format!(
                    "duplicate ordinal {} in dataset {:?}",
                    field.ordinal.0, field.dataset
                ),
                Span::pointer(format!("{base}/ordinal")),
            ));
        }
    }

    let mut constraint_ids = BTreeSet::new();
    for (index, c) in document.constraints.iter().enumerate() {
        check_id(&c.id, "constraints", index, &mut constraint_ids, &mut out);
        check_constraint(c, index, &datasets, &fields_by_ds, &mut out);
    }

    let mut code_set_ids = BTreeSet::new();
    for (index, cs) in document.code_sets.iter().enumerate() {
        check_id(&cs.id, "codeSets", index, &mut code_set_ids, &mut out);
        check_code_set(cs, index, &datasets, &fields_by_ds, &mut out);
    }
    out
}

pub(crate) fn source_identity_has_control_chars(value: &str) -> bool {
    value.chars().any(char::is_control)
}

pub(crate) fn check_source_identity(document: &SourceSchemaIr, out: &mut Vec<Diagnostic>) {
    for (pointer, value) in [
        ("/source/system", document.source.system.as_str()),
        ("/source/instance", document.source.instance.as_str()),
    ] {
        if source_identity_has_control_chars(value) {
            out.push(error(
                codes::INVALID_SOURCE_IDENTITY,
                "source identity must not contain control characters".into(),
                Span::pointer(pointer),
            ));
        }
    }
}

fn check_id<'a>(
    id: &'a str,
    list: &str,
    index: usize,
    seen: &mut BTreeSet<&'a str>,
    out: &mut Vec<Diagnostic>,
) {
    let pointer = format!("/{list}/{index}/id");
    if id.trim().is_empty() {
        out.push(error(
            codes::BLANK_VALUE,
            format!("{list}[{index}].id must not be blank"),
            Span::pointer(pointer),
        ));
    } else if !seen.insert(id) {
        out.push(error(
            codes::DUPLICATE_ID,
            format!("duplicate id {id:?} in {list}"),
            Span::pointer(pointer),
        ));
    }
}

fn check_evidence(evidence: &EvidenceRef, pointer: &str, out: &mut Vec<Diagnostic>) {
    let valid_hash = evidence.sha256.len() == 64
        && evidence
            .sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if evidence.uri.trim().is_empty() || !valid_hash {
        out.push(error(
            codes::INVALID_EVIDENCE,
            "evidence reference requires non-blank uri and 64-char lower-case hex sha256".into(),
            Span::pointer(pointer),
        ));
    }
}

fn check_constraint(
    c: &SourceConstraint,
    index: usize,
    datasets: &BTreeSet<&str>,
    fields: &BTreeSet<(&str, &str)>,
    out: &mut Vec<Diagnostic>,
) {
    let base = format!("/constraints/{index}");
    if c.origin == Origin::ObservedCandidate {
        out.push(error(
            codes::PROMOTED_INFERENCE,
            "constraint origin must be declared or inferred".into(),
            Span::pointer(format!("{base}/origin")),
        ));
    }
    if !datasets.contains(c.dataset.as_str()) {
        out.push(error(
            codes::UNKNOWN_DATASET,
            format!("unknown dataset {:?}", c.dataset),
            Span::pointer(format!("{base}/dataset")),
        ));
    }
    for (fi, field) in c.fields.iter().enumerate() {
        if !fields.contains(&(c.dataset.as_str(), field.as_str())) {
            out.push(error(
                codes::UNKNOWN_FIELD,
                format!("unknown field {field:?} in dataset {:?}", c.dataset),
                Span::pointer(format!("{base}/fields/{fi}")),
            ));
        }
    }
    let is_ref = matches!(
        c.kind,
        ConstraintKind::ForeignKey | ConstraintKind::LogicalReference | ConstraintKind::ParentChild
    );
    if is_ref {
        match &c.target {
            Some(target) if target.fields.len() == c.fields.len() => {
                if !datasets.contains(target.dataset.as_str()) {
                    out.push(error(
                        codes::UNKNOWN_DATASET,
                        format!("unknown target dataset {:?}", target.dataset),
                        Span::pointer(format!("{base}/target/dataset")),
                    ));
                }
            }
            _ => out.push(error(
                codes::CONSTRAINT_SHAPE,
                "reference constraint requires target with matching field count".into(),
                Span::pointer(format!("{base}/target")),
            )),
        }
    } else if c.kind == ConstraintKind::Check
        && c.expression.as_deref().is_none_or(|e| e.trim().is_empty())
    {
        out.push(error(
            codes::CONSTRAINT_SHAPE,
            "check constraint requires non-blank expression".into(),
            Span::pointer(format!("{base}/expression")),
        ));
    }
}

fn check_code_set(
    cs: &CodeSet,
    index: usize,
    datasets: &BTreeSet<&str>,
    fields: &BTreeSet<(&str, &str)>,
    out: &mut Vec<Diagnostic>,
) {
    let base = format!("/codeSets/{index}");
    if cs.origin == Origin::Inferred {
        out.push(error(
            codes::PROMOTED_INFERENCE,
            "code set origin must be declared or observed_candidate".into(),
            Span::pointer(format!("{base}/origin")),
        ));
    }
    if !datasets.contains(cs.dataset.as_str()) {
        out.push(error(
            codes::UNKNOWN_DATASET,
            format!("unknown dataset {:?}", cs.dataset),
            Span::pointer(format!("{base}/dataset")),
        ));
    }
    if !fields.contains(&(cs.dataset.as_str(), cs.field.as_str())) {
        out.push(error(
            codes::UNKNOWN_FIELD,
            format!("unknown field {:?} in dataset {:?}", cs.field, cs.dataset),
            Span::pointer(format!("{base}/field")),
        ));
    }
    let mut seen = BTreeSet::new();
    if cs.values.is_empty() || cs.values.iter().any(|v| !seen.insert(v.value.as_str())) {
        out.push(error(
            codes::DUPLICATE_CODE,
            "code set must be non-empty with unique codes".into(),
            Span::pointer(format!("{base}/values")),
        ));
    }
}
