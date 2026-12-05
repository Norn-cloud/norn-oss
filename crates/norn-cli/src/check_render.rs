//! Presentations of the `norn check` report: concise `text` (the default), a
//! minimal `compact` JSON object, and the lossless checker `json`.
//!
//! Rendering never changes admission: the exit code and the checker report are
//! computed first, and only the printed stdout differs between formats. A
//! document that is not a check or authoring report is printed unchanged.

use crate::explain_support::{
    LawHonestyEntry, load_candidate_law_honesty, lookup_diagnostic_advice,
};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// Characters of `receiptSha256` shown in the text header.
const RECEIPT_PREFIX_LEN: usize = 12;
/// Characters of a witness rendering shown before it is cut.
const WITNESS_PREVIEW_LEN: usize = 160;

/// Output format of `norn check`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum CheckFormat {
    /// One status line, one block per diagnostic, and one-line analysis summaries.
    #[default]
    Text,
    /// Minimal JSON: admission, receipt digest, diagnostics and summaries only.
    Compact,
    /// The exact checker report, unchanged.
    Json,
}

/// The check report plus the candidate artifacts it was computed from.
pub(crate) struct CheckRun {
    pub(crate) output: crate::authoring::CommandOutput,
    pub(crate) artifacts_json: Option<String>,
    pub(crate) strict_anchoring: bool,
}

impl From<crate::authoring::CommandOutput> for CheckRun {
    fn from(output: crate::authoring::CommandOutput) -> Self {
        Self {
            output,
            artifacts_json: None,
            strict_anchoring: false,
        }
    }
}

/// Renders `run` in `format`, keeping its exit code and stderr.
pub(crate) fn render_run(run: CheckRun, format: CheckFormat) -> crate::authoring::CommandOutput {
    let CheckRun {
        mut output,
        artifacts_json,
        ..
    } = run;
    if output.stdout.is_empty() {
        return output;
    }
    let grades = artifacts_json
        .as_deref()
        .and_then(|artifacts| crate::check_grades::load(artifacts, &output.stdout));
    if grades.as_ref().is_some_and(crate::check_grades::refused) {
        output.exit_code = output.exit_code.max(1);
    }
    if format == CheckFormat::Json {
        if let Some(sidecar) = &grades {
            output.stdout = crate::check_grades::with_member(&output.stdout, sidecar);
        }
        return output;
    }
    let law_honesty = artifacts_json
        .as_deref()
        .and_then(load_candidate_law_honesty);
    output.stdout = render_with(
        &output.stdout,
        format,
        law_honesty.as_deref(),
        grades.as_ref(),
    );
    output
}

/// Renders one raw check report; non-report documents are returned unchanged.
#[cfg(test)]
pub(crate) fn render(
    raw: &str,
    format: CheckFormat,
    law_honesty: Option<&[LawHonestyEntry]>,
) -> String {
    render_with(raw, format, law_honesty, None)
}

/// `render` with the `norn-checker/grades@1` sidecar: its findings join the report's,
/// its summary joins the others, and a refusal in it refuses the check.
fn render_with(
    raw: &str,
    format: CheckFormat,
    law_honesty: Option<&[LawHonestyEntry]>,
    grades: Option<&Value>,
) -> String {
    if format == CheckFormat::Json {
        return raw.to_owned();
    }
    let Ok(report) = serde_json::from_str::<Value>(raw) else {
        return raw.to_owned();
    };
    let Some(admitted) = admission(&report) else {
        return raw.to_owned();
    };
    let mut findings = collect_findings(&report);
    if let Some(sidecar) = grades {
        findings.extend(
            diagnostic_items(sidecar.get("findings"))
                .iter()
                .map(|item| finding(item, None)),
        );
    }
    let admitted = admitted && !grades.is_some_and(crate::check_grades::refused);
    let summaries = Summaries::of(&report, law_honesty, grades);
    match format {
        CheckFormat::Compact => compact(&report, admitted, &findings, &summaries).to_string(),
        CheckFormat::Text | CheckFormat::Json => text(&report, admitted, &findings, &summaries),
    }
}

/// `Some(admitted)` for a checker report (`admitted`) or an authoring refusal (`ok`).
fn admission(report: &Value) -> Option<bool> {
    report
        .get("admitted")
        .and_then(Value::as_bool)
        .or_else(|| report.get("ok").and_then(Value::as_bool))
}

