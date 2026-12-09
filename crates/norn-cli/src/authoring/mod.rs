//! Native Rust authoring subcommands (`compile`, `fmt`, `profile`, `question`, `dashboard`)
//! and in-process `check --source` wiring `norn-authoring` (`TypeScript`) with zero Node/Bun/`tsc`.

pub(crate) mod atomic_io;
pub(crate) mod base_packs;
mod check_artifacts;
mod compile_scope;
mod fmt;
mod fs_io;
mod pack_json;
mod pack_manifest;
mod retained;
#[cfg(test)]
mod security_tests;
#[cfg(test)]
mod tests;
mod trusted_dir;
pub(crate) mod ts;
mod zero_ci;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::Args;
use serde_json::{Value, json};

pub(crate) use self::atomic_io::write_file_atomic;
pub(crate) use self::check_artifacts::{CheckArtifactsRequest, execute_check_artifacts};
pub(crate) use self::fs_io::InvocationBudget;
use self::fs_io::{
    BoundedJsonArray, LoadedFile, SourceLang, classify_source_file, display_posix_path,
    is_declaration_file, is_json_file, read_opened_file_budgeted, validate_safe_relative,
};
#[cfg(unix)]
pub(crate) use self::fs_io::{
    final_dir_flags, format_dir_open_error, open_dir_components_no_follow,
};
use self::retained::validate_retained_definition;
pub(crate) use self::trusted_dir::{PinnedSourceTarget, TrustedDir, open_source_target_pinned};
use self::ts::{TsCompileOptions, TsCompileTarget};
pub(crate) use self::zero_ci::find_norn_app_root_from_dir;
use self::zero_ci::{AppRootMatch, ZeroCiOutcome, check_zero_ci_app_root};

pub(super) const MAX_CHECK_CONTEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Structured CLI execution result supporting exit codes `0` (ok), `1` (refusal), and `2` (usage/IO).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct CommandOutput {
    pub(crate) stdout: String,
    pub(crate) stderr: String,
    pub(crate) exit_code: u8,
}

impl CommandOutput {
    pub(crate) fn ok(stdout: String) -> Self {
        Self {
            stdout,
            stderr: String::new(),
            exit_code: 0,
        }
    }

    pub(crate) fn refused(stdout: String) -> Self {
        Self {
            stdout,
            stderr: String::new(),
            exit_code: 1,
        }
    }

    pub(crate) fn usage_or_io_error(message: &str) -> Self {
        Self {
            stdout: String::new(),
            stderr: format!("norn: {message}"),
            exit_code: 2,
        }
    }

    /// Attach a canonical `norn.cli.error/1` JSON error envelope on `stdout`
    /// when a `--json` command fails without a structured stdout document.
    pub(crate) fn with_json_error_envelope(mut self) -> Self {
        if self.exit_code != 0 && self.stdout.is_empty() && !self.stderr.is_empty() {
            let message = self.stderr.strip_prefix("norn: ").unwrap_or(&self.stderr);
            let code = if self.exit_code == 2 {
                "cli.usage_or_io"
            } else {
                "cli.error"
            };
            self.stdout = serde_json::json!({
                "format": "norn.cli.error/1",
                "ok": false,
                "exitCode": self.exit_code,
                "code": code,
                "message": message,
            })
            .to_string();
        }
        self
    }
}

/// Internal authoring failure distinguishing compiler diagnostics (exit `1`) from usage/IO (exit `2`).
pub(crate) enum AuthoringFailure {
    Diagnostics(String),
    Io(String),
}

impl AuthoringFailure {
    pub(crate) fn into_output(self) -> CommandOutput {
        match self {
            Self::Diagnostics(doc) => CommandOutput::refused(doc),
            Self::Io(message) => CommandOutput::usage_or_io_error(&message),
        }
    }
}

