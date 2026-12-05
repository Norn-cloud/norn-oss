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
        assert!(admitted, "expected crm.ir.json to admit: {report_json}");

        let report: Value = serde_json::from_str(&report_json)?;
        assert_eq!(
            report.get("format").and_then(Value::as_str),
            Some(norn_checker_wasm::CHECK_FORMAT)
        );
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
        assert!(report.get("receipt").is_some_and(Value::is_object));
        assert!(
            report
                .get("receiptSha256")
                .and_then(Value::as_str)
                .is_some()
        );

        let red_team = report
            .get("redTeam")
            .and_then(Value::as_object)
            .ok_or("admitted norn check --artifacts output must include redTeam")?;
        assert!(red_team.get("evaluationErrors").is_none());
        assert!(red_team.get("decodeErrors").is_none());
        assert!(
            red_team
                .get("scopeConfinement")
                .is_some_and(Value::is_array)
        );
        assert!(
            red_team
                .get("unauthenticatedSettlements")
                .is_some_and(Value::is_array)
        );
        assert!(
            red_team
                .get("selfRatifiableTransitions")
                .is_some_and(Value::is_array)
        );
        let unconstrained = red_team
            .get("unconstrainedWrites")
            .and_then(Value::as_array)
            .ok_or("missing redTeam.unconstrainedWrites")?;
        assert!(
            unconstrained.contains(&json!({
                "actionId": "crm.contact.upsert",
                "objectType": "crm.Contact",
                "property": "email",
            })),
            "expected crm.Contact.email unconstrained write finding, got: {red_team:?}"
        );
        let obligations = report
            .get("obligations")
            .and_then(Value::as_object)
            .ok_or("admitted norn check --artifacts output must include obligations")?;
        assert_eq!(
            obligations.get("format").and_then(Value::as_str),
            Some(norn_checker_wasm::OBLIGATIONS_SUMMARY_FORMAT)
        );
        assert_eq!(
            obligations.get("status").and_then(Value::as_str),
            Some("generated_unproved")
        );
        assert!(
            obligations
                .get("totalGoals")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0),
            "expected lifecycle obligations for crm.ir.json, got: {obligations:?}"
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
            "advisory red-team findings must not fail exit code: stdout={} stderr={}",
            checked.stdout, checked.stderr
        );

        let report: Value = serde_json::from_str(&checked.stdout)?;
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
        let unconstrained = report
            .pointer("/redTeam/unconstrainedWrites")
            .and_then(Value::as_array)
            .ok_or(
                "admitted norn check --source output must include redTeam.unconstrainedWrites",
            )?;
        assert!(
            unconstrained.contains(&json!({
                "actionId": "crm.contact.upsert",
                "objectType": "crm.Contact",
                "property": "email",
            })),
            "expected crm.Contact.email unconstrained write finding, got: {report}"
        );
        assert_eq!(
            report
                .pointer("/obligations/status")
                .and_then(Value::as_str),
            Some("generated_unproved")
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
        let advisory = crate::run_check_args(&strict_check_args(
            bare.clone(),
            Some("org_demo"),
            Some("dev"),
            false,
            ts_root.clone(),
        ));
        assert_eq!(
            advisory.exit_code, 0,
            "advisory check failed: {}",
            advisory.stderr
        );
        let adv_json: Value = serde_json::from_str(&advisory.stdout)?;
        assert_eq!(
            adv_json.pointer("/anchoring/count").and_then(Value::as_u64),
            Some(1)
        );
        let adv_text = crate::check_render::render(
            &advisory.stdout,
            crate::check_render::CheckFormat::Text,
            None,
        );
        assert!(
            adv_text.contains("anchoring: 1 finding (anchoring.domain.unanchored_object 1)"),
            "{adv_text}"
        );

        let strict = crate::run_check_args(&strict_check_args(
            bare,
            Some("org_demo"),
            Some("dev"),
            true,
            ts_root.clone(),
        ));
        assert_eq!(
            strict.exit_code, 1,
            "strict anchoring must refuse: {}",
            strict.stdout
        );
        let strict_json: Value = serde_json::from_str(&strict.stdout)?;
        assert_eq!(
            strict_json.get("admitted").and_then(Value::as_bool),
            Some(false)
        );
        assert_eq!(strict_json.get("receipt"), Some(&Value::Null));
        assert_eq!(strict_json.get("receiptSha256"), Some(&Value::Null));
        assert_eq!(
            strict_json
                .pointer("/diagnostics/diagnostics/0/code")
                .and_then(Value::as_str),
            Some("anchoring.domain.unanchored_object")
        );
        let rendered = crate::check_render::render(
            &strict.stdout,
            crate::check_render::CheckFormat::Text,
            None,
        );
        assert!(
            rendered.contains("REFUSED: 1 diagnostic (1 error)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("anchoring.domain.unanchored_object"),
            "{rendered}"
        );
        assert!(rendered.contains("  fix: "), "{rendered}");

        scratch.write(
            "norn.json",
            r#"{"sources":["src"],"scope":{"orgId":"org_demo","environmentId":"dev"},"strictAnchoring":true}"#,
        )?;
        let from_manifest = crate::run_check_args(&strict_check_args(
            scratch.0.clone(),
            None,
            None,
            false,
            ts_root,
        ));
        assert_eq!(
            from_manifest.exit_code, 1,
            "norn.json strictAnchoring must refuse: {}",
            from_manifest.stdout
        );
        Ok(())
    }
}
