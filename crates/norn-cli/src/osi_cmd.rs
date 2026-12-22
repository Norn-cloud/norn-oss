use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand, ValueEnum};
use norn_ir::osi::OssieBundle;
use norn_ir::ossie_v030::{OssieNote, OssieNoteKind};
use serde_json::Value;

mod reader;
mod scaffold_v2;

use crate::authoring::{
    self, AuthoringFailure, CommandOutput, ExplicitScope, InvocationBudget, TrustedDir,
    base_packs::{BasePackScope, FoundationArgs},
    write_file_atomic,
};
use crate::cell::{read_file_or_json_dir_bounded, read_regular_file_bounded};

const MAX_OSI_INPUT_BYTES: u64 = 16 * 1024 * 1024;

#[doc = " Target specification layout for `norn osi export`."]
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum OsiSpec {
    #[doc = " OSI 0.1.1 (`version: \"0.1.1\"`, `semantic_model: [...]`)."]
    #[value(name = "osi-0.1.1")]
    Osi011,
    #[doc = " Apache Ossie 0.2.0 flat format (`version: \"0.2.0\"`, root `name` and `datasets`)."]
    #[value(name = "ossie-0.2.0")]
    Ossie020,
}

#[doc = " Output serialization format for `norn osi export`."]
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum OsiOutputFormat {
    #[doc = " YAML serialization."]
    Yaml,
    #[doc = " JSON serialization."]
    Json,
}

#[doc = " Top-level `norn osi` command arguments."]
#[derive(Debug, Args)]
pub(crate) struct OsiArgs {
    #[command(subcommand)]
    pub(crate) command: OsiCommand,
}

impl OsiArgs {
    pub(crate) fn wants_json(&self) -> bool {
        match &self.command {
            OsiCommand::Export(args) => args.format == OsiOutputFormat::Json,
            OsiCommand::Import(_) => true,
            OsiCommand::Scaffold(args) => {
                args.json || (args.binding_out.is_none() && args.draft_out.is_none())
            }
        }
    }
}

#[doc = " Subcommands under `norn osi`."]
#[derive(Debug, Subcommand)]
pub(crate) enum OsiCommand {
    #[doc = " Compile/check Norn source or IR artifacts and export OSI 0.1.1 or Apache Ossie 0.2.0 YAML/JSON."]
    Export(OsiExportArgs),
    #[doc = " Ingest an Ossie/OSI YAML or JSON document with an explicit `OntologyBinding` JSON and emit checked `MetricIR`."]
    Import(OsiImportArgs),
    #[doc = " Scaffold a `SuggestedNotAdmitted` `OntologyBinding` JSON and `@norn/authoring/v2` draft from an Ossie/OSI model."]
    Scaffold(OsiScaffoldArgs),
}

#[doc = " Arguments for `norn osi export`."]
#[derive(Debug, Args)]
pub(crate) struct OsiExportArgs {
    #[doc = " `TypeScript` (`.ts`, `.tsx`) authoring file or directory to compile and check."]
    #[arg(
        long,
        conflicts_with = "artifacts",
        required_unless_present = "artifacts"
    )]
    pub(crate) source: Option<PathBuf>,
    #[doc = " JSON artifact file or directory of `*.json` artifact envelopes."]
    #[arg(long, conflicts_with = "source", required_unless_present = "source")]
    pub(crate) artifacts: Option<PathBuf>,
    #[doc = " Optional JSON file containing one `MetricDefinition` or an array of `MetricDefinition`s."]
    #[arg(long)]
    pub(crate) metrics: Option<PathBuf>,
    #[doc = " Semantic model name for the exported document."]
    #[arg(long, default_value = "norn_model")]
    pub(crate) name: String,
    #[doc = " Target specification layout (`ossie-0.2.0` or `osi-0.1.1`)."]
    #[arg(long, value_enum, default_value = "ossie-0.2.0")]
    pub(crate) spec: OsiSpec,
    #[doc = " Serialization format (`yaml` or `json`)."]
    #[arg(long, value_enum, default_value = "yaml")]
    pub(crate) format: OsiOutputFormat,
    #[doc = " Write the exported document to this file instead of stdout."]
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[doc = " Repeatable base pack path merged into `context.base`."]
    #[arg(long)]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: FoundationArgs,
    #[doc = " Optional checker context JSON file."]
    #[arg(long)]
    pub(crate) context: Option<PathBuf>,
    #[doc = " Explicit organization scope (`scope.orgId`; pair with `--env`)."]
    #[arg(long, requires = "env")]
    pub(crate) org: Option<String>,
    #[doc = " Explicit environment scope (`scope.environmentId`; pair with `--org`)."]
    #[arg(long, requires = "org")]
    pub(crate) env: Option<String>,
}