/// Arguments for `norn compile`.
#[derive(Debug, Args, Default)]
pub(crate) struct CompileArgs {
    /// `TypeScript` (`.ts`, `.tsx`) authoring file or directory.
    pub(crate) path: PathBuf,
    #[command(flatten)]
    pub(crate) scope: CompileScope,
    /// Write compiled canonical JSON artifacts to this file instead of stdout.
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) client: ts::v2::ClientArgs,
    #[command(flatten)]
    pub(crate) metadata: PackMetadataArgs,
    /// Path to a JSON manifest listing explicit `TypeScript` modules to compile together.
    #[arg(long, requires = "pack_json")]
    pub(crate) modules: Option<PathBuf>,
    /// Allow modules that declare no definitions or flows.
    #[arg(long, requires = "pack_json")]
    pub(crate) allow_empty: bool,
    /// Optional per-module expansion work limit override (clamped to compiler ceilings).
    #[arg(long, requires = "pack_json")]
    pub(crate) max_expansion_work: Option<usize>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct PackMetadataArgs {
    /// Emit full pack compilation metadata (`artifacts`, `sources`, `sourceMap`, `warnings`, `examples`, `retained`, `flows`, `flowSourceMap`, `modules`) as JSON.
    #[arg(long)]
    pub(crate) pack_json: bool,
    /// Repo-relative registry package path (enables active/system envelopes with empty scope).
    #[arg(long, requires = "pack_json")]
    pub(crate) registry: Option<String>,
    /// Provenance root directory for computing relative `sourcePath` and source-map paths.
    #[arg(long, requires = "pack_json")]
    pub(crate) root: Option<PathBuf>,
    /// Explicit provenance `sourcePath` override for single-file compilation.
    #[arg(long, requires = "pack_json")]
    pub(crate) source_path: Option<String>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CompileScope {
    /// Organization scope (`scope.orgId`; pair with `--env`, or omit both to use the enclosing `norn.json` scope).
    #[arg(long, requires = "env", conflicts_with = "registry")]
    pub(crate) org: Option<String>,
    /// Environment scope (`scope.environmentId`; pair with `--org`, or omit both to use the enclosing `norn.json` scope).
    #[arg(long, requires = "org", conflicts_with = "registry")]
    pub(crate) env: Option<String>,
    /// Promote `NORN-AUTHORING-UNSAFE-ZEN` warnings to hard errors.
    #[arg(long)]
    pub(crate) forbid_unsafe_zen: bool,
    /// Optional path to `tools/norn-ts` containing pinned `node_modules/effect`.
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
}

/// Arguments for `norn fmt`.
#[derive(Debug, Args)]
pub(crate) struct FmtArgs {
    /// Check formatting without modifying files (exit 1 if unformatted).
    #[arg(long)]
    pub(crate) check: bool,
    /// `TypeScript` (`.ts`, `.tsx`) file or directory.
    pub(crate) path: PathBuf,
}

/// Arguments for `norn profile`.
#[derive(Debug, Args)]
pub(crate) struct ProfileArgs {
    /// `TypeScript` authoring file (`.ts`) to check against the `norn-effect` profile.
    pub(crate) path: PathBuf,
    /// Optional path to `tools/norn-ts` containing pinned `node_modules/effect`.
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
}

/// Arguments for `norn question`.
#[derive(Debug, Args)]
pub(crate) struct QuestionArgs {
    /// `TypeScript` question module (`.ts`).
    pub(crate) path: PathBuf,
    /// Write compiled JSON questions to this file instead of stdout.
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    /// Optional path to `tools/norn-ts` containing pinned `node_modules/effect`.
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
    /// Print `[]` for a module that declares no `Norn.question` instead of failing.
    #[arg(long)]
    pub(crate) allow_empty: bool,
}

/// Arguments for `norn dashboard`.
#[derive(Debug, Args)]
pub(crate) struct DashboardArgs {
    /// `TypeScript` dashboard module (`.ts`).
    pub(crate) path: PathBuf,
    /// Write compiled JSON dashboards to this file instead of stdout.
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    /// Optional path to `tools/norn-ts` containing pinned `node_modules/effect`.
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
}

/// Inputs for `norn check --source`.
pub(crate) struct CheckSourceRequest<'a> {
    pub(crate) source: &'a Path,
    pub(crate) context: Option<&'a Path>,
    pub(crate) base: &'a [PathBuf],
    pub(crate) scope: ExplicitScope<'a>,
    pub(crate) forbid_unsafe_zen: bool,
    pub(crate) tool_root: Option<&'a Path>,
    pub(crate) boundary_root: Option<&'a Path>,
}

