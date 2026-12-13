//! Automatic base-pack loading for `norn check` (`--base` and `norn.json` `basePacks`).
//!
//! Each base pack entry may be a `.json` artifact file (single envelope or JSON
//! array of envelopes), a directory of `*.json` artifacts (recursive, bounded,
//! symlink-free), or a `.ts` authoring file or pack directory compiled
//! in-process. All resolved base artifacts are merged into `context.base`
//! before calling the checker so cross-pack `core_preservation`, `core.laws.*`,
//! and canon->`core` link completeness run automatically.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use serde_json::value::RawValue;

use super::fs_io::{
    InvocationBudget, LoadedFile, SourceLang, classify_source_file, is_declaration_file,
    is_json_file, read_opened_file_budgeted, validate_safe_relative,
};
use super::trusted_dir::{
    PinnedSourceTarget, TopLevelScan, TrustedDir, open_source_target_pinned,
    read_files_in_pinned_subdirs,
};
use super::{
    AuthoringFailure, CompileDirOptions, MAX_CHECK_CONTEXT_BYTES, compile_directory_pinned,
    compile_single_file_pinned, read_norn_manifest_from_dir,
};

/// Reusable `--foundation` CLI flag flattened onto commands that accept `--base`.
#[derive(Debug, clap::Args, Default)]
pub(crate) struct FoundationArgs {
    /// Load all canonical foundation packs (`core`, `rea`, `org`, `place`, `time`, `governance`, `agreements`, `goals`, `data`, `quantity-units`, `canon`, `analytics`, `sources`) plus canonical `privacy` marking declarations.
    #[arg(long)]
    pub(crate) foundation: bool,
}

/// Embedded canonical foundation pack artifacts compiled from `registry/catalog.json`.
pub(crate) const FOUNDATION_ARTIFACTS_JSON: &str =
    include_str!(concat!(env!("OUT_DIR"), "/foundation_artifacts.json"));

/// Returns `true` when `path` is the built-in foundation shorthand (`std` or `foundation`).
pub(crate) fn is_foundation_alias(path: &Path) -> bool {
    matches!(path.to_str(), Some("std" | "foundation"))
}

/// Prepend `"std"` to `base` when `--foundation` is active and no foundation alias is already present.
pub(crate) fn expand_foundation_base(foundation: bool, base: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(base.len().saturating_add(usize::from(foundation)));
    if foundation && !base.iter().any(|path| is_foundation_alias(path)) {
        out.push(PathBuf::from("std"));
    }
    out.extend(base.iter().cloned());
    out
}

fn is_shadowed_v2_stub(artifact: &Value, base_names: &BTreeSet<String>) -> bool {
    artifact.get("kind").and_then(Value::as_str) == Some("entity")
        && artifact
            .get("payload")
            .and_then(|payload| payload.get("extensions"))
            .and_then(|ext| ext.get(norn_authoring::v2::EXTENSION_KEY))
            .and_then(|v2| v2.get("synthesizedStub"))
            .and_then(Value::as_bool)
            == Some(true)
        && artifact
            .pointer("/payload/interface/name")
            .and_then(Value::as_str)
            .is_some_and(|name| BTreeSet::contains(base_names, name))
}

fn collect_base_type_names<'a>(entries: impl IntoIterator<Item = &'a Value>) -> BTreeSet<String> {
    let mut base_names = BTreeSet::new();
    for entry in entries {
        if let Some(name) = entry
            .pointer("/payload/interface/name")
            .and_then(Value::as_str)
            .or_else(|| {
                entry
                    .pointer("/payload/objectType/name")
                    .and_then(Value::as_str)
            })
        {
            base_names.insert(name.to_owned());
        }
    }
    base_names
}

