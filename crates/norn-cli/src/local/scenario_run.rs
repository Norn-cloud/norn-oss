//! Invocation-local boot inputs, raw-input fast-path cache (`test_inputs`), and
//! parallel preparation/execution for the unconfined `norn test` CLI.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use norn_api::local_cell::ScenarioCell;

use super::pack::{LoadedBaseLayers, LoadedPacks, MAX_PACK_BYTES, PackInput};
use super::scenario::seed::{SeedTargetKey, collect_seed_targets};
use super::scenario::{
    Scenario, ScenarioOutcome, ScenarioStep, TestArgs, UploadFixture, render_test_outcomes,
    run_started_scenario,
};
use super::scenario_parse::parse_loaded_scenario;
use super::{
    BootFailure, SnapshotAccess, collect_referenced_questions, format_refusal, load_boot_app_layer,
    load_boot_base_layers, open_scenario_cell, scenario_snapshot, scenario_start_ms,
};
use crate::authoring::{
    CommandOutput, InvocationBudget, TrustedDir, base_packs::is_foundation_alias,
    find_norn_app_root_from_dir,
};
use crate::cache::{self, Entry, KeyBuilder, SnapshotEntry, sha256_hex};

const MAX_SCENARIO_BYTES_LABEL: &str = "16 MiB scenario file limit";
const MAX_DEP_FILES: usize = 512;
const MAX_IMPORT_DEPTH: usize = 16;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BaseKey<'a> {
    org: &'a str,
    env: &'a str,
    base: &'a [PathBuf],
    boundary: Option<&'a Path>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PackKey<'a> {
    org: &'a str,
    env: &'a str,
    base: &'a [PathBuf],
    app: Option<&'a PackInput>,
    boundary: Option<&'a Path>,
}

type SnapshotKey = (u64, Vec<SeedTargetKey>, Vec<String>);

struct PreparedBoot {
    packs: Arc<LoadedPacks>,
    start_ms: u64,
    seed_targets: Vec<SeedTargetKey>,
    referenced_questions: BTreeSet<String>,
    standalone_key: Vec<String>,
    snapshot: Option<SnapshotEntry>,
    warmed: Option<Result<ScenarioCell, BootFailure>>,
}

impl PreparedBoot {
    fn open(&self, scenario: &Scenario, save_snapshot: bool) -> Result<ScenarioCell, BootFailure> {
        let _stage = cache::stage("scenario_setup");
        open_scenario_cell(
            &scenario.org,
            &scenario.env,
            self.start_ms,
            &self.packs,
            &self.seed_targets,
            &self.referenced_questions,
            SnapshotAccess::new(self.snapshot.as_ref(), save_snapshot),
        )
    }
}

type BootPlan = Result<PreparedBoot, BootFailure>;
type Outcome = Result<ScenarioOutcome, String>;

fn scenario_has_external_step_io(scenario: &Scenario) -> bool {
    scenario.steps.iter().any(|step| {
        matches!(step, ScenarioStep::Plan(_) | ScenarioStep::Apply(_))
            || matches!(step, ScenarioStep::Upload(upload) if matches!(upload.fixture, UploadFixture::File(_)))
    })
}

/// A scenario's boot key includes scope, start time, and the compiled base/app/retained
/// digests. Steps that can read additional files execute normally.
fn outcome_key<'a>(
    scenario: &'a Scenario,
    boot: &'a BootPlan,
) -> Option<(&'a str, &'a [u8], &'a str)> {
    if scenario_has_external_step_io(scenario) {
        return None;
    }
    Some((
        boot.as_ref().ok()?.snapshot.as_ref()?.key()?,
        scenario.source.path.as_os_str().as_encoded_bytes(),
        scenario.source.digest.as_deref()?,
    ))
}

