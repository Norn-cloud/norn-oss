//! Invocation-local boot inputs and ordered execution for the unconfined CLI.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use norn_api::local_cell::ScenarioCell;

use super::pack::{LoadedBaseLayers, LoadedPacks, PackInput};
use super::scenario::seed::{SeedTargetKey, collect_seed_targets};
use super::scenario::{
    Scenario, ScenarioOutcome, ScenarioStep, UploadFixture, run_started_scenario,
};
use super::{
    BootFailure, collect_referenced_questions, format_refusal, load_boot_app_layer,
    load_boot_base_layers, open_scenario_cell, scenario_snapshot, scenario_start_ms,
};
use crate::cache::{self, Entry, SnapshotEntry};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct BaseKey<'a> {
    org: &'a str,
    env: &'a str,
    base: &'a [PathBuf],
    boundary: Option<&'a Path>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct PackKey<'a> {
    org: &'a str,
    env: &'a str,
    base: &'a [PathBuf],
    app: Option<&'a PackInput>,
    boundary: Option<&'a Path>,
}

type SnapshotKey = (u64, Vec<SeedTargetKey>, Vec<String>);

struct SharedPacks {
    loaded: Arc<LoadedPacks>,
    snapshots: BTreeMap<SnapshotKey, Option<SnapshotEntry>>,
}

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
    fn open(&self, scenario: &Scenario) -> Result<ScenarioCell, BootFailure> {
        let _stage = cache::stage("scenario_setup");
        open_scenario_cell(
            &scenario.org,
            &scenario.env,
            self.start_ms,
            &self.packs,
            &self.seed_targets,
            &self.referenced_questions,
            self.snapshot.as_ref(),
        )
    }
}

type BootPlan = Result<PreparedBoot, BootFailure>;
type Outcome = Result<ScenarioOutcome, String>;

/// A scenario's boot key includes scope, start time, and the compiled base/app/retained
/// digests. Steps that can read additional files execute normally.
fn outcome_key<'a>(
    scenario: &'a Scenario,
    boot: &'a BootPlan,
) -> Option<(&'a str, &'a [u8], &'a str)> {
    if scenario.steps.iter().any(|step| {
        matches!(step, ScenarioStep::Plan(_) | ScenarioStep::Apply(_))
            || matches!(step, ScenarioStep::Upload(upload) if matches!(upload.fixture, UploadFixture::File(_)))
    }) {
        return None;
    }
    Some((
        boot.as_ref().ok()?.snapshot.as_ref()?.key()?,
        scenario.source.path.as_os_str().as_encoded_bytes(),
        scenario.source.digest.as_deref()?,
    ))
}

fn prepare(scenarios: &[Scenario]) -> Vec<BootPlan> {
    let mut bases: BTreeMap<BaseKey<'_>, Result<LoadedBaseLayers, BootFailure>> = BTreeMap::new();
    let mut packs: BTreeMap<PackKey<'_>, Result<SharedPacks, BootFailure>> = BTreeMap::new();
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
            let shared = packs
                .entry(key)
                .or_insert_with_key(|key| {
                    let base_key = BaseKey {
                        org: key.org,
                        env: key.env,
                        base: key.base,
                        boundary: key.boundary,
                    };
                    let base = bases
                        .entry(base_key)
                        .or_insert_with_key(|base_key| {
                            load_boot_base_layers(
                                base_key.org,
                                base_key.env,
                                base_key.base,
                                base_key.boundary,
                            )
                        })
                        .as_ref()
                        .map_err(Clone::clone)?;
                    load_boot_app_layer(base, key.org, key.env, key.app, key.boundary).map(
                        |loaded| SharedPacks {
                            loaded: Arc::new(loaded),
                            snapshots: BTreeMap::new(),
                        },
                    )
                })
                .as_mut()
                .map_err(|failure| failure.clone())?;
            let start_ms = scenario_start_ms(scenario.clock_ms);
            let seed_targets = collect_seed_targets(&scenario.steps);
            let referenced_questions = collect_referenced_questions(&scenario.steps);
            let standalone_key: Vec<String> = shared
                .loaded
                .standalone_questions
                .iter()
                .filter(|q| super::has_question_id(&referenced_questions, &q.id))
                .map(|q| q.id.clone())
                .collect();
            let snapshot = shared
                .snapshots
                .entry((start_ms, seed_targets.clone(), standalone_key.clone()))
                .or_insert_with(|| {
                    let _stage = cache::stage("scenario_setup");
                    scenario_snapshot(
                        &scenario.org,
                        &scenario.env,
                        start_ms,
                        &shared.loaded,
                        &seed_targets,
                        &referenced_questions,
                    )
                });
            Ok(PreparedBoot {
                packs: Arc::clone(&shared.loaded),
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
            (Some(Ok(prepared)), Some(scenario)) => prepared.open(scenario),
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
                .unwrap_or_else(|| prepared.open(scenario))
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