#[derive(Default)]
pub(crate) struct ExplicitScope<'a> {
    pub(crate) org: Option<&'a str>,
    pub(crate) env: Option<&'a str>,
}

pub(super) struct NornAppManifest {
    pub(super) sources: Vec<PathBuf>,
    pub(super) org_id: Option<String>,
    pub(super) environment_id: Option<String>,
}

enum JsonSourceEntry {
    Artifact(Value),
    RetainedDefinition(Option<norn_authoring::RetainedDefinitionDoc>),
}

pub(super) struct CompileDirOptions<'a> {
    pub(super) org: &'a str,
    pub(super) env: &'a str,
    pub(super) forbid_unsafe_zen: bool,
    pub(super) tool_root: Option<&'a Path>,
    pub(super) boundary_root: Option<&'a Path>,
    pub(super) sources: CompileSourceOptions<'a>,
}

pub(super) struct CompileSourceOptions<'a> {
    pub(super) allow_empty: bool,
    /// Absolute root that absolute source paths are made relative to in `provenance.sourcePath`.
    pub(super) provenance_root: Option<&'a Path>,
}

pub(super) fn read_norn_manifest_from_dir(
    app_root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<Option<NornAppManifest>, String> {
    let Some(raw) = app_root.try_read_regular_file_rel(Path::new("norn.json"), budget)? else {
        return Ok(None);
    };
    let manifest_display = app_root.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", manifest_display.display()))?;
    let items = parsed
        .get("sources")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!(
                "{}: `sources` must be an array of relative directory paths",
                manifest_display.display()
            )
        })?;
    let mut sources = Vec::with_capacity(items.len());
    for item in items {
        let text = item.as_str().ok_or_else(|| {
            format!(
                "{}: `sources` entries must be relative strings",
                manifest_display.display()
            )
        })?;
        let rel = validate_safe_relative(text)?;
        sources.push(rel);
    }
    let _validated_base_packs = base_packs::parse_manifest_base_packs(&parsed, &manifest_display)?;
    let _validated_strict_anchoring =
        base_packs::parse_manifest_strict_anchoring(&parsed, &manifest_display)?;
    let _validated_foundation = base_packs::parse_manifest_foundation(&parsed, &manifest_display)?;
    let org_id = parsed
        .pointer("/scope/orgId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let environment_id = parsed
        .pointer("/scope/environmentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    Ok(Some(NornAppManifest {
        sources,
        org_id,
        environment_id,
    }))
}

fn validate_non_empty_scope(label: &str, value: &str) -> Result<(), AuthoringFailure> {
    if value.trim().is_empty() {
        return Err(AuthoringFailure::Io(format!(
            "{label} must be a non-empty scope identifier"
        )));
    }
    Ok(())
}

fn stream_unique_json_artifact(
    artifact: &Value,
    source_label: &str,
    seen_ids: &mut BTreeSet<String>,
    out: &mut BoundedJsonArray,
    budget: &mut InvocationBudget,
) -> Result<(), AuthoringFailure> {
    if let Some(id) = artifact.get("artifactId").and_then(Value::as_str)
        && !seen_ids.insert(id.to_owned())
    {
        let refused = json!({
            "ok": false,
            "diagnostics": [{
                "code": "NORN-FLOW-LITERAL",
                "message": format!("duplicate artifactId `{id}` declared in `{source_label}`"),
                "file": source_label,
            }],
        })
        .to_string();
        return Err(AuthoringFailure::Diagnostics(refused));
    }
    out.push_value("compiled json artifact", artifact, budget)
        .map_err(AuthoringFailure::Io)
}

