pub(crate) mod base_packs;
mod calendar_day;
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
    pub(crate) use super::fs_io::write_bytes_atomic_nosync;
}

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::check_render::{CheckFormat, CheckRun};
use crate::red_team::CheckPolicy;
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
    has_typescript_extension, lexical_absolute, open_source_target_pinned, write_file_atomic,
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

#[derive(serde::Serialize)]
pub(crate) struct CheckSourceRequest<'a> {
    pub(crate) source: Option<&'a Path>,
    pub(crate) context: Option<&'a Path>,
    pub(crate) base: &'a [PathBuf],
    pub(crate) scope: ExplicitScope<'a>,
    pub(crate) forbid_unsafe_zen: bool,
    pub(crate) tool_root: Option<&'a Path>,
    pub(crate) boundary_root: Option<&'a Path>,
}

#[derive(Default, serde::Serialize)]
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
    pub(super) provenance_root: &'a Path,
    pub(super) timezone: Option<&'a str>,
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
    let _validated_policy = base_packs::parse_manifest_policy(&parsed, &manifest_display)?;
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

struct PreparedSource {
    mounted: Option<ts::MountedTsContext>,
    json_files: Vec<LoadedFile>,
    kind: SourceKind,
}

enum SourceKind {
    File,
    Directory(PathBuf),
    Project(PathBuf),
}

impl CompileDirOptions<'_> {
    fn ts_options(&self) -> TsCompileOptions<'_> {
        TsCompileOptions {
            org: self.org,
            env: self.env,
            boundary_root: self.boundary_root,
            provenance_root: self.sources.provenance_root,
            timezone: self.sources.timezone,
        }
    }
}

