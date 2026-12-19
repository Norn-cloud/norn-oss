pub(crate) mod base_packs;
mod check_artifacts;
mod compile_scope;
mod fmt;
mod fs_io;
mod project;
mod relationship_reachability;
#[cfg(test)]
mod security_tests;
#[cfg(test)]
mod tests;
pub(crate) mod ts;

pub(crate) mod atomic_io {
    pub(crate) use super::fs_io::write_bytes_atomic;
}

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::Args;
use serde_json::{Value, json};

pub(crate) use self::check_artifacts::{CheckArtifactsRequest, execute_check_artifacts};
use self::fs_io::{
    AppRootMatch, BoundedJsonArray, LoadedFile, SourceLang, classify_source_file,
    display_posix_path, is_declaration_file, is_json_file, read_opened_file_budgeted,
    validate_safe_relative,
};
pub(crate) use self::fs_io::{
    InvocationBudget, PinnedSourceTarget, TrustedDir, find_norn_app_root_from_dir,
    open_source_target_pinned, write_file_atomic,
};
#[cfg(unix)]
pub(crate) use self::fs_io::{
    final_dir_flags, format_dir_open_error, open_dir_components_no_follow, open_entry_no_follow,
};
use self::ts::{TsCompileOptions, TsCompileTarget};

pub(super) const MAX_CHECK_CONTEXT_BYTES: u64 = 16 * 1024 * 1024;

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

#[doc = " Arguments for `norn compile`."]
#[derive(Debug, Args, Default)]
pub(crate) struct CompileArgs {
    #[doc = " `TypeScript` (`.ts`, `.tsx`) authoring file or directory."]
    pub(crate) path: PathBuf,
    #[command(flatten)]
    pub(crate) scope: CompileScope,
    #[doc = " Write compiled canonical JSON artifacts to this file instead of stdout."]
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[command(flatten)]
    pub(crate) client: ts::v2::ClientArgs,
    #[command(flatten)]
    pub(crate) metadata: PackMetadataArgs,
    #[doc = " Retired v1 flag (requires `--pack-json`)."]
    #[arg(long, requires = "pack_json")]
    pub(crate) modules: Option<PathBuf>,
    #[doc = " Retired v1 flag (requires `--pack-json`)."]
    #[arg(long, requires = "pack_json")]
    pub(crate) allow_empty: bool,
    #[doc = " Retired v1 flag (requires `--pack-json`)."]
    #[arg(long, requires = "pack_json")]
    pub(crate) max_expansion_work: Option<usize>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct PackMetadataArgs {
    #[doc = " Retired v1 pack metadata mode."]
    #[arg(long)]
    pub(crate) pack_json: bool,
    #[doc = " Retired v1 flag (requires `--pack-json`)."]
    #[arg(long, requires = "pack_json")]
    pub(crate) registry: Option<String>,
    #[doc = " Retired v1 flag (requires `--pack-json`)."]
    #[arg(long, requires = "pack_json")]
    pub(crate) root: Option<PathBuf>,
    #[doc = " Retired v1 flag (requires `--pack-json`)."]
    #[arg(long, requires = "pack_json")]
    pub(crate) source_path: Option<String>,
}

#[derive(Debug, Args, Default)]
pub(crate) struct CompileScope {
    #[doc = " Organization scope (`scope.orgId`; pair with `--env`, or omit both to use the enclosing `norn.json` scope)."]
    #[arg(long, requires = "env", conflicts_with = "registry")]
    pub(crate) org: Option<String>,
    #[doc = " Environment scope (`scope.environmentId`; pair with `--org`, or omit both to use the enclosing `norn.json` scope)."]
    #[arg(long, requires = "org", conflicts_with = "registry")]
    pub(crate) env: Option<String>,
    #[doc = " Legacy v1 flag accepted for CLI compatibility."]
    #[arg(long)]
    pub(crate) forbid_unsafe_zen: bool,
    #[doc = " Legacy v1 flag accepted for CLI compatibility."]
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
}

#[doc = " Arguments for `norn fmt`."]
#[derive(Debug, Args)]
pub(crate) struct FmtArgs {
    #[doc = " Check formatting without modifying files (exit 1 if unformatted)."]
    #[arg(long)]
    pub(crate) check: bool,
    #[doc = " `TypeScript` (`.ts`, `.tsx`) file or directory."]
    pub(crate) path: PathBuf,
}

#[doc = " Arguments for retired `norn profile`."]
#[derive(Debug, Args)]
pub(crate) struct ProfileArgs {
    #[doc = " `TypeScript` authoring file (`.ts`)."]
    pub(crate) path: PathBuf,
    #[doc = " Legacy v1 option."]
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
}

#[doc = " Arguments for retired `norn question`."]
#[derive(Debug, Args)]
pub(crate) struct QuestionArgs {
    #[doc = " `TypeScript` question module (`.ts`)."]
    pub(crate) path: PathBuf,
    #[doc = " Output path."]
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[doc = " Legacy v1 option."]
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
    #[doc = " Legacy v1 option."]
    #[arg(long)]
    pub(crate) allow_empty: bool,
}

#[doc = " Arguments for retired `norn dashboard`."]
#[derive(Debug, Args)]
pub(crate) struct DashboardArgs {
    #[doc = " `TypeScript` dashboard module (`.ts`)."]
    pub(crate) path: PathBuf,
    #[doc = " Output path."]
    #[arg(long)]
    pub(crate) out: Option<PathBuf>,
    #[doc = " Legacy v1 option."]
    #[arg(long)]
    pub(crate) tool_root: Option<PathBuf>,
}

pub(crate) struct CheckSourceRequest<'a> {
    pub(crate) source: Option<&'a Path>,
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

pub(crate) struct NornAppManifest {
    pub(crate) sources: Vec<PathBuf>,
    pub(crate) org_id: Option<String>,
    pub(crate) environment_id: Option<String>,
}

enum JsonSourceEntry {
    Artifact(Value),
    RetainedDefinition(Option<norn_authoring::RetainedDefinitionDoc>),
}

pub(super) struct CompileDirOptions<'a> {
    pub(super) org: &'a str,
    pub(super) env: &'a str,
    pub(super) boundary_root: Option<&'a Path>,
    pub(super) sources: CompileSourceOptions<'a>,
}

