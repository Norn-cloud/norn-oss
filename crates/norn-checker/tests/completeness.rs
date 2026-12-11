//! Synthetic projection controls. No action runner or authorization substitute.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "fixed golden fixture positions"
)]

use norn_checker::completeness::compare;
use norn_ir::completeness::{
    Analysis, Applicability, Kind, Origin, Probe, Verdict, Window, probe_schema, report_schema,
};

fn commerce() -> Probe {
    serde_json::from_str(include_str!("../../../fixtures/completeness/commerce.json"))
        .expect("probe")
}

#[test]
fn generated_contract_and_permutation() {
    let mut p = commerce();
    let report = compare(&p).expect("comparison");
    assert_eq!(report.origin, Origin::Synthetic);
    assert_eq!(
        serde_json::to_string_pretty(&report).expect("report"),
        include_str!("../../../fixtures/completeness/commerce.report.json").trim_end()
    );
    for (schema, golden, value) in [
        (
            probe_schema(),
            include_str!("../../../fixtures/completeness/probe.schema.json"),
            serde_json::to_value(&p),
        ),
        (
            report_schema(),
            include_str!("../../../fixtures/completeness/report.schema.json"),
            serde_json::to_value(&report),
        ),
    ] {
        assert_eq!(
            serde_json::to_string_pretty(&schema).expect("schema"),
            golden.trim_end()
        );
        assert!(
            jsonschema::validator_for(&serde_json::to_value(schema).expect("schema"))
                .expect("validator")
                .is_valid(&value.expect("instance"))
        );
    }
    p.assertions.reverse();
    p.bindings.reverse();
    p.evidence[0].observations.reverse();
    p.evidence.extend(p.evidence.clone());
    assert_eq!(compare(&p).expect("replay"), report);
}

fn check(p: &Probe, id: &str, v: Verdict) {
    let r = compare(p).expect("comparison");
    let f = r
        .findings
        .iter()
        .find(|f| f.assertion_id == id)
        .expect("finding");
    assert_eq!(f.verdict, v, "{f:?}");
}

#[test]
fn pin_boundaries_do_not_join() {
    let mut p = commerce();
    let effect = p.evidence[0].observations.remove(1);
    let mut foreign = p.evidence[0].clone();
    foreign.observations = vec![effect];
    for key in [
        "scopeRef",
        "runRef",
        "windowRef",
        "profileRevision",
        "bindingRevision",
        "definitionRevision",
        "origin",
    ] {
        let mut batch = serde_json::to_value(&foreign).expect("batch");
        batch["pins"][key] = "live".into();
        p.evidence
            .push(serde_json::from_value(batch).expect("changed pin"));
        check(&p, "reserve", Verdict::MissingEvidence);
    }
}

#[test]
fn causal_keys_and_original_commits() {
    for k in ["order", "line", "quantity", "unit"] {
        let mut p = commerce();
        p.evidence[0].observations[1]
            .keys
            .insert(k.into(), "other".into());
        check(&p, "reserve", Verdict::Counterexample);
        p.evidence[0].observations[1].trigger_ref = None;
        check(&p, "reserve", Verdict::MissingEvidence);
    }
    let mut p = commerce();
    let mut e = p.evidence[0].observations[1].clone();
    e.instance_ref = "retry".into();
    p.evidence[0].observations.push(e.clone());
    check(&p, "reserve", Verdict::Satisfied);
    e.instance_ref = "distinct".into();
    e.commit_ref = "new".into();
    p.evidence[0].observations.push(e);
    check(&p, "reserve", Verdict::Counterexample);
    p.bindings[0].missing_bindings.insert("ownedLine".into());
    check(&p, "reserve", Verdict::MissingEvidence);
}

#[test]
fn absence_needs_interval_and_compensation_is_independent() {
    let mut p = commerce();
    let mut release = p.evidence[0].observations.remove(3);
    check(&p, "release", Verdict::MissingEvidence);
    let sources = p.assertions[1].sources.clone();
    for (first_commit, through_commit, gap_free, all, expected) in [
        (1, 9, true, true, Verdict::MissingEvidence),
        (2, 10, true, true, Verdict::MissingEvidence),
        (1, 10, false, true, Verdict::MissingEvidence),
        (1, 10, true, false, Verdict::MissingEvidence),
        (1, 10, true, true, Verdict::ProvenAbsence),
    ] {
        p.evidence[0].window = Some(Window {
            first_commit,
            through_commit,
            gap_free,
            sources: if all {
                sources.clone()
            } else {
                Default::default()
            },
        });
        check(&p, "release", expected);
    }
    p.evidence[0].observations[2].action = "cancel-draft".into();
    check(&p, "release", Verdict::NotTriggered);
    p.evidence[0].observations[2].action = "cancel-confirmed@1".into();
    release.kind = Kind::Outstanding;
    release.commit_seq = 11;
    p.evidence[0].observations.push(release);
    check(&p, "release", Verdict::Counterexample);
}

#[test]
fn collector_cannot_settle_or_establish_interval() {
    let mut p = commerce();
    check(&p, "measure", Verdict::Satisfied);
    p.assertions[4].analysis = Analysis::Interval;
    check(&p, "measure", Verdict::MissingEvidence);
    p.evidence[0].observations[6].kind = Kind::Collector;
    check(&p, "settlement", Verdict::MissingEvidence);
    check(&p, "hold", Verdict::Satisfied);
    p.assertions[0].applicability = Applicability::Excluded;
    p.assertions[1].applicability = Applicability::Unknown;
    assert_eq!(compare(&p).expect("denominator").applicable_assertions, 3);
}
