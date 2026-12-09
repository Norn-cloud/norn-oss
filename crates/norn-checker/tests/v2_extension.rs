//! `norn.v2/1.0.0` enforcement over the envelopes `norn compile` writes for `fixtures/v2/<case>.ts`. Probe A releases the treasury
//! band without `Norn.declassify`; Probe B drops its `P.any()` arm, so the open row also traps on the marked variance.

#[test]
#[rustfmt::skip]
fn v2_programs_admit_laws_read_scoped_and_refuse_undeclassified_flows_and_open_matches() -> Result<(), Box<dyn std::error::Error>> {
    use norn_checker::{law_honesty::classify_law_honesty, lint::{LintInput, lint_artifact_set}, red_team::analyze_red_team, v2_ext};
    let flow = "v2.ifc.flow";
    for (case, codes, laws) in [("treasury", &[][..], 4), ("stock", &[], 2), ("probe_a", &[flow], 4), ("probe_b", &[flow, "v2.match.non_exhaustive"], 4)] {
        let artifacts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/v2/{case}.json", env!("CARGO_MANIFEST_DIR")))?)?;
        let found: std::collections::BTreeSet<String> = v2_ext::check(&artifacts, &[]).iter().map(|finding| finding.code.as_str().to_owned()).collect();
        assert_eq!(found, codes.iter().map(|code| (*code).to_owned()).collect(), "{case}");
        assert_eq!(v2_ext::v2_laws(&artifacts).iter().filter(|law| law.refusal.is_none()).count(), laws, "{case}");
        assert!(classify_law_honesty(&artifacts).len() >= laws && analyze_red_team(&artifacts).missing_read_policies.is_empty(), "{case}");
        let lint = lint_artifact_set(&LintInput { artifacts: &artifacts, base: &[], coverage: &[] });
        assert!(lint.iter().all(|finding| finding.code.as_str() != "ontology.lint.unwired_lifecycle_transition"), "{case}");
    }
    Ok(())
}
