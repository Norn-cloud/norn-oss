use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use norn_api::local_cell::{ScenarioBase, ScenarioBatch};
use serde_json::value::RawValue;

use super::progress::Progress;
use super::scenario_has_external_step_io;
use crate::cache::{self, Entry, sha256_hex};
use crate::local::pack::{LoadedPacks, PackInput, effective_base_paths};
use crate::local::scenario::boot::{
    append_scenario_seeds, collect_referenced_questions, install_scenario_questions,
    load_boot_app_layer, load_boot_base_layers, scenario_refusal, scenario_start_ms,
};
use crate::local::scenario::seed::{SeedTargetKey, collect_seed_targets};
use crate::local::scenario::{Scenario, ScenarioOutcome, run_started_scenario};
use crate::local::{BootFailure, local_scope};

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct BaseKey<'a> {
    org: &'a str,
    env: &'a str,
    base: Arc<[OsString]>,
    boundary: Option<&'a Path>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ExactPack<'a> {
    spelling: &'a OsStr,
    input: &'a PackInput,
}

impl<'a> From<&'a PackInput> for ExactPack<'a> {
    fn from(input: &'a PackInput) -> Self {
        let path = match input {
            PackInput::Source(path) | PackInput::Artifacts(path) => path,
        };
        Self {
            spelling: path.as_os_str(),
            input,
        }
    }
}

fn base_key(paths: Vec<PathBuf>) -> Arc<[OsString]> {
    let mut foundation = false;
    paths
        .into_iter()
        .filter_map(|path| {
            if !crate::authoring::base_packs::is_foundation_alias(&path) {
                return Some(path.into_os_string());
            }
            let first = !foundation;
            foundation = true;
            first.then(|| OsString::from("foundation"))
        })
        .collect()
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct AppKey<'a> {
    app: Option<ExactPack<'a>>,
    seeds: Vec<SeedTargetKey>,
}

type Outcome = Result<ScenarioOutcome, String>;

struct Case<'a> {
    scenario: &'a Scenario,
    result: &'a mut Option<Outcome>,
}