fn classify_json_source(
    file: &LoadedFile,
    seen_retained_ids: &mut BTreeSet<String>,
) -> Result<JsonSourceEntry, AuthoringFailure> {
    let shown = display_posix_path(&file.display_path);
    let parsed: Value = serde_json::from_str(&file.content)
        .map_err(|err| AuthoringFailure::Io(format!("{shown}: invalid JSON: {err}")))?;
    let Some(obj) = parsed.as_object() else {
        return Err(AuthoringFailure::Io(format!(
            "{shown}: unsupported JSON source (expected a precompiled artifact envelope or retained definition object)"
        )));
    };
    if obj.get("artifactId").and_then(Value::as_str).is_some()
        && obj.get("irVersion").and_then(Value::as_str).is_some()
    {
        let _envelope: norn_ir::ArtifactEnvelope =
            serde_json::from_str(&file.content).map_err(|err| {
                AuthoringFailure::Io(format!(
                    "{shown}: invalid precompiled artifact envelope: {err}"
                ))
            })?;
        return Ok(JsonSourceEntry::Artifact(parsed));
    }
    if let Some(kind) = obj.get("kind").and_then(Value::as_str)
        && matches!(kind, "approval" | "question" | "dashboard")
    {
        validate_retained_definition(&shown, obj, kind, seen_retained_ids)?;
        let is_question = kind == "question";
        let doc = is_question
            .then(|| serde_json::from_value::<norn_authoring::RetainedDefinitionDoc>(parsed).ok())
            .flatten();
        return Ok(JsonSourceEntry::RetainedDefinition(doc));
    }
    Err(AuthoringFailure::Io(format!(
        "{shown}: unsupported JSON source (expected an artifact envelope with `artifactId`/`irVersion` or a retained definition with `kind`/`id`/`payload`)"
    )))
}

struct DirCompileState<'a> {
    seen_ids: &'a mut BTreeSet<String>,
    seen_retained_ids: &'a mut BTreeSet<String>,
    out: &'a mut BoundedJsonArray,
    budget: &'a mut InvocationBudget,
}

fn compile_source_dir_entries(
    source_dir: &TrustedDir,
    opts: &CompileDirOptions<'_>,
    state: &mut DirCompileState<'_>,
) -> Result<(), AuthoringFailure> {
    let top_scan = source_dir
        .scan_top_level(state.budget)
        .map_err(AuthoringFailure::Io)?;
    let mut typescript_files = Vec::new();
    let mut json_files = Vec::new();
    for file in top_scan.files {
        let name = file
            .rel_path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("");
        if is_declaration_file(name) || fs_io::is_tooling_file(name) {
            continue;
        }
        if is_json_file(&file.display_path) {
            json_files.push(file);
            continue;
        }
        if classify_source_file(&file.display_path) == Some(SourceLang::TypeScript) {
            typescript_files.push(file);
        } else {
            return Err(AuthoringFailure::Io(format!(
                "{}: unsupported file in authoring source directory (expected .ts, .tsx, or .json)",
                file.display_path.display()
            )));
        }
    }

    let before_count = state.out.len();
    let mut retained_count = 0_usize;
    if !typescript_files.is_empty() {
        let ts_opts = TsCompileOptions {
            org: opts.org,
            env: opts.env,
            forbid_unsafe_zen: opts.forbid_unsafe_zen,
            tool_root: opts.tool_root,
            boundary_root: opts.boundary_root,
            provenance_root: opts.sources.provenance_root,
        };
        ts::compile_ts_targets_into(
            TsCompileTarget::Directory {
                root_dir: source_dir,
                root_files: typescript_files,
                support_files: &json_files,
                pinned_subdirs: &top_scan.subdirs,
            },
            &ts_opts,
            state.seen_ids,
            state.out,
            state.budget,
        )?;
    }
    for json_file in &json_files {
        match classify_json_source(json_file, state.seen_retained_ids)? {
            JsonSourceEntry::Artifact(val) => {
                let label = display_posix_path(&json_file.display_path);
                stream_unique_json_artifact(&val, &label, state.seen_ids, state.out, state.budget)?;
            }
            JsonSourceEntry::RetainedDefinition(doc) => {
                if let (Some(doc), Some(questions)) = (doc, state.budget.questions.as_mut()) {
                    questions.push(doc);
                }
                retained_count = retained_count.saturating_add(1);
            }
        }
    }
    if state.out.len() == before_count && retained_count == 0 && !opts.sources.allow_empty {
        return Err(AuthoringFailure::Io(format!(
            "{}: no .ts or .json authoring artifacts found",
            source_dir.display_path().display()
        )));
    }
    Ok(())
}

