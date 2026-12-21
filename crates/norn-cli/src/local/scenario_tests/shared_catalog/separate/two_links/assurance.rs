use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};

use super::super::{arr_at, u64_at};
use super::{Result, assert_sha256, object_row, str_at};

fn assert_writer_matrix(
    row: &Value,
    analysis: &Value,
    writers: &[&str],
    laws: &[&str],
) -> Result<()> {
    let certs = analysis
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("writerCertificates")?;
    assert!(
        certs.keys().map(String::as_str).eq(writers.iter().copied()),
        "{row}"
    );
    let mut unique = BTreeSet::new();
    for writer in writers {
        let map = certs
            .get(*writer)
            .and_then(Value::as_object)
            .ok_or_else(|| format!("missing certificate map for {writer}"))?;
        assert!(
            map.keys().map(String::as_str).eq(laws.iter().copied()),
            "{writer}: {map:?}"
        );
        for law in laws {
            let cert = map
                .get(*law)
                .ok_or_else(|| format!("missing certificate for {writer}/{law}"))?;
            let digest = str_at(cert, "/certificate").ok_or("certificate")?;
            assert_sha256(digest);
            assert!(unique.insert(digest), "duplicate certificate {digest}");
            assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
        }
    }
    Ok(())
}

fn assert_law_goals_and_grade(
    all_goals: &[Value],
    all_grades: &[Value],
    law: &str,
    writers: usize,
    model_digest: &str,
) -> Result<(Value, Value)> {
    let goals: Vec<&Value> = all_goals
        .iter()
        .filter(|g| str_at(g, "/subject") == Some(law))
        .collect();
    assert_eq!(goals.len(), writers.saturating_add(1), "{law}: {goals:?}");
    assert!(goals.iter().any(|g| {
        str_at(g, "/kind") == Some("non_vacuity") && str_at(g, "/assessment") == Some("witnessed")
    }));
    for (kind, count) in [
        ("initialization", 1),
        ("preservation", writers.saturating_sub(1)),
    ] {
        let proved = goals
            .iter()
            .filter(|g| {
                str_at(g, "/kind") == Some(kind)
                    && str_at(g, "/assessment") == Some("checked-proof")
            })
            .count();
        assert_eq!(proved, count, "{law}: {goals:?}");
    }
    let grade = all_grades
        .iter()
        .find(|g| str_at(g, "/member") == Some(law))
        .ok_or_else(|| format!("missing grade for {law}"))?;
    let ev = str_at(grade, "/evidenceDigest").ok_or("evidenceDigest")?;
    assert_sha256(ev);
    assert_eq!(str_at(grade, "/grade"), Some("local"), "{grade}");
    assert_eq!(
        str_at(grade, "/evidenceKind"),
        Some("checked-proof"),
        "{grade}"
    );
    assert_ne!(ev, model_digest, "{grade}");
    assert_eq!(str_at(grade, "/modelDigest"), Some(model_digest), "{grade}");
    assert_eq!(
        grade.get("meetsProofPolicy"),
        Some(&json!(false)),
        "{grade}"
    );
    Ok((json!(goals), grade.clone()))
}

pub(super) fn assert_checked_object<'a>(
    report: &'a Value,
    object_type: &str,
    laws: &[&str],
    writers: &[&str],
) -> Result<(&'a Value, &'a Value, Value)> {
    let row = object_row(report, object_type)?;
    assert_eq!(str_at(row, "/status"), Some("checked-proof"), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    assert_eq!(row.get("laws"), Some(&json!(laws)), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    let digests = row
        .get("modelDigests")
        .and_then(Value::as_object)
        .ok_or("modelDigests")?;
    assert!(
        digests.keys().map(String::as_str).eq(laws.iter().copied()),
        "{row}"
    );
    let mut model_digests = BTreeMap::new();
    let mut unique_models = BTreeSet::new();
    for law in laws {
        let digest = digests
            .get(*law)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("missing modelDigest for {law}"))?;
        assert_sha256(digest);
        assert!(
            unique_models.insert(digest),
            "duplicate modelDigest {digest}"
        );
        model_digests.insert(*law, digest);
    }
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert_eq!(
        str_at(analysis, "/method"),
        Some("affine-induction"),
        "{row}"
    );
    assert_eq!(
        u64_at(analysis, "/witnessedWriters"),
        Some(u64::try_from(writers.len())?),
        "{row}"
    );
    assert_writer_matrix(row, analysis, writers, laws)?;
    let all_goals = arr_at(report, "/obligations/goals")?;
    let all_grades = arr_at(report, "/grades/grades")?;
    let mut law_goals = Vec::with_capacity(laws.len());
    let mut law_grades = Vec::with_capacity(laws.len());
    for law in laws {
        let digest = model_digests
            .get(*law)
            .copied()
            .ok_or_else(|| format!("missing modelDigest for {law}"))?;
        let (goals, grade) =
            assert_law_goals_and_grade(all_goals, all_grades, law, writers.len(), digest)?;
        law_goals.push(goals);
        law_grades.push(grade);
    }
    Ok((row, analysis, json!([row, law_goals, law_grades])))
}