/// Drops v2-synthesized empty interface stub envelopes from `artifacts_json`
/// whenever `context_json`'s `base` layer already provides an interface or
/// object type with the same name. Hand-authored interfaces are never touched.
pub(crate) fn strip_shadowed_v2_interface_stubs(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, String> {
    let Ok(context) = serde_json::from_str::<Value>(context_json) else {
        return Ok(artifacts_json.to_owned());
    };
    let Some(base_entries) = context.get("base").and_then(Value::as_array) else {
        return Ok(artifacts_json.to_owned());
    };
    let base_names = collect_base_type_names(base_entries);
    if base_names.is_empty() {
        return Ok(artifacts_json.to_owned());
    }
    let Ok(mut artifacts) = serde_json::from_str::<Vec<Value>>(artifacts_json) else {
        return Ok(artifacts_json.to_owned());
    };
    if !artifacts
        .iter()
        .any(|artifact| is_shadowed_v2_stub(artifact, &base_names))
    {
        return Ok(artifacts_json.to_owned());
    }
    artifacts.retain(|artifact| !is_shadowed_v2_stub(artifact, &base_names));
    serde_json::to_string(&artifacts).map_err(|err| format!("serialize filtered artifacts: {err}"))
}

/// Drops v2-synthesized empty interface stub envelopes from raw `app_artifacts`
/// whenever `base_artifacts` already provides an interface or object type with
/// the same name.
pub(crate) fn strip_shadowed_v2_stubs_raw(
    mut app_artifacts: Vec<Box<RawValue>>,
    base_artifacts: &[Box<RawValue>],
) -> Vec<Box<RawValue>> {
    if app_artifacts.is_empty() || base_artifacts.is_empty() {
        return app_artifacts;
    }
    let parsed_base: Vec<Value> = base_artifacts
        .iter()
        .filter_map(|raw| serde_json::from_str::<Value>(raw.get()).ok())
        .collect();
    let base_names = collect_base_type_names(&parsed_base);
    if base_names.is_empty() {
        return app_artifacts;
    }
    app_artifacts.retain(|raw| {
        serde_json::from_str::<Value>(raw.get())
            .ok()
            .is_none_or(|artifact| !is_shadowed_v2_stub(&artifact, &base_names))
    });
    app_artifacts
}

/// Filter shadowed v2 interface stubs against `context_json` and execute
/// `policy.check`, returning a [`crate::check_render::CheckRun`] carrying the
/// filtered candidate artifacts.
pub(crate) fn run_checked_with_context(
    policy: &crate::red_team::CheckPolicy,
    artifacts: &str,
    context: String,
    scope: &super::ExplicitScope<'_>,
) -> crate::check_render::CheckRun {
    let artifacts = match strip_shadowed_v2_interface_stubs(artifacts, &context) {
        Ok(filtered) => filtered,
        Err(err) => return super::CommandOutput::usage_or_io_error(&err).into(),
    };
    let prove = policy.prove();
    let output = match policy.check(&artifacts, &context, scope) {
        Ok(output) => output,
        Err(err) => super::CommandOutput::usage_or_io_error(&err),
    };
    crate::check_render::CheckRun {
        output,
        artifacts_json: Some(artifacts),
        context_json: Some(context),
        prove,
    }
}

/// Scope and tool options used when compiling `.ts` base packs.
pub(crate) struct BasePackScope<'a> {
    pub(crate) scope: super::ExplicitScope<'a>,
    pub(crate) forbid_unsafe_zen: bool,
    pub(crate) tool_root: Option<&'a Path>,
    pub(crate) boundary_root: Option<&'a Path>,
}

/// Parses the optional `"basePacks"` array from a `norn.json` object, validating
/// every entry as a safe project-relative path (no absolute paths or `..`).
pub(super) fn parse_manifest_base_packs(
    parsed: &Value,
    manifest_display: &Path,
) -> Result<Vec<PathBuf>, String> {
    let Some(raw) = parsed.get("basePacks") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let items = raw.as_array().ok_or_else(|| {
        format!(
            "{}: `basePacks` must be an array of relative path strings",
            manifest_display.display()
        )
    })?;
    let mut base_packs = Vec::with_capacity(items.len());
    for item in items {
        let text = item.as_str().ok_or_else(|| {
            format!(
                "{}: `basePacks` entries must be relative path strings",
                manifest_display.display()
            )
        })?;
        let rel = validate_safe_relative(text)?;
        base_packs.push(rel);
    }
    Ok(base_packs)
}

/// Parses the optional `"strictAnchoring"` boolean from a `norn.json` object.
pub(super) fn parse_manifest_strict_anchoring(
    parsed: &Value,
    manifest_display: &Path,
) -> Result<bool, String> {
    let Some(raw) = parsed.get("strictAnchoring") else {
        return Ok(false);
    };
    if raw.is_null() {
        return Ok(false);
    }
    raw.as_bool().ok_or_else(|| {
        format!(
            "{}: `strictAnchoring` must be a boolean",
            manifest_display.display()
        )
    })
}

/// Parses the optional `"foundation"` boolean from a `norn.json` object.
pub(super) fn parse_manifest_foundation(
    parsed: &Value,
    manifest_display: &Path,
) -> Result<bool, String> {
    let Some(raw) = parsed.get("foundation") else {
        return Ok(false);
    };
    if raw.is_null() {
        return Ok(false);
    }
    raw.as_bool().ok_or_else(|| {
        format!(
            "{}: `foundation` must be a boolean",
            manifest_display.display()
        )
    })
}