fn compile_manifest_project(
    app_root: &TrustedDir,
    manifest: &NornAppManifest,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    if manifest.sources.is_empty() {
        return Err(AuthoringFailure::Io(format!(
            "{}: norn.json declares no authoring source directories",
            app_root.display_path().display()
        )));
    }
    let dir_opts = CompileDirOptions {
        org: opts.org,
        env: opts.env,
        forbid_unsafe_zen: opts.forbid_unsafe_zen,
        tool_root: opts.tool_root,
        boundary_root: opts.boundary_root,
        sources: CompileSourceOptions {
            allow_empty: true,
            provenance_root: opts.sources.provenance_root,
        },
    };
    let mut out = BoundedJsonArray::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_retained_ids = BTreeSet::new();
    let mut state = DirCompileState {
        seen_ids: &mut seen_ids,
        seen_retained_ids: &mut seen_retained_ids,
        out: &mut out,
        budget,
    };
    for rel_source in &manifest.sources {
        let source_dir = app_root
            .open_subdir_rel(rel_source)
            .map_err(AuthoringFailure::Io)?;
        compile_source_dir_entries(&source_dir, &dir_opts, &mut state)?;
    }
    if out.is_empty() {
        return Err(AuthoringFailure::Io(format!(
            "{}: norn.json sources contain no authoring artifacts",
            app_root.display_path().display()
        )));
    }
    out.finish("merged project artifacts", budget)
        .map_err(AuthoringFailure::Io)
}

pub(super) fn compile_single_file_pinned(
    parent_dir: &TrustedDir,
    file_name: &str,
    display_path: &Path,
    opened: std::fs::File,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    if classify_source_file(display_path) != Some(SourceLang::TypeScript) {
        return Err(AuthoringFailure::Io(format!(
            "{}: expected a .ts or .tsx authoring source file",
            display_path.display()
        )));
    }
    budget
        .charge_accepted_file(display_path)
        .map_err(AuthoringFailure::Io)?;
    let content =
        read_opened_file_budgeted(opened, display_path, budget).map_err(AuthoringFailure::Io)?;
    let ts_opts = TsCompileOptions {
        org: opts.org,
        env: opts.env,
        forbid_unsafe_zen: opts.forbid_unsafe_zen,
        tool_root: opts.tool_root,
        boundary_root: opts.boundary_root,
        provenance_root: opts.sources.provenance_root,
    };
    ts::compile_ts_targets(
        TsCompileTarget::SingleFile {
            parent_dir,
            file_name,
            display_path,
            content,
        },
        &ts_opts,
        budget,
    )
}

pub(super) fn compile_directory_pinned(
    root_dir: &TrustedDir,
    manifest: Option<&NornAppManifest>,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    if let Some(app_manifest) = manifest {
        return compile_manifest_project(root_dir, app_manifest, opts, budget);
    }
    let mut out = BoundedJsonArray::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_retained_ids = BTreeSet::new();
    let mut state = DirCompileState {
        seen_ids: &mut seen_ids,
        seen_retained_ids: &mut seen_retained_ids,
        out: &mut out,
        budget,
    };
    compile_source_dir_entries(root_dir, opts, &mut state)?;
    out.finish("compiled directory artifacts", budget)
        .map_err(AuthoringFailure::Io)
}

fn compile_path_to_json(
    path: &Path,
    org: &str,
    env: &str,
    forbid_unsafe_zen: bool,
    tool_root: Option<&Path>,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    validate_non_empty_scope("--org", org)?;
    validate_non_empty_scope("--env", env)?;
    let opts = CompileDirOptions {
        org,
        env,
        forbid_unsafe_zen,
        tool_root,
        boundary_root,
        sources: CompileSourceOptions {
            allow_empty: false,
            provenance_root: None,
        },
    };
    match open_source_target_pinned(path).map_err(AuthoringFailure::Io)? {
        PinnedSourceTarget::File {
            parent_dir,
            file_name,
            display_path,
            opened,
        } => compile_single_file_pinned(
            &parent_dir,
            &file_name,
            &display_path,
            opened,
            &opts,
            budget,
        ),
        PinnedSourceTarget::Directory(root_dir) => {
            let manifest =
                read_norn_manifest_from_dir(&root_dir, budget).map_err(AuthoringFailure::Io)?;
            compile_directory_pinned(&root_dir, manifest.as_ref(), &opts, budget)
        }
    }
}