/// One diagnostic reduced to the fields a reader acts on.
#[derive(Debug, PartialEq, Eq)]
struct Finding {
    severity: String,
    code: String,
    location: Option<String>,
    message: String,
    witness: Option<String>,
    fix: Option<String>,
    no_fix: Option<String>,
}

fn diagnostic_items(value: Option<&Value>) -> &[Value] {
    match value {
        Some(Value::Array(items)) => items,
        Some(Value::Object(map)) => match map.get("diagnostics") {
            Some(Value::Array(items)) => items,
            _ => &[],
        },
        _ => &[],
    }
}

fn collect_findings(report: &Value) -> Vec<Finding> {
    let top_file = report.get("file").and_then(Value::as_str);
    let mut findings: Vec<Finding> = diagnostic_items(report.get("diagnostics"))
        .iter()
        .map(|item| finding(item, top_file))
        .collect();
    if let Some(Value::Array(failures)) = report.get("failures") {
        for failure in failures {
            let file = failure.get("file").and_then(Value::as_str);
            findings.extend(
                diagnostic_items(failure.get("diagnostics"))
                    .iter()
                    .map(|item| finding(item, file)),
            );
        }
    }
    findings
}

fn str_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn finding(item: &Value, default_file: Option<&str>) -> Finding {
    let code = str_field(item, "code").unwrap_or_default();
    let (registry_fix, registry_no_fix) = lookup_diagnostic_advice(&code);
    Finding {
        severity: str_field(item, "severity").unwrap_or_else(|| "error".to_owned()),
        location: location(item, default_file),
        message: str_field(item, "message").unwrap_or_default(),
        witness: item.get("witness").map(witness_summary),
        fix: str_field(item, "fix").or(registry_fix),
        no_fix: str_field(item, "no_fix").or(registry_no_fix),
        code,
    }
}

/// `file:line:column` for authoring diagnostics, else `artifactId pointer`.
fn location(item: &Value, default_file: Option<&str>) -> Option<String> {
    let file = str_field(item, "file").or_else(|| default_file.map(str::to_owned));
    let position = item.get("start").unwrap_or(item);
    let line = position.get("line").and_then(Value::as_u64);
    let column = position.get("column").and_then(Value::as_u64);
    if let Some(file) = file {
        return Some(match (line, column) {
            (Some(line), Some(column)) => format!("{file}:{line}:{column}"),
            (Some(line), None) => format!("{file}:{line}"),
            (None, _) => file,
        });
    }
    let artifact = str_field(item, "artifactId");
    let pointer = item
        .pointer("/span/pointer")
        .and_then(Value::as_str)
        .filter(|pointer| !pointer.is_empty())
        .map(str::to_owned);
    let target = match (artifact, pointer) {
        (Some(artifact), Some(pointer)) => Some(format!("{artifact} {pointer}")),
        (Some(artifact), None) => Some(artifact),
        (None, Some(pointer)) => Some(pointer),
        (None, None) => None,
    };
    if let Some(file) = item.pointer("/span/sourcePath").and_then(Value::as_str) {
        let source = item.pointer("/span/source");
        let start = source
            .and_then(|span| span.get("start"))
            .and_then(Value::as_u64);
        let end = source
            .and_then(|span| span.get("end"))
            .and_then(Value::as_u64);
        let file = match (start, end) {
            (Some(start), Some(end)) => format!("{file} bytes {start}..{end}"),
            _ => file.to_owned(),
        };
        return Some(match target {
            Some(target) => format!("{file} ({target})"),
            None => file,
        });
    }
    target
}

fn witness_summary(witness: &Value) -> String {
    let steps = witness.get("steps").and_then(Value::as_array).map(Vec::len);
    let detail = witness
        .get("counterexample")
        .map_or_else(|| witness.to_string(), Value::to_string);
    let preview: String = detail.chars().take(WITNESS_PREVIEW_LEN).collect();
    let cut = if preview.len() < detail.len() {
        "..."
    } else {
        ""
    };
    match steps {
        Some(count) if witness.get("counterexample").is_some() => {
            format!(
                "{}; counterexample {preview}{cut}",
                plural(count, "step", "steps")
            )
        }
        Some(count) => plural(count, "step", "steps"),
        None => format!("{preview}{cut}"),
    }
}