fn prepare(scenarios: &[Scenario]) -> Vec<BootPlan> {
    let mut unique_bases: Vec<BaseKey<'_>> = Vec::new();
    let mut seen_bases: BTreeSet<BaseKey<'_>> = BTreeSet::new();
    let mut unique_packs: Vec<PackKey<'_>> = Vec::new();
    let mut seen_packs: BTreeSet<PackKey<'_>> = BTreeSet::new();
    for scenario in scenarios {
        let pack_key = PackKey {
            org: &scenario.org,
            env: &scenario.env,
            base: &scenario.base_packs,
            app: scenario.pack.as_ref(),
            boundary: scenario.boundary_root.as_deref(),
        };
        if seen_packs.insert(pack_key) {
            unique_packs.push(pack_key);
        }
        let base_key = BaseKey {
            org: pack_key.org,
            env: pack_key.env,
            base: pack_key.base,
            boundary: pack_key.boundary,
        };
        if seen_bases.insert(base_key) {
            unique_bases.push(base_key);
        }
    }

    let bases = load_bases_parallel(&unique_bases);
    let loaded_packs = load_packs_parallel(&unique_packs, &bases);

    let mut snapshots_by_pack: BTreeMap<PackKey<'_>, BTreeMap<SnapshotKey, Option<SnapshotEntry>>> =
        BTreeMap::new();
    scenarios
        .iter()
        .map(|scenario| {
            let key = PackKey {
                org: &scenario.org,
                env: &scenario.env,
                base: &scenario.base_packs,
                app: scenario.pack.as_ref(),
                boundary: scenario.boundary_root.as_deref(),
            };
            let loaded = loaded_packs
                .get(&key)
                .ok_or_else(|| BootFailure::Io("missing prepared pack entry".to_owned()))?
                .as_ref()
                .map_err(Clone::clone)?;
            let start_ms = scenario_start_ms(scenario.clock_ms);
            let seed_targets = collect_seed_targets(&scenario.steps);
            let referenced_questions = collect_referenced_questions(&scenario.steps);
            let standalone_key: Vec<String> = loaded
                .standalone_questions
                .iter()
                .filter(|q| super::has_question_id(&referenced_questions, &q.id))
                .map(|q| q.id.clone())
                .collect();
            let snapshot = snapshots_by_pack
                .entry(key)
                .or_default()
                .entry((start_ms, seed_targets.clone(), standalone_key.clone()))
                .or_insert_with(|| {
                    let _stage = cache::stage("scenario_setup");
                    scenario_snapshot(
                        &scenario.org,
                        &scenario.env,
                        start_ms,
                        loaded,
                        &seed_targets,
                        &referenced_questions,
                    )
                });
            Ok(PreparedBoot {
                packs: Arc::clone(loaded),
                start_ms,
                seed_targets,
                referenced_questions,
                standalone_key,
                snapshot: snapshot.clone(),
                warmed: None,
            })
        })
        .collect()
}

fn load_bases_parallel<'a>(
    keys: &[BaseKey<'a>],
) -> BTreeMap<BaseKey<'a>, Result<LoadedBaseLayers, BootFailure>> {
    if keys.len() <= 1 {
        return keys
            .iter()
            .copied()
            .map(|key| {
                (
                    key,
                    load_boot_base_layers(key.org, key.env, key.base, key.boundary),
                )
            })
            .collect();
    }
    let workers = thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(keys.len());
    let chunk_size = keys.len().div_ceil(workers);
    let context = cache::Context::current();
    let mut results: Vec<Option<Result<LoadedBaseLayers, BootFailure>>> =
        (0..keys.len()).map(|_| None).collect();
    thread::scope(|scope| {
        for (key_chunk, out_chunk) in keys.chunks(chunk_size).zip(results.chunks_mut(chunk_size)) {
            let context = &context;
            scope.spawn(move || {
                context.run(|| {
                    for (key, slot) in key_chunk.iter().zip(out_chunk) {
                        *slot = Some(load_boot_base_layers(
                            key.org,
                            key.env,
                            key.base,
                            key.boundary,
                        ));
                    }
                });
            });
        }
    });
    keys.iter()
        .copied()
        .zip(results)
        .filter_map(|(key, res)| res.map(|val| (key, val)))
        .collect()
}