/// Compile the artifacts and retained questions of one embedded-cell pack together.
pub(crate) fn compile_local_pack(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
) -> Result<(String, Vec<norn_authoring::RetainedDefinitionDoc>), AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    budget.questions = Some(Vec::new());
    let artifacts = compile_scope::compile_with_budget(args, boundary_root, &mut budget)?;
    Ok((artifacts, budget.questions.take().unwrap_or_default()))
}

/// Compiles a `.ts` authoring file or directory to a canonical JSON artifact array.
pub(crate) fn compile_source_to_json(
    path: &Path,
    org: &str,
    env: &str,
    forbid_unsafe_zen: bool,
    tool_root: Option<&Path>,
) -> Result<String, AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    compile_path_to_json(
        path,
        org,
        env,
        forbid_unsafe_zen,
        tool_root,
        None,
        &mut budget,
    )
}
/// Executes `norn compile`.
pub(crate) fn execute_compile(args: &CompileArgs) -> CommandOutput {
    execute_compile_with_boundary(args, None)
}

/// Executes `norn compile` confined strictly within `boundary_root`.
pub(crate) fn execute_compile_confined(args: &CompileArgs, boundary_root: &Path) -> CommandOutput {
    execute_compile_with_boundary(args, Some(boundary_root))
}

fn execute_compile_with_boundary(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
) -> CommandOutput {
    if args.metadata.pack_json {
        return pack_json::execute_compile_pack_json(args, boundary_root);
    }
    match ts::v2::compile_with_client(args, boundary_root) {
        Ok(canonical) => {
            if let Some(out_path) = &args.out {
                match write_file_atomic(out_path, &canonical) {
                    Ok(()) => CommandOutput::ok(String::new()),
                    Err(err) => CommandOutput::usage_or_io_error(&err),
                }
            } else {
                CommandOutput::ok(canonical)
            }
        }
        Err(failure) => failure.into_output(),
    }
}

/// Executes `norn fmt`.
pub(crate) fn execute_fmt(args: &FmtArgs) -> CommandOutput {
    fmt::execute_fmt(args)
}

/// Executes `norn profile`.
pub(crate) fn execute_profile(args: &ProfileArgs) -> CommandOutput {
    match ts::run_profile(&args.path, args.tool_root.as_deref()) {
        Ok((json_out, true)) => CommandOutput::ok(json_out),
        Ok((json_out, false)) => CommandOutput::refused(json_out),
        Err(failure) => failure.into_output(),
    }
}

/// Executes `norn question`.
pub(crate) fn execute_question(args: &QuestionArgs) -> CommandOutput {
    match ts::run_question(
        &args.path,
        args.out.as_deref(),
        args.tool_root.as_deref(),
        args.allow_empty,
    ) {
        Ok(output) => CommandOutput::ok(output),
        Err(failure) => failure.into_output(),
    }
}

/// Executes `norn dashboard`.
pub(crate) fn execute_dashboard(args: &DashboardArgs) -> CommandOutput {
    match ts::run_dashboard(&args.path, args.out.as_deref(), args.tool_root.as_deref()) {
        Ok(output) => CommandOutput::ok(output),
        Err(failure) => failure.into_output(),
    }
}