/// One-line summaries of the additive analyses attached to an admitted report.
struct Summaries {
    obligations: Option<Value>,
    red_team: Option<Value>,
    anchoring: Option<Value>,
    structural_duplicates: Option<Value>,
    law_honesty: Option<Value>,
    grades: Option<Value>,
}

impl Summaries {
    fn of(report: &Value, law_honesty: Option<&[LawHonestyEntry]>, grades: Option<&Value>) -> Self {
        Self {
            obligations: report.get("obligations").map(obligations_summary),
            red_team: report.get("redTeam").map(red_team_summary),
            anchoring: report.get("anchoring").map(anchoring_summary),
            structural_duplicates: report
                .get("structural")
                .and_then(structural_duplicates_summary),
            law_honesty: law_honesty.map(law_honesty_summary),
            grades: grades.map(crate::check_grades::summary),
        }
    }
}

fn unavailable(value: &Value) -> Option<Value> {
    (value.get("status").and_then(Value::as_str) == Some("unavailable")).then(|| {
        let reason = value
            .get("reason")
            .or_else(|| value.get("error"))
            .cloned()
            .unwrap_or(Value::Null);
        json!({ "status": "unavailable", "reason": reason })
    })
}

fn obligations_summary(value: &Value) -> Value {
    unavailable(value).unwrap_or_else(|| {
        json!({
            "status": value.get("status").cloned().unwrap_or(Value::Null),
            "totalGoals": value.get("totalGoals").cloned().unwrap_or(Value::Null),
            "byKind": value.get("byKind").cloned().unwrap_or_else(|| json!({})),
            "truncated": value.get("truncated").cloned().unwrap_or(Value::Bool(false)),
        })
    })
}

fn red_team_summary(value: &Value) -> Value {
    unavailable(value).unwrap_or_else(|| {
        let mut by_category = Map::new();
        let mut total = 0_usize;
        if let Some(object) = value.as_object() {
            for (category, findings) in object {
                if let Some(items) = findings.as_array()
                    && !items.is_empty()
                {
                    total = total.saturating_add(items.len());
                    by_category.insert(category.clone(), json!(items.len()));
                }
            }
        }
        json!({ "total": total, "byCategory": by_category })
    })
}

fn anchoring_summary(value: &Value) -> Value {
    unavailable(value).unwrap_or_else(|| {
        let total = value
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| {
                value
                    .get("findings")
                    .and_then(Value::as_array)
                    .map_or(0, |items| u64::try_from(items.len()).unwrap_or(u64::MAX))
            });
        json!({
            "total": total,
            "byCode": value.get("byCode").cloned().unwrap_or_else(|| json!({})),
        })
    })
}

fn structural_duplicates_summary(value: &Value) -> Option<Value> {
    if let Some(unavail) = unavailable(value) {
        return Some(unavail);
    }
    let items = value
        .get("nonTrivialDuplicates")
        .and_then(Value::as_array)?;
    let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();
    let mut pairs: Vec<String> = Vec::new();
    let mut total = 0_usize;
    for item in items {
        if item.get("waived").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        total = total.saturating_add(1);
        let kind = item
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("candidate_exact");
        let slot = by_kind.entry(kind).or_default();
        *slot = slot.saturating_add(1);
        if pairs.len() < 8 {
            let left = item
                .get("leftId")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            let right = item
                .get("rightId")
                .and_then(Value::as_str)
                .unwrap_or("<unknown>");
            let bps = item
                .get("similarityBps")
                .and_then(Value::as_u64)
                .unwrap_or(10_000);
            pairs.push(format!("{left} ~ {right} ({bps} bps)"));
        }
    }
    (total > 0).then(|| {
        json!({
            "unwaived": total,
            "byKind": by_kind,
            "pairs": pairs,
        })
    })
}

fn law_honesty_summary(entries: &[LawHonestyEntry]) -> Value {
    let mut by_enforcement: BTreeMap<&str, usize> = BTreeMap::new();
    let mut by_proof: BTreeMap<&str, usize> = BTreeMap::new();
    for entry in entries {
        let slot = by_enforcement
            .entry(entry.enforcement.as_str())
            .or_default();
        *slot = slot.saturating_add(1);
        let slot = by_proof.entry(entry.proof.as_str()).or_default();
        *slot = slot.saturating_add(1);
    }
    json!({
        "total": entries.len(),
        "byEnforcement": by_enforcement,
        "byProof": by_proof,
    })
}