#[doc = " Arguments for `norn osi import`."]
#[derive(Debug, Args)]
pub(crate) struct OsiImportArgs {
    #[doc = " External OSI 0.1.1 or Apache Ossie 0.2.0 YAML/JSON file, or 3-file Ossie bundle directory."]
    pub(crate) input: PathBuf,
    #[doc = " Explicit `OntologyBinding` JSON file."]
    #[arg(long)]
    pub(crate) binding: PathBuf,
    #[doc = " `TypeScript` (`.ts`, `.tsx`) authoring file or directory providing the target ontology."]
    #[arg(
        long,
        conflicts_with = "artifacts",
        required_unless_present = "artifacts"
    )]
    pub(crate) source: Option<PathBuf>,
    #[doc = " JSON artifact file or directory providing the target ontology."]
    #[arg(long, conflicts_with = "source", required_unless_present = "source")]
    pub(crate) artifacts: Option<PathBuf>,
    #[doc = " Repeatable base pack path merged into `context.base`."]
    #[arg(long)]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: FoundationArgs,
    #[doc = " Optional checker context JSON file."]
    #[arg(long)]
    pub(crate) context: Option<PathBuf>,
    #[doc = " Explicit organization scope (`scope.orgId`; pair with `--env`)."]
    #[arg(long, requires = "env")]
    pub(crate) org: Option<String>,
    #[doc = " Explicit environment scope (`scope.environmentId`; pair with `--org`)."]
    #[arg(long, requires = "org")]
    pub(crate) env: Option<String>,
    #[doc = " Write the checked `MetricIR` JSON to this file instead of stdout."]
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[doc = " Print the full structured import report envelope."]
    #[arg(long)]
    pub(crate) json: bool,
}

#[doc = " Arguments for `norn osi scaffold`."]
#[derive(Debug, Args)]
pub(crate) struct OsiScaffoldArgs {
    #[doc = " External OSI 0.1.1 or Apache Ossie 0.2.0 YAML/JSON file, or 3-file Ossie bundle directory."]
    pub(crate) input: PathBuf,
    #[doc = " Target Norn namespace for lifted `@norn/authoring/v2` entity drafts."]
    #[arg(long, default_value = "imported")]
    pub(crate) namespace: String,
    #[doc = " Optional existing Norn ontology (`.ts` source or JSON artifacts) to match against."]
    #[arg(long)]
    pub(crate) target: Option<PathBuf>,
    #[doc = " Repeatable base pack path merged into the target ontology for matching."]
    #[arg(long)]
    pub(crate) base: Vec<PathBuf>,
    #[command(flatten)]
    pub(crate) foundation: FoundationArgs,
    #[doc = " Explicit organization scope (`scope.orgId`; pair with `--env`) for compiling `.ts` targets."]
    #[arg(long, requires = "env")]
    pub(crate) org: Option<String>,
    #[doc = " Explicit environment scope (`scope.environmentId`; pair with `--org`) for compiling `.ts` targets."]
    #[arg(long, requires = "org")]
    pub(crate) env: Option<String>,
    #[doc = " Minimum brownfield ontology auto-match proposal score in `[0.0, 1.0]`."]
    #[arg(long, default_value = "0.4")]
    pub(crate) min_score: f64,
    #[doc = " Write the `SuggestedNotAdmitted` `OntologyBinding` JSON draft to this file."]
    #[arg(long)]
    pub(crate) binding_out: Option<PathBuf>,
    #[doc = " Write the `@norn/authoring/v2` `TypeScript` draft to this file."]
    #[arg(long)]
    pub(crate) draft_out: Option<PathBuf>,
    #[doc = " Print the full structured scaffold JSON report."]
    #[arg(long)]
    pub(crate) json: bool,
}

fn load_artifacts_file_or_dir(path: &Path) -> Result<String, String> {
    let text = read_file_or_json_dir_bounded(path, MAX_OSI_INPUT_BYTES, "16 MiB artifacts limit")?;
    let trimmed = text.trim();
    if trimmed.starts_with('[') {
        return Ok(trimmed.to_owned());
    }
    if trimmed.starts_with('{') {
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|error| format!("{}: invalid JSON: {error}", path.display()))?;
        if let Some(array) = value.get("artifacts").and_then(Value::as_array) {
            return serde_json::to_string(array)
                .map_err(|error| format!("{}: {error}", path.display()));
        }
        return Ok(format!("[{trimmed}]"));
    }
    Err(format!(
        "{}: expected a JSON artifact envelope object or array",
        path.display()
    ))
}

fn resolve_source_scope(
    path: &Path,
    org: Option<&str>,
    env: Option<&str>,
    budget: &mut InvocationBudget,
) -> Result<(String, String), String> {
    match (org, env) {
        (Some(o), Some(e)) => Ok((o.to_owned(), e.to_owned())),
        (Some(_), None) | (None, Some(_)) => {
            Err("--org and --env must be supplied together".to_owned())
        }
        (None, None) => {
            if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
                let dir = TrustedDir::open(path)?;
                if let Some(manifest) = authoring::read_norn_manifest_from_dir(&dir, budget)?
                    && let (Some(o), Some(e)) = (manifest.org_id, manifest.environment_id)
                {
                    return Ok((o, e));
                }
            }
            Err(
                "--org and --env are required when compiling --source without a norn.json scope"
                    .to_owned(),
            )
        }
    }
}

