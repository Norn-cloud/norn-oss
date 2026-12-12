use std::collections::BTreeSet;

use norn_checker::{Diagnostic, EntityArtifactSetContext, check_artifact_set};
use norn_ir::ArtifactEnvelope;

/// Keep the expected code and source pointer beside each invalid fixture.
macro_rules! diagnostic_cases {
    ($($code:expr, $pointer:literal => $fixture:expr;)*) => {
        [$(($code, $pointer, $fixture)),*]
    };
}

pub(crate) use diagnostic_cases;

pub(crate) fn check_set(pool: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_artifact_set(
        pool,
        &EntityArtifactSetContext {
            base,
            registry: &BTreeSet::new(),
            tenant: None,
        },
    )
}

pub(crate) fn codes_of(diagnostics: &[Diagnostic]) -> Vec<&str> {
    diagnostics
        .iter()
        .map(|finding| finding.code.as_str())
        .collect()
}

pub(crate) fn code_pointers(diagnostics: Vec<Diagnostic>) -> Vec<(String, String)> {
    diagnostics
        .into_iter()
        .map(|Diagnostic { code, span, .. }| {
            (
                code.as_str().to_owned(),
                span.map_or_default(|span| span.pointer),
            )
        })
        .collect()
}

#[track_caller]
pub(crate) fn assert_code(findings: &[Diagnostic], code: &str) {
    assert!(
        findings.iter().any(|finding| finding.code == code),
        "expected {code}, found {findings:#?}"
    );
}

#[track_caller]
pub(crate) fn assert_error_code(findings: &[Diagnostic], code: &str) {
    assert!(
        findings
            .iter()
            .any(|finding| finding.is_error() && finding.code == code),
        "expected error {code}, found {findings:#?}"
    );
}

#[allow(clippy::expect_used, reason = "typed fixture envelope")]
pub(crate) fn envelope(id: &str, kind: &str, payload: &serde_json::Value) -> ArtifactEnvelope {
    let (ns, name) = id.split_once('.').expect("qualified id");
    serde_json::from_value(
        crate::ir_fixture::Envelope::draft(id, kind, ns, name, "1.0.0").payload(payload.clone()),
    )
    .expect("envelope")
}

pub(crate) fn codes(findings: &[Diagnostic]) -> BTreeSet<String> {
    findings
        .iter()
        .filter(|f| f.is_error())
        .map(|f| f.code.as_str().to_owned())
        .collect()
}

pub(crate) fn one(code: &str) -> BTreeSet<String> {
    BTreeSet::from([code.to_owned()])
}

pub(crate) fn set_codes(
    candidates: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> BTreeSet<String> {
    codes(&check_set(candidates, base))
}