fn load_packs_parallel<'a>(
    keys: &[PackKey<'a>],
    bases: &BTreeMap<BaseKey<'a>, Result<LoadedBaseLayers, BootFailure>>,
) -> BTreeMap<PackKey<'a>, Result<Arc<LoadedPacks>, BootFailure>> {
    let load_one = |key: PackKey<'a>| -> Result<Arc<LoadedPacks>, BootFailure> {
        let base_key = BaseKey {
            org: key.org,
            env: key.env,
            base: key.base,
            boundary: key.boundary,
        };
        let base = bases
            .get(&base_key)
            .ok_or_else(|| BootFailure::Io("missing prepared base layer".to_owned()))?
            .as_ref()
            .map_err(Clone::clone)?;
        load_boot_app_layer(base, key.org, key.env, key.app, key.boundary).map(Arc::new)
    };
    if keys.len() <= 1 {
        return keys
            .iter()
            .copied()
            .map(|key| (key, load_one(key)))
            .collect();
    }
    let workers = thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(keys.len());
    let chunk_size = keys.len().div_ceil(workers);
    let context = cache::Context::current();
    let mut results: Vec<Option<Result<Arc<LoadedPacks>, BootFailure>>> =
        (0..keys.len()).map(|_| None).collect();
    thread::scope(|scope| {
        for (key_chunk, out_chunk) in keys.chunks(chunk_size).zip(results.chunks_mut(chunk_size)) {
            let context = &context;
            let load_one = &load_one;
            scope.spawn(move || {
                context.run(|| {
                    for (&key, slot) in key_chunk.iter().zip(out_chunk) {
                        *slot = Some(load_one(key));
                    }
                });
            });
        }
    });
    keys.iter()
        .copied()
        .zip(results)
        .filter_map(|(key, res)| res.map(|val| (key, val)))
        .collect()
}

