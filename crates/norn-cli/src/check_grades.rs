//! GRADE-1 in `norn check`: the `norn-checker/grades@1` sidecar beside the check report.
//!
//! The sidecar pins the report's receipt and is never part of it. `json` gains a
//! top-level `grades` member, `compact` a `gradesSummary`, and `text` one summary line
//! plus any grading finding. A finding of error severity, a protected rule whose model
//! disagrees with the evaluator, refuses the check.

use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Characters of the sidecar digest shown in text.
const DIGEST_PREFIX_LEN: usize = 12;

/// The sidecar for `raw`, a check report computed from `artifacts_json`; `None` for a
/// document without a receipt.
pub(crate) fn load(artifacts_json: &str, raw: &str) -> Option<Value> {
    let text = norn_checker_wasm::grades_sidecar_json(artifacts_json, raw).ok()?;
    serde_json::from_str(&text).ok()
}

/// Whether the sidecar refuses the check.
pub(crate) fn refused(sidecar: &Value) -> bool {
    sidecar.get("refused").and_then(Value::as_bool) == Some(true)
}

fn grades(sidecar: &Value) -> &[Value] {
    sidecar
        .get("grades")
        .and_then(Value::as_array)
        .map_or_default(Vec::as_slice)
}

/// Rule counts by grade, the sidecar digest, and whether it refuses.
pub(crate) fn summary(sidecar: &Value) -> Value {
    let mut by_grade: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in grades(sidecar) {
        if let Some(grade) = entry.get("grade").and_then(Value::as_str) {
            let slot = by_grade.entry(grade).or_default();
            *slot = slot.saturating_add(1);
        }
    }
    json!({
        "total": grades(sidecar).len(),
        "byGrade": by_grade,
        "sha256": sidecar.get("sha256").cloned().unwrap_or(Value::Null),
        "refused": refused(sidecar),
    })
}

/// `grades: 4 rules (checked 1, unknown 3); sidecar 0123456789ab`.
pub(crate) fn summary_line(summary: &Value) -> String {
    let total = summary.get("total").and_then(Value::as_u64).unwrap_or(0);
    let counts: Vec<String> = summary
        .get("byGrade")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(grade, count)| format!("{grade} {count}"))
        .collect();
    let rules = if total == 1 { "rule" } else { "rules" };
    let counts = if counts.is_empty() {
        String::new()
    } else {
        format!(" ({})", counts.join(", "))
    };
    let digest: String = summary
        .get("sha256")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(DIGEST_PREFIX_LEN)
        .collect();
    let refused = if refused(summary) { "; refused" } else { "" };
    format!("grades: {total} {rules}{counts}; sidecar {digest}{refused}")
}

/// `raw` with the sidecar as its last top-level member, `grades`; every other byte of the
/// report is kept.
pub(crate) fn with_member(raw: &str, sidecar: &Value) -> String {
    let trimmed = raw.trim_end();
    let tail = raw.get(trimmed.len()..).unwrap_or_default();
    match trimmed.strip_suffix('}') {
        Some(body) if trimmed.starts_with('{') => {
            let separator = if body.trim_end().ends_with('{') {
                ""
            } else {
                ","
            };
            format!("{body}{separator}\"grades\":{sidecar}}}{tail}")
        }
        Some(_) | None => raw.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{summary, summary_line, with_member};
    use serde_json::{Value, json};
    use std::error::Error;

    fn sidecar(refused: bool) -> Value {
        json!({
            "format": "norn-checker/grades@1",
            "grades": [
                {"grade": "checked", "artifactId": "a.law", "member": "a"},
                {"grade": "unknown", "artifactId": "b.law", "member": "b"},
                {"grade": "unknown", "artifactId": "c.law", "member": "c"},
            ],
            "findings": [],
            "refused": refused,
            "sha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        })
    }

    #[test]
    fn the_summary_line_counts_grades_without_the_full_digest() {
        let line = summary_line(&summary(&sidecar(false)));
        assert_eq!(
            line,
            "grades: 3 rules (checked 1, unknown 2); sidecar 0123456789ab"
        );
        assert!(summary_line(&summary(&sidecar(true))).ends_with("; refused"));
    }

    #[test]
    fn the_json_report_gains_only_a_grades_member() -> Result<(), Box<dyn Error>> {
        let raw = r#"{"admitted":true,"receiptSha256":"ab"}"#;
        let joined = with_member(raw, &sidecar(false));
        assert!(joined.starts_with(r#"{"admitted":true,"receiptSha256":"ab","grades":{"#));
        let parsed: Value = serde_json::from_str(&joined)?;
        assert_eq!(parsed["grades"], sidecar(false));
        assert_eq!(parsed["admitted"], json!(true));
        assert_eq!(
            with_member("{}\n", &sidecar(false)),
            format!("{{\"grades\":{}}}\n", sidecar(false))
        );
        assert_eq!(with_member("not json", &sidecar(false)), "not json");
        Ok(())
    }
}
