//! Synthetic projection controls, keyed by assertion and trigger instance.
use norn_checker::completeness::{compare, compare_reviewed};
use norn_ir::completeness::{
    Analysis, Applicability, Batch, Cardinality, Finding, Grade, Kind, Origin, Probe, Reason,
    Report, Verdict,
    Verdict::{Counterexample, MissingEvidence, NotTriggered, ProvenAbsence, Satisfied},
    Window, probe_schema, report_schema,
};
use serde_json::json;

#[allow(clippy::expect_used, reason = "fixed probe")]
fn commerce() -> Probe {
    serde_json::from_str(include_str!("../../../fixtures/completeness/commerce.json"))
        .expect("probe")
}

#[allow(clippy::expect_used, reason = "fixed fixture")]
fn assert_case(p: &Probe, id: &str, trigger: u8, v: Verdict) -> Finding {
    let key = (trigger != 0).then(|| format!("instance-{trigger}"));
    finding(compare(p).expect("comparison"), id, key.as_deref(), v)
}

#[allow(clippy::expect_used, reason = "fixed fixture")]
fn finding(r: Report, id: &str, key: Option<&str>, v: Verdict) -> Finding {
    let mut cases = r.findings.into_iter();
    let f = cases
        .find(|f| f.assertion_id == id && f.trigger_ref.as_deref() == key)
        .expect("case");
    assert_eq!(f.verdict, v, "{f:?}");
    f
}

fn covered() -> Probe {
    let windows = include_str!("../../../fixtures/completeness/commerce.windows.json");
    with_windows(commerce(), windows)
}

#[allow(clippy::expect_used, reason = "fixed batch")]
fn with_windows(mut p: Probe, input: &str) -> Probe {
    for w in serde_json::from_str::<Vec<Window>>(input).expect("windows") {
        p.evidence.push(Batch {
            pins: p.pins.clone(),
            observations: vec![],
            window: Some(w),
        });
    }
    p
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    assertion: String,
    trigger: Option<String>,
    verdict: Verdict,
    reason: Reason,
    replay: Option<usize>,
    remove: Option<usize>,
    #[serde(default)]
    set: std::collections::BTreeMap<String, serde_json::Value>,
}

#[test]
fn assembled_journeys_and_controls() -> Result<(), Box<dyn std::error::Error>> {
    for name in ["commerce", "operations", "publication"] {
        let read = |suffix: &str| {
            std::fs::read_to_string(format!("../../fixtures/completeness/{name}{suffix}.json"))
        };
        let complete = with_windows(serde_json::from_str(&read("")?)?, &read(".windows")?);
        assert_eq!(complete.pins.origin, Origin::Synthetic);
        let policy = serde_json::from_str(&read(".policy")?)?;
        if name == "publication" {
            let keys = &complete.evidence[0].observations[0].keys;
            assert_eq!([&keys["author"], &keys["reviewer"]], ["writer", "editor"]);
        }
        let cases: std::collections::BTreeMap<String, Control> =
            serde_json::from_str(&read(".cases")?)?;
        for (label, c) in cases {
            let mut p = complete.clone();
            let events = &mut p.evidence[0].observations;
            if let Some(i) = c.replay {
                events.push(events[i].clone());
            }
            if let Some(i) = c.remove {
                events.remove(i);
            }
            let mut value = serde_json::to_value(p)?;
            for (path, replacement) in c.set {
                *value.pointer_mut(&path).ok_or(path)? = replacement;
            }
            let probe = serde_json::from_value(value)?;
            let report = compare_reviewed(&probe, Some(&policy))?;
            let f = finding(report, &c.assertion, c.trigger.as_deref(), c.verdict);
            assert_eq!(f.reason, c.reason, "{name}: {label}");
        }
    }
    Ok(())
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
    p.evidence[0].observations[1].trigger_ref = None;
    assert!(compare(&p).is_err());
    let mut p = commerce();
    p.evidence[0].observations.push(e);
    p.evidence[0].observations[1].version_refs = ["other-row".into()].into();
    assert_case(&p, "reserve", 1, Counterexample);
    let mut p = commerce();
    let mut next = p.evidence[0].observations[1].clone();
    next.instance_ref = "distinct".into();
    next.commit_ref = "new".into();
    p.evidence[0].observations.push(next);
    assert_case(&p, "reserve", 1, Counterexample);
    p.bindings[0].missing_bindings.insert("ownedLine".into());
    assert_case(&p, "reserve", 1, MissingEvidence);
}

