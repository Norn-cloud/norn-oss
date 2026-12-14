use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ci::cache::{available_jobs, read_json, write_json};
use crate::ci::stat_memo::StatMemo;

mod pins;
mod tools;
mod units;

pub(crate) use pins::{GUARD, check};
use tools::Resolved;
use units::{Tool, Unit};

const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Default)]
pub struct Stages {
    pub verus: bool,
    pub spock: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Run,
    CachedOnly,
    PrintKey,
}

#[derive(Default)]
pub struct Options<'a> {
    pub cache: Option<&'a Path>,
    pub cold: bool,
    pub stages: Stages,
    pub mode: Mode,
    pub jobs: Option<usize>,
    pub spock: Option<&'a Path>,
}

#[derive(Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    Cached,
    Proved,
    Failed,
    Missing,
}

#[derive(Serialize)]
pub struct UnitReport {
    pub id: String,
    pub key: String,
    pub outcome: Outcome,
    pub elapsed_ms: u128,
    pub failure: Option<String>,
}

#[derive(Serialize)]
pub struct Report {
    pub ok: bool,
    pub key: String,
    pub elapsed_ms: u128,
    pub units: Vec<UnitReport>,
}

impl Report {
    #[must_use]
    pub fn count(&self, outcome: Outcome) -> usize {
        self.units
            .iter()
            .filter(|unit| unit.outcome == outcome)
            .count()
    }

    #[must_use]
    pub fn failures(&self) -> Vec<String> {
        self.units
            .iter()
            .filter_map(|unit| unit.failure.clone())
            .collect()
    }
}

#[derive(Deserialize, Serialize)]
struct Verdict {
    schema: u32,
    id: String,
    key: String,
    passed: bool,
}

#[derive(Serialize)]
struct Material<'a> {
    schema: u32,
    id: &'a str,
    check: &'a units::Check,
    tool: &'a str,
    inputs: BTreeMap<String, &'a str>,
}

struct Keyed<'a> {
    unit: Unit,
    tool: &'a Resolved,
    key: String,
}

fn say(line: &str) {
    drop(writeln!(io::stderr().lock(), "{line}"));
}

fn keyed<'a>(
    root: &Path,
    memo: &StatMemo,
    units: Vec<Unit>,
    verus: Option<&'a Resolved>,
    spock: Option<&'a Resolved>,
) -> Result<Vec<Keyed<'a>>, String> {
    let paths: BTreeSet<&PathBuf> = units.iter().flat_map(|unit| &unit.inputs).collect();
    let mut digests = BTreeMap::new();
    for path in paths {
        digests.insert(path.clone(), memo.digest(&root.join(path))?);
    }
    let mut out = Vec::with_capacity(units.len());
    for unit in units {
        let tool = match unit.tool {
            Tool::Verus => verus,
            Tool::Spock => spock,
        }
        .ok_or("proof tool was not resolved")?;
        let mut inputs = BTreeMap::new();
        for path in &unit.inputs {
            let digest = digests.get(path).ok_or("missing input digest")?;
            inputs.insert(path.to_string_lossy().replace('\\', "/"), digest.as_str());
        }
        let material = Material {
            schema: SCHEMA,
            id: &unit.id,
            check: &unit.check,
            tool: &tool.fingerprint,
            inputs,
        };
        let json = norn_canonical::canonical_json_of(&material).map_err(|err| err.to_string())?;
        let key = hex::encode(Sha256::digest(json));
        out.push(Keyed { unit, tool, key });
    }
    Ok(out)
}

fn cached(dir: Option<&Path>, keyed: &Keyed<'_>) -> bool {
    dir.and_then(|dir| read_json::<Verdict>(&dir.join(format!("{}.json", keyed.key))))
        .is_some_and(|verdict| {
            verdict.schema == SCHEMA
                && verdict.passed
                && verdict.id == keyed.unit.id
                && verdict.key == keyed.key
        })
}