fn compact(report: &Value, admitted: bool, findings: &[Finding], summaries: &Summaries) -> Value {
    let diagnostics: Vec<Value> = findings
        .iter()
        .map(|item| {
            let mut object = Map::new();
            object.insert("severity".to_owned(), json!(item.severity));
            object.insert("code".to_owned(), json!(item.code));
            object.insert("location".to_owned(), json!(item.location));
            object.insert("message".to_owned(), json!(item.message));
            for (key, value) in [
                ("witness", &item.witness),
                ("fix", &item.fix),
                ("noFix", &item.no_fix),
            ] {
                if let Some(text) = value {
                    object.insert(key.to_owned(), json!(text));
                }
            }
            Value::Object(object)
        })
        .collect();
    let mut out = json!({
        "admitted": admitted,
        "receiptSha256": report.get("receiptSha256").cloned().unwrap_or(Value::Null),
        "diagnostics": diagnostics,
        "obligationsSummary": summaries.obligations,
        "redTeamSummary": summaries.red_team,
        "lawHonestySummary": summaries.law_honesty,
        "gradesSummary": summaries.grades,
    });
    if let (Some(map), Some(anchoring)) = (out.as_object_mut(), &summaries.anchoring) {
        map.insert("anchoringSummary".to_owned(), anchoring.clone());
    }
    if let (Some(map), Some(structural)) = (out.as_object_mut(), &summaries.structural_duplicates) {
        map.insert("structuralDuplicatesSummary".to_owned(), structural.clone());
    }
    out
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn header(report: &Value, admitted: bool, findings: &[Finding]) -> String {
    let mut parts = Vec::new();
    if let Some(artifacts) = report
        .pointer("/receipt/artifactSet/artifacts")
        .and_then(Value::as_array)
    {
        parts.push(plural(artifacts.len(), "artifact", "artifacts"));
    }
    let mut severities: BTreeMap<&str, usize> = BTreeMap::new();
    for item in findings {
        let slot = severities.entry(item.severity.as_str()).or_default();
        *slot = slot.saturating_add(1);
    }
    let mut diagnostics = plural(findings.len(), "diagnostic", "diagnostics");
    if !severities.is_empty() {
        let grouped: Vec<String> = severities
            .iter()
            .map(|(severity, count)| format!("{count} {severity}"))
            .collect();
        diagnostics = format!("{diagnostics} ({})", grouped.join(", "));
    }
    parts.push(diagnostics);
    if let Some(digest) = report.get("receiptSha256").and_then(Value::as_str) {
        let prefix: String = digest.chars().take(RECEIPT_PREFIX_LEN).collect();
        parts.push(format!("receipt {prefix}"));
    }
    let status = if admitted { "ADMITTED" } else { "REFUSED" };
    format!("{status}: {}", parts.join(", "))
}

fn counts_line(map: Option<&Value>) -> String {
    let Some(Value::Object(map)) = map else {
        return String::new();
    };
    let parts: Vec<String> = map
        .iter()
        .map(|(key, count)| format!("{key} {count}"))
        .collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    }
}

fn unavailable_line(label: &str, summary: &Value) -> Option<String> {
    (summary.get("status").and_then(Value::as_str) == Some("unavailable")).then(|| {
        let reason = summary
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or("no reason given");
        format!("{label}: unavailable ({reason})")
    })
}

