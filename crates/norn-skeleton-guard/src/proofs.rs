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
mod control_names;
mod controls;
mod obligations;
mod pins;
mod results;
mod runtime_names;
mod spock_obligations;
mod surface;
mod tools;
mod units;

pub(crate) use contracts::parse_contracts;
pub(crate) use control_names::ratchet as control_ratchet;
#[cfg(test)]
pub(crate) use controls::MANIFEST_PATH as FORMAL_CONTROLS;
pub use controls::{
    BridgeRecord, ControlRecord, ControlsReport, QueryRecord, RejectedMutantRecord,
};
pub(crate) use pins::{GUARD, check};
#[cfg(test)]
pub(crate) use runtime_names::MANIFEST_PATH as RUNTIME_FAULTS;
pub(crate) use runtime_names::ratchet as runtime_ratchet;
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
    pub controls: bool,
}

impl Stages {
    pub const BOTH: Self = Self {
        verus: true,
        spock: true,
        controls: false,
    };
    pub const VERUS: Self = Self {
        verus: true,
        spock: false,
        controls: false,
    };
    pub const SPOCK: Self = Self {
        verus: false,
        spock: true,
        controls: false,
    };
    pub const CONTROLS: Self = Self {
        verus: false,
        spock: false,
        controls: true,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controls: Option<ControlsReport>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    payload: Option<controls::CachedPayload>,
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

fn run_one(
    root: &Path,
    item: &Keyed<'_>,
    verdicts: Option<&Path>,
) -> (UnitReport, Option<controls::CachedPayload>) {
    let started = Instant::now();
    let label = match item.unit.check {
        units::Check::Verus { .. } => "Implementation contract",
        units::Check::VerusControlModule { .. } => "Implementation control",
        units::Check::VerusControlBridge { .. } => "Composition control",
        units::Check::SpockTraces { .. }
        | units::Check::SpockProve { .. }
        | units::Check::SpockScript { .. } => "Protocol model",
    };
    say(&format!("{label} {}", item.unit.id));
    let exec = units::execute(&item.unit, item.tool, root);
    let (outcome, payload) = if let Some(failure) = &exec.failure {
        say(failure);
        if !exec.output.is_empty() {
            say(&exec.output);
        }
        (Outcome::Failed, None)
    } else {
        if let Some(dir) = verdicts {
            let v = Verdict {
                schema: SCHEMA,
                id: item.unit.id.clone(),
                key: item.key.clone(),
                passed: true,
                payload: exec.payload.clone(),
            };
            write_json(&dir.join(format!("{}.json", item.key)), &v);
        }
        (Outcome::Proved, exec.payload)
    };
    (
        UnitReport {
            id: item.unit.id.clone(),
            key: item.key.clone(),
            outcome,
            elapsed_ms: started.elapsed().as_millis(),
            failure: exec.failure,
        },
        payload,
    )
}

pub fn run(root: &Path, options: &Options<'_>) -> Result<Report, String> {
    let warm = options.cache.filter(|_| !options.cold);
    let memo = StatMemo::new(warm, "proof-stat");
    let needs_verus = options.stages.verus || options.stages.controls;
    let verus = needs_verus.then(|| tools::verus(&memo)).transpose()?;
    let spock = options
        .stages
        .spock
        .then(|| tools::spock(&memo, options.spock, root))
        .transpose()?;
    run_with_tools(root, options, &memo, verus.as_ref(), spock.as_ref())
}

fn key_units<'a>(
    root: &Path,
    planned: Vec<Unit>,
    memo: &StatMemo,
    verus: Option<&'a Resolved>,
    spock: Option<&'a Resolved>,
) -> Result<Vec<Keyed<'a>>, String> {
    let paths: BTreeSet<&PathBuf> = planned.iter().flat_map(|u| &u.inputs).collect();
    let mut digests = BTreeMap::new();
    for p in paths {
        digests.insert(p.clone(), memo.digest(&root.join(p))?);
    }
    let mut keyed = Vec::with_capacity(planned.len());
    for unit in planned {
        let tool = match unit.tool {
            Tool::Verus => verus,
            Tool::Spock => spock,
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
    Ok(keyed)
}

fn execute_pending(
    root: &Path,
    pending: &[&Keyed<'_>],
    verdicts: Option<&Path>,
    jobs: Option<usize>,
) -> Vec<(UnitReport, Option<controls::CachedPayload>)> {
    let next = AtomicUsize::new(0);
    let workers = available_jobs(jobs).min(pending.len().max(1));
    std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut out = Vec::new();
                    while let Some(item) = pending.get(next.fetch_add(1, Ordering::Relaxed)) {
                        out.push(run_one(root, item, verdicts));
                    }
                    out
                })
            })
            .collect();
        tasks
            .into_iter()
            .flat_map(|t| t.join().unwrap_or_default())
            .collect()
    })
}

