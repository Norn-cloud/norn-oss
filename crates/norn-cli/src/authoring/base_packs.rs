use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use super::fs_io::{
    InvocationBudget, LoadedFile, PinnedSourceTarget, SourceLang, TopLevelScan, TrustedDir,
    classify_source_file, is_declaration_file, is_json_file, open_source_target_pinned,
    read_files_in_pinned_subdirs, read_opened_file_budgeted, validate_safe_relative,
};
use super::{
    AuthoringFailure, CompileDirOptions, MAX_CHECK_CONTEXT_BYTES, compile_directory_pinned,
    compile_single_file_pinned, read_norn_manifest_from_dir,
};

#[doc = " Reusable `--foundation` CLI flag flattened onto commands that accept `--base`."]
#[derive(Debug, clap::Args, Default)]
pub(crate) struct FoundationArgs {
    #[doc = " Load all canonical foundation packs (`core`, `rea`, `org`, `place`, `time`, `governance`, `agreements`, `goals`, `data`, `quantity-units`, `canon`, `analytics`, `sources`) plus canonical `privacy` marking declarations."]
    #[arg(long)]
    pub(crate) foundation: bool,
}

const FOUNDATION_ARTIFACTS_ZST: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/foundation_artifacts.json.zst"));

#[expect(
    clippy::expect_used,
    reason = "build.rs validates and compresses UTF-8 JSON bytes embedded at compile time"
)]
pub(crate) fn foundation_artifacts_json() -> &'static str {
    static DECOMPRESSED: OnceLock<String> = OnceLock::new();
    DECOMPRESSED.get_or_init(|| {
        let bytes = zstd::stream::decode_all(FOUNDATION_ARTIFACTS_ZST)
            .expect("embedded foundation_artifacts.json.zst is valid zstd");
        String::from_utf8(bytes).expect("embedded foundation_artifacts.json.zst is valid UTF-8")
    })
}

const FOUNDATION_SHA256: &str = "191496cc03de1d31055e62493673de6161e9ba38a4b2f5d4f377e7d4d40d1f54";

pub(crate) struct FoundationIndex {
    context: String,
    pub(crate) context_hash: String,
    pub(super) entries: Vec<Box<RawValue>>,
    pub(crate) advisory: std::sync::Arc<crate::red_team::AdvisoryContext>,
    names: BTreeSet<String>,
}

static FOUNDATION: OnceLock<Result<FoundationIndex, String>> = OnceLock::new();

pub(crate) fn foundation_index(context: &str) -> Option<&'static FoundationIndex> {
    let index = FOUNDATION.get()?.as_ref().ok()?;
    (index.context == context).then_some(index)
}

fn load_foundation() -> Result<FoundationIndex, String> {
    let text = foundation_artifacts_json();
    let entries: Vec<Box<RawValue>> =
        serde_json::from_str(text).map_err(|error| error.to_string())?;
    let base = entries
        .iter()
        .map(|item| parse_base_artifact_envelope(Path::new("<foundation>"), item.get()))
        .collect::<Result<Vec<_>, _>>()?;
    let mut ids = BTreeSet::new();
    let context = format!(r#"{{"base":{text}}}"#);
    if u64::try_from(context.len()).unwrap_or(u64::MAX) > MAX_CHECK_CONTEXT_BYTES {
        return Err("merged context with base packs exceeds 16 MiB check input limit".to_owned());
    }
    let names = base
        .iter()
        .filter_map(|artifact| {
            let payload = artifact.payload.as_object_map();
            ["interface", "objectType"].into_iter().find_map(|field| {
                Some(
                    payload
                        .get(field)?
                        .as_object()?
                        .get("name")?
                        .as_str()?
                        .to_owned(),
                )
            })
        })
        .collect();
    let simple = !text.contains("synthesizedStub")
        && base
            .iter()
            .all(|artifact| ids.insert(artifact.artifact_id.as_str()));
    if !simple {
        return Err("embedded foundation requires merging".to_owned());
    }
    Ok(FoundationIndex {
        entries,
        context_hash: crate::cache::sha256_hex(context.as_bytes()),
        context,
        names,
        advisory: std::sync::Arc::new(crate::red_team::AdvisoryContext::from(base)),
    })
}

pub(crate) fn is_foundation_alias(path: &Path) -> bool {
    matches!(path.to_str(), Some("std" | "foundation"))
}

pub(crate) fn expand_foundation_base(foundation: bool, base: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(base.len().saturating_add(usize::from(foundation)));
    if foundation && !base.iter().any(|path| is_foundation_alias(path)) {
        out.push(PathBuf::from("std"));
    }
    out.extend(base.iter().cloned());
    out
}

pub(super) fn is_synthesized_entity(artifact: &Value) -> bool {
    artifact.get("kind").and_then(Value::as_str) == Some("entity")
        && artifact
            .get("payload")
            .and_then(|payload| payload.get("extensions"))
            .and_then(|ext| ext.get(norn_authoring::v2::EXTENSION_KEY))
            .and_then(|v2| v2.get("synthesizedStub"))
            .and_then(Value::as_bool)
            == Some(true)
}

pub(super) fn generated_stub_key(value: &Value) -> Option<Value> {
    if !is_synthesized_entity(value) || value.get("lifecycle")?.as_str()? != "draft" {
        return None;
    }
    let name = value.pointer("/payload/interface/name")?.as_str()?;
    let payload = serde_json::json!({
        "entityVersion": "2.0",
        "interface": { "name": name },
        "extensions": { (norn_authoring::v2::EXTENSION_KEY): { "synthesizedStub": true } }
    });
    let provenance = value.get("provenance")?.as_object()?;
    if name.is_empty()
        || value.get("artifactId")?.as_str()? != format!("{name}.entity")
        || value.get("payload")? != &payload
        || provenance.len() != 2
        || provenance.get("source")?.as_str()? != "authoring_sdk"
        || provenance.get("sourcePath")?.as_str()?.is_empty()
    {
        return None;
    }
    let mut key = value.clone();
    key.get_mut("provenance")?
        .as_object_mut()?
        .remove("sourcePath")?;
    Some(key)
}

pub(crate) fn same_generated_interface_stub(left: &str, right: &str) -> bool {
    fn parse(raw: &str) -> Option<Value> {
        generated_stub_key(&serde_json::from_str(raw).ok()?)
    }

    parse(left).is_some_and(|key| parse(right).as_ref() == Some(&key))
}

fn is_shadowed_v2_stub(artifact: &Value, base_names: &BTreeSet<String>) -> bool {
    is_synthesized_entity(artifact)
        && artifact
            .pointer("/payload/interface/name")
            .and_then(Value::as_str)
            .is_some_and(|name| BTreeSet::contains(base_names, name))
}

#[derive(Deserialize)]
struct ContextBaseOnly {
    #[serde(default)]
    base: Vec<BaseEnvelopeNameOnly>,
}

#[derive(Deserialize)]
struct BaseEnvelopeNameOnly {
    #[serde(default)]
    payload: Option<BasePayloadNameOnly>,
}

#[derive(Deserialize)]
struct BasePayloadNameOnly {
    #[serde(default)]
    interface: Option<NamedField>,
    #[serde(default, rename = "objectType")]
    object_type: Option<NamedField>,
}

#[derive(Deserialize)]
struct NamedField {
    #[serde(default)]
    name: Option<String>,
}

fn collect_base_type_names_typed(entries: Vec<BaseEnvelopeNameOnly>) -> BTreeSet<String> {
    let mut base_names = BTreeSet::new();
    for entry in entries {
        if let Some(payload) = entry.payload
            && let Some(name) = payload
                .interface
                .and_then(|i| i.name)
                .or_else(|| payload.object_type.and_then(|o| o.name))
        {
            base_names.insert(name);
        }
    }
    base_names
}

pub(crate) fn strip_shadowed_v2_interface_stubs(
    artifacts_json: &str,
    context_json: &str,
) -> Result<String, String> {
    if !artifacts_json.contains("synthesizedStub")
        || !artifacts_json.contains(norn_authoring::v2::EXTENSION_KEY)
    {
        return Ok(artifacts_json.to_owned());
    }
    let names;
    let base_names = if let Some(index) = foundation_index(context_json) {
        &index.names
    } else {
        let Ok(context) = serde_json::from_str::<ContextBaseOnly>(context_json) else {
            return Ok(artifacts_json.to_owned());
        };
        names = collect_base_type_names_typed(context.base);
        &names
    };
    if base_names.is_empty() {
        return Ok(artifacts_json.to_owned());
    }
    let Ok(mut artifacts) = serde_json::from_str::<Vec<Value>>(artifacts_json) else {
        return Ok(artifacts_json.to_owned());
    };
    if !artifacts
        .iter()
        .any(|artifact| is_shadowed_v2_stub(artifact, base_names))
    {
        return Ok(artifacts_json.to_owned());
    }
    artifacts.retain(|artifact| !is_shadowed_v2_stub(artifact, base_names));
    serde_json::to_string(&artifacts).map_err(|err| format!("serialize filtered artifacts: {err}"))
}

pub(crate) fn strip_shadowed_v2_stubs_raw(
    mut app_artifacts: Vec<Box<RawValue>>,
    base_artifacts: &[Box<RawValue>],
) -> Vec<Box<RawValue>> {
    if app_artifacts.is_empty()
        || base_artifacts.is_empty()
        || !app_artifacts.iter().any(|raw| {
            let text = raw.get();
            text.contains("synthesizedStub") && text.contains(norn_authoring::v2::EXTENSION_KEY)
        })
    {
        return app_artifacts;
    }
    let parsed_base: Vec<BaseEnvelopeNameOnly> = base_artifacts
        .iter()
        .filter_map(|raw| serde_json::from_str::<BaseEnvelopeNameOnly>(raw.get()).ok())
        .collect();
    let base_names = collect_base_type_names_typed(parsed_base);
    if base_names.is_empty() {
        return app_artifacts;
    }
    app_artifacts.retain(|raw| {
        if !raw.get().contains("synthesizedStub") {
            return true;
        }
        serde_json::from_str::<Value>(raw.get())
            .ok()
            .is_none_or(|artifact| !is_shadowed_v2_stub(&artifact, &base_names))
    });
    app_artifacts
}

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

pub(crate) struct BasePackScope<'a> {
    pub(crate) scope: super::ExplicitScope<'a>,
    pub(crate) forbid_unsafe_zen: bool,
    pub(crate) tool_root: Option<&'a Path>,
    pub(crate) boundary_root: Option<&'a Path>,
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) enum AnchoringPolicy {
    #[default]
    Unset,
    DefaultStrict,
    Strict,
    OptedOut,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct ManifestPolicy {
    pub(crate) anchoring: AnchoringPolicy,
    pub(crate) renderer: bool,
}

pub(super) fn parse_manifest_policy(
    parsed: &Value,
    manifest_display: &Path,
) -> Result<ManifestPolicy, String> {
    let anchoring = match manifest_flag(parsed, manifest_display, "strictAnchoring")? {
        None => AnchoringPolicy::DefaultStrict,
        Some(true) => AnchoringPolicy::Strict,
        Some(false) => AnchoringPolicy::OptedOut,
    };
    Ok(ManifestPolicy {
        anchoring,
        renderer: manifest_flag(parsed, manifest_display, "renderer")?.unwrap_or(false),
    })
}

pub(super) fn parse_manifest_foundation(
    parsed: &Value,
    manifest_display: &Path,
) -> Result<bool, String> {
    Ok(manifest_flag(parsed, manifest_display, "foundation")?.unwrap_or(false))
}

fn manifest_flag(parsed: &Value, display: &Path, key: &str) -> Result<Option<bool>, String> {
    match parsed.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(format!("{}: `{key}` must be a boolean", display.display())),
    }
}