fn execute_all(
    root: &Path,
    pending: &[&Keyed<'_>],
    verdicts: Option<&Path>,
    jobs: Option<usize>,
) -> Vec<UnitReport> {
    let next = AtomicUsize::new(0);
    let workers = available_jobs(jobs).min(pending.len().max(1));
    std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    while let Some(item) = pending.get(next.fetch_add(1, Ordering::Relaxed)) {
                        done.push(run_one(root, item, verdicts));
                    }
                    done
                })
            })
            .collect();
        tasks
            .into_iter()
            .flat_map(|task| task.join().unwrap_or_default())
            .collect()
    })
}

fn run_one(root: &Path, item: &Keyed<'_>, verdicts: Option<&Path>) -> UnitReport {
    let started = Instant::now();
    let label = match item.unit.tool {
        Tool::Verus => "Implementation contract",
        Tool::Spock => "Protocol model",
    };
    say(&format!("{label} {}", item.unit.id));
    let execution = units::execute(&item.unit, item.tool, root);
    let outcome = if execution.failure.is_some() {
        say(&execution.output);
        Outcome::Failed
    } else {
        if let Some(dir) = verdicts {
            write_json(
                &dir.join(format!("{}.json", item.key)),
                &Verdict {
                    schema: SCHEMA,
                    id: item.unit.id.clone(),
                    key: item.key.clone(),
                    passed: true,
                },
            );
        }
        Outcome::Proved
    };
    UnitReport {
        id: item.unit.id.clone(),
        key: item.key.clone(),
        outcome,
        elapsed_ms: started.elapsed().as_millis(),
        failure: execution.failure,
    }
}

pub fn run(root: &Path, options: &Options<'_>) -> Result<Report, String> {
    let started = Instant::now();
    let warm = options.cache.filter(|_| !options.cold);
    let memo = StatMemo::new(warm, "proof-stat");
    let plan = units::plan(root, options.stages, warm, options.jobs)?;
    let verus = options
        .stages
        .verus
        .then(|| tools::verus(&memo))
        .transpose()?;
    let spock = options
        .stages
        .spock
        .then(|| tools::spock(&memo, options.spock, root))
        .transpose()?;
    let keyed = keyed(root, &memo, plan, verus.as_ref(), spock.as_ref())?;
    let mut aggregate = Sha256::new();
    for item in &keyed {
        aggregate.update(item.key.as_bytes());
    }
    let key = hex::encode(aggregate.finalize());
    let verdicts = options.cache.map(|dir| dir.join("proof"));
    let read_dir = verdicts.as_deref().filter(|_| !options.cold);
    let (hits, pending): (Vec<_>, Vec<_>) = keyed.iter().partition(|item| cached(read_dir, item));
    let mut units: Vec<UnitReport> = hits
        .iter()
        .map(|item| UnitReport {
            id: item.unit.id.clone(),
            key: item.key.clone(),
            outcome: Outcome::Cached,
            elapsed_ms: 0,
            failure: None,
        })
        .collect();
    if options.mode == Mode::Run {
        for (tool, resolved) in [(Tool::Verus, &verus), (Tool::Spock, &spock)] {
            if let Some(resolved) = resolved
                && pending.iter().any(|item| item.unit.tool == tool)
            {
                units::preflight(tool, resolved, root)?;
            }
        }
        units.extend(execute_all(
            root,
            &pending,
            verdicts.as_deref(),
            options.jobs,
        ));
    } else {
        units.extend(pending.iter().map(|item| UnitReport {
            id: item.unit.id.clone(),
            key: item.key.clone(),
            outcome: Outcome::Missing,
            elapsed_ms: 0,
            failure: None,
        }));
    }
    units.sort_by(|left, right| left.id.cmp(&right.id));
    Ok(Report {
        ok: units.len() == keyed.len()
            && units.iter().all(|unit| {
                matches!(unit.outcome, Outcome::Cached | Outcome::Proved)
                    || (options.mode == Mode::PrintKey && unit.outcome == Outcome::Missing)
            }),
        key,
        elapsed_ms: started.elapsed().as_millis(),
        units,
    })
}