pub(super) struct CompileSourceOptions<'a> {
    pub(super) allow_empty: bool,
    pub(super) provenance_root: Option<&'a Path>,
}

fn declared_sources(parsed: &Value, manifest_display: &Path) -> Result<Vec<PathBuf>, String> {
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
        sources.push(validate_safe_relative(text)?);
    }
    Ok(sources)
}

pub(crate) fn read_norn_manifest_from_dir(
    app_root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<Option<NornAppManifest>, String> {
    let Some(raw) = app_root.try_read_regular_file_rel(Path::new("norn.json"), budget)? else {
        return Ok(None);
    };
    let manifest_display = app_root.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", manifest_display.display()))?;
    let mut sources = declared_sources(&parsed, &manifest_display)?;
    let base_packs = base_packs::parse_manifest_base_packs(&parsed, &manifest_display)?;
    if let Some(lock) =
        app_root.try_read_regular_file_rel(Path::new("norn-packs.lock.json"), budget)?
    {
        for target in crate::pack_lock::project_sources(lock.as_bytes())? {
            if base_packs.contains(&target) {
                continue;
            }
            for source in project::installed_sources(app_root, &target, budget)? {
                if !sources.contains(&source) && !base_packs.contains(&source) {
                    sources.push(source);
                }
            }
        }
    }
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
                "code": "NORN-V2-DUPLICATE",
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
            "{shown}: unsupported JSON source (expected a precompiled artifact envelope)"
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
        && let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        && obj.get("payload").is_some_and(Value::is_object)
    {
        if !seen_retained_ids.insert(format!("{kind}:{id}")) {
            return Err(AuthoringFailure::Diagnostics(
                json!({
                    "ok": false,
                    "diagnostics": [{
                        "code": "NORN-V2-DUPLICATE",
                        "message": format!("duplicate retained {kind} `{id}` declared in `{shown}`"),
                        "file": shown,
                    }],
                })
                .to_string(),
            ));
        }
        let doc = (kind == "question")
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
    top_scan: fs_io::TopLevelScan,
    opts: &CompileDirOptions<'_>,
    state: &mut DirCompileState<'_>,
) -> Result<(), AuthoringFailure> {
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
    let scan = project::scan_sources(app_root, &manifest.sources, state.budget)
        .map_err(AuthoringFailure::Io)?;
    compile_source_dir_entries(app_root, scan, &dir_opts, &mut state)?;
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
    let scan = root_dir
        .scan_top_level(state.budget)
        .map_err(AuthoringFailure::Io)?;
    compile_source_dir_entries(root_dir, scan, opts, &mut state)?;
    out.finish("compiled directory artifacts", budget)
        .map_err(AuthoringFailure::Io)
}

pub(crate) fn compile_local_pack(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
) -> Result<(String, Vec<norn_authoring::RetainedDefinitionDoc>), AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    budget.questions = Some(Vec::new());
    let artifacts = compile_scope::compile_with_budget(args, boundary_root, &mut budget)?;
    Ok((artifacts, budget.questions.take().unwrap_or_default()))
}

pub(crate) fn compile_source_to_json(
    path: &Path,
    org: &str,
    env: &str,
    _forbid_unsafe_zen: bool,
    _tool_root: Option<&Path>,
) -> Result<String, AuthoringFailure> {
    validate_non_empty_scope("--org", org)?;
    validate_non_empty_scope("--env", env)?;
    let mut budget = InvocationBudget::new();
    let opts = CompileDirOptions {
        org,
        env,
        boundary_root: None,
        sources: CompileSourceOptions {
            allow_empty: false,
            provenance_root: None,
        },
    };
    let (target, _) = project::check_target(Some(path), None, &mut budget)?;
    match target {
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
            &mut budget,
        ),
        PinnedSourceTarget::Directory(root_dir) => {
            let manifest = read_norn_manifest_from_dir(&root_dir, &mut budget)
                .map_err(AuthoringFailure::Io)?;
            compile_directory_pinned(&root_dir, manifest.as_ref(), &opts, &mut budget)
        }
    }
}

