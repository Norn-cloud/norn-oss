use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ci::cache::{available_jobs, read_json, write_json};
use crate::ci::stat_memo::StatMemo;

mod contracts;
mod obligations;
mod pins;
mod results;
mod spock_obligations;
mod surface;
mod tools;
mod units;

pub(crate) use contracts::parse_contracts;
pub(crate) use pins::{GUARD, check};
pub(crate) use spock_obligations::parse_spock_obligations;
pub use surface::specification_digests;
use tools::Resolved;
pub(crate) use units::enrolled_protocol;
use units::{Tool, Unit};

pub(crate) const PINNED_CONTRACTS: &str = "crates/norn-skeleton-guard/verus-obligations.json";
pub(crate) const PINNED_SPOCK_OBLIGATIONS: &str =
    "crates/norn-skeleton-guard/spock-obligations.json";
const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Default)]
pub struct Stages {
    pub verus: bool,
    pub spock: bool,
}

impl Stages {
    pub const BOTH: Self = Self {
        verus: true,
        spock: true,
    };
    pub const VERUS: Self = Self {
        verus: true,
        spock: false,
    };
    pub const SPOCK: Self = Self {
        verus: false,
        spock: true,
    };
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
    pub material_schema: u32,
    pub tool_fingerprints: BTreeMap<&'static str, String>,
    pub unit_order: Vec<String>,
    pub elapsed_ms: u128,
    pub units: Vec<UnitReport>,
}

impl Report {
    #[must_use]
    pub fn count(&self, outcome: Outcome) -> usize {
        self.units.iter().filter(|u| u.outcome == outcome).count()
    }
    #[must_use]
    pub fn failures(&self) -> Vec<String> {
        self.units
            .iter()
            .filter_map(|u| u.failure.clone())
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

pub(super) fn canonical_json<T: Serialize>(value: &T) -> Result<String, String> {
    fn sort(v: serde_json::Value) -> serde_json::Value {
        match v {
            serde_json::Value::Object(map) => {
                let mut es: Vec<_> = map.into_iter().map(|(k, v)| (k, sort(v))).collect();
                es.sort_by(|a, b| a.0.cmp(&b.0));
                serde_json::Value::Object(es.into_iter().collect())
            }
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.into_iter().map(sort).collect())
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => v,
        }
    }
    serde_json::to_string(&sort(
        serde_json::to_value(value).map_err(|e| e.to_string())?,
    ))
    .map_err(|e| e.to_string())
}

fn say(line: &str) {
    drop(writeln!(io::stderr().lock(), "{line}"));
}

fn run_one(root: &Path, item: &Keyed<'_>, verdicts: Option<&Path>) -> UnitReport {
    let started = Instant::now();
    let label = match item.unit.tool {
        Tool::Verus => "Implementation contract",
        Tool::Spock => "Protocol model",
    };
    say(&format!("{label} {}", item.unit.id));
    let exec = units::execute(&item.unit, item.tool, root);
    let outcome = if let Some(failure) = &exec.failure {
        say(failure);
        if !exec.output.is_empty() {
            say(&exec.output);
        }
        Outcome::Failed
    } else {
        if let Some(dir) = verdicts {
            let v = Verdict {
                schema: SCHEMA,
                id: item.unit.id.clone(),
                key: item.key.clone(),
                passed: true,
            };
            write_json(&dir.join(format!("{}.json", item.key)), &v);
        }
        Outcome::Proved
    };
    UnitReport {
        id: item.unit.id.clone(),
        key: item.key.clone(),
        outcome,
        elapsed_ms: started.elapsed().as_millis(),
        failure: exec.failure,
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "coordinates proof planning, caching, and parallel execution"
)]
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
    let paths: BTreeSet<&PathBuf> = plan.iter().flat_map(|u| &u.inputs).collect();
    let mut digests = BTreeMap::new();
    for p in paths {
        digests.insert(p.clone(), memo.digest(&root.join(p))?);
    }
    let mut keyed = Vec::with_capacity(plan.len());
    for unit in plan {
        let tool = match unit.tool {
            Tool::Verus => verus.as_ref(),
            Tool::Spock => spock.as_ref(),
        }
        .ok_or("proof tool not resolved")?;
        let mut inputs = BTreeMap::new();
        for p in &unit.inputs {
            let d = digests.get(p).ok_or("missing input digest")?;
            inputs.insert(p.to_string_lossy().replace('\\', "/"), d.as_str());
        }
        let mat = Material {
            schema: SCHEMA,
            id: &unit.id,
            check: &unit.check,
            tool: &tool.fingerprint,
            inputs,
        };
        let key = hex::encode(Sha256::digest(canonical_json(&mat)?));
        keyed.push(Keyed { unit, tool, key });
    }
    let unit_order: Vec<_> = keyed.iter().map(|item| item.unit.id.clone()).collect();
    let mut agg = Sha256::new();
    for item in &keyed {
        agg.update(item.key.as_bytes());
    }
    let key = hex::encode(agg.finalize());
    let mut tool_fingerprints = BTreeMap::new();
    if let Some(resolved) = &verus {
        tool_fingerprints.insert("verus", resolved.fingerprint.clone());
    }
    if let Some(resolved) = &spock {
        tool_fingerprints.insert("spock", resolved.fingerprint.clone());
    }
    let verdicts = options.cache.map(|d| d.join("proof"));
    let read_dir = verdicts.as_deref().filter(|_| !options.cold);
    let (hits, pending): (Vec<_>, Vec<_>) = keyed.iter().partition(|k| {
        read_dir
            .and_then(|d| read_json::<Verdict>(&d.join(format!("{}.json", k.key))))
            .is_some_and(|v| v.schema == SCHEMA && v.passed && v.id == k.unit.id && v.key == k.key)
    });
    let mk = |k: &&Keyed<'_>, outcome| UnitReport {
        id: k.unit.id.clone(),
        key: k.key.clone(),
        outcome,
        elapsed_ms: 0,
        failure: None,
    };
    let mut units: Vec<_> = hits.iter().map(|k| mk(k, Outcome::Cached)).collect();
    if options.mode == Mode::Run {
        for (tool, res) in [(Tool::Verus, &verus), (Tool::Spock, &spock)] {
            if let Some(res) = res
                && pending.iter().any(|i| i.unit.tool == tool)
            {
                units::preflight(tool, res, root)?;
            }
        }
        let next = AtomicUsize::new(0);
        let workers = available_jobs(options.jobs).min(pending.len().max(1));
        let done: Vec<_> = std::thread::scope(|scope| {
            let tasks: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut out = Vec::new();
                        while let Some(item) = pending.get(next.fetch_add(1, Ordering::Relaxed)) {
                            out.push(run_one(root, item, verdicts.as_deref()));
                        }
                        out
                    })
                })
                .collect();
            tasks
                .into_iter()
                .flat_map(|t| t.join().unwrap_or_default())
                .collect()
        });
        units.extend(done);
    } else {
        units.extend(pending.iter().map(|k| mk(k, Outcome::Missing)));
    }
    units.sort_by(|a, b| a.id.cmp(&b.id));
    let ok = units.len() == keyed.len()
        && units.iter().all(|u| {
            matches!(u.outcome, Outcome::Cached | Outcome::Proved)
                || (options.mode == Mode::PrintKey && u.outcome == Outcome::Missing)
        });
    Ok(Report {
        ok,
        key,
        material_schema: SCHEMA,
        tool_fingerprints,
        unit_order,
        elapsed_ms: started.elapsed().as_millis(),
        units,
    })
}

