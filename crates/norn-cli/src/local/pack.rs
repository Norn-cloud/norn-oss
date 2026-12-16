#![doc = " Pack loading for local cell runtimes (`norn test` and `norn dev`)."]
#![doc = ""]
#![doc = " Loads compiled JSON artifact files/directories (bounded, no symlinks) or"]
#![doc = " compiles `.ts` authoring sources in-process via `norn-authoring`, keeping `--base` layers strictly separate from tenant"]
#![doc = " app artifacts and enforcing one aggregate byte budget across all packs."]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::value::RawValue;

use crate::authoring::{AuthoringFailure, compile_local_pack};
use crate::cell::read_file_or_json_dir_bounded;
#[cfg(unix)]
use crate::cell::{read_file_bounded, read_open_json_dir};

pub(super) const MAX_PACK_BYTES: u64 = 16 * 1024 * 1024;
const AGGREGATE_BUDGET_LABEL: &str = "16 MiB aggregate pack input limit";

#[doc = " Failure classifying pack loading errors between compiler diagnostics (exit `1`)"]
#[doc = " and usage/IO failures (exit `2`)."]
pub(crate) enum PackLoadError {
    Diagnostics(String),
    Io(String),
}

impl From<AuthoringFailure> for PackLoadError {
    fn from(failure: AuthoringFailure) -> Self {
        match failure {
            AuthoringFailure::Diagnostics(doc) => Self::Diagnostics(doc),
            AuthoringFailure::Io(msg) => Self::Io(msg),
        }
    }
}

#[doc = " Selection of an app pack input: compiled authoring sources or JSON artifacts."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum PackInput {
    Source(PathBuf),
    Artifacts(PathBuf),
}

#[doc = " Separate loaded `--base` and tenant app artifact layers."]
#[doc = ""]
#[doc = " Keeping both layers distinct ensures tenant app packs always flow through"]
#[doc = " `apply_definitions` and can never enter trusted base provisioning or spoof"]
#[doc = " reserved `core.*`/`std.*` namespaces."]
#[derive(Debug, Default)]
pub(crate) struct LoadedPacks {
    pub(crate) questions: Vec<norn_authoring::RetainedDefinitionDoc>,
    pub(crate) standalone_questions: Vec<norn_authoring::RetainedDefinitionDoc>,
    pub(super) base: InstalledBase,
    pub(crate) app_artifacts: Vec<Box<RawValue>>,
}

#[doc = " The base actually installed at boot, including manifest entries. Each replacement"]
#[doc = " gets the original space left after charging those entries, without re-reading them."]
#[derive(Clone, Debug, Default)]
pub(super) struct InstalledBase {
    pub(super) artifacts: Arc<[Box<RawValue>]>,
    remaining_budget: u64,
}

#[doc = " Loaded `--base` layers plus their remaining aggregate byte budget, reusable"]
#[doc = " across scenarios that share the same scope and base pack list."]
#[derive(Debug)]
pub(super) struct LoadedBaseLayers {
    pub(super) questions: Vec<norn_authoring::RetainedDefinitionDoc>,
    pub(super) standalone_questions: Vec<norn_authoring::RetainedDefinitionDoc>,
    pub(super) base_artifacts: Arc<[Box<RawValue>]>,
    pub(super) remaining_budget: u64,
}

#[derive(Debug, Default)]
struct CollectedQuestions {
    retained: Vec<norn_authoring::RetainedDefinitionDoc>,
    standalone: Vec<norn_authoring::RetainedDefinitionDoc>,
}

fn charge_budget(budget: &mut u64, bytes: usize, origin: &Path) -> Result<(), PackLoadError> {
    let used = u64::try_from(bytes)
        .map_err(|err| PackLoadError::Io(format!("{}: {err}", origin.display())))?;
    *budget = budget.checked_sub(used).ok_or_else(|| {
        PackLoadError::Io(format!(
            "{}: combined packs exceed {AGGREGATE_BUDGET_LABEL}",
            origin.display()
        ))
    })?;
    Ok(())
}

fn load_json_artifacts_budgeted(
    questions: &mut CollectedQuestions,
    path: &Path,
    scope: &PackScope<'_>,
    budget: &mut u64,
) -> Result<Vec<Box<RawValue>>, PackLoadError> {
    let raw = if scope.boundary_root.is_some() {
        read_confined(path, *budget, AGGREGATE_BUDGET_LABEL, true)
    } else {
        read_file_or_json_dir_bounded(path, *budget, AGGREGATE_BUDGET_LABEL)
    }
    .map_err(PackLoadError::Io)?;
    charge_budget(budget, raw.len(), path)?;
    parse_raw_bundle_and_questions(questions, &raw, path)
}

