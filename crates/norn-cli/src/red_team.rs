use std::collections::BTreeSet;

use serde_json::Value;

use crate::authoring::{CommandOutput, ExplicitScope};
use crate::cache;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
enum CheckRule {
    StrictAnchoring,
    StructuralDuplicates,
}

#[derive(Default, serde::Serialize)]
pub(crate) struct CheckPolicy(BTreeSet<CheckRule>);

impl From<&crate::CheckArgs> for CheckPolicy {
    fn from(args: &crate::CheckArgs) -> Self {
        let _ = args.scope.forbid_unscoped_reads;
        let rules = [
            (CheckRule::StrictAnchoring, args.strict_anchoring),
            (
                CheckRule::StructuralDuplicates,
                args.artifact_input.forbid_structural_duplicates || args.strict_anchoring,
            ),
        ];
        Self(
            rules
                .into_iter()
                .filter_map(|(rule, enabled)| enabled.then_some(rule))
                .collect(),
        )
    }
}

impl CheckPolicy {
    #[allow(
        clippy::unused_self,
        reason = "CheckPolicy compatibility shim for authoring"
    )]
    pub(crate) const fn prove(&self) -> bool {
        false
    }

    #[allow(
        clippy::unused_self,
        reason = "CheckPolicy compatibility shim for authoring"
    )]
    pub(crate) const fn gates_data_paths(&self) -> bool {
        false
    }

    pub(crate) fn with_manifest(mut self, strict_anchoring: bool) -> Self {
        if strict_anchoring {
            self.0.insert(CheckRule::StrictAnchoring);
        }
        if self.0.contains(&CheckRule::StrictAnchoring) {
            self.0.insert(CheckRule::StructuralDuplicates);
        }
        self
    }

    pub(crate) fn check(
        &self,
        artifacts: &str,
        context: &str,
        scope: &ExplicitScope<'_>,
    ) -> Result<CommandOutput, String> {
        let (report, admitted) = cache::report(
            "checker_admission",
            || {
                Some((
                    self,
                    scope.org,
                    scope.env,
                    cache::json_key(artifacts)?,
                    cache::json_key(context)?,
                ))
            },
            || {
                let (report, admitted) = check_with_red_team(artifacts, context)?;
                let mut output = if admitted {
                    CommandOutput::ok(report)
                } else {
                    CommandOutput::refused(report)
                };
                for rule in &self.0 {
                    output = match rule {
                        CheckRule::StrictAnchoring => enforce_strict_anchoring(output),
                        CheckRule::StructuralDuplicates => enforce_structural_duplicates(output),
                    };
                }
                Ok::<_, String>((output.stdout, output.exit_code == 0))
            },
        )?;
        Ok(if admitted {
            CommandOutput::ok(report)
        } else {
            CommandOutput::refused(report)
        })
    }
}

#[derive(Default, serde::Deserialize)]
struct AdvisoryContext {
    #[serde(default)]
    base: Vec<norn_ir::ArtifactEnvelope>,
    #[serde(default)]
    registry: BTreeSet<norn_ir::PropertyTypeName>,
}

fn check_with_red_team(artifacts_json: &str, context_json: &str) -> Result<(String, bool), String> {
    let report = {
        let _stage = crate::cache::stage("checker_admit");
        norn_checker_wasm::check_artifact_set_json(artifacts_json, context_json)
            .map_err(|error| error.to_string())?
    };
    let mut value: Value = serde_json::from_str(&report).map_err(|error| error.to_string())?;
    let admitted = value.get("admitted").and_then(Value::as_bool) == Some(true);
    if !admitted {
        return Ok((report, false));
    }
    let _advisory = crate::cache::stage("checker_advisory");
    let (verification, obligations, red_team, cardinality) =
        run_advisory_analyses(artifacts_json, context_json)?;
    if let Some(object) = value.as_object_mut() {
        attach_scope_checks(object, &verification, cardinality)?;
        object.insert("redTeam".into(), red_team);
        object.insert("obligations".into(), obligations);
        object.insert("verification".into(), Value::Array(verification));
    }
    let enriched = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    Ok((enriched, true))
}

fn run_advisory_analyses(
    artifacts_json: &str,
    context_json: &str,
) -> Result<(Vec<Value>, Value, Value, Value), String> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(artifacts_json).map_err(|e| e.to_string())?;
    let context: AdvisoryContext = serde_json::from_str(context_json).map_err(|e| e.to_string())?;
    let (verification, obligations, cardinality_res) = std::thread::scope(|scope| {
        let obligations_task = scope.spawn(|| {
            match norn_checker_wasm::analyze_obligations_json(artifacts_json, context_json)
                .and_then(|json| {
                    serde_json::from_str::<Value>(&json).map_err(|error| error.to_string())
                }) {
                Ok(summary) => summary,
                Err(error) => serde_json::json!({
                    "format": norn_checker_wasm::OBLIGATIONS_SUMMARY_FORMAT,
                    "status": "unavailable",
                    "reason": error,
                    "totalGoals": 0,
                    "byKind": {},
                    "goals": [],
                    "truncated": false,
                }),
            }
        });
        let cardinality_task = scope.spawn(|| {
            norn_checker_wasm::analyze_cardinality_json(artifacts_json, context_json)
                .map_err(|e| e.to_string())
                .and_then(|json| serde_json::from_str::<Value>(&json).map_err(|e| e.to_string()))
        });
        let verification =
            norn_api::kernel_set::scope_reports(&artifacts, &context.base, &context.registry);
        let obligations = obligations_task.join().unwrap_or(Value::Null);
        let cardinality = cardinality_task
            .join()
            .unwrap_or_else(|_| Err("cardinality worker panicked".to_owned()));
        (verification, obligations, cardinality)
    });
    let cardinality = cardinality_res?;
    let red_team = match verification.as_slice() {
        [only] => only.pointer("/checks/redTeam").cloned(),
        _ => None,
    };
    let red_team = if let Some(report) = red_team {
        report
    } else {
        norn_checker_wasm::analyze_red_team_with_context_json(artifacts_json, context_json)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                serde_json::from_str::<Value>(&json).map_err(|error| error.to_string())
            })?
    };
    Ok((verification, obligations, red_team, cardinality))
}

fn attach_scope_checks(
    object: &mut serde_json::Map<String, Value>,
    verification: &[Value],
    cardinality: Value,
) -> Result<(), String> {
    if let Value::Object(mut map) = cardinality
        && let Some(report) = map.remove("cardinality")
    {
        object.insert("cardinality".into(), report);
    }
    for scope in verification {
        for name in ["anchoring", "ontologyLint"] {
            if let Some(report) = scope.get("checks").and_then(|checks| checks.get(name)) {
                let total = object.entry(name).or_insert(Value::Null);
                if name == "anchoring"
                    && report.get("status").and_then(Value::as_str) == Some("unavailable")
                {
                    total.clone_from(report);
                } else if name != "anchoring"
                    || total.get("status").and_then(Value::as_str) != Some("unavailable")
                {
                    merge_scope_report(total, report)?;
                }
            }
        }
    }
    if let Some(structural) = merge_structural_scope_reports(verification) {
        object.insert("structural".into(), structural);
    }
    Ok(())
}

enum ScopeStructural<'a> {
    Complete(&'a Value),
    Unavailable(String),
}

fn push_unique_reason(reasons: &mut Vec<String>, reason: String) {
    if !reasons.contains(&reason) {
        reasons.push(reason);
    }
}

