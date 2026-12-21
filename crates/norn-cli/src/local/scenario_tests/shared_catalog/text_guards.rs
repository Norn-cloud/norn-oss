use std::error::Error;

use serde_json::{Value, json};

use super::classification::{arr_at, assert_sha256, object_row, str_at, u64_at};
use super::customization::{assert_not_full_grade, object_preservation};
use crate::red_team::intent_tests::check_entry;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

pub(super) fn assert_proved(
    report: &Value,
    entry: &str,
    rule: &'static str,
    writers: &[&'static str],
) -> Result<()> {
    let row = object_row(report, entry)?;
    assert_eq!(str_at(row, "/status"), Some("checked-proof"), "{row}");
    assert_eq!(row.get("laws"), Some(&json!([rule])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    assert_eq!(row.get("boundaries"), Some(&json!([])), "{row}");
    assert_eq!(row.get("inheritedLaws"), Some(&json!({})), "{row}");
    assert!(row.get("preservation").is_none(), "{row}");
    let digest = str_at(row, &format!("/modelDigests/{rule}")).ok_or("modelDigest")?;
    assert_sha256(digest);
    assert_eq!(row.get("modelDigests"), Some(&json!({ rule: digest })));
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert_eq!(str_at(analysis, "/method"), Some("affine-induction"));
    assert_eq!(
        u64_at(analysis, "/witnessedWriters"),
        Some(u64::try_from(writers.len())?)
    );
    let certs = analysis
        .get("writerCertificates")
        .and_then(Value::as_object)
        .ok_or("certs")?;
    assert!(certs.keys().map(String::as_str).eq(writers.iter().copied()));
    for &writer in writers {
        let cert = certs.get(writer).and_then(|m| m.get(rule)).ok_or(writer)?;
        assert_sha256(str_at(cert, "/certificate").ok_or("certificate")?);
        assert!(u64_at(cert, "/branches").is_some_and(|n| n > 0), "{cert}");
        assert!(
            u64_at(cert, "/textObservations").is_some_and(|n| n > 0),
            "{cert}"
        );
    }
    let own: Vec<_> = arr_at(report, "/obligations/goals")?
        .iter()
        .filter(|g| str_at(g, "/subject") == Some(rule))
        .map(|g| (str_at(g, "/kind"), str_at(g, "/assessment")))
        .collect();
    assert_eq!(own.len(), writers.len().saturating_add(1), "{own:?}");
    for (kind, assessment, count) in [
        ("non_vacuity", "witnessed", 1),
        ("initialization", "checked-proof", 1),
        (
            "preservation",
            "checked-proof",
            writers.len().saturating_sub(1),
        ),
    ] {
        assert_eq!(
            own.iter()
                .filter(|&&goal| goal == (Some(kind), Some(assessment)))
                .count(),
            count,
            "{own:?}"
        );
    }
    let grade = arr_at(report, "/grades/grades")?
        .iter()
        .find(|g| str_at(g, "/member") == Some(rule))
        .ok_or("grade")?;
    assert_eq!(str_at(grade, "/grade"), Some("local"), "{grade}");
    assert_eq!(
        str_at(grade, "/evidenceKind"),
        Some("checked-proof"),
        "{grade}"
    );
    let ev = str_at(grade, "/evidenceDigest").ok_or("evidenceDigest")?;
    assert_sha256(ev);
    assert_ne!(ev, digest, "{grade}");
    assert_eq!(str_at(grade, "/modelDigest"), Some(digest), "{grade}");
    assert_eq!(grade.get("meetsProofPolicy"), Some(&json!(false)));
    Ok(())
}

pub(super) fn assert_unproved(
    report: &Value,
    entry: &str,
    rule: &'static str,
    writers: &[&str],
) -> Result<()> {
    let row = object_row(report, entry)?;
    assert_eq!(row.get("laws"), Some(&json!([rule])), "{row}");
    assert_eq!(row.get("writers"), Some(&json!(writers)), "{row}");
    let analysis = row.get("analysis").ok_or("analysis")?;
    assert!(analysis.get("witnessedWriters").is_none(), "{analysis}");
    assert!(analysis.get("writerCertificates").is_none(), "{analysis}");
    let reason = str_at(analysis, "/reason").ok_or("missing writer diagnostic")?;
    assert!(reason.contains(rule), "{reason}");
    assert!(writers.iter().any(|id| reason.starts_with(*id)), "{reason}");
    let claim = object_preservation(report, entry)?.get(rule).ok_or(rule)?;
    assert!(check_entry(claim, writers, false)?.is_none(), "{claim}");
    assert_not_full_grade(report, rule)
}
