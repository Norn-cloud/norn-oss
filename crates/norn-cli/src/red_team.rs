//! Auto-wired `RED-TEAM-1` advisory analysis and read-only obligation summary
//! for `norn check`.
//!
//! Runs `norn_checker_wasm::analyze_red_team_json` and
//! `norn_checker_wasm::analyze_obligations_json` on every admitted artifact
//! set checked via `norn check` (`--artifacts`, `--source`, and MCP
//! `norn.check`) and attaches the deterministic reports under the additive
//! `"redTeam"` and `"obligations"` fields without altering `admitted`,
//! `receipt`, `receiptSha256`, or the command exit code.

use serde_json::Value;

/// Check `artifacts_json` against `context_json` through the shared checker
/// ABI and, when admitted, attach the `RED-TEAM-1` advisory report under
/// `"redTeam"` and the read-only obligation summary under `"obligations"`.
///
/// Refused artifact sets are returned verbatim without running red-team or
/// obligation analysis so invalid envelopes and zero-CI refusals keep their
/// exact shape.
pub(crate) fn check_with_red_team(
    artifacts_json: &str,
    context_json: &str,
) -> Result<(String, bool), String> {
    let report = norn_checker_wasm::check_artifact_set_json(artifacts_json, context_json)
        .map_err(|error| error.to_string())?;
    let mut value: Value = serde_json::from_str(&report).map_err(|error| error.to_string())?;
    let admitted = value.get("admitted").and_then(Value::as_bool) == Some(true);
    if !admitted {
        return Ok((report, false));
    }
    let red_team = match norn_checker_wasm::analyze_red_team_json(artifacts_json)
        .map_err(|error| error.to_string())
        .and_then(|json| serde_json::from_str::<Value>(&json).map_err(|error| error.to_string()))
    {
        Ok(report) => report,
        Err(error) => serde_json::json!({
            "status": "unavailable",
            "error": error,
        }),
    };
    let obligations =
        match norn_checker_wasm::analyze_obligations_json(artifacts_json, context_json).and_then(
            |json| serde_json::from_str::<Value>(&json).map_err(|error| error.to_string()),
        ) {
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
        };
    let structural =
        match norn_checker_wasm::analyze_structural_with_context_json(artifacts_json, context_json)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                serde_json::from_str::<Value>(&json).map_err(|error| error.to_string())
            }) {
            Ok(report) => report,
            Err(error) => serde_json::json!({
                "status": "unavailable",
                "error": error,
            }),
        };
    let ontology_lint =
        match norn_checker_wasm::analyze_ontology_lint_json(artifacts_json, context_json)
            .map_err(|error| error.to_string())
            .and_then(|json| {
                serde_json::from_str::<Value>(&json).map_err(|error| error.to_string())
            }) {
            Ok(report) => report,
            Err(error) => serde_json::json!({
                "status": "unavailable",
                "error": error,
            }),
        };
    let anchoring = match norn_checker_wasm::analyze_anchoring_json(artifacts_json, context_json)
        .map_err(|error| error.to_string())
        .and_then(|json| serde_json::from_str::<Value>(&json).map_err(|error| error.to_string()))
    {
        Ok(report) => report,
        Err(error) => serde_json::json!({
            "status": "unavailable",
            "error": error,
        }),
    };
    if let Some(object) = value.as_object_mut() {
        object.insert("redTeam".to_owned(), red_team);
        object.insert("obligations".to_owned(), obligations);
        object.insert("structural".to_owned(), structural);
        object.insert("ontologyLint".to_owned(), ontology_lint);
        object.insert("anchoring".to_owned(), anchoring);
    }
    let enriched = serde_json::to_string(&value).map_err(|error| error.to_string())?;
    Ok((enriched, true))
}