/// Reads the optional `"basePacks"`, `"strictAnchoring"`, and `"foundation"` check options from
/// `norn.json` inside `app_root`.
pub(crate) fn read_manifest_check_options_from_dir(
    app_root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<(Vec<PathBuf>, bool), String> {
    let Some(raw) = app_root.try_read_regular_file_rel(Path::new("norn.json"), budget)? else {
        return Ok((Vec::new(), false));
    };
    let manifest_display = app_root.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", manifest_display.display()))?;
    let base_packs = parse_manifest_base_packs(&parsed, &manifest_display)?;
    let strict_anchoring = parse_manifest_strict_anchoring(&parsed, &manifest_display)?;
    let foundation = parse_manifest_foundation(&parsed, &manifest_display)?;
    Ok((
        expand_foundation_base(foundation, &base_packs),
        strict_anchoring,
    ))
}

/// Resolves `norn.json` `basePacks` (strictly inside `app_root`) plus explicit
/// CLI `--base` paths and merges all base artifacts into `context_json`.
pub(crate) fn merge_base_packs_into_context(
    context_json: &str,
    app_root: Option<&TrustedDir>,
    manifest_base_packs: &[PathBuf],
    cli_base_paths: &[PathBuf],
    scope: &BasePackScope<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    let _stage = crate::cache::stage("base_compile");
    if manifest_base_packs.is_empty() && cli_base_paths.is_empty() {
        return Ok(context_json.to_owned());
    }
    let mut loaded: Vec<Box<RawValue>> = Vec::new();
    let mut loaded_foundation = false;
    let mut push_foundation = |out: &mut Vec<Box<RawValue>>| -> Result<(), AuthoringFailure> {
        if loaded_foundation {
            return Ok(());
        }
        loaded_foundation = true;
        push_json_artifacts(Path::new("<foundation>"), FOUNDATION_ARTIFACTS_JSON, out)
            .map_err(AuthoringFailure::Io)
    };
    for rel in manifest_base_packs {
        if is_foundation_alias(rel) {
            push_foundation(&mut loaded)?;
        } else if let Some(root) = app_root {
            let pinned = open_rel_source_target(root, rel).map_err(AuthoringFailure::Io)?;
            load_pinned_base_pack(pinned, scope, budget, &mut loaded)?;
        }
    }
    for path in cli_base_paths {
        if is_foundation_alias(path) {
            push_foundation(&mut loaded)?;
        } else {
            let pinned = open_source_target_pinned(path).map_err(AuthoringFailure::Io)?;
            load_pinned_base_pack(pinned, scope, budget, &mut loaded)?;
        }
    }
    merge_raw_base_artifacts(context_json, loaded).map_err(AuthoringFailure::Io)
}

fn load_pinned_base_pack(
    target: PinnedSourceTarget,
    scope: &BasePackScope<'_>,
    budget: &mut InvocationBudget,
    out: &mut Vec<Box<RawValue>>,
) -> Result<(), AuthoringFailure> {
    match target {
        PinnedSourceTarget::File {
            parent_dir,
            file_name,
            display_path,
            opened,
        } => {
            if is_json_file(&display_path) {
                budget
                    .charge_accepted_file(&display_path)
                    .map_err(AuthoringFailure::Io)?;
                let content = read_opened_file_budgeted(opened, &display_path, budget)
                    .map_err(AuthoringFailure::Io)?;
                push_json_artifacts(&display_path, &content, out).map_err(AuthoringFailure::Io)
            } else if classify_source_file(&display_path).is_some() {
                let (org, env) = require_base_compile_scope(&display_path, None, scope)?;
                let opts = CompileDirOptions {
                    org,
                    env,
                    forbid_unsafe_zen: scope.forbid_unsafe_zen,
                    tool_root: scope.tool_root,
                    boundary_root: scope.boundary_root,
                    sources: crate::authoring::CompileSourceOptions {
                        allow_empty: false,
                        provenance_root: None,
                    },
                };
                let compiled = compile_single_file_pinned(
                    &parent_dir,
                    &file_name,
                    &display_path,
                    opened,
                    &opts,
                    budget,
                )?;
                push_json_artifacts(&display_path, &compiled, out).map_err(AuthoringFailure::Io)
            } else {
                Err(AuthoringFailure::Io(format!(
                    "{}: unsupported base pack file (expected .json, .ts, or .tsx)",
                    display_path.display()
                )))
            }
        }
        PinnedSourceTarget::Directory(root_dir) => {
            load_base_directory(&root_dir, scope, budget, out)
        }
    }
}

fn load_base_directory(
    root_dir: &TrustedDir,
    scope: &BasePackScope<'_>,
    budget: &mut InvocationBudget,
    out: &mut Vec<Box<RawValue>>,
) -> Result<(), AuthoringFailure> {
    let manifest = read_norn_manifest_from_dir(root_dir, budget).map_err(AuthoringFailure::Io)?;
    if let Some(app_manifest) = manifest {
        let (org, env) =
            require_base_compile_scope(root_dir.display_path(), Some(&app_manifest), scope)?;
        let opts = CompileDirOptions {
            org,
            env,
            forbid_unsafe_zen: scope.forbid_unsafe_zen,
            tool_root: scope.tool_root,
            boundary_root: scope.boundary_root,
            sources: crate::authoring::CompileSourceOptions {
                allow_empty: false,
                provenance_root: None,
            },
        };
        let compiled = compile_directory_pinned(root_dir, Some(&app_manifest), &opts, budget)?;
        return push_json_artifacts(root_dir.display_path(), &compiled, out)
            .map_err(AuthoringFailure::Io);
    }

    let top_scan = root_dir
        .scan_top_level(budget)
        .map_err(AuthoringFailure::Io)?;
    if has_authoring_files(&top_scan) {
        let (org, env) = require_base_compile_scope(root_dir.display_path(), None, scope)?;
        let opts = CompileDirOptions {
            org,
            env,
            forbid_unsafe_zen: scope.forbid_unsafe_zen,
            tool_root: scope.tool_root,
            boundary_root: scope.boundary_root,
            sources: crate::authoring::CompileSourceOptions {
                allow_empty: false,
                provenance_root: None,
            },
        };
        let compiled = compile_directory_pinned(root_dir, None, &opts, budget)?;
        return push_json_artifacts(root_dir.display_path(), &compiled, out)
            .map_err(AuthoringFailure::Io);
    }

    let before = out.len();
    let top_json = top_scan
        .files
        .iter()
        .filter(|file| is_json_file(&file.display_path));
    append_base_files(top_json, out).map_err(AuthoringFailure::Io)?;
    let nested_json =
        read_files_in_pinned_subdirs(&top_scan.subdirs, |_name, path| is_json_file(path), budget)
            .map_err(AuthoringFailure::Io)?;
    append_base_files(&nested_json, out).map_err(AuthoringFailure::Io)?;
    require_base_files(root_dir.display_path(), before, out.len()).map_err(AuthoringFailure::Io)
}

fn has_authoring_files(scan: &TopLevelScan) -> bool {
    scan.files.iter().any(|file| {
        let name = file
            .rel_path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .unwrap_or("");
        !is_declaration_file(name)
            && matches!(
                classify_source_file(&file.display_path),
                Some(SourceLang::TypeScript)
            )
    })
}

fn read_base_directory_files(
    scan: TopLevelScan,
    budget: &mut InvocationBudget,
) -> Result<Vec<LoadedFile>, String> {
    let mut files: Vec<_> = scan
        .files
        .into_iter()
        .filter(|file| is_json_file(&file.display_path))
        .collect();
    files.extend(read_files_in_pinned_subdirs(
        &scan.subdirs,
        |_name, path| is_json_file(path),
        budget,
    )?);
    Ok(files)
}

fn append_base_files<'a>(
    files: impl IntoIterator<Item = &'a LoadedFile>,
    out: &mut Vec<Box<RawValue>>,
) -> Result<(), String> {
    for file in files {
        push_json_artifacts(&file.display_path, &file.content, out)?;
    }
    Ok(())
}

