//! Native presentation of the shared checker explanation ABI.
use clap::Args;
use norn_ir::explain::{ExplainOptions, ExplainReport};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Args)]
pub(crate) struct ExplainArgs {
    /// Subject kind (`action`, `law`, `concept`, `diagnostic`) or a dotted diagnostic code.
    pub(crate) kind: String,
    /// Subject identifier or diagnostic code (optional when `kind` is a dotted diagnostic code).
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
    /// Show the full `SHA-256` closure inventory, raw writer/read JSON, and uncapped details.
    #[arg(long)]
    pub(crate) verbose: bool,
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
    if !matches!(args.kind.as_str(), "action" | "law" | "concept") {
        return Err(format!(
            "invalid explain kind `{}`: expected action, law, concept, diagnostic, or a dotted diagnostic code",
            args.kind
        ));
    }
    let id = args.id.as_deref().ok_or_else(|| {
        format!(
            "missing target id: usage `norn explain {} <ID> --defs <PATH>`",
            args.kind
        )
    })?;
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

    #[test]
    fn real_command_parses_and_projects_the_shared_abi_in_both_formats() {
        let dir = tempfile::tempdir().unwrap();
        let ent = include_str!("../../../fixtures/law-ir/entities.json");
        let law = include_str!("../../../fixtures/law-ir/laws.json");
        let mut pool: Vec<serde_json::Value> = serde_json::from_str(ent).unwrap();
        pool.extend(serde_json::from_str::<Vec<serde_json::Value>>(law).unwrap());
        let write = |name: &str, body: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        let all_p = write("all.json", &serde_json::to_string(&pool).unwrap());
        let base_p = write("b.json", ent);
        let defs_p = write("d.json", law);
        let ctx_p = dir.path().join("c.json");
        let (all, b, d, c) = (
            all_p.to_str().unwrap(),
            base_p.to_str().unwrap(),
            defs_p.to_str().unwrap(),
            ctx_p.to_str().unwrap(),
        );
        let parse = |argv: &[&str]| match crate::Cli::try_parse_from(argv).unwrap().command {
            crate::Command::Explain(args) => args,
            _ => panic!("wrong command"),
        };
        for fmt in ["json", "text"] {
            let args = parse(&[
                "norn",
                "explain",
                "law",
                "erpnext.no_unpaid_ship",
                "--defs",
                all,
                "--format",
                fmt,
            ]);
            let (text, admitted) = execute(&args).unwrap();
            assert!(admitted);
            if fmt == "json" {
                let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                assert_eq!(v["format"], "norn/explain@2");
                assert_eq!(
                    text.as_bytes(),
                    norn_ir::canonical::canonical_json_of(&v).unwrap()
                );
                assert_eq!(v["report"]["laws"][0]["proof"], "unknown");
            } else {
                assert!(text.contains("proof structural") && text.contains("preservation"));
                assert!(text.contains("fixtures/law-ir/laws.source.ts"));
            }
        }
        for (raw_ctx, frag) in [
            (None, None),
            (Some("null"), Some("JSON object")),
            (Some(""), Some("JSON object")),
            (Some(r#"{"base": null}"#), Some("JSON array")),
        ] {
            let mut argv = vec![
                "norn",
                "explain",
                "law",
                "erpnext.no_unpaid_ship",
                "--defs",
                d,
                "--base",
                b,
                "--format",
                "json",
            ];
            if let Some(raw) = raw_ctx {
                std::fs::write(&ctx_p, raw).unwrap();
                argv.extend(["--context", c]);
            }
            let args = parse(&argv);
            if let Some(frag) = frag {
                assert!(execute(&args).unwrap_err().contains(frag));
            } else {
                let (out, admitted) = execute(&args).unwrap();
                assert!(admitted, "{out}");
                let v: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert_eq!(v["admitted"], true);
                assert_eq!(
                    v["report"]["laws"][0]["law"]["id"],
                    "erpnext.no_unpaid_ship"
                );
            }
        }
    }
}