struct OntologyLoadArgs<'a> {
    source: Option<&'a Path>,
    artifacts: Option<&'a Path>,
    context: Option<&'a Path>,
    base: &'a [PathBuf],
    foundation: bool,
    org: Option<&'a str>,
    env: Option<&'a str>,
}

fn load_ontology_inputs(args: &OntologyLoadArgs<'_>) -> Result<(String, String), AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    let base_context = match args.context {
        Some(path) => read_regular_file_bounded(path, MAX_OSI_INPUT_BYTES, "16 MiB context limit")
            .map_err(AuthoringFailure::Io)?,
        None => "{}".to_owned(),
    };
    let effective_base = authoring::base_packs::expand_foundation_base(args.foundation, args.base);
    let scope = BasePackScope {
        scope: ExplicitScope {
            org: args.org,
            env: args.env,
        },
        forbid_unsafe_zen: false,
        tool_root: None,
        boundary_root: None,
    };
    let context_json = authoring::base_packs::merge_base_packs_into_context(
        &base_context,
        None,
        &[],
        &effective_base,
        &scope,
        &mut budget,
    )?;
    let raw_artifacts = if let Some(source_path) = args.source {
        let (org, env) = resolve_source_scope(source_path, args.org, args.env, &mut budget)
            .map_err(AuthoringFailure::Io)?;
        authoring::compile_source_to_json(source_path, &org, &env, false, None)?
    } else if let Some(artifacts_path) = args.artifacts {
        load_artifacts_file_or_dir(artifacts_path).map_err(AuthoringFailure::Io)?
    } else {
        "[]".to_owned()
    };
    let filtered =
        authoring::base_packs::strip_shadowed_v2_interface_stubs(&raw_artifacts, &context_json)
            .map_err(AuthoringFailure::Io)?;
    Ok((filtered, context_json))
}