fn summary_lines(summaries: &Summaries) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(summary) = &summaries.obligations {
        lines.push(unavailable_line("obligations", summary).unwrap_or_else(|| {
            let total = summary
                .get("totalGoals")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let truncated = if summary.get("truncated").and_then(Value::as_bool) == Some(true) {
                ", truncated"
            } else {
                ""
            };
            format!(
                "obligations: {}{}{truncated}",
                plural(
                    usize::try_from(total).unwrap_or(usize::MAX),
                    "goal",
                    "goals"
                ),
                counts_line(summary.get("byKind"))
            )
        }));
    }
    if let Some(summary) = &summaries.red_team {
        lines.push(unavailable_line("redTeam", summary).unwrap_or_else(|| {
            let total = summary.get("total").and_then(Value::as_u64).unwrap_or(0);
            format!(
                "redTeam: {}{}",
                plural(
                    usize::try_from(total).unwrap_or(usize::MAX),
                    "advisory finding",
                    "advisory findings"
                ),
                counts_line(summary.get("byCategory"))
            )
        }));
    }
    if let Some(summary) = &summaries.anchoring {
        lines.push(unavailable_line("anchoring", summary).unwrap_or_else(|| {
            let total = summary.get("total").and_then(Value::as_u64).unwrap_or(0);
            format!(
                "anchoring: {}{}",
                plural(
                    usize::try_from(total).unwrap_or(usize::MAX),
                    "finding",
                    "findings"
                ),
                counts_line(summary.get("byCode"))
            )
        }));
    }
    if let Some(summary) = &summaries.structural_duplicates {
        lines.push(
            unavailable_line("structuralDuplicates", summary).unwrap_or_else(|| {
                let total = summary.get("unwaived").and_then(Value::as_u64).unwrap_or(0);
                let pairs: Vec<&str> = summary
                    .get("pairs")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let detail = if pairs.is_empty() {
                    String::new()
                } else {
                    format!(": {}", pairs.join(", "))
                };
                format!(
                    "structuralDuplicates: {}{}{detail}",
                    plural(
                        usize::try_from(total).unwrap_or(usize::MAX),
                        "unwaived non-trivial duplicate",
                        "unwaived non-trivial duplicates"
                    ),
                    counts_line(summary.get("byKind"))
                )
            }),
        );
    }
    if let Some(summary) = &summaries.law_honesty {
        let total = summary.get("total").and_then(Value::as_u64).unwrap_or(0);
        let laws = plural(usize::try_from(total).unwrap_or(usize::MAX), "law", "laws");
        lines.push(if total == 0 {
            format!("lawHonesty: {laws}")
        } else {
            format!(
                "lawHonesty: {laws}{}; proof{}",
                counts_line(summary.get("byEnforcement")),
                counts_line(summary.get("byProof"))
            )
        });
    }
    if let Some(summary) = &summaries.grades {
        lines.push(crate::check_grades::summary_line(summary));
    }
    lines
}

