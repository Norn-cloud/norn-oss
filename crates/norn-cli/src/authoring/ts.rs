//! Native Rust `TypeScript` authoring compilation, profiling, questions, and dashboards
//! backed by `norn-authoring` (`tsrs`, zero Node/Bun/`tsc`).
//!
//! All source and relative-import reads run through FD-pinned [`TrustedDir`] handles
//! under an invocation-wide [`InvocationBudget`] without reopening pathnames.

mod effect;
mod output;
mod raw_cache;
pub(crate) mod v2;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use norn_authoring::{
    AuthoringProgram, BoundedVfs, CompilerLimits, DashboardsCompileOutcome,
    DefinitionsCompileOptions, DefinitionsCompileOutcome, EnvelopeOptions, FlowCompileOptions,
    FlowCompileOutcome, PINNED_EFFECT_DIST_PREFIX, Profile, ProfileChecker, ProfileDiagnostic,
    QuestionsCompileOutcome, compile_dashboards_vfs, compile_definitions_program,
    compile_flow_program, compile_questions_vfs, extract_module_imports,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::cache::{self, Entry, sha256_hex};

use self::output::{ArtifactSink, Emission, collect_retained_questions, emit_artifact};
pub(super) use self::raw_cache::normalize_lexical_relative;
use self::raw_cache::{
    count_leading_parent_dirs, fold_within_root, normalize_display_join, relative_candidates,
};
use super::AuthoringFailure;
use super::atomic_io::write_file_atomic;
use super::fs_io::{
    BoundedJsonArray, InvocationBudget, LoadedFile, SourceLang, classify_source_file,
    discover_tool_root, display_posix_path, is_json_file,
};
use super::trusted_dir::{TrustedDir, open_regular_file_pinned, read_files_in_pinned_subdirs};

const MAX_LOCAL_IMPORTS: usize = 128;
const MAX_LOCAL_IMPORT_DEPTH: usize = 16;

/// Shared compilation options for `TypeScript` authoring modules.
pub(crate) struct TsCompileOptions<'a> {
    pub(crate) org: &'a str,
    pub(crate) env: &'a str,
    pub(crate) forbid_unsafe_zen: bool,
    pub(crate) tool_root: Option<&'a Path>,
    pub(crate) boundary_root: Option<&'a Path>,
    /// Absolute root that absolute source paths are made relative to in `provenance.sourcePath`.
    pub(crate) provenance_root: Option<&'a Path>,
}

/// FD-pinned target passed to [`compile_ts_targets`].
pub(crate) enum TsCompileTarget<'a> {
    /// Single `TypeScript` file already read from its verified parent directory fd.
    SingleFile {
        parent_dir: &'a TrustedDir,
        file_name: &'a str,
        display_path: &'a Path,
        content: String,
    },
    /// Directory already opened as a trusted fd with pre-loaded top-level `.ts`/`.tsx`
    /// root files, pre-loaded `.json` support files, and pinned child subdirectories.
    Directory {
        root_dir: &'a TrustedDir,
        root_files: Vec<LoadedFile>,
        support_files: &'a [LoadedFile],
        pinned_subdirs: &'a [(PathBuf, Arc<TrustedDir>)],
    },
}

pub(super) struct MountedTsContext {
    pub(super) profile: Profile,
    pub(super) vfs: BoundedVfs,
    pub(super) effect_dist_prefix: Option<&'static str>,
    pub(super) root_vpaths: Vec<String>,
    pub(super) root_rels: BTreeMap<String, PathBuf>,
    pub(super) source_paths: BTreeMap<String, String>,
    closure_hash: Option<String>,
    effect_dir: Option<PathBuf>,
    extra_imports: Vec<(PathBuf, String)>,
}

fn diagnostics_json(file: &str, diagnostics: &[ProfileDiagnostic]) -> String {
    json!({
        "ok": false,
        "file": file,
        "diagnostics": diagnostics,
    })
    .to_string()
}

pub(super) struct TsCompileCache {
    entry: Entry,
}