#[derive(Serialize)]
pub(crate) struct Scope {
    pub(crate) kind: &'static str,
    check: units::Check,
    pub(crate) inputs: Vec<PathBuf>,
}

impl Scope {
    pub(crate) fn executable_names(&self) -> impl Iterator<Item = &str> {
        self.obligation_names(obligations::QueryMode::Exec)
    }

    pub(crate) fn theorem_names(&self) -> impl Iterator<Item = &str> {
        self.obligation_names(obligations::QueryMode::Proof)
    }

    fn obligation_names(&self, mode: obligations::QueryMode) -> impl Iterator<Item = &str> {
        let items: &[obligations::Obligation] = match &self.check {
            units::Check::Verus { obligations, .. } => obligations,
            units::Check::SpockProve { .. }
            | units::Check::SpockScript { .. }
            | units::Check::SpockTraces { .. } => &[],
        };
        items
            .iter()
            .filter(move |item| item.mode == mode)
            .map(|item| item.function.as_str())
    }
}

pub(crate) fn scopes(root: &Path) -> Result<BTreeMap<String, Scope>, String> {
    let mut scopes = BTreeMap::new();
    for unit in units::plan(root, Stages::BOTH, None, Some(1))? {
        let kind = match unit.check {
            units::Check::Verus { .. } => "implementation-contract",
            units::Check::SpockProve { .. } => "protocol-model",
            units::Check::SpockScript { .. } | units::Check::SpockTraces { .. } => {
                "trace-or-script"
            }
        };
        let scope = Scope {
            kind,
            check: unit.check,
            inputs: unit.inputs,
        };
        if scopes.insert(unit.id, scope).is_some() {
            return Err("duplicate proof unit".to_owned());
        }
    }
    Ok(scopes)
}