fn warm_shared_snapshots(scenarios: &[Scenario], plans: &mut [BootPlan]) {
    let mut groups: BTreeMap<(PackKey<'_>, SnapshotKey), Vec<usize>> = BTreeMap::new();
    for (idx, (scenario, plan)) in scenarios.iter().zip(plans.iter()).enumerate() {
        let Ok(prepared) = plan else { continue };
        let key = PackKey {
            org: &scenario.org,
            env: &scenario.env,
            base: &scenario.base_packs,
            app: scenario.pack.as_ref(),
            boundary: scenario.boundary_root.as_deref(),
        };
        groups
            .entry((
                key,
                (
                    prepared.start_ms,
                    prepared.seed_targets.clone(),
                    prepared.standalone_key.clone(),
                ),
            ))
            .or_default()
            .push(idx);
    }
    for ((_, (start_ms, _, _)), indices) in groups {
        let Some((&first, rest)) = indices.split_first() else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        let template = match (plans.get(first), scenarios.get(first)) {
            (Some(Ok(prepared)), Some(scenario)) => prepared.open(scenario, true),
            _ => continue,
        };
        match template {
            Ok(cell) => {
                for &idx in rest {
                    if let Some(Ok(prepared)) = plans.get_mut(idx) {
                        let _stage = cache::stage("scenario_setup");
                        let cloned = cell
                            .clone_fresh_in_memory(start_ms)
                            .map_err(|refusal| BootFailure::Refused(format_refusal(&refusal)));
                        prepared.warmed = Some(cloned);
                    }
                }
                if let Some(Ok(prepared)) = plans.get_mut(first) {
                    prepared.warmed = Some(Ok(cell));
                }
            }
            Err(failure) => {
                for &idx in &indices {
                    if let Some(Ok(prepared)) = plans.get_mut(idx) {
                        prepared.warmed = Some(Err(failure.clone()));
                    }
                }
            }
        }
    }
}

fn run_chunk(scenarios: &[Scenario], plans: &mut [BootPlan], outcomes: &mut [Option<Outcome>]) {
    for ((scenario, plan), slot) in scenarios.iter().zip(plans).zip(outcomes) {
        let boot = match plan {
            Ok(prepared) => prepared
                .warmed
                .take()
                .unwrap_or_else(|| prepared.open(scenario, false))
                .map(|cell| (cell, prepared.packs.base.clone())),
            Err(failure) => Err(failure.clone()),
        };
        *slot = Some(run_started_scenario(scenario, boot));
    }
}

pub(super) fn run_scenarios(scenarios: &[Scenario]) -> Result<Vec<ScenarioOutcome>, String> {
    let mut plans = prepare(scenarios);
    let entry = {
        let _stage = cache::stage("scenario_result");
        let entry = scenarios
            .iter()
            .zip(&plans)
            .map(|(scenario, plan)| outcome_key(scenario, plan))
            .collect::<Option<Vec<_>>>()
            .and_then(|keys| Entry::new("scenario_result", keys));
        if let Some(cached) = entry.as_ref().and_then(Entry::read) {
            return Ok(cached);
        }
        entry
    };
    warm_shared_snapshots(scenarios, &mut plans);
    let mut outcomes: Vec<Option<Outcome>> = (0..scenarios.len()).map(|_| None).collect();
    if scenarios.len() <= 1 {
        run_chunk(scenarios, &mut plans, &mut outcomes);
    } else {
        run_parallel(scenarios, &mut plans, &mut outcomes);
    }
    let outcomes: Vec<_> = outcomes
        .into_iter()
        .map(|slot| slot.ok_or_else(|| "scenario worker left an empty result".to_owned())?)
        .collect::<Result<_, _>>()?;
    if let Some(entry) = entry
        && outcomes
            .iter()
            .all(|outcome| outcome.startup_error.is_none())
    {
        let _stage = cache::stage("scenario_result");
        entry.write(&outcomes);
    }
    Ok(outcomes)
}

fn run_parallel(scenarios: &[Scenario], plans: &mut [BootPlan], outcomes: &mut [Option<Outcome>]) {
    cache::mark_parallel("scenario_steps");
    let workers = thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(scenarios.len());
    let context = cache::Context::current();
    let chunk_size = scenarios.len().div_ceil(workers);
    thread::scope(|scope| {
        let chunks = scenarios
            .chunks(chunk_size)
            .zip(plans.chunks_mut(chunk_size))
            .zip(outcomes.chunks_mut(chunk_size));
        for ((inputs, boots), slots) in chunks {
            let context = &context;
            scope.spawn(move || context.run(|| run_chunk(inputs, boots, slots)));
        }
    });
}

/// Unconfined `norn test` entry point with raw-input fast-path cache (`test_inputs`).
pub(super) fn run_unconfined_test(args: &TestArgs, files: &[PathBuf]) -> CommandOutput {
    let mut raw_files: Vec<(&Path, String)> = Vec::with_capacity(files.len());
    for file in files {
        match crate::cell::read_regular_file_bounded(file, MAX_PACK_BYTES, MAX_SCENARIO_BYTES_LABEL)
        {
            Ok(text) => raw_files.push((file.as_path(), text)),
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        }
    }

    let raw_entry = {
        let _stage = cache::stage("test_inputs");
        let entry = build_test_inputs_entry(args, &raw_files);
        if let Some(output) = entry.as_ref().and_then(try_read_test_inputs) {
            return output;
        }
        entry
    };

    let mut scenarios = Vec::with_capacity(raw_files.len());
    for (file, text) in &raw_files {
        match parse_loaded_scenario(file, text, args) {
            Ok(scenario) => scenarios.push(scenario),
            Err(err) => return CommandOutput::usage_or_io_error(&err),
        }
    }

    let outcomes = match run_scenarios(&scenarios) {
        Ok(outcomes) => outcomes,
        Err(err) => return CommandOutput::usage_or_io_error(&err),
    };
    let output = render_test_outcomes(args.json, &outcomes);
    if let Some(entry) = raw_entry
        && outcomes.iter().all(|o| o.startup_error.is_none())
        && scenarios.iter().all(|s| !scenario_has_external_step_io(s))
        && let Some(deps) = collect_test_deps(&scenarios)
    {
        let _stage = cache::stage("test_inputs");
        write_test_inputs(&entry, &deps, &output);
    }
    output
}

fn build_test_inputs_entry(args: &TestArgs, raw_files: &[(&Path, String)]) -> Option<Entry> {
    if !cache::active() {
        return None;
    }
    let cwd = std::env::current_dir().ok()?;
    let mut key = KeyBuilder::new();
    key.push_bytes(cwd.as_os_str().as_encoded_bytes());
    key.push_bool(args.json);
    key.push_opt_str(args.scope.org.as_deref());
    key.push_opt_str(args.scope.env.as_deref());
    key.push_opt_path(args.pack.source.as_deref());
    key.push_opt_path(args.pack.artifacts.as_deref());
    key.push_bool(args.pack.foundation.foundation);
    key.push_u64(u64::try_from(args.pack.base.len()).ok()?);
    for base in &args.pack.base {
        key.push_bytes(base.as_os_str().as_encoded_bytes());
    }
    key.push_u64(u64::try_from(raw_files.len()).ok()?);
    for (file, text) in raw_files {
        key.push_bytes(file.as_os_str().as_encoded_bytes());
        key.push_str(&sha256_hex(text.as_bytes()));
    }
    Entry::new_raw("test_inputs", key.as_bytes())
}

enum TestDep {
    File(PathBuf, String),
    Absent(PathBuf),
    DirEntries(PathBuf, String),
}

fn dir_entries_digest(dir: &Path) -> Option<String> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let text = name.to_str()?;
        if matches!(
            text,
            "." | ".." | ".git" | ".norn" | "node_modules" | "target"
        ) {
            continue;
        }
        names.push(text.to_owned());
    }
    names.sort_unstable();
    let mut key = KeyBuilder::new();
    for name in &names {
        key.push_str(name);
    }
    Some(sha256_hex(key.as_bytes()))
}