fn load_source_artifacts_budgeted(
    questions: &mut CollectedQuestions,
    path: &Path,
    scope: &PackScope<'_>,
    budget: &mut u64,
) -> Result<Vec<Box<RawValue>>, PackLoadError> {
    if *budget == 0 {
        return Err(PackLoadError::Io(format!(
            "{}: combined packs exceed {AGGREGATE_BUDGET_LABEL}",
            path.display()
        )));
    }
    let (compiled, retained) =
        compile_source_pack(path, scope.org, scope.env, scope.boundary_root)?;
    for doc in retained {
        let bytes = norn_ir::canonical::canonical_json_of(&doc)
            .map_err(|e| PackLoadError::Io(e.to_string()))?;
        charge_budget(budget, bytes.len(), path)?;
        push_retained_question(questions, doc);
    }
    charge_budget(budget, compiled.len(), path)?;
    parse_raw_bundle_and_questions(questions, &compiled, path)
}

fn load_auto_pack_budgeted(
    questions: &mut CollectedQuestions,
    path: &Path,
    scope: &PackScope<'_>,
    budget: &mut u64,
) -> Result<Vec<Box<RawValue>>, PackLoadError> {
    let authoring = if scope.boundary_root.is_some() {
        is_authoring_target_confined(path)?
    } else {
        is_authoring_target(path)?
    };
    if authoring {
        load_source_artifacts_budgeted(questions, path, scope, budget)
    } else {
        load_json_artifacts_budgeted(questions, path, scope, budget)
    }
}

#[doc = " Load all repeatable `--base` packs and the optional app pack under one shared"]
#[doc = " 16 MiB aggregate byte budget, keeping base and app layers strictly separate"]
#[doc = " and refusing duplicate `artifactId`s in `--base` packs fail-closed."]
#[cfg(test)]
pub(crate) fn load_packs(
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    org: &str,
    env: &str,
) -> Result<LoadedPacks, PackLoadError> {
    load_packs_bounded(base_paths, app_pack, org, env, None)
}

#[doc = " Load all `--base` packs and the optional app pack under one shared 16 MiB budget, keeping"]
#[doc = " the layers separate; authoring sources compile confined inside `boundary_root` when set."]
pub(crate) fn load_packs_bounded(
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    org: &str,
    env: &str,
    boundary_root: Option<&Path>,
) -> Result<LoadedPacks, PackLoadError> {
    let scope = PackScope {
        org,
        env,
        boundary_root,
    };
    load_layers(base_paths, app_pack, &scope, MAX_PACK_BYTES)
}

#[doc = " Scope and confinement shared by every pack of one boot or step."]
struct PackScope<'a> {
    org: &'a str,
    env: &'a str,
    boundary_root: Option<&'a Path>,
}

#[doc = " Load repeatable `--base` packs and the optional app pack under an explicit"]
#[doc = " aggregate byte budget `total_budget`."]
#[cfg(test)]
pub(super) fn load_packs_with_budget(
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    org: &str,
    env: &str,
    total_budget: u64,
) -> Result<LoadedPacks, PackLoadError> {
    let scope = PackScope {
        org,
        env,
        boundary_root: None,
    };
    load_layers(base_paths, app_pack, &scope, total_budget)
}

#[doc = " Load only the `--base` layers under the 16 MiB aggregate budget so multiple"]
#[doc = " scenarios with distinct app packs can reuse the compiled base artifacts."]
pub(super) fn load_base_layers_bounded(
    base_paths: &[PathBuf],
    org: &str,
    env: &str,
    boundary_root: Option<&Path>,
) -> Result<LoadedBaseLayers, PackLoadError> {
    let scope = PackScope {
        org,
        env,
        boundary_root,
    };
    load_base_layers_with_budget(base_paths, &scope, MAX_PACK_BYTES)
}

