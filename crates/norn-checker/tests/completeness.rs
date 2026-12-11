//! Synthetic projection controls, keyed by assertion and trigger instance.
use norn_checker::completeness::compare;
use norn_ir::completeness::{
    Analysis, Applicability, Batch, Cardinality, Finding, Grade, Kind, Origin, Probe, Reason,
    Verdict,
    Verdict::{Counterexample, MissingEvidence, NotTriggered, ProvenAbsence, Satisfied},
    Window, probe_schema, report_schema,
};

#[allow(clippy::expect_used, reason = "fixed probe")]
fn commerce() -> Probe {
    serde_json::from_str(include_str!("../../../fixtures/completeness/commerce.json"))
        .expect("probe")
}

#[allow(clippy::expect_used, reason = "fixed fixture")]
fn assert_case(p: &Probe, id: &str, trigger: u8, v: Verdict) -> Finding {
    let key = (trigger != 0).then(|| format!("instance-{trigger}"));
    let r = compare(p).expect("comparison");
    let mut cases = r.findings.into_iter();
    let f = cases
        .find(|f| f.assertion_id == id && f.trigger_ref == key)
        .expect("case");
    assert_eq!(f.verdict, v, "{f:?}");
    f
}

#[allow(clippy::expect_used, reason = "fixed batch")]
fn covered() -> Probe {
    let mut p = commerce();
    let input = include_str!("../../../fixtures/completeness/commerce.windows.json");
    for w in serde_json::from_str::<Vec<Window>>(input).expect("windows") {
        p.evidence.push(Batch {
            pins: p.pins.clone(),
            observations: vec![],
            window: Some(w),
        });
    }
    p
}

#[test]
fn generated_contract_and_permutation() -> Result<(), Box<dyn std::error::Error>> {
    let mut p = commerce();
    let r = compare(&p)?;
    assert_eq!(r.origin, Origin::Synthetic);
    for (name, schema, value) in [
        ("probe", probe_schema(), serde_json::to_value(&p)?),
        ("report", report_schema(), serde_json::to_value(&r)?),
    ] {
        let file = format!("../../fixtures/completeness/{name}.schema.json");
        let golden = std::fs::read_to_string(file)?;
        assert_eq!(serde_json::to_string_pretty(&schema)?, golden.trim_end());
        assert!(jsonschema::validator_for(schema.as_value())?.is_valid(&value));
    }
    let report = include_str!("../../../fixtures/completeness/commerce.report.json");
    assert_eq!(serde_json::to_string_pretty(&r)?, report.trim_end());
    p.assertions.reverse();
    p.bindings.reverse();
    p.evidence[0].observations.reverse();
    p.evidence.extend(p.evidence.clone());
    assert_eq!(compare(&p)?, r);

    let pins = serde_json::to_value(p.pins)?;
    for (field, value) in [
        ("assertionId", "other"),
        ("requirementId", "other"),
        ("kind", "point"),
        ("causalLinksComplete", "false"),
    ] {
        let mut p = covered();
        let mut w = serde_json::to_value(&p.evidence[1].window)?;
        w["coverage"][0][field] = if value == "false" {
            false.into()
        } else {
            value.into()
        };
        p.evidence[1].window = serde_json::from_value(w)?;
        assert_case(&p, "reserve", 1, MissingEvidence);
    }
    for key in pins.as_object().ok_or("pins")?.keys() {
        let mut p = covered();
        let effect = p.evidence[0].observations.remove(1);
        let mut foreign = serde_json::to_value(&p.evidence[0])?;
        foreign["pins"][key] = "live".into();
        foreign["observations"] = serde_json::json!([effect]);
        p.evidence.push(serde_json::from_value(foreign)?);
        assert_case(&p, "reserve", 1, ProvenAbsence);
    }
    Ok(())
}

#[test]
fn causal_keys_and_original_commits() {
    for k in ["order", "line", "quantity", "unit"] {
        let mut p = covered();
        let effect = &mut p.evidence[0].observations[1];
        effect.keys.insert(k.into(), "other".into());
        assert_case(&p, "reserve", 1, Counterexample);
        p.evidence[0].observations[1].trigger_ref = None;
        assert_case(&p, "reserve", 1, MissingEvidence);
    }
    let mut p = covered();
    let mut e = p.evidence[0].observations[1].clone();
    e.instance_ref = "retry".into();
    p.evidence[0].observations.push(e.clone());
    assert_case(&p, "reserve", 1, Satisfied);
    p.evidence.truncate(1);
    e.instance_ref = "distinct".into();
    e.commit_ref = "new".into();
    p.evidence[0].observations.push(e);
    assert_case(&p, "reserve", 1, Counterexample);
    p.bindings[0].missing_bindings.insert("ownedLine".into());
    assert_case(&p, "reserve", 1, MissingEvidence);
}