fn partition_cached<'a, 'b>(
    root: &Path,
    keyed: &'b [Keyed<'a>],
    read_dir: Option<&Path>,
) -> (
    Vec<UnitReport>,
    Vec<controls::CachedPayload>,
    Vec<&'b Keyed<'a>>,
) {
    let mut units = Vec::with_capacity(keyed.len());
    let mut payloads = Vec::new();
    let mut pending = Vec::new();
    for item in keyed {
        let cached = read_dir
            .and_then(|d| read_json::<Verdict>(&d.join(format!("{}.json", item.key))))
            .filter(|v| {
                v.schema == SCHEMA
                    && v.passed
                    && v.id == item.unit.id
                    && v.key == item.key
                    && item.unit.matches_payload(root, v.payload.as_ref())
            });
        if let Some(verdict) = cached {
            units.push(UnitReport {
                id: item.unit.id.clone(),
                key: item.key.clone(),
                outcome: Outcome::Cached,
                elapsed_ms: 0,
                failure: None,
            });
            if let Some(payload) = verdict.payload {
                payloads.push(payload);
            }
        } else {
            pending.push(item);
        }
    }
    (units, payloads, pending)
}

fn run_with_tools(
    root: &Path,
    options: &Options<'_>,
    memo: &StatMemo,
    verus: Option<&Resolved>,
    spock: Option<&Resolved>,
) -> Result<Report, String> {
    let started = Instant::now();
    let warm = options.cache.filter(|_| !options.cold);
    let plan = units::plan(root, options.stages, warm, options.jobs)?;
    let keyed = key_units(root, plan.units, memo, verus, spock)?;
    let unit_order: Vec<_> = keyed.iter().map(|item| item.unit.id.clone()).collect();
    let mut agg = Sha256::new();
    for item in &keyed {
        agg.update(item.key.as_bytes());
    }
    let key = hex::encode(agg.finalize());
    let mut tool_fingerprints = BTreeMap::new();
    if let Some(resolved) = verus {
        tool_fingerprints.insert("verus", resolved.fingerprint.clone());
    }
    if let Some(resolved) = spock {
        tool_fingerprints.insert("spock", resolved.fingerprint.clone());
    }
    let verdicts = options.cache.map(|d| d.join("proof"));
    let read_dir = verdicts.as_deref().filter(|_| !options.cold);
    let (mut units, mut payloads, pending) = partition_cached(root, &keyed, read_dir);
    if options.mode == Mode::Run {
        for (tool, res) in [(Tool::Verus, verus), (Tool::Spock, spock)] {
            if let Some(res) = res
                && pending.iter().any(|i| i.unit.tool == tool)
            {
                units::preflight(tool, res, root)?;
            }
        }
        for (report, payload) in execute_pending(root, &pending, verdicts.as_deref(), options.jobs)
        {
            units.push(report);
            if let Some(payload) = payload {
                payloads.push(payload);
            }
        }
    } else {
        for item in &pending {
            units.push(UnitReport {
                id: item.unit.id.clone(),
                key: item.key.clone(),
                outcome: Outcome::Missing,
                elapsed_ms: 0,
                failure: None,
            });
        }
    }
    units.sort_by(|a, b| a.id.cmp(&b.id));
    let ok = units.len() == keyed.len()
        && units.iter().all(|u| {
            matches!(u.outcome, Outcome::Cached | Outcome::Proved)
                || (options.mode == Mode::PrintKey && u.outcome == Outcome::Missing)
        });
    let controls = if ok && options.stages.controls && options.mode != Mode::PrintKey {
        let policy_sha256 = plan
            .policy_sha256
            .ok_or_else(|| "missing policy digest for formal controls".to_owned())?;
        Some(controls::assemble_report(policy_sha256, &payloads)?)
    } else {
        None
    };
    Ok(Report {
        ok,
        key,
        material_schema: SCHEMA,
        tool_fingerprints,
        unit_order,
        elapsed_ms: started.elapsed().as_millis(),
        units,
        controls,
    })
}