fn result_entry(base: &BaseKey<'_>, packs: &LoadedPacks, cases: &[Case<'_>]) -> Option<Entry> {
    if !cache::active()
        || cases
            .iter()
            .any(|case| scenario_has_external_step_io(case.scenario))
    {
        return None;
    }
    let inputs = cases
        .iter()
        .map(|case| {
            let scenario = case.scenario;
            Some((
                scenario_start_ms(scenario.clock_ms),
                scenario.source.path.as_os_str().as_encoded_bytes(),
                scenario.source.digest.as_deref()?,
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let hashes = |items: &[Box<RawValue>]| {
        items
            .iter()
            .map(|raw| sha256_hex(raw.get().as_bytes()))
            .collect::<Vec<_>>()
    };
    let questions = packs
        .questions
        .iter()
        .chain(&packs.standalone_questions)
        .map(|q| (&q.id, sha256_hex(q.payload.to_string().as_bytes())))
        .collect::<Vec<_>>();
    Entry::new(
        "scenario_result",
        (
            base.org,
            base.env,
            hashes(&packs.base.artifacts),
            hashes(&packs.app_artifacts),
            packs.questions.len(),
            questions,
            inputs,
        ),
    )
}

fn run_case(
    case: &mut Case<'_>,
    batch: &ScenarioBatch<'_>,
    packs: &LoadedPacks,
    progress: &Progress,
) {
    let scenario = case.scenario;
    let _active = progress.start();
    let boot = {
        let _stage = cache::stage("scenario_setup");
        batch
            .open(scenario_start_ms(scenario.clock_ms))
            .map_err(|why| scenario_refusal(&why))
            .and_then(|cell| {
                let questions = collect_referenced_questions(&scenario.steps);
                install_scenario_questions(&cell, packs, &questions)?;
                Ok((cell, packs.base.clone()))
            })
    };
    *case.result = Some(run_started_scenario(scenario, boot, || {
        progress.step_done();
    }));
}

fn run_jobs(
    cases: &mut [Case<'_>],
    batch: &ScenarioBatch<'_>,
    packs: &LoadedPacks,
    progress: &Progress,
) {
    let jobs = progress
        .jobs()
        .get()
        .min(cases.len())
        .min(thread::available_parallelism().map_or(1, NonZeroUsize::get));
    if jobs <= 1 {
        for case in cases {
            run_case(case, batch, packs, progress);
        }
        return;
    }
    cache::mark_parallel("scenario_steps");
    let context = cache::Context::current();
    let pending = Mutex::new(cases.iter_mut());
    let worker = || loop {
        let case = pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .next();
        let Some(case) = case else {
            break;
        };
        run_case(case, batch, packs, progress);
    };
    thread::scope(|scope| {
        for _ in 1..jobs {
            if thread::Builder::new()
                .spawn_scoped(scope, || context.run(worker))
                .is_err()
            {
                break;
            }
        }
        worker();
    });
}

fn run_group(
    cases: &mut [Case<'_>],
    key: &BaseKey<'_>,
    base: &mut Option<Result<ScenarioBase, BootFailure>>,
    packs: &LoadedPacks,
    progress: &Progress,
) -> Result<(), BootFailure> {
    let entry = {
        let _stage = cache::stage("scenario_result");
        let entry = result_entry(key, packs, cases);
        if let Some(results) = entry.as_ref().and_then(Entry::read::<Vec<ScenarioOutcome>>)
            && results.len() == cases.len()
        {
            progress.cached(cases.len());
            for (case, outcome) in cases.iter_mut().zip(results) {
                *case.result = Some(Ok(outcome));
            }
            return Ok(());
        }
        entry
    };
    let checked = base.get_or_insert_with(|| {
        let _stage = cache::stage("scenario_setup");
        progress.base_admission();
        ScenarioBase::admit(local_scope(key.org, key.env), &packs.base.artifacts)
            .map_err(|why| scenario_refusal(&why))
    });
    let checked = checked.as_ref().map_err(Clone::clone)?;
    let batch = ScenarioBatch::new(checked, &packs.app_artifacts);
    run_jobs(cases, &batch, packs, progress);
    progress.app_admissions(batch.admissions());
    if let Some(entry) = entry
        && let Some(results) = cases
            .iter()
            .map(|case| {
                case.result
                    .as_ref()?
                    .as_ref()
                    .ok()
                    .filter(|outcome| outcome.startup_error.is_none())
            })
            .collect::<Option<Vec<_>>>()
    {
        let _stage = cache::stage("scenario_result");
        entry.write(&results);
    }
    Ok(())
}

pub(in crate::local) fn run(
    scenarios: &[Scenario],
    progress: &Progress,
) -> Result<Vec<ScenarioOutcome>, String> {
    let mut outcomes: Vec<Option<Outcome>> = (0..scenarios.len()).map(|_| None).collect();
    let mut groups = BTreeMap::<BaseKey<'_>, BTreeMap<AppKey<'_>, Vec<Case<'_>>>>::new();
    let mut resolved = BTreeMap::new();
    for (scenario, result) in scenarios.iter().zip(&mut outcomes) {
        let paths: Vec<_> = scenario
            .base_packs
            .iter()
            .map(|path| path.as_os_str())
            .collect();
        let pack = scenario.pack.as_ref().map(ExactPack::from);
        let boundary = scenario.boundary_root.as_deref();
        let effective = resolved.entry((paths, pack, boundary)).or_insert_with(|| {
            effective_base_paths(&scenario.base_packs, scenario.pack.as_ref(), boundary)
                .map(base_key)
        });
        let base_paths = match effective {
            Ok(paths) => Arc::clone(paths),
            Err(error) => {
                *result = Some(Err(error.clone()));
                progress.startup_failed();
                continue;
            }
        };
        let base = BaseKey {
            org: &scenario.org,
            env: &scenario.env,
            base: base_paths,
            boundary,
        };
        let app = AppKey {
            app: pack,
            seeds: collect_seed_targets(&scenario.steps),
        };
        groups
            .entry(base)
            .or_default()
            .entry(app)
            .or_default()
            .push(Case { scenario, result });
    }
    for (key, apps) in groups {
        let paths: Vec<_> = key.base.iter().map(PathBuf::from).collect();
        let loaded = load_boot_base_layers(key.org, key.env, &paths, key.boundary);
        let mut base = None;
        for (app, mut cases) in apps {
            let result = loaded.as_ref().map_err(Clone::clone).and_then(|layers| {
                let mut packs = load_boot_app_layer(
                    layers,
                    key.org,
                    key.env,
                    app.app.map(|pack| pack.input),
                    key.boundary,
                )?;
                append_scenario_seeds(key.org, key.env, &mut packs, &app.seeds)?;
                run_group(&mut cases, &key, &mut base, &packs, progress)
            });
            if let Err(failure) = result {
                for case in cases {
                    *case.result = Some(run_started_scenario(
                        case.scenario,
                        Err(failure.clone()),
                        || {},
                    ));
                    progress.startup_failed();
                }
            }
        }
    }
    outcomes
        .into_iter()
        .map(|slot| slot.ok_or_else(|| "scenario worker left an empty result".to_owned())?)
        .collect()
}