#[test]
fn compensation_and_coverage() {
    let mut p = covered();
    let mut release = p.evidence[0].observations.remove(3);
    let full = p.evidence[2].window.take();
    assert_case(&p, "release", 3, MissingEvidence);
    let cases = include_str!("../../../fixtures/completeness/commerce.invalid-windows.json");
    let edits: Vec<(&str, serde_json::Value)> = serde_json::from_str(cases).expect("window edits");
    for (path, value) in edits {
        let mut w = json!(full);
        *w.pointer_mut(path).expect("field") = value;
        p.evidence[2].window = serde_json::from_value(w).expect("window");
        assert_case(&p, "release", 3, MissingEvidence);
    }
    p.evidence[2].window = full;
    assert_case(&p, "release", 3, ProvenAbsence);
    p.evidence[0].observations[2].action = "cancel-draft".into();
    assert_case(&p, "release", 0, NotTriggered);
    p.evidence[0].observations[2].action = "cancel-confirmed@1".into();
    release.kind = Kind::Outstanding;
    release.commit_seq = 11;
    for (link, verdict) in [
        (Some("instance-3"), Counterexample),
        (Some("missing"), MissingEvidence),
        (None, MissingEvidence),
    ] {
        let mut case = p.clone();
        release.trigger_ref = link.map(str::to_owned);
        case.evidence[0].observations.push(release.clone());
        assert_case(&case, "release", 3, verdict);
    }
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
        for (seq, reference) in [(6, "commit-8"), (7, "commit-8"), (8, "commit-7")] {
            let point = &mut p.evidence[0].observations[7];
            point.commit_seq = seq;
            point.commit_ref = reference.into();
            assert_case(&p, "measure", 7, MissingEvidence);
        }
        p.evidence[0].observations[6].kind = Kind::Collector;
        assert_case(&p, "settlement", 5, MissingEvidence);
        p.assertions[0].applicability = Applicability::Excluded;
        p.assertions[1].applicability = Applicability::Unknown;
        assert_eq!(compare(&p).expect("report").applicable_assertions, 3);
    }
}

#[test]
fn one_valid_point_cannot_cover_an_unresolved_interval_point() {
    let mut p = covered();
    p.assertions[4].cardinality = Cardinality::AtLeastOne;
    let mut point = p.evidence[0].observations[7].clone();
    point.instance_ref = "extra-point".into();
    point.commit_ref = "extra-commit".into();
    point.commit_seq = 9;
    point.version_refs.clear();
    p.evidence[0].observations.push(point);
    for (analysis, verdict) in [
        (Analysis::Measurement, Satisfied),
        (Analysis::Interval, MissingEvidence),
    ] {
        p.assertions[4].analysis = analysis;
        let f = assert_case(&p, "measure", 7, verdict);
        if verdict == MissingEvidence {
            assert_eq!(f.reason, Reason::UnlinkedEffect);
        }
    }
}

#[test]
fn only_closed_transitions_support_a_model_gap() {
    for case in ["closed", "opaque", "missing", "partial"] {
        let mut p = commerce();
        p.evidence[0].observations.remove(1);
        let b = &mut p.bindings[0];
        b.path_refs.clear();
        b.closed_transition_ref = (case != "missing").then(|| "transition-set".into());
        b.opaque_edges
            .extend((case == "opaque").then(|| "opaque".to_owned()));
        b.implementation_ids
            .retain(|id| case != "partial" || id != "reserve@1");
        let mut rows = compare(&p).expect("report").findings.into_iter();
        let gap = rows.find(|f| f.analysis == Analysis::CapabilityGap);
        let expected = (case == "closed").then_some(ProvenAbsence);
        assert_eq!(gap.map(|f| f.verdict), expected, "{case}");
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