fn require_base_files(path: &Path, before: usize, after: usize) -> Result<(), String> {
    if after == before {
        return Err(format!(
            "{}: base pack directory contains no .json or .ts artifacts",
            path.display()
        ));
    }
    Ok(())
}

/// A base pack read from pinned descriptors, ready to hash or merge.
pub(super) struct JsonBasePack {
    pub(super) path: PathBuf,
    pub(super) directory: bool,
    pub(super) files: Vec<LoadedFile>,
}

impl JsonBasePack {
    /// Authoring inputs use the compiler's own dependency cache.
    pub(super) fn read(path: &Path, budget: &mut InvocationBudget) -> Result<Option<Self>, String> {
        if is_foundation_alias(path) {
            return Ok(Some(Self {
                path: PathBuf::from("<foundation>"),
                directory: false,
                files: vec![LoadedFile {
                    display_path: PathBuf::from("<foundation>"),
                    rel_path: PathBuf::new(),
                    content: FOUNDATION_ARTIFACTS_JSON.to_owned(),
                }],
            }));
        }
        let (path, directory, files) = match open_source_target_pinned(path)? {
            PinnedSourceTarget::File {
                display_path,
                opened,
                ..
            } if is_json_file(&display_path) => {
                budget.charge_accepted_file(&display_path)?;
                let content = read_opened_file_budgeted(opened, &display_path, budget)?;
                let file = LoadedFile {
                    display_path: display_path.clone(),
                    rel_path: PathBuf::new(),
                    content,
                };
                (display_path, false, vec![file])
            }
            PinnedSourceTarget::Directory(dir) => {
                if read_norn_manifest_from_dir(&dir, budget)?.is_some() {
                    return Ok(None);
                }
                let scan = dir.scan_top_level(budget)?;
                if has_authoring_files(&scan) {
                    return Ok(None);
                }
                (
                    dir.display_path().to_path_buf(),
                    true,
                    read_base_directory_files(scan, budget)?,
                )
            }
            PinnedSourceTarget::File { .. } => return Ok(None),
        };
        Ok(Some(Self {
            path,
            directory,
            files,
        }))
    }
}

pub(super) fn merge_json_base_packs(
    context: &str,
    packs: &[JsonBasePack],
) -> Result<String, AuthoringFailure> {
    let _stage = crate::cache::stage("base_compile");
    if packs.is_empty() {
        return Ok(context.to_owned());
    }
    let mut loaded = Vec::new();
    for pack in packs {
        let before = loaded.len();
        append_base_files(&pack.files, &mut loaded).map_err(AuthoringFailure::Io)?;
        if pack.directory {
            require_base_files(&pack.path, before, loaded.len()).map_err(AuthoringFailure::Io)?;
        }
    }
    merge_raw_base_artifacts(context, loaded).map_err(AuthoringFailure::Io)
}

fn require_base_compile_scope<'a>(
    display_path: &Path,
    manifest: Option<&'a super::NornAppManifest>,
    scope: &'a BasePackScope<'a>,
) -> Result<(&'a str, &'a str), AuthoringFailure> {
    if let (Some(org), Some(env)) = (scope.scope.org, scope.scope.env) {
        return Ok((org, env));
    }
    if let Some(app) = manifest
        && let (Some(org), Some(env)) = (app.org_id.as_deref(), app.environment_id.as_deref())
    {
        return Ok((org, env));
    }
    Err(AuthoringFailure::Io(format!(
        "{}: compiling authoring --base pack requires explicit scope (use --source with --org/--env or a base pack norn.json scope)",
        display_path.display()
    )))
}