#[test]
fn compensation_and_coverage() {
    let mut p = covered();
    let full = p.evidence[2].window.take().expect("window");
    let mut release = p.evidence[0].observations.remove(3);
    assert_case(&p, "release", 3, MissingEvidence);
    for (first, through, gap_free, all, v) in [
        (1, 9, true, true, MissingEvidence),
        (2, 10, true, true, MissingEvidence),
        (1, 10, false, true, MissingEvidence),
        (1, 10, true, false, MissingEvidence),
        (1, 10, true, true, ProvenAbsence),
    ] {
        let w = p.evidence[2].window.insert(full.clone());
        w.first_commit = first;
        w.through_commit = through;
        w.gap_free = gap_free;
        if !all {
            w.sources.clear();
        }
        assert_case(&p, "release", 3, v);
    }
    p.evidence[0].observations[2].action = "cancel-draft".into();
    assert_case(&p, "release", 0, NotTriggered);
    p.evidence[0].observations[2].action = "cancel-confirmed@1".into();
    release.kind = Kind::Outstanding;
    release.commit_seq = 11;
    p.evidence[0].observations.push(release);
    assert_case(&p, "release", 3, Counterexample);
}

#[test]
fn receipt_and_interval_are_independent() {
    for (analysis, mut p, v) in [
        (Analysis::Measurement, commerce(), Satisfied),
        (Analysis::Interval, commerce(), MissingEvidence),
        (Analysis::Interval, covered(), Satisfied),
    ] {
        p.assertions[4].cardinality = Cardinality::AtLeastOne;
        p.assertions[4].analysis = analysis;
        assert_case(&p, "measure", 7, v);
        p.evidence[0].observations[6].kind = Kind::Collector;
        assert_case(&p, "settlement", 5, MissingEvidence);
        p.assertions[0].applicability = Applicability::Excluded;
        p.assertions[1].applicability = Applicability::Unknown;
        assert_eq!(compare(&p).expect("report").applicable_assertions, 3);
    }
}

#[test]
fn only_closed_transitions_support_a_model_gap() {
    for (witness, opaque, gap) in [
        (true, false, true),
        (true, true, false),
        (false, false, false),
    ] {
        let mut p = commerce();
        p.evidence[0].observations.remove(1);
        let b = &mut p.bindings[0];
        b.path_refs.clear();
        b.closed_transition_ref = witness.then(|| "transition-set".into());
        if opaque {
            b.opaque_edges.insert("opaque".into());
        }
        let r = compare(&p).expect("report");
        let mut findings = r.findings.iter();
        let model = findings.find(|f| f.analysis == Analysis::CapabilityGap);
        assert_eq!(model.map(|f| f.verdict), gap.then_some(ProvenAbsence));
        assert_case(&p, "reserve", 1, MissingEvidence);
    }
}

#[test]
fn exact_cardinality_requires_coverage() {
    for (p, v, why) in [
        (commerce(), MissingEvidence, Reason::IncompleteWindow),
        (covered(), Satisfied, Reason::Matched),
    ] {
        for (id, t, e) in [
            ("reserve", 1, 2),
            ("release", 3, 4),
            ("hold", 5, 6),
            ("hold", 9, 10),
            ("settlement", 5, 7),
            ("measure", 7, 8),
        ] {
            let f = assert_case(&p, id, t, v);
            let cited = |key: &str| f.evidence.iter().any(|c| c.reference == key);
            assert_eq!(f.reason, why);
            assert!(cited(&format!("commit-{e}")));
            assert_eq!(cited(&p.pins.window_ref), v == Satisfied);
        }
    }
    let mut p = covered();
    assert_case(&p, "settlement", 9, ProvenAbsence);
    p.evidence[4]
        .window
        .as_mut()
        .expect("window")
        .coverage
        .clear();
    assert_case(&p, "settlement", 9, MissingEvidence);
    p.evidence[0].observations[1].commit_seq = 11;
    assert_case(&p, "reserve", 1, ProvenAbsence);
}

#[test]
fn only_original_triggers_and_authoritative_contradictions_count() {
    for kind in [Kind::Point, Kind::Decision, Kind::Collector] {
        let mut p = covered();
        p.evidence[0].observations[0].kind = kind;
        assert_case(&p, "reserve", 0, NotTriggered);
    }
    let mut p = covered();
    p.evidence[0].observations[0].grade = Grade::Unknown;
    assert_case(&p, "reserve", 1, MissingEvidence);
    for (kind, grade, v) in [
        (Kind::Collector, Grade::Sampled, Satisfied),
        (Kind::Point, Grade::Unknown, Satisfied),
        (Kind::Original, Grade::Unknown, Satisfied),
        (Kind::Original, Grade::Sampled, Counterexample),
    ] {
        let mut p = commerce();
        p.assertions[0].cardinality = Cardinality::AtLeastOne;
        let mut e = p.evidence[0].observations[1].clone();
        e.keys.insert("line".into(), "other".into());
        e.commit_ref = "other".into();
        e.instance_ref = "extra".into();
        e.kind = kind;
        e.grade = grade;
        p.evidence[0].observations.push(e);
        assert_case(&p, "reserve", 1, v);
    }
}