fn collect_test_deps(scenarios: &[Scenario]) -> Option<Vec<TestDep>> {
    let mut deps: Vec<TestDep> = Vec::new();
    let mut seen_files: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen_absent: BTreeSet<PathBuf> = BTreeSet::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    let mut seen_roots: BTreeSet<PathBuf> = BTreeSet::new();

    for scenario in scenarios {
        for base in &scenario.base_packs {
            if !is_foundation_alias(base) && seen_roots.insert(base.clone()) {
                queue.push_back(base.clone());
            }
        }
        if let Some(PackInput::Source(path) | PackInput::Artifacts(path)) = &scenario.pack
            && !is_foundation_alias(path)
            && seen_roots.insert(path.clone())
        {
            queue.push_back(path.clone());
        }
    }

    let mut ts_queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    let mut seen_ts: BTreeSet<PathBuf> = BTreeSet::new();

    while let Some(path) = queue.pop_front() {
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        let canonical = std::fs::canonicalize(&path).ok()?;
        let start_dir_path = if meta.is_dir() {
            canonical.clone()
        } else {
            canonical.parent()?.to_path_buf()
        };
        record_manifest_deps(
            &start_dir_path,
            &mut deps,
            &mut seen_files,
            &mut seen_absent,
            &mut queue,
            &mut seen_roots,
        )?;
        if meta.is_file() {
            let bytes = crate::cell::read_regular_file_bytes_bounded(
                &canonical,
                MAX_PACK_BYTES,
                "pack cache input",
            )
            .ok()?;
            if seen_files.insert(canonical.clone()) {
                if seen_files.len() > MAX_DEP_FILES {
                    return None;
                }
                deps.push(TestDep::File(canonical.clone(), sha256_hex(&bytes)));
            }
            if is_ts_path(&canonical) && seen_ts.insert(canonical.clone()) {
                ts_queue.push_back((canonical, 0));
            }
        } else if meta.is_dir() {
            walk_dir_deps(
                &canonical,
                0,
                &mut deps,
                &mut seen_files,
                &mut seen_dirs,
                &mut ts_queue,
                &mut seen_ts,
            )?;
        } else {
            return None;
        }
    }

    collect_ts_import_deps(&mut ts_queue, &mut seen_ts, &mut deps, &mut seen_files)?;
    Some(deps)
}

fn collect_ts_import_deps(
    ts_queue: &mut VecDeque<(PathBuf, usize)>,
    seen_ts: &mut BTreeSet<PathBuf>,
    deps: &mut Vec<TestDep>,
    seen_files: &mut BTreeSet<PathBuf>,
) -> Option<()> {
    while let Some((ts_path, depth)) = ts_queue.pop_front() {
        if depth >= MAX_IMPORT_DEPTH {
            continue;
        }
        let text =
            crate::cell::read_regular_file_bounded(&ts_path, MAX_PACK_BYTES, "pack cache input")
                .ok()?;
        let file_name = ts_path.file_name()?.to_str()?;
        let extracted = norn_authoring::extract_module_imports(&text, file_name);
        if extracted.needs_full_effect {
            return None;
        }
        let parent = ts_path.parent()?;
        for spec in extracted.relative {
            let base = parent.join(&spec);
            let mut candidates = Vec::with_capacity(6);
            candidates.push(base.clone());
            for suffix in [".ts", ".tsx", ".d.ts", ".json"] {
                let mut with_ext = base.as_os_str().to_os_string();
                with_ext.push(suffix);
                candidates.push(PathBuf::from(with_ext));
            }
            candidates.push(base.join("index.ts"));
            for candidate in candidates {
                let Ok(meta) = std::fs::symlink_metadata(&candidate) else {
                    continue;
                };
                if meta.file_type().is_symlink() {
                    return None;
                }
                if !meta.is_file() {
                    continue;
                }
                let resolved = std::fs::canonicalize(&candidate).ok()?;
                let bytes = crate::cell::read_regular_file_bytes_bounded(
                    &resolved,
                    MAX_PACK_BYTES,
                    "pack cache input",
                )
                .ok()?;
                if seen_files.insert(resolved.clone()) {
                    if seen_files.len() > MAX_DEP_FILES {
                        return None;
                    }
                    deps.push(TestDep::File(resolved.clone(), sha256_hex(&bytes)));
                }
                if is_ts_path(&resolved) && seen_ts.insert(resolved.clone()) {
                    ts_queue.push_back((resolved, depth.saturating_add(1)));
                }
                break;
            }
        }
    }
    Some(())
}

