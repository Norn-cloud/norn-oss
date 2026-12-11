//! Synthetic projection controls. No action runner or authorization substitute.
use norn_checker::completeness::compare;
use norn_ir::completeness::{
    Analysis, Applicability, Kind, Origin, Probe, Verdict, Window, probe_schema, report_schema,
};

#[allow(
    clippy::expect_used,
    reason = "invalid fixed fixture fails this control"
)]
fn commerce() -> Probe {
    serde_json::from_str(include_str!("../../../fixtures/completeness/commerce.json"))
        .expect("probe")
}

#[allow(clippy::expect_used, reason = "single synthetic batch")]
fn batch(p: &mut Probe) -> &mut norn_ir::completeness::Batch {
    p.evidence.first_mut().expect("batch")
}

#[allow(clippy::expect_used, reason = "fixed synthetic observation positions")]
fn event(p: &mut Probe, index: usize) -> &mut norn_ir::completeness::Observation {
    batch(p).observations.get_mut(index).expect("observation")
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "invalid fixed fixture fails this control"
)]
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
    batch(&mut p).observations.reverse();
    p.evidence.extend(p.evidence.clone());
    assert_eq!(compare(&p).expect("replay"), report);
}

#[allow(
    clippy::expect_used,
    reason = "invalid fixed fixture fails this control"
)]
fn assert_verdict(p: &Probe, id: &str, v: Verdict) {
    let r = compare(p).expect("comparison");
    let f = r
        .findings
        .iter()
        .find(|f| f.assertion_id == id)
        .expect("finding");
    assert_eq!(f.verdict, v, "{f:?}");
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "invalid fixed fixture fails this control"
)]
fn pin_boundaries_do_not_join() {
    let mut p = commerce();
    let effect = batch(&mut p).observations.remove(1);
    let mut foreign = batch(&mut p).clone();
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
        *batch
            .get_mut("pins")
            .and_then(|pins| pins.get_mut(key))
            .expect("pin") = "live".into();
        p.evidence
            .push(serde_json::from_value(batch).expect("changed pin"));
        assert_verdict(&p, "reserve", Verdict::MissingEvidence);
    }
}

#[test]
fn causal_keys_and_original_commits() -> Result<(), &'static str> {
    for k in ["order", "line", "quantity", "unit"] {
        let mut p = commerce();
        event(&mut p, 1).keys.insert(k.into(), "other".into());
        assert_verdict(&p, "reserve", Verdict::Counterexample);
        event(&mut p, 1).trigger_ref = None;
        assert_verdict(&p, "reserve", Verdict::MissingEvidence);
    }
    let mut p = commerce();
    let mut e = event(&mut p, 1).clone();
    e.instance_ref = "retry".into();
    batch(&mut p).observations.push(e.clone());
    assert_verdict(&p, "reserve", Verdict::Satisfied);
    e.instance_ref = "distinct".into();
    e.commit_ref = "new".into();
    batch(&mut p).observations.push(e);
    assert_verdict(&p, "reserve", Verdict::Counterexample);
    p.bindings
        .first_mut()
        .ok_or("binding")?
        .missing_bindings
        .insert("ownedLine".into());
    assert_verdict(&p, "reserve", Verdict::MissingEvidence);
    Ok(())
}

#[test]
fn absence_needs_interval_and_compensation_is_independent() -> Result<(), &'static str> {
    let mut p = commerce();
    let mut release = batch(&mut p).observations.remove(3);
    assert_verdict(&p, "release", Verdict::MissingEvidence);
    let sources = p.assertions.get(1).ok_or("assertion")?.sources.clone();
    for (first_commit, through_commit, gap_free, all, expected) in [
        (1, 9, true, true, Verdict::MissingEvidence),
        (2, 10, true, true, Verdict::MissingEvidence),
        (1, 10, false, true, Verdict::MissingEvidence),
        (1, 10, true, false, Verdict::MissingEvidence),
        (1, 10, true, true, Verdict::ProvenAbsence),
    ] {
        batch(&mut p).window = Some(Window {
            first_commit,
            through_commit,
            gap_free,
            sources: if all {
                sources.clone()
            } else {
                std::collections::BTreeSet::new()
            },
        });
        assert_verdict(&p, "release", expected);
    }
    event(&mut p, 2).action = "cancel-draft".into();
    assert_verdict(&p, "release", Verdict::NotTriggered);
    event(&mut p, 2).action = "cancel-confirmed@1".into();
    release.kind = Kind::Outstanding;
    release.commit_seq = 11;
    batch(&mut p).observations.push(release);
    assert_verdict(&p, "release", Verdict::Counterexample);
    Ok(())
}

#[test]
#[allow(
    clippy::expect_used,
    reason = "invalid fixed fixture fails this control"
)]
fn collector_cannot_settle_or_establish_interval() {
    let mut p = commerce();
    assert_verdict(&p, "measure", Verdict::Satisfied);
    p.assertions.get_mut(4).expect("assertion").analysis = Analysis::Interval;
    assert_verdict(&p, "measure", Verdict::MissingEvidence);
    event(&mut p, 6).kind = Kind::Collector;
    assert_verdict(&p, "settlement", Verdict::MissingEvidence);
    assert_verdict(&p, "hold", Verdict::Satisfied);
    p.assertions.first_mut().expect("assertion").applicability = Applicability::Excluded;
    p.assertions.get_mut(1).expect("assertion").applicability = Applicability::Unknown;
    assert_eq!(compare(&p).expect("denominator").applicable_assertions, 3);
}

#[test]
fn only_closed_transitions_support_a_model_gap() -> Result<(), &'static str> {
    let mut p = commerce();
    batch(&mut p).observations.remove(1);
    let b = p.bindings.first_mut().ok_or("binding")?;
    b.path_refs.clear();
    b.closed_transition_ref = Some("transition-set".into());
    let report = compare(&p)?;
    let gap = report
        .findings
        .iter()
        .find(|f| f.analysis == Analysis::CapabilityGap)
        .ok_or("gap")?;
    assert_eq!(gap.verdict, Verdict::ProvenAbsence);
    assert!(report.findings.iter().any(|f| f.assertion_id == "reserve"
        && f.analysis == Analysis::TransactionEffect
        && f.verdict == Verdict::MissingEvidence));
    p.bindings
        .first_mut()
        .ok_or("binding")?
        .opaque_edges
        .insert("opaque".into());
    assert!(
        !compare(&p)?
            .findings
            .iter()
            .any(|f| f.analysis == Analysis::CapabilityGap)
    );
    Ok(())
}