#[doc = " Combine an already-loaded `--base` layer set with one optional tenant app"]
#[doc = " pack using the base layer's remaining aggregate byte budget."]
pub(super) fn load_app_layer_bounded(
    base: &LoadedBaseLayers,
    app_pack: Option<&PackInput>,
    org: &str,
    env: &str,
    boundary_root: Option<&Path>,
) -> Result<LoadedPacks, PackLoadError> {
    let scope = PackScope {
        org,
        env,
        boundary_root,
    };
    let extra_manifest = manifest_base_paths(app_pack, boundary_root)?;
    if extra_manifest.is_empty() {
        return load_app_layer_with_base(base, app_pack, &scope);
    }
    let merged = merge_extra_base_layers(base, &extra_manifest, &scope)?;
    load_app_layer_with_base(&merged, app_pack, &scope)
}

fn load_app_layer_with_base(
    base: &LoadedBaseLayers,
    app_pack: Option<&PackInput>,
    scope: &PackScope<'_>,
) -> Result<LoadedPacks, PackLoadError> {
    let mut questions = CollectedQuestions {
        retained: base.questions.clone(),
        standalone: base.standalone_questions.clone(),
    };
    let installed = InstalledBase {
        artifacts: Arc::clone(&base.base_artifacts),
        remaining_budget: base.remaining_budget,
    };
    let app_artifacts = match app_pack {
        Some(pack) => installed.load(pack, scope, &mut questions)?,
        None => Vec::new(),
    };
    Ok(LoadedPacks {
        questions: questions.retained,
        standalone_questions: questions.standalone,
        base: installed,
        app_artifacts,
    })
}

impl InstalledBase {
    pub(super) fn replacement(
        &self,
        pack: &PackInput,
        org: &str,
        env: &str,
        boundary_root: Option<&Path>,
    ) -> Result<Vec<Box<RawValue>>, PackLoadError> {
        let scope = PackScope {
            org,
            env,
            boundary_root,
        };
        self.load(pack, &scope, &mut CollectedQuestions::default())
    }

    fn load(
        &self,
        pack: &PackInput,
        scope: &PackScope<'_>,
        questions: &mut CollectedQuestions,
    ) -> Result<Vec<Box<RawValue>>, PackLoadError> {
        let mut budget = self.remaining_budget;
        let artifacts = match pack {
            PackInput::Source(path) => {
                crate::authoring::ts::v2::with_base_raw_artifacts(&self.artifacts, || {
                    load_source_artifacts_budgeted(questions, path, scope, &mut budget)
                })?
            }
            PackInput::Artifacts(path) => {
                load_json_artifacts_budgeted(questions, path, scope, &mut budget)?
            }
        };
        Ok(crate::authoring::base_packs::strip_shadowed_v2_stubs_raw(
            artifacts,
            &self.artifacts,
        ))
    }
}

fn manifest_base_paths(
    app_pack: Option<&PackInput>,
    boundary_root: Option<&Path>,
) -> Result<Vec<PathBuf>, PackLoadError> {
    let Some(PackInput::Source(path) | PackInput::Artifacts(path)) = app_pack else {
        return Ok(Vec::new());
    };
    let target = crate::authoring::open_source_target_pinned(path).map_err(PackLoadError::Io)?;
    let start_dir = match &target {
        crate::authoring::PinnedSourceTarget::Directory(dir) => dir,
        crate::authoring::PinnedSourceTarget::File { parent_dir, .. } => parent_dir,
    };
    let Some(app_root) = crate::authoring::find_norn_app_root_from_dir(start_dir, boundary_root)
        .map_err(PackLoadError::Io)?
    else {
        return Ok(Vec::new());
    };
    let root_dir = app_root.as_dir(start_dir);
    let mut budget = crate::authoring::InvocationBudget::new();
    let (entries, _strict) =
        crate::authoring::base_packs::read_manifest_check_options_from_dir(root_dir, &mut budget)
            .map_err(PackLoadError::Io)?;
    let root_path = root_dir.display_path();
    Ok(entries
        .into_iter()
        .map(|entry| {
            if crate::authoring::base_packs::is_foundation_alias(&entry) {
                entry
            } else {
                root_path.join(entry)
            }
        })
        .collect())
}

