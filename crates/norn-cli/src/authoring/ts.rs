//! Native Rust `@norn/authoring/v2` `TypeScript` authoring compilation
//! backed by `norn-authoring` (`tsrs`, zero Node/Bun/`tsc`).
//!
//! All source and relative-import reads run through FD-pinned [`TrustedDir`] handles
//! under an invocation-wide [`InvocationBudget`] without reopening pathnames.

mod output;
pub(crate) mod v2;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use norn_authoring::{AuthoringProgram, BoundedVfs, Profile, extract_module_imports};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;

use crate::cache::{self, Entry, sha256_hex};

use self::output::{ArtifactSink, Emission};
use super::AuthoringFailure;
use super::fs_io::{
    BoundedJsonArray, InvocationBudget, LoadedFile, SourceLang, TrustedDir, classify_source_file,
    display_posix_path, is_json_file, read_files_in_pinned_subdirs,
};

const MAX_LOCAL_IMPORTS: usize = 128;
const MAX_LOCAL_IMPORT_DEPTH: usize = 16;

/// Shared compilation options for `TypeScript` authoring modules.
pub(crate) struct TsCompileOptions<'a> {
    pub(crate) org: &'a str,
    pub(crate) env: &'a str,
    pub(crate) boundary_root: Option<&'a Path>,
    /// Absolute root that absolute source paths are made relative to in `provenance.sourcePath`.
    pub(crate) provenance_root: Option<&'a Path>,
}

/// FD-pinned target passed to [`compile_ts_targets`].
pub(crate) enum TsCompileTarget<'a> {
    SingleFile {
        parent_dir: &'a TrustedDir,
        file_name: &'a str,
        display_path: &'a Path,
        content: String,
    },
    Directory {
        root_dir: &'a TrustedDir,
        root_files: Vec<LoadedFile>,
        support_files: &'a [LoadedFile],
        pinned_subdirs: &'a [(PathBuf, Arc<TrustedDir>)],
    },
}

struct MountedTsContext {
    profile: Profile,
    vfs: BoundedVfs,
    root_vpaths: Vec<String>,
    source_paths: BTreeMap<String, String>,
    closure_hash: Option<String>,
}

struct TsCompileCache {
    entry: Entry,
}

impl TsCompileCache {
    fn read<T: DeserializeOwned>(&self) -> Option<T> {
        self.entry.read()
    }
}

impl MountedTsContext {
    fn compile_cache(
        &self,
        stage: &'static str,
        boundary_root: Option<&Path>,
        options: impl Serialize,
    ) -> Option<TsCompileCache> {
        if boundary_root.is_some() {
            return None;
        }
        let closure = self.closure_hash.as_ref()?;
        let entry = Entry::new(stage, ("v2", closure, options))?;
        Some(TsCompileCache { entry })
    }
}

fn is_ts_support_file(_name: &str, path: &Path) -> bool {
    classify_source_file(path) == Some(SourceLang::TypeScript) || is_json_file(path)
}

fn normalize_lexical_relative(path: &Path) -> PathBuf {
    let mut up_count: usize = 0;
    let mut normals: Vec<&std::ffi::OsStr> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
            Component::ParentDir => {
                if normals.pop().is_none() {
                    up_count = up_count.saturating_add(1);
                }
            }
            Component::Normal(part) => normals.push(part),
        }
    }
    let mut normalized = PathBuf::new();
    for _step in 0..up_count {
        normalized.push("..");
    }
    for part in normals {
        normalized.push(part);
    }
    normalized
}

