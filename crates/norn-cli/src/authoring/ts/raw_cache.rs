//! Raw-input fast-path cache for `norn compile`.
//!
//! Keys directly on raw source bytes, flags, and provenance paths before loading
//! `Profile`, parsing with `tsrs_parser`, building `BoundedVfs`, or touching `serde_json`.
//! Any relative imports outside the initial files and any pinned on-disk `effect`
//! directory are recorded in the binary cache header and revalidated on hit.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use norn_authoring::RetainedDefinitionDoc;

pub(in crate::authoring) fn normalize_lexical_relative(path: &Path) -> PathBuf {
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

pub(super) fn normalize_display_join(base: &Path, rel: &Path) -> PathBuf {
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

pub(super) fn relative_candidates(importer_rel: &Path, specifier: &str) -> Vec<PathBuf> {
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

/// Folds `..` lexically in a workspace-relative path; `None` when it climbs above the root.
pub(super) fn fold_within_root(rel: &Path) -> Option<PathBuf> {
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

pub(super) fn count_leading_parent_dirs(rel: &Path) -> usize {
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

use super::effect;
use super::output::{ArtifactSink, Emission, retain_question};
use super::v2;
use super::{
    AuthoringFailure, BoundedJsonArray, InvocationBudget, LoadedFile, TrustedDir, TsCompileOptions,
    TsCompileTarget, display_posix_path, is_ts_support_file,
};
use crate::authoring::compile_scope::provenance_source_path;
use crate::authoring::trusted_dir::read_files_in_pinned_subdirs;
use crate::cache::{self, Entry, KeyBuilder, sha256_hex};

pub(super) enum RawCacheLookup {
    Hit,
    Miss {
        entry: Option<Entry>,
        subdir_files: Option<Vec<LoadedFile>>,
    },
}

pub(super) fn try_hit(
    target: &TsCompileTarget<'_>,
    opts: &TsCompileOptions<'_>,
    single_module: bool,
    seen_ids: &mut BTreeSet<String>,
    out: &mut BoundedJsonArray,
    budget: &mut InvocationBudget,
) -> Result<RawCacheLookup, AuthoringFailure> {
    let _stage = cache::stage("compile_raw");
    match target {
        TsCompileTarget::SingleFile {
            parent_dir,
            file_name,
            display_path,
            content,
        } => {
            let entry = single_file_entry(file_name, display_path, content, opts);
            if let Some(entry) = &entry
                && try_apply(entry, parent_dir, seen_ids, out, budget)?
            {
                return Ok(RawCacheLookup::Hit);
            }
            Ok(RawCacheLookup::Miss {
                entry,
                subdir_files: None,
            })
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
            let entry = directory_entry(
                root_files,
                support_files,
                &subdir_files,
                opts,
                single_module,
            );
            if let Some(entry) = &entry
                && try_apply(entry, root_dir, seen_ids, out, budget)?
            {
                return Ok(RawCacheLookup::Hit);
            }
            Ok(RawCacheLookup::Miss {
                entry,
                subdir_files: Some(subdir_files),
            })
        }
    }
}

pub(super) struct RawCacheRecorder {
    entry: Entry,
    start_len: usize,
    start_count: usize,
    effect_dir: Option<PathBuf>,
    effect_key: String,
    extra_imports: Vec<(PathBuf, String)>,
}

impl RawCacheRecorder {
    pub(super) fn new(
        entry: Option<Entry>,
        out: &BoundedJsonArray,
        mounted: &mut super::MountedTsContext,
        boundary_root: Option<&Path>,
    ) -> Option<Self> {
        let entry = entry?;
        let effect_key = mounted.effect_key(boundary_root)?;
        Some(Self {
            entry,
            start_len: out.raw_bytes().len(),
            start_count: out.len(),
            effect_dir: mounted.effect_dir.clone(),
            effect_key,
            extra_imports: std::mem::take(&mut mounted.extra_imports),
        })
    }

    pub(super) fn record(&self, emissions: &[Emission], out: &BoundedJsonArray) {
        let slice = out.raw_bytes().get(self.start_len..).unwrap_or_default();
        let raw_items = slice
            .strip_prefix(b"[")
            .or_else(|| slice.strip_prefix(b","))
            .unwrap_or(slice);
        let emitted_ids: Vec<String> = emissions
            .iter()
            .filter_map(|em| match em {
                Emission::Artifact { artifact_id, .. } => artifact_id.clone(),
                Emission::Retained(_, _) => None,
            })
            .collect();
        let retained_questions: Vec<(String, RetainedDefinitionDoc)> = emissions
            .iter()
            .filter_map(|em| match em {
                Emission::Retained(path, doc) => Some((path.clone(), doc.clone())),
                Emission::Artifact { .. } => None,
            })
            .collect();
        write(
            &self.entry,
            &RawCompileWrite {
                extra_imports: &self.extra_imports,
                effect_dir: self.effect_dir.as_deref(),
                effect_key: &self.effect_key,
                emitted_ids: &emitted_ids,
                artifact_count: out.len().saturating_sub(self.start_count),
                raw_items,
                retained_questions: &retained_questions,
            },
        );
    }
}

pub(super) struct RawCompileWrite<'a> {
    pub(super) extra_imports: &'a [(PathBuf, String)],
    pub(super) effect_dir: Option<&'a Path>,
    pub(super) effect_key: &'a str,
    pub(super) emitted_ids: &'a [String],
    pub(super) artifact_count: usize,
    pub(super) raw_items: &'a [u8],
    pub(super) retained_questions: &'a [(String, RetainedDefinitionDoc)],
}

fn push_common_key(
    key: &mut KeyBuilder,
    opts: &TsCompileOptions<'_>,
    single_module: bool,
    base_objects_key: Option<&str>,
) {
    key.push_str(opts.org);
    key.push_str(opts.env);
    key.push_bool(opts.forbid_unsafe_zen);
    key.push_bool(single_module);
    key.push_opt_path(opts.tool_root);
    key.push_opt_str(base_objects_key);
}

fn push_loaded_files(key: &mut KeyBuilder, files: &[LoadedFile], provenance_root: Option<&Path>) {
    key.push_u64(u64::try_from(files.len()).unwrap_or(u64::MAX));
    for file in files {
        key.push_bytes(file.rel_path.as_os_str().as_encoded_bytes());
        let shown =
            provenance_source_path(&display_posix_path(&file.display_path), provenance_root);
        key.push_str(&shown);
        key.push_str(&sha256_hex(file.content.as_bytes()));
    }
}

pub(super) fn single_file_entry(
    file_name: &str,
    display_path: &Path,
    content: &str,
    opts: &TsCompileOptions<'_>,
) -> Option<Entry> {
    if opts.boundary_root.is_some() || !cache::active() {
        return None;
    }
    let mut key = KeyBuilder::new();
    key.push_u64(0);
    let base_key = v2::base_objects_cache_key();
    push_common_key(&mut key, opts, true, base_key.as_deref());
    key.push_str(file_name);
    let shown = provenance_source_path(&display_posix_path(display_path), opts.provenance_root);
    key.push_str(&shown);
    key.push_str(&sha256_hex(content.as_bytes()));
    Entry::new_raw("compile_raw", key.as_bytes())
}

pub(super) fn directory_entry(
    root_files: &[LoadedFile],
    support_files: &[LoadedFile],
    subdir_files: &[LoadedFile],
    opts: &TsCompileOptions<'_>,
    single_module: bool,
) -> Option<Entry> {
    if opts.boundary_root.is_some() || !cache::active() {
        return None;
    }
    let mut key = KeyBuilder::new();
    key.push_u64(1);
    let base_key = v2::base_objects_cache_key();
    push_common_key(&mut key, opts, single_module, base_key.as_deref());
    push_loaded_files(&mut key, root_files, opts.provenance_root);
    push_loaded_files(&mut key, support_files, opts.provenance_root);
    push_loaded_files(&mut key, subdir_files, opts.provenance_root);
    Entry::new_raw("compile_raw", key.as_bytes())
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn read_u32(&mut self) -> Option<u32> {
        let head = self.0.get(..4)?;
        self.0 = self.0.get(4..)?;
        Some(u32::from_le_bytes(head.try_into().ok()?))
    }

    fn read_bytes(&mut self) -> Option<&'a [u8]> {
        let len = usize::try_from(self.read_u32()?).ok()?;
        let slice = self.0.get(..len)?;
        self.0 = self.0.get(len..)?;
        Some(slice)
    }

    fn read_str(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.read_bytes()?).ok()
    }
}

fn push_u32(out: &mut Vec<u8>, value: usize) -> Option<()> {
    let value = u32::try_from(value).ok()?;
    out.extend_from_slice(&value.to_le_bytes());
    Some(())
}

fn push_slice(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    push_u32(out, bytes.len())?;
    out.extend_from_slice(bytes);
    Some(())
}

pub(super) fn write(entry: &Entry, record: &RawCompileWrite<'_>) {
    let questions_bytes = if record.retained_questions.is_empty() {
        Vec::new()
    } else {
        let Ok(bytes) = norn_ir::canonical::canonical_json_of(record.retained_questions) else {
            return;
        };
        bytes
    };
    let mut buf = Vec::with_capacity(
        64_usize
            .saturating_add(record.raw_items.len())
            .saturating_add(questions_bytes.len()),
    );
    if push_u32(&mut buf, record.extra_imports.len()).is_none() {
        return;
    }
    for (rel, sha) in record.extra_imports {
        let Some(rel_str) = rel.to_str() else {
            return;
        };
        if push_slice(&mut buf, rel_str.as_bytes()).is_none()
            || push_slice(&mut buf, sha.as_bytes()).is_none()
        {
            return;
        }
    }
    let effect_dir_bytes = record
        .effect_dir
        .map_or(&[][..], |dir| dir.as_os_str().as_encoded_bytes());
    if push_slice(&mut buf, effect_dir_bytes).is_none()
        || push_slice(&mut buf, record.effect_key.as_bytes()).is_none()
        || push_u32(&mut buf, record.emitted_ids.len()).is_none()
    {
        return;
    }
    for id in record.emitted_ids {
        if push_slice(&mut buf, id.as_bytes()).is_none() {
            return;
        }
    }
    if push_u32(&mut buf, record.artifact_count).is_none()
        || push_slice(&mut buf, &questions_bytes).is_none()
        || push_slice(&mut buf, record.raw_items).is_none()
    {
        return;
    }
    entry.write_raw(&buf);
}

pub(super) fn try_apply(
    entry: &Entry,
    base_dir: &TrustedDir,
    seen_ids: &mut BTreeSet<String>,
    out: &mut BoundedJsonArray,
    budget: &mut InvocationBudget,
) -> Result<bool, AuthoringFailure> {
    let Some(bytes) = entry.read_raw() else {
        return Ok(false);
    };
    let Some(applied) = try_apply_bytes(&bytes, base_dir, seen_ids, out, budget)? else {
        return Ok(false);
    };
    Ok(applied)
}

fn try_apply_bytes(
    bytes: &[u8],
    base_dir: &TrustedDir,
    seen_ids: &mut BTreeSet<String>,
    out: &mut BoundedJsonArray,
    budget: &mut InvocationBudget,
) -> Result<Option<bool>, AuthoringFailure> {
    let mut cur = Cursor(bytes);
    let Some(import_count) = cur.read_u32().and_then(|n| usize::try_from(n).ok()) else {
        return Ok(None);
    };
    let mut probe_budget = budget.clone();
    for _ in 0..import_count {
        let (Some(rel), Some(expected_sha)) = (cur.read_str(), cur.read_str()) else {
            return Ok(None);
        };
        let Ok(Some(text)) = base_dir.probe_import_file_rel(Path::new(rel), &mut probe_budget)
        else {
            return Ok(None);
        };
        if sha256_hex(text.as_bytes()) != expected_sha {
            return Ok(None);
        }
    }
    let (Some(effect_dir_bytes), Some(expected_effect_key)) = (cur.read_bytes(), cur.read_str())
    else {
        return Ok(None);
    };
    if !effect_dir_bytes.is_empty() {
        let Ok(dir_str) = std::str::from_utf8(effect_dir_bytes) else {
            return Ok(None);
        };
        let actual = cache::memoized_effect_fingerprint(Path::new(dir_str), effect::fingerprint);
        if actual.as_deref() != Some(expected_effect_key) {
            return Ok(None);
        }
    }
    let Some(id_count) = cur.read_u32().and_then(|n| usize::try_from(n).ok()) else {
        return Ok(None);
    };
    let mut emitted_ids = Vec::with_capacity(id_count);
    for _ in 0..id_count {
        let Some(id) = cur.read_str() else {
            return Ok(None);
        };
        if seen_ids.get(id).is_some() {
            return Ok(None);
        }
        emitted_ids.push(id);
    }
    let (Some(artifact_count), Some(questions_bytes), Some(raw_items)) = (
        cur.read_u32().and_then(|n| usize::try_from(n).ok()),
        cur.read_bytes(),
        cur.read_bytes(),
    ) else {
        return Ok(None);
    };
    if !cur.0.is_empty() {
        return Ok(None);
    }
    *budget = probe_budget;
    for id in emitted_ids {
        seen_ids.insert(id.to_owned());
    }
    if artifact_count > 0 {
        out.push_raw_items(
            "typescript compile output",
            raw_items,
            artifact_count,
            budget,
        )
        .map_err(AuthoringFailure::Io)?;
    }
    if budget.questions.is_some() && !questions_bytes.is_empty() {
        let Ok(questions) =
            serde_json::from_slice::<Vec<(String, RetainedDefinitionDoc)>>(questions_bytes)
        else {
            return Ok(None);
        };
        let mut sink = ArtifactSink {
            seen_ids,
            out,
            budget,
            emissions: None,
        };
        for (source_path, doc) in &questions {
            retain_question(source_path, doc, &mut sink)?;
        }
    }
    Ok(Some(true))
}
