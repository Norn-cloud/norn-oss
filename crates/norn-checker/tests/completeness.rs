//! Synthetic projection controls. No action runner or authorization substitute.
use norn_checker::completeness::compare;
use norn_ir::completeness::{
    Analysis, Applicability, Cardinality, Finding, Grade, Kind, Origin, Probe, Reason, Verdict,
    Window, probe_schema, report_schema,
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
fn assert_verdict(p: &Probe, id: &str, trigger: Option<&str>, v: Verdict) -> Finding {
    let f = compare(p)
        .expect("comparison")
        .findings
        .into_iter()
        .find(|f| {
            f.assertion_id == id
                && f.trigger_ref.as_deref() == trigger
                && f.analysis != Analysis::CapabilityGap
        })
        .expect("finding for this trigger");
    assert_eq!(f.verdict, v, "{f:?}");
    f
}

fn covered() -> Probe {
    let mut p = commerce();
    let sources = p
        .assertions
        .iter()
        .flat_map(|a| a.sources.iter().cloned())
        .collect();
    batch(&mut p).window = Some(Window {
        first_commit: 1,
        through_commit: 10,
        gap_free: true,
        sources,
    });
    p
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
        assert_verdict(&p, "reserve", Some("instance-1"), Verdict::MissingEvidence);
    }
}

#[test]
fn causal_keys_and_original_commits() -> Result<(), &'static str> {
    for k in ["order", "line", "quantity", "unit"] {
        let mut p = commerce();
        event(&mut p, 1).keys.insert(k.into(), "other".into());
        assert_verdict(&p, "reserve", Some("instance-1"), Verdict::Counterexample);
        event(&mut p, 1).trigger_ref = None;
        assert_verdict(&p, "reserve", Some("instance-1"), Verdict::MissingEvidence);
    }
    let mut p = commerce();
    let mut e = event(&mut p, 1).clone();
    e.instance_ref = "retry".into();
    batch(&mut p).observations.push(e.clone());
    assert_verdict(&p, "reserve", Some("instance-1"), Verdict::MissingEvidence);
    e.instance_ref = "distinct".into();
    e.commit_ref = "new".into();
    batch(&mut p).observations.push(e);
    assert_verdict(&p, "reserve", Some("instance-1"), Verdict::Counterexample);
    p.bindings
        .first_mut()
        .ok_or("binding")?
        .missing_bindings
        .insert("ownedLine".into());
    assert_verdict(&p, "reserve", Some("instance-1"), Verdict::MissingEvidence);
    Ok(())
}

#[test]
fn absence_needs_interval_and_compensation_is_independent() -> Result<(), &'static str> {
    let mut p = commerce();
    let mut release = batch(&mut p).observations.remove(3);
    assert_verdict(&p, "release", Some("instance-3"), Verdict::MissingEvidence);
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
        assert_verdict(&p, "release", Some("instance-3"), expected);
    }
    event(&mut p, 2).action = "cancel-draft".into();
    assert_verdict(&p, "release", None, Verdict::NotTriggered);
    event(&mut p, 2).action = "cancel-confirmed@1".into();
    release.kind = Kind::Outstanding;
    release.commit_seq = 11;
    batch(&mut p).observations.push(release);
    assert_verdict(&p, "release", Some("instance-3"), Verdict::Counterexample);
    Ok(())
}

#[test]
fn collector_cannot_settle_or_establish_interval() -> Result<(), &'static str> {
    for (analysis, complete, expected) in [
        (Analysis::Measurement, false, Verdict::Satisfied),
        (Analysis::Interval, false, Verdict::MissingEvidence),
        (Analysis::Interval, true, Verdict::Satisfied),
    ] {
        let mut p = if complete { covered() } else { commerce() };
        let measurement = p.assertions.get_mut(4).ok_or("measurement")?;
        measurement.cardinality = Cardinality::AtLeastOne;
        measurement.analysis = analysis;
        assert_verdict(&p, "measure", Some("instance-7"), expected);
        event(&mut p, 6).kind = Kind::Collector;
        assert_verdict(
            &p,
            "settlement",
            Some("instance-5"),
            Verdict::MissingEvidence,
        );
        assert_verdict(
            &p,
            "hold",
            Some("instance-5"),
            if complete {
                Verdict::Satisfied
            } else {
                Verdict::MissingEvidence
            },
        );
        p.assertions.first_mut().ok_or("reserve")?.applicability = Applicability::Excluded;
        p.assertions.get_mut(1).ok_or("release")?.applicability = Applicability::Unknown;
        assert_eq!(compare(&p)?.applicable_assertions, 3);
    }
    Ok(())
}