fn merge_extra_base_layers(
    base: &LoadedBaseLayers,
    extra_paths: &[PathBuf],
    scope: &PackScope<'_>,
) -> Result<LoadedBaseLayers, PackLoadError> {
    let mut budget = base.remaining_budget;
    let mut questions = CollectedQuestions {
        retained: base.questions.clone(),
        standalone: base.standalone_questions.clone(),
    };
    let mut combined: Vec<Box<RawValue>> = base.base_artifacts.to_vec();
    let mut seen_by_id: BTreeMap<String, String> = combined
        .iter()
        .filter_map(|raw| artifact_id_of(raw).map(|id| (id, raw.get().trim().to_owned())))
        .collect();
    let mut loaded_foundation = false;
    for path in extra_paths {
        let loaded = if crate::authoring::base_packs::is_foundation_alias(path) {
            if loaded_foundation {
                continue;
            }
            loaded_foundation = true;
            let raw = crate::authoring::base_packs::foundation_artifacts_json();
            let parsed =
                parse_raw_bundle_and_questions(&mut questions, raw, Path::new("<foundation>"))?;
            if parsed.iter().all(|item| {
                artifact_id_of(item).is_some_and(|id| {
                    seen_by_id
                        .get(&id)
                        .is_some_and(|existing| existing == item.get().trim())
                })
            }) {
                continue;
            }
            charge_budget(&mut budget, raw.len(), Path::new("<foundation>"))?;
            parsed
        } else {
            load_auto_pack_budgeted(&mut questions, path, scope, &mut budget)?
        };
        for raw in loaded {
            let Some(id) = artifact_id_of(&raw) else {
                return Err(PackLoadError::Io(format!(
                    "{}: base artifact envelope must declare string artifactId",
                    path.display()
                )));
            };
            let trimmed = raw.get().trim();
            if let Some(existing) = seen_by_id.get(&id) {
                if existing == trimmed {
                    continue;
                }
                return Err(PackLoadError::Io(format!(
                    "{}: duplicate base artifactId `{id}`",
                    path.display()
                )));
            }
            seen_by_id.insert(id, trimmed.to_owned());
            combined.push(raw);
        }
    }
    Ok(LoadedBaseLayers {
        questions: questions.retained,
        standalone_questions: questions.standalone,
        base_artifacts: Arc::from(combined),
        remaining_budget: budget,
    })
}

fn load_base_layers_with_budget(
    base_paths: &[PathBuf],
    scope: &PackScope<'_>,
    total_budget: u64,
) -> Result<LoadedBaseLayers, PackLoadError> {
    let mut budget = total_budget;
    let mut base_artifacts = Vec::new();
    let mut questions = CollectedQuestions::default();
    let mut seen_base_ids = BTreeSet::new();
    let mut loaded_foundation = false;
    let _base_stage = crate::cache::stage("base_compile");
    for base_path in base_paths {
        let loaded = if crate::authoring::base_packs::is_foundation_alias(base_path) {
            if loaded_foundation {
                continue;
            }
            loaded_foundation = true;
            let raw = crate::authoring::base_packs::foundation_artifacts_json();
            charge_budget(&mut budget, raw.len(), Path::new("<foundation>"))?;
            parse_raw_bundle_and_questions(&mut questions, raw, Path::new("<foundation>"))?
        } else {
            load_auto_pack_budgeted(&mut questions, base_path, scope, &mut budget)?
        };
        for raw in loaded {
            let Some(id) = artifact_id_of(&raw) else {
                return Err(PackLoadError::Io(format!(
                    "{}: base artifact envelope must declare string artifactId",
                    base_path.display()
                )));
            };
            if !seen_base_ids.insert(id.clone()) {
                return Err(PackLoadError::Io(format!(
                    "{}: duplicate base artifactId `{id}`",
                    base_path.display()
                )));
            }
            base_artifacts.push(raw);
        }
    }
    Ok(LoadedBaseLayers {
        questions: questions.retained,
        standalone_questions: questions.standalone,
        base_artifacts: Arc::from(base_artifacts),
        remaining_budget: budget,
    })
}

fn load_layers(
    base_paths: &[PathBuf],
    app_pack: Option<&PackInput>,
    scope: &PackScope<'_>,
    total_budget: u64,
) -> Result<LoadedPacks, PackLoadError> {
    let manifest_paths = manifest_base_paths(app_pack, scope.boundary_root)?;
    let effective_base = if manifest_paths.is_empty() {
        base_paths.to_vec()
    } else {
        let has_cli_foundation = base_paths
            .iter()
            .any(|path| crate::authoring::base_packs::is_foundation_alias(path));
        let cli_set: BTreeSet<&Path> = base_paths.iter().map(PathBuf::as_path).collect();
        let mut combined =
            Vec::with_capacity(manifest_paths.len().saturating_add(base_paths.len()));
        for path in manifest_paths {
            if crate::authoring::base_packs::is_foundation_alias(&path) {
                if !has_cli_foundation {
                    combined.push(path);
                }
            } else if !BTreeSet::contains(&cli_set, path.as_path()) {
                combined.push(path);
            }
        }
        combined.extend(base_paths.iter().cloned());
        combined
    };
    let base = load_base_layers_with_budget(&effective_base, scope, total_budget)?;
    load_app_layer_with_base(&base, app_pack, scope)
}

