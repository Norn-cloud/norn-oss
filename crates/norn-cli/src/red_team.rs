//! Auto-wired `RED-TEAM-1` advisory analysis and read-only obligation summary
//! for `norn check`.
//!
//! Enrich admitted sets with the scoped analyses used by hosted definition
//! planning. The top-level reports preserve the CLI output contract and the
//! verification array retains each candidate scope. Obligation inventories
//! come from the checker ABI.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::authoring::{CommandOutput, ExplicitScope};
use crate::cache;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize)]
enum CheckRule {
    ScopedReads,
    StrictAnchoring,
    StructuralDuplicates,
    Prove,
}

#[derive(Default, serde::Serialize)]
pub(crate) struct CheckPolicy(BTreeSet<CheckRule>);

impl From<&crate::CheckArgs> for CheckPolicy {
    fn from(args: &crate::CheckArgs) -> Self {
        let rules = [
            (CheckRule::ScopedReads, args.scope.forbid_unscoped_reads),
            (CheckRule::StrictAnchoring, args.strict_anchoring),
            (
                CheckRule::StructuralDuplicates,
                args.artifact_input.forbid_structural_duplicates,
            ),
            (CheckRule::Prove, args.proof.prove),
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
    pub(crate) fn prove(&self) -> bool {
        self.0.contains(&CheckRule::Prove)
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
                        CheckRule::ScopedReads => enforce_scoped_reads(output),
                        CheckRule::StrictAnchoring => enforce_strict_anchoring(output),
                        CheckRule::StructuralDuplicates => enforce_structural_duplicates(output),
                        CheckRule::Prove => output,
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

/// Check `artifacts_json` against `context_json` through the shared checker
/// ABI and, when admitted, attach the `RED-TEAM-1` advisory report under
/// `"redTeam"` and the read-only obligation summary under `"obligations"`.
///
/// Refused artifact sets are returned verbatim without running red-team or
/// obligation analysis so invalid envelopes and zero-CI refusals keep their
/// exact shape.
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
    let (verification, obligations, red_team) =
        run_advisory_analyses(artifacts_json, context_json)?;
    if let Some(object) = value.as_object_mut() {
        attach_scope_checks(object, &verification, artifacts_json, context_json)?;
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
) -> Result<(Vec<Value>, Value, Value), String> {
    let artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(artifacts_json).map_err(|e| e.to_string())?;
    let context: Value = serde_json::from_str(context_json).map_err(|e| e.to_string())?;
    let base = context
        .get("base")
        .cloned()
        .map(serde_json::from_value::<Vec<norn_ir::ArtifactEnvelope>>)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let registry = context
        .get("registry")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    let (verification, obligations, red_team) = std::thread::scope(|scope| {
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
        let red_team_task = scope.spawn(|| {
            norn_checker_wasm::analyze_red_team_json(artifacts_json)
                .map_err(|error| error.to_string())
                .and_then(|json| {
                    serde_json::from_str::<Value>(&json).map_err(|error| error.to_string())
                })
        });
        let verification = norn_api::kernel_set::scope_reports(&artifacts, &base, &registry);
        let obligations = obligations_task.join().unwrap_or(Value::Null);
        let red_team = red_team_task
            .join()
            .unwrap_or_else(|_| Err("red-team analysis worker panicked".to_owned()));
        (verification, obligations, red_team)
    });
    Ok((verification, obligations, red_team?))
}

fn attach_scope_checks(
    object: &mut serde_json::Map<String, Value>,
    verification: &[Value],
    artifacts_json: &str,
    context_json: &str,
) -> Result<(), String> {
    let cardinality = norn_checker_wasm::analyze_cardinality_json(artifacts_json, context_json)
        .map_err(|e| e.to_string())?;
    let cardinality: Value = serde_json::from_str(&cardinality).map_err(|e| e.to_string())?;
    if let Some(report) = cardinality.get("cardinality") {
        object.insert("cardinality".into(), report.clone());
    }
    let single_scope_checks = match verification {
        [only] => only.get("checks").and_then(Value::as_object),
        _ => None,
    };
    if let Some(checks) = single_scope_checks {
        for name in ["structural", "anchoring", "ontologyLint"] {
            if let Some(report) = checks.get(name) {
                object.insert(name.into(), report.clone());
            }
        }
        return Ok(());
    }
    let (structural, anchoring, ontology_lint) = std::thread::scope(|scope| {
        let anchoring = scope.spawn(|| {
            norn_checker_wasm::analyze_anchoring_json(artifacts_json, context_json)
                .map_err(|e| e.to_string())
        });
        let ontology_lint = scope.spawn(|| {
            norn_checker_wasm::analyze_ontology_lint_json(artifacts_json, context_json)
                .map_err(|e| e.to_string())
        });
        let structural =
            norn_checker_wasm::analyze_structural_with_context_json(artifacts_json, context_json)
                .map_err(|e| e.to_string());
        (
            structural,
            anchoring
                .join()
                .unwrap_or_else(|_| Err("anchoring analysis worker panicked".to_owned())),
            ontology_lint
                .join()
                .unwrap_or_else(|_| Err("ontology-lint analysis worker panicked".to_owned())),
        )
    });
    for (name, report) in [
        ("structural", structural),
        ("anchoring", anchoring),
        ("ontologyLint", ontology_lint),
    ] {
        let report = report?;
        object.insert(
            name.into(),
            serde_json::from_str(&report).map_err(|e| e.to_string())?,
        );
    }
    Ok(())
}

/// Promote `redTeam.missingReadPolicies` to hard check refusals when
/// `--forbid-unscoped-reads` is active.
fn enforce_scoped_reads(mut output: CommandOutput) -> CommandOutput {
    if output.exit_code != 0 || output.stdout.is_empty() {
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        return output;
    };
    let findings = report
        .pointer("/redTeam/missingReadPolicies")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if findings.is_empty() {
        return output;
    }
    let mut added = Vec::with_capacity(findings.len());
    for item in &findings {
        let object_type = item
            .get("objectType")
            .and_then(Value::as_str)
            .unwrap_or("<unknown>");
        let reasons: Vec<&str> = item
            .get("reasons")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let reason_text = if reasons.is_empty() {
            "governed or protected entity".to_owned()
        } else {
            reasons.join(", ")
        };
        let remediation = format!(
            "Add an explicit AccessIR rule with actions: [\"norn.read\"] for `{object_type}` (or a supertype/interface it implements)"
        );
        added.push(serde_json::json!({
            "severity": "error",
            "code": "NORN-ACCESS-UNSCOPED-READ",
            "artifactId": object_type,
            "message": format!(
                "entity type `{object_type}` omits an explicit `norn.read` policy ({reason_text})"
            ),
            "fix": remediation,
            "remediation": remediation,
        }));
    }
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
        }
    }
    if let Ok(encoded) = serde_json::to_string(&report) {
        output.stdout = encoded;
        output.exit_code = 1;
    }
    output
}

/// Promote `anchoring` capability and domain-anchoring findings to hard check
/// refusals when `--strict-anchoring` (or `norn.json` `strictAnchoring: true`)
/// is active.
fn enforce_strict_anchoring(mut output: CommandOutput) -> CommandOutput {
    if output.stdout.is_empty() {
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        return output;
    };
    let Some(anchoring) = report.get("anchoring").cloned() else {
        return output;
    };
    let added: Vec<Value> =
        if anchoring.get("status").and_then(Value::as_str) == Some("unavailable") {
            let reason = anchoring
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("anchoring analysis unavailable");
            vec![serde_json::json!({
                "severity": "error",
                "code": "anchoring.domain.unanchored_object",
                "artifactId": Value::Null,
                "message": format!("strict anchoring analysis failed closed: {reason}"),
            })]
        } else if let Some(diags) = anchoring.get("diagnostics").and_then(Value::as_array)
            && !diags.is_empty()
        {
            diags.clone()
        } else if let Some(items) = anchoring.get("findings").and_then(Value::as_array)
            && !items.is_empty()
        {
            items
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
                .collect()
        } else {
            return output;
        };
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
        }
    }
    if let Ok(encoded) = serde_json::to_string(&report) {
        output.stdout = encoded;
        output.exit_code = 1;
    }
    output
}