fn is_ts_target(path: &Path) -> Result<bool, String> {
    let meta =
        fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{}: symlinks are refused", path.display()));
    }
    if meta.is_file() {
        let ext = path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        return Ok(matches!(ext.as_str(), "ts" | "tsx"));
    }
    if meta.is_dir() {
        if fs::symlink_metadata(path.join("norn.json")).is_ok_and(|m| m.is_file()) {
            return Ok(true);
        }
        for entry in fs::read_dir(path).map_err(|error| format!("{}: {error}", path.display()))? {
            let entry = entry.map_err(|error| error.to_string())?;
            let ext = entry
                .path()
                .extension()
                .and_then(std::ffi::OsStr::to_str)
                .unwrap_or_default()
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "ts" | "tsx") {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn execute_export(args: &OsiExportArgs) -> CommandOutput {
    let (artifacts_json, context_json) = match load_ontology_inputs(&OntologyLoadArgs {
        source: args.source.as_deref(),
        artifacts: args.artifacts.as_deref(),
        context: args.context.as_deref(),
        base: &args.base,
        foundation: args.foundation.foundation,
        org: args.org.as_deref(),
        env: args.env.as_deref(),
    }) {
        Ok(loaded) => loaded,
        Err(failure) => return failure.into_output(),
    };
    let metrics_text = match &args.metrics {
        Some(path) => {
            match read_regular_file_bounded(path, MAX_OSI_INPUT_BYTES, "16 MiB metrics limit") {
                Ok(text) => Some(text),
                Err(error) => return CommandOutput::usage_or_io_error(&error),
            }
        }
        None => None,
    };
    let raw = match norn_checker_wasm::osi::export_osi_json(
        &artifacts_json,
        &context_json,
        &args.name,
        metrics_text.as_deref(),
        args.spec == OsiSpec::Ossie020,
    ) {
        Ok(raw) => raw,
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        let pretty = serde_json::to_string_pretty(&parsed).unwrap_or(raw);
        return CommandOutput::refused(pretty);
    }
    let Some(document) = parsed.get("document") else {
        return CommandOutput::usage_or_io_error("export output lacked document payload");
    };
    let rendered = match args.format {
        OsiOutputFormat::Yaml => match yaml_serde::to_string(document) {
            Ok(yaml) => yaml,
            Err(error) => {
                return CommandOutput::usage_or_io_error(&format!(
                    "YAML serialization failed: {error}"
                ));
            }
        },
        OsiOutputFormat::Json => match serde_json::to_string_pretty(document) {
            Ok(mut json) => {
                json.push('\n');
                json
            }
            Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
        },
    };
    if let Some(out_path) = &args.out {
        match write_file_atomic(out_path, &rendered) {
            Ok(()) => CommandOutput::ok(String::new()),
            Err(error) => CommandOutput::usage_or_io_error(&error),
        }
    } else {
        CommandOutput::ok(rendered)
    }
}

fn serialize_osi_for_abi(document: &norn_ir::osi::MetricIR) -> Result<String, String> {
    match document.version {
        norn_ir::osi::OsiVersion::V011 => {
            serde_json::to_string(document).map_err(|error| error.to_string())
        }
        norn_ir::osi::OsiVersion::V020 => {
            let flat = norn_ir::osi::to_ossie_v020(document).map_err(|error| error.to_string())?;
            serde_json::to_string(&flat).map_err(|error| error.to_string())
        }
    }
}

fn with_notes(mut output: CommandOutput, notes: &[OssieNote]) -> CommandOutput {
    for note in notes {
        let kind = match note.kind {
            OssieNoteKind::Dropped => "dropped",
            OssieNoteKind::Changed => "changed",
        };
        if !output.stderr.is_empty() {
            output.stderr.push('\n');
        }
        let detail = sanitize_ts_comment(&note.detail);
        let pointer = sanitize_ts_comment(&note.pointer);
        let _written = write!(output.stderr, "{kind} {pointer}: {detail}");
    }
    output
}

fn execute_import(args: &OsiImportArgs) -> CommandOutput {
    let mut budget = InvocationBudget::new();
    match reader::parse_osi_path(&args.input, &mut budget) {
        Ok(bundle) => with_notes(import_bundle(args, &bundle), &bundle.notes),
        Err(error) => CommandOutput::usage_or_io_error(&error),
    }
}

fn import_bundle(args: &OsiImportArgs, bundle: &OssieBundle) -> CommandOutput {
    let osi_json = match serialize_osi_for_abi(&bundle.semantic_model) {
        Ok(json) => json,
        Err(error) => return CommandOutput::usage_or_io_error(&error),
    };
    let binding_raw =
        match read_regular_file_bounded(&args.binding, MAX_OSI_INPUT_BYTES, "16 MiB binding limit")
        {
            Ok(text) => text,
            Err(error) => return CommandOutput::usage_or_io_error(&error),
        };
    let (artifacts_json, context_json) = match load_ontology_inputs(&OntologyLoadArgs {
        source: args.source.as_deref(),
        artifacts: args.artifacts.as_deref(),
        context: args.context.as_deref(),
        base: &args.base,
        foundation: args.foundation.foundation,
        org: args.org.as_deref(),
        env: args.env.as_deref(),
    }) {
        Ok(loaded) => loaded,
        Err(failure) => return failure.into_output(),
    };
    let raw = match norn_checker_wasm::osi::import_osi_json(
        &artifacts_json,
        &context_json,
        &osi_json,
        &binding_raw,
    ) {
        Ok(raw) => raw,
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };
    let parsed: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        let pretty = serde_json::to_string_pretty(&parsed).unwrap_or(raw);
        return CommandOutput::refused(pretty);
    }
    let output_value = if args.json {
        &parsed
    } else {
        let Some(ir) = parsed.get("metricIr") else {
            return CommandOutput::usage_or_io_error("import output lacked metricIr");
        };
        ir
    };
    let rendered = match serde_json::to_string_pretty(output_value) {
        Ok(mut json) => {
            json.push('\n');
            json
        }
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };
    if let Some(out_path) = &args.out {
        match write_file_atomic(out_path, &rendered) {
            Ok(()) => CommandOutput::ok(String::new()),
            Err(error) => CommandOutput::usage_or_io_error(&error),
        }
    } else {
        CommandOutput::ok(rendered)
    }
}

fn sanitize_ts_comment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

fn prepend_governance_comments(
    typescript: &str,
    model_name: &str,
    placeholders: &[Value],
) -> String {
    let mut header = String::new();
    let safe_model_name = sanitize_ts_comment(model_name);
    let _written = writeln!(
        header,
        "// Scaffolded from OSI/Ossie model `{safe_model_name}` (status: suggested_not_admitted)."
    );
    let _written = writeln!(
        header,
        "// Review every lifted object, link, owner, additivity, and authorization policy before admission."
    );
    for item in placeholders {
        if let Some(metric) = item.get("metric").and_then(Value::as_str) {
            let safe_metric = sanitize_ts_comment(metric);
            let _written = writeln!(
                header,
                "// TODO governance placeholder for metric `{safe_metric}`: set owner (currently TODO_SET_OWNER), additivity, timeDimension, and authz."
            );
        } else if let Some(rel) = item.get("relationship").and_then(Value::as_str) {
            let safe_rel = sanitize_ts_comment(rel);
            let _written = writeln!(
                header,
                "// TODO link binding placeholder for relationship `{safe_rel}`: confirm forward to-one link id."
            );
        }
    }
    header.push_str(typescript);
    header
}

#[allow(
    clippy::too_many_lines,
    reason = "single CLI scaffold workflow combining brownfield matching, binding draft, and v2 TypeScript emission"
)]
fn scaffold_bundle(
    args: &OsiScaffoldArgs,
    bundle: &OssieBundle,
    notes: &[OssieNote],
) -> CommandOutput {
    let osi_json = match serialize_osi_for_abi(&bundle.semantic_model) {
        Ok(json) => json,
        Err(error) => return CommandOutput::usage_or_io_error(&error),
    };
    let target_ontology =
        if args.target.is_some() || !args.base.is_empty() || args.foundation.foundation {
            let (source, artifacts) = match args.target.as_deref() {
                Some(path) => match is_ts_target(path) {
                    Ok(true) => (Some(path), None),
                    Ok(false) => (None, Some(path)),
                    Err(error) => return CommandOutput::usage_or_io_error(&error),
                },
                None => (None, None),
            };
            match load_ontology_inputs(&OntologyLoadArgs {
                source,
                artifacts,
                context: None,
                base: &args.base,
                foundation: args.foundation.foundation,
                org: args.org.as_deref(),
                env: args.env.as_deref(),
            }) {
                Ok(loaded) => Some(loaded),
                Err(failure) => return failure.into_output(),
            }
        } else {
            None
        };

    let raw = match norn_checker_wasm::osi::scaffold_osi_json(
        &osi_json,
        &args.namespace,
        target_ontology.as_ref().map(|(a, _)| a.as_str()),
        target_ontology.as_ref().map(|(_, c)| c.as_str()),
        args.min_score,
    ) {
        Ok(raw) => raw,
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };
    let mut parsed: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        let pretty = serde_json::to_string_pretty(&parsed).unwrap_or(raw);
        return CommandOutput::refused(pretty);
    }

    let tables = match reader::tables_from_metric_ir(&bundle.semantic_model, &bundle.types) {
        Ok(tables) => tables,
        Err(error) => return CommandOutput::usage_or_io_error(&error),
    };
    let draft_typescript = match scaffold_v2::emit_v2_draft(&args.namespace, &tables) {
        Ok(ts) => ts,
        Err(error) => return CommandOutput::usage_or_io_error(&error),
    };
    let model_name = parsed
        .get("modelName")
        .and_then(Value::as_str)
        .unwrap_or("osi_model")
        .to_owned();
    let placeholders = parsed
        .get("governancePlaceholders")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let raw_ts = prepend_governance_comments(&draft_typescript, &model_name, &placeholders);
    let typescript = match norn_authoring::format_ts("/draft.ts", &raw_ts) {
        Ok(formatted) => formatted,
        Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
    };

    if let Some(obj) = parsed.as_object_mut() {
        obj.insert("typescript".to_owned(), Value::String(typescript.clone()));
        if !notes.is_empty() {
            match serde_json::to_value(notes) {
                Ok(value) => obj.insert("conversionNotes".to_owned(), value),
                Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
            };
        }
        if let Some(ontology) = &bundle.ontology {
            let concepts: Vec<Value> = ontology
                .ontology
                .iter()
                .map(|c| Value::String(c.concept.clone()))
                .collect();
            obj.insert("bundleOntologyConcepts".to_owned(), Value::Array(concepts));
        }
    }

    if let Some(binding_path) = &args.binding_out {
        let Some(binding_val) = parsed.get("binding") else {
            return CommandOutput::usage_or_io_error("scaffold output lacked binding draft");
        };
        let mut binding_json = match serde_json::to_string_pretty(binding_val) {
            Ok(json) => json,
            Err(error) => return CommandOutput::usage_or_io_error(&error.to_string()),
        };
        binding_json.push('\n');
        if let Err(error) = write_file_atomic(binding_path, &binding_json) {
            return CommandOutput::usage_or_io_error(&error);
        }
    }
    if let Some(draft_path) = &args.draft_out
        && let Err(error) = write_file_atomic(draft_path, &typescript)
    {
        return CommandOutput::usage_or_io_error(&error);
    }

    if args.json || (args.binding_out.is_none() && args.draft_out.is_none()) {
        match serde_json::to_string_pretty(&parsed) {
            Ok(mut pretty) => {
                pretty.push('\n');
                CommandOutput::ok(pretty)
            }
            Err(error) => CommandOutput::usage_or_io_error(&error.to_string()),
        }
    } else {
        CommandOutput::ok(String::new())
    }
}