fn is_ts_path(path: &Path) -> bool {
    let ext = path.extension().and_then(std::ffi::OsStr::to_str);
    let is_dts = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| name.ends_with(".d.ts"));
    !is_dts && matches!(ext, Some("ts" | "tsx"))
}

fn record_manifest_deps(
    start_dir_path: &Path,
    deps: &mut Vec<TestDep>,
    seen_files: &mut BTreeSet<PathBuf>,
    seen_absent: &mut BTreeSet<PathBuf>,
    queue: &mut VecDeque<PathBuf>,
    seen_roots: &mut BTreeSet<PathBuf>,
) -> Option<()> {
    let start_dir = TrustedDir::open(start_dir_path).ok()?;
    let matched = find_norn_app_root_from_dir(&start_dir, None).ok()?;
    let stop_dir = matched
        .as_ref()
        .map(|m| m.as_dir(&start_dir).display_path().to_path_buf());
    for ancestor in start_dir_path.ancestors() {
        if stop_dir.as_deref() == Some(ancestor) {
            let manifest_path = ancestor.join("norn.json");
            let bytes = crate::cell::read_regular_file_bytes_bounded(
                &manifest_path,
                MAX_PACK_BYTES,
                "norn.json",
            )
            .ok()?;
            if seen_files.insert(manifest_path.clone()) {
                deps.push(TestDep::File(manifest_path, sha256_hex(&bytes)));
            }
            if let Ok(root_dir) = TrustedDir::open(ancestor) {
                let mut budget = InvocationBudget::new();
                if let Ok((entries, _)) =
                    crate::authoring::base_packs::read_manifest_check_options_from_dir(
                        &root_dir,
                        &mut budget,
                    )
                {
                    for entry in entries {
                        if !is_foundation_alias(&entry) {
                            let full = ancestor.join(entry);
                            if seen_roots.insert(full.clone()) {
                                queue.push_back(full);
                            }
                        }
                    }
                }
            }
            return Some(());
        }
        let absent = ancestor.join("norn.json");
        if seen_absent.insert(absent.clone()) {
            deps.push(TestDep::Absent(absent));
        }
    }
    Some(())
}

fn walk_dir_deps(
    dir: &Path,
    depth: usize,
    deps: &mut Vec<TestDep>,
    seen_files: &mut BTreeSet<PathBuf>,
    seen_dirs: &mut BTreeSet<PathBuf>,
    ts_queue: &mut VecDeque<(PathBuf, usize)>,
    seen_ts: &mut BTreeSet<PathBuf>,
) -> Option<()> {
    if depth > 32 {
        return None;
    }
    if !seen_dirs.insert(dir.to_path_buf()) {
        return Some(());
    }
    deps.push(TestDep::DirEntries(
        dir.to_path_buf(),
        dir_entries_digest(dir)?,
    ));
    let mut children: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .collect::<Result<Vec<_>, _>>()
        .ok()?
        .into_iter()
        .map(|entry| entry.path())
        .collect();
    children.sort();
    for child in children {
        let name = child.file_name()?.to_str()?;
        let meta = std::fs::symlink_metadata(&child).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
        if meta.is_dir() {
            if matches!(name, ".git" | "node_modules" | "target") || name.starts_with('.') {
                continue;
            }
            walk_dir_deps(
                &child,
                depth.saturating_add(1),
                deps,
                seen_files,
                seen_dirs,
                ts_queue,
                seen_ts,
            )?;
        } else if meta.is_file() {
            let ext = child.extension().and_then(std::ffi::OsStr::to_str);
            if matches!(ext, Some("json" | "ts" | "tsx")) {
                let bytes = crate::cell::read_regular_file_bytes_bounded(
                    &child,
                    MAX_PACK_BYTES,
                    "pack cache input",
                )
                .ok()?;
                if seen_files.insert(child.clone()) {
                    if seen_files.len() > MAX_DEP_FILES {
                        return None;
                    }
                    deps.push(TestDep::File(child.clone(), sha256_hex(&bytes)));
                }
                if is_ts_path(&child) && seen_ts.insert(child.clone()) {
                    ts_queue.push_back((child, 0));
                }
            }
        }
    }
    Some(())
}