fn classify_scope_structural(report: &Value) -> ScopeStructural<'_> {
    let Some(object) = report.as_object() else {
        return ScopeStructural::Unavailable(
            "structural analysis report must be a JSON object".to_owned(),
        );
    };
    let Some(status) = object.get("status").and_then(Value::as_str) else {
        return ScopeStructural::Unavailable(
            "structural analysis report is missing status".to_owned(),
        );
    };
    match status {
        "unavailable" => {
            let reason = object
                .get("error")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or("structural analysis unavailable");
            ScopeStructural::Unavailable(reason.to_owned())
        }
        "complete" => {
            if !object
                .get("nonTrivialDuplicates")
                .is_some_and(Value::is_array)
            {
                return ScopeStructural::Unavailable(
                    "structural analysis report is missing nonTrivialDuplicates array".to_owned(),
                );
            }
            if !object.get("decodeErrors").is_some_and(Value::is_array) {
                return ScopeStructural::Unavailable(
                    "structural analysis report is missing decodeErrors array".to_owned(),
                );
            }
            ScopeStructural::Complete(report)
        }
        other => ScopeStructural::Unavailable(format!(
            "structural analysis report has unsupported status `{other}`"
        )),
    }
}

fn merge_structural_scope_reports(verification: &[Value]) -> Option<Value> {
    let mut any_present = false;
    let mut missing_scope = false;
    let mut unavailable_reasons = Vec::new();
    let mut merged = Value::Null;

    for scope in verification {
        let Some(report) = scope
            .get("checks")
            .and_then(|checks| checks.get("structural"))
        else {
            missing_scope = true;
            continue;
        };
        any_present = true;
        match classify_scope_structural(report) {
            ScopeStructural::Unavailable(reason) => {
                push_unique_reason(&mut unavailable_reasons, reason);
            }
            ScopeStructural::Complete(valid) => {
                if unavailable_reasons.is_empty()
                    && let Err(error) = merge_scope_report(&mut merged, valid)
                {
                    push_unique_reason(
                        &mut unavailable_reasons,
                        format!("incompatible structural analysis reports across scopes: {error}"),
                    );
                }
            }
        }
    }

    if !any_present {
        return None;
    }
    if missing_scope {
        push_unique_reason(
            &mut unavailable_reasons,
            "structural analysis report is missing for one or more scopes".to_owned(),
        );
    }
    if !unavailable_reasons.is_empty() {
        return Some(serde_json::json!({
            "status": "unavailable",
            "error": unavailable_reasons.join("; "),
        }));
    }
    Some(merged)
}

fn merge_scope_report(total: &mut Value, next: &Value) -> Result<(), String> {
    match (total, next) {
        (slot @ Value::Null, value) => slot.clone_from(value),
        (Value::Array(all), Value::Array(rows)) => all.extend_from_slice(rows),
        (Value::Object(all), Value::Object(fields)) => {
            for (key, value) in fields {
                merge_scope_report(all.entry(key).or_insert(Value::Null), value)?;
            }
        }
        (Value::Bool(flag), Value::Bool(other)) => *flag |= other,
        (Value::Number(count), Value::Number(other)) => {
            let sum = count
                .as_u64()
                .zip(other.as_u64())
                .and_then(|(a, b)| a.checked_add(b))
                .ok_or("invalid scoped check count")?;
            *count = sum.into();
        }
        (Value::String(tag), Value::String(other)) if tag == other => {}
        _ => return Err("incompatible scoped check reports".to_owned()),
    }
    Ok(())
}

pub(crate) fn refuse_report(report: &mut Value, added: Vec<Value>) {
    if let Some(object) = report.as_object_mut() {
        object.insert("admitted".to_owned(), Value::Bool(false));
        object.insert("receipt".to_owned(), Value::Null);
        object.insert("receiptSha256".to_owned(), Value::Null);
        let diagnostics = object
            .entry("diagnostics".to_owned())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(list) = diagnostics.as_array_mut() {
            list.extend(added);
        } else if let Some(list) = diagnostics
            .as_object_mut()
            .and_then(|map| map.get_mut("diagnostics"))
            .and_then(Value::as_array_mut)
        {
            list.extend(added);
        } else if diagnostics.is_null() {
            *diagnostics = Value::Array(added);
        }
    }
}

fn enforce_strict_anchoring(mut output: CommandOutput) -> CommandOutput {
    if output.stdout.is_empty() {
        if output.exit_code == 0 {
            output.exit_code = 1;
            "strict anchoring analysis failed closed: command output is empty"
                .clone_into(&mut output.stderr);
        }
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        if output.exit_code == 0 {
            output.exit_code = 1;
            "strict anchoring analysis failed closed: command report is invalid JSON"
                .clone_into(&mut output.stderr);
        }
        return output;
    };
    let anchoring = report.get("anchoring");
    let complete =
        anchoring.filter(|a| a.get("status").and_then(Value::as_str) == Some("complete"));
    let items = complete
        .and_then(|a| a.get("findings"))
        .and_then(Value::as_array);
    let added: Vec<Value> = match (anchoring, items) {
        (None, _) => {
            let reason = if report.get("admitted").and_then(Value::as_bool) == Some(false) {
                "the checker refused the artifact set before anchoring ran. Resolve the admission diagnostics and recheck the complete project"
            } else {
                "anchoring analysis report is missing"
            };
            vec![anchoring_unavailable(reason)]
        }
        (Some(anchoring), _)
            if anchoring.get("status").and_then(Value::as_str) == Some("unavailable") =>
        {
            let reason = anchoring
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("anchoring analysis unavailable");
            vec![anchoring_unavailable(reason)]
        }
        (_, Some(items)) => items
            .iter()
            .map(|item| {
                let code = item
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("anchoring.domain.unanchored_object");
                let message = item
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("capability or domain anchoring violation");
                let pointer = item
                    .get("pointer")
                    .and_then(Value::as_str)
                    .unwrap_or("/payload");
                serde_json::json!({
                    "severity": "error",
                    "code": code,
                    "artifactId": item.get("artifactId").cloned().unwrap_or(Value::Null),
                    "span": { "pointer": pointer, "source": Value::Null },
                    "message": message,
                    "fix": item.get("remediation").cloned().unwrap_or(Value::Null),
                })
            })
            .collect(),
        (Some(_), None) => vec![anchoring_unavailable(
            "anchoring analysis report is incomplete",
        )],
    };
    if !added.is_empty() {
        refuse_report(&mut report, added);
        if let Ok(encoded) = serde_json::to_string(&report) {
            output.stdout = encoded;
        }
        output.exit_code = 1;
    }
    output
}

fn anchoring_unavailable(reason: &str) -> Value {
    serde_json::json!({
        "severity": "error",
        "code": "anchoring.analysis.unavailable",
        "artifactId": Value::Null,
        "message": format!("strict anchoring analysis failed closed: {reason}"),
    })
}

const MAX_SIMILARITY_BPS: u64 = 10_000;

enum WaiverState {
    Unwaived,
    Valid,
    InvalidReason(&'static str),
}

struct StructuralDuplicate<'a> {
    kind: &'a str,
    left_id: &'a str,
    right_id: &'a str,
    similarity_bps: u64,
    waiver: WaiverState,
}

fn structural_unavailable(reason: &str) -> Value {
    serde_json::json!({
        "severity": "error",
        "code": "structural.analysis.unavailable",
        "artifactId": Value::Null,
        "message": format!("strict structural duplicate analysis failed closed: {reason}"),
    })
}

fn summarize_decode_error(value: &Value) -> String {
    if let Some(text) = value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return text.to_owned();
    }
    if let Some(text) = value
        .get("message")
        .or_else(|| value.get("error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        return text.to_owned();
    }
    value.to_string()
}

fn parse_non_empty_str<'a>(
    object: &'a serde_json::Map<String, Value>,
    field: &str,
    index: usize,
) -> Result<&'a str, String> {
    object
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| {
            format!(
                "structural analysis entry nonTrivialDuplicates[{index}] has missing or invalid `{field}`"
            )
        })
}

