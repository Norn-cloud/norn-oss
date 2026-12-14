use norn_checker::{Diagnostic, EntityArtifactSetContext, check_artifact_set};
use norn_ir::ArtifactEnvelope;
use std::collections::BTreeSet;
pub(crate) fn golden(file: &str, body: &str) -> std::io::Result<()> {
    let expected = format!("{body}\n");
    if std::env::var_os("NORN_CHECKER_UPDATE_GOLDENS").is_some() {
        std::fs::write(file, &expected)?;
    }
    assert_eq!(std::fs::read_to_string(file)?, expected, "{file}");
    Ok(())
}
pub(crate) fn check_set(pool: &[ArtifactEnvelope], base: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    check_artifact_set(pool, &base_context(base))
}
pub(crate) fn base_context(base: &[ArtifactEnvelope]) -> EntityArtifactSetContext<'_> {
    static EMPTY: BTreeSet<norn_ir::PropertyTypeName> = BTreeSet::new();
    EntityArtifactSetContext {
        base,
        registry: &EMPTY,
        tenant: None,
    }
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
pub fn hegel(cases: u64, test: impl FnMut(norn_testkit::hegel::TestCase)) {
    use norn_testkit::hegel::{Hegel, Settings};
    let settings = Settings::new().test_cases(cases).derandomize(true);
    let settings = settings.database(None);
    Hegel::new(test).settings(settings).run();
}
pub fn ints<T: norn_testkit::hegel::generators::Integer>(
    lo: T,
    hi: T,
) -> norn_testkit::hegel::generators::IntegerGenerator<T> {
    norn_testkit::hegel::generators::integers()
        .min_value(lo)
        .max_value(hi)
}