fn structural_duplicate_diagnostic(item: &Value) -> Value {
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("candidate_exact");
    let left_id = item
        .get("leftId")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    let right_id = item
        .get("rightId")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    let similarity_bps = item
        .get("similarityBps")
        .and_then(Value::as_u64)
        .unwrap_or(10_000);
    let message = if kind == "base_duplicate" {
        format!(
            "non-trivial structural duplicate ({kind}, {similarity_bps} bps): `{left_id}` duplicates --base Object `{right_id}`"
        )
    } else {
        format!(
            "non-trivial structural duplicate ({kind}, {similarity_bps} bps): `{left_id}` duplicates `{right_id}`"
        )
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

/// Promote unwaived `structural.nonTrivialDuplicates` entries to hard check
/// refusals when `--forbid-structural-duplicates` or `--strict-anchoring`
/// (including `norn.json` `strictAnchoring: true`) is active.
fn enforce_structural_duplicates(mut output: CommandOutput) -> CommandOutput {
    if output.stdout.is_empty() {
        return output;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&output.stdout) else {
        return output;
    };
    let Some(structural) = report.get("structural").cloned() else {
        return output;
    };
    let added: Vec<Value> =
        if structural.get("status").and_then(Value::as_str) == Some("unavailable") {
            let reason = structural
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("structural analysis unavailable");
            vec![serde_json::json!({
                "severity": "error",
                "code": "NORN-STRUCTURAL-DUPLICATE",
                "artifactId": Value::Null,
                "message": format!("strict structural duplicate check failed closed: {reason}"),
            })]
        } else {
            structural
                .get("nonTrivialDuplicates")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice)
                .iter()
                .filter(|item| item.get("waived").and_then(Value::as_bool) != Some(true))
                .map(structural_duplicate_diagnostic)
                .collect()
        };
    if added.is_empty() {
        return output;
    }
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
        }
    }
    if let Ok(encoded) = serde_json::to_string(&report) {
        output.stdout = encoded;
        output.exit_code = 1;
    }
    output
}

