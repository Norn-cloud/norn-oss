//! Invocation-local boot inputs and ordered execution for the unconfined CLI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use norn_api::local_cell::ScenarioCell;

use super::pack::{LoadedPacks, PackInput};
use super::scenario::{Scenario, ScenarioOutcome, run_started_scenario};
use super::{
    BootFailure, format_refusal, load_boot_packs, open_scenario_cell, scenario_snapshot,
    scenario_start_ms,
};
use crate::cache::{self, SnapshotEntry};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct PackKey<'a> {
    org: &'a str,
    env: &'a str,
    base: &'a [PathBuf],
    app: Option<&'a PackInput>,
    boundary: Option<&'a Path>,
}

struct SharedPacks {
    loaded: Arc<LoadedPacks>,
    snapshots: BTreeMap<u64, Option<SnapshotEntry>>,
}

struct PreparedBoot {
    packs: Arc<LoadedPacks>,
    start_ms: u64,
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
            self.snapshot.as_ref(),
        )
    }
}

type BootPlan = Result<PreparedBoot, BootFailure>;
type Outcome = Result<ScenarioOutcome, String>;

fn prepare(scenarios: &[Scenario]) -> Vec<BootPlan> {
    let mut packs = BTreeMap::new();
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
                    load_boot_packs(key.org, key.env, key.base, key.app, key.boundary).map(
                        |loaded| SharedPacks {
                            loaded: Arc::new(loaded),
                            snapshots: BTreeMap::new(),
                        },
                    )
                })
                .as_mut()
                .map_err(|failure| failure.clone())?;
            let start_ms = scenario_start_ms(scenario.clock_ms);
            let snapshot = shared.snapshots.entry(start_ms).or_insert_with(|| {
                let _stage = cache::stage("scenario_setup");
                scenario_snapshot(&scenario.org, &scenario.env, start_ms, &shared.loaded)
            });
            Ok(PreparedBoot {
                packs: Arc::clone(&shared.loaded),
                start_ms,
                snapshot: snapshot.clone(),
                warmed: None,
            })
        })
        .collect()
}

fn warm_shared_snapshots(scenarios: &[Scenario], plans: &mut [BootPlan]) {
    let mut groups: BTreeMap<(PackKey<'_>, u64), Vec<usize>> = BTreeMap::new();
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
            .entry((key, prepared.start_ms))
            .or_default()
            .push(idx);
    }
    for ((_, start_ms), indices) in groups {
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
                .unwrap_or_else(|| prepared.open(scenario)),
            Err(failure) => Err(failure.clone()),
        };
        *slot = Some(run_started_scenario(scenario, boot));
    }
}

pub(super) fn run_parallel(scenarios: &[Scenario]) -> Result<Vec<ScenarioOutcome>, String> {
    let workers = thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(scenarios.len());
    let mut plans = prepare(scenarios);
    warm_shared_snapshots(scenarios, &mut plans);
    let mut outcomes: Vec<Option<Outcome>> = (0..scenarios.len()).map(|_| None).collect();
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
    outcomes
        .into_iter()
        .map(|slot| slot.ok_or_else(|| "scenario worker left an empty result".to_owned())?)
        .collect()
}