fn text(report: &Value, admitted: bool, findings: &[Finding], summaries: &Summaries) -> String {
    let mut lines = vec![header(report, admitted, findings)];
    for item in findings {
        let at = item
            .location
            .as_deref()
            .map_or_else(String::new, |location| format!(" at {location}"));
        lines.push(format!(
            "{} {}{at}: {}",
            item.severity, item.code, item.message
        ));
        if let Some(witness) = &item.witness {
            lines.push(format!("  witness: {witness}"));
        }
        if let Some(fix) = &item.fix {
            lines.push(format!("  fix: {fix}"));
        } else if let Some(no_fix) = &item.no_fix {
            lines.push(format!("  no_fix: {no_fix}"));
        }
    }
    lines.extend(summary_lines(summaries));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::{CheckFormat, render};
    use serde_json::{Value, json};
    use std::error::Error;

    type TestResult = Result<(), Box<dyn Error>>;

    const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn admitted_report() -> Value {
        json!({
            "format": "norn-checker-abi/check@1",
            "admitted": true,
            "diagnostics": {"format": "norn-checker/diagnostics@1", "diagnostics": []},
            "receipt": {"artifactSet": {"artifacts": [
                {"artifactId": "a", "sha256": DIGEST},
                {"artifactId": "b", "sha256": DIGEST}
            ]}},
            "receiptSha256": DIGEST,
            "obligations": {"status": "generated_unproved", "totalGoals": 3,
                "byKind": {"mapping_totality": 1, "writer_preservation": 2}, "goals": [{"id": "g"}], "truncated": false},
            "redTeam": {"scopeConfinement": [{"ruleId": "r"}], "unconstrainedWrites": []},
        })
    }

    fn refused_report() -> Value {
        json!({
            "format": "norn-checker-abi/check@1",
            "admitted": false,
            "diagnostics": {"format": "norn-checker/diagnostics@1", "diagnostics": [{
                "code": "ir.validation.required_field",
                "severity": "error",
                "message": "namespace is required",
                "span": {"pointer": "/namespace", "source": null},
                "artifactId": "demo.task",
                "remediation": "fix_definition",
                "witness": {"steps": [{"edge": "e", "moves": []}], "counterexample": {"x": 1}}
            }]},
            "receipt": null,
            "receiptSha256": null,
        })
    }

    #[test]
    fn text_is_one_status_line_and_one_line_summaries_without_receipt_hashes() -> TestResult {
        let raw = admitted_report().to_string();
        let text = render(&raw, CheckFormat::Text, None);
        let first = text.lines().next().ok_or("empty text")?;
        assert_eq!(
            first,
            "ADMITTED: 2 artifacts, 0 diagnostics, receipt 0123456789ab"
        );
        assert!(text.contains("obligations: 3 goals (mapping_totality 1, writer_preservation 2)"));
        assert!(text.contains("redTeam: 1 advisory finding (scopeConfinement 1)"));
        assert!(
            !text.contains(DIGEST),
            "text must not print full receipt or artifact SHA-256 values:\n{text}"
        );
        Ok(())
    }

    #[test]
    fn text_renders_each_diagnostic_with_location_witness_and_fix() -> TestResult {
        let raw = refused_report().to_string();
        let text = render(&raw, CheckFormat::Text, None);
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some("REFUSED: 1 diagnostic (1 error)"),
            "{text}"
        );
        assert_eq!(
            lines.next(),
            Some(
                "error ir.validation.required_field at demo.task /namespace: namespace is required"
            ),
            "{text}"
        );
        assert_eq!(
            lines.next(),
            Some("  witness: 1 step; counterexample {\"x\":1}"),
            "{text}"
        );
        let advice = lines.next().ok_or("missing fix/no_fix line")?;
        assert!(
            advice.starts_with("  fix: ") || advice.starts_with("  no_fix: "),
            "{text}"
        );
        Ok(())
    }

    #[test]
    fn authoring_refusals_render_file_line_and_column() {
        let raw = json!({
            "ok": false,
            "file": "src/task.ts",
            "diagnostics": [{"code": "NORN-FLOW-SYMBOL", "message": "unknown symbol",
                "start": {"line": 4, "column": 9}, "end": {"line": 4, "column": 12}, "construct": "x"}],
        })
        .to_string();
        let text = render(&raw, CheckFormat::Text, None);
        assert!(
            text.contains("error NORN-FLOW-SYMBOL at src/task.ts:4:9: unknown symbol"),
            "{text}"
        );
    }

    #[test]
    fn expression_budget_refusal_renders_source_bytes_and_remediation() {
        let raw = json!({"admitted": false, "diagnostics": [{
            "code": "expr.cost.exceeds_budget", "severity": "error", "message": "over budget",
            "artifactId": "demo.action", "span": {"pointer": "/payload/preconditions/0",
                "sourcePath": "src/task.ts", "source": {"start": 4, "end": 9}}
        }]})
        .to_string();
        let text = render(&raw, CheckFormat::Text, None);
        assert!(text.contains("src/task.ts bytes 4..9 (demo.action /payload/preconditions/0)"));
        assert!(text.contains("Simplify the highlighted sub-expression"));
    }

    #[test]
    fn compact_keeps_only_admission_digest_diagnostics_and_summaries() -> TestResult {
        let raw = admitted_report().to_string();
        let compact: Value = serde_json::from_str(&render(&raw, CheckFormat::Compact, None))?;
        let mut keys: Vec<&str> = compact
            .as_object()
            .ok_or("compact must be an object")?
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "admitted",
                "diagnostics",
                "gradesSummary",
                "lawHonestySummary",
                "obligationsSummary",
                "receiptSha256",
                "redTeamSummary"
            ]
        );
        assert_eq!(compact["admitted"], json!(true));
        assert_eq!(compact["receiptSha256"], json!(DIGEST));
        assert_eq!(compact["obligationsSummary"]["totalGoals"], json!(3));
        assert!(compact["obligationsSummary"].get("goals").is_none());
        assert_eq!(compact["redTeamSummary"]["total"], json!(1));
        assert!(!compact.to_string().contains("artifactSet"));
        Ok(())
    }

    #[test]
    fn check_parses_artifacts_scope_and_format_flags() {
        use clap::Parser as _;
        let parse = |argv: &[&str]| crate::Cli::try_parse_from(argv);
        let parsed = parse(&[
            "norn",
            "check",
            "--artifacts",
            "dist",
            "--org",
            "org_demo",
            "--env",
            "dev",
            "--format",
            "compact",
        ]);
        let Ok(crate::Cli {
            command: crate::Command::Check(args),
        }) = parsed
        else {
            panic!("--artifacts DIR --org --env --format compact must parse");
        };
        assert_eq!(args.output_format(), CheckFormat::Compact);
        let Ok(crate::Cli {
            command: crate::Command::Check(json_args),
        }) = parse(&["norn", "check", "--artifacts", "a.json", "--json"])
        else {
            panic!("--json must parse");
        };
        assert_eq!(json_args.output_format(), CheckFormat::Json);
        let Ok(crate::Cli {
            command: crate::Command::Check(default_args),
        }) = parse(&["norn", "check", "--artifacts", "a.json"])
        else {
            panic!("--artifacts without --context must parse");
        };
        assert_eq!(default_args.output_format(), CheckFormat::Text);
        assert!(
            parse(&[
                "norn",
                "check",
                "--artifacts",
                "a.json",
                "--json",
                "--format",
                "text"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "norn",
                "check",
                "--artifacts",
                "a.json",
                "--org",
                "org_demo"
            ])
            .is_err()
        );
    }

    #[test]
    fn json_is_lossless_and_unknown_documents_pass_through() {
        let raw = admitted_report().to_string();
        assert_eq!(render(&raw, CheckFormat::Json, None), raw);
        let other = "{\"digest\":\"abc\"}";
        assert_eq!(render(other, CheckFormat::Text, None), other);
        assert_eq!(render("not json", CheckFormat::Compact, None), "not json");
    }

    #[test]
    fn law_honesty_counts_group_enforcement_and_proof() {
        let entries = [
            crate::explain_support::LawHonestyEntry {
                artifact_id: "a".to_owned(),
                law_id: "l1".to_owned(),
                enforcement: "enforced".to_owned(),
                proof: "unknown".to_owned(),
                evidence_digest: None,
                reason: None,
                grade: None,
            },
            crate::explain_support::LawHonestyEntry {
                artifact_id: "a".to_owned(),
                law_id: "l2".to_owned(),
                enforcement: "declared-only".to_owned(),
                proof: "unknown".to_owned(),
                evidence_digest: None,
                reason: None,
                grade: None,
            },
        ];
        let raw = admitted_report().to_string();
        let text = render(&raw, CheckFormat::Text, Some(&entries));
        assert!(
            text.contains("lawHonesty: 2 laws (declared-only 1, enforced 1); proof (unknown 2)"),
            "{text}"
        );
    }

    #[test]
    fn a_refusing_grades_sidecar_refuses_and_lists_its_finding() {
        let raw = admitted_report().to_string();
        let sidecar = json!({
            "grades": [{"grade": "unknown", "artifactId": "core.A.law", "member": "core.a"}],
            "findings": [{
                "code": "core.laws.model_disagreement",
                "severity": "error",
                "artifactId": "core.A.law",
                "member": "core.a",
                "message": "law core.a of core.A.law: the protected rule is refused",
                "witness": [{"input": {"amount": "0.00"}, "evaluator": "exact"}],
            }],
            "refused": true,
            "sha256": DIGEST,
        });
        let text = super::render_with(&raw, CheckFormat::Text, None, Some(&sidecar));
        assert!(text.starts_with("REFUSED: "), "{text}");
        assert!(
            text.contains("error core.laws.model_disagreement at core.A.law: "),
            "{text}"
        );
        assert!(
            text.contains("grades: 1 rule (unknown 1); sidecar 0123456789ab; refused"),
            "{text}"
        );
        let compact = super::render_with(&raw, CheckFormat::Compact, None, Some(&sidecar));
        let compact: Value = serde_json::from_str(&compact).unwrap_or_default();
        assert_eq!(compact["admitted"], json!(false));
        assert_eq!(compact["gradesSummary"]["byGrade"]["unknown"], json!(1));
    }
}