impl TsCompileCache {
    pub(super) fn read<T: DeserializeOwned>(&self) -> Option<T> {
        self.entry.read()
    }
}

impl MountedTsContext {
    /// Confined callers revalidate the external package with a bounded, no-follow mount.
    fn effect_key(&self, boundary_root: Option<&Path>) -> Option<String> {
        match &self.effect_dir {
            None => Some(String::new()),
            Some(dir) if boundary_root.is_none() => {
                let _stage = cache::stage("effect_fingerprint");
                cache::memoized_effect_fingerprint(dir, effect::fingerprint)
            }
            Some(_) => None,
        }
    }

    pub(super) fn compile_cache(
        &self,
        stage: &'static str,
        boundary_root: Option<&Path>,
        options: impl Serialize,
    ) -> Option<TsCompileCache> {
        let closure = self.closure_hash.as_ref()?;
        let effect_key = self.effect_key(boundary_root)?;
        let entry = Entry::new(stage, (closure, &effect_key, options))?;
        Some(TsCompileCache { entry })
    }

    pub(super) fn mount_for_compile(
        &mut self,
        boundary_root: Option<&Path>,
        cache: Option<TsCompileCache>,
    ) -> Result<Option<Entry>, AuthoringFailure> {
        if boundary_root.is_none() {
            self.mount_effect()?;
        }
        Ok(cache.map(|cache| cache.entry))
    }

    fn mount_effect(&mut self) -> Result<(), AuthoringFailure> {
        effect::mount(
            &mut self.vfs,
            &self.profile,
            self.effect_dir.as_deref(),
            None,
        )
    }
}

fn enrich_effect_resolution_hint(diagnostics: Vec<ProfileDiagnostic>) -> Vec<ProfileDiagnostic> {
    diagnostics
        .into_iter()
        .map(|mut diag| {
            if diag.code == "NORN-FLOW-TYPE"
                && (diag.message.contains("Cannot find module 'effect")
                    || diag.message.contains("Cannot find module \"effect"))
                && !diag.message.contains("--tool-root")
            {
                diag.message.push_str(
                    " (hint: if importing an `effect` subpath outside the offline stub, pass --tool-root pointing to tools/norn-ts)",
                );
            }
            diag
        })
        .collect()
}

pub(super) fn is_ts_support_file(_name: &str, path: &Path) -> bool {
    classify_source_file(path) == Some(SourceLang::TypeScript) || is_json_file(path)
}

