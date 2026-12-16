use std::collections::BTreeMap;

use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::Value;

use crate::{Diagnostic, SourceSpan};

pub(crate) const COST_EXCEEDS_BUDGET: &str = "expr.cost.exceeds_budget";

pub(crate) type ExpressionLocations = BTreeMap<usize, SourceSpan>;

pub(crate) fn convert(
    artifact: &ArtifactEnvelope,
    legacy: Vec<norn_ir::Diagnostic>,
    mut locations: ExpressionLocations,
    document: Option<&Value>,
) -> Vec<Diagnostic> {
    legacy
        .into_iter()
        .enumerate()
        .map(|(index, finding)| {
            let mut diagnostic = match document {
                Some(document) => Diagnostic::from_legacy_in(finding, document),
                None => Diagnostic::from_legacy(finding),
            };
            if let Some(span) = &mut diagnostic.span
                && diagnostic.code == COST_EXCEEDS_BUDGET
            {
                span.expression = locations.remove(&index);
                span.source_path
                    .clone_from(&artifact.provenance.source_path);
            }
            diagnostic
        })
        .collect()
}

pub(crate) fn attach_source_span(diagnostic: &mut Diagnostic, source: Option<SourceSpan>) {
    if diagnostic.code == COST_EXCEEDS_BUDGET
        && let Some(span) = &mut diagnostic.span
    {
        span.source = source;
    }
}

pub(crate) fn attach_source_spans(
    diagnostics: &mut [Diagnostic],
    spans: &BTreeMap<String, SourceSpan>,
) {
    for diagnostic in diagnostics {
        let source = diagnostic
            .artifact_id
            .as_ref()
            .and_then(|id| spans.get(id))
            .copied();
        attach_source_span(diagnostic, source);
    }
}

pub(crate) fn json_source_span(document: &Value) -> Option<SourceSpan> {
    let span = document.pointer("/provenance/sourceSpan")?;
    let start = usize::try_from(span.get("start")?.as_u64()?).ok()?;
    let end = usize::try_from(span.get("end")?.as_u64()?).ok()?;
    (start <= end).then_some(SourceSpan { start, end })
}

#[doc = " Extract `(artifactId, SourceSpan)` from a canonical JSON artifact object, matching"]
#[doc = " [`runtime_source_span`] without requiring a `RuntimeValue` copy."]
#[must_use]
pub fn json_source_span_entry(document: &Value) -> Option<(String, SourceSpan)> {
    let artifact = document.as_object()?;
    let id = artifact.get("artifactId")?.as_str()?;
    let span = artifact
        .get("provenance")?
        .as_object()?
        .get("sourceSpan")?
        .as_object()?;
    let offset = |key: &str| {
        let value = span.get(key)?;
        let num = value.as_i64()?;
        usize::try_from(num).ok()
    };
    let (start, end) = (offset("start")?, offset("end")?);
    (start <= end).then_some((id.to_owned(), SourceSpan { start, end }))
}

pub(crate) fn runtime_source_span(document: &RuntimeValue) -> Option<(String, SourceSpan)> {
    let artifact = document.as_object()?;
    let id = artifact.get("artifactId")?.as_str()?;
    let span = artifact
        .get("provenance")?
        .as_object()?
        .get("sourceSpan")?
        .as_object()?;
    let offset = |key: &str| {
        let value = span.get(key)?;
        value
            .as_decimal()?
            .is_integer()
            .then(|| usize::try_from(value.as_i64()?).ok())
            .flatten()
    };
    let (start, end) = (offset("start")?, offset("end")?);
    (start <= end).then_some((id.to_owned(), SourceSpan { start, end }))
}