fn execute_scaffold(args: &OsiScaffoldArgs) -> CommandOutput {
    let mut budget = InvocationBudget::new();
    let bundle = match reader::parse_osi_path(&args.input, &mut budget) {
        Ok(bundle) => bundle,
        Err(error) => return CommandOutput::usage_or_io_error(&error),
    };
    let mut notes = bundle.notes.clone();
    notes.extend(reader::draft_notes(&bundle.semantic_model, &bundle.types));
    with_notes(scaffold_bundle(args, &bundle, &notes), &notes)
}

pub(crate) fn execute(args: &OsiArgs) -> CommandOutput {
    match &args.command {
        OsiCommand::Export(export_args) => execute_export(export_args),
        OsiCommand::Import(import_args) => execute_import(import_args),
        OsiCommand::Scaffold(scaffold_args) => execute_scaffold(scaffold_args),
    }
}

#[cfg(test)]
#[path = "osi_cmd/ossie_v030_tests.rs"]
mod ossie_v030_tests;

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "CLI OSI tests"
)]
mod tests {
    use super::*;
    use crate::test_support::{TempWorkspace, repo_root};
    use serde_json::json;

    fn run_cli(args: &[&str]) -> CommandOutput {
        let cli = <crate::Cli as clap::Parser>::try_parse_from(args).expect("parse cli");
        crate::run(cli.command)
    }