pub(crate) fn read_manifest_check_options_from_dir(
    app_root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<(Vec<PathBuf>, ManifestPolicy), String> {
    read_manifest_options(app_root, budget).map(|(packs, policy, _)| (packs, policy))
}

pub(super) fn read_check_manifest(
    app_root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<
    (
        Vec<PathBuf>,
        ManifestPolicy,
        Option<super::relationship_reachability::Policy>,
    ),
    String,
> {
    let (packs, policy, parsed) = read_manifest_options(app_root, budget)?;
    let reachability = parsed
        .as_ref()
        .map(super::relationship_reachability::Policy::from_manifest)
        .transpose()?
        .flatten();
    Ok((packs, policy, reachability))
}

fn read_manifest_options(
    app_root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<(Vec<PathBuf>, ManifestPolicy, Option<Value>), String> {
    let Some(raw) = app_root.try_read_regular_file_rel(Path::new("norn.json"), budget)? else {
        return Ok((Vec::new(), ManifestPolicy::default(), None));
    };
    let manifest_display = app_root.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", manifest_display.display()))?;
    let base_packs = parse_manifest_base_packs(&parsed, &manifest_display)?;
    let policy = parse_manifest_policy(&parsed, &manifest_display)?;
    let foundation = parse_manifest_foundation(&parsed, &manifest_display)?;
    Ok((
        expand_foundation_base(foundation, &base_packs),
        policy,
        Some(parsed),
    ))
}

pub(crate) fn merge_base_packs_into_context(
    context_json: &str,
    app_root: Option<&TrustedDir>,
    manifest_base_packs: &[PathBuf],
    cli_base_paths: &[PathBuf],
    scope: &BasePackScope<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    prepare_base_packs(app_root, manifest_base_packs, cli_base_paths, scope, budget)?
        .merge(context_json)
}

pub(super) struct PreparedBases {
    loaded: Vec<Box<RawValue>>,
    foundation_at: Option<usize>,
    requested: bool,
}

impl PreparedBases {
    pub(super) fn key(&self) -> (Option<(usize, &'static str)>, Vec<String>) {
        (
            self.foundation_at.map(|index| (index, FOUNDATION_SHA256)),
            self.loaded
                .iter()
                .map(|item| crate::cache::sha256_hex(item.get().as_bytes()))
                .collect(),
        )
    }

    pub(super) fn first_failure(
        self,
        context: &str,
        failure: AuthoringFailure,
    ) -> AuthoringFailure {
        self.merge(context).err().unwrap_or(failure)
    }

    pub(super) fn merge(mut self, context: &str) -> Result<String, AuthoringFailure> {
        if !self.requested {
            return Ok(context.to_owned());
        }
        let _stage = crate::cache::stage("base_merge");
        if let Some(at) = self.foundation_at {
            if let Ok(index) = FOUNDATION.get_or_init(load_foundation) {
                if self.loaded.is_empty() && context == "{}" {
                    return Ok(index.context.clone());
                }
                self.loaded.splice(at..at, index.entries.iter().cloned());
            } else {
                let mut entries = Vec::new();
                push_json_artifacts(
                    Path::new("<foundation>"),
                    foundation_artifacts_json(),
                    &mut entries,
                )
                .map_err(AuthoringFailure::Io)?;
                self.loaded.splice(at..at, entries);
            }
        }
        merge_raw_base_artifacts(context, self.loaded).map_err(AuthoringFailure::Io)
    }
}

pub(super) fn prepare_base_packs(
    app_root: Option<&TrustedDir>,
    manifest_base_packs: &[PathBuf],
    cli_base_paths: &[PathBuf],
    scope: &BasePackScope<'_>,
    budget: &mut InvocationBudget,
) -> Result<PreparedBases, AuthoringFailure> {
    let _stage = crate::cache::stage("base_compile");
    let mut loaded = Vec::new();
    let mut foundation_at = None;
    for rel in manifest_base_packs {
        if is_foundation_alias(rel) {
            foundation_at.get_or_insert(loaded.len());
        } else if let Some(root) = app_root {
            let pinned = open_rel_source_target(root, rel).map_err(AuthoringFailure::Io)?;
            load_pinned_base_pack(pinned, scope, budget, &mut loaded)?;
        }
    }
    for path in cli_base_paths {
        if is_foundation_alias(path) {
            foundation_at.get_or_insert(loaded.len());
        } else {
            let pinned = open_source_target_pinned(path).map_err(AuthoringFailure::Io)?;
            load_pinned_base_pack(pinned, scope, budget, &mut loaded)?;
        }
    }
    Ok(PreparedBases {
        loaded,
        foundation_at,
        requested: !manifest_base_packs.is_empty() || !cli_base_paths.is_empty(),
    })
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
                let _ = (scope.forbid_unsafe_zen, scope.tool_root);
                let timezone =
                    super::project::owning_timezone(&parent_dir, scope.boundary_root, budget)?;
                let opts = CompileDirOptions {
                    org,
                    env,
                    boundary_root: scope.boundary_root,
                    sources: crate::authoring::CompileSourceOptions {
                        allow_empty: false,
                        provenance_root: parent_dir.display_path(),
                        timezone: timezone.as_deref(),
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
        let timezone = super::project::owning_timezone(root_dir, scope.boundary_root, budget)?;
        let opts = CompileDirOptions {
            org,
            env,
            boundary_root: scope.boundary_root,
            sources: crate::authoring::CompileSourceOptions {
                allow_empty: false,
                provenance_root: root_dir.display_path(),
                timezone: timezone.as_deref(),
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
        let timezone = super::project::owning_timezone(root_dir, scope.boundary_root, budget)?;
        let opts = CompileDirOptions {
            org,
            env,
            boundary_root: scope.boundary_root,
            sources: crate::authoring::CompileSourceOptions {
                allow_empty: false,
                provenance_root: root_dir.display_path(),
                timezone: timezone.as_deref(),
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

pub(super) struct JsonBasePack {
    pub(super) path: PathBuf,
    pub(super) directory: bool,
    pub(super) files: Vec<LoadedFile>,
}

impl JsonBasePack {
    pub(super) fn read(path: &Path, budget: &mut InvocationBudget) -> Result<Option<Self>, String> {
        if is_foundation_alias(path) {
            return Ok(Some(Self {
                path: PathBuf::from("<foundation>"),
                directory: false,
                files: vec![LoadedFile {
                    display_path: PathBuf::from("<foundation>"),
                    rel_path: PathBuf::new(),
                    content: foundation_artifacts_json().to_owned(),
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
            parse_base_artifact_envelope(display_path, item.get())?;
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
                parse_base_artifact_envelope(display_path, item.get())?;
                out.push(item);
            }
            return Ok(());
        }
        let item: Box<RawValue> = serde_json::from_str(trimmed)
            .map_err(|err| format!("{}: invalid JSON artifact: {err}", display_path.display()))?;
        parse_base_artifact_envelope(display_path, item.get())?;
        out.push(item);
        return Ok(());
    }
    Err(format!(
        "{}: expected a JSON artifact envelope object or array",
        display_path.display()
    ))
}

fn parse_base_artifact_envelope(
    display_path: &Path,
    raw: &str,
) -> Result<norn_ir::ArtifactEnvelope, String> {
    serde_json::from_str(raw).map_err(|err| {
        format!(
            "{}: invalid base artifact envelope: {err}",
            display_path.display()
        )
    })
}

pub(crate) fn remove_shadowed_base_stubs(base: &mut Vec<Box<RawValue>>) {
    if !base.iter().any(|raw| raw.get().contains("synthesizedStub")) {
        return;
    }
    let names: BTreeSet<String> = base
        .iter()
        .filter_map(|raw| {
            let value: Value = serde_json::from_str(raw.get()).ok()?;
            if value.get("kind")?.as_str()? != "entity" || is_synthesized_entity(&value) {
                return None;
            }
            Some(
                value
                    .pointer("/payload/interface/name")?
                    .as_str()?
                    .to_owned(),
            )
        })
        .collect();
    base.retain(|raw| {
        !raw.get().contains("synthesizedStub")
            || serde_json::from_str::<Value>(raw.get())
                .ok()
                .is_none_or(|value| !is_shadowed_v2_stub(&value, &names))
    });
}

fn merge_raw_base_artifacts(
    context_json: &str,
    extra_base: Vec<Box<RawValue>>,
) -> Result<String, String> {
    let mut fields: BTreeMap<String, Box<RawValue>> = serde_json::from_str(context_json)
        .map_err(|err| format!("invalid context JSON object: {err}"))?;

    let merged: Vec<Box<RawValue>> = match fields.remove("base") {
        Some(existing) => serde_json::from_str(existing.get())
            .map_err(|err| format!("invalid context.base array: {err}"))?,
        None => Vec::new(),
    };

    let mut seen = BTreeMap::new();
    let mut unique = Vec::new();
    for item in merged.into_iter().chain(extra_base) {
        if let Some((id, canonical)) = exact_artifact_key(item.get()) {
            match seen.entry(id) {
                std::collections::btree_map::Entry::Occupied(previous) => {
                    if previous.get() != &canonical {
                        return Err(format!(
                            "conflicting base definitions for {}",
                            previous.key()
                        ));
                    }
                    continue;
                }
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(canonical);
                }
            }
        }
        unique.push(item);
    }

    remove_shadowed_base_stubs(&mut unique);
    let base_array_json =
        serde_json::to_string(&unique).map_err(|err| format!("serialize context.base: {err}"))?;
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

fn exact_artifact_key(raw: &str) -> Option<(String, String)> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let id = value.get("artifactId").and_then(Value::as_str)?.to_owned();
    value.get("version").and_then(Value::as_str)?;
    let key = generated_stub_key(&value);
    let canonical = norn_authoring::compact_canonical_json(key.as_ref().unwrap_or(&value)).ok()?;
    Some((id, canonical))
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

fn open_rel_source_target_impl(
    app_root: &TrustedDir,
    parent_rel: &Path,
    final_seg: &std::ffi::OsStr,
    display_path: PathBuf,
) -> Result<PinnedSourceTarget, String> {
    let parent_dir = if parent_rel.as_os_str().is_empty() {
        #[cfg(unix)]
        {
            use super::fs_io::final_dir_flags;
            use rustix::fs::{Mode, openat};
            let dup = openat(app_root.as_fd(), ".", final_dir_flags(), Mode::empty())
                .map_err(|err| format!("{}: {err}", app_root.display_path().display()))?;
            TrustedDir::from_fd(dup, app_root.display_path().to_path_buf())
        }
        #[cfg(not(unix))]
        {
            TrustedDir::open(app_root.display_path())?
        }
    } else {
        app_root.open_subdir_rel(parent_rel)?
    };
    super::fs_io::open_child_target_pinned(parent_dir, final_seg, display_path, false)
}

#[cfg(test)]
mod tests {
    use crate::test_support::{TempWorkspace, repo_root, tools_norn_ts_root};
    use norn_authoring::{EnvelopeOptions, v2};
    use std::error::Error;

    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::FoundationArgs;
    use crate::authoring::tests::check_source;
    use crate::{CheckArgs, run_check_args};

    type TestResult = Result<(), Box<dyn Error>>;

    #[test]
    fn temporal_columns_admit_from_source_and_compiled_artifacts() -> TestResult {
        use crate::authoring::{AuthoringFailure, compile_source_to_json};
        let scratch = TempWorkspace::new("temporal-views")?;
        let source = include_str!("../../../norn-authoring/tests/fixtures/v2/dx/temporal_views.ts");
        let file = scratch.write("events.ts", source)?;
        let docs =
            compile_source_to_json(&file, "org_demo", "dev", false, None).map_err(|error| {
                match error {
                    AuthoringFailure::Diagnostics(message) | AuthoringFailure::Io(message) => {
                        message
                    }
                }
            })?;
        let compiled = scratch.write("events.json", &docs)?;
        for (source, artifacts) in [(Some(file), None), (None, Some(compiled))] {
            admitted(|args| {
                args.source_input.source = source;
                args.artifact_input.artifacts = artifacts;
                args.artifact_input.foundation.foundation = true;
                args.strict_anchoring = true;
                scope(args, "org_demo", "dev");
            })?;
        }
        Ok(())
    }

    #[test]
    fn base_identity_conflicts_are_not_shadowed_by_order() -> TestResult {
        let one = json!({"artifactId":"core.Party.interface","version":"1.0.0"});
        let context = json!({"base":[one]}).to_string();
        let same = serde_json::value::to_raw_value(&one)?;
        let merged = super::merge_raw_base_artifacts(&context, vec![same])?;
        assert_eq!(
            serde_json::from_str::<Value>(&merged)?["base"],
            json!([one])
        );
        let mut other = one;
        other["version"] = json!("2.0.0");
        assert!(
            super::merge_raw_base_artifacts(
                &context,
                vec![serde_json::value::to_raw_value(&other)?]
            )
            .is_err()
        );
        Ok(())
    }

    const SHARED_TAG_TS: &str = "import { Norn, T } from \"@norn/authoring/v2\"\nexport const shared = Norn.domain({ namespace: \"shared\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"shared.desk\" })\nexport const desk = Norn.access(shared, { id: \"desk\", roles: [\"clerk\"] })\nexport const Tag = Norn.object(shared, { name: \"Tag\", implements: [\"shared.TagContract\"], properties: { code: T.text({ maxBytes: 32 }) } })\n";
    const APP_ITEM_TS: &str = "import { Norn, T } from \"@norn/authoring/v2\"\nexport const app = Norn.domain({ namespace: \"app\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"app.desk\" })\nexport const desk = Norn.access(app, { id: \"desk\", roles: [\"clerk\"] })\nexport const Item = Norn.object(app, { name: \"Item\", extends: \"shared.Tag\", implements: [\"shared.TagContract\"], properties: { label: T.text({ maxBytes: 64 }) } })\n";
    const OBS_TS: &str = "import { Norn, T } from \"@norn/authoring/v2\"\nexport const acme = Norn.domain({ namespace: \"acme\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"acme.desk\", timezone: \"UTC\" })\nexport const desk = Norn.access(acme, { id: \"desk\", roles: [\"collector\"] })\nexport const Reading = Norn.object(acme, { name: \"Reading\", implements: [\"data.Observation\"], properties: { observation_id: T.text({ maxBytes: 64 }), source_system: T.text({ maxBytes: 64 }), source_record: T.text({ maxBytes: 64 }), occurred_at: T.named(\"core.time.instant\", T.instant()), observed_at: T.named(\"core.time.instant\", T.instant()), observable_property: T.text({ maxBytes: 64 }), payload_digest: T.text({ maxBytes: 64 }), sensor: T.text({ maxBytes: 64 }) } })\n";

    #[test]
    fn manifest_base_packs_loads_ts_base_and_refuses_traversal() {
        use crate::test_support::{range, rx};
        crate::test_support::assert_hegel(4, |tc| {
            let (depth, escape) = (range(&tc, 1, 3), rx(&tc, "e[a-z]{3,8}"));
            let (org, env) = (rx(&tc, "org_[a-z]{3,6}"), rx(&tc, "[a-z]{3,6}"));
            let (scratch, ts_root) = (TempWorkspace::new("manifest-base")?, tools_norn_ts_root());
            let u = repo_root().join("registry/core/artifacts/core.units.json");
            scratch.write("vendor/core/core.units.json", &std::fs::read_to_string(u)?)?;
            scratch.write("base/common.ts", SHARED_TAG_TS)?;
            scratch.write("src/item.ts", APP_ITEM_TS)?;
            let bad = format!("{}{escape}", "../".repeat(depth));
            for (packs, root, exit, needle) in [
                (
                    json!(["vendor/core/core.units.json", "base/common.ts"]),
                    Some(ts_root.as_path()),
                    0,
                    "",
                ),
                (
                    json!(["vendor/core/core.units.json"]),
                    Some(ts_root.as_path()),
                    1,
                    "",
                ),
                (json!([bad]), None, 2, "stay inside"),
            ] {
                let m = json!({"format":"norn-project/1","name":"base-pack-app","sources":["src"],"basePacks":packs,"strictAnchoring":false,"scope":{"orgId":org,"environmentId":env}});
                scratch.write("norn.json", &m.to_string())?;
                let out = check_source(scratch.path(), None, None, false, root);
                assert_eq!(out.exit_code, exit, "{} {}", out.stdout, out.stderr);
                if exit == 0 {
                    let report: Value = serde_json::from_str(&out.stdout)?;
                    assert_eq!(report["admitted"], true, "{report}");
                }
                if !needle.is_empty() {
                    assert!(out.stderr.contains(needle), "{}", out.stderr);
                }
            }
            Ok(())
        });
    }

    fn admitted(configure: impl FnOnce(&mut CheckArgs)) -> TestResult {
        let mut args = CheckArgs::default();
        args.output.format = crate::check_render::CheckFormat::Json;
        configure(&mut args);
        let out = run_check_args(&args);
        assert_eq!(out.exit_code, 0, "{} {}", out.stdout, out.stderr);
        let report: Value = serde_json::from_str(&out.stdout)?;
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
        Ok(())
    }

    fn scope(args: &mut CheckArgs, org: &str, env: &str) {
        (args.scope.org, args.scope.env) = (Some(org.to_owned()), Some(env.to_owned()));
    }

    fn strict_source(scratch: &TempWorkspace, text: &str) -> Result<Value, Box<dyn Error>> {
        let file = scratch.write("model.ts", text)?;
        let mut args = CheckArgs::default();
        args.output.format = crate::check_render::CheckFormat::Json;
        args.source_input.source = Some(file);
        args.artifact_input.foundation.foundation = true;
        args.strict_anchoring = true;
        scope(&mut args, "org_demo", "dev");
        let out = run_check_args(&args);
        let report: Value = serde_json::from_str(&out.stdout)?;
        assert_eq!(out.exit_code == 0, report["admitted"] == true, "{report}");
        Ok(report)
    }

    #[test]
    fn typed_money_requires_a_reachable_currency_and_explicit_additivity() -> TestResult {
        let scratch = TempWorkspace::new("money-dimensions")?;
        let source = include_str!("../../tests/fixtures/monetary_rows.ts.txt");
        let v2::Outcome::Ok(output) =
            v2::compile_source("/rows.ts", source, &v2::Options::default())
                .map_err(|e| format!("{e:?}"))?
        else {
            return Err("monetary rows refused".into());
        };
        let artifacts = v2::envelopes(&output, &EnvelopeOptions::default())?;
        let client = v2::render_client(&artifacts, "rows.ts")?;
        assert!(client.contains(r#"links: {"lines":{"kind":"links","target":"rows.Line"}}"#));
        assert!(client.contains(r#"links: {"document":{"kind":"link","target":"rows.Invoice"}}"#));
        assert!(client.contains(r#"readonly invoice: ObjectId<"rows.Invoice">"#));
        assert!(client.contains(r#""lines":{"kind":"list""#));
        for decoder in client
            .lines()
            .filter(|line| line.contains("decoder: objectDecoder"))
        {
            assert!(!decoder.contains(r#""lines":"#) && !decoder.contains(r#""document":"#));
        }
        let fee = |member, links, property| {
            let decimal = format!(
                r#"T.decimal({{scale: 2, lo: "0.00", hi: "50.00", currencySource: {{links: [{links}], property: "{property}"}}}})"#
            );
            source.replace(member, &format!("{member}, fee: {decimal}"))
        };
        let line = "amount: money";
        let invoice = "total: money";
        let through_document = fee(line, r#""document""#, "currency");
        let narrow = source.replace("T.currency()", r#"T.enum(["EGP"])"#);
        for text in [source, &through_document, &narrow] {
            let report = strict_source(&scratch, text)?;
            assert_eq!(report["admitted"], true, "{report}");
        }
        let direct = "object_type.validation.interface_property_type_mismatch";
        let invalid = "metric.validation.invalid_currency";
        for (text, code) in [
            (source.replace("additive", "semi_additive"), direct),
            (
                source.replace(
                    r#"currencySource: { links: [], property: "currency" },"#,
                    "",
                ),
                direct,
            ),
            (fee(line, r#""unknown""#, "currency"), invalid),
            (fee(line, "", "amount"), invalid),
            (
                fee(line, "", "denomination")
                    .replace("row_id:", r#"denomination: T.enum(["ZZZ"]), row_id:"#),
                invalid,
            ),
            (fee(invoice, r#""lines""#, "currency"), invalid),
        ] {
            let report = strict_source(&scratch, &text)?;
            assert_eq!(report["admitted"], false, "{report}");
            let diagnostics = report
                .pointer("/diagnostics/diagnostics")
                .and_then(Value::as_array);
            assert!(
                diagnostics.is_some_and(|ds| ds.iter().any(|d| d["code"] == code)),
                "{code}: {report}"
            );
        }
        Ok(())
    }

    #[test]
    fn claim_and_commitment_compose_with_itemized_document() {
        use norn_testkit::hegel::generators as gs;
        crate::test_support::assert_hegel(2, |tc| {
            let valid_code = tc.draw(gs::sampled_from(vec!["EGP", "USD", "EUR", "SAR", "AED"]));
            let bad_code = tc.draw(gs::sampled_from(vec!["ZZZ", "QQQ", "AAA"]));
            let scratch = TempWorkspace::new("multi-anchor")?;
            let source = include_str!("../../tests/fixtures/multi_anchor.ts.txt");
            let narrow = source.replace("T.currency()", &format!(r#"T.enum(["{valid_code}"])"#));
            let named = source.replace(
                "T.currency()",
                r#"T.named("iso4217.currency_code", T.currency())"#,
            );
            let narrower_scale = source.replace(
                "scale: 6,\n  lo: \"0.000001\",\n  hi: \"10000.000000\",",
                "scale: 2,\n  lo: \"0.01\",\n  hi: \"10000.00\",",
            );
            for text in [source, &narrow, &named, &narrower_scale] {
                let report = strict_source(&scratch, text)?;
                assert_eq!(report["admitted"], true, "{report}");
            }
            let mismatch = "object_type.validation.interface_property_type_mismatch";
            let widens = "object_type.validation.interface_property_widens_nullability";
            for (text, code) in [
                (
                    source.replace("T.currency()", &format!(r#"T.enum(["{bad_code}"])"#)),
                    mismatch,
                ),
                (
                    source.replace(
                        "T.currency()",
                        r#"T.named("core.code", T.text({ maxBytes: 16 }))"#,
                    ),
                    mismatch,
                ),
                (
                    source.replacen(
                        "currency: T.currency(),",
                        "currency: T.option(T.currency()),",
                        2,
                    ),
                    widens,
                ),
                (
                    source.replace(
                        r#"  currencySource: { links: [], property: "currency" },
  additivity: { kind: "additive" },
})
const commitmentQty"#,
                        r#"  additivity: { kind: "additive" },
})
const commitmentQty"#,
                    ),
                    mismatch,
                ),
                (
                    source.replace(
                        "scale: 6,\n  lo: \"0.000001\",\n  hi: \"10000.000000\",",
                        "scale: 7,\n  lo: \"0.0000001\",\n  hi: \"10000.0000000\",",
                    ),
                    mismatch,
                ),
            ] {
                let report = strict_source(&scratch, &text)?;
                assert_eq!(report["admitted"], false, "{report}");
                let diagnostics = report
                    .pointer("/diagnostics/diagnostics")
                    .and_then(Value::as_array);
                assert!(
                    diagnostics.is_some_and(|ds| ds.iter().any(|d| d["code"] == code)),
                    "{code}: {report}"
                );
            }
            Ok(())
        });
    }

    #[test]
    fn named_fields_bind_the_scoped_registry_and_report_all_bad_sites() -> TestResult {
        let scratch = TempWorkspace::new("named-properties")?;
        let source = include_str!("../../tests/fixtures/named_properties.ts.txt");
        let check = |text: &str| strict_source(&scratch, text);
        let report = check(source)?;
        assert_eq!(report["admitted"], true, "{report}");
        for (old, new) in [
            ("T.text({ maxBytes: 96 })", "T.bool()"),
            ("T.enum([\"g\"])", "T.enum([\"g\", \" \"])"),
            ("T.instant()", "T.date()"),
            ("scale: 6", "scale: 7"),
            ("core.display_name", "demo.unknown"),
        ] {
            let refused = check(&source.replace(old, new))?;
            assert_eq!(refused["admitted"], false, "{new}: {refused}");
        }
        let missing = check(&source.replace(
            r#"display_name: T.named("core.display_name", T.text({ maxBytes: 96 })), kind: T.enum(["person"])"#,
            "other: T.bool()",
        ))?;
        let missing = missing
            .pointer("/diagnostics/diagnostics")
            .and_then(Value::as_array)
            .ok_or("missing diagnostics")?;
        assert_eq!(
            missing
                .iter()
                .filter(|d| d["code"] == "object_type.validation.missing_interface_property")
                .count(),
            2,
            "{missing:?}"
        );
        let inline = source
            .replace("T.named(\"core.time.instant\", T.instant())", "T.instant()")
            .replace(
                "T.named(\"core.code\", T.enum([\"clerk\"]))",
                "T.enum([\"clerk\"])",
            )
            .replace("T.named(\"iso8601.date\", T.date())", "T.date()")
            .replace(
                "T.named(\"iso8601.date\", T.option(T.date()))",
                "T.option(T.date())",
            );
        let report = check(&inline)?;
        let sites = report
            .pointer("/diagnostics/diagnostics")
            .and_then(Value::as_array)
            .ok_or("missing diagnostics")?
            .iter()
            .filter(|d| d["code"] == "object_type.validation.interface_property_type_mismatch")
            .map(|d| (d["artifactId"].as_str(), d["span"]["pointer"].as_str()))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(sites.len(), 5, "{report}");
        assert!(
            sites
                .iter()
                .all(|(_, p)| p.is_some_and(|s| s.ends_with("/type")))
        );
        let inherited = source
            .replace(
                "name: \"Member\",",
                "name: \"Member\", extends: \"party.Organization\",",
            )
            .replace(
                "display_name: T.named(\"core.display_name\", T.text({ maxBytes: 96 })), ",
                "",
            )
            .replace("\"person\"", "\"organization\"");
        let report = check(&format!(
            r#"{inherited}
export const add = Norn.action(demo, {{
  id: "add", produces: {{ row: Member }},
  decide: (ctx) => ({{ write: {{ row: {{ display_name: "Example", id: "x", kind: "organization" }} }} }}),
}})"#
        ))?;
        assert_eq!(report["admitted"], true, "{report}");
        Ok(())
    }

    #[test]
    fn monetary_views_require_a_fixed_or_visible_currency() -> TestResult {
        let scratch = TempWorkspace::new("view-currencies")?;
        let fixture = include_str!("../../tests/fixtures/monetary_rows.ts.txt")
            .replace("import { E,", "import { Agg, E,");
        let fee = r#"fee: T.decimal({scale:2,lo:"0.00",hi:"50.00",currencySource:{property:"currency"},additivity:{kind:"additive"}})"#;
        let base = fixture.replace("amount: money,", &format!("amount: money, {fee},"));
        let inherited = format!(
            "{base}\n{}",
            r#"export const Child=Norn.object(rows,{name:"Child",extends:Line,properties:{site: T.text({maxBytes: 16})}})"#
        );
        let linked = base.replace(
            "currencySource:{property:",
            r#"currencySource:{links:["document"],property:"#,
        );
        let single = linked.replace("T.currency()", r#"T.enum(["EGP"])"#);
        let non = base.replace(
            r#"additivity:{kind:"additive"}"#,
            r#"additivity:{kind:"non_additive"}"#,
        );
        let undeclared = base.replace(r#",additivity:{kind:"additive"}"#, "");
        let split = r#"groupBy:["currency"],"#;
        let total = r#"code:r=>r.currency,value:Agg.sum("fee"),"#;
        let sum = r#"value:Agg.sum("fee"),"#;
        let mismatch = "metric.validation.currency_source_mismatch";
        let cases = [
            (&base, "Line", split, total, ""),
            (&base, "Line", "", "", ""),
            (
                &base,
                "Line",
                r#"where:r=>r.position>0 && "USD"===r.currency,"#,
                sum,
                "",
            ),
            (&base, "Line", split, sum, mismatch),
            (
                &base,
                "Line",
                r#"groupBy:["row_id"],"#,
                r#"currency:r=>r.row_id,value:Agg.sum("fee"),"#,
                mismatch,
            ),
            (
                &base,
                "Line",
                r#"where:r=>r.currency==="EGP" || r.currency==="USD","#,
                sum,
                mismatch,
            ),
            (&base, "Line", "", r#"value:Agg.min("fee"),"#, mismatch),
            (&base, "Line", "", r#"value:Agg.max("fee"),"#, mismatch),
            (&inherited, "Child", "", sum, mismatch),
            (&inherited, "Child", split, total, ""),
            (&linked, "Line", split, total, mismatch),
            (&single, "Line", "", sum, ""),
            (
                &non,
                "Line",
                split,
                total,
                "metric.validation.invalid_additivity",
            ),
            (
                &undeclared,
                "Line",
                split,
                total,
                "metric.validation.undeclared_additivity",
            ),
        ];
        for (model, from, clause, select, code) in cases {
            let text = format!(
                r#"{model}
export const totals=Norn.view(rows,{{id:"totals",from:{from},{clause}select:{{{select}n:Agg.count()}}}})"#
            );
            let report = strict_source(&scratch, &text)?;
            assert_eq!(
                report["admitted"],
                code.is_empty(),
                "{from} {clause} {select}: {report}"
            );
            if !code.is_empty() {
                let findings = report
                    .pointer("/diagnostics/diagnostics")
                    .and_then(Value::as_array);
                assert!(
                    findings.is_some_and(|ds| ds.iter().any(|d| d["code"] == code)),
                    "{code}: {report}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn embedded_foundation_matches_cache_digest_and_general_merge() -> TestResult {
        assert_eq!(
            crate::cache::sha256_hex(super::foundation_artifacts_json().as_bytes()),
            super::FOUNDATION_SHA256
        );
        let index = super::load_foundation()?;
        assert_eq!(
            super::merge_raw_base_artifacts("{}", index.entries)?,
            index.context
        );
        let parsed: super::ContextBaseOnly = serde_json::from_str(&index.context)?;
        assert_eq!(
            super::collect_base_type_names_typed(parsed.base),
            index.names
        );
        Ok(())
    }

    fn cached_check(
        source: &std::path::Path,
        base: &[PathBuf],
        strict: bool,
        format: Option<crate::check_render::CheckFormat>,
    ) -> crate::check_render::CheckRun {
        use crate::authoring::{CheckSourceRequest, ExplicitScope, execute_check_source_formatted};
        let args = CheckArgs {
            strict_anchoring: strict,
            ..CheckArgs::default()
        };
        execute_check_source_formatted(
            &CheckSourceRequest {
                source: Some(source),
                context: None,
                base,
                scope: ExplicitScope {
                    org: Some("org_demo"),
                    env: Some("dev"),
                },
                forbid_unsafe_zen: false,
                tool_root: None,
                boundary_root: None,
            },
            crate::red_team::CheckPolicy::from(&args),
            format,
        )
    }

    #[test]
    fn relative_source_cache_isolates_project_paths() -> TestResult {
        use crate::authoring::{
            CompileDirOptions, CompileSourceOptions, ExplicitScope, InvocationBudget, TrustedDir,
            cached_source_run, compile_prepared, prepare_check_target, ts,
        };
        use std::path::Path;
        let scratch = TempWorkspace::new("source-paths")?;
        for name in ["x", "y"] {
            scratch.write(&format!("{name}/model.ts"), OBS_TS)?;
        }
        let opts = CompileDirOptions {
            org: "org_demo",
            env: "dev",
            boundary_root: None,
            sources: CompileSourceOptions {
                allow_empty: false,
                provenance_root: scratch.path(),
                timezone: None,
            },
        };
        let scope = ExplicitScope {
            org: Some(opts.org),
            env: Some(opts.env),
        };
        let check = |name: &str| -> Result<String, Box<dyn Error>> {
            let cwd = TrustedDir::open(&scratch.path().join(name))?;
            let relative = Path::new("model.ts");
            let mut budget = InvocationBudget::new();
            let target = super::open_rel_source_target(&cwd, relative)?;
            let prepared = prepare_check_target(target, None, &opts, &mut budget)
                .map_err(|error| format!("{:?}", error.into_output()))?;
            let entry = prepared.cache_entry((relative, &scope));
            let run = cached_source_run(entry, None, || {
                let context = super::PreparedBases {
                    loaded: Vec::new(),
                    foundation_at: Some(0),
                    requested: true,
                }
                .merge("{}")?;
                let artifacts = ts::v2::with_base_context_json(&context, || {
                    compile_prepared(prepared, &opts, &mut budget)
                })?;
                Ok(super::run_checked_with_context(
                    &crate::red_team::CheckPolicy::default(),
                    &artifacts,
                    context,
                    &scope,
                ))
            })
            .map_err(|error| format!("{:?}", error.into_output()))?;
            assert_eq!(run.output.exit_code, 0, "{:?}", run.output);
            let artifacts: Vec<Value> =
                serde_json::from_str(run.artifacts_json.as_deref().ok_or("missing artifacts")?)?;
            let expected = format!("{name}/model.ts");
            assert!(artifacts.iter().any(|artifact| {
                artifact
                    .pointer("/provenance/sourcePath")
                    .and_then(Value::as_str)
                    == Some(expected.as_str())
            }));
            let report: Value = serde_json::from_str(&run.output.stdout)?;
            Ok(report
                .get("receiptSha256")
                .and_then(Value::as_str)
                .ok_or("missing receipt")?
                .to_owned())
        };
        crate::cache::with_test_cache(&scratch.path().join("cache"), || -> TestResult {
            let x = check("x")?;
            let y = check("y")?;
            assert_ne!(x, y);
            assert_eq!(check("x")?, x);
            assert_eq!(check("y")?, y);
            assert_eq!(crate::cache::counts("check_source"), (2, 2));
            Ok(())
        })
    }

    #[test]
    fn source_hits_replay_receipts_refusals_and_rendered_bytes() -> TestResult {
        use crate::check_render::{CheckFormat, render_run};
        let scratch = TempWorkspace::new("source-replay")?;
        let file = scratch.write("model.ts", OBS_TS)?;
        for (base, code) in [(vec![PathBuf::from("foundation")], 0), (vec![], 1)] {
            let raw = cached_check(&file, &base, true, None);
            assert_eq!(raw.output.exit_code, code, "{:?}", raw.output);
            let report: Value = serde_json::from_str(&raw.output.stdout)?;
            assert!(report.get("diagnostics").is_some());
            if code == 0 {
                assert!(report.get("receiptSha256").is_some_and(Value::is_string));
            }
            crate::cache::with_test_cache(&scratch.path().join(format!("cache-{code}")), || {
                for (i, format) in [
                    None,
                    Some(CheckFormat::Text),
                    Some(CheckFormat::Compact),
                    Some(CheckFormat::Json),
                ]
                .into_iter()
                .enumerate()
                {
                    let cold = cached_check(&file, &base, true, format);
                    let warm = cached_check(&file, &base, true, format);
                    assert_eq!(cold.output, warm.output);
                    assert_eq!(cold.artifacts_json, warm.artifacts_json);
                    assert_eq!(cold.context_json, warm.context_json);
                    let expected = match format {
                        None => raw.output.clone(),
                        Some(format) => render_run(
                            crate::check_render::CheckRun {
                                output: raw.output.clone(),
                                artifacts_json: raw.artifacts_json.clone(),
                                context_json: raw.context_json.clone(),
                                prove: raw.prove,
                            },
                            format,
                        ),
                    };
                    assert_eq!(expected, warm.output);
                    let runs = i.saturating_add(1);
                    assert_eq!(crate::cache::counts("check_source"), (runs, runs));
                }
            });
        }
        Ok(())
    }

    #[test]
    fn source_key_tracks_files_bases_and_flags_and_repairs_corruption() -> TestResult {
        use crate::check_render::CheckFormat;
        let scratch = TempWorkspace::new("source-mutations")?;
        let root = scratch.path().join("src");
        let source = scratch.write("src/model.ts", OBS_TS)?;
        let base = scratch.write("extra.json", "[]")?;
        let dir = scratch.path().join("cache");
        crate::cache::with_test_cache(&dir, || -> TestResult {
            let run = |strict| {
                cached_check(
                    &root,
                    std::slice::from_ref(&base),
                    strict,
                    Some(CheckFormat::Json),
                )
                .output
            };
            let cold = run(true);
            assert_eq!(cold.exit_code, 1, "{cold:?}");
            let entry = std::fs::read_dir(dir.join("check_source"))?
                .next()
                .ok_or("missing source entry")??
                .path();
            let original = std::fs::read(&entry)?;
            let mut corrupted = original.clone();
            *corrupted.last_mut().ok_or("empty entry")? ^= 1;
            std::fs::write(&entry, corrupted)?;
            assert_eq!(run(true), cold);
            assert_eq!(std::fs::read(&entry)?, original);
            assert_eq!(run(true), cold);
            assert_eq!(crate::cache::counts("check_source"), (1, 2));
            std::fs::write(&source, format!("{OBS_TS}\n"))?;
            assert_eq!(run(true).exit_code, 1);
            std::fs::write(&base, "[ ]")?;
            assert_eq!(run(true).exit_code, 1);
            let relaxed = run(false);
            assert_eq!(crate::cache::counts("check_source"), (1, 5));
            assert_eq!(run(false), relaxed);
            let retained = r#"{"kind":"approval","id":"same","payload":{}}"#;
            std::fs::write(root.join("first.json"), retained)?;
            std::fs::write(root.join("duplicate.json"), retained)?;
            let duplicate = run(false);
            assert_eq!(duplicate.exit_code, 1, "{duplicate:?}");
            assert_eq!(run(false), duplicate);
            assert_eq!(crate::cache::counts("check_source"), (3, 6));
            Ok(())
        })
    }

    #[test]
    fn manifest_refusals_replay_stderr_and_track_policy_changes() -> TestResult {
        use crate::check_render::CheckFormat;
        let scratch = TempWorkspace::new("source-policy")?;
        let root = scratch.path().join("app");
        scratch.write("app/src/model.ts", OBS_TS)?;
        crate::cache::with_test_cache(&scratch.path().join("cache"), || -> TestResult {
            for name in ["missing.One", "missing.Two"] {
                let manifest = json!({"sources":["src"],"relationshipReachability":{"roots":[name],"namespaces":["acme"],"direction":"either"}});
                std::fs::write(root.join("norn.json"), manifest.to_string())?;
                let run = || cached_check(&root, &[], false, Some(CheckFormat::Text)).output;
                let cold = run();
                assert_eq!(cold.exit_code, 1, "{cold:?}");
                assert!(cold.stderr.contains(name), "{cold:?}");
                assert_eq!(run(), cold);
            }
            assert_eq!(crate::cache::counts("check_source"), (2, 2));
            Ok(())
        })
    }

    #[cfg(unix)]
    #[test]
    fn untrusted_cache_falls_back_to_no_cache_with_identical_check_output() -> TestResult {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        use clap::Parser as _;

        use crate::check_render::CheckFormat;

        let scratch = TempWorkspace::new("source-cache-trust")?;
        let file = scratch.write("model.ts", OBS_TS)?;
        let base = vec![PathBuf::from("foundation")];
        let expected_ok = cached_check(&file, &base, true, Some(CheckFormat::Json)).output;
        assert_eq!(expected_ok.exit_code, 0, "{expected_ok:?}");
        let expected_fail = cached_check(&file, &[], true, Some(CheckFormat::Text)).output;
        assert_eq!(expected_fail.exit_code, 1, "{expected_fail:?}");

        let writable = scratch.path().join("group-writable-cache");
        std::fs::create_dir(&writable)?;
        std::fs::set_permissions(&writable, std::fs::Permissions::from_mode(0o775))?;
        let link_target = scratch.path().join("link-target");
        std::fs::create_dir(&link_target)?;
        std::fs::set_permissions(&link_target, std::fs::Permissions::from_mode(0o700))?;
        let symlink_cache = scratch.path().join("symlink-cache");
        symlink(&link_target, &symlink_cache)?;

        for untrusted in [&writable, &symlink_cache] {
            let cli = crate::Cli::try_parse_from([
                "norn",
                "check",
                "--cache-dir",
                untrusted.to_str().ok_or("utf8 path")?,
                "--source",
                "model.ts",
            ])?;
            crate::cache::Context::current().run(|| {
                crate::cache::begin(cli.cache, false);
                assert_eq!(
                    cached_check(&file, &base, true, Some(CheckFormat::Json)).output,
                    expected_ok
                );
                assert_eq!(
                    cached_check(&file, &[], true, Some(CheckFormat::Text)).output,
                    expected_fail
                );
                assert_eq!(crate::cache::warnings().len(), 1);
            });
            crate::cache::with_test_env_cache_dir(untrusted, || {
                assert_eq!(
                    cached_check(&file, &base, true, Some(CheckFormat::Json)).output,
                    expected_ok
                );
                assert_eq!(crate::cache::warnings().len(), 1);
            });
        }
        assert_eq!(std::fs::read_dir(&writable)?.count(), 0);
        assert_eq!(std::fs::read_dir(&link_target)?.count(), 0);

        let private_dir = scratch.path().join("private-cache");
        crate::cache::with_test_cache(&private_dir, || {
            assert_eq!(
                cached_check(&file, &base, true, Some(CheckFormat::Json)).output,
                expected_ok
            );
            assert_eq!(
                cached_check(&file, &base, true, Some(CheckFormat::Json)).output,
                expected_ok
            );
            assert_eq!(crate::cache::counts("check_source"), (1, 1));
            assert_eq!(crate::cache::warnings(), Vec::<String>::new());
        });

        let entry_path = std::fs::read_dir(private_dir.join("check_source"))?
            .next()
            .ok_or("missing cache entry")??
            .path();
        std::fs::set_permissions(&entry_path, std::fs::Permissions::from_mode(0o620))?;
        crate::cache::with_test_cache(&private_dir, || {
            assert_eq!(
                cached_check(&file, &base, true, Some(CheckFormat::Json)).output,
                expected_ok
            );
            assert_eq!(crate::cache::warnings().len(), 1);
        });
        Ok(())
    }

    #[test]
    fn foundation_shorthand_and_manifest_flag_load_standard_packs() {
        use crate::test_support::rx;
        crate::test_support::assert_hegel(4, |tc| {
            let (file, prop) = (rx(&tc, "read[a-z]{2,6}[.]ts"), rx(&tc, "p[a-z]{2,6}"));
            let (org, env) = (rx(&tc, "org_[a-z]{3,6}"), rx(&tc, "[a-z]{3,6}"));
            assert!(!super::foundation_artifacts_json().contains("privacy.reveal.policy"));
            let scratch = TempWorkspace::new("foundation-shorthand")?;
            let single = scratch.write(&file, OBS_TS)?;
            let app_dir = scratch.path().join("app");
            std::fs::create_dir_all(app_dir.join("src"))?;
            let m = json!({"sources":["src"],"foundation":true,"strictAnchoring":true,"scope":{"orgId":org,"environmentId":env}});
            std::fs::write(app_dir.join("norn.json"), m.to_string())?;
            std::fs::write(app_dir.join(format!("src/{file}")), OBS_TS)?;
            for (src, base, found, scoped) in [
                (&single, Some("std"), false, true),
                (&single, Some("foundation"), false, true),
                (&single, None, true, true),
                (&app_dir, None, false, false),
            ] {
                admitted(|a| {
                    a.artifact_input.base = base.into_iter().map(PathBuf::from).collect();
                    a.artifact_input.foundation = FoundationArgs { foundation: found };
                    a.source_input.source = Some(src.clone());
                    if scoped {
                        scope(a, &org, &env);
                        a.strict_anchoring = true;
                    }
                })?;
            }
            let mut missing_base = CheckArgs::default();
            missing_base.output.format = crate::check_render::CheckFormat::Json;
            missing_base.source_input.source = Some(single);
            missing_base.strict_anchoring = true;
            scope(&mut missing_base, &org, &env);
            let refused = run_check_args(&missing_base);
            assert_eq!(
                refused.exit_code, 1,
                "{} {}",
                refused.stdout, refused.stderr
            );
            let refused_report: Value = serde_json::from_str(&refused.stdout)?;
            assert_eq!(refused_report["admitted"], false, "{refused_report}");
            let marked = json!([{"irVersion":"0.1","artifactId":"acme.MarkedRecord.entity","kind":"entity","namespace":"acme","name":"MarkedRecord","version":"0.1.0","lifecycle":"draft","scope":{"orgId":org,"environmentId":env},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"src/marked.ts"},"payload":{"entityVersion":"2.0","objectType":{"name":"acme.MarkedRecord","properties":[{"id":"id","type":{"kind":"text"}},{"id":prop,"type":{"kind":"text"},"markings":["pii.contact","pii.identity","pii.financial","confidential.finance","pii.health"]}],"identity":[{"name":"primary","properties":["id"]}]}}},{"irVersion":"0.1","artifactId":"acme.marked_record.read.policy","kind":"policy","namespace":"acme","name":"MarkedRecordRead","version":"0.1.0","lifecycle":"draft","scope":{"orgId":org,"environmentId":env},"dependencies":[],"provenance":{"source":"authoring_sdk","sourcePath":"src/marked.ts"},"payload":{"accessVersion":"0.1","policyId":"acme.marked_record.read","rules":[{"ruleId":"read_marked","actions":["norn.read"],"resourceType":"acme.MarkedRecord","scope":{"dimensions":["org","environment"]},"allOf":[{"role":{"anyOf":["member"]}}]}]}}]);
            let mf = scratch.write("marked.json", &marked.to_string())?;
            for f in [true, false] {
                admitted(|a| {
                    a.artifact_input.artifacts = Some(mf.clone());
                    a.artifact_input.foundation = FoundationArgs { foundation: f };
                    a.artifact_input.base =
                        (!f).then(|| PathBuf::from("std")).into_iter().collect();
                    scope(a, &org, &env);
                })?;
            }
            Ok(())
        });
    }

    #[test]
    fn only_real_installed_interfaces_replace_base_stubs() -> TestResult {
        let stub = json!({"kind":"entity","payload":{"interface":{"name":"demo.Item"},"extensions":{"norn.v2/1.0.0":{"synthesizedStub":true}}}});
        let real = json!({"kind":"entity","payload":{"interface":{"name":"demo.Item"}}});
        for (entries, expected) in [
            (json!([stub, real]), &real),
            (json!([real, stub]), &real),
            (json!([stub]), &stub),
        ] {
            let raw = serde_json::from_str(&entries.to_string())?;
            let merged = super::merge_raw_base_artifacts("{}", raw)?;
            assert_eq!(
                serde_json::from_str::<Value>(&merged)?["base"],
                json!([expected])
            );
        }
        Ok(())
    }

    #[test]
    fn generated_interface_stub_equivalence_ignores_only_source_path() -> TestResult {
        let stub = |source_path: &str, version: &str, extra: Option<(&str, Value)>| {
            let mut payload = json!({
                "entityVersion": "2.0",
                "interface": { "name": "canon.Catalog" },
                "extensions": {
                    (norn_authoring::v2::EXTENSION_KEY): { "synthesizedStub": true }
                }
            });
            if let Some((key, value)) = extra {
                payload[key] = value;
            }
            json!({
                "irVersion": "0.1",
                "artifactId": "canon.Catalog.entity",
                "kind": "entity",
                "namespace": "canon",
                "name": "Catalog",
                "version": version,
                "lifecycle": "draft",
                "scope": { "orgId": "org_demo", "environmentId": "dev" },
                "dependencies": [],
                "provenance": { "source": "authoring_sdk", "sourcePath": source_path },
                "payload": payload
            })
            .to_string()
        };
        let first = stub("first.ts", "1.0.0", None);
        let second = stub("second.ts", "1.0.0", None);
        let changed_version = stub("second.ts", "2.0.0", None);
        let changed_payload = stub(
            "second.ts",
            "1.0.0",
            Some(("properties", json!({ "code": { "kind": "text" } }))),
        );

        assert!(super::same_generated_interface_stub(&first, &second));
        let merged = super::merge_raw_base_artifacts(
            "{}",
            vec![
                serde_json::value::RawValue::from_string(first.clone())?,
                serde_json::value::RawValue::from_string(second)?,
            ],
        )?;
        let normalized: Value = serde_json::from_str(&merged)?;
        assert_eq!(
            normalized["base"],
            json!([serde_json::from_str::<Value>(&first)?])
        );
        assert!(!super::same_generated_interface_stub(
            &first,
            &changed_version
        ));
        assert!(!super::same_generated_interface_stub(
            &first,
            &changed_payload
        ));
        Ok(())
    }

    #[test]
    fn shadowed_v2_interface_stubs_are_stripped_iff_in_base_and_synthesized() {
        use crate::test_support::{flag, rx};
        crate::test_support::assert_hegel(32, |tc| {
            let base_name = rx(&tc, "[a-z]{2,6}[.][A-Z][a-z]{2,8}");
            let other_name = rx(&tc, "x[a-z]{2,5}[.][A-Z][a-z]{2,8}");
            let (in_base, stub, as_obj) = (flag(&tc), flag(&tc), flag(&tc));
            let kind = if as_obj { "objectType" } else { "interface" };
            let ctx = json!({ "base": [{ "kind": "entity", "payload": { "entityVersion": "2.0", kind: { "name": base_name } } }] }).to_string();
            let cand = if in_base { &base_name } else { &other_name };
            let mut payload = json!({ "entityVersion": "2.0", "interface": { "name": cand } });
            if stub {
                payload["extensions"] = json!({ "norn.v2/1.0.0": { "synthesizedStub": true } });
            }
            let raw = json!([{ "kind": "entity", "payload": payload }]).to_string();
            let out = super::strip_shadowed_v2_interface_stubs(&raw, &ctx)?;
            let parsed: Vec<Value> = serde_json::from_str(&out)?;
            assert_eq!(
                parsed.len(),
                usize::from(!(in_base && stub && cand == &base_name))
            );
            Ok(())
        });
    }
}
