use crate::explain_support::{LawHonestyEntry, lookup_diagnostic_advice};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

const RECEIPT_PREFIX_LEN: usize = 12;
const WITNESS_PREVIEW_LEN: usize = 160;

#[doc = " Output format of `norn check`."]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, serde::Serialize)]
pub(crate) enum CheckFormat {
    #[doc = " One status line, one block per diagnostic, and one-line analysis summaries."]
    #[default]
    Text,
    #[doc = " Minimal JSON: admission, receipt digest, diagnostics and summaries only."]
    Compact,
    #[doc = " The exact checker report, unchanged."]
    Json,
}

pub(crate) struct CheckRun {
    pub(crate) output: crate::authoring::CommandOutput,
    pub(crate) artifacts_json: Option<String>,
    pub(crate) context_json: Option<String>,
    pub(crate) prove: bool,
}

impl From<crate::authoring::CommandOutput> for CheckRun {
    fn from(output: crate::authoring::CommandOutput) -> Self {
        Self {
            output,
            artifacts_json: None,
            context_json: None,
            prove: false,
        }
    }
}

pub(crate) fn render_run(run: CheckRun, format: CheckFormat) -> crate::authoring::CommandOutput {
    render_run_inner(run, format, None)
}

pub(crate) fn render_run_with_law_gaps(
    run: CheckRun,
    format: CheckFormat,
    limit: usize,
) -> crate::authoring::CommandOutput {
    render_run_inner(run, format, Some(limit))
}

fn render_run_inner(
    run: CheckRun,
    format: CheckFormat,
    law_gaps_limit: Option<usize>,
) -> crate::authoring::CommandOutput {
    let CheckRun {
        mut output,
        artifacts_json,
        context_json,
        prove,
    } = run;
    if output.stdout.is_empty() {
        return output;
    }
    let _ = prove;
    let context = context_json.as_deref().unwrap_or("null");
    let grades = artifacts_json.as_deref().and_then(|artifacts| {
        crate::check_grades::load_with_context(artifacts, context, &output.stdout)
    });
    let law_gaps = law_gaps_limit.and_then(|limit| {
        artifacts_json
            .as_deref()
            .map(|artifacts| crate::check_law_gaps::load_with_context(artifacts, context, limit))
    });
    let law_honesty = (format != CheckFormat::Json)
        .then(|| {
            artifacts_json.as_deref().and_then(|artifacts| {
                crate::explain_support::load_candidate_law_honesty_with_context(artifacts, context)
            })
        })
        .flatten();
    if grades.as_ref().is_some_and(crate::check_grades::refused) {
        output.exit_code = output.exit_code.max(1);
    }
    if format == CheckFormat::Json {
        if let Some(sidecar) = &grades {
            output.stdout = crate::check_grades::with_member(&output.stdout, sidecar);
        }
        if let Some(sidecar) = &law_gaps {
            output.stdout = crate::check_law_gaps::with_member(&output.stdout, sidecar);
        }
        return output;
    }
    output.stdout = render_with_law_gaps(
        &output.stdout,
        format,
        law_honesty.as_deref(),
        grades.as_ref(),
        law_gaps.as_ref(),
    );
    output
}

#[cfg(test)]
fn render_with(
    raw: &str,
    format: CheckFormat,
    law_honesty: Option<&[LawHonestyEntry]>,
    grades: Option<&Value>,
) -> String {
    render_with_law_gaps(raw, format, law_honesty, grades, None)
}

fn render_with_law_gaps(
    raw: &str,
    format: CheckFormat,
    law_honesty: Option<&[LawHonestyEntry]>,
    grades: Option<&Value>,
    law_gaps: Option<&Value>,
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
        CheckFormat::Compact => {
            let mut value = compact(&report, admitted, &findings, &summaries);
            if let (Some(map), Some(sidecar)) = (value.as_object_mut(), law_gaps) {
                map.insert(
                    "lawGapsSummary".to_owned(),
                    crate::check_law_gaps::summary(sidecar),
                );
            }
            value.to_string()
        }
        CheckFormat::Text | CheckFormat::Json => {
            let mut rendered = text(&report, admitted, &findings, &summaries);
            if let Some(sidecar) = law_gaps {
                for line in crate::check_law_gaps::lines(sidecar) {
                    rendered.push('\n');
                    rendered.push_str(&line);
                }
            }
            rendered
        }
    }
}