fn push_json_artifacts(
    display_path: &Path,
    text: &str,
    out: &mut Vec<Box<RawValue>>,
) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.starts_with('[') {
        let items: Vec<Box<RawValue>> = serde_json::from_str(trimmed).map_err(|err| {
            format!(
                "{}: invalid JSON artifact array: {err}",
                display_path.display()
            )
        })?;
        for item in items {
            validate_base_artifact_envelope(display_path, item.get())?;
            out.push(item);
        }
        return Ok(());
    }
    if trimmed.starts_with('{') {
        #[derive(serde::Deserialize)]
        struct PackJsonBaseBundle {
            artifacts: Vec<Box<RawValue>>,
        }
        if let Ok(bundle) = serde_json::from_str::<PackJsonBaseBundle>(trimmed) {
            for item in bundle.artifacts {
                validate_base_artifact_envelope(display_path, item.get())?;
                out.push(item);
            }
            return Ok(());
        }
        let item: Box<RawValue> = serde_json::from_str(trimmed)
            .map_err(|err| format!("{}: invalid JSON artifact: {err}", display_path.display()))?;
        validate_base_artifact_envelope(display_path, item.get())?;
        out.push(item);
        return Ok(());
    }
    Err(format!(
        "{}: expected a JSON artifact envelope object or array",
        display_path.display()
    ))
}

fn validate_base_artifact_envelope(display_path: &Path, raw: &str) -> Result<(), String> {
    let _ = serde_json::from_str::<norn_ir::ArtifactEnvelope>(raw).map_err(|err| {
        format!(
            "{}: invalid base artifact envelope: {err}",
            display_path.display()
        )
    })?;
    Ok(())
}

fn merge_raw_base_artifacts(
    context_json: &str,
    extra_base: Vec<Box<RawValue>>,
) -> Result<String, String> {
    let mut fields: BTreeMap<String, Box<RawValue>> = serde_json::from_str(context_json)
        .map_err(|err| format!("invalid context JSON object: {err}"))?;

    let mut merged: Vec<Box<RawValue>> = match fields.remove("base") {
        Some(existing) => serde_json::from_str(existing.get())
            .map_err(|err| format!("invalid context.base array: {err}"))?,
        None => Vec::new(),
    };

    let mut seen_exact: BTreeSet<(String, String, String)> = BTreeSet::new();
    for item in &merged {
        if let Some(key) = exact_artifact_key(item.get()) {
            seen_exact.insert(key);
        }
    }
    for item in extra_base {
        if let Some(key) = exact_artifact_key(item.get())
            && !seen_exact.insert(key)
        {
            continue;
        }
        merged.push(item);
    }

    let base_array_json =
        serde_json::to_string(&merged).map_err(|err| format!("serialize context.base: {err}"))?;
    let base_raw = RawValue::from_string(base_array_json)
        .map_err(|err| format!("wrap context.base: {err}"))?;
    fields.insert("base".to_owned(), base_raw);

    let out =
        serde_json::to_string(&fields).map_err(|err| format!("serialize merged context: {err}"))?;
    let used = u64::try_from(out.len()).map_err(|err| err.to_string())?;
    if used > MAX_CHECK_CONTEXT_BYTES {
        return Err("merged context with base packs exceeds 16 MiB check input limit".to_owned());
    }
    Ok(out)
}

fn exact_artifact_key(raw: &str) -> Option<(String, String, String)> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let id = value.get("artifactId").and_then(Value::as_str)?.to_owned();
    let version = value.get("version").and_then(Value::as_str)?.to_owned();
    let canonical = norn_authoring::compact_canonical_json(&value).ok()?;
    Some((id, version, canonical))
}

fn open_rel_source_target(app_root: &TrustedDir, rel: &Path) -> Result<PinnedSourceTarget, String> {
    let mut segments: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(seg) => segments.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{}: base pack path `{}` must stay inside project root",
                    app_root.display_path().display(),
                    rel.display()
                ));
            }
        }
    }
    let Some(final_seg) = segments.pop() else {
        return Err(format!(
            "{}: base pack path must not be empty",
            app_root.display_path().display()
        ));
    };
    let parent_rel: PathBuf = segments.iter().collect();
    let display_path = app_root.display_path().join(rel);
    open_rel_source_target_impl(app_root, &parent_rel, final_seg, display_path)
}

#[cfg(unix)]
fn open_rel_source_target_impl(
    app_root: &TrustedDir,
    parent_rel: &Path,
    final_seg: &std::ffi::OsStr,
    display_path: PathBuf,
) -> Result<PinnedSourceTarget, String> {
    use super::fs_io::{final_dir_flags, open_entry_no_follow};
    use rustix::fs::{Mode, openat};
    use std::os::fd::OwnedFd;

    let parent_dir = if parent_rel.as_os_str().is_empty() {
        let dup = openat(app_root.as_fd(), ".", final_dir_flags(), Mode::empty())
            .map_err(|err| format!("{}: {err}", app_root.display_path().display()))?;
        TrustedDir::from_fd(dup, app_root.display_path().to_path_buf())
    } else {
        app_root.open_subdir_rel(parent_rel)?
    };
    let opened = open_entry_no_follow(parent_dir.as_fd(), final_seg, &display_path)?;
    let kind = opened
        .metadata()
        .map_err(|err| format!("{}: {err}", display_path.display()))?
        .file_type();
    if kind.is_dir() {
        return Ok(PinnedSourceTarget::Directory(TrustedDir::from_fd(
            OwnedFd::from(opened),
            display_path,
        )));
    }
    if kind.is_file() {
        let file_name = final_seg.to_str().ok_or_else(|| {
            format!(
                "{}: path must end with a UTF-8 file name",
                display_path.display()
            )
        })?;
        return Ok(PinnedSourceTarget::File {
            parent_dir,
            file_name: file_name.to_owned(),
            display_path,
            opened,
        });
    }
    Err(format!(
        "{}: not a regular file or directory",
        display_path.display()
    ))
}

