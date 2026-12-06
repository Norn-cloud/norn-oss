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
    let verification = norn_api::kernel_set::scope_reports(&artifacts, &base, &registry);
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
    if let Some(object) = value.as_object_mut() {
        if let [scope] = verification.as_slice()
            && let Some(checks) = scope.get("checks").and_then(Value::as_object)
        {
            object.extend(checks.clone());
        } else {
            for (name, report) in [
                (
                    "redTeam",
                    norn_checker_wasm::analyze_red_team_json(artifacts_json),
                ),
                (
                    "structural",
                    norn_checker_wasm::analyze_structural_with_context_json(
                        artifacts_json,
                        context_json,
                    ),
                ),
                (
                    "anchoring",
                    norn_checker_wasm::analyze_anchoring_json(artifacts_json, context_json),
                ),
                (
                    "ontologyLint",
                    norn_checker_wasm::analyze_ontology_lint_json(artifacts_json, context_json),
                ),
            ] {
                let report = report.map_err(|e| e.to_string())?;
                object.insert(
                    name.into(),
                    serde_json::from_str(&report).map_err(|e| e.to_string())?,
                );
            }
        }
        object.insert("obligations".into(), obligations);
        object.insert("verification".into(), Value::Array(verification));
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
}