fn virtual_path_from_rel(rel: &Path, up_levels: usize) -> Result<String, AuthoringFailure> {
    let mut parts: Vec<String> = (0..up_levels).map(|idx| format!("d{idx}")).collect();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if parts.pop().is_none() {
                    return Err(AuthoringFailure::Io(format!(
                        "{}: relative path escaped virtual workspace",
                        rel.display()
                    )));
                }
            }
            Component::Normal(seg) => {
                let text = seg.to_str().ok_or_else(|| {
                    AuthoringFailure::Io(format!("{}: non-UTF-8 path component", rel.display()))
                })?;
                parts.push(text.to_owned());
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(AuthoringFailure::Io(format!(
                    "{}: expected relative path inside virtual workspace",
                    rel.display()
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(AuthoringFailure::Io(format!(
            "{}: cannot map path into virtual filesystem",
            rel.display()
        )));
    }
    Ok(format!("/workspace/{}", parts.join("/")))
}

pub(super) struct TsClosureInputs<'a> {
    pub(super) root_files: Vec<LoadedFile>,
    pub(super) support_files: &'a [LoadedFile],
    pub(super) subdir_files: Vec<LoadedFile>,
    pub(super) package_hint_path: &'a Path,
}

struct SeededClosure {
    visited: BTreeSet<PathBuf>,
    root_rels: Vec<PathBuf>,
    queue: VecDeque<(LoadedFile, usize)>,
    loaded: Vec<LoadedFile>,
}

fn seed_closure_inputs(inputs: TsClosureInputs<'_>) -> Result<SeededClosure, AuthoringFailure> {
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: VecDeque<(LoadedFile, usize)> = VecDeque::new();
    let mut root_rels: Vec<PathBuf> = Vec::with_capacity(inputs.root_files.len());
    for file in inputs.root_files {
        let norm_rel = normalize_lexical_relative(&file.rel_path);
        if !visited.insert(norm_rel.clone()) {
            return Err(AuthoringFailure::Io(format!(
                "{}: duplicate module root",
                file.display_path.display()
            )));
        }
        root_rels.push(norm_rel.clone());
        queue.push_back((
            LoadedFile {
                display_path: file.display_path,
                rel_path: norm_rel,
                content: file.content,
            },
            0,
        ));
    }

    let capacity = queue
        .len()
        .saturating_add(inputs.support_files.len())
        .saturating_add(inputs.subdir_files.len());
    let mut loaded: Vec<LoadedFile> = Vec::with_capacity(capacity);
    for file in inputs.support_files {
        let norm_rel = normalize_lexical_relative(&file.rel_path);
        if visited.insert(norm_rel.clone()) {
            loaded.push(LoadedFile {
                display_path: file.display_path.clone(),
                rel_path: norm_rel,
                content: file.content.clone(),
            });
        }
    }
    for file in inputs.subdir_files {
        let norm_rel = normalize_lexical_relative(&file.rel_path);
        if visited.insert(norm_rel.clone()) {
            let normalized = LoadedFile {
                display_path: file.display_path,
                rel_path: norm_rel,
                content: file.content,
            };
            if is_json_file(&normalized.display_path) {
                loaded.push(normalized);
            } else {
                queue.push_back((normalized, 0));
            }
        }
    }
    Ok(SeededClosure {
        visited,
        root_rels,
        queue,
        loaded,
    })
}

struct CollectedClosure {
    root_rels: Vec<PathBuf>,
    loaded: Vec<LoadedFile>,
    needs_full_effect: bool,
    extra_imports: Vec<(PathBuf, String)>,
}

fn collect_ts_import_closure(
    base_dir: &TrustedDir,
    inputs: TsClosureInputs<'_>,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<CollectedClosure, AuthoringFailure> {
    let package_hint_path = inputs.package_hint_path;
    let confined_root = boundary_root
        .map(|root| -> Result<(TrustedDir, PathBuf), AuthoringFailure> {
            let base = std::fs::canonicalize(base_dir.display_path()).map_err(|err| {
                AuthoringFailure::Io(format!("{}: {err}", base_dir.display_path().display()))
            })?;
            let base_rel = base.strip_prefix(root).map_err(|_outside| {
                AuthoringFailure::Io(format!("{}: outside workspace boundary", base.display()))
            })?;
            let root_dir = TrustedDir::open(root).map_err(AuthoringFailure::Io)?;
            Ok((root_dir, base_rel.to_path_buf()))
        })
        .transpose()?;
    let SeededClosure {
        mut visited,
        root_rels,
        mut queue,
        mut loaded,
    } = seed_closure_inputs(inputs)?;
    let mut imported_count: usize = 0;
    let mut needs_full_effect = false;
    let mut extra_imports: Vec<(PathBuf, String)> = Vec::new();
    let track_hashes = boundary_root.is_none() && cache::active();
    while let Some((current, depth)) = queue.pop_front() {
        if depth < MAX_LOCAL_IMPORT_DEPTH && !is_json_file(&current.display_path) {
            let file_name = display_posix_path(&current.rel_path);
            let extracted = extract_module_imports(&current.content, &file_name);
            needs_full_effect |= extracted.needs_full_effect;
            for spec in extracted.relative {
                for candidate in relative_candidates(&current.rel_path, &spec) {
                    if visited.contains(&candidate) {
                        break;
                    }
                    let probed = match confined_root.as_ref() {
                        Some((root_dir, base_rel)) => {
                            let Some(within) = fold_within_root(&base_rel.join(&candidate)) else {
                                return Err(AuthoringFailure::Io(format!(
                                    "{}: relative import escapes workspace boundary",
                                    normalize_display_join(base_dir.display_path(), &candidate)
                                        .display()
                                )));
                            };
                            root_dir.probe_confined_file_rel(&within, budget)
                        }
                        None => base_dir.probe_import_file_rel(&candidate, budget),
                    };
                    if let Some(imported_text) = probed.map_err(AuthoringFailure::Io)? {
                        if imported_count >= MAX_LOCAL_IMPORTS {
                            return Err(AuthoringFailure::Io(format!(
                                "{}: local import closure exceeds {MAX_LOCAL_IMPORTS} files",
                                package_hint_path.display()
                            )));
                        }
                        imported_count = imported_count.saturating_add(1);
                        if track_hashes {
                            extra_imports
                                .push((candidate.clone(), sha256_hex(imported_text.as_bytes())));
                        }
                        let candidate_display =
                            normalize_display_join(base_dir.display_path(), &candidate);
                        visited.insert(candidate.clone());
                        queue.push_back((
                            LoadedFile {
                                display_path: candidate_display,
                                rel_path: candidate,
                                content: imported_text,
                            },
                            depth.saturating_add(1),
                        ));
                        break;
                    }
                }
            }
        }
        loaded.push(current);
    }
    Ok(CollectedClosure {
        root_rels,
        loaded,
        needs_full_effect,
        extra_imports,
    })
}

fn load_profile() -> Result<Profile, AuthoringFailure> {
    static PROFILE: std::sync::OnceLock<Result<Profile, String>> = std::sync::OnceLock::new();
    PROFILE
        .get_or_init(|| Profile::load().map_err(|err| err.to_string()))
        .clone()
        .map_err(AuthoringFailure::Io)
}

/// Mount caller sources first so compile cache hits can skip the Effect mount.
pub(super) fn prepare_ts_closure(
    base_dir: &TrustedDir,
    inputs: TsClosureInputs<'_>,
    explicit_tool_root: Option<&Path>,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<MountedTsContext, AuthoringFailure> {
    let _stage = cache::stage("mount_vfs");
    let package_hint_path = inputs.package_hint_path;
    let CollectedClosure {
        root_rels,
        loaded,
        needs_full_effect,
        extra_imports,
    } = collect_ts_import_closure(base_dir, inputs, boundary_root, budget)?;
    let profile = load_profile()?;
    let mut vfs = BoundedVfs::default();
    let effect_dir = if explicit_tool_root.is_some() || needs_full_effect {
        discover_tool_root(package_hint_path, explicit_tool_root, boundary_root)
            .map_err(AuthoringFailure::Io)?
            .map(|root| root.join("node_modules/effect"))
    } else {
        None
    };
    if boundary_root.is_some() {
        effect::mount(&mut vfs, &profile, effect_dir.as_deref(), boundary_root)?;
    }

    let up_levels = loaded
        .iter()
        .map(|file| count_leading_parent_dirs(&file.rel_path))
        .max()
        .unwrap_or(0);
    let mut source_paths = BTreeMap::new();
    let mut rel_to_vpath = BTreeMap::new();
    let mut hashes = cache::active().then(BTreeMap::new);
    for file in loaded {
        let vpath = virtual_path_from_rel(&file.rel_path, up_levels)?;
        let hash = hashes.as_ref().map(|_| sha256_hex(file.content.as_bytes()));
        let normalized = vfs
            .add_file(&vpath, file.content)
            .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
        if let Some((hashes, hash)) = hashes.as_mut().zip(hash) {
            hashes.insert(normalized.clone(), hash);
        }
        source_paths.insert(normalized.clone(), display_posix_path(&file.display_path));
        rel_to_vpath.insert(file.rel_path, normalized);
    }

    let mut root_vpaths = Vec::with_capacity(root_rels.len());
    let mut root_rels_by_vpath = BTreeMap::new();
    for root_rel in root_rels {
        let vpath = rel_to_vpath.remove(&root_rel).ok_or_else(|| {
            AuthoringFailure::Io(format!(
                "{}: missing mounted virtual path",
                root_rel.display()
            ))
        })?;
        root_rels_by_vpath.insert(vpath.clone(), root_rel);
        root_vpaths.push(vpath);
    }

    let closure_hash = hashes.and_then(|hashes| {
        let key = serde_json::to_string(&(&root_vpaths, hashes)).ok()?;
        Some(sha256_hex(key.as_bytes()))
    });
    Ok(MountedTsContext {
        profile,
        vfs,
        effect_dist_prefix: Some(PINNED_EFFECT_DIST_PREFIX),
        root_vpaths,
        root_rels: root_rels_by_vpath,
        source_paths,
        closure_hash,
        effect_dir,
        extra_imports,
    })
}

pub(super) fn prepare_single_file_closure(
    parent_dir: &TrustedDir,
    file_name: &str,
    display_path: &Path,
    initial_content: String,
    explicit_tool_root: Option<&Path>,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<MountedTsContext, AuthoringFailure> {
    let root_file = LoadedFile {
        display_path: display_path.to_path_buf(),
        rel_path: PathBuf::from(file_name),
        content: initial_content,
    };
    let inputs = TsClosureInputs {
        root_files: vec![root_file],
        support_files: &[],
        subdir_files: Vec::new(),
        package_hint_path: display_path,
    };
    prepare_ts_closure(
        parent_dir,
        inputs,
        explicit_tool_root,
        boundary_root,
        budget,
    )
}

fn open_single_ts_file_pinned(
    path: &Path,
    budget: &mut InvocationBudget,
) -> Result<(TrustedDir, String, String), AuthoringFailure> {
    if classify_source_file(path) != Some(SourceLang::TypeScript) {
        return Err(AuthoringFailure::Io(format!(
            "{}: expected a TypeScript (.ts) authoring file",
            path.display()
        )));
    }
    open_regular_file_pinned(path, budget).map_err(AuthoringFailure::Io)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModuleSelection {
    Single,
    Multiple,
}

struct FlowCollectConfig<'a> {
    checker: &'a ProfileChecker,
    program: &'a AuthoringProgram,
    scope: &'a BTreeMap<String, String>,
    forbid_unsafe_zen: bool,
    module_selection: ModuleSelection,
}

fn collect_module_artifacts(
    cfg: &FlowCollectConfig<'_>,
    vpath: &str,
    source_path: &str,
    outcome: DefinitionsCompileOutcome,
    sink: &mut ArtifactSink<'_>,
) -> Result<Vec<Value>, AuthoringFailure> {
    let mut failures = Vec::new();
    match outcome {
        DefinitionsCompileOutcome::Err { diagnostics } => {
            let diagnostics = enrich_effect_resolution_hint(diagnostics);
            failures.push(json!({ "file": source_path, "diagnostics": diagnostics }));
        }
        DefinitionsCompileOutcome::Ok(out) => {
            let check_q = out
                .warnings
                .iter()
                .any(|w| w.message.contains("Norn.question"));
            let has_retained = collect_retained_questions(
                cfg.checker,
                cfg.program,
                vpath,
                source_path,
                out.retained,
                check_q,
                sink,
            )?;
            let before_count = sink.out.len();
            for artifact in &out.artifacts {
                emit_artifact(artifact, source_path, sink)?;
            }
            if out.flows > 0 {
                let flow_opts = FlowCompileOptions {
                    envelope: EnvelopeOptions {
                        scope: cfg.scope.clone(),
                        source_path: source_path.to_owned(),
                        registry_package_path: None,
                    },
                    include_flow_source_map: false,
                    source_root: "/".to_owned(),
                    tool_root: "/".to_owned(),
                    unsafe_zen: (cfg.forbid_unsafe_zen).into(),
                    limits: CompilerLimits::default(),
                };
                let flow_outcomes =
                    compile_flow_program(cfg.checker, cfg.program, &[vpath], &flow_opts)
                        .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
                for flow_outcome in flow_outcomes {
                    match flow_outcome {
                        FlowCompileOutcome::Ok(flow_out) => {
                            for artifact in &flow_out.artifacts {
                                emit_artifact(artifact, source_path, sink)?;
                            }
                        }
                        FlowCompileOutcome::Err { diagnostics } => {
                            let diagnostics = enrich_effect_resolution_hint(diagnostics);
                            failures
                                .push(json!({ "file": source_path, "diagnostics": diagnostics }));
                        }
                    }
                }
            } else if sink.out.len() == before_count
                && !has_retained
                && cfg.module_selection == ModuleSelection::Single
            {
                failures.push(json!({
                    "file": source_path,
                    "diagnostics": [{
                        "code": "NORN-FLOW-RESULT",
                        "message": "module declares no Norn definitions or flows",
                    }],
                }));
            }
        }
    }
    Ok(failures)
}

fn run_ts_program_compilation_into(
    mounted: MountedTsContext,
    opts: &TsCompileOptions<'_>,
    single_module: bool,
    sink: &mut ArtifactSink<'_>,
) -> Result<(), AuthoringFailure> {
    let root_slices: Vec<&str> = mounted.root_vpaths.iter().map(String::as_str).collect();
    let checker = ProfileChecker::new(mounted.profile.clone());
    let mut program = AuthoringProgram::new(mounted.vfs, &root_slices, mounted.profile)
        .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
    if let Some(prefix) = mounted.effect_dist_prefix {
        program = program.with_effect_dist_prefix(prefix);
    }

    let mut scope = BTreeMap::new();
    scope.insert("environmentId".to_owned(), opts.env.to_owned());
    scope.insert("orgId".to_owned(), opts.org.to_owned());

    let (v2_roots, v1_roots) = v2::partition(&program, &root_slices);
    let outcomes = compile_definitions_program(&checker, &program, &v1_roots, |vpath| {
        let source_path = mounted
            .source_paths
            .get(vpath)
            .cloned()
            .unwrap_or_else(|| vpath.trim_start_matches('/').to_owned());
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: scope.clone(),
                source_path,
                registry_package_path: None,
            },
            allow_empty: true,
            forbid_unsafe_zen: Some(opts.forbid_unsafe_zen),
            tool_root: "/".to_owned(),
            limits: CompilerLimits::default(),
        }
    })
    .map_err(|err| AuthoringFailure::Io(err.to_string()))?;

    let cfg = FlowCollectConfig {
        checker: &checker,
        program: &program,
        scope: &scope,
        forbid_unsafe_zen: opts.forbid_unsafe_zen,
        module_selection: if single_module {
            ModuleSelection::Single
        } else {
            ModuleSelection::Multiple
        },
    };
    let mut failures = Vec::new();
    for (&vpath, outcome) in v1_roots.iter().zip(outcomes) {
        let source_path = mounted
            .source_paths
            .get(vpath)
            .map_or(vpath, String::as_str);
        failures.extend(collect_module_artifacts(
            &cfg,
            vpath,
            source_path,
            outcome,
            sink,
        )?);
    }
    failures.extend(v2::compile(
        &program,
        &v2_roots,
        &mounted.source_paths,
        &scope,
        sink,
    )?);

    if !failures.is_empty() {
        let doc = json!({
            "ok": false,
            "failures": failures,
        })
        .to_string();
        return Err(AuthoringFailure::Diagnostics(doc));
    }
    Ok(())
}

/// Compiles `TypeScript` targets and streams each emitted artifact directly into `out` under `budget`.
pub(crate) fn compile_ts_targets_into(
    target: TsCompileTarget<'_>,
    opts: &TsCompileOptions<'_>,
    seen_ids: &mut BTreeSet<String>,
    out: &mut BoundedJsonArray,
    budget: &mut InvocationBudget,
) -> Result<(), AuthoringFailure> {
    let single_module = match &target {
        TsCompileTarget::SingleFile { .. } => true,
        TsCompileTarget::Directory { root_files, .. } => root_files.len() == 1,
    };
    let (raw_entry, subdir_files_loaded) =
        match raw_cache::try_hit(&target, opts, single_module, seen_ids, out, budget)? {
            raw_cache::RawCacheLookup::Hit => return Ok(()),
            raw_cache::RawCacheLookup::Miss {
                entry,
                subdir_files,
            } => (entry, subdir_files),
        };
    let mut mounted = match target {
        TsCompileTarget::SingleFile {
            parent_dir,
            file_name,
            display_path,
            content,
        } => prepare_single_file_closure(
            parent_dir,
            file_name,
            display_path,
            content,
            opts.tool_root,
            opts.boundary_root,
            budget,
        )?,
        TsCompileTarget::Directory {
            root_dir,
            root_files,
            support_files,
            pinned_subdirs,
        } => {
            let subdir_files = match subdir_files_loaded {
                Some(files) => files,
                None => read_files_in_pinned_subdirs(pinned_subdirs, is_ts_support_file, budget)
                    .map_err(AuthoringFailure::Io)?,
            };
            let inputs = TsClosureInputs {
                root_files,
                support_files,
                subdir_files,
                package_hint_path: root_dir.display_path(),
            };
            prepare_ts_closure(root_dir, inputs, opts.tool_root, opts.boundary_root, budget)?
        }
    };
    let _stage = cache::stage("ts_compile");
    for source_path in mounted.source_paths.values_mut() {
        *source_path =
            super::compile_scope::provenance_source_path(source_path, opts.provenance_root);
    }
    let raw_recorder =
        raw_cache::RawCacheRecorder::new(raw_entry, out, &mut mounted, opts.boundary_root);
    let cached = mounted.compile_cache(
        "ts_compile",
        opts.boundary_root,
        (
            &mounted.source_paths,
            opts.org,
            opts.env,
            opts.forbid_unsafe_zen,
            single_module,
            v2::base_objects_cache_key(),
        ),
    );
    let mut sink = ArtifactSink {
        seen_ids,
        out,
        budget,
        emissions: None,
    };
    if let Some(emissions) = cached
        .as_ref()
        .and_then(TsCompileCache::read::<Vec<Emission>>)
    {
        emissions
            .iter()
            .try_for_each(|emission| emission.apply(&mut sink))?;
        if let Some(recorder) = &raw_recorder {
            recorder.record(&emissions, sink.out);
        }
        return Ok(());
    }
    let entry = mounted.mount_for_compile(opts.boundary_root, cached)?;
    sink.emissions = (entry.is_some() || raw_recorder.is_some()).then(Vec::new);
    run_ts_program_compilation_into(mounted, opts, single_module, &mut sink)?;
    if let Some(emissions) = sink.emissions {
        if let Some(recorder) = &raw_recorder {
            recorder.record(&emissions, sink.out);
        }
        if let Some(entry) = entry {
            entry.write(&emissions);
        }
    }
    Ok(())
}

/// Compiles one `TypeScript` target into a bounded JSON artifact array.
pub(crate) fn compile_ts_targets(
    target: TsCompileTarget<'_>,
    opts: &TsCompileOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    let mut seen_ids = BTreeSet::new();
    let mut out = BoundedJsonArray::new();
    compile_ts_targets_into(target, opts, &mut seen_ids, &mut out, budget)?;
    out.finish("typescript compile output", budget)
        .map_err(AuthoringFailure::Io)
}

fn mount_single_ts_file(
    path: &Path,
    tool_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<MountedTsContext, AuthoringFailure> {
    let (parent_dir, file_name, content) = open_single_ts_file_pinned(path, budget)?;
    let mut mounted = prepare_single_file_closure(
        &parent_dir,
        &file_name,
        path,
        content,
        tool_root,
        None,
        budget,
    )?;
    mounted.mount_effect()?;
    Ok(mounted)
}

fn finish_standalone_values(
    label: &str,
    path: &Path,
    out: Option<&Path>,
    result: Result<Vec<Value>, Vec<ProfileDiagnostic>>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    match result {
        Ok(values) => {
            let mut array = BoundedJsonArray::new();
            for item in &values {
                array
                    .push_value(label, item, budget)
                    .map_err(AuthoringFailure::Io)?;
            }
            let rendered = array.finish(label, budget).map_err(AuthoringFailure::Io)?;
            if let Some(out_path) = out {
                write_file_atomic(out_path, &rendered).map_err(AuthoringFailure::Io)?;
                Ok(String::new())
            } else {
                Ok(rendered)
            }
        }
        Err(diagnostics) => {
            let diagnostics = enrich_effect_resolution_hint(diagnostics);
            Err(AuthoringFailure::Diagnostics(diagnostics_json(
                &display_posix_path(path),
                &diagnostics,
            )))
        }
    }
}

/// Runs `ProfileChecker` on a single `TypeScript` file and returns `(reports_json, all_clean)`.
pub(crate) fn run_profile(
    path: &Path,
    tool_root: Option<&Path>,
) -> Result<(String, bool), AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    let mounted = mount_single_ts_file(path, tool_root, &mut budget)?;
    let root_slices: Vec<&str> = mounted.root_vpaths.iter().map(String::as_str).collect();
    let checker = ProfileChecker::new(mounted.profile);
    let mut reports = checker
        .check_vfs(mounted.vfs, &root_slices, mounted.effect_dist_prefix)
        .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
    for report in &mut reports {
        let diagnostics = std::mem::take(&mut report.diagnostics);
        report.diagnostics = enrich_effect_resolution_hint(diagnostics);
    }
    let clean = reports.iter().all(|report| report.diagnostics.is_empty());
    let mut array = BoundedJsonArray::new();
    for report in &reports {
        let value =
            serde_json::to_value(report).map_err(|err| AuthoringFailure::Io(err.to_string()))?;
        array
            .push_value("profile output", &value, &mut budget)
            .map_err(AuthoringFailure::Io)?;
    }
    let rendered = array
        .finish("profile output", &mut budget)
        .map_err(AuthoringFailure::Io)?;
    Ok((rendered, clean))
}

/// Compiles standalone `Norn.question` declarations from a `TypeScript` file.
pub(crate) fn run_question(
    path: &Path,
    out: Option<&Path>,
    tool_root: Option<&Path>,
    allow_empty: bool,
) -> Result<String, AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    let mounted = mount_single_ts_file(path, tool_root, &mut budget)?;
    let vpath = mounted
        .root_vpaths
        .first()
        .ok_or_else(|| AuthoringFailure::Io("missing virtual question path".into()))?;
    let checker = ProfileChecker::new(mounted.profile);
    let outcome = compile_questions_vfs(
        &checker,
        mounted.vfs,
        vpath,
        mounted.effect_dist_prefix,
        CompilerLimits::default(),
        allow_empty,
    )
    .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
    let result = match outcome {
        QuestionsCompileOutcome::Ok { questions } => Ok(questions),
        QuestionsCompileOutcome::Err { diagnostics } => Err(diagnostics),
    };
    finish_standalone_values("question output", path, out, result, &mut budget)
}

/// Compiles standalone `Norn.dashboard` declarations from a `TypeScript` file.
pub(crate) fn run_dashboard(
    path: &Path,
    out: Option<&Path>,
    tool_root: Option<&Path>,
) -> Result<String, AuthoringFailure> {
    let mut budget = InvocationBudget::new();
    let mounted = mount_single_ts_file(path, tool_root, &mut budget)?;
    let vpath = mounted
        .root_vpaths
        .first()
        .ok_or_else(|| AuthoringFailure::Io("missing virtual dashboard path".into()))?;
    let checker = ProfileChecker::new(mounted.profile);
    let outcome = compile_dashboards_vfs(
        &checker,
        mounted.vfs,
        vpath,
        mounted.effect_dist_prefix,
        CompilerLimits::default(),
    )
    .map_err(|err| AuthoringFailure::Io(err.to_string()))?;
    let result = match outcome {
        DashboardsCompileOutcome::Ok { dashboards } => Ok(dashboards),
        DashboardsCompileOutcome::Err { diagnostics } => Err(diagnostics),
    };
    finish_standalone_values("dashboard output", path, out, result, &mut budget)
}