#[cfg(not(unix))]
fn open_rel_source_target_impl(
    app_root: &TrustedDir,
    parent_rel: &Path,
    final_seg: &std::ffi::OsStr,
    display_path: PathBuf,
) -> Result<PinnedSourceTarget, String> {
    let parent_dir = if parent_rel.as_os_str().is_empty() {
        TrustedDir::open(app_root.display_path())?
    } else {
        app_root.open_subdir_rel(parent_rel)?
    };
    let meta = std::fs::symlink_metadata(&display_path)
        .map_err(|err| format!("{}: {err}", display_path.display()))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{}: symlinks are refused", display_path.display()));
    }
    if meta.is_dir() {
        return Ok(PinnedSourceTarget::Directory(TrustedDir::open(
            &display_path,
        )?));
    }
    if meta.is_file() {
        let file_name = final_seg.to_str().ok_or_else(|| {
            format!(
                "{}: path must end with a UTF-8 file name",
                display_path.display()
            )
        })?;
        let opened = std::fs::File::open(&display_path)
            .map_err(|err| format!("{}: {err}", display_path.display()))?;
        return Ok(PinnedSourceTarget::File {
            parent_dir,
            file_name: file_name.to_owned(),
            display_path,
            opened,
        });
    }
    Err(format!(
        "{}: not a regular file or directory",
        display_path.display()
    ))
}

#[cfg(test)]
mod tests {
    use crate::test_support::{TempWorkspace, repo_root, tools_norn_ts_root};
    use std::error::Error;

    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::FoundationArgs;
    use crate::authoring::{CheckSourceRequest, execute_check_source};
    use crate::{CheckArgs, run_check_args};

    type TestResult = Result<(), Box<dyn Error>>;