#[cfg(test)]
fn run_with_verus_for_test(
    root: &Path,
    options: &Options<'_>,
    verus: &Resolved,
) -> Result<Report, String> {
    let warm = options.cache.filter(|_| !options.cold);
    let memo = StatMemo::new(warm, "proof-stat");
    run_with_tools(root, options, &memo, Some(verus), None)
}

#[cfg(test)]
fn write_cached_verdict_for_test(
    cache_dir: &Path,
    id: &str,
    key: &str,
    payload: controls::CachedPayload,
) {
    let path = cache_dir.join("proof").join(format!("{key}.json"));
    write_json(
        &path,
        &Verdict {
            schema: SCHEMA,
            id: id.to_owned(),
            key: key.to_owned(),
            passed: true,
            payload: Some(payload),
        },
    );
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
            units::Check::VerusControlModule { .. }
            | units::Check::VerusControlBridge { .. }
            | units::Check::SpockProve { .. }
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
    for unit in units::plan(root, Stages::BOTH, None, Some(1))?.units {
        let kind = match unit.check {
            units::Check::Verus { .. } => "implementation-contract",
            units::Check::VerusControlModule { .. } | units::Check::VerusControlBridge { .. } => {
                "formal-control"
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proofs::controls::{BridgeGroup, BridgeRecord, CachedPayload};
    use crate::proofs::units::{Check, RuntimeSpec, VERUS_VERSION};

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn sample_bridge() -> Box<BridgeRecord> {
        Box::new(BridgeRecord {
            link: "a->b".to_owned(),
            scope: "test".to_owned(),
            inputs_sha256: BTreeMap::new(),
            queries: BTreeMap::new(),
            rejected_mutants: BTreeMap::new(),
            assumptions: Vec::new(),
            open_steps: Vec::new(),
            implementation_correspondence: "structural".to_owned(),
        })
    }

    fn sample_resolved() -> Resolved {
        Resolved {
            binary: PathBuf::from("verus"),
            node: None,
            extra_path: None,
            verus_z3: None,
            fingerprint: "a".repeat(64),
        }
    }

    fn assert_partition_outcome(
        root: &Path,
        keyed: &[Keyed<'_>],
        id: &str,
        key: &str,
        payload: CachedPayload,
        expect_hit: bool,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        write_cached_verdict_for_test(tmp.path(), id, key, payload);
        let proof_dir = tmp.path().join("proof");
        let (cached, payloads, pending) = partition_cached(root, keyed, Some(&proof_dir));
        if expect_hit {
            assert_eq!(cached.len(), 1);
            assert_eq!(payloads.len(), 1);
            assert!(pending.is_empty());
        } else {
            assert!(cached.is_empty());
            assert_eq!(payloads, Vec::new());
            assert_eq!(pending.len(), 1);
            assert_eq!(pending.first().map(|item| item.unit.id.as_str()), Some(id));
        }
    }

    #[test]
    fn partition_cached_rejects_foreign_bridge_payloads() {
        let root = repo_root();
        let resolved = sample_resolved();
        let bridge_id = "verus-control:handoff:grid";
        let unit = units::plan(&root, Stages::CONTROLS, None, Some(1))
            .unwrap()
            .units
            .into_iter()
            .find(|u| u.id == bridge_id)
            .unwrap();
        let expected = match (&unit.check, &unit.runtime) {
            (Check::VerusControlBridge { group, name, .. }, RuntimeSpec::ControlBridge(spec)) => {
                controls::expected_bridge_payload(&root, *group, name, spec).unwrap()
            }
            _ => unreachable!("expected control bridge unit"),
        };
        let bridge_key = "1".repeat(64);
        let bridge_keyed = [Keyed {
            unit,
            tool: &resolved,
            key: bridge_key.clone(),
        }];
        for (payload, expect_hit) in [
            (
                CachedPayload::ControlModule {
                    module: "crates/a.rs".to_owned(),
                    module_sha256: "d".repeat(64),
                    controls: BTreeMap::new(),
                },
                false,
            ),
            (
                CachedPayload::ControlBridge {
                    group: BridgeGroup::LocalComposition,
                    name: "grid".to_owned(),
                    bridge: sample_bridge(),
                },
                false,
            ),
            (
                CachedPayload::ControlBridge {
                    group: BridgeGroup::Handoff,
                    name: "fields".to_owned(),
                    bridge: sample_bridge(),
                },
                false,
            ),
            (
                CachedPayload::ControlBridge {
                    group: BridgeGroup::Handoff,
                    name: "grid".to_owned(),
                    bridge: sample_bridge(),
                },
                false,
            ),
            (expected, true),
        ] {
            assert_partition_outcome(
                &root,
                &bridge_keyed,
                bridge_id,
                &bridge_key,
                payload,
                expect_hit,
            );
        }
    }

    #[test]
    fn partition_cached_rejects_foreign_module_payloads() {
        let root = repo_root();
        let resolved = sample_resolved();
        let unit = units::plan(&root, Stages::CONTROLS, None, Some(1))
            .unwrap()
            .units
            .into_iter()
            .find(|u| matches!(u.check, Check::VerusControlModule { .. }))
            .unwrap();
        let module_id = unit.id.clone();
        let (module_name, expected) = match (&unit.check, &unit.runtime) {
            (Check::VerusControlModule { module, .. }, RuntimeSpec::ControlModule(cases)) => (
                module.clone(),
                controls::expected_module_payload(&root, module, cases).unwrap(),
            ),
            _ => unreachable!("expected control module unit"),
        };
        let module_key = "2".repeat(64);
        let module_keyed = [Keyed {
            unit,
            tool: &resolved,
            key: module_key.clone(),
        }];
        for (payload, expect_hit) in [
            (
                CachedPayload::ControlBridge {
                    group: BridgeGroup::Handoff,
                    name: module_name.clone(),
                    bridge: sample_bridge(),
                },
                false,
            ),
            (
                CachedPayload::ControlModule {
                    module: "crates/other.rs".to_owned(),
                    module_sha256: "d".repeat(64),
                    controls: BTreeMap::new(),
                },
                false,
            ),
            (
                CachedPayload::ControlModule {
                    module: module_name,
                    module_sha256: "d".repeat(64),
                    controls: BTreeMap::new(),
                },
                false,
            ),
            (expected, true),
        ] {
            assert_partition_outcome(
                &root,
                &module_keyed,
                &module_id,
                &module_key,
                payload,
                expect_hit,
            );
        }
    }

    #[test]
    fn partition_cached_rejects_payload_on_non_control_unit() {
        let root = repo_root();
        let resolved = sample_resolved();
        let unit_id = "crates/a.rs";
        let unit_key = "3".repeat(64);
        let keyed = [Keyed {
            unit: Unit {
                id: unit_id.to_owned(),
                tool: Tool::Verus,
                check: Check::Verus {
                    module: "crates/a.rs".to_owned(),
                    flags: [""; 8],
                    obligations: Vec::new(),
                    specification_sha256: "b".repeat(64),
                    admission_sha256: "c".repeat(64),
                    version: VERUS_VERSION,
                },
                inputs: Vec::new(),
                runtime: RuntimeSpec::None,
            },
            tool: &resolved,
            key: unit_key.clone(),
        }];
        let payload = CachedPayload::ControlModule {
            module: "crates/a.rs".to_owned(),
            module_sha256: "d".repeat(64),
            controls: BTreeMap::new(),
        };
        assert_partition_outcome(&root, &keyed, unit_id, &unit_key, payload, false);

        let tmp = tempfile::tempdir().unwrap();
        let proof_dir = tmp.path().join("proof");
        write_json(
            &proof_dir.join(format!("{unit_key}.json")),
            &Verdict {
                schema: SCHEMA,
                id: unit_id.to_owned(),
                key: unit_key,
                passed: true,
                payload: None,
            },
        );
        let (cached, payloads, pending) = partition_cached(&root, &keyed, Some(&proof_dir));
        assert_eq!(cached.len(), 1);
        assert_eq!(payloads, Vec::new());
        assert!(pending.is_empty());
    }
}
