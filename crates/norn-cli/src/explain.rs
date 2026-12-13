//! Native presentation of the shared checker explanation ABI.
use clap::Args;
use norn_ir::explain::{ExplainOptions, ExplainReport};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[path = "explain_semantic.rs"]
mod semantic;

#[derive(Debug, Args)]
pub(crate) struct ExplainArgs {
    /// Subject kind (`action`, `law`, `concept`, `outline`, `object`, `role`, `diagnostic`) or a dotted diagnostic code.
    pub(crate) kind: String,
    /// Subject identifier or diagnostic code (optional for `outline` or when `kind` is a dotted diagnostic code).
    pub(crate) id: Option<String>,
    /// A JSON artifact array or directory of artifact envelopes.
    #[arg(long)]
    pub(crate) defs: Option<PathBuf>,
    /// Installed base layer artifact JSON file, directory, or `std`/`foundation` (repeatable).
    #[arg(long)]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: crate::authoring::base_packs::FoundationArgs,
    /// Installed base, registry and tenant checker context.
    #[arg(long)]
    pub(crate) context: Option<PathBuf>,
    #[arg(long, value_parser = ["text", "json"], default_value = "text")]
    pub(crate) format: String,
    #[command(flatten)]
    pub(crate) translation: ExplainTranslation,
    #[command(flatten)]
    pub(crate) principal: ExplainPrincipalArgs,
    #[command(flatten)]
    pub(crate) resource: ExplainResourceArgs,
    /// Show the full `SHA-256` closure inventory, raw writer/read JSON, and uncapped details.
    #[arg(long)]
    pub(crate) verbose: bool,
}

