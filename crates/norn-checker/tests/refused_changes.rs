use std::collections::BTreeSet;

use norn_checker::codes::severity_of;
use norn_checker::object_types::codes::{CONCEPT_CONFLICT, LINK_PROPERTY_NEEDS_DEFAULT};
use norn_checker::v2_ext::codes::MARKED_PARTS;
use norn_checker::{CheckedArtifactSet, Diagnostic, DiagnosticsDigest, ReceiptSources, Span};
use norn_checker::{EntityArtifactSetContext, check_artifact_set_with_receipt};
use norn_ir::{DiagnosticSeverity, ResourceLimitProfile};
use norn_testkit::hegel::{TestCase, generators as gs};

use crate::checker_fixture::hegel;

const ARTIFACTS: [&str; 3] = ["sample.A.entity", "sample.B.entity", "sample.C.action"];

fn empty() -> Result<CheckedArtifactSet, String> {
    let sources = ReceiptSources::new(&[], &[]).map_err(|error| error.to_string())?;
    check_artifact_set_with_receipt(
        &sources,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: sources.base(),
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .map_err(|error| error.to_string())
}

fn may_stay() -> impl Iterator<Item = &'static str> {
    MARKED_PARTS
        .into_iter()
        .chain([LINK_PROPERTY_NEEDS_DEFAULT])
}

fn findings(tc: &TestCase) -> Vec<Diagnostic> {
    let codes: Vec<&str> = may_stay().chain([CONCEPT_CONFLICT]).collect();
    let count = tc.draw(gs::integers::<usize>().min_value(0).max_value(5));
    (0..count)
        .map(|_| {
            let code = tc.draw(gs::sampled_from(codes.clone()));
            let mut found = Diagnostic::error_at(code, "found", Span::pointer("/payload"));
            found.artifact_id = tc
                .draw(gs::optional(gs::sampled_from(&ARTIFACTS)))
                .map(str::to_owned);
            if tc.draw(gs::booleans()) {
                found.severity = DiagnosticSeverity::Warning;
            }
            found
        })
        .collect()
}

fn same_answer(tc: &TestCase) -> Result<(), String> {
    for code in may_stay() {
        assert_ne!(severity_of(code), Some(DiagnosticSeverity::Info), "{code}");
    }
    let mut checked = empty()?;
    checked.diagnostics = findings(tc);
    checked.receipt.admitted = checked
        .diagnostics
        .iter()
        .all(|found| found.severity != DiagnosticSeverity::Error);
    checked.receipt.diagnostics =
        DiagnosticsDigest::of(&checked.diagnostics).map_err(|error| error.to_string())?;
    let touched = tc.draw(gs::sampled_from(&ARTIFACTS));
    let untouched = |id: &str| id != touched;
    let known: Vec<Diagnostic> = if tc.draw(gs::booleans()) {
        checked.diagnostics.clone()
    } else {
        findings(tc)
    };
    let after = checked
        .clone()
        .over_installed(&known, untouched)
        .map_err(|error| error.to_string())?;
    if !checked.may_be_installed(untouched) {
        assert_eq!(after, checked);
    }
    let differs = checked.diagnostics.iter().any(|found| {
        found.severity == DiagnosticSeverity::Error
            && may_stay().any(|code| found.code == code)
            && found.artifact_id.as_deref().is_some_and(untouched)
            && known.contains(found)
    });
    assert_eq!(after != checked, differs);
    Ok(())
}

#[test]
fn a_refused_change_says_the_same_when_no_known_finding_can_be_in_it() {
    hegel(128, |tc| {
        let outcome = same_answer(&tc);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}