#[cfg(test)]
mod tests {
    use crate::test_support::{TempWorkspace, tools_norn_ts_root};
    use std::error::Error;
    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::check_with_red_team;

    type TestResult = Result<(), Box<dyn Error>>;

    #[test]
    fn check_refused_artifact_set_omits_red_team() -> TestResult {
        let (report_json, admitted) = check_with_red_team(r#"[{"invalid":true}]"#, "{}")?;
        assert!(!admitted);
        let report: Value = serde_json::from_str(&report_json)?;
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(false));
        assert!(
            report.get("redTeam").is_none(),
            "refused check must not attach redTeam: {report}"
        );
        assert!(
            report.get("obligations").is_none(),
            "refused check must not attach obligations: {report}"
        );
        Ok(())
    }

    fn strict_check_args(
        source: PathBuf,
        org: Option<&str>,
        env: Option<&str>,
        strict_anchoring: bool,
        tool_root: PathBuf,
    ) -> crate::CheckArgs {
        crate::CheckArgs {
            artifact_input: crate::CheckArtifactArgs::default(),
            source_input: crate::CheckSourceArgs {
                source: Some(source),
                forbid_unsafe_zen: false,
                tool_root: Some(tool_root),
            },
            scope: crate::CheckScopeArgs {
                org: org.map(str::to_owned),
                env: env.map(str::to_owned),
                forbid_unscoped_reads: false,
            },
            strict_anchoring,
            proof: crate::CheckProofArgs::default(),
            output: crate::CheckOutputArgs {
                format: crate::check_render::CheckFormat::Json,
                json: false,
            },
        }
    }

    #[test]
    fn strict_anchoring_flag_and_manifest_refuse_unanchored_domain_objects() -> TestResult {
        let scratch = TempWorkspace::new("strict-anchoring")?;
        let ts_root = tools_norn_ts_root();
        let bare = scratch.write(
            "src/item.ts",
            r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"
export const Item = Norn.type({
  name: "acme.Item", title: "Item", version: "0.1.0",
  properties: Schema.Struct({ id: Schema.String }),
  identity: [{ name: "primary", properties: ["id"] }],
})
"#,
        )?;
        let render_txt =
            |s: &str| crate::check_render::render(s, crate::check_render::CheckFormat::Text, None);
        let advisory = crate::run_check_args(&strict_check_args(
            bare.clone(),
            Some("org_demo"),
            Some("dev"),
            false,
            ts_root.clone(),
        ));
        assert_eq!(advisory.exit_code, 0, "{}", advisory.stderr);
        let adv_json: Value = serde_json::from_str(&advisory.stdout)?;
        assert_eq!(
            adv_json.pointer("/anchoring/count").and_then(Value::as_u64),
            Some(1)
        );
        assert!(
            render_txt(&advisory.stdout)
                .contains("anchoring: 1 finding (anchoring.domain.unanchored_object 1)")
        );

        let strict = crate::run_check_args(&strict_check_args(
            bare,
            Some("org_demo"),
            Some("dev"),
            true,
            ts_root.clone(),
        ));
        assert_eq!(strict.exit_code, 1, "{}", strict.stdout);
        let sj: Value = serde_json::from_str(&strict.stdout)?;
        assert_eq!(
            (
                sj.get("admitted"),
                sj.get("receipt"),
                sj.get("receiptSha256")
            ),
            (Some(&json!(false)), Some(&Value::Null), Some(&Value::Null))
        );
        assert_eq!(
            sj.pointer("/diagnostics/diagnostics/0/code"),
            Some(&json!("anchoring.domain.unanchored_object"))
        );
        let rendered = render_txt(&strict.stdout);
        assert!(
            rendered.starts_with("REFUSED: ")
                && rendered.contains("1 error")
                && rendered.contains("anchoring.domain.unanchored_object")
                && rendered.contains("  fix: ")
        );

        scratch.write("norn.json", r#"{"sources":["src"],"scope":{"orgId":"org_demo","environmentId":"dev"},"strictAnchoring":true}"#)?;
        let from_manifest = crate::run_check_args(&strict_check_args(
            scratch.path().to_path_buf(),
            None,
            None,
            false,
            ts_root,
        ));
        assert_eq!(from_manifest.exit_code, 1, "{}", from_manifest.stdout);
        Ok(())
    }
}