fn parse_structural_duplicate(
    item: &Value,
    index: usize,
) -> Result<StructuralDuplicate<'_>, String> {
    let Some(object) = item.as_object() else {
        return Err(format!(
            "structural analysis entry nonTrivialDuplicates[{index}] must be a JSON object"
        ));
    };
    let kind = parse_non_empty_str(object, "kind", index)?;
    if !matches!(
        kind,
        "candidate_exact" | "base_duplicate" | "candidate_near"
    ) {
        return Err(format!(
            "structural analysis entry nonTrivialDuplicates[{index}] has unsupported kind `{kind}`"
        ));
    }
    let left_id = parse_non_empty_str(object, "leftId", index)?;
    let right_id = parse_non_empty_str(object, "rightId", index)?;
    let Some(similarity_bps) = object
        .get("similarityBps")
        .and_then(Value::as_u64)
        .filter(|bps| *bps <= MAX_SIMILARITY_BPS)
    else {
        return Err(format!(
            "structural analysis entry nonTrivialDuplicates[{index}] has missing or invalid `similarityBps`"
        ));
    };
    let Some(waived) = object.get("waived").and_then(Value::as_bool) else {
        return Err(format!(
            "structural analysis entry nonTrivialDuplicates[{index}] has missing or non-boolean `waived`"
        ));
    };
    let waiver_reason = match object.get("waiverReason") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.trim()),
        Some(_) => {
            return Err(format!(
                "structural analysis entry nonTrivialDuplicates[{index}] has non-string `waiverReason`"
            ));
        }
    };
    let waiver = match (waived, waiver_reason) {
        (false, _) => WaiverState::Unwaived,
        (true, Some(reason)) if !reason.is_empty() => WaiverState::Valid,
        (true, Some(_)) => WaiverState::InvalidReason("blank waiverReason"),
        (true, None) => WaiverState::InvalidReason("missing waiverReason"),
    };
    Ok(StructuralDuplicate {
        kind,
        left_id,
        right_id,
        similarity_bps,
        waiver,
    })
}

fn structural_duplicate_diagnostic(duplicate: &StructuralDuplicate<'_>) -> Value {
    let kind = duplicate.kind;
    let left_id = duplicate.left_id;
    let right_id = duplicate.right_id;
    let similarity_bps = duplicate.similarity_bps;
    let base_message = if kind == "base_duplicate" {
        format!(
            "non-trivial structural duplicate ({kind}, {similarity_bps} bps): `{left_id}` duplicates --base Object `{right_id}`"
        )
    } else {
        format!(
            "non-trivial structural duplicate ({kind}, {similarity_bps} bps): `{left_id}` duplicates `{right_id}`"
        )
    };
    let message = match duplicate.waiver {
        WaiverState::InvalidReason(detail) => format!("{base_message} (invalid waiver: {detail})"),
        WaiverState::Unwaived | WaiverState::Valid => base_message,
    };
    let remediation = format!(
        "Consolidate `{left_id}` and `{right_id}` (or reuse/extend `{right_id}`), or add an auditable waiver `distinctFrom: [{{ target: \"{right_id}\", reason: \"<why intentionally separate>\" }}]` on `{left_id}`"
    );
    serde_json::json!({
        "severity": "error",
        "code": "NORN-STRUCTURAL-DUPLICATE",
        "artifactId": left_id,
        "message": message,
        "fix": remediation,
        "remediation": remediation,
    })
}

fn evaluate_structural_report(structural: &Value) -> Vec<Value> {
    let valid = match classify_scope_structural(structural) {
        ScopeStructural::Unavailable(reason) => return vec![structural_unavailable(&reason)],
        ScopeStructural::Complete(valid) => valid,
    };
    let Some(decode_errors) = valid.get("decodeErrors").and_then(Value::as_array) else {
        return vec![structural_unavailable(
            "structural analysis report is missing decodeErrors array",
        )];
    };
    if !decode_errors.is_empty() {
        let first = decode_errors
            .first()
            .map_or_else(String::new, summarize_decode_error);
        let reason = if first.is_empty() {
            format!(
                "structural analysis reported {} decode error(s)",
                decode_errors.len()
            )
        } else {
            format!(
                "structural analysis reported {} decode error(s): {first}",
                decode_errors.len()
            )
        };
        return vec![structural_unavailable(&reason)];
    }
    let Some(duplicates) = valid.get("nonTrivialDuplicates").and_then(Value::as_array) else {
        return vec![structural_unavailable(
            "structural analysis report is missing nonTrivialDuplicates array",
        )];
    };
    let mut added = Vec::new();
    for (index, item) in duplicates.iter().enumerate() {
        match parse_structural_duplicate(item, index) {
            Ok(duplicate) => {
                if !matches!(duplicate.waiver, WaiverState::Valid) {
                    added.push(structural_duplicate_diagnostic(&duplicate));
                }
            }
            Err(reason) => added.push(structural_unavailable(&reason)),
        }
    }
    added
}