    const SAMPLE_OSSIE_V020_YAML: &str = r#"version: "0.2.0"
name: retail_sales
description: Retail order and customer semantic model
datasets:
  - name: line
    source: warehouse.sales_invoice_item
    primary_key:
      - name
    fields:
      - name: name
        expression:
          dialects:
            - dialect: ANSI_SQL
              expression: name
      - name: invoice_id
        expression:
          dialects:
            - dialect: ANSI_SQL
              expression: invoice_id
      - name: weight
        expression:
          dialects:
            - dialect: ANSI_SQL
              expression: weight
  - name: invoice
    source: warehouse.sales_invoice
    primary_key:
      - name
    fields:
      - name: name
        expression:
          dialects:
            - dialect: ANSI_SQL
              expression: name
      - name: posting_date
        dimension:
          is_time: true
        expression:
          dialects:
            - dialect: ANSI_SQL
              expression: posting_date
relationships:
  - name: line_to_invoice
    from: line
    to: invoice
    from_columns:
      - invoice_id
    to_columns:
      - name
metrics:
  - name: erpnext.total_weight
    expression:
      dialects:
        - dialect: SNOWFLAKE
          expression: SUM(line.weight)
        - dialect: ANSI_SQL
          expression: SUM("line"."weight")
"#;

    fn admissible_metrics_ontology(ws: &TempWorkspace) -> PathBuf {
        let mut artifacts: Vec<Value> = serde_json::from_str(
            &fs::read_to_string(repo_root().join("fixtures/ir/metrics/ontology.json"))
                .expect("read ontology fixture"),
        )
        .expect("parse ontology fixture");
        for artifact in &mut artifacts {
            if artifact["artifactId"] == "erpnext.SalesInvoiceItem.entity.v2" {
                artifact["dependencies"] = json!([
                    {
                        "artifactId": "core.units",
                        "kind": "entity",
                        "version": "1.0.0",
                        "required": true
                    },
                    {
                        "artifactId": "units.physical.UnitDefinition.entity",
                        "kind": "entity",
                        "version": "0.1.0",
                        "required": true
                    }
                ]);
            }
        }
        let core_units: Value = serde_json::from_str(
            &fs::read_to_string(repo_root().join("registry/core/artifacts/core.units.json"))
                .expect("read core.units"),
        )
        .expect("parse core.units");
        let physical_units: Value = serde_json::from_str(
            &fs::read_to_string(repo_root().join(
                "registry/packs/compute-units/artifacts/units.physical.UnitDefinition.entity.json",
            ))
            .expect("read physical units"),
        )
        .expect("parse physical units");
        artifacts.push(core_units);
        artifacts.push(physical_units);
        ws.write(
            "ontology.json",
            &serde_json::to_string(&artifacts).expect("serialize ontology"),
        )
        .expect("write ontology")
    }

    #[test]
    fn osi_export_yaml_and_json_strip_x_norn() {
        let ws = TempWorkspace::new("osi-export").expect("workspace");
        let ontology = admissible_metrics_ontology(&ws);
        let metric = repo_root().join("fixtures/ir/metrics/net-sales.definition.json");
        let yaml_out = ws.path().join("exported.yaml");
        let json_out = ws.path().join("exported.json");

        let export_yaml = run_cli(&[
            "norn",
            "osi",
            "export",
            "--artifacts",
            ontology.to_str().expect("ontology path"),
            "--metrics",
            metric.to_str().expect("metric path"),
            "--name",
            "sales_model",
            "--spec",
            "ossie-0.2.0",
            "--format",
            "yaml",
            "--out",
            yaml_out.to_str().expect("yaml out"),
        ]);
        assert_eq!(export_yaml.exit_code, 0, "{}", export_yaml.stderr);
        let yaml_text = fs::read_to_string(&yaml_out).expect("read yaml");
        assert!(!yaml_text.contains("x-norn"));
        let yaml_val = reader::parse_yaml_or_json(&yaml_text).expect("parse exported yaml");
        assert_eq!(yaml_val["version"], "0.2.0");
        assert_eq!(yaml_val["name"], "sales_model");
        assert!(yaml_val.get("semantic_model").is_none());

        let export_011 = run_cli(&[
            "norn",
            "osi",
            "export",
            "--artifacts",
            ontology.to_str().expect("ontology path"),
            "--metrics",
            metric.to_str().expect("metric path"),
            "--name",
            "sales_model",
            "--spec",
            "osi-0.1.1",
            "--format",
            "json",
            "--out",
            json_out.to_str().expect("json out"),
        ]);
        assert_eq!(export_011.exit_code, 0, "{}", export_011.stderr);
        let json_text = fs::read_to_string(&json_out).expect("read json");
        assert!(!json_text.contains("x-norn"));
        let json_val: Value = serde_json::from_str(&json_text).expect("parse exported json");
        assert_eq!(json_val["version"], "0.1.1");
        assert!(json_val["semantic_model"].is_array());
    }