#[derive(Debug, Args, Default)]
pub(crate) struct ExplainPrincipalArgs {
    /// Query read policy conditions, IFC markings, and declassification paths for `explain object <Type>`.
    #[arg(long)]
    pub(crate) who_can_read: bool,
    /// Concrete principal subject id for runtime read evaluation.
    #[arg(long)]
    pub(crate) principal: Option<String>,
    /// Concrete principal role (repeatable) for runtime read evaluation.
    #[arg(long)]
    pub(crate) role: Vec<String>,
    /// Optional JSON object of scope dimensions (`org`, `environment`, etc.) for concrete read evaluation.
    #[arg(long)]
    pub(crate) scope: Option<String>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct ExplainResourceArgs {
    /// Concrete resource id (or `<Type>/<id>` for `explain role`) for runtime read evaluation.
    #[arg(long)]
    pub(crate) resource: Option<String>,
    /// Optional JSON object of resource row attributes for runtime read evaluation.
    #[arg(long)]
    pub(crate) resource_values: Option<String>,
    /// Optional revision identifier recorded in concrete read decisions.
    #[arg(long)]
    pub(crate) revision: Option<String>,
}

#[derive(Debug, Args)]
pub(crate) struct ExplainTranslation {
    /// BCP 47 tag resolved by the supplied reviewed wording map.
    #[arg(long, requires = "wording")]
    pub(crate) locale: Option<String>,
    /// JSON array of typed, reviewed `StructuredRequirement` values.
    #[arg(long, requires = "locale")]
    pub(crate) wording: Option<PathBuf>,
}

const EXPLAIN_LIMIT: u64 = 8_388_608;

fn read(path: &Path) -> Result<String, String> {
    crate::cell::read_regular_file_bounded(path, EXPLAIN_LIMIT, "8 MiB explain input limit")
}

fn definitions(path: &Path) -> Result<String, String> {
    crate::cell::read_file_or_json_dir_bounded(path, EXPLAIN_LIMIT, "8 MiB explain input limit")
}

/// The JSON and text forms share one report; unknown proof status is explicit.
pub(crate) fn execute(args: &ExplainArgs) -> Result<(String, bool), String> {
    if args.kind == "diagnostic" {
        let code = args.id.as_deref().ok_or_else(|| {
            "missing diagnostic code: usage `norn explain diagnostic <CODE>`".to_owned()
        })?;
        return crate::explain_support::execute_diagnostic(code, &args.format);
    }
    if args.id.is_none() && crate::explain_support::looks_like_diagnostic_code(&args.kind) {
        return crate::explain_support::execute_diagnostic(&args.kind, &args.format);
    }
    if !matches!(
        args.kind.as_str(),
        "action" | "law" | "concept" | "outline" | "object" | "role"
    ) {
        return Err(format!(
            "invalid explain kind `{}`: expected action, law, concept, outline, object, role, diagnostic, or a dotted diagnostic code",
            args.kind
        ));
    }
    let defs_path = args
        .defs
        .as_deref()
        .ok_or_else(|| format!("--defs <PATH> is required for `norn explain {}`", args.kind))?;
    let artifacts = definitions(defs_path)?;
    let effective_base = crate::authoring::base_packs::expand_foundation_base(
        args.foundation.foundation,
        &args.base,
    );
    let context = crate::explain_support::build_context_json(
        args.context.as_deref(),
        &effective_base,
        read,
        definitions,
    )?;
    if let Some(result) = semantic::try_execute(args, &artifacts, &context)? {
        return Ok(result);
    }
    let id = args.id.as_deref().ok_or_else(|| {
        format!(
            "missing target id: usage `norn explain {} <ID> --defs <PATH>`",
            args.kind
        )
    })?;
    let options = ExplainOptions {
        locale: args.translation.locale.clone(),
        requirements: args
            .translation
            .wording
            .as_deref()
            .map(read)
            .transpose()?
            .map(|text| serde_json::from_str(&text))
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_default(),
    };
    let options = serde_json::to_string(&options).map_err(|error| error.to_string())?;
    let output = crate::cache::report(
        "checker_explain",
        || Some((cache_key(&artifacts, &context, &options)?, &args.kind, id)),
        || {
            norn_checker_wasm::explain_artifact_set_json(
                &artifacts, &context, &args.kind, id, &options,
            )
            .map_err(|error| error.to_string())
        },
    )?;
    let value: serde_json::Value =
        serde_json::from_str(&output).map_err(|error| error.to_string())?;
    let admitted = value.get("admitted").and_then(serde_json::Value::as_bool) == Some(true);
    if args.format == "json" {
        return Ok((output, admitted));
    }
    if !admitted {
        return Ok((diagnostic_text(&value), false));
    }
    let report: ExplainReport =
        serde_json::from_value(value.get("report").ok_or("missing explain report")?.clone())
            .map_err(|error| error.to_string())?;
    let law_honesty = crate::explain_support::load_law_honesty(&artifacts, &context)?;
    Ok((render(&report, &law_honesty, args.verbose), true))
}

fn cache_key(artifacts: &str, context: &str, options: &str) -> Option<(String, String, String)> {
    use crate::cache::json_key;
    if artifacts
        .len()
        .saturating_add(context.len())
        .saturating_add(options.len())
        > EXPLAIN_LIMIT.try_into().ok()?
    {
        return None;
    }
    Some((json_key(artifacts)?, json_key(context)?, json_key(options)?))
}

fn diagnostic_text(value: &serde_json::Value) -> String {
    let Some(diagnostics) = value
        .get("diagnostics")
        .and_then(serde_json::Value::as_array)
    else {
        return "explanation refused".into();
    };
    diagnostics
        .iter()
        .map(|diagnostic| {
            let text = |key| {
                diagnostic
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
            };
            let location = diagnostic
                .pointer("/span/pointer")
                .and_then(serde_json::Value::as_str)
                .map_or_else(String::new, |pointer| format!("\n  at {pointer}"));
            let witness = diagnostic
                .get("witness")
                .filter(|value| !value.is_null())
                .map_or_else(String::new, |value| {
                    format!("\n  witness: {}", crate::cell_render::format_witness(value))
                });
            let advice = if text("fix").is_empty() {
                format!("no automatic fix: {}", text("no_fix"))
            } else {
                format!("fix: {}", text("fix"))
            };
            format!(
                "{}: {}{location}{witness}\n  {advice}",
                text("code"),
                text("message")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_verbose(
    report: &ExplainReport,
    law_honesty: &BTreeMap<(String, String), crate::explain_support::LawHonestyEntry>,
) -> String {
    let mut lines = vec![
        format!(
            "{}@{} {}",
            report.target.artifact_id,
            report.target.version,
            report.target.member.id()
        ),
        "Closure: conservative whole-set invalidation inventory".into(),
    ];
    for declaration in &report.closure.artifacts {
        lines.push(format!(
            "  {}@{} {}",
            declaration.artifact_id, declaration.version, declaration.sha256
        ));
    }
    lines.push(format!(
        "Scope: {}",
        serde_json::to_string(&report.scope).unwrap_or_else(|error| error.to_string())
    ));
    for writer in &report.writers {
        lines.push(format!("Writer: {}", writer.to_json()));
    }
    for read in &report.reads {
        lines.push(format!(
            "Read: {}",
            serde_json::to_string(read).unwrap_or_else(|error| error.to_string())
        ));
    }
    lines.push(format!(
        "Reads: {} declared slice entries; direct effects: {}",
        report.reads.len(),
        report.direct_effects.len()
    ));
    for effect in &report.direct_effects {
        lines.push(format!(
            "  {} -> {}",
            effect.writer.member.id(),
            effect.target.member.id()
        ));
    }
    for interpretation in &report.interpretations {
        lines.push(format!(
            "Interpretation {}@{}: {}@{} -> {}@{}; law transport unknown",
            interpretation.declaration.artifact_id,
            interpretation.declaration.version,
            interpretation.link.from_pack.pack_id,
            interpretation.link.from_pack.version,
            interpretation.link.to_pack.pack_id,
            interpretation.link.to_pack.version
        ));
        for edge in &interpretation.link.correspondences {
            lines.push(format!(
                "  {} -> {}",
                edge.from_term_id,
                edge.to_term_ids.join(", ")
            ));
        }
    }
    for law in &report.laws {
        let key = (law.declaration.artifact_id.clone(), law.law.id.clone());
        let honesty = law_honesty.get(&key);
        crate::explain_support::render_law_entry(&mut lines, law, honesty, true);
    }
    lines.join("\n")
}

fn render(
    report: &ExplainReport,
    law_honesty: &BTreeMap<(String, String), crate::explain_support::LawHonestyEntry>,
    verbose: bool,
) -> String {
    if verbose {
        render_verbose(report, law_honesty)
    } else {
        crate::explain_support::render_compact(report, law_honesty)
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "CLI conformance fixtures"
)]
mod tests {
    use super::*;
    use clap::Parser;
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn oracle_semantic_outline_role_and_who_can_read_match_runtime_decisions() {
        crate::test_support::assert_hegel(16, |tc| {
            let dir = tempfile::tempdir().unwrap();
            let sc = serde_json::json!({"orgId":"org_demo","environmentId":"dev"});
            let pool = serde_json::json!([
                {"artifactId":"hr.markings.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Markings","namespace":"hr","payload":{"entityVersion":"2.0","markings":[{"id":"pii.staff","label":"Staff PII","severity":"high","category":"pii","mask":{"kind":"redacted"}}]},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"},
                {"artifactId":"hr.CashTillShift.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Shift","namespace":"hr","payload":{"entityVersion":"2.0","objectType":{"name":"hr.CashTillShift","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"cashier_id","type":{"kind":"text"},"markings":["pii.staff"]},{"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]},"default":"open"}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"transitions":[{"id":"close","from":["open"],"to":"closed"}]}]}},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"},
                {"artifactId":"hr.till.access.policy","dependencies":[],"irVersion":"0.1","kind":"policy","lifecycle":"active","name":"Access","namespace":"hr","payload":{"accessVersion":"0.1","policyId":"hr.till.access","rules":[{"ruleId":"mgr_read","actions":["norn.read"],"resourceType":"hr.CashTillShift","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["store_manager"]}}]},{"ruleId":"own_read","actions":["norn.read"],"resourceType":"hr.CashTillShift","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cashier"]}},{"resource":{"name":"cashier_id","op":"eq","value":{"principalAttribute":"id"}}}]},{"ruleId":"reveal_staff","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["store_manager"]}},{"marking":{"anyOf":["pii.staff"]}}]}]},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"}
            ]);
            let defs_p = dir.path().join("defs.json");
            std::fs::write(&defs_p, pool.to_string()).unwrap();
            let defs = format!("--defs {} --format", defs_p.display());
            let run = |argv: &str| {
                let argv = argv.replace("--defs", &defs);
                let parsed = crate::Cli::try_parse_from(argv.split(' ')).unwrap().command;
                let crate::Command::Explain(args) = parsed else {
                    panic!("{argv}")
                };
                let (out, ok) = execute(&args).unwrap();
                (
                    serde_json::from_str(&out).unwrap_or(serde_json::Value::String(out)),
                    ok,
                )
            };
            let (ov, ok) = run("norn explain outline --defs json");
            let outlined = [
                &ov["objects"][0]["name"],
                &ov["lifecycles"][0]["property"],
                &ov["markings"][0]["id"],
            ];
            assert!(
                ok && ov["format"] == "norn/explain-outline@1"
                    && outlined == ["hr.CashTillShift", "status", "pii.staff"]
            );
            let text = run("norn explain outline --defs text").0.to_string();
            assert!(text.contains("hr.CashTillShift") && text.contains("pii.staff"));
            let arts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(pool).unwrap();
            let (reads, _) = norn_api::declared_reads::compile_and_lineage(&arts).unwrap();
            let smap = BTreeMap::from([
                ("org".into(), "org_demo".into()),
                ("environment".into(), "dev".into()),
            ]);
            let principal = tc.draw(gs::from_regex("user:[a-z]{1,8}"));
            let role = tc.draw(gs::sampled_from(vec!["cashier", "store_manager"]));
            let owner = tc.draw(gs::sampled_from(vec![
                principal.clone(),
                format!("{principal}x"),
            ]));
            let values = serde_json::json!({ "cashier_id": owner }).to_string();
            let query = format!(
                "--principal {principal} --role {role} --resource shift-1 --resource-values {values}"
            );
            let (v, ok) = run(&format!(
                "norn explain object hr.CashTillShift --who-can-read --defs json {query} --revision rev-1"
            ));
            let rv = norn_ir::RuntimeValue::from_json_text(&values).unwrap();
            let rt = reads.evaluate_query(&norn_api::declared_reads::ConcreteReadQuery {
                principal: &principal,
                roles: &[role.to_owned()],
                object_type: "hr.CashTillShift",
                resource_id: Some("shift-1"),
                resource_values: rv.as_object(),
                scope: Some(&smap),
            });
            let want = role == "store_manager" || owner == principal;
            assert!(ok && v["declassificationPaths"][0]["action"] == "norn.reveal");
            assert_eq!(
                [
                    &v["decision"]["directReadAllowed"],
                    &serde_json::json!(rt.direct_read.is_allowed())
                ],
                [&serde_json::json!(want); 2]
            );
            let (rv, ok) = run(
                "norn explain role store_manager --defs json --resource hr.CashTillShift/shift-1",
            );
            let readable = (
                &rv["readableTypes"][0]["resourceType"],
                &rv["decision"]["directReadAllowed"],
            );
            assert!(
                ok && readable
                    == (
                        &serde_json::json!("hr.CashTillShift"),
                        &serde_json::json!(true)
                    )
            );
            let (bad, ok_bad) =
                run("norn explain role store_manager --defs json --resource hr.Typo/1");
            assert!(!ok_bad && bad["admitted"] == false);
            let (rt, ok_rt) = run("norn explain role cashier --defs text");
            let rt = rt.as_str().unwrap_or_default();
            assert!(ok_rt && rt.contains("Role cashier") && rt.contains("hr.CashTillShift"));
            Ok(())
        });
    }
}