/// Promote `redTeam.missingReadPolicies` to hard check refusals when
/// `--forbid-unscoped-reads` is active.
pub(crate) fn enforce_scoped_reads(
    mut run: crate::check_render::CheckRun,
) -> crate::check_render::CheckRun {
    if run.output.exit_code != 0 || run.output.stdout.is_empty() {
        return run;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&run.output.stdout) else {
        return run;
    };
    let findings = report
        .pointer("/redTeam/missingReadPolicies")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if findings.is_empty() {
        return run;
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
        run.output.stdout = encoded;
        run.output.exit_code = 1;
    }
    run
}

/// Promote `anchoring` capability and domain-anchoring findings to hard check
/// refusals when `--strict-anchoring` (or `norn.json` `strictAnchoring: true`)
/// is active.
pub(crate) fn enforce_strict_anchoring(
    mut run: crate::check_render::CheckRun,
) -> crate::check_render::CheckRun {
    if run.output.stdout.is_empty() {
        return run;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&run.output.stdout) else {
        return run;
    };
    let Some(anchoring) = report.get("anchoring").cloned() else {
        return run;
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
            return run;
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
        run.output.stdout = encoded;
        run.output.exit_code = 1;
    }
    run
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
pub(crate) fn enforce_structural_duplicates(
    mut run: crate::check_render::CheckRun,
) -> crate::check_render::CheckRun {
    if run.output.stdout.is_empty() {
        return run;
    }
    let Ok(mut report) = serde_json::from_str::<Value>(&run.output.stdout) else {
        return run;
    };
    let Some(structural) = report.get("structural").cloned() else {
        return run;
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
        return run;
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
        run.output.stdout = encoded;
        run.output.exit_code = 1;
    }
    run
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::{Value, json};

    use super::check_with_red_team;
    use crate::authoring::{CheckSourceRequest, execute_check_source};
    use crate::run_check;

    type TestResult = Result<(), Box<dyn Error>>;

    static SEQ: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Result<Self, Box<dyn Error>> {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "norn-cli-red-team-{label}-{}-{seq}",
                std::process::id()
            ));
            if root.exists() {
                std::fs::remove_dir_all(&root)?;
            }
            std::fs::create_dir_all(&root)?;
            let canonical = std::fs::canonicalize(&root)?;
            Ok(Self(canonical))
        }

        fn write(&self, rel: &str, text: &str) -> Result<PathBuf, Box<dyn Error>> {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, text)?;
            Ok(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Err(_cleanup) = std::fs::remove_dir_all(&self.0) {}
        }
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn tools_norn_ts_root() -> PathBuf {
        repo_root().join("tools/norn-ts")
    }

    #[test]
    fn check_artifacts_auto_runs_red_team_and_reports_findings() -> TestResult {
        let scratch = Scratch::new("artifacts")?;
        let crm_ir = tools_norn_ts_root().join("fixtures/definitions/crm.ir.json");
        let context_path = scratch.write("context.json", "{}")?;
        let (report_json, admitted) = run_check(&crm_ir, &context_path)?;
        assert!(admitted, "{report_json}");

        let report: Value = serde_json::from_str(&report_json)?;
        assert_eq!(
            report.get("format"),
            Some(&json!(norn_checker_wasm::CHECK_FORMAT))
        );
        assert_eq!(report.get("admitted"), Some(&json!(true)));
        assert!(
            report.get("receipt").is_some_and(Value::is_object)
                && report.get("receiptSha256").is_some_and(Value::is_string)
        );

        let red_team = report
            .get("redTeam")
            .and_then(Value::as_object)
            .ok_or("missing redTeam")?;
        assert!(
            red_team.get("evaluationErrors").is_none() && red_team.get("decodeErrors").is_none()
        );
        for key in [
            "scopeConfinement",
            "unauthenticatedSettlements",
            "selfRatifiableTransitions",
        ] {
            assert!(red_team.get(key).is_some_and(Value::is_array));
        }
        let unconstrained = red_team
            .get("unconstrainedWrites")
            .and_then(Value::as_array)
            .ok_or("missing unconstrainedWrites")?;
        assert!(unconstrained.contains(
            &json!({"actionId":"crm.contact.upsert","objectType":"crm.Contact","property":"email"})
        ));
        let obligations = report
            .get("obligations")
            .and_then(Value::as_object)
            .ok_or("missing obligations")?;
        assert_eq!(
            obligations.get("format"),
            Some(&json!(norn_checker_wasm::OBLIGATIONS_SUMMARY_FORMAT))
        );
        assert_eq!(
            obligations.get("status"),
            Some(&json!("generated_unproved"))
        );
        assert!(
            obligations
                .get("totalGoals")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0)
        );
        Ok(())
    }

    #[test]
    fn check_source_ts_auto_runs_red_team_without_opt_in_flag() -> TestResult {
        let ts_root = tools_norn_ts_root();
        let crm_source = ts_root.join("fixtures/definitions/crm.source.ts");
        let checked = execute_check_source(&CheckSourceRequest {
            source: &crm_source,
            context: None,
            base: &[],
            org: Some("org_demo"),
            env: Some("dev"),
            forbid_unsafe_zen: false,
            tool_root: Some(&ts_root),
            boundary_root: None,
        });
        assert_eq!(
            checked.exit_code, 0,
            "{} {}",
            checked.stdout, checked.stderr
        );
        let report: Value = serde_json::from_str(&checked.stdout)?;
        assert_eq!(report.get("admitted"), Some(&json!(true)));
        let unc = report
            .pointer("/redTeam/unconstrainedWrites")
            .and_then(Value::as_array)
            .ok_or("missing unconstrainedWrites")?;
        assert!(unc.contains(
            &json!({"actionId":"crm.contact.upsert","objectType":"crm.Contact","property":"email"})
        ));
        assert_eq!(
            report.pointer("/obligations/status"),
            Some(&json!("generated_unproved"))
        );
        Ok(())
    }

    #[test]
    fn check_source_clean_ts_reports_empty_red_team() -> TestResult {
        let scratch = Scratch::new("clean-ts")?;
        let ts_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/norn-ts");
        let module = scratch.write(
            "clean.ts",
            r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Item = Norn.type({
  name: "demo.Item",
  title: "Item",
  version: "0.1.0",
  properties: Schema.Struct({
    id: Schema.String,
    label: Schema.String,
  }),
  identity: [{ name: "primary", properties: ["id"] }],
})
"#,
        )?;
        let checked = execute_check_source(&CheckSourceRequest {
            source: &module,
            context: None,
            base: &[],
            org: Some("org_demo"),
            env: Some("dev"),
            forbid_unsafe_zen: false,
            tool_root: Some(&ts_root),
            boundary_root: None,
        });
        assert_eq!(
            checked.exit_code, 0,
            "clean ts check failed: stdout={} stderr={}",
            checked.stdout, checked.stderr
        );
        let report: Value = serde_json::from_str(&checked.stdout)?;
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
        let red_team = report
            .get("redTeam")
            .and_then(Value::as_object)
            .ok_or("expected redTeam report on clean admitted source")?;
        for key in [
            "scopeConfinement",
            "unauthenticatedSettlements",
            "selfRatifiableTransitions",
            "unconstrainedWrites",
            "missingReadPolicies",
        ] {
            let findings = red_team
                .get(key)
                .and_then(Value::as_array)
                .ok_or("expected redTeam finding array")?;
            assert_eq!(
                findings,
                &Vec::<Value>::new(),
                "expected empty {key} on clean concept, got: {findings:?}"
            );
        }
        assert!(red_team.get("evaluationErrors").is_none());
        assert!(red_team.get("decodeErrors").is_none());
        assert_eq!(
            report
                .pointer("/obligations/status")
                .and_then(Value::as_str),
            Some("generated_unproved")
        );
        Ok(())
    }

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

    #[test]
    fn enforce_scoped_reads_refuses_missing_read_policies_only() -> TestResult {
        let report = json!({
            "admitted": true,
            "receipt": { "admitted": true, "artifactSet": { "artifacts": [] } },
            "receiptSha256": "deadbeef1234",
            "diagnostics": {
                "format": "norn-checker/diagnostics@1",
                "diagnostics": []
            },
            "redTeam": {
                "missingReadPolicies": [{
                    "objectType": "hr.Payroll",
                    "reasons": ["protected_property:salary"]
                }]
            }
        });
        let run = super::enforce_scoped_reads(
            crate::authoring::CommandOutput::ok(report.to_string()).into(),
        );
        assert_eq!(run.output.exit_code, 1);
        let parsed: Value = serde_json::from_str(&run.output.stdout)?;
        assert_eq!(parsed.get("admitted").and_then(Value::as_bool), Some(false));
        assert_eq!(parsed.get("receipt"), Some(&Value::Null));
        assert_eq!(parsed.get("receiptSha256"), Some(&Value::Null));
        assert_eq!(
            parsed
                .pointer("/diagnostics/diagnostics/0/code")
                .and_then(Value::as_str),
            Some("NORN-ACCESS-UNSCOPED-READ")
        );
        let rendered = crate::check_render::render(
            &run.output.stdout,
            crate::check_render::CheckFormat::Text,
            None,
        );
        assert!(
            rendered.contains("REFUSED: 1 diagnostic (1 error)"),
            "{rendered}"
        );
        assert!(rendered.contains("NORN-ACCESS-UNSCOPED-READ"), "{rendered}");
        assert!(!rendered.contains("deadbeef1234"), "{rendered}");

        let clean = json!({
            "admitted": true,
            "diagnostics": [],
            "redTeam": { "missingReadPolicies": [] }
        });
        let clean_run = super::enforce_scoped_reads(
            crate::authoring::CommandOutput::ok(clean.to_string()).into(),
        );
        assert_eq!(clean_run.output.exit_code, 0);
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
            artifacts: None,
            context: None,
            base: Vec::new(),
            source: Some(source),
            org: org.map(str::to_owned),
            env: env.map(str::to_owned),
            forbid_unsafe_zen: false,
            forbid_unscoped_reads: false,
            forbid_structural_duplicates: false,
            strict_anchoring,
            tool_root: Some(tool_root),
            format: crate::check_render::CheckFormat::Json,
            json: false,
        }
    }

    #[test]
    fn strict_anchoring_flag_and_manifest_refuse_unanchored_domain_objects() -> TestResult {
        let scratch = Scratch::new("strict-anchoring")?;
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
            rendered.contains("REFUSED: 1 diagnostic (1 error)")
                && rendered.contains("anchoring.domain.unanchored_object")
                && rendered.contains("  fix: ")
        );

        scratch.write("norn.json", r#"{"sources":["src"],"scope":{"orgId":"org_demo","environmentId":"dev"},"strictAnchoring":true}"#)?;
        let from_manifest = crate::run_check_args(&strict_check_args(
            scratch.0.clone(),
            None,
            None,
            false,
            ts_root,
        ));
        assert_eq!(from_manifest.exit_code, 1, "{}", from_manifest.stdout);
        Ok(())
    }

    #[test]
    fn strict_structural_clone_refusal_and_waivers() -> TestResult {
        let scratch = Scratch::new("structural-clones")?;
        let env = |id: &str, payload: Value| json!({"irVersion":"0.1","artifactId":format!("{id}.entity"),"kind":"entity","namespace":id.split('.').next().unwrap_or("demo"),"name":id,"version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"d.ts"},"payload":payload});
        let obj = |id: &str, props: &Value, waivers: Value| {
            let mut o = json!({"name":id,"implements":["core.Agent"],"properties":props,"identity":[{"name":"primary","properties":["id"]}]});
            if waivers.as_array().is_some_and(|a| !a.is_empty()) {
                o["distinctFrom"] = waivers;
            }
            env(id, json!({"entityVersion":"2.0","objectType":o}))
        };
        let agent = env(
            "core.Agent",
            json!({"entityVersion":"2.0","interface":{"name":"core.Agent","properties":[{"id":"id","type":{"kind":"text"}}]}}),
        );
        let run = |art: PathBuf, base: PathBuf, dups: bool, anchor: bool| {
            crate::run_check_args(&crate::CheckArgs {
                artifacts: Some(art),
                context: None,
                base: vec![base],
                source: None,
                org: Some("org_demo".to_owned()),
                env: Some("dev".to_owned()),
                forbid_unsafe_zen: false,
                forbid_unscoped_reads: false,
                forbid_structural_duplicates: dups,
                strict_anchoring: anchor,
                tool_root: None,
                format: crate::check_render::CheckFormat::Json,
                json: false,
            })
        };
        let b0 = scratch.write("b0.json", &json!([agent]).to_string())?;
        let lk = json!([{"id":"id","type":{"kind":"text"}},{"id":"name","type":{"kind":"text"}}]);
        let lp = scratch.write(
            "l.json",
            &json!([
                obj("demo.TaxCategory", &lk, json!([])),
                obj("demo.Season", &lk, json!([]))
            ])
            .to_string(),
        )?;
        assert_eq!(run(lp, b0.clone(), true, true).exit_code, 0);

        let ps: Value = json!((0..10).map(|i| json!({"id":if i==0{"id".to_owned()}else{format!("f{i}")},"type":{"kind":if i==0{"text"}else{"integer"}}})).collect::<Vec<_>>());
        let mut near = ps.as_array().cloned().unwrap_or_default();
        near.push(json!({"id":"extra_note","type":{"kind":"text"}}));
        let dp = scratch.write(
            "d.json",
            &json!([
                obj("demo.OrderA", &ps, json!([])),
                obj("demo.OrderB", &ps, json!([])),
                obj("demo.OrderNear", &Value::Array(near), json!([]))
            ])
            .to_string(),
        )?;
        for (dups, anchor) in [(true, false), (false, true)] {
            let out = run(dp.clone(), b0.clone(), dups, anchor);
            assert_eq!(out.exit_code, 1, "{}", out.stdout);
            let p: Value = serde_json::from_str(&out.stdout)?;
            assert_eq!(
                (p.get("admitted"), p.get("receipt"), p.get("receiptSha256")),
                (Some(&json!(false)), Some(&Value::Null), Some(&Value::Null))
            );
            assert!(
                p.pointer("/diagnostics/diagnostics")
                    .and_then(Value::as_array)
                    .is_some_and(|ds| ds
                        .iter()
                        .any(|d| d.get("code") == Some(&json!("NORN-STRUCTURAL-DUPLICATE"))))
            );
            let txt = crate::check_render::render(
                &out.stdout,
                crate::check_render::CheckFormat::Text,
                None,
            );
            assert!(
                txt.contains("NORN-STRUCTURAL-DUPLICATE") && txt.contains("structuralDuplicates:")
            );
            let cmp: Value = serde_json::from_str(&crate::check_render::render(
                &out.stdout,
                crate::check_render::CheckFormat::Compact,
                None,
            ))?;
            assert!(
                cmp.pointer("/structuralDuplicatesSummary/unwaived")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n >= 2)
            );
        }

        let b1 = scratch.write(
            "b1.json",
            &json!([agent, obj("base.LedgerEntry", &ps, json!([]))]).to_string(),
        )?;
        let bw = scratch.write(
            "bw.json",
            &json!([obj(
                "demo.LedgerCopy",
                &ps,
                json!([{"target":"base.LedgerEntry","reason":"  "}])
            )])
            .to_string(),
        )?;
        assert_eq!(run(bw, b1.clone(), true, true).exit_code, 1);
        let vw = scratch.write(
            "vw.json",
            &json!([obj(
                "demo.LedgerCopy",
                &ps,
                json!([{"target":"base.LedgerEntry","reason":"Statutory subledger"}])
            )])
            .to_string(),
        )?;
        let ok = run(vw, b1, true, true);
        assert_eq!(ok.exit_code, 0, "{}", ok.stdout);
        assert_eq!(
            serde_json::from_str::<Value>(&ok.stdout)?
                .pointer("/structural/nonTrivialDuplicates/0/waived"),
            Some(&json!(true))
        );
        Ok(())
    }
}