    #[test]
    fn osi_import_ossie_020_with_explicit_binding() {
        let ws = TempWorkspace::new("osi-import").expect("workspace");
        let ontology = admissible_metrics_ontology(&ws);
        let model_path = ws
            .write("retail.yaml", SAMPLE_OSSIE_V020_YAML)
            .expect("write model");
        let binding = json!({
            "datasets": {
                "line": "erpnext.SalesInvoiceItem",
                "invoice": "erpnext.SalesInvoice"
            },
            "fields": {
                "line.weight": { "property": "weight" }
            },
            "links": {
                "line_to_invoice": "parent_sales_invoice"
            },
            "policies": {
                "erpnext.total_weight": {
                    "irVersion": "0.1",
                    "additivity": { "kind": "additive" },
                    "timeDimension": {
                        "links": ["parent_sales_invoice"],
                        "property": "posting_date"
                    },
                    "owner": "finance",
                    "certified": true
                }
            }
        });
        let binding_path = ws
            .write(
                "binding.json",
                &serde_json::to_string_pretty(&binding).expect("binding json"),
            )
            .expect("write binding");
        let import_out = run_cli(&[
            "norn",
            "osi",
            "import",
            model_path.to_str().expect("model path"),
            "--binding",
            binding_path.to_str().expect("binding path"),
            "--artifacts",
            ontology.to_str().expect("ontology path"),
        ]);
        assert_eq!(
            import_out.exit_code, 0,
            "{}\n{}",
            import_out.stdout, import_out.stderr
        );
        let checked: Value = serde_json::from_str(&import_out.stdout).expect("checked MetricIR");
        assert_eq!(checked["semantic_model"][0]["name"], "retail_sales");
        assert_eq!(
            checked["semantic_model"][0]["metrics"][0]["name"],
            "erpnext.total_weight"
        );
    }

    #[test]
    fn osi_scaffold_sanitizes_ts_comment_breakout_in_yaml_names() {
        let commented = prepend_governance_comments(
            "export const ok = 1;\n",
            "retail\nexport const pwn = 1;\u{2028}more",
            &[
                json!({ "metric": "total\r\nexport const pwn = 1;\u{2029}tail" }),
                json!({ "relationship": "rel\nexport const pwn = 1;" }),
            ],
        );
        assert!(!commented.contains(['\r', '\u{2028}', '\u{2029}']));
        let pwn_lines: Vec<&str> = commented
            .lines()
            .filter(|line| line.contains("export const pwn = 1;"))
            .collect();
        assert_eq!(pwn_lines.len(), 3);
        assert!(pwn_lines.iter().all(|line| line.starts_with("// ")));

        let ws = TempWorkspace::new("osi-comment-sanitize").expect("workspace");
        let injected_yaml = r#"version: "0.2.0"
name: "retail\nexport const pwn = 1;"
datasets:
  - name: line
    source: warehouse.sales_invoice_item
    primary_key:
      - name
    fields:
      - name: name
        expression:
          dialects:
            - dialect: ANSI_SQL
              expression: name
metrics:
  - name: "total\nexport const pwn = 1;"
    expression:
      dialects:
        - dialect: ANSI_SQL
          expression: COUNT(line.name)
"#;
        let model_path = ws
            .write("injected.yaml", injected_yaml)
            .expect("write yaml");
        let draft_out = ws.path().join("draft.ts");
        let out = run_cli(&[
            "norn",
            "osi",
            "scaffold",
            model_path.to_str().expect("model path"),
            "--namespace",
            "retail",
            "--draft-out",
            draft_out.to_str().expect("draft out"),
        ]);
        assert_eq!(out.exit_code, 0, "{}\n{}", out.stdout, out.stderr);
        let draft_ts = fs::read_to_string(&draft_out).expect("read draft");
        let injected_lines: Vec<&str> = draft_ts
            .lines()
            .filter(|line| line.contains("export const pwn = 1;"))
            .collect();
        assert_eq!(injected_lines.len(), 2, "{draft_ts}");
        assert!(
            injected_lines
                .iter()
                .all(|line| line.trim_start().starts_with("//")),
            "{draft_ts}"
        );
    }