fn normalize_display_join(base: &Path, rel: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in base.join(rel).components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn relative_candidates(importer_rel: &Path, specifier: &str) -> Vec<PathBuf> {
    let importer_dir = importer_rel.parent().unwrap_or_else(|| Path::new(""));
    let base = normalize_lexical_relative(&importer_dir.join(specifier));
    let mut probes = Vec::with_capacity(6);
    probes.push(base.clone());
    for suffix in [".ts", ".tsx", ".d.ts", ".json"] {
        let mut with_ext = base.as_os_str().to_os_string();
        with_ext.push(suffix);
        probes.push(PathBuf::from(with_ext));
    }
    probes.push(base.join("index.ts"));
    probes
}

fn fold_within_root(rel: &Path) -> Option<PathBuf> {
    let mut folded = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(segment) => folded.push(segment),
            Component::CurDir => {}
            Component::ParentDir => {
                if !folded.pop() {
                    return None;
                }
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(folded)
}

fn count_leading_parent_dirs(rel: &Path) -> usize {
    let mut count = 0_usize;
    for comp in rel.components() {
        if comp == Component::ParentDir {
            count = count.saturating_add(1);
        } else {
            break;
        }
    }
    count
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

struct TsClosureInputs<'a> {
    root_files: Vec<LoadedFile>,
    support_files: &'a [LoadedFile],
    subdir_files: Vec<LoadedFile>,
    package_hint_path: &'a Path,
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

fn collect_ts_import_closure(
    base_dir: &TrustedDir,
    inputs: TsClosureInputs<'_>,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<(Vec<PathBuf>, Vec<LoadedFile>), AuthoringFailure> {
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
    while let Some((current, depth)) = queue.pop_front() {
        if depth < MAX_LOCAL_IMPORT_DEPTH && !is_json_file(&current.display_path) {
            let file_name = display_posix_path(&current.rel_path);
            let extracted = extract_module_imports(&current.content, &file_name);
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
    Ok((root_rels, loaded))
}

fn prepare_ts_closure(
    base_dir: &TrustedDir,
    inputs: TsClosureInputs<'_>,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<MountedTsContext, AuthoringFailure> {
    let _stage = cache::stage("mount_vfs");
    let (root_rels, loaded) = collect_ts_import_closure(base_dir, inputs, boundary_root, budget)?;
    let profile = Profile::load().map_err(|err| AuthoringFailure::Io(err.to_string()))?;
    let mut vfs = BoundedVfs::default();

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
    for root_rel in root_rels {
        let vpath = rel_to_vpath.remove(&root_rel).ok_or_else(|| {
            AuthoringFailure::Io(format!(
                "{}: missing mounted virtual path",
                root_rel.display()
            ))
        })?;
        root_vpaths.push(vpath);
    }

    let closure_hash = hashes.and_then(|hashes| {
        let key = serde_json::to_string(&(&root_vpaths, hashes)).ok()?;
        Some(sha256_hex(key.as_bytes()))
    });
    Ok(MountedTsContext {
        profile,
        vfs,
        root_vpaths,
        source_paths,
        closure_hash,
    })
}

fn run_ts_program_compilation_into(
    mounted: MountedTsContext,
    opts: &TsCompileOptions<'_>,
    sink: &mut ArtifactSink<'_>,
) -> Result<(), AuthoringFailure> {
    let root_slices: Vec<&str> = mounted.root_vpaths.iter().map(String::as_str).collect();
    let program = AuthoringProgram::new(mounted.vfs, &root_slices, mounted.profile)
        .map_err(|err| AuthoringFailure::Io(err.to_string()))?;

    let mut scope = BTreeMap::new();
    scope.insert("environmentId".to_owned(), opts.env.to_owned());
    scope.insert("orgId".to_owned(), opts.org.to_owned());

    let (v2_roots, v1_roots) = v2::partition(&program, &root_slices);
    let mut failures = Vec::new();
    for vpath in v1_roots {
        let source_path = mounted
            .source_paths
            .get(vpath)
            .map_or(vpath, String::as_str);
        failures.push(json!({
            "file": source_path,
            "diagnostics": [{
                "code": "NORN-V1-RETIRED",
                "message": "v1 `@norn/authoring` compilation has been retired; import from `@norn/authoring/v2` instead",
            }],
        }));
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
    let mut mounted = match target {
        TsCompileTarget::SingleFile {
            parent_dir,
            file_name,
            display_path,
            content,
        } => {
            let root_file = LoadedFile {
                display_path: display_path.to_path_buf(),
                rel_path: PathBuf::from(file_name),
                content,
            };
            let inputs = TsClosureInputs {
                root_files: vec![root_file],
                support_files: &[],
                subdir_files: Vec::new(),
                package_hint_path: display_path,
            };
            prepare_ts_closure(parent_dir, inputs, opts.boundary_root, budget)?
        }
        TsCompileTarget::Directory {
            root_dir,
            root_files,
            support_files,
            pinned_subdirs,
        } => {
            let subdir_files =
                read_files_in_pinned_subdirs(pinned_subdirs, is_ts_support_file, budget)
                    .map_err(AuthoringFailure::Io)?;
            let inputs = TsClosureInputs {
                root_files,
                support_files,
                subdir_files,
                package_hint_path: root_dir.display_path(),
            };
            prepare_ts_closure(root_dir, inputs, opts.boundary_root, budget)?
        }
    };
    let _stage = cache::stage("ts_compile");
    for source_path in mounted.source_paths.values_mut() {
        *source_path =
            super::compile_scope::provenance_source_path(source_path, opts.provenance_root);
    }
    let cached = mounted.compile_cache(
        "ts_compile",
        opts.boundary_root,
        (
            &mounted.source_paths,
            opts.org,
            opts.env,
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
        return emissions
            .iter()
            .try_for_each(|emission| emission.apply(&mut sink));
    }
    let entry = cached.map(|cache| cache.entry);
    sink.emissions = entry.is_some().then(Vec::new);
    run_ts_program_compilation_into(mounted, opts, &mut sink)?;
    if let (Some(entry), Some(emissions)) = (entry, sink.emissions) {
        entry.write(&emissions);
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