fn admission(report: &Value) -> Option<bool> {
    report
        .get("admitted")
        .and_then(Value::as_bool)
        .or_else(|| report.get("ok").and_then(Value::as_bool))
}

#[derive(Debug, PartialEq, Eq)]
struct Finding {
    severity: String,
    code: String,
    location: Option<String>,
    message: String,
    witness: Option<String>,
    advice: DiagnosticAdvice,
}

#[derive(Debug, PartialEq, Eq)]
struct DiagnosticAdvice {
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
    for lint in ["/ontologyLint/findings", "/settingDates/findings"] {
        findings.extend(
            diagnostic_items(report.pointer(lint))
                .iter()
                .map(|item| finding(item, top_file)),
        );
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
        advice: DiagnosticAdvice {
            fix: str_field(item, "fix").or(registry_fix),
            no_fix: str_field(item, "no_fix").or(registry_no_fix),
        },
        code,
    }
}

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

struct Summaries {
    admission: AdmissionSummaries,
    lint: LintSummaries,
    review: ReviewSummaries,
}

struct ReviewSummaries {
    red_team: Option<Value>,
    law_honesty: Option<Value>,
    grades: Option<Value>,
}

struct AdmissionSummaries {
    obligations: Option<Value>,
    anchoring: Option<Value>,
}

struct LintSummaries {
    ontology_lint: Option<Value>,
    structural_duplicates: Option<Value>,
}

impl Summaries {
    fn of(report: &Value, law_honesty: Option<&[LawHonestyEntry]>, grades: Option<&Value>) -> Self {
        Self {
            admission: AdmissionSummaries {
                obligations: report.get("obligations").map(obligations_summary),
                anchoring: report.get("anchoring").map(anchoring_summary),
            },
            lint: LintSummaries {
                ontology_lint: report.get("ontologyLint").map(ontology_lint_summary),
                structural_duplicates: report
                    .get("structural")
                    .and_then(structural_duplicates_summary),
            },
            review: ReviewSummaries {
                red_team: report.get("redTeam").map(red_team_summary),
                law_honesty: law_honesty.map(law_honesty_summary),
                grades: grades.map(grades_summary_with_backend),
            },
        }
    }
}

fn grades_summary_with_backend(sidecar: &Value) -> Value {
    let mut summary = crate::check_grades::summary(sidecar);
    if let Some(map) = summary.as_object_mut()
        && let Some(backend) = sidecar.get("smtBackend")
    {
        map.insert("smtBackend".to_owned(), backend.clone());
    }
    summary
}