#[test]
fn only_closed_transitions_support_a_model_gap() -> Result<(), &'static str> {
    for (witness, opaque, gap) in [
        (true, false, true),
        (true, true, false),
        (false, false, false),
    ] {
        let mut p = commerce();
        batch(&mut p).observations.remove(1);
        let b = p.bindings.first_mut().ok_or("binding")?;
        b.path_refs.clear();
        b.closed_transition_ref = witness.then(|| "transition-set".into());
        if opaque {
            b.opaque_edges.insert("opaque".into());
        }
        let report = compare(&p)?;
        let model = report
            .findings
            .iter()
            .find(|f| f.analysis == Analysis::CapabilityGap);
        assert_eq!(
            model.map(|f| f.verdict),
            gap.then_some(Verdict::ProvenAbsence)
        );
        assert_verdict(&p, "reserve", Some("instance-1"), Verdict::MissingEvidence);
    }
    Ok(())
}

#[test]
fn exact_cardinality_retains_match_and_requires_coverage() {
    for (p, expected, reason) in [
        (
            commerce(),
            Verdict::MissingEvidence,
            Reason::IncompleteWindow,
        ),
        (covered(), Verdict::Satisfied, Reason::Matched),
    ] {
        for (id, trigger, effect) in [
            ("reserve", "instance-1", "commit-2"),
            ("release", "instance-3", "commit-4"),
            ("hold", "instance-5", "commit-6"),
            ("hold", "instance-9", "commit-10"),
            ("settlement", "instance-5", "commit-7"),
            ("measure", "instance-7", "commit-8"),
        ] {
            let f = assert_verdict(&p, id, Some(trigger), expected);
            assert_eq!(f.reason, reason);
            let refs: std::collections::BTreeSet<_> =
                f.evidence.into_iter().map(|e| e.reference).collect();
            assert!(refs.contains(effect));
            assert_eq!(
                refs.contains(&p.pins.window_ref),
                expected == Verdict::Satisfied
            );
        }
    }
    let mut p = covered();
    assert_verdict(&p, "settlement", Some("instance-9"), Verdict::ProvenAbsence);
    event(&mut p, 1).commit_seq = 11;
    assert_verdict(&p, "reserve", Some("instance-1"), Verdict::ProvenAbsence);
}

#[test]
fn only_original_triggers_and_authoritative_contradictions_count() -> Result<(), &'static str> {
    for kind in [Kind::Point, Kind::Decision, Kind::Collector] {
        let mut p = covered();
        event(&mut p, 0).kind = kind;
        assert_verdict(&p, "reserve", None, Verdict::NotTriggered);
    }
    let mut p = covered();
    event(&mut p, 0).grade = Grade::Unknown;
    assert_verdict(&p, "reserve", Some("instance-1"), Verdict::MissingEvidence);
    let mut p = commerce();
    p.assertions.first_mut().ok_or("reserve")?.cardinality = Cardinality::AtLeastOne;
    let mut extra = event(&mut p, 1).clone();
    extra.keys.insert("line".into(), "other".into());
    extra.commit_ref = "other".into();
    for (kind, grade, expected) in [
        (Kind::Collector, Grade::Sampled, Verdict::Satisfied),
        (Kind::Point, Grade::Unknown, Verdict::Satisfied),
        (Kind::Original, Grade::Unknown, Verdict::Satisfied),
        (Kind::Original, Grade::Sampled, Verdict::Counterexample),
    ] {
        extra.instance_ref = format!("{kind:?}-{grade:?}");
        extra.kind = kind;
        extra.grade = grade;
        batch(&mut p).observations.push(extra.clone());
        assert_verdict(&p, "reserve", Some("instance-1"), expected);
    }
    Ok(())
}