pub(crate) fn execute_compile(args: &CompileArgs) -> CommandOutput {
    execute_compile_with_boundary(args, None)
}

pub(crate) fn execute_compile_confined(args: &CompileArgs, boundary_root: &Path) -> CommandOutput {
    execute_compile_with_boundary(args, Some(boundary_root))
}

fn execute_compile_with_boundary(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
) -> CommandOutput {
    if args.metadata.pack_json {
        return CommandOutput::usage_or_io_error(
            "`norn compile --pack-json` is retired with the v1 authoring compiler; use `norn compile` with `@norn/authoring/v2`",
        );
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

pub(crate) fn execute_fmt(args: &FmtArgs) -> CommandOutput {
    fmt::execute_fmt(args)
}

pub(crate) fn execute_profile(_args: &ProfileArgs) -> CommandOutput {
    CommandOutput::usage_or_io_error(
        "`norn profile` is retired with the v1 authoring compiler; `@norn/authoring/v2` enforces its grammar directly during `norn compile` and `norn check --source`",
    )
}

pub(crate) fn execute_question(_args: &QuestionArgs) -> CommandOutput {
    CommandOutput::usage_or_io_error(
        "`norn question` is retired with the v1 authoring compiler; use `Norn.view` in `@norn/authoring/v2`",
    )
}

pub(crate) fn execute_dashboard(_args: &DashboardArgs) -> CommandOutput {
    CommandOutput::usage_or_io_error(
        "`norn dashboard` is retired with the v1 authoring compiler; use `@norn/authoring/v2`",
    )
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

pub(crate) fn installed_source_owner(
    root: &TrustedDir,
    boundary: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<Option<TrustedDir>, String> {
    let path = root.display_path();
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    if !path.is_absolute() || boundary.is_some_and(|floor| !parent.starts_with(floor)) {
        return Ok(None);
    }
    let dir = TrustedDir::open(parent)?;
    let owner = match find_norn_app_root_from_dir(&dir, boundary)? {
        None => return Ok(None),
        Some(AppRootMatch::SameAsStart) => dir,
        Some(AppRootMatch::Ancestor(ancestor)) => ancestor,
    };
    let Some(lock) = owner.try_read_regular_file_rel(Path::new("norn-packs.lock.json"), budget)?
    else {
        return Ok(None);
    };
    let target = path
        .strip_prefix(owner.display_path())
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let installed = crate::pack_lock::project_sources(lock.as_bytes())?
        .iter()
        .any(|entry| entry == target);
    Ok(installed.then_some(owner))
}

fn resolve_check_source_scope(
    target: &PinnedSourceTarget,
    app_root: Option<&AppRootMatch>,
    req: &CheckSourceRequest<'_>,
    budget: &mut InvocationBudget,
) -> Result<(String, String, Option<NornAppManifest>), AuthoringFailure> {
    let (manifest, default_scope) = match target {
        PinnedSourceTarget::Directory(root_dir) => {
            let manifest = if matches!(app_root, Some(AppRootMatch::SameAsStart)) {
                read_norn_manifest_from_dir(root_dir, budget).map_err(AuthoringFailure::Io)?
            } else {
                None
            };
            let ancestor_scope = if req.scope.org.is_none() && req.scope.env.is_none() {
                match app_root {
                    Some(AppRootMatch::Ancestor(dir)) => {
                        read_norn_scope_from_dir(dir, budget).map_err(AuthoringFailure::Io)?
                    }
                    Some(AppRootMatch::SameAsStart) | None => None,
                }
            } else {
                None
            };
            let scope = manifest
                .as_ref()
                .and_then(|app| app.org_id.as_deref().zip(app.environment_id.as_deref()))
                .map(|(org, env)| (org.to_owned(), env.to_owned()))
                .or(ancestor_scope);
            (manifest, scope)
        }
        PinnedSourceTarget::File { parent_dir, .. } => {
            let inherited_scope = if req.scope.org.is_none() && req.scope.env.is_none() {
                match app_root {
                    Some(matched) => read_norn_scope_from_dir(matched.as_dir(parent_dir), budget)
                        .map_err(AuthoringFailure::Io)?,
                    None => None,
                }
            } else {
                None
            };
            (None, inherited_scope)
        }
    };
    let (resolved_org, resolved_env) = resolve_check_scope(
        req,
        default_scope
            .as_ref()
            .map(|(org, env)| (org.as_str(), env.as_str())),
    )
    .map_err(AuthoringFailure::Io)?;
    validate_non_empty_scope("--org", &resolved_org)?;
    validate_non_empty_scope("--env", &resolved_env)?;
    Ok((resolved_org, resolved_env, manifest))
}

fn compile_check_target(
    target: PinnedSourceTarget,
    manifest: Option<&NornAppManifest>,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    match target {
        PinnedSourceTarget::Directory(root_dir) => {
            compile_directory_pinned(&root_dir, manifest, opts, budget)
        }
        PinnedSourceTarget::File {
            parent_dir,
            file_name,
            display_path,
            opened,
        } => {
            compile_single_file_pinned(&parent_dir, &file_name, &display_path, opened, opts, budget)
        }
    }
}

#[cfg(test)]
pub(crate) fn execute_check_source(req: &CheckSourceRequest<'_>) -> CommandOutput {
    execute_check_source_run(req, crate::red_team::CheckPolicy::default()).output
}

pub(crate) fn execute_check_source_run(
    req: &CheckSourceRequest<'_>,
    policy: crate::red_team::CheckPolicy,
) -> crate::check_render::CheckRun {
    let mut budget = InvocationBudget::new();
    let (target, app_root) = match project::check_target(req.source, req.boundary_root, &mut budget)
    {
        Ok(pinned) => pinned,
        Err(failure) => return failure.into_output().into(),
    };
    let start_dir = project::start_dir(&target);
    let (manifest_base_packs, manifest_strict_anchoring, reachability) = match app_root.as_ref() {
        Some(matched) => {
            match base_packs::read_check_manifest(matched.as_dir(start_dir), &mut budget) {
                Ok(options) => options,
                Err(err) => return CommandOutput::usage_or_io_error(&err).into(),
            }
        }
        None => (Vec::new(), false, None),
    };
    let (resolved_org, resolved_env, manifest) =
        match resolve_check_source_scope(&target, app_root.as_ref(), req, &mut budget) {
            Ok(resolved) => resolved,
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
            org: Some(&resolved_org),
            env: Some(&resolved_env),
        },
        forbid_unsafe_zen: req.forbid_unsafe_zen,
        tool_root: req.tool_root,
        boundary_root: req.boundary_root,
    };
    let context_json = match base_packs::merge_base_packs_into_context(
        &raw_context,
        app_root.as_ref().map(|matched| matched.as_dir(start_dir)),
        &manifest_base_packs,
        req.base,
        &base_scope,
        &mut budget,
    ) {
        Ok(merged) => merged,
        Err(failure) => return failure.into_output().into(),
    };

    let opts = CompileDirOptions {
        org: &resolved_org,
        env: &resolved_env,
        boundary_root: req.boundary_root,
        sources: CompileSourceOptions {
            allow_empty: false,
            provenance_root: None,
        },
    };
    let single_file = matches!(&target, PinnedSourceTarget::File { .. });
    let artifacts_json = match ts::v2::with_base_context_json(&context_json, || {
        compile_check_target(target, manifest.as_ref(), &opts, &mut budget)
    }) {
        Ok(json) => json,
        Err(failure) => return failure.into_output().into(),
    };

    if let Some(policy) = reachability
        && let Err(error) = policy.check(&artifacts_json, &context_json)
    {
        let message = if single_file {
            "relationshipReachability requires the whole project to resolve all declared relationships; check the project directory"
        } else {
            &error
        };
        return relationship_reachability::refusal(message).into();
    }
    let effective_policy = policy.with_manifest(manifest_strict_anchoring);
    base_packs::run_checked_with_context(
        &effective_policy,
        &artifacts_json,
        context_json,
        &base_scope.scope,
    )
}