fn ontology_lint_summary(value: &Value) -> Value {
    unavailable(value).unwrap_or_else(|| {
        let items = diagnostic_items(value.get("findings"));
        let total = value
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| u64::try_from(items.len()).unwrap_or(u64::MAX));
        let mut by_code: BTreeMap<&str, usize> = BTreeMap::new();
        for item in items {
            if let Some(code) = item.get("code").and_then(Value::as_str) {
                let slot = by_code.entry(code).or_default();
                *slot = slot.saturating_add(1);
            }
        }
        json!({
            "total": total,
            "byCode": by_code,
        })
    })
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
    let incomplete = |reason: String| Some(json!({"status":"unavailable","reason":reason}));
    let items = match crate::red_team::structural::rows(value) {
        Ok(items) => items,
        Err(error) => return incomplete(error),
    };
    let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();
    let mut pairs = Vec::new();
    let mut total = 0_usize;
    for item in items {
        let row = match crate::red_team::structural::finding(item) {
            Ok(Some(row)) => row,
            Ok(None) => continue,
            Err(error) => return incomplete(error),
        };
        total = total.saturating_add(1);
        let slot = by_kind.entry(row.kind).or_default();
        *slot = slot.saturating_add(1);
        if pairs.len() < 8 {
            pairs.push(format!("{} ~ {} ({} bps)", row.left, row.right, row.score));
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
    let not_applied: BTreeSet<&str> = entries
        .iter()
        .filter(|entry| entry.enforcement == "declared-only")
        .map(|entry| entry.law_id.as_str())
        .collect();
    let mut summary = json!({
        "total": entries.len(),
        "byEnforcement": by_enforcement,
        "byProof": by_proof,
    });
    if !not_applied.is_empty()
        && let Some(fields) = summary.as_object_mut()
    {
        fields.insert("notApplied".to_owned(), json!(not_applied));
    }
    summary
}

fn feature_summary(report: &Value) -> Option<Value> {
    let features = report.get("featureReachability")?;
    let receipt = report.get("receiptSha256")?.as_str()?;
    if receipt.is_empty()
        || features.get("admissionReceiptSha256")?.as_str()? != receipt
        || features.get("admitted")?.as_bool()? != report.get("admitted")?.as_bool()?
        || features
            .pointer("/inputBinding/artifactSetSha256")?
            .as_str()?
            != report.pointer("/receipt/artifactSet/sha256")?.as_str()?
        || features.get("format")?.as_str()? != norn_checker_wasm::FEATURE_REACHABILITY_FORMAT
        || features.get("proofPolicy")? != &norn_checker_wasm::proof_policy()
        || features.get("semanticCoverage")?.as_str()? != "unknown"
    {
        return None;
    }
    let graphs = features.get("features")?.as_array()?;
    let actions = features.get("actions")?.as_array()?;
    let paths = graphs
        .iter()
        .filter(|graph| {
            graph
                .pointer("/topology/initialToTerminal")
                .and_then(Value::as_str)
                == Some("reachable_in_declared_graph")
        })
        .count();
    Some(json!({
        "admissionReceiptSha256": receipt,
        "certificateReplayed": features.get("certificateReplayed")?,
        "proofPolicy": features.get("proofPolicy")?,
        "actionCount": actions.len(),
        "lifecycleCount": graphs.len(),
        "declaredTerminalPaths": paths,
        "status": features.get("status")?,
        "semanticCoverage": features.get("semanticCoverage")?,
        "uncoveredSurfaces": features.get("uncoveredSurfaces")?,
    }))
}

fn action_report_summary(report: &Value) -> Option<Value> {
    let action_report = report.get("actionReport")?;
    let summary = action_report.get("summary")?;
    let impossible: Vec<Value> = action_report
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry
                .pointer("/enablement/status")
                .and_then(Value::as_str)
                == Some("proved_impossible")
        })
        .map(|entry| {
            json!({
                "actionId": entry.get("actionId").cloned().unwrap_or(Value::Null),
                "reasons": entry.pointer("/enablement/reasons").cloned().unwrap_or_else(|| json!([])),
            })
        })
        .collect();
    let untied: Vec<Value> = action_report
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|entry| {
            let action_id = entry
                .get("actionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            entry
                .get("pins")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|pin| pin.get("untiedWarning").and_then(Value::as_bool) == Some(true))
                .map(move |pin| {
                    json!({
                        "actionId": action_id,
                        "pin": pin.get("name").cloned().unwrap_or(Value::Null),
                        "objectType": pin.get("objectType").cloned().unwrap_or(Value::Null),
                    })
                })
        })
        .collect();
    let top_by_size: Vec<Value> = action_report
        .get("topActionsBySize")
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |items| items.iter().take(5).cloned().collect());
    Some(json!({
        "format": action_report.get("format").cloned().unwrap_or(Value::Null),
        "summary": summary,
        "provedImpossibleActions": impossible,
        "untiedPins": untied,
        "topActionsBySize": top_by_size,
    }))
}