#[doc = " Compile `.ts` sources through the real `norn compile` handler confined inside"]
#[doc = " `boundary_root`: TypeScript imports, `tools/norn-ts` discovery and the zero-CI walk never"]
#[doc = " look outside it."]
fn compile_source_pack(
    path: &Path,
    org: &str,
    env: &str,
    boundary_root: Option<&Path>,
) -> Result<(String, Vec<norn_authoring::RetainedDefinitionDoc>), PackLoadError> {
    let compile_args = crate::authoring::CompileArgs {
        path: path.to_path_buf(),
        scope: crate::authoring::CompileScope {
            org: Some(org.to_owned()),
            env: Some(env.to_owned()),
            ..crate::authoring::CompileScope::default()
        },
        ..crate::authoring::CompileArgs::default()
    };
    compile_local_pack(&compile_args, boundary_root).map_err(Into::into)
}

#[doc = " Build the exact JSON body for `POST /v1/cell/definitions:plan` or `:apply`"]
#[doc = " without decoding or rounding numeric tokens."]
pub(crate) fn encode_definitions_change_body(
    artifacts: &[Box<RawValue>],
    expected_version: Option<u64>,
) -> String {
    let items: Vec<&str> = artifacts.iter().map(|raw| raw.get()).collect();
    match expected_version {
        Some(version) => format!(
            r#"{{"artifacts":[{}],"expectedVersion":{version}}}"#,
            items.join(",")
        ),
        None => format!(r#"{{"artifacts":[{}]}}"#, items.join(",")),
    }
}

#[doc = " Read a regular file, or (`allow_dir`) a directory's `*.json` files as one JSON array, for a"]
#[doc = " confined MCP call: every component opens without following links, so a parent directory"]
#[doc = " swapped for a link after `confine_path` validated the path cannot redirect the read."]
#[cfg(unix)]
fn read_confined(path: &Path, limit: u64, label: &str, allow_dir: bool) -> Result<String, String> {
    use crate::authoring::PinnedSourceTarget;
    use rustix::fs::{Mode, OFlags, openat};
    match crate::authoring::open_source_target_pinned(path)? {
        PinnedSourceTarget::File { opened, .. } => read_file_bounded(path, opened, limit, label),
        PinnedSourceTarget::Directory(dir) if allow_dir => {
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
            let opened = openat(dir.as_fd(), ".", flags, Mode::empty())
                .map(std::fs::File::from)
                .map_err(|err| format!("{}: {err}", path.display()))?;
            let documents = read_open_json_dir(&opened, path, limit, label)?;
            Ok(format!("[{}]", documents.join(",")))
        }
        PinnedSourceTarget::Directory(_) => Err(format!("{}: not a regular file", path.display())),
    }
}

#[doc = " One confined regular file's text, read through [`read_confined`] and capped at `limit`."]
pub(crate) fn read_confined_text(path: &Path, limit: u64, label: &str) -> Result<String, String> {
    read_confined(path, limit, label, false)
}

#[doc = " Most directory entries one confined call visits, matching or not."]
pub(crate) const MAX_VISITED_ENTRIES: usize = 4096;

#[doc = " The names in `path` that `keep` accepts, listed through the same per-component no-follow"]
#[doc = " open as [`read_confined`]; `None` when `path` is a regular file. Every entry visited is"]
#[doc = " charged to `visits` (refused once spent), and listing stops after `stop_at` matches."]
#[cfg(unix)]
pub(crate) fn list_confined(
    path: &Path,
    keep: fn(&OsStr) -> bool,
    visits: &mut usize,
    stop_at: usize,
) -> Result<Option<Vec<OsString>>, String> {
    use crate::authoring::PinnedSourceTarget;
    use std::os::unix::ffi::OsStrExt as _;
    let PinnedSourceTarget::Directory(dir) = crate::authoring::open_source_target_pinned(path)?
    else {
        return Ok(None);
    };
    let err = |e: rustix::io::Errno| format!("{}: {e}", path.display());
    let mut names = Vec::new();
    for entry in rustix::fs::Dir::read_from(dir.as_fd()).map_err(err)? {
        let entry = entry.map_err(err)?;
        let name = OsStr::from_bytes(entry.file_name().to_bytes());
        if name == "." || name == ".." {
            continue;
        }
        *visits = visits.checked_sub(1).ok_or_else(|| {
            format!(
                "{}: listing visits more than {MAX_VISITED_ENTRIES} directory entries; split the call",
                path.display()
            )
        })?;
        if keep(name) {
            names.push(name.to_owned());
            if names.len() >= stop_at {
                break;
            }
        }
    }
    names.sort();
    Ok(Some(names))
}

#[doc = " Without per-component no-follow opens a confined listing cannot be made safe, so it refuses."]
#[cfg(not(unix))]
pub(crate) fn list_confined(
    path: &Path,
    _keep: fn(&OsStr) -> bool,
    _visits: &mut usize,
    _stop_at: usize,
) -> Result<Option<Vec<OsString>>, String> {
    Err(format!(
        "{}: confined listings need no-follow opens, which this client supports only on Unix",
        path.display()
    ))
}

#[doc = " Without per-component no-follow opens a confined read cannot be made safe, so it refuses."]
#[cfg(not(unix))]
fn read_confined(
    path: &Path,
    _limit: u64,
    _label: &str,
    _allow_dir: bool,
) -> Result<String, String> {
    Err(format!(
        "{}: confined reads need no-follow opens, which this client supports only on Unix",
        path.display()
    ))
}

#[derive(serde::Deserialize)]
struct CompiledPackBundle {
    artifacts: Vec<Box<RawValue>>,
    #[serde(default)]
    retained: Vec<norn_authoring::RetainedDefinitionDoc>,
    #[serde(default)]
    questions: Vec<serde_json::Value>,
}

fn push_unique_question(
    questions: &mut Vec<norn_authoring::RetainedDefinitionDoc>,
    doc: norn_authoring::RetainedDefinitionDoc,
) {
    if let Some(existing) = questions.iter_mut().find(|q| q.id == doc.id) {
        *existing = doc;
    } else {
        questions.push(doc);
    }
}

fn push_retained_question(
    questions: &mut CollectedQuestions,
    doc: norn_authoring::RetainedDefinitionDoc,
) {
    questions.standalone.retain(|q| q.id != doc.id);
    push_unique_question(&mut questions.retained, doc);
}

fn push_standalone_question(
    questions: &mut CollectedQuestions,
    doc: norn_authoring::RetainedDefinitionDoc,
) {
    if questions.retained.iter().any(|q| q.id == doc.id) {
        return;
    }
    push_unique_question(&mut questions.standalone, doc);
}

fn classify_bundle_item(
    raw: Box<RawValue>,
    artifacts: &mut Vec<Box<RawValue>>,
    questions: &mut CollectedQuestions,
) {
    let text = raw.get().trim();
    if !text.starts_with('{') {
        artifacts.push(raw);
        return;
    }
    if let Ok(bundle) = serde_json::from_str::<CompiledPackBundle>(text) {
        for doc in bundle.retained {
            if doc.kind == "question" {
                push_retained_question(questions, doc);
            }
        }
        for entry in bundle.questions {
            let payload = entry
                .as_object()
                .and_then(|obj| obj.get("payload"))
                .cloned()
                .unwrap_or(entry);
            if let Some(id) = payload
                .as_object()
                .and_then(|obj| obj.get("name"))
                .and_then(serde_json::Value::as_str)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
            {
                push_standalone_question(
                    questions,
                    norn_authoring::RetainedDefinitionDoc {
                        kind: "question".to_owned(),
                        id,
                        payload,
                    },
                );
            }
        }
        for item in bundle.artifacts {
            classify_bundle_item(item, artifacts, questions);
        }
        return;
    }
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        let is_retained = value.as_object().is_some_and(|obj| {
            obj.get("artifactId").is_none()
                && obj
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|kind| matches!(kind, "question" | "approval" | "dashboard"))
                && obj.get("id").and_then(serde_json::Value::as_str).is_some()
                && obj.get("payload").is_some_and(serde_json::Value::is_object)
        });
        if is_retained {
            if let Ok(doc) = serde_json::from_value::<norn_authoring::RetainedDefinitionDoc>(value)
                && doc.kind == "question"
            {
                push_retained_question(questions, doc);
            }
            return;
        }
        let standalone_question_id = value.as_object().and_then(|obj| {
            let is_question = obj.get("artifactId").is_none()
                && obj.contains_key("objectSet")
                && obj.contains_key("aggregate")
                && obj.contains_key("window");
            is_question
                .then(|| obj.get("name").and_then(serde_json::Value::as_str))
                .flatten()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        });
        if let Some(id) = standalone_question_id {
            push_standalone_question(
                questions,
                norn_authoring::RetainedDefinitionDoc {
                    kind: "question".to_owned(),
                    id,
                    payload: value,
                },
            );
            return;
        }
    }
    artifacts.push(raw);
}