    #[test]
    fn osi_scaffold_runs_brownfield_match_and_emits_v2_draft_with_placeholders() {
        let ws = TempWorkspace::new("osi-scaffold").expect("workspace");
        let ontology = admissible_metrics_ontology(&ws);
        let model_path = ws
            .write("retail.yaml", SAMPLE_OSSIE_V020_YAML)
            .expect("write model");
        let binding_out = ws.path().join("binding.draft.json");
        let draft_out = ws.path().join("draft.ts");

        let out = run_cli(&[
            "norn",
            "osi",
            "scaffold",
            model_path.to_str().expect("model path"),
            "--namespace",
            "retail",
            "--target",
            ontology.to_str().expect("ontology path"),
            "--min-score",
            "0.2",
            "--binding-out",
            binding_out.to_str().expect("binding out"),
            "--draft-out",
            draft_out.to_str().expect("draft out"),
            "--json",
        ]);
        assert_eq!(out.exit_code, 0, "{}\n{}", out.stdout, out.stderr);
        let report: Value = serde_json::from_str(&out.stdout).expect("scaffold json");
        assert_eq!(report["status"], "suggested_not_admitted");
        assert!(report["matches"].is_array());
        assert_eq!(
            report["binding"]["policies"]["erpnext.total_weight"]["owner"],
            "TODO_SET_OWNER"
        );
        assert_eq!(
            report["binding"]["policies"]["erpnext.total_weight"]["certified"].as_bool(),
            Some(false)
        );

        let draft_ts = fs::read_to_string(&draft_out).expect("draft ts");
        assert!(draft_ts.contains("suggested_not_admitted"));
        assert!(draft_ts.contains("TODO_SET_OWNER"));
        assert!(draft_ts.contains("@norn/authoring/v2"));
        assert!(draft_ts.contains("Norn.object(domain"));

        let check_draft = run_cli(&[
            "norn",
            "check",
            "--source",
            draft_out.to_str().expect("draft out"),
            "--foundation",
            "--strict-anchoring",
            "--org",
            "org_demo",
            "--env",
            "dev",
        ]);
        assert_eq!(
            check_draft.exit_code, 0,
            "draft must pass norn check:\n{}\n{}",
            check_draft.stdout, check_draft.stderr
        );
    }

    #[test]
    fn osi_scaffold_and_introspect_v2_accept_three_file_bundle_and_legacy_yaml() {
        let ws = TempWorkspace::new("osi-bundle-v2").expect("workspace");
        ws.write("bundle/semantic_model.yaml", SAMPLE_OSSIE_V020_YAML)
            .expect("semantic_model");
        ws.write(
            "bundle/ontology.yaml",
            "version: \"0.2.0\"\nontology:\n  - concept: SalesLine\n  - concept: SalesInvoice\n",
        )
        .expect("ontology");
        ws.write(
            "bundle/mapping.yaml",
            "version: \"0.2.0\"\nontology_ref:\n  iri: ./ontology.yaml\nsemantic_model_ref:\n  iri: ./semantic_model.yaml\nconcept_mappings:\n  - concept: SalesLine\n    dataset: line\n    link_mappings:\n      - relationship: line_to_invoice\n        role: invoice\n        target_concept: SalesInvoice\n",
        )
        .expect("mapping");

        let bundle_dir = ws.path().join("bundle");
        let scaffold = run_cli(&[
            "norn",
            "osi",
            "scaffold",
            bundle_dir.to_str().expect("bundle dir"),
            "--namespace",
            "sales",
            "--json",
        ]);
        assert_eq!(
            scaffold.exit_code, 0,
            "{}\n{}",
            scaffold.stdout, scaffold.stderr
        );
        let report: Value = serde_json::from_str(&scaffold.stdout).expect("report");
        assert_eq!(report["status"], "suggested_not_admitted");
        assert_eq!(
            report["bundleOntologyConcepts"],
            json!(["SalesLine", "SalesInvoice"])
        );

        let legacy_yaml = ws
            .write(
                "legacy.yaml",
                "entities:\n  orders:\n    primary_key: id\n    attributes:\n      id: integer\n      customer_id: integer\n      amount: decimal(12, 2)\n    relationships:\n      customer_id:\n        target: customers\n        target_column: id\n  customers:\n    primary_key: id\n    attributes:\n      id: integer\n      email: string\n",
            )
            .expect("legacy");
        let tables = reader::read_ossie_tables(&fs::read_to_string(&legacy_yaml).expect("read"))
            .expect("legacy ossie parses");
        assert_eq!(tables.len(), 2);
        let draft_ts = scaffold_v2::emit_v2_draft("shop", &tables).expect("v2 drafts legacy ossie");
        assert!(draft_ts.contains("@norn/authoring/v2"));
        assert!(draft_ts.contains("T.link(\"shop.Customer\""));
    }
}