fn action_report_lines(report: &Value) -> Vec<String> {
    let Some(action_report) = report.get("actionReport") else {
        return Vec::new();
    };
    let Some(summary) = action_report.get("summary") else {
        return Vec::new();
    };
    let u64_field = |key: &str| summary.get(key).and_then(Value::as_u64).unwrap_or(0);
    let action_count = u64_field("actionCount");
    if action_count == 0 {
        return Vec::new();
    }
    let total_bytes = u64_field("totalBytes");
    let max_bytes = u64_field("maxRequestBytes");
    let headroom = summary
        .get("headroomBytes")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let caller_pins = u64_field("callerPins");
    let link_pins = u64_field("linkPins");
    let type_only = u64_field("typeOnlyLinkPins");
    let auto_links = u64_field("autoMadeLinks");
    let written_fields = u64_field("writtenFields");
    let impossible = u64_field("provedImpossibleActions");
    let unknown_enable = u64_field("unknownEnablementActions");
    let mut lines = vec![format!(
        "actions: {action_count} analyzed ({total_bytes}/{max_bytes} B, headroom {headroom} B; {written_fields} written fields; pins: {caller_pins} caller, {link_pins} link, {type_only} type-only link, {auto_links} auto-links; enablement: {impossible} proved impossible, {unknown_enable} unknown)"
    )];
    append_action_detail_lines(action_report, &mut lines);
    lines
}

fn append_action_detail_lines(action_report: &Value, lines: &mut Vec<String>) {
    for entry in action_report
        .get("actions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let action_id = entry
            .get("actionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if entry.pointer("/enablement/status").and_then(Value::as_str) == Some("proved_impossible")
        {
            let reasons: Vec<&str> = entry
                .pointer("/enablement/reasons")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            lines.push(format!(
                "action {action_id} cannot run (proved_impossible: {})",
                reasons.join(", ")
            ));
        }
        for pin in entry
            .get("pins")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if pin.get("untiedWarning").and_then(Value::as_bool) == Some(true)
                && let Some(name) = pin.get("name").and_then(Value::as_str)
            {
                let ty = pin
                    .get("objectType")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                lines.push(format!(
                    "warning: action {action_id} has untied caller pin {name}: {ty} used in writes"
                ));
            }
        }
    }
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
                ("fix", &item.advice.fix),
                ("noFix", &item.advice.no_fix),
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
        "obligationsSummary": summaries.admission.obligations,
        "redTeamSummary": summaries.review.red_team,
        "lawHonestySummary": summaries.review.law_honesty,
        "gradesSummary": summaries.review.grades,
    });
    if let (Some(map), Some(summary)) = (out.as_object_mut(), feature_summary(report)) {
        map.insert("featureReachabilitySummary".to_owned(), summary);
    }
    if let (Some(map), Some(summary)) = (out.as_object_mut(), action_report_summary(report)) {
        map.insert("actionReportSummary".to_owned(), summary);
    }
    for key in ["bindingObligations", "ruleFuelRisks"] {
        if let (Some(map), Some(value)) = (out.as_object_mut(), report.get(key)) {
            map.insert(key.into(), value.clone());
        }
    }
    if let (Some(map), Some(anchoring)) = (out.as_object_mut(), &summaries.admission.anchoring) {
        map.insert("anchoringSummary".to_owned(), anchoring.clone());
    }
    if let (Some(map), Some(ontology_lint)) = (out.as_object_mut(), &summaries.lint.ontology_lint) {
        map.insert("ontologyLintSummary".to_owned(), ontology_lint.clone());
    }
    if let (Some(map), Some(structural)) =
        (out.as_object_mut(), &summaries.lint.structural_duplicates)
    {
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

fn count_summary_line(
    label: &str,
    summary: &Value,
    one: &str,
    many: &str,
    map_key: &str,
) -> String {
    unavailable_line(label, summary).unwrap_or_else(|| {
        let total = summary.get("total").and_then(Value::as_u64).unwrap_or(0);
        format!(
            "{label}: {}{}",
            plural(usize::try_from(total).unwrap_or(usize::MAX), one, many),
            counts_line(summary.get(map_key))
        )
    })
}

fn structural_duplicates_line(summary: &Value) -> String {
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
    })
}