fn push_u32(out: &mut Vec<u8>, value: usize) -> Option<()> {
    out.extend_from_slice(&u32::try_from(value).ok()?.to_le_bytes());
    Some(())
}

fn push_slice(out: &mut Vec<u8>, bytes: &[u8]) -> Option<()> {
    push_u32(out, bytes.len())?;
    out.extend_from_slice(bytes);
    Some(())
}

fn write_test_inputs(entry: &Entry, deps: &[TestDep], output: &CommandOutput) {
    let mut buf = Vec::with_capacity(
        256_usize
            .saturating_add(output.stderr.len())
            .saturating_add(output.stdout.len()),
    );
    if push_u32(&mut buf, deps.len()).is_none() {
        return;
    }
    for dep in deps {
        let ok = match dep {
            TestDep::File(path, sha) => {
                buf.push(0);
                path.to_str().is_some_and(|p| {
                    push_slice(&mut buf, p.as_bytes()).is_some()
                        && push_slice(&mut buf, sha.as_bytes()).is_some()
                })
            }
            TestDep::Absent(path) => {
                buf.push(1);
                path.to_str()
                    .is_some_and(|p| push_slice(&mut buf, p.as_bytes()).is_some())
            }
            TestDep::DirEntries(path, sha) => {
                buf.push(2);
                path.to_str().is_some_and(|p| {
                    push_slice(&mut buf, p.as_bytes()).is_some()
                        && push_slice(&mut buf, sha.as_bytes()).is_some()
                })
            }
        };
        if !ok {
            return;
        }
    }
    buf.push(output.exit_code);
    if push_slice(&mut buf, output.stderr.as_bytes()).is_none()
        || push_slice(&mut buf, output.stdout.as_bytes()).is_none()
    {
        return;
    }
    entry.write_raw(&buf);
}

fn read_u32(cursor: &mut &[u8]) -> Option<u32> {
    let head = cursor.get(..4)?;
    *cursor = cursor.get(4..)?;
    Some(u32::from_le_bytes(head.try_into().ok()?))
}

fn read_slice<'a>(cursor: &mut &'a [u8]) -> Option<&'a [u8]> {
    let len = usize::try_from(read_u32(cursor)?).ok()?;
    let slice = cursor.get(..len)?;
    *cursor = cursor.get(len..)?;
    Some(slice)
}

fn read_str<'a>(cursor: &mut &'a [u8]) -> Option<&'a str> {
    std::str::from_utf8(read_slice(cursor)?).ok()
}

fn try_read_test_inputs(entry: &Entry) -> Option<CommandOutput> {
    let bytes = entry.read_raw()?;
    let mut cur = bytes.as_slice();
    let dep_count = usize::try_from(read_u32(&mut cur)?).ok()?;
    for _ in 0..dep_count {
        let kind = *cur.first()?;
        cur = cur.get(1..)?;
        match kind {
            0 => {
                let path = Path::new(read_str(&mut cur)?);
                let expected_sha = read_str(&mut cur)?;
                let actual = crate::cell::read_regular_file_bytes_bounded(
                    path,
                    MAX_PACK_BYTES,
                    "pack cache input",
                )
                .ok()?;
                if sha256_hex(&actual) != expected_sha {
                    return None;
                }
            }
            1 => {
                let path = Path::new(read_str(&mut cur)?);
                if std::fs::symlink_metadata(path).is_ok() {
                    return None;
                }
            }
            2 => {
                let path = Path::new(read_str(&mut cur)?);
                let expected_sha = read_str(&mut cur)?;
                if dir_entries_digest(path).as_deref() != Some(expected_sha) {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let exit_code = *cur.first()?;
    cur = cur.get(1..)?;
    let stderr = read_str(&mut cur)?.to_owned();
    let stdout = read_str(&mut cur)?.to_owned();
    if !cur.is_empty() {
        return None;
    }
    Some(CommandOutput {
        stdout,
        stderr,
        exit_code,
    })
}