fn parse_norn_scope(parsed: &Value) -> Option<(String, String)> {
    let org_id = parsed
        .pointer("/scope/orgId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let environment_id = parsed
        .pointer("/scope/environmentId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    org_id.zip(environment_id)
}

fn read_norn_scope_from_dir(
    app_root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<Option<(String, String)>, String> {
    let Some(raw) = app_root.try_read_regular_file_rel(Path::new("norn.json"), budget)? else {
        return Ok(None);
    };
    let manifest_display = app_root.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", manifest_display.display()))?;
    Ok(parse_norn_scope(&parsed))
}

fn resolve_check_scope(
    req: &CheckSourceRequest<'_>,
    default_scope: Option<(&str, &str)>,
) -> Result<(String, String), String> {
    match (req.scope.org, req.scope.env) {
        (Some(org), Some(env)) => Ok((org.to_owned(), env.to_owned())),
        (Some(_), None) | (None, Some(_)) => Err(
            "--org and --env must be supplied together with --source (or omit both when checking a norn.json project)"
                .to_owned(),
        ),
        (None, None) => {
            if let Some((org_id, env_id)) = default_scope {
                return Ok((org_id.to_owned(), env_id.to_owned()));
            }
            Err(
                "--org and --env are required with --source (or omit both when checking a norn.json project with scope)"
                    .to_owned(),
            )
        }
    }
}

struct CompiledCheckSource {
    artifacts_json: String,
    org: String,
    env: String,
    app_root: Option<TrustedDir>,
}

fn resolve_app_root_dir(
    app_root: Option<AppRootMatch>,
    start_dir: TrustedDir,
) -> Option<TrustedDir> {
    match app_root {
        Some(AppRootMatch::SameAsStart) => Some(start_dir),
        Some(AppRootMatch::Ancestor(dir)) => Some(dir),
        None => None,
    }
}

fn compile_check_dir_target(
    root_dir: TrustedDir,
    app_root: Option<AppRootMatch>,
    req: &CheckSourceRequest<'_>,
    budget: &mut InvocationBudget,
) -> Result<CompiledCheckSource, AuthoringFailure> {
    let manifest = if matches!(app_root, Some(AppRootMatch::SameAsStart)) {
        read_norn_manifest_from_dir(&root_dir, budget).map_err(AuthoringFailure::Io)?
    } else {
        None
    };
    let ancestor_scope = if req.scope.org.is_none() && req.scope.env.is_none() {
        match app_root.as_ref() {
            Some(AppRootMatch::Ancestor(dir)) => {
                read_norn_scope_from_dir(dir, budget).map_err(AuthoringFailure::Io)?
            }
            Some(AppRootMatch::SameAsStart) | None => None,
        }
    } else {
        None
    };
    let default_scope = manifest
        .as_ref()
        .and_then(|app| app.org_id.as_deref().zip(app.environment_id.as_deref()))
        .or_else(|| {
            ancestor_scope
                .as_ref()
                .map(|(org, env)| (org.as_str(), env.as_str()))
        });
    let (resolved_org, resolved_env) =
        resolve_check_scope(req, default_scope).map_err(AuthoringFailure::Io)?;
    validate_non_empty_scope("--org", &resolved_org)?;
    validate_non_empty_scope("--env", &resolved_env)?;
    let opts = CompileDirOptions {
        org: &resolved_org,
        env: &resolved_env,
        forbid_unsafe_zen: req.forbid_unsafe_zen,
        tool_root: req.tool_root,
        boundary_root: req.boundary_root,
        sources: CompileSourceOptions {
            allow_empty: false,
            provenance_root: None,
        },
    };
    let artifacts_json = compile_directory_pinned(&root_dir, manifest.as_ref(), &opts, budget)?;
    Ok(CompiledCheckSource {
        artifacts_json,
        org: resolved_org,
        env: resolved_env,
        app_root: resolve_app_root_dir(app_root, root_dir),
    })
}

fn compile_check_source_pinned(
    target: PinnedSourceTarget,
    app_root: Option<AppRootMatch>,
    req: &CheckSourceRequest<'_>,
    budget: &mut InvocationBudget,
) -> Result<CompiledCheckSource, AuthoringFailure> {
    match target {
        PinnedSourceTarget::Directory(root_dir) => {
            compile_check_dir_target(root_dir, app_root, req, budget)
        }
        PinnedSourceTarget::File {
            parent_dir,
            file_name,
            display_path,
            opened,
        } => {
            let inherited_scope = if req.scope.org.is_none() && req.scope.env.is_none() {
                match app_root.as_ref() {
                    Some(matched) => read_norn_scope_from_dir(matched.as_dir(&parent_dir), budget)
                        .map_err(AuthoringFailure::Io)?,
                    None => None,
                }
            } else {
                None
            };
            let (resolved_org, resolved_env) = resolve_check_scope(
                req,
                inherited_scope
                    .as_ref()
                    .map(|(org, env)| (org.as_str(), env.as_str())),
            )
            .map_err(AuthoringFailure::Io)?;
            validate_non_empty_scope("--org", &resolved_org)?;
            validate_non_empty_scope("--env", &resolved_env)?;
            let opts = CompileDirOptions {
                org: &resolved_org,
                env: &resolved_env,
                forbid_unsafe_zen: req.forbid_unsafe_zen,
                tool_root: req.tool_root,
                boundary_root: req.boundary_root,
                sources: CompileSourceOptions {
                    allow_empty: false,
                    provenance_root: None,
                },
            };
            let artifacts_json = compile_single_file_pinned(
                &parent_dir,
                &file_name,
                &display_path,
                opened,
                &opts,
                budget,
            )?;
            Ok(CompiledCheckSource {
                artifacts_json,
                org: resolved_org,
                env: resolved_env,
                app_root: resolve_app_root_dir(app_root, parent_dir),
            })
        }
    }
}

/// [`execute_check_source_run`] without the compiled candidate artifacts.
#[cfg(test)]
pub(crate) fn execute_check_source(req: &CheckSourceRequest<'_>) -> CommandOutput {
    execute_check_source_run(req, crate::red_team::CheckPolicy::default()).output
}

/// Executes `norn check --source <PATH> [--org <ID> --env <ID>] [--context <FILE>] [--base <PATH>...]`.
pub(crate) fn execute_check_source_run(
    req: &CheckSourceRequest<'_>,
    policy: crate::red_team::CheckPolicy,
) -> crate::check_render::CheckRun {
    let target = match open_source_target_pinned(req.source) {
        Ok(pinned) => pinned,
        Err(err) => return CommandOutput::usage_or_io_error(&err).into(),
    };
    let start_dir = match &target {
        PinnedSourceTarget::Directory(dir) => dir,
        PinnedSourceTarget::File { parent_dir, .. } => parent_dir,
    };
    let app_root = match find_norn_app_root_from_dir(start_dir, req.boundary_root) {
        Ok(matched) => matched,
        Err(err) => return CommandOutput::usage_or_io_error(&err).into(),
    };
    if let Some(matched) = app_root.as_ref() {
        match check_zero_ci_app_root(matched.as_dir(start_dir)) {
            ZeroCiOutcome::Clean => {}
            ZeroCiOutcome::Refused(report) => return CommandOutput::refused(report).into(),
            ZeroCiOutcome::IoError(err) => return CommandOutput::usage_or_io_error(&err).into(),
        }
    }

    let mut budget = InvocationBudget::new();
    let (manifest_base_packs, manifest_strict_anchoring) = match app_root.as_ref() {
        Some(matched) => match base_packs::read_manifest_check_options_from_dir(
            matched.as_dir(start_dir),
            &mut budget,
        ) {
            Ok(options) => options,
            Err(err) => return CommandOutput::usage_or_io_error(&err).into(),
        },
        None => (Vec::new(), false),
    };
    let compiled = match compile_check_source_pinned(target, app_root, req, &mut budget) {
        Ok(result) => result,
        Err(failure) => return failure.into_output().into(),
    };

    let raw_context = match req.context {
        Some(ctx_path) => match crate::cell::read_regular_file_bounded(
            ctx_path,
            MAX_CHECK_CONTEXT_BYTES,
            "16 MiB check input limit",
        ) {
            Ok(text) => text,
            Err(err) => return CommandOutput::usage_or_io_error(&err).into(),
        },
        None => "{}".to_owned(),
    };

    let base_scope = base_packs::BasePackScope {
        scope: crate::authoring::ExplicitScope {
            org: Some(&compiled.org),
            env: Some(&compiled.env),
        },
        forbid_unsafe_zen: req.forbid_unsafe_zen,
        tool_root: req.tool_root,
        boundary_root: req.boundary_root,
    };
    let context_json = match base_packs::merge_base_packs_into_context(
        &raw_context,
        compiled.app_root.as_ref(),
        &manifest_base_packs,
        req.base,
        &base_scope,
        &mut budget,
    ) {
        Ok(merged) => merged,
        Err(failure) => return failure.into_output().into(),
    };

    let effective_policy = policy.with_manifest(manifest_strict_anchoring);
    let prove = effective_policy.prove();
    let output =
        match effective_policy.check(&compiled.artifacts_json, &context_json, &base_scope.scope) {
            Ok(output) => output,
            Err(err) => CommandOutput::usage_or_io_error(&err),
        };
    crate::check_render::CheckRun {
        output,
        artifacts_json: Some(compiled.artifacts_json),
        context_json: Some(context_json),
        prove,
    }
}