fn enforce_structural_duplicates(mut output: CommandOutput) -> CommandOutput {
    if output.exit_code == 2 {
        return output;
    }
    if output.stdout.is_empty() {
        if output.exit_code == 0 {
            output.exit_code = 1;
            "strict structural duplicate analysis failed closed: command output is empty"
                .clone_into(&mut output.stderr);
        }
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        if output.exit_code == 0 {
            output.exit_code = 1;
            "strict structural duplicate analysis failed closed: command report is invalid JSON"
                .clone_into(&mut output.stderr);
        }
        return output;
    };
    if !report.is_object() {
        if output.exit_code == 0 {
            output.exit_code = 1;
            "strict structural duplicate analysis failed closed: command report is not a JSON object"
                .clone_into(&mut output.stderr);
        }
        return output;
    }
    let already_rejected =
        output.exit_code != 0 || report.get("admitted").and_then(Value::as_bool) == Some(false);
    let added = match report.get("structural") {
        Some(structural) => evaluate_structural_report(structural),
        None if already_rejected => {
            if output.exit_code == 0 {
                output.exit_code = 1;
            }
            return output;
        }
        None => vec![structural_unavailable(
            "structural analysis report is missing",
        )],
    };
    if added.is_empty() {
        if already_rejected && output.exit_code == 0 {
            output.exit_code = 1;
        }
        return output;
    }
    refuse_report(&mut report, added);
    if let Ok(encoded) = serde_json::to_string(&report) {
        output.stdout = encoded;
    }
    if output.exit_code == 0 {
        output.exit_code = 1;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{
        CheckPolicy, CheckRule, attach_scope_checks, check_with_red_team, enforce_strict_anchoring,
        enforce_structural_duplicates,
    };
    use crate::authoring::CommandOutput;
    use crate::test_support::{flag, rx};
    use norn_authoring::{EnvelopeOptions, v2};
    use serde_json::json;

    #[test]
    fn unavailable_ancestry_survives_scope_order_and_only_refuses_strict_checks()
    -> Result<(), String> {
        let complete = json!({"checks":{"anchoring":{"status":"complete","findings":[]}}});
        let missing = json!({"checks":{"anchoring":{"status":"unavailable","error":"missing sample.Entity"}}});
        for scopes in [[complete.clone(), missing.clone()], [missing, complete]] {
            let mut report = serde_json::Map::new();
            super::attach_scope_checks(&mut report, &scopes, serde_json::Value::Null)?;
            assert_eq!(report["anchoring"]["error"], "missing sample.Entity");
            let checked = enforce_strict_anchoring(CommandOutput::ok(
                json!({
                    "admitted":true, "anchoring":report["anchoring"]
                })
                .to_string(),
            ));
            assert_eq!(checked.exit_code, 1);
            assert!(checked.stdout.contains("missing sample.Entity"));
        }
        Ok(())
    }

    fn fixture_envelopes(path: &str, src: &str) -> Result<String, Box<dyn std::error::Error>> {
        let v2::Outcome::Ok(out) = v2::compile_source(path, src, &v2::Options::default())? else {
            return Err(format!("{path} failed to compile").into());
        };
        let opts = EnvelopeOptions {
            scope: [
                ("orgId".into(), "org_demo".into()),
                ("environmentId".into(), "dev".into()),
            ]
            .into(),
            source_path: path.into(),
            ..EnvelopeOptions::default()
        };
        Ok(serde_json::to_string(&v2::envelopes(&out, &opts)?)?)
    }

    #[test]
    fn decision_basis_requires_pins_and_limits_recording_effects()
    -> Result<(), Box<dyn std::error::Error>> {
        let direct = include_str!("../tests/fixtures/decision_basis.ts.txt");
        let routine = direct
            .replace("branchMandate", "recordObservation")
            .replace(", mandate: Mandate", "");
        let company = direct
            .lines()
            .find(|line| line.starts_with("export const finish ="))
            .ok_or("missing decision action")?
            .replace("finish", "finish_company")
            .replace("branchMandate", "companyMandate");
        let shared = direct.replace(
            "branch_id: T.text({ maxBytes: 64 }), principal_id:",
            "branch_id: T.option(T.text({ maxBytes: 48 })), principal_id:",
        );
        assert_ne!(shared, direct);
        for (src, want) in [
            (direct.to_owned(), true),
            (format!("{shared}\n{company}"), true),
            (
                shared.replace(
                    "T.option(T.text({ maxBytes: 48 }))",
                    "T.option(T.int({ lo: 0, hi: 100 }))",
                ),
                false,
            ),
            (
                shared.replace(
                    "properties: { company_id: T.text({ maxBytes: 64 })",
                    "properties: { company_id: T.option(T.text({ maxBytes: 64 }))",
                ),
                false,
            ),
            (routine.clone(), true),
            (direct.replace(", mandate: Mandate", ""), false),
            (
                direct.replace(r#"decisionBasis: "branchMandate", "#, ""),
                false,
            ),
            (routine.replace("recorded", "approved"), false),
            (
                routine
                    .replace(
                        r#"id: "finish","#,
                        r#"id: "finish", input: { code: Entry.properties.company_id },"#,
                    )
                    .replace(
                        r#"ctx.entry.status !== "pending""#,
                        r#"ctx.entry.status !== "pending" || ctx.input.code === "yes""#,
                    ),
                false,
            ),
            (
                routine.replace(
                    r#"status: "recorded""#,
                    r#"status: "recorded", company_id: "other""#,
                ),
                false,
            ),
        ] {
            let envs = fixture_envelopes("basis.ts", &src)?;
            let (report, ok) = check_with_red_team(&envs, "{}")?;
            assert_eq!(ok, want, "{report}");
            if want {
                let stripped =
                    envs.replace(norn_ir::v2::decision::DECISION_CAPABILITY, "__norn_unused");
                assert_ne!(envs, stripped);
                let (report, admitted) = check_with_red_team(&stripped, "{}")?;
                assert!(!admitted && report.contains("decisionBasis"), "{report}");
            }
            if !ok {
                assert!(
                    report.contains("decisionBasis")
                        || report.contains("self_ratifiable_transition"),
                    "{report}"
                );
            }
        }
        Ok(())
    }

    fn count_fixture_admission(src: &str) -> Result<(String, bool), String> {
        let artifacts = match fixture_envelopes("count_recording.ts", src) {
            Ok(artifacts) => artifacts,
            Err(error) => return Ok((error.to_string(), false)),
        };
        let base: Vec<norn_ir::ArtifactEnvelope> =
            serde_json::from_str(crate::authoring::base_packs::foundation_artifacts_json())
                .map_err(|error| error.to_string())?;
        let context = serde_json::json!({"base": base}).to_string();
        let artifacts =
            crate::authoring::base_packs::strip_shadowed_v2_interface_stubs(&artifacts, &context)?;
        let (report, admitted) = check_with_red_team(&artifacts, &context)?;
        if !admitted {
            let details: serde_json::Value =
                serde_json::from_str(&report).map_err(|e| e.to_string())?;
            return Ok((details["diagnostics"].to_string(), false));
        }
        let output = enforce_strict_anchoring(CommandOutput::ok(report));
        Ok((output.stdout, output.exit_code == 0))
    }

    #[test]
    fn count_recording_requires_typed_authority_and_immutable_observation()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = include_str!("../tests/fixtures/v2/count_recording.ts");
        let (report, admitted) = count_fixture_admission(source)?;
        assert!(admitted, "{report}");

        let inherited_key = source
            .replace("export const Site =", "export const Location =")
            .replace("name: \"Site\",", "name: \"Location\",")
            .replace("    expected: marking(\"survey.private\", amount),",
                "  },\n})\nexport const Site = Norn.object(survey, {\n  name: \"Site\",\n  extends: Location,\n  properties: {\n    expected: marking(\"survey.private\", amount),");
        let (report, admitted) = count_fixture_admission(&inherited_key)?;
        assert!(admitted, "{report}");

        let core_observation = source
            .replace("implements: [\"data.Observation\"]", "implements: [\"core.Observation\"]")
            .replace("export const Reading =", "const when = T.record({ instant: T.instant() })\nexport const Reading =")
            .replace(
                "    occurred_at: T.named(\"core.time.instant\", T.instant()),\n    observed_at: T.named(\"core.time.instant\", T.instant()),",
                "    phenomenon_time: T.option(when),\n    result_time: T.option(T.int({ lo: 0, hi: 253402300799999 })),\n    knowledge_frontier: T.option(T.int({ lo: 0, hi: 9007199254740991 })),\n    counted_on: T.date(),",
            )
            .replace("occurred_at: ctx.now, observed_at: ctx.now,", "phenomenon_time: E.record(when, { instant: ctx.now }), counted_on: ctx.today,")
            .replace("    observable_property: text96,\n    payload_digest: T.text({ maxBytes: 64 }),\n", "")
            .replace(", payload_digest: Reading.properties.payload_digest", "")
            .replace(" || E.len(ctx.input.payload_digest) !== 64", "")
            .replace(" observable_property: \"item.count\", payload_digest: ctx.input.payload_digest,", "");
        assert!(!core_observation.contains("payload_digest"));
        let (report, admitted) = count_fixture_admission(&core_observation)?;
        assert!(admitted, "{report}");

        let mut no_basis = source.to_owned();
        for _ in 0..2 {
            let (before, tail) = no_basis
                .split_once("  decisionBasis: {")
                .ok_or("count binding")?;
            let (_, after) = tail.split_once("\n  },\n").ok_or("end of count binding")?;
            no_basis = format!("{before}{after}");
        }
        assert_ne!(no_basis, source);
        for (unsafe_source, label) in [
            (no_basis, "combined refusal guard without a count declaration"),
            (
                source.replace("issued_by: ctx.actor.id", "issued_by: ctx.input.principal"),
                "caller-provided issuer",
            ),
            (
                source.replace("issuerField: \"issued_by\"", "issuerField: \"principal\""),
                "principal serving as issuer",
            ),
            (
                source.replace("auth: { status: \"revoked\" }", "auth: { status: \"revoked\", principal: ctx.actor.id }"),
                "rebind a grant principal",
            ),
            (
                source.replace("auth: { status: \"revoked\" }", "auth: { status: \"revoked\", site: \"new-site\" }"),
                "rebind a grant scope",
            ),
            (
                source.replace("export const desk = Norn.access(survey, {", "export const renew = Norn.action(survey, { id: \"renew\", pins: { auth: Authorization }, decide: ctx => ({ write: { auth: { status: \"active\" } } }) })\nexport const desk = Norn.access(survey, {")
                    .replace("registrar: [registerSite,", "registrar: [renew, registerSite,"),
                "reactivate a revoked grant",
            ),
            (
                source.replace("export const Reading =", "export const ExtraGrant = Norn.object(survey, { name: \"ExtraGrant\", extends: Authorization, properties: { note: text96 } })\nexport const Reading ="),
                "alternate grant subtype",
            ),
            (
                source.replace("name: \"Reading\",", "name: \"Reading\", markings: [\"survey.private\"],"),
                "whole evidence row with a classified link",
            ),
            (
                source.replace("    observed: amount,", "    observed: marking(\"survey.private\", amount),"),
                "marked measurement",
            ),
            (
                source.replace("E.abs(difference) <=", "ctx.input.observed <="),
                "release based on the input instead of the recorded difference",
            ),
            (
                source.replace("export const desk = Norn.access(survey, {", "export const changeCode = Norn.action(survey, { id: \"change_code\", pins: { site: Site }, input: { code: Site.properties.code }, decide: ctx => ({ write: { site: { code: ctx.input.code } } }) })\nexport const desk = Norn.access(survey, {")
                    .replace("registrar: [registerSite,", "registrar: [changeCode, registerSite,"),
                "mutable source identity",
            ),
            (
                source.replace("observed: ctx.input.observed,", "observed: E.dec(\"100.00\"),"),
                "constant measurement",
            ),
            (
                source
                    .replace("    observed: amount,", "    observed: amount, accepted: T.bool(),")
                    .replace("observed: ctx.input.observed,", "observed: ctx.input.observed, accepted: true,"),
                "approval signal hidden in the observation",
            ),
            (
                source.replacen(
                    "scopeField: \"site\",", "scopeField: \"company\",", 1,
                ),
                "counting on a different scope",
            ),
            (
                source.replace(
                    "    write: { visit: { status: \"counting\", counted_by: ctx.actor.id } },",
                    "    write: { visit: { status: \"counting\", counted_by: ctx.input.counted_by } },",
                ).replace(
                    "  pins: { visit: Visit, auth: Authorization },\n  decisionBasis:",
                    "  pins: { visit: Visit, auth: Authorization },\n  input: { counted_by: Visit.properties.counted_by },\n  decisionBasis:",
                ),
                "caller-forged actor stamp",
            ),
            (
                source.replace(
                    "  links: { visit: T.link(Visit, \"one\") },\n",
                    "",
                ),
                "missing observation-to-subject link",
            ),
            (
                source
                    .replace(
                        "    expected: marking(\"survey.private\", amount),",
                        "    expected: marking(\"survey.private\", amount),\n    balance: T.decimal({ scale: 2, lo: \"0.00\", hi: \"10000.00\" }),",
                    )
                    .replace(
                        "      reading: { visit: ctx.visit,",
                        "      site: { balance: ctx.site.balance - ctx.input.observed },\n      reading: { visit: ctx.visit,",
                    ),
                "additional balance adjustment",
            ),
            (
                source.replace(
                    "visit: { status: \"closed\" },",
                    "visit: { status: \"closed\", counted_by: ctx.actor.id },",
                ),
                "additional subject write",
            ),
            (
                source.replace(
                    "key: { code: \"site\" }",
                    "key: { label: \"site\" }",
                ),
                "source key does not identify the catalog item",
            ),
            (
                source.replace(
                    "export const desk = Norn.access(survey, {",
                    "export const reviseReading = Norn.action(survey, { id: \"revise_reading\", pins: { reading: Reading }, input: { observed: Reading.properties.observed }, decide: ctx => ({ write: { reading: { observed: ctx.input.observed } } }) })\n\nexport const desk = Norn.access(survey, {",
                ),
                "post-create observation mutation",
            ),
        ] {
            assert_ne!(unsafe_source, source, "unchanged negative control {label}");
            let (report, admitted) = count_fixture_admission(&unsafe_source)?;
            assert!(!admitted, "{label} was admitted: {report}");
        }
        Ok(())
    }

    #[test]
    fn reopening_requires_a_fresh_revision_and_independent_approval()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut parts =
            include_str!("../tests/fixtures/sod_typed_cases.ts.txt").split("===CASE===");
        let template = parts.next().ok_or("template")?;
        let policy = parts
            .next()
            .and_then(|s| s.split_once("||"))
            .ok_or("policy")?
            .1;
        let base = template.replace("__SOD__", policy.trim())
            .replace("properties: { created_by:", "properties: { revision: T.int({ lo: 0, hi: 1000000 }), created_by:")
            .replace("created_by: ctx.actor.id", "revision: 0, created_by: ctx.actor.id")
            .replace("immutableTerms:", r#"cycleField: "revision", immutableTerms:"#)
            .replace("export const desk", r#"export const reopen = Norn.action(d, { id: "reopen", pins: { r: Req }, refusal: [badState], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.r.status !== "approved", badState)], write: { r: { status: "pending", revision: ctx.r.revision + 1 } } }) })
export const desk"#);
        let editing = base
            .replace(
                r#""pending", "approved""#,
                r#""pending", "editing", "approved""#,
            )
            .replace(
                r#"status: "pending", revision:"#,
                r#"status: "editing", revision:"#,
            )
            .replacen(
                r#"ctx.r.status !== "pending""#,
                r#"ctx.r.status !== "pending" && ctx.r.status !== "editing""#,
                1,
            );
        for (src, allowed) in [
            (base.clone(), true),
            (editing.clone(), true),
            (
                editing.replace("ctx.r.revision + 1", "ctx.r.revision"),
                false,
            ),
            (base.replace("ctx.r.revision + 1", "ctx.r.revision"), false),
            (base.replace(r#"cycleField: "revision", "#, ""), false),
            (
                base.replace(
                    r#"status: "pending", revision:"#,
                    r#"status: "pending", amount: 12, revision:"#,
                ),
                false,
            ),
        ] {
            let envs = fixture_envelopes("revision.ts", &src)?;
            let (report, admitted) = check_with_red_team(&envs, "{}")?;
            assert_eq!(admitted, allowed, "{report}");
            if !allowed {
                assert!(report.contains("self_ratifiable_transition"), "{report}");
            }
        }
        Ok(())
    }

    #[test]
    fn each_action_has_one_unambiguous_transition_per_object_type()
    -> Result<(), Box<dyn std::error::Error>> {
        let source = r#"import { Norn, T } from "@norn/authoring/v2"

export const d = Norn.domain({ namespace:"sample",version:"1.0.0",scope:["org","environment"],access:"sample.desk" })
export const Entry = Norn.object(d,{name:"Entry",implements:["core.Process"],properties:{code:T.text({maxBytes:48})},lifecycle:{states:["open","posted","reversed"],initial:"open"}})
export const post = Norn.action(d,{id:"post",pins:{first:Entry,second:Entry},decide:(ctx)=>({write:{first:{status:"posted"},second:{status:"posted"}}})})
export const desk=Norn.access(d,{id:"desk",roles:["staff"]})
"#;
        let change = |expr: &str| {
            source.replace(
                r#"second:{status:"posted"}"#,
                &format!("second:{{status:{expr}}}"),
            )
        };
        for expression in [
            r#""reversed""#,
            r#"ctx.second.code === "a" ? "posted" : "reversed""#,
            "ctx.first.status",
            r#"ctx.second.status === "open" ? "posted" : ctx.second.status"#,
        ] {
            let v2::Outcome::Err { diagnostics } =
                v2::compile_source("post.ts", &change(expression), &v2::Options::default())?
            else {
                return Err(format!("accepted unsupported status write {expression}").into());
            };
            assert!(
                diagnostics
                    .iter()
                    .any(|d| d.code == "NORN-V2-LIFECYCLE" && d.message.contains("second")),
                "{diagnostics:?}"
            );
        }
        for expression in [
            r#""posted""#,
            r#"ctx.second.code === "a" ? "posted" : "posted""#,
            r#"ctx.second.code === "a" ? "posted" : ctx.second.status"#,
        ] {
            let envs = fixture_envelopes("post.ts", &change(expression))?;
            let artifacts: serde_json::Value = serde_json::from_str(&envs)?;
            let transitions = artifacts
                .as_array()
                .ok_or("artifacts")?
                .iter()
                .find(|a| a["artifactId"] == "sample.Entry.entity")
                .and_then(|a| a.pointer("/payload/objectType/lifecycles/0/transitions"))
                .ok_or("missing entry lifecycle")?;
            assert_eq!(
                transitions,
                &json!([{"id":"post","from":["open","reversed"],"to":"posted"}])
            );
        }
        let conditional = source.replace(
            r#"first:{status:"posted"},second:{status:"posted"}"#,
            r#"first:{status:ctx.first.status === "open" ? "posted" : ctx.first.status},second:{status:ctx.second.status !== "open" ? ctx.second.status : "posted"}"#,
        );
        let artifacts: serde_json::Value =
            serde_json::from_str(&fixture_envelopes("post.ts", &conditional)?)?;
        let transitions = artifacts
            .as_array()
            .ok_or("artifacts")?
            .iter()
            .find(|a| a["artifactId"] == "sample.Entry.entity")
            .and_then(|a| a.pointer("/payload/objectType/lifecycles/0/transitions"))
            .ok_or("missing conditional lifecycle")?;
        assert_eq!(
            transitions,
            &json!([{"id":"post","from":["open"],"to":"posted"}])
        );
        Ok(())
    }

    #[test]
    fn disjunctive_refusals_preserve_the_same_lifecycle_and_duty_findings()
    -> Result<(), Box<dyn std::error::Error>> {
        let combined = r#"import { Norn, T } from "@norn/authoring/v2"
export const d = Norn.domain({ namespace:"sample",version:"1.0.0",scope:["org","environment"],access:"sample.desk" })
export const Job = Norn.object(d, {name:"Job",implements:["core.Process"],properties:{created_by:T.text({maxBytes:64}),label:T.text({maxBytes:64})},lifecycle:{states:["open","working","closed"],initial:"open"}})
export const bad = Norn.refusal(d, {code:"bad_state",status:"precondition"})
export const create=Norn.action(d,{id:"create",produces:{job:Job},decide:(ctx)=>({write:{job:{created_by:ctx.actor.id,label:"test",status:"open"}}})})
export const begin=Norn.action(d,{id:"begin",pins:{job:Job},refusal:[bad],decide:(ctx)=>({refuse:[Norn.refuseIf(ctx.job.status !== "open" || ctx.job.label === "", bad)],write:{job:{status:"working"}}})})
export const finish=Norn.action(d,{id:"finish",pins:{job:Job},refusal:[bad],decide:(ctx)=>({refuse:[Norn.refuseIf(ctx.job.label === "" || ctx.job.status !== "working", bad)],write:{job:{status:"closed"}}})})
export const desk=Norn.access(d,{id:"desk",roles:["staff"]})
"#;
        let process: serde_json::Value = serde_json::from_str(include_str!(
            "../../../registry/packs/rea/artifacts/core.Process.interface.json"
        ))?;
        let context = json!({"base":[process]}).to_string();
        for (separator, terminal) in [
            (" || ", true),
            (", bad), Norn.refuseIf(", true),
            (" && ", false),
        ] {
            let envs = fixture_envelopes("job.ts", &combined.replace(" || ", separator))?;
            let parsed: serde_json::Value = serde_json::from_str(&envs)?;
            let life = parsed
                .as_array()
                .ok_or("artifacts")?
                .iter()
                .find(|a| a["artifactId"] == "sample.Job.entity")
                .and_then(|a| a.pointer("/payload/objectType/lifecycles/0"))
                .ok_or("missing job lifecycle")?;
            if !terminal {
                assert!(life.get("terminal").is_none(), "{life}");
                continue;
            }
            assert_eq!(life["terminal"], json!(["closed"]));
            assert_eq!(life["transitions"][0]["from"], json!(["open"]));
            assert_eq!(life["transitions"][1]["from"], json!(["working"]));
            let (report, admitted) = check_with_red_team(&envs, &context)?;
            assert!(!admitted, "{report}");
            let refusal = enforce_strict_anchoring(CommandOutput::refused(report));
            assert_eq!(
                refusal
                    .stdout
                    .matches("red_team.admission.self_ratifiable_transition")
                    .count(),
                2
            );
            assert!(refusal.stdout.contains("before anchoring ran"));
        }
        Ok(())
    }

    #[test]
    fn strict_anchoring_requires_a_complete_analysis_and_accepts_empty_findings() {
        let complete = CommandOutput::ok(
            json!({"admitted":true,"anchoring":{"status":"complete","findings":[]}}).to_string(),
        );
        let checked = enforce_strict_anchoring(complete);
        let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
        assert_eq!(checked.exit_code, 0);
        assert_eq!(report["admitted"], true);

        let missing = CommandOutput::ok(json!({"admitted":true}).to_string());
        let checked = enforce_strict_anchoring(missing);
        let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
        assert_eq!(checked.exit_code, 1);
        assert_eq!(report["admitted"], false);
        assert_eq!(
            report["diagnostics"][0]["code"],
            "anchoring.analysis.unavailable"
        );
    }

    fn assert_structural_unavailable(structural: &serde_json::Value, needle: &str) {
        let checked = enforce_structural_duplicates(CommandOutput::ok(
            json!({"admitted":true,"receipt":"r1","receiptSha256":"h1","structural":structural})
                .to_string(),
        ));
        assert_eq!(checked.exit_code, 1, "{structural}");
        let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
        assert_eq!(report["admitted"], false, "{report}");
        assert_eq!(report["receipt"], serde_json::Value::Null, "{report}");
        assert_eq!(report["receiptSha256"], serde_json::Value::Null, "{report}");
        assert_eq!(
            report["diagnostics"][0]["code"], "structural.analysis.unavailable",
            "{report}"
        );
        assert!(
            report["diagnostics"][0]["message"]
                .as_str()
                .is_some_and(|message| message.contains(needle)),
            "{report}"
        );
    }

    #[test]
    fn structural_duplicates_fail_closed_on_absent_malformed_and_incomplete_reports() {
        for (raw, needle) in [
            (String::new(), "empty"),
            ("{invalid".to_owned(), "invalid JSON"),
            ("[]".to_owned(), "not a JSON object"),
        ] {
            let checked = enforce_structural_duplicates(CommandOutput::ok(raw));
            assert_eq!(checked.exit_code, 1);
            assert!(checked.stderr.contains(needle), "{}", checked.stderr);
        }

        let absent = enforce_structural_duplicates(CommandOutput::ok(
            json!({"admitted":true,"receipt":"r1","receiptSha256":"h1"}).to_string(),
        ));
        assert_eq!(absent.exit_code, 1);
        let absent_report: serde_json::Value = serde_json::from_str(&absent.stdout).unwrap();
        assert_eq!(absent_report["admitted"], false);
        assert_eq!(absent_report["receipt"], serde_json::Value::Null);
        assert_eq!(absent_report["receiptSha256"], serde_json::Value::Null);
        assert_eq!(
            absent_report["diagnostics"][0]["code"],
            "structural.analysis.unavailable"
        );

        for (structural, needle) in [
            (json!(null), "must be a JSON object"),
            (json!("complete"), "must be a JSON object"),
            (json!({}), "missing status"),
            (
                json!({"status":"skipped","nonTrivialDuplicates":[],"decodeErrors":[]}),
                "unsupported status `skipped`",
            ),
            (
                json!({"status":"unavailable","error":"missing base object"}),
                "missing base object",
            ),
            (
                json!({"status":"unavailable"}),
                "structural analysis unavailable",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":[]}),
                "missing decodeErrors array",
            ),
            (
                json!({"status":"complete","decodeErrors":[]}),
                "missing nonTrivialDuplicates array",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":"none","decodeErrors":[]}),
                "missing nonTrivialDuplicates array",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":[],"decodeErrors":"none"}),
                "missing decodeErrors array",
            ),
            (
                json!({"status":"complete","nonTrivialDuplicates":[],"decodeErrors":["entity decode failed"]}),
                "entity decode failed",
            ),
        ] {
            assert_structural_unavailable(&structural, needle);
        }
    }

    #[test]
    fn structural_duplicates_fail_closed_on_missing_or_invalid_entry_fields() {
        for (entry, needle) in [
            (json!("bad"), "must be a JSON object"),
            (
                json!({"leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":false}),
                "missing or invalid `kind`",
            ),
            (
                json!({"kind":"ignored","leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":false}),
                "unsupported kind `ignored`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"   ","rightId":"a.Two","similarityBps":10000,"waived":false}),
                "missing or invalid `leftId`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"","similarityBps":10000,"waived":false}),
                "missing or invalid `rightId`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10001,"waived":false}),
                "missing or invalid `similarityBps`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","waived":false}),
                "missing or invalid `similarityBps`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10000}),
                "missing or non-boolean `waived`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":"true"}),
                "missing or non-boolean `waived`",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"a.One","rightId":"a.Two","similarityBps":10000,"waived":true,"waiverReason":42}),
                "non-string `waiverReason`",
            ),
        ] {
            assert_structural_unavailable(
                &json!({"status":"complete","nonTrivialDuplicates":[entry],"decodeErrors":[]}),
                needle,
            );
        }
    }

    #[test]
    fn structural_duplicates_merge_preserves_unavailable_dominance_and_rejects_malformed_scopes()
    -> Result<(), String> {
        let complete = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[],"decodeErrors":[]}}});
        let unavailable =
            json!({"checks":{"structural":{"status":"unavailable","error":"scope B failed"}}});
        let missing_decode =
            json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[]}}});
        let missing_structural = json!({"checks":{}});
        let non_object = json!({"checks":{"structural":"corrupt"}});

        for (other, needle) in [
            (unavailable, "scope B failed"),
            (missing_decode, "missing decodeErrors array"),
            (missing_structural, "missing for one or more scopes"),
            (non_object, "must be a JSON object"),
        ] {
            for scopes in [[complete.clone(), other.clone()], [other, complete.clone()]] {
                let mut merged = serde_json::Map::new();
                attach_scope_checks(&mut merged, &scopes, serde_json::Value::Null)?;
                assert_eq!(merged["structural"]["status"], "unavailable");
                assert!(
                    merged["structural"]["error"]
                        .as_str()
                        .is_some_and(|text| text.contains(needle)),
                    "{merged:?}"
                );
                assert_structural_unavailable(&merged["structural"], needle);
            }
        }

        let dup_a = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[{"kind":"candidate_exact","leftId":"a.First","rightId":"a.Second","similarityBps":10000,"waived":false}],"decodeErrors":[]}}});
        let dup_b = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[{"kind":"base_duplicate","leftId":"b.Item","rightId":"core.Item","similarityBps":9200,"waived":false}],"decodeErrors":[]}}});
        let mut merged_dups = serde_json::Map::new();
        attach_scope_checks(&mut merged_dups, &[dup_a, dup_b], serde_json::Value::Null)?;
        let checked_dups = enforce_structural_duplicates(CommandOutput::ok(
            json!({"admitted":true,"structural":merged_dups["structural"]}).to_string(),
        ));
        assert_eq!(checked_dups.exit_code, 1);
        let dups_report: serde_json::Value = serde_json::from_str(&checked_dups.stdout).unwrap();
        assert_eq!(dups_report["diagnostics"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            dups_report["diagnostics"][0]["code"],
            "NORN-STRUCTURAL-DUPLICATE"
        );
        assert_eq!(
            dups_report["diagnostics"][1]["code"],
            "NORN-STRUCTURAL-DUPLICATE"
        );

        let with_decode_error = json!({"checks":{"structural":{"status":"complete","nonTrivialDuplicates":[],"decodeErrors":["bad scope payload"]}}});
        let mut merged_decode = serde_json::Map::new();
        attach_scope_checks(
            &mut merged_decode,
            &[complete.clone(), with_decode_error],
            serde_json::Value::Null,
        )?;
        assert_structural_unavailable(&merged_decode["structural"], "bad scope payload");

        let mut merged_clean = serde_json::Map::new();
        attach_scope_checks(
            &mut merged_clean,
            &[complete.clone(), complete],
            serde_json::Value::Null,
        )?;
        let checked_clean = enforce_structural_duplicates(CommandOutput::ok(
            json!({"admitted":true,"structural":merged_clean["structural"]}).to_string(),
        ));
        assert_eq!(checked_clean.exit_code, 0);
        Ok(())
    }

    #[test]
    fn structural_duplicates_refuses_witnessed_pairs_and_invalid_waivers_but_admits_valid_waiver() {
        for (item, needle) in [
            (
                json!({"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":false}),
                "duplicates `acme.OrderB`",
            ),
            (
                json!({"kind":"base_duplicate","leftId":"acme.Order","rightId":"core.Order","similarityBps":10000,"waived":false,"waiverReason":null}),
                "duplicates --base Object `core.Order`",
            ),
            (
                json!({"kind":"candidate_near","leftId":"acme.InvoiceA","rightId":"acme.InvoiceB","similarityBps":8750,"waived":false,"waiverReason":"ignored when unwaived"}),
                "candidate_near, 8750 bps",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":true}),
                "invalid waiver: missing waiverReason",
            ),
            (
                json!({"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":true,"waiverReason":null}),
                "invalid waiver: missing waiverReason",
            ),
            (
                json!({"kind":"candidate_near","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":9100,"waived":true,"waiverReason":"   "}),
                "invalid waiver: blank waiverReason",
            ),
        ] {
            let checked = enforce_structural_duplicates(CommandOutput::ok(
                json!({"admitted":true,"structural":{"status":"complete","nonTrivialDuplicates":[item],"decodeErrors":[]}}).to_string(),
            ));
            assert_eq!(checked.exit_code, 1, "{item}");
            let report: serde_json::Value = serde_json::from_str(&checked.stdout).unwrap();
            assert_eq!(report["admitted"], false, "{report}");
            assert_eq!(
                report["diagnostics"][0]["code"],
                "NORN-STRUCTURAL-DUPLICATE"
            );
            assert!(
                report["diagnostics"][0]["message"]
                    .as_str()
                    .is_some_and(|message| message.contains(needle)),
                "{report}"
            );
            assert!(
                report["diagnostics"][0]["fix"].as_str().is_some(),
                "{report}"
            );
        }

        let waived = enforce_structural_duplicates(CommandOutput::ok(
            json!({
                "admitted": true,
                "structural": {
                    "status": "complete",
                    "nonTrivialDuplicates": [
                        {"kind":"candidate_exact","leftId":"acme.OrderA","rightId":"acme.OrderB","similarityBps":10000,"waived":true,"waiverReason":"separate fulfillment boundary"},
                        {"kind":"base_duplicate","leftId":"acme.Ledger","rightId":"core.Ledger","similarityBps":9500,"waived":true,"waiverReason":"tenant-local settlement view"},
                        {"kind":"candidate_near","leftId":"acme.NoteA","rightId":"acme.NoteB","similarityBps":8600,"waived":true,"waiverReason":"distinct audit retention policy"}
                    ],
                    "decodeErrors": []
                }
            })
            .to_string(),
        ));
        assert_eq!(waived.exit_code, 0, "{}", waived.stdout);
        let waived_report: serde_json::Value = serde_json::from_str(&waived.stdout).unwrap();
        assert_eq!(waived_report["admitted"], true);
    }

    #[test]
    fn structural_duplicates_preserves_prior_refusal_diagnostics() -> Result<(), String> {
        let (real_refusal_json, admitted) = check_with_red_team(r#"[{"invalid":true}]"#, "{}")?;
        assert!(!admitted, "{real_refusal_json}");
        let real_before: serde_json::Value =
            serde_json::from_str(&real_refusal_json).map_err(|e| e.to_string())?;
        let real_after =
            enforce_structural_duplicates(CommandOutput::refused(real_refusal_json.clone()));
        assert_eq!(real_after.exit_code, 1);
        assert_eq!(real_after.stdout, real_refusal_json);
        let real_after_json: serde_json::Value =
            serde_json::from_str(&real_after.stdout).map_err(|e| e.to_string())?;
        assert_eq!(real_after_json["diagnostics"], real_before["diagnostics"]);
        assert!(
            !real_after
                .stdout
                .contains("structural.analysis.unavailable")
        );

        let prior_bundle = json!({
            "admitted": false,
            "diagnostics": {
                "diagnostics": [
                    {"severity":"error","code":"red_team.admission.missing_read_policy","message":"missing read policy"}
                ]
            }
        });
        let preserved =
            enforce_structural_duplicates(CommandOutput::refused(prior_bundle.to_string()));
        assert_eq!(preserved.exit_code, 1);
        let preserved_json: serde_json::Value =
            serde_json::from_str(&preserved.stdout).map_err(|e| e.to_string())?;
        assert_eq!(
            preserved_json.pointer("/diagnostics/diagnostics/0/code"),
            Some(&json!("red_team.admission.missing_read_policy"))
        );
        assert_eq!(
            preserved_json
                .pointer("/diagnostics/diagnostics")
                .and_then(serde_json::Value::as_array)
                .map(Vec::len),
            Some(1)
        );

        let usage = CommandOutput::usage_or_io_error("invalid argument");
        assert_eq!(enforce_structural_duplicates(usage.clone()), usage);

        let anchoring_and_dup = enforce_structural_duplicates(CommandOutput::refused(
            json!({
                "admitted": false,
                "diagnostics": [{"severity":"error","code":"anchoring.domain.unanchored_object","message":"unanchored"}],
                "structural": {
                    "status": "complete",
                    "nonTrivialDuplicates": [{"kind":"candidate_exact","leftId":"acme.A","rightId":"acme.B","similarityBps":10000,"waived":false}],
                    "decodeErrors": []
                }
            })
            .to_string(),
        ));
        assert_eq!(anchoring_and_dup.exit_code, 1);
        let combined: serde_json::Value =
            serde_json::from_str(&anchoring_and_dup.stdout).map_err(|e| e.to_string())?;
        assert_eq!(
            combined["diagnostics"][0]["code"],
            "anchoring.domain.unanchored_object"
        );
        assert_eq!(
            combined["diagnostics"][1]["code"],
            "NORN-STRUCTURAL-DUPLICATE"
        );
        Ok(())
    }

    #[test]
    fn structural_duplicates_keeps_dual_cli_and_manifest_policy_rules() {
        let dup_only_args = crate::CheckArgs {
            artifact_input: crate::CheckArtifactArgs {
                forbid_structural_duplicates: true,
                ..crate::CheckArtifactArgs::default()
            },
            ..crate::CheckArgs::default()
        };
        let dup_only = CheckPolicy::from(&dup_only_args);
        assert!(!dup_only.0.contains(&CheckRule::StrictAnchoring));
        assert!(dup_only.0.contains(&CheckRule::StructuralDuplicates));

        let strict_args = crate::CheckArgs {
            strict_anchoring: true,
            ..crate::CheckArgs::default()
        };
        let strict = CheckPolicy::from(&strict_args);
        assert!(strict.0.contains(&CheckRule::StrictAnchoring));
        assert!(strict.0.contains(&CheckRule::StructuralDuplicates));

        let manifest_strict = CheckPolicy::default().with_manifest(true);
        assert!(manifest_strict.0.contains(&CheckRule::StrictAnchoring));
        assert!(manifest_strict.0.contains(&CheckRule::StructuralDuplicates));

        let default_policy = CheckPolicy::default().with_manifest(false);
        assert!(default_policy.0.is_empty());
    }

    #[test]
    fn check_with_red_team_omits_refused_sets_and_enforces_read_policy_over_base_pool()
    -> Result<(), Box<dyn std::error::Error>> {
        crate::test_support::assert_hegel(8, |tc| {
            let unk = rx(&tc, "unknown[a-z]{4,10}");
            let (raw, ok0) = check_with_red_team(&format!(r#"[{{"{unk}":true}}]"#), "{}")?;
            let gone = !raw.contains("redTeam") && !raw.contains("obligations");
            assert!(!ok0 && raw.contains(r#""admitted":false"#) && gone, "{raw}");
            let (prop, ty) = (rx(&tc, "owner_[a-z]{3,8}"), rx(&tc, "[A-Z][a-z]{3,8}"));
            let wp = flag(&tc);
            let full = format!("acme.{ty}");
            let ent = json!({"irVersion":"0.1","artifactId":format!("{full}.entity"),"kind":"entity","namespace":"acme","name":ty,"version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"entityVersion":"2.0","objectType":{"name":full,"properties":[{"id":"id","type":{"kind":"text"}},{"id":prop,"type":{"kind":"text"},"protected":true}],"identity":[{"name":"primary","properties":["id"]}]}}});
            let br = json!({"irVersion":"0.1","artifactId":"acme.secret.read.policy","kind":"policy","namespace":"acme","name":"Read","version":"1.0.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk"},"payload":{"accessVersion":"0.1","policyId":"acme.secret.read","rules":[{"ruleId":"read_secret","actions":["norn.read"],"resourceType":full,"scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}}]}]}});
            let ctx = wp.then(|| format!(r#"{{"base":[{br}]}}"#));
            let (out, ok) =
                check_with_red_team(&format!("[{ent}]"), ctx.as_deref().unwrap_or("{}"))?;
            let msg = wp.then_some(r#""missingReadPolicies":[]"#);
            assert!(ok == wp && out.contains(msg.unwrap_or("missing_read_policy")));
            Ok(())
        });
        let mut it = include_str!("../tests/fixtures/sod_typed_cases.ts.txt").split("===CASE===");
        let tmpl = it.next().ok_or("tmpl")?;
        for i in [1usize, 2, 3] {
            let mut seg = it.next().ok_or("case")?.trim().splitn(3, '|');
            let (want, msg) = (seg.next() == Some("1"), seg.next().ok_or("m")?);
            let src = tmpl.replace("__SOD__", seg.next().ok_or("s")?);
            let envs = fixture_envelopes("sod.ts", &src)?;
            let (rep, ok) = check_with_red_team(&envs, "{}")?;
            assert!(ok == want && rep.contains(msg), "{i}: {rep}");
            assert!(!want || envs.contains(r#""requesterField":"created_by""#));
        }
        Ok(())
    }
}