    const SHARED_TAG_TS: &str = "import { Schema } from \"effect\"; import { Norn } from \"@norn/authoring\";\nexport const SharedTag = Norn.type({ name: \"shared.Tag\", title: \"Shared Tag\", version: \"0.1.0\", properties: Schema.Struct({ id: Schema.String }), identity: [{ name: \"primary\", properties: [\"id\"] }] });\n";
    const APP_ITEM_TS: &str = "import { Schema } from \"effect\"; import { Norn } from \"@norn/authoring\";\nexport const Item = Norn.type({ name: \"app.Item\", title: \"Item\", version: \"0.1.0\", properties: Schema.Struct({ id: Schema.String }), identity: [{ name: \"primary\", properties: [\"id\"] }] });\n";
    const OBS_TS: &str = "import { Schema } from \"effect\"; import { Norn } from \"@norn/authoring\";\nexport const Reading = Norn.type({ name: \"acme.Reading\", role: \"happening\", immutable: true, title: \"Reading\", version: \"0.1.0\", implements: [\"core.Observation\"], properties: Schema.Struct({ observation_id: Schema.String, source_system: Schema.String, source_record: Schema.String, phenomenon_time: Schema.NullOr(Norn.json()), result_time: Schema.NullOr(Schema.Int), knowledge_frontier: Schema.NullOr(Schema.Int), sensor: Schema.String }), identity: [{ name: \"primary\", properties: [\"observation_id\"] }] });\n";

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn manifest_base_packs_loads_ts_base_and_refuses_traversal(generated in "escape[a-z]{4}") {
            let check = || -> TestResult {
                    let scratch = TempWorkspace::new("manifest-base")?;
                    let ts_root = tools_norn_ts_root();
                    let core_units = std::fs::read_to_string(repo_root().join("registry/core/artifacts/core.units.json"))?;
                    scratch.write("vendor/core/core.units.json", &core_units)?;
                    scratch.write("base/common.ts", SHARED_TAG_TS)?;
                    scratch.write("src/item.ts", APP_ITEM_TS)?;
                    for (manifest, tool_root, exit, needle) in [
                        (r#"{"format":"norn-project/1","name":"base-pack-app","sources":["src"],"basePacks":["vendor/core/core.units.json","base/common.ts"],"scope":{"orgId":"local","environmentId":"dev"}}"#, Some(ts_root.as_path()), 0, ""),
                        (r#"{"format":"norn-project/1","name":"bad-base-pack-app","sources":["src"],"basePacks":["../escape"],"scope":{"orgId":"local","environmentId":"dev"}}"#, None, 2, "stay inside"),
                    ] {
                        scratch.write("norn.json", &manifest.replace("escape",&generated))?;
                        let out = execute_check_source(&CheckSourceRequest { source: scratch.path(), context: None, base: &[], scope: crate::authoring::ExplicitScope::default(), forbid_unsafe_zen: false, tool_root, boundary_root: None });
                        assert_eq!(out.exit_code, exit, "stdout={} stderr={}", out.stdout, out.stderr);
                        if !needle.is_empty() { assert!(out.stderr.contains(needle), "{}", out.stderr); }
                    }
                    Ok(())
                };
            check().expect("boundary law");
        }
    }

    fn assert_check_admitted(args: &CheckArgs) -> TestResult {
        let out = run_check_args(args);
        assert_eq!(out.exit_code, 0, "{} {}", out.stdout, out.stderr);
        let report: Value = serde_json::from_str(&out.stdout)?;
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
        Ok(())
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn check_artifacts_merges_cli_base_pack_with_context(generated in "ctx[a-z]{4}[.]json") {
            let check = || -> TestResult {
                let scratch = TempWorkspace::new("artifacts-base")?;
                let mut args = CheckArgs::default();
                args.artifact_input.artifacts = Some(tools_norn_ts_root().join("fixtures/definitions/crm.ir.json"));
                args.artifact_input.context = Some(scratch.write(generated.as_str(), "{}")?);
                args.artifact_input.base = vec![repo_root().join("registry/core/artifacts/core.units.json")];
                args.output.format = crate::check_render::CheckFormat::Json;
                assert_check_admitted(&args)
            };
            check().expect("boundary law");
        }
        #[test]
        fn foundation_shorthand_and_manifest_flag_load_standard_packs(generated in "read[a-z]{4}[.]ts") {
            let check = || -> TestResult {
                    assert!(!super::FOUNDATION_ARTIFACTS_JSON.contains("privacy.reveal.policy"));
                    let scratch = TempWorkspace::new("foundation-shorthand")?;
                    let single = scratch.write(generated.as_str(), OBS_TS)?;
                    let app_dir = scratch.path().join("app");
                    std::fs::create_dir_all(app_dir.join("src"))?;
                    std::fs::write(app_dir.join("norn.json"), r#"{"sources":["src"],"foundation":true,"strictAnchoring":true,"scope":{"orgId":"org_demo","environmentId":"dev"}}"#)?;
                    std::fs::write(app_dir.join("src/reading.ts"), OBS_TS)?;
                    for (src, base, found, scoped) in [(&single, Some("std"), false, true), (&single, Some("foundation"), false, true), (&single, None, true, true), (&app_dir, None, false, false)] {
                        let mut args = CheckArgs::default();
                        args.artifact_input.base = base.into_iter().map(PathBuf::from).collect();
                        args.artifact_input.foundation = FoundationArgs { foundation: found };
                        args.source_input.source = Some(src.clone());
                        if scoped { args.scope.org = Some("org_demo".into()); args.scope.env = Some("dev".into()); args.strict_anchoring = true; }
                        args.output.format = crate::check_render::CheckFormat::Json;
                        assert_check_admitted(&args)?;
                    }
                    let marked_doc = json!([{"irVersion":"0.1","artifactId":"acme.MarkedRecord.entity","kind":"entity","namespace":"acme","name":"MarkedRecord","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"src/marked.ts"},"payload":{"entityVersion":"2.0","objectType":{"name":"acme.MarkedRecord","properties":[{"id":"id","type":{"kind":"text"}},{"id":"c","type":{"kind":"text"},"markings":["pii.contact"]},{"id":"i","type":{"kind":"text"},"markings":["pii.identity"]},{"id":"f","type":{"kind":"text"},"markings":["pii.financial"]},{"id":"cf","type":{"kind":"text"},"markings":["confidential.finance"]},{"id":"h","type":{"kind":"text"},"markings":["pii.health"]}],"identity":[{"name":"primary","properties":["id"]}]}}},{"irVersion":"0.1","artifactId":"acme.marked_record.read.policy","kind":"policy","namespace":"acme","name":"MarkedRecordRead","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"src/marked.ts"},"payload":{"accessVersion":"0.1","policyId":"acme.marked_record.read","rules":[{"ruleId":"read_marked","actions":["norn.read"],"resourceType":"acme.MarkedRecord","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}}]}]}}]);
                    let marked_file = scratch.write("marked.json", &marked_doc.to_string())?;
                    for use_flag in [true, false] {
                        let mut args = CheckArgs::default();
                        args.artifact_input.artifacts = Some(marked_file.clone());
                        args.artifact_input.foundation = FoundationArgs { foundation: use_flag };
                        if !use_flag { args.artifact_input.base = vec![PathBuf::from("std")]; }
                        args.scope.org = Some("org_demo".into()); args.scope.env = Some("dev".into());
                        args.output.format = crate::check_render::CheckFormat::Json;
                        assert_check_admitted(&args)?;
                    }
                    Ok(())
                };
            check().expect("boundary law");
        }
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(2))]
        #[test]
        fn v2_foundation_strict_anchoring_and_stub_stripping(generated in 128_u16..=512) {
            let check = || -> TestResult {
                    let ctx = json!({ "base": [{ "kind": "entity", "payload": { "entityVersion": "2.0", "interface": { "name": "canon.Catalog" } } }, { "kind": "entity", "payload": { "entityVersion": "2.0", "objectType": { "name": "org.OrgUnit" } } }] }).to_string();
                    for (label, artifact, expect_kept) in [
                        ("shadowed_iface_stub", json!({ "kind": "entity", "payload": { "entityVersion": "2.0", "interface": { "name": "canon.Catalog" }, "extensions": { "norn.v2/1.0.0": { "synthesizedStub": true } } } }), false),
                        ("shadowed_obj_stub", json!({ "kind": "entity", "payload": { "entityVersion": "2.0", "interface": { "name": "org.OrgUnit" }, "extensions": { "norn.v2/1.0.0": { "synthesizedStub": true } } } }), false),
                        ("local_stub_kept", json!({ "kind": "entity", "payload": { "entityVersion": "2.0", "interface": { "name": "finance.CashContainer" }, "extensions": { "norn.v2/1.0.0": { "synthesizedStub": true } } } }), true),
                        ("hand_authored_kept", json!({ "kind": "entity", "payload": { "entityVersion": "2.0", "interface": { "name": "canon.Catalog" } } }), true),
                    ] {
                        let parsed: Vec<Value> = serde_json::from_str(&super::strip_shadowed_v2_interface_stubs(&json!([artifact]).to_string(), &ctx)?)?;
                        assert_eq!(parsed.len(), usize::from(expect_kept), "{label}");
                    }
                    let scratch = TempWorkspace::new("v2-foundation-strict")?;
                    let v2_src = "import { Norn, T } from \"@norn/authoring/v2\"\nexport const lib = Norn.domain({ namespace: \"lib\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"lib.clerk\" })\nexport const clerk = Norn.access(lib, { id: \"clerk\", roles: [\"clerk\"] })\nexport const badState = Norn.refusal(lib, { code: \"bad_state\", status: \"conflict\" })\nexport const Book = Norn.object(lib, { name: \"Book\", implements: [\"canon.Catalog\"], properties: { id: T.text({ maxBytes: 64 }), code: T.text({ maxBytes: 32 }), label: T.text({ maxBytes: 120 }) }, lifecycle: { states: [\"open\", \"closed\"], initial: \"open\" } })\nexport const Loan = Norn.object(lib, { name: \"Loan\", implements: [\"core.Conversion\"], properties: { id: T.text({ maxBytes: 64 }), note: T.text({ maxBytes: 120 }) } })\nexport const closeBook = Norn.action(lib, { id: \"close_book\", pins: { book: Book }, refusal: [badState], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.book.status !== \"open\", badState)], write: { book: { status: \"closed\" } } }) })\nexport const reopenBook = Norn.action(lib, { id: \"reopen_book\", pins: { book: Book }, refusal: [badState], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.book.status !== \"closed\", badState)], write: { book: { status: \"open\" } } }) })\n";
                    let ops_src = "import { E, Norn, T } from \"@norn/authoring/v2\"\nexport const ops = Norn.domain({ namespace: \"ops\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"ops.desk\" })\nexport const Branch = Norn.object(ops, { name: \"Branch\", extends: \"org.OrgUnit\", properties: { region: T.text({ maxBytes: 256 }) } })\nexport const BadCode = Norn.refusal(ops, { code: \"bad_code\", status: \"precondition\" })\nexport const tagBranch = Norn.action(ops, { id: \"tag_branch\", pins: { branch: Branch, unit: \"org.OrgUnit\" }, refusal: [BadCode], decide: (ctx) => ({ refuse: [Norn.refuseIf(ctx.unit.unit_code === E.text(\"\"), BadCode)], write: { branch: { region: ctx.unit.parent.display_name } } }) })\nexport const desk = Norn.access(ops, { id: \"desk\", roles: [\"clerk\"] })\n";
                    for (file, body, forbid_dups) in [("lib.ts", v2_src, true), ("ops.ts", ops_src, false)] {
                        let mut args = CheckArgs::default();
                        args.source_input.source = Some(scratch.write(file, &body.replace("maxBytes: 256",&format!("maxBytes: {generated}")))?);
                        args.artifact_input.foundation = FoundationArgs { foundation: true };
                        args.strict_anchoring = true; args.artifact_input.forbid_structural_duplicates = forbid_dups;
                        args.scope.org = Some("org_demo".into()); args.scope.env = Some("dev".into());
                        args.output.format = crate::check_render::CheckFormat::Json;
                        assert_check_admitted(&args)?;
                    }
                    let app = scratch.path().join("art_app");
                    std::fs::create_dir_all(app.join("base"))?; std::fs::create_dir_all(app.join("dist"))?;
                    std::fs::write(app.join("norn.json"), r#"{"sources":["dist"],"basePacks":["base/shared.json"],"scope":{"orgId":"org_demo","environmentId":"dev"}}"#)?;
                    std::fs::write(app.join("base/shared.json"), json!([{"irVersion":"0.1","artifactId":"shared.Tag.interface","kind":"entity","namespace":"shared","name":"Tag","version":"0.1.0","lifecycle":"active","scope":{},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"base/shared.ts"},"payload":{"entityVersion":"2.0","interface":{"name":"shared.Tag","properties":[{"id":"id","type":{"kind":"text"}}]}}}]).to_string())?;
                    let cand = app.join("dist/item.json");
                    std::fs::write(&cand, json!([{"irVersion":"0.1","artifactId":"acme.Item.entity","kind":"entity","namespace":"acme","name":"Item","version":"0.1.0","lifecycle":"draft","scope":{"orgId":"org_demo","environmentId":"dev"},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"dist/item.ts"},"payload":{"entityVersion":"2.0","objectType":{"name":"acme.Item","implements":["shared.Tag"],"properties":[{"id":"id","type":{"kind":"text"}}],"identity":[{"name":"primary","properties":["id"]}]}}}]).to_string())?;
                    let mut art_args = CheckArgs::default(); art_args.artifact_input.artifacts = Some(cand); art_args.output.format = crate::check_render::CheckFormat::Json;
                    assert_check_admitted(&art_args)
                };
            check().expect("boundary law");
        }
    }
}