fn parse_raw_bundle_and_questions(
    questions: &mut CollectedQuestions,
    raw: &str,
    origin: &Path,
) -> Result<Vec<Box<RawValue>>, PackLoadError> {
    let trimmed = raw.trim();
    let mut artifacts = Vec::new();
    if trimmed.starts_with('[') {
        let items = serde_json::from_str::<Vec<Box<RawValue>>>(trimmed).map_err(|err| {
            PackLoadError::Io(format!(
                "{}: invalid artifact array: {err}",
                origin.display()
            ))
        })?;
        for item in items {
            classify_bundle_item(item, &mut artifacts, questions);
        }
        Ok(artifacts)
    } else if trimmed.starts_with('{') {
        let single: Box<RawValue> = serde_json::from_str(trimmed).map_err(|err| {
            PackLoadError::Io(format!(
                "{}: invalid artifact object: {err}",
                origin.display()
            ))
        })?;
        classify_bundle_item(single, &mut artifacts, questions);
        Ok(artifacts)
    } else {
        Err(PackLoadError::Io(format!(
            "{}: expected JSON object or array of artifact envelopes",
            origin.display()
        )))
    }
}

fn is_authoring_target(path: &Path) -> Result<bool, PackLoadError> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|err| PackLoadError::Io(format!("{}: {err}", path.display())))?;
    if meta.file_type().is_symlink() {
        return Err(PackLoadError::Io(format!(
            "{}: links are refused",
            path.display()
        )));
    }
    if meta.is_file() {
        let ext = path.extension().and_then(std::ffi::OsStr::to_str);
        return Ok(matches!(ext, Some("ts" | "tsx" | "py")));
    }
    if !meta.is_dir() {
        return Err(PackLoadError::Io(format!(
            "{}: not a regular file or directory",
            path.display()
        )));
    }
    let entries = std::fs::read_dir(path)
        .map_err(|err| PackLoadError::Io(format!("{}: {err}", path.display())))?;
    for entry in entries {
        let entry = entry.map_err(|err| PackLoadError::Io(format!("{}: {err}", path.display())))?;
        let name = entry.file_name();
        if name == "norn.json" {
            return Ok(true);
        }
        let ext = Path::new(&name)
            .extension()
            .and_then(std::ffi::OsStr::to_str);
        if matches!(ext, Some("ts" | "tsx" | "py")) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_authoring_name(name: &OsStr) -> bool {
    let ext = Path::new(name).extension().and_then(OsStr::to_str);
    name == "norn.json" || matches!(ext, Some("ts" | "tsx" | "py"))
}

#[doc = " [`is_authoring_target`] for a confined call: the target opens and lists through"]
#[doc = " [`list_confined`] instead of by pathname, stopping at the first authoring entry."]
fn is_authoring_target_confined(path: &Path) -> Result<bool, PackLoadError> {
    let mut visits = MAX_VISITED_ENTRIES;
    match list_confined(path, is_authoring_name, &mut visits, 1).map_err(PackLoadError::Io)? {
        None => Ok(is_authoring_name(path.file_name().unwrap_or_default())
            && path.file_name() != Some(OsStr::new("norn.json"))),
        Some(names) => Ok(!names.is_empty()),
    }
}

#[derive(serde::Deserialize)]
struct ArtifactIdHeader {
    #[serde(rename = "artifactId")]
    artifact_id: String,
}

fn artifact_id_of(raw: &RawValue) -> Option<String> {
    serde_json::from_str::<ArtifactIdHeader>(raw.get())
        .ok()
        .map(|header| header.artifact_id)
}
