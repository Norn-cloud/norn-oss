use std::collections::BTreeMap;
use std::ops::{Deref, DerefMut};

use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde_json::Value;

use crate::core_expr::CoreAdmissionError;
use crate::{Diagnostic, SourceSpan, envelope::invalid_diagnostic};

pub(crate) const COST_EXCEEDS_BUDGET: &str = "expr.cost.exceeds_budget";

pub(crate) type ExpressionLocations = BTreeMap<usize, SourceSpan>;

pub(crate) struct ExpressionDiagnostics<'a> {
    pub legacy: &'a mut Vec<norn_ir::Diagnostic>,
    pub locations: &'a mut ExpressionLocations,
}

impl Deref for ExpressionDiagnostics<'_> {
    type Target = Vec<norn_ir::Diagnostic>;

    fn deref(&self) -> &Self::Target {
        self.legacy
    }
}

impl DerefMut for ExpressionDiagnostics<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.legacy
    }
}

impl ExpressionDiagnostics<'_> {
    pub(crate) fn push_core_error(
        &mut self,
        error: &CoreAdmissionError,
        path: &str,
        label: &str,
        fallback_code: &str,
        artifact_id: Option<&str>,
    ) {
        let (code, message) = if error.over_budget {
            (
                COST_EXCEEDS_BUDGET,
                format!("{label} program exceeds its budget. {}", error.message),
            )
        } else {
            (
                fallback_code,
                format!("{label} program is invalid: {}", error.message),
            )
        };
        let index = self.legacy.len();
        self.locations.remove(&index);
        self.legacy
            .push(invalid_diagnostic(code, message, path, artifact_id));
    }
}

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
    let offset = |key: &str| usize::try_from(span.get(key)?.as_u64()?).ok();
    ordered_span(offset("start")?, offset("end")?)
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
        if !value.as_decimal()?.is_integer() {
            return None;
        }
        usize::try_from(value.as_i64()?).ok()
    };
    Some((
        id.to_owned(),
        ordered_span(offset("start")?, offset("end")?)?,
    ))
}

fn ordered_span(start: usize, end: usize) -> Option<SourceSpan> {
    (start <= end).then_some(SourceSpan { start, end })
}