fn prepare_directory(
    source_dir: &TrustedDir,
    manifest: Option<&NornAppManifest>,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<PreparedSource, AuthoringFailure> {
    let top_scan = match manifest {
        Some(app) if app.sources.is_empty() => {
            return Err(AuthoringFailure::Io(format!(
                "{}: norn.json declares no authoring source directories",
                source_dir.display_path().display()
            )));
        }
        Some(app) => project::scan_sources(source_dir, &app.sources, budget),
        None => source_dir.scan_top_level(budget),
    }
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

    let mounted = if typescript_files.is_empty() {
        None
    } else {
        Some(ts::mount(
            TsCompileTarget::Directory {
                root_dir: source_dir,
                root_files: typescript_files,
                support_files: &json_files,
                pinned_subdirs: &top_scan.subdirs,
            },
            &opts.ts_options(),
            budget,
        )?)
    };
    Ok(PreparedSource {
        mounted,
        json_files,
        kind: if manifest.is_some() {
            SourceKind::Project(source_dir.display_path().to_owned())
        } else {
            SourceKind::Directory(source_dir.display_path().to_owned())
        },
    })
}

fn compile_prepared(
    prepared: PreparedSource,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    let PreparedSource {
        mounted,
        json_files,
        kind,
    } = prepared;
    let mut seen_ids = BTreeSet::new();
    let mut out = BoundedJsonArray::new();
    if let Some(mounted) = mounted {
        ts::compile_mounted(mounted, &opts.ts_options(), &mut seen_ids, &mut out, budget)?;
    }
    let mut retained_count = 0_usize;
    let mut seen_retained_ids = BTreeSet::new();
    for json_file in &json_files {
        match classify_json_source(json_file, &mut seen_retained_ids)? {
            JsonSourceEntry::Artifact(val) => {
                let label = display_posix_path(&json_file.display_path);
                stream_unique_json_artifact(&val, &label, &mut seen_ids, &mut out, budget)?;
            }
            JsonSourceEntry::RetainedDefinition(doc) => {
                if let (Some(doc), Some(questions)) = (doc, budget.questions.as_mut()) {
                    questions.push(doc);
                }
                retained_count = retained_count.saturating_add(1);
            }
        }
    }
    let label = match kind {
        SourceKind::Project(dir) => {
            if out.is_empty() {
                return Err(AuthoringFailure::Io(format!(
                    "{}: norn.json sources contain no authoring artifacts",
                    dir.display()
                )));
            }
            "merged project artifacts"
        }
        SourceKind::Directory(dir) => {
            if out.is_empty() && retained_count == 0 && !opts.sources.allow_empty {
                return Err(AuthoringFailure::Io(format!(
                    "{}: no .ts or .json authoring artifacts found",
                    dir.display()
                )));
            }
            "compiled directory artifacts"
        }
        SourceKind::File => "typescript compile output",
    };
    out.finish(label, budget).map_err(AuthoringFailure::Io)
}

pub(super) fn compile_single_file_pinned(
    parent_dir: &TrustedDir,
    file_name: &str,
    display_path: &Path,
    opened: std::fs::File,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    let prepared = prepare_file(parent_dir, file_name, display_path, opened, opts, budget)?;
    compile_prepared(prepared, opts, budget)
}

fn prepare_file(
    parent_dir: &TrustedDir,
    file_name: &str,
    display_path: &Path,
    opened: std::fs::File,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<PreparedSource, AuthoringFailure> {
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
    let mounted = ts::mount(
        TsCompileTarget::SingleFile {
            parent_dir,
            file_name,
            display_path,
            content,
        },
        &opts.ts_options(),
        budget,
    )?;
    Ok(PreparedSource {
        mounted: Some(mounted),
        json_files: Vec::new(),
        kind: SourceKind::File,
    })
}

pub(super) fn compile_directory_pinned(
    root_dir: &TrustedDir,
    manifest: Option<&NornAppManifest>,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    let prepared = prepare_directory(root_dir, manifest, opts, budget)?;
    compile_prepared(prepared, opts, budget)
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
    let args = CompileArgs {
        path: path.to_path_buf(),
        scope: CompileScope {
            org: Some(org.to_owned()),
            env: Some(env.to_owned()),
            ..Default::default()
        },
        ..Default::default()
    };
    compile_scope::compile_with_project_scope(&args, None)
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
    let Some((path, dir)) = root.project_parent(boundary)? else {
        return Ok(None);
    };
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
    let manifest = match target {
        PinnedSourceTarget::Directory(dir) if app_root.is_some() => {
            read_norn_manifest_from_dir(dir, budget).map_err(AuthoringFailure::Io)?
        }
        _ => None,
    };
    let default_scope = if req.scope.org.is_none() && req.scope.env.is_none() {
        match (app_root, manifest.as_ref()) {
            (Some(AppRootMatch::SameAsStart), Some(app)) => {
                app.org_id.clone().zip(app.environment_id.clone())
            }
            (Some(matched), _) => {
                read_norn_scope_from_dir(matched.as_dir(project::start_dir(target)), budget)
                    .map_err(AuthoringFailure::Io)?
            }
            (None, _) => None,
        }
    } else {
        None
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

fn prepare_check_target(
    target: PinnedSourceTarget,
    manifest: Option<&NornAppManifest>,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<PreparedSource, AuthoringFailure> {
    match target {
        PinnedSourceTarget::Directory(root_dir) => {
            prepare_directory(&root_dir, manifest, opts, budget)
        }
        PinnedSourceTarget::File {
            parent_dir,
            file_name,
            display_path,
            opened,
        } => prepare_file(&parent_dir, &file_name, &display_path, opened, opts, budget),
    }
}

#[cfg(test)]
pub(crate) fn execute_check_source(req: &CheckSourceRequest<'_>) -> CommandOutput {
    execute_check_source_run(req, crate::red_team::CheckPolicy::default()).output
}

pub(crate) fn execute_check_source_run(
    req: &CheckSourceRequest<'_>,
    policy: CheckPolicy,
) -> CheckRun {
    check_source(req, policy, None).unwrap_or_else(|failure| failure.into_output().into())
}

pub(crate) fn execute_check_source_formatted(
    req: &CheckSourceRequest<'_>,
    policy: CheckPolicy,
    format: Option<CheckFormat>,
) -> CheckRun {
    match format {
        None => execute_check_source_run(req, policy),
        Some(_) => check_source(req, policy, format).unwrap_or_else(|failure| {
            check_artifacts::format_run(failure.into_output().into(), format)
        }),
    }
}

fn check_source(
    req: &CheckSourceRequest<'_>,
    policy: CheckPolicy,
    format: Option<CheckFormat>,
) -> Result<CheckRun, AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    let input_stage = crate::cache::stage("check_source");
    if req.boundary_root.is_none() && crate::cache::active() {
        budget.inputs = Some(std::collections::BTreeMap::new());
    }
    let (target, app_root) = project::check_target(req.source, req.boundary_root, &mut budget)?;
    let start_dir = project::start_dir(&target);
    let (manifest_base_packs, manifest_policy, reachability) = match app_root.as_ref() {
        Some(matched) => base_packs::read_check_manifest(matched.as_dir(start_dir), &mut budget)
            .map_err(AuthoringFailure::Io)?,
        None => (Vec::new(), base_packs::ManifestPolicy::default(), None),
    };
    let (resolved_org, resolved_env, manifest) =
        resolve_check_source_scope(&target, app_root.as_ref(), req, &mut budget)?;
    let raw_context = match req.context {
        Some(path) => crate::cell::read_regular_file_bounded(
            path,
            MAX_CHECK_CONTEXT_BYTES,
            "16 MiB check input limit",
        )
        .map_err(AuthoringFailure::Io)?,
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
    let bases = base_packs::prepare_base_packs(
        app_root.as_ref().map(|matched| matched.as_dir(start_dir)),
        &manifest_base_packs,
        req.base,
        &base_scope,
        &mut budget,
    )?;
    let provenance_root =
        compile_scope::provenance_root(start_dir, app_root.as_ref(), req.boundary_root);
    let timezone = match project::timezone(start_dir, app_root.as_ref(), &mut budget) {
        Ok(timezone) => timezone,
        Err(failure) => return Err(bases.first_failure(&raw_context, failure)),
    };
    let installed = match calendar_day::installed_packs(start_dir, app_root.as_ref(), &mut budget) {
        Ok(installed) => installed,
        Err(error) => return Err(bases.first_failure(&raw_context, AuthoringFailure::Io(error))),
    };
    let opts = CompileDirOptions {
        org: &resolved_org,
        env: &resolved_env,
        boundary_root: req.boundary_root,
        sources: CompileSourceOptions {
            allow_empty: false,
            provenance_root: &provenance_root,
            timezone: timezone.as_deref(),
        },
    };
    let single_file = matches!(&target, PinnedSourceTarget::File { .. });
    let prepared = match prepare_check_target(target, manifest.as_ref(), &opts, &mut budget) {
        Ok(prepared) => prepared,
        Err(failure) => return Err(bases.first_failure(&raw_context, failure)),
    };
    let entry = budget.inputs.take().and_then(|inputs| {
        prepared.cache_entry((
            req,
            &policy,
            format,
            (
                inputs,
                single_file,
                &provenance_root,
                timezone.as_deref(),
                &installed,
            ),
            (&resolved_org, &resolved_env),
            (
                crate::cache::json_key(&raw_context)?,
                &manifest_base_packs,
                bases.key(),
            ),
            manifest_policy,
        ))
    });
    cached_source_run(entry, format, || {
        drop(input_stage);
        let context_json = bases.merge(&raw_context)?;
        let compiled = ts::v2::with_base_context_json(&context_json, || {
            compile_prepared(prepared, &opts, &mut budget)
        });
        let run = match compiled {
            Ok(artifacts) => SourceChecks {
                single_file,
                reachability,
                installed,
                timezone: timezone.as_deref(),
                policy: policy.with_manifest(manifest_policy),
                scope: base_scope.scope,
            }
            .run(&artifacts, context_json),
            Err(failure) => failure.into_output().into(),
        };
        Ok(run)
    })
}

impl PreparedSource {
    fn cache_entry(&self, inputs: impl serde::Serialize) -> Option<crate::cache::Entry> {
        let closure = match &self.mounted {
            Some(mounted) => Some((mounted.closure_hash.as_deref()?, &mounted.source_paths)),
            None => None,
        };
        crate::cache::Entry::new(
            "check_source",
            (
                norn_checker_wasm::version_json(),
                norn_ir::NORN_LIMITS_V1_SHA256,
                closure,
                inputs,
            ),
        )
    }
}

fn cached_source_run(
    entry: Option<crate::cache::Entry>,
    format: Option<CheckFormat>,
    compute: impl FnOnce() -> Result<CheckRun, AuthoringFailure>,
) -> Result<CheckRun, AuthoringFailure> {
    if let Some(hit) = entry
        .as_ref()
        .and_then(|entry| read_source_run(entry, format))
    {
        return Ok(hit);
    }
    let run = compute()?;
    let run = check_artifacts::format_run(run, format);
    if let Some(entry) = entry
        && run.output.exit_code <= 1
    {
        if format.is_some() {
            entry.write_command_output(&run.output);
        } else {
            entry.write(&(
                &run.output,
                &run.artifacts_json,
                &run.context_json,
                run.prove,
            ));
        }
    }
    Ok(run)
}

struct SourceChecks<'a> {
    single_file: bool,
    reachability: Option<relationship_reachability::Policy>,
    installed: Option<Vec<PathBuf>>,
    timezone: Option<&'a str>,
    policy: CheckPolicy,
    scope: ExplicitScope<'a>,
}

impl SourceChecks<'_> {
    fn run(self, artifacts: &str, context: String) -> CheckRun {
        if let Some(policy) = self.reachability
            && let Err(error) = policy.check(artifacts, &context)
        {
            let message = if self.single_file {
                "relationshipReachability requires the whole project to resolve all declared relationships; check the project directory"
            } else {
                &error
            };
            return relationship_reachability::refusal(message).into();
        }
        if let Some(installed) = self.installed
            && let Err(error) = calendar_day::check(&installed, self.timezone, artifacts)
        {
            return relationship_reachability::refusal(&error).into();
        }
        base_packs::run_checked_with_context(&self.policy, artifacts, context, &self.scope)
    }
}

fn read_source_run(entry: &crate::cache::Entry, format: Option<CheckFormat>) -> Option<CheckRun> {
    if format.is_some() {
        return entry.read_command_output().map(Into::into);
    }
    let (output, artifacts_json, context_json, prove) = entry.read()?;
    Some(CheckRun {
        output,
        artifacts_json,
        context_json,
        prove,
    })
}
