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

    #[rustfmt::skip]
    #[test]
    fn oracle_real_command_parses_and_projects_the_shared_abi_in_both_formats() {
        let dir = tempfile::tempdir().unwrap();
        let (ent, law) = (include_str!("../../../fixtures/law-ir/entities.json"), include_str!("../../../fixtures/law-ir/laws.json"));
        let mut pool: Vec<serde_json::Value> = serde_json::from_str(ent).unwrap();
        pool.extend(serde_json::from_str::<Vec<serde_json::Value>>(law).unwrap());
        let write = |name: &str, body: &str| { let p = dir.path().join(name); std::fs::write(&p, body).unwrap(); p };
        let (all_p, base_p, defs_p, ctx_p) = (write("all.json", &serde_json::to_string(&pool).unwrap()), write("b.json", ent), write("d.json", law), dir.path().join("c.json"));
        let (all, b, d, c) = (all_p.to_str().unwrap(), base_p.to_str().unwrap(), defs_p.to_str().unwrap(), ctx_p.to_str().unwrap());
        let parse = |extra: &[&str]| { let crate::Command::Explain(args) = crate::Cli::try_parse_from([&["norn", "explain", "law", "erpnext.no_unpaid_ship"][..], extra].concat()).unwrap().command else { panic!("wrong command") }; args };
        for fmt in ["json", "text"] {
            let (text, admitted) = execute(&parse(&["--defs", all, "--format", fmt])).unwrap();
            assert!(admitted);
            if fmt == "json" {
                let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!((&v["format"], text.as_bytes(), &v["report"]["laws"][0]["proof"]), (&serde_json::json!("norn/explain@2"), norn_ir::canonical::canonical_json_of(&v).unwrap().as_slice(), &serde_json::json!("unknown")));
            } else {
                assert!(text.contains("proof structural") && text.contains("preservation") && text.contains("fixtures/law-ir/laws.source.ts"));
            }
        }
        for (raw_ctx, frag) in [(None, None), (Some("null"), Some("JSON object")), (Some(""), Some("JSON object")), (Some(r#"{"base": null}"#), Some("JSON array"))] {
            let mut argv = vec!["--defs", d, "--base", b, "--format", "json"];
            if let Some(raw) = raw_ctx { std::fs::write(&ctx_p, raw).unwrap(); argv.extend(["--context", c]); }
            let args = parse(&argv);
            if let Some(frag) = frag { assert!(execute(&args).unwrap_err().contains(frag)); } else {
                let (out, admitted) = execute(&args).unwrap();
                let v: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert!(admitted && v["admitted"] == true && v["report"]["laws"][0]["law"]["id"] == "erpnext.no_unpaid_ship", "{out}");
            }
        }
    }

    #[rustfmt::skip]
    #[test]
    fn oracle_semantic_outline_role_and_who_can_read_match_runtime_decisions() {
        let dir = tempfile::tempdir().unwrap();
        let sc = serde_json::json!({"orgId":"org_demo","environmentId":"dev"});
        let pool = serde_json::json!([
            {"artifactId":"hr.markings.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Markings","namespace":"hr","payload":{"entityVersion":"2.0","markings":[{"id":"pii.staff","label":"Staff PII","severity":"high","category":"pii","mask":{"kind":"redacted"}}]},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"},
            {"artifactId":"hr.CashTillShift.entity","dependencies":[],"irVersion":"0.1","kind":"entity","lifecycle":"active","name":"Shift","namespace":"hr","payload":{"entityVersion":"2.0","objectType":{"name":"hr.CashTillShift","identity":[{"name":"primary","properties":["id"]}],"properties":[{"id":"id","type":{"kind":"text"}},{"id":"cashier_id","type":{"kind":"text"},"markings":["pii.staff"]},{"id":"status","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]},"default":"open"}],"lifecycles":[{"property":"status","initial":["open"],"terminal":["closed"],"transitions":[{"id":"close","from":["open"],"to":"closed"}]}]}},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"},
            {"artifactId":"hr.till.access.policy","dependencies":[],"irVersion":"0.1","kind":"policy","lifecycle":"active","name":"Access","namespace":"hr","payload":{"accessVersion":"0.1","policyId":"hr.till.access","rules":[{"ruleId":"mgr_read","actions":["norn.read"],"resourceType":"hr.CashTillShift","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["store_manager"]}}]},{"ruleId":"own_read","actions":["norn.read"],"resourceType":"hr.CashTillShift","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["cashier"]}},{"resource":{"name":"cashier_id","op":"eq","value":{"principalAttribute":"id"}}}]},{"ruleId":"reveal_staff","actions":["norn.reveal"],"resourceType":"norn.Marking","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["store_manager"]}},{"marking":{"anyOf":["pii.staff"]}}]}]},"provenance":{"source":"system","sourcePath":"test"},"scope":sc,"version":"1.0.0"}
        ]);
        let defs_p = dir.path().join("defs.json");
        std::fs::write(&defs_p, pool.to_string()).unwrap();
        let defs = defs_p.to_str().unwrap();
        let run = |argv: &[&str]| { let crate::Command::Explain(args) = crate::Cli::try_parse_from(argv).unwrap().command else { panic!("wrong") }; execute(&args).unwrap() };
        let (out_json, ok) = run(&["norn", "explain", "outline", "--defs", defs, "--format", "json"]);
        let ov: serde_json::Value = serde_json::from_str(&out_json).unwrap();
        assert!(ok && ov["format"] == "norn/explain-outline@1" && ov["objects"][0]["name"] == "hr.CashTillShift" && ov["lifecycles"][0]["property"] == "status" && ov["markings"][0]["id"] == "pii.staff");
        let (out_txt, ok_txt) = run(&["norn", "explain", "outline", "--defs", defs, "--format", "text"]);
        assert!(ok_txt && out_txt.contains("hr.CashTillShift") && out_txt.contains("pii.staff"));
        let arts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_value(pool).unwrap();
        let (reads, _) = norn_api::declared_reads::compile_and_lineage(&arts).unwrap();
        let smap = BTreeMap::from([("org".into(), "org_demo".into()), ("environment".into(), "dev".into())]);
        for (p, r, rj, want) in [("user:alice", "cashier", r#"{"cashier_id":"user:alice"}"#, true), ("user:alice", "cashier", r#"{"cashier_id":"user:bob"}"#, false), ("user:mgr", "store_manager", r#"{"cashier_id":"user:bob"}"#, true)] {
            let (raw, ok) = run(&["norn", "explain", "object", "hr.CashTillShift", "--who-can-read", "--defs", defs, "--format", "json", "--principal", p, "--role", r, "--resource", "shift-1", "--resource-values", rj, "--revision", "rev-1"]);
            let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
            let rv = norn_ir::RuntimeValue::from_json_text(rj).unwrap();
            let rt = reads.evaluate_query(&norn_api::declared_reads::ConcreteReadQuery { principal: p, roles: &[r.to_owned()], object_type: "hr.CashTillShift", resource_id: Some("shift-1"), resource_values: rv.as_object(), scope: Some(&smap) });
            assert!(ok && v["declassificationPaths"][0]["action"] == "norn.reveal" && v["decision"]["directReadAllowed"] == want && v["decision"]["directReadAllowed"] == rt.direct_read.is_allowed());
        }
        let (rr, ok) = run(&["norn", "explain", "role", "store_manager", "--defs", defs, "--format", "json", "--resource", "hr.CashTillShift/shift-1"]);
        let rv: serde_json::Value = serde_json::from_str(&rr).unwrap();
        assert!(ok && rv["readableTypes"][0]["resourceType"] == "hr.CashTillShift" && rv["decision"]["directReadAllowed"] == true);
        let (bad_rr, ok_bad) = run(&["norn", "explain", "role", "store_manager", "--defs", defs, "--format", "json", "--resource", "hr.Typo/1"]);
        let bad_v: serde_json::Value = serde_json::from_str(&bad_rr).unwrap();
        assert!(!ok_bad && bad_v["admitted"] == false);
        let (rt, ok_rt) = run(&["norn", "explain", "role", "cashier", "--defs", defs, "--format", "text"]);
        assert!(ok_rt && rt.contains("Role cashier") && rt.contains("hr.CashTillShift"));
    }
}