fn summary_lines(summaries: &Summaries) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(summary) = &summaries.admission.obligations {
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
    if let Some(summary) = &summaries.review.red_team {
        lines.push(count_summary_line(
            "redTeam",
            summary,
            "advisory finding",
            "advisory findings",
            "byCategory",
        ));
    }
    if let Some(summary) = &summaries.admission.anchoring {
        lines.push(count_summary_line(
            "anchoring",
            summary,
            "finding",
            "findings",
            "byCode",
        ));
    }
    if let Some(summary) = &summaries.lint.ontology_lint {
        lines.push(count_summary_line(
            "ontologyLint",
            summary,
            "finding",
            "findings",
            "byCode",
        ));
    }
    if let Some(summary) = &summaries.lint.structural_duplicates {
        lines.push(structural_duplicates_line(summary));
    }
    if let Some(summary) = &summaries.review.law_honesty {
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
        let not_applied = summary.get("notApplied").and_then(Value::as_array);
        let names: Vec<&str> = not_applied
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !names.is_empty() {
            lines.push(format!("  no save applies: {}", names.join(", ")));
        }
    }
    if let Some(summary) = &summaries.review.grades {
        let mut line = crate::check_grades::summary_line(summary);
        if let Some(backend) = summary.get("smtBackend").and_then(Value::as_str) {
            line.push_str("\n  smt: ");
            line.push_str(backend);
        }
        lines.push(line);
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
        if let Some(fix) = &item.advice.fix {
            lines.push(format!("  fix: {fix}"));
        } else if let Some(no_fix) = &item.advice.no_fix {
            lines.push(format!("  no_fix: {no_fix}"));
        }
    }
    for risk in report
        .get("ruleFuelRisks")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(id), Some(rule), Some(pointer), Some(bound), Some(budget)) = (
            str_field(risk, "artifactId"),
            str_field(risk, "ruleId"),
            str_field(risk, "pointer"),
            risk.get("costBound").and_then(Value::as_u64),
            risk.get("budget").and_then(Value::as_u64),
        ) {
            lines.push(format!(
                "fuel unproved for {id} {rule} at {pointer} (upper bound {bound}, per-rule limit {budget})"
            ));
        }
    }
    lines.extend(action_report_lines(report));
    lines.extend(summary_lines(summaries));
    if let Some(summary) = feature_summary(report)
        && let (Some(actions), Some(paths), Some(graphs), Some(coverage)) = (
            summary.get("actionCount"),
            summary.get("declaredTerminalPaths"),
            summary.get("lifecycleCount"),
            summary.get("semanticCoverage").and_then(Value::as_str),
        )
    {
        lines.push(format!("Reachability includes {actions} actions and {paths}/{graphs} lifecycle graphs with a terminal path. End-to-end behavior is {coverage}. All five laws require unbounded proof across the implementation."));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::CheckFormat;
    use norn_testkit::hegel::generators as gs;
    use serde_json::{Value, json};

    #[test]
    fn compact_reuse_keeps_invalid_waivers_and_incomplete_checks_visible() {
        let mut report = json!({"status":"complete","decodeErrors":[], "nonTrivialDuplicates":[
            {"kind":"candidate_near","leftId":"a.Item","rightId":"b.Card","similarityBps":9250,"waived":true,"waiverReason":"  "}
        ]});
        let summary = super::structural_duplicates_summary(&report);
        assert_eq!(
            summary.as_ref().and_then(|v| v.get("unwaived")),
            Some(&json!(1))
        );
        report["decodeErrors"] = json!(["incomplete"]);
        assert_eq!(
            super::structural_duplicates_summary(&report)
                .as_ref()
                .and_then(|v| v.get("status"))
                .and_then(Value::as_str),
            Some("unavailable")
        );
    }

    #[test]
    fn feature_summary_omits_private_detail_and_rejects_stale_admission() {
        let detail = json!({
            "format": "norn-checker/feature-reachability@2",
            "admissionReceiptSha256": "current", "admitted": true,
            "proofPolicy": norn_checker_wasm::proof_policy(),
            "inputBinding": {"artifactSetSha256": "artifacts"}, "certificateReplayed": true,
            "features": [{"topology": {"initialToTerminal": "reachable_in_declared_graph"}}],
            "actions": [{"featureId": "sensitive"}], "uncoveredSurfaces": ["ifc_end_to_end"],
            "status": "structural_with_unknown_semantics", "semanticCoverage": "unknown"
        });
        let bound = json!({"receiptSha256": "current", "admitted": true,
            "receipt": {"artifactSet":{"sha256":"artifacts"}}, "featureReachability": detail});
        let mut stale = bound.clone();
        stale["receiptSha256"] = json!("older");
        let summary = super::feature_summary(&bound).unwrap_or_default();
        assert_eq!(summary.get("declaredTerminalPaths"), Some(&json!(1)));
        assert_eq!(summary.get("semanticCoverage"), Some(&json!("unknown")));
        assert!(!summary.to_string().contains("sensitive"));
        assert!(super::feature_summary(&stale).is_none());
    }

    #[test]
    fn rule_budget_warnings_include_actions_and_invariants_without_refusing_possible_inputs() {
        crate::test_support::assert_hegel(1, |_tc| {
            let ws = crate::test_support::TempWorkspace::new("rule-budget")?;
            ws.write(
                "norn.json",
                &json!({
                    "format": "norn-project/1", "name": "meter", "sources": ["src"],
                    "scope": {"orgId": "local", "environmentId": "dev"},
                    "foundation": true, "strictAnchoring": true,
                })
                .to_string(),
            )?;
            let source = include_str!("../tests/fixtures/v2/list_fuel.ts");
            let check = |model: &str| {
                ws.write("src/meter.ts", model)?;
                let checked =
                    crate::run_check_args_confined(&crate::CheckArgs::default(), ws.path());
                assert_eq!(checked.exit_code, 0, "{checked:?}");
                Ok::<_, Box<dyn std::error::Error>>(checked.stdout)
            };
            let raw = check(source)?;
            let report: Value = serde_json::from_str(&raw)?;
            let risks = report["ruleFuelRisks"]
                .as_array()
                .ok_or("missing rule budget warnings")?;
            assert_eq!(risks.len(), 2);
            let text = super::render_with(&raw, CheckFormat::Text, None, None);
            let compact: Value =
                serde_json::from_str(&super::render_with(&raw, CheckFormat::Compact, None, None))?;
            assert_eq!(compact["ruleFuelRisks"], report["ruleFuelRisks"]);
            assert_eq!(compact["receiptSha256"], report["receiptSha256"]);
            for (artifact, action, id, pointer) in [
                (
                    "meter.Series.entity",
                    None,
                    "meter.series.distinct",
                    "/payload/objectType/invariants/0/rule",
                ),
                (
                    "meter.record.action",
                    Some("meter.record"),
                    "meter.record.refuse.duplicate",
                    "/payload/extensions/norn.v2~11.0.0/action/preconditions/0/rule",
                ),
            ] {
                let risk = risks
                    .iter()
                    .find(|r| r["artifactId"] == artifact)
                    .ok_or("missing artifact")?;
                assert_eq!(risk["actionId"], json!(action));
                assert_eq!(risk["ruleId"], id);
                assert_eq!(risk["pointer"], pointer);
                assert_eq!(risk["budget"], 10_000);
                assert_eq!(risk["status"], "unproved");
                assert!(risk["traps"].is_array());
                assert!(risk["escapesOutput"].is_boolean());
                assert!(
                    risk["costBound"]
                        .as_u64()
                        .is_some_and(|n| (10_001..=1_000_000).contains(&n))
                );
                assert!(text.contains(&format!("fuel unproved for {artifact} {id} at {pointer}")));
            }
            let small: Value =
                serde_json::from_str(&check(&source.replace("maxLen: 100", "maxLen: 3"))?)?;
            assert!(small.get("ruleFuelRisks").is_none());
            Ok(())
        });
    }

    #[test]
    fn grades_sidecar_rendering_reflects_refusal_counts_and_receipt() {
        crate::test_support::assert_hegel(16, |tc| {
            let artifacts = tc.draw(gs::integers::<usize>().min_value(1).max_value(5));
            let warnings = tc.draw(gs::integers::<usize>().max_value(3));
            let refused = tc.draw(gs::booleans());
            let digest = tc.draw(gs::from_regex("[0-9a-f]{64}").fullmatch(true));
            let grade = tc.draw(gs::from_regex("unknown|checked|proved").fullmatch(true));
            let arts: Vec<Value> = (0..artifacts)
                .map(|i| json!({"artifactId": format!("a{i}"), "sha256": digest}))
                .collect();
            let lint: Vec<Value> = (0..warnings)
                .map(|i| json!({"code": format!("ontology.lint.w{i}"), "severity": "warning", "artifactId": "acme.r.law", "span": {"pointer": "/p"}, "message": "m"}))
                .collect();
            let report = json!({"format":"norn-checker-abi/check@1","admitted":true,"diagnostics":{"format":"norn-checker/diagnostics@1","diagnostics":[]},"receipt":{"artifactSet":{"artifacts":arts}},"receiptSha256":digest,"bindingObligations":[{"reason":"review_required"}],"ontologyLint":{"format":"norn-checker/ontology-lint@1","count":warnings,"findings":lint}});
            let findings = if refused {
                json!([{"code":"core.laws.model_disagreement","severity":"error","artifactId":"core.A.law","member":"core.a","message":"refused"}])
            } else {
                json!([])
            };
            let sidecar = json!({"grades":[{"grade":grade,"artifactId":"core.A.law","member":"core.a"}],"findings":findings,"refused":refused,"sha256":digest,"smtBackend":"ring0-linear"});
            let raw = report.to_string();
            let text = super::render_with(&raw, CheckFormat::Text, None, Some(&sidecar));
            let head = text.lines().next().unwrap_or_default();
            let prefix = if refused { "REFUSED:" } else { "ADMITTED:" };
            assert!(
                head.starts_with(prefix) && head.contains(&format!("{artifacts} artifact")),
                "{head}"
            );
            assert!(
                head.contains(digest.get(..12).unwrap_or_default()),
                "{head}"
            );
            let compact = super::render_with(&raw, CheckFormat::Compact, None, Some(&sidecar));
            let parsed: Value = serde_json::from_str(&compact).unwrap_or_default();
            assert_eq!(parsed["admitted"], !refused);
            assert_eq!(parsed["gradesSummary"]["byGrade"][grade], json!(1));
            assert_eq!(parsed["bindingObligations"], report["bindingObligations"]);
            assert_eq!(
                text.contains("core.laws.model_disagreement")
                    && compact.contains("core.laws.model_disagreement"),
                refused
            );
            Ok(())
        });
    }

    #[test]
    fn action_report_renders_in_text_and_compact_formats() {
        crate::test_support::assert_hegel(8, |tc| {
            let total_bytes = tc.draw(gs::integers::<u64>().min_value(100).max_value(1_000_000));
            let impossible = tc.draw(gs::booleans());
            let untied = tc.draw(gs::booleans());
            let max_bytes: u64 = 8_388_608;
            let headroom = max_bytes.saturating_sub(total_bytes);
            let enablement = if impossible {
                json!({"status": "proved_impossible", "reasons": ["guard_always_refuses"]})
            } else {
                json!({"status": "unknown", "reasons": []})
            };
            let report = json!({
                "admitted": true,
                "receiptSha256": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                "diagnostics": {"diagnostics": []},
                "actionReport": {
                    "format": "norn-checker/action-report@1",
                    "summary": {
                        "actionCount": 1,
                        "totalBytes": total_bytes,
                        "maxRequestBytes": max_bytes,
                        "headroomBytes": headroom,
                        "writtenFields": 2,
                        "callerPins": 1,
                        "linkPins": 1,
                        "typeOnlyLinkPins": 0,
                        "autoMadeLinks": 0,
                        "untiedPinWarnings": usize::from(untied),
                        "provedImpossibleActions": usize::from(impossible),
                        "unknownEnablementActions": usize::from(!impossible)
                    },
                    "actions": [{
                        "actionId": "acme.dead",
                        "enablement": enablement,
                        "pins": [{"name": "extra", "objectType": "Warehouse", "untiedWarning": untied}]
                    }],
                    "topActionsBySize": [{"actionId": "acme.dead", "artifactId": "acme.dead.action", "bytes": total_bytes}]
                }
            });
            let raw = report.to_string();
            let text = super::render_with(&raw, CheckFormat::Text, None, None);
            assert!(text.contains(&format!("actions: 1 analyzed ({total_bytes}/{max_bytes} B")));
            assert_eq!(
                text.contains(
                    "action acme.dead cannot run (proved_impossible: guard_always_refuses)"
                ),
                impossible
            );
            assert_eq!(
                text.contains(
                    "warning: action acme.dead has untied caller pin extra: Warehouse used in writes"
                ),
                untied
            );
            let compact: Value =
                serde_json::from_str(&super::render_with(&raw, CheckFormat::Compact, None, None))
                    .unwrap_or_default();
            assert_eq!(compact["actionReportSummary"]["summary"]["actionCount"], 1);
            assert_eq!(
                compact["actionReportSummary"]["provedImpossibleActions"]
                    .as_array()
                    .map_or(0, Vec::len),
                usize::from(impossible)
            );
            assert_eq!(
                compact["actionReportSummary"]["untiedPins"]
                    .as_array()
                    .map_or(0, Vec::len),
                usize::from(untied)
            );
            Ok(())
        });
    }

    #[test]
    fn law_gaps_sidecar_rendering_and_default_invariance() {
        crate::test_support::assert_hegel(16, |tc| {
            let survived_count = tc.draw(gs::integers::<u64>().max_value(3));
            let caught_count = tc.draw(gs::integers::<u64>().max_value(4));
            let total = survived_count.saturating_add(caught_count);
            let digest = tc.draw(gs::from_regex("[0-9a-f]{64}").fullmatch(true));
            let report = json!({
                "format": "norn-checker-abi/check@1",
                "admitted": true,
                "diagnostics": {"format": "norn-checker/diagnostics@1", "diagnostics": []},
                "receipt": {"artifactSet": {"artifacts": []}},
                "receiptSha256": digest,
            });
            let mut mutants = Vec::new();
            for i in 0..survived_count {
                mutants.push(json!({
                    "actionId": format!("acme.act_{i}"),
                    "kind": "drop_precondition",
                    "target": format!("preconditions[{i}]:guard"),
                    "outcome": "survived",
                    "reason": "no_law_reads_written_field",
                }));
            }
            let sidecar = json!({
                "format": norn_checker_wasm::LAW_GAPS_FORMAT,
                "status": "complete",
                "summary": {
                    "totalMutants": total,
                    "evaluatedMutants": total,
                    "truncated": false,
                    "skippedActions": 0,
                    "unmutatedWrites": 0,
                    "caughtByLaw": caught_count,
                    "rejectedElsewhere": 0,
                    "survived": survived_count,
                    "invalidMutant": 0,
                    "unknown": 0,
                },
                "mutants": mutants,
            });
            let raw = report.to_string();
            assert_eq!(
                super::render_with(&raw, CheckFormat::Text, None, None),
                super::render_with_law_gaps(&raw, CheckFormat::Text, None, None, None)
            );
            assert_eq!(
                super::render_with(&raw, CheckFormat::Compact, None, None),
                super::render_with_law_gaps(&raw, CheckFormat::Compact, None, None, None)
            );
            let text_out =
                super::render_with_law_gaps(&raw, CheckFormat::Text, None, None, Some(&sidecar));
            assert!(text_out.contains("lawGaps: complete"), "{text_out}");
            assert_eq!(
                text_out.contains("  survived: acme.act_0"),
                survived_count > 0
            );
            let compact_out =
                super::render_with_law_gaps(&raw, CheckFormat::Compact, None, None, Some(&sidecar));
            let compact_val: Value = serde_json::from_str(&compact_out)?;
            assert_eq!(
                compact_val["lawGapsSummary"]["format"],
                json!(norn_checker_wasm::LAW_GAPS_FORMAT)
            );
            assert_eq!(
                compact_val["lawGapsSummary"]["survivedMutants"]
                    .as_array()
                    .map(Vec::len),
                Some(usize::try_from(survived_count).unwrap_or(usize::MAX))
            );
            let json_out = crate::check_law_gaps::with_member(&raw, &sidecar);
            let json_val: Value = serde_json::from_str(&json_out)?;
            assert_eq!(json_val["lawGaps"], sidecar);
            assert_eq!(json_val["receiptSha256"], report["receiptSha256"]);
            Ok(())
        });
    }
}
