use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::Stages;
use super::controls::{self, BridgeGroup, BridgeSpec, CachedPayload, ControlCase};
use super::obligations::{self, Obligation};
use super::spock_obligations;
use super::tools::{Resolved, capture_with};
use crate::ci::cache::{lint_summaries, resolve_mod_tree};
use crate::production_ast::normalize;

pub(crate) const VERUS_VERSION: &str = "0.2026.11.22.1ce6a59";
pub(crate) const VERUS_DIGEST: &str =
    "c955d5958877f4f907cce80aa996d4239a481984829d82e325938c7bf242b0db";
pub(crate) const SPOCK_RELEASE: &str = "v0.21.0";
pub(crate) const SPOCK_DIGEST: &str =
    "735e19ce51277a69734e5b82c624c7e7667764cb0902d307bb719e52c4b69516";
const SPOCK_VERSION: &str = "spock 0.21.0";
const VERUS_FLAGS: [&str; 8] = [
    "--time",
    "--output-json",
    "--crate-type=lib",
    "--edition=2024",
    "--no-cheating",
    "--num-threads",
    "1",
    "-Zcrate-attr=verus::untrusted",
];
const TRACES: &str = "formal/spock";
const KERNEL: &str = "verification/kernel-v2";
const KERNEL_MODELS: &str = "verification/kernel-v2/models";
const PROTOCOLS: [(&str, &str, &str, u64); 15] = [
    (TRACES, "commitment", "transfer", 51),
    (TRACES, "reconciliation", "reconcile", 13),
    (TRACES, "handoff", "handoff", 19),
    (KERNEL_MODELS, "quantity-ledger", "quantity", 37),
    (KERNEL_MODELS, "approval", "approval", 23),
    (KERNEL_MODELS, "visibility", "visibility", 22),
    (KERNEL_MODELS, "timers", "timers", 33),
    (KERNEL_MODELS, "overlay", "overlay", 13),
    (KERNEL_MODELS, "outbox", "outbox", 11),
    (KERNEL_MODELS, "external-work", "external_work", 136),
    (KERNEL_MODELS, "search-deletions", "search_deletions", 13),
    (KERNEL_MODELS, "derived-aggregate", "derived_aggregate", 69),
    (KERNEL_MODELS, "reversal-chain", "reversal_chain", 61),
    (KERNEL_MODELS, "reversal-race", "reversal_race", 45),
    (KERNEL_MODELS, "tallies", "tallies", 367),
];
const SCRIPTS: [&str; 3] = ["quantity", "admission", "projection"];

pub(crate) fn enrolled_protocol(path: &str) -> bool {
    PROTOCOLS.iter().any(|(dir, spec, _, _)| {
        path.strip_suffix(".spock").and_then(|p| p.rsplit_once('/')) == Some((*dir, *spec))
    }) || path
        .strip_suffix(".mjs")
        .and_then(|p| p.rsplit_once('/'))
        .is_some_and(|(dir, name)| dir == KERNEL && SCRIPTS.contains(&name))
}

const INCLUDES: [&str; 3] = ["include!", "include_str!", "include_bytes!"];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Verus,
    Spock,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(super) enum Check {
    Verus {
        module: String,
        flags: [&'static str; 8],
        obligations: Vec<Obligation>,
        specification_sha256: String,
        admission_sha256: String,
        version: &'static str,
    },
    VerusControlModule {
        module: String,
        flags: [&'static str; 6],
        cases_sha256: String,
        admission_sha256: String,
        version: &'static str,
    },
    VerusControlBridge {
        group: BridgeGroup,
        name: String,
        path: String,
        flags: [&'static str; 6],
        spec_sha256: String,
        admission_sha256: String,
        version: &'static str,
    },
    SpockTraces {
        admission_sha256: String,
        version: &'static str,
    },
    SpockProve {
        dir: &'static str,
        spec: &'static str,
        model: &'static str,
        obligations: u64,
        obligation_statements: BTreeMap<String, String>,
        specification_sha256: String,
        admission_sha256: String,
        version: &'static str,
    },
    SpockScript {
        script: &'static str,
        admission_sha256: String,
        version: &'static str,
    },
}

pub(super) enum RuntimeSpec {
    None,
    ControlModule(Vec<ControlCase>),
    ControlBridge(Box<BridgeSpec>),
}

pub(super) struct Unit {
    pub(super) id: String,
    pub(super) tool: Tool,
    pub(super) check: Check,
    pub(super) inputs: Vec<PathBuf>,
    pub(super) runtime: RuntimeSpec,
}

impl Unit {
    pub(super) fn matches_payload(&self, root: &Path, payload: Option<&CachedPayload>) -> bool {
        match (&self.check, &self.runtime) {
            (Check::VerusControlModule { module, .. }, RuntimeSpec::ControlModule(cases)) => {
                payload.is_some_and(|actual| {
                    controls::expected_module_payload(root, module, cases)
                        .is_ok_and(|expected| *actual == expected)
                })
            }
            (Check::VerusControlBridge { group, name, .. }, RuntimeSpec::ControlBridge(spec)) => {
                payload.is_some_and(|actual| {
                    controls::expected_bridge_payload(root, *group, name, spec)
                        .is_ok_and(|expected| *actual == expected)
                })
            }
            (
                Check::Verus { .. }
                | Check::SpockTraces { .. }
                | Check::SpockProve { .. }
                | Check::SpockScript { .. },
                RuntimeSpec::None,
            ) => payload.is_none(),
            _ => false,
        }
    }
}

pub(super) struct Plan {
    pub(super) units: Vec<Unit>,
    pub(super) policy_sha256: Option<String>,
}

pub(super) struct Execution {
    pub(super) failure: Option<String>,
    pub(super) output: String,
    pub(super) payload: Option<CachedPayload>,
}

#[derive(serde::Deserialize)]
struct Inventory {
    modules: Vec<String>,
}

fn tree(root: &Path, dir: &str) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(root.join(dir)).sort_by_file_name() {
        let entry = entry.map_err(|err| format!("walk {dir}: {err}"))?;
        if entry.file_type().is_file() {
            let rel = entry
                .path()
                .strip_prefix(root)
                .map_err(|err| err.to_string())?;
            files.push(rel.to_path_buf());
        }
    }
    if files.is_empty() {
        return Err(format!("{dir}: no proof inputs"));
    }
    Ok(files)
}

fn closures(
    root: &Path,
    modules: &[String],
    cache: Option<&Path>,
    jobs: Option<usize>,
) -> Result<Vec<Vec<PathBuf>>, String> {
    let mut out = Vec::with_capacity(modules.len());
    let roots: Vec<PathBuf> = modules.iter().map(PathBuf::from).collect();
    let mut summaries = lint_summaries(root, &roots, cache, jobs).map_err(|e| e.to_string())?;
    for module in roots {
        let mut seen = BTreeSet::new();
        let mut queue = vec![module];
        while let Some(path) = queue.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            if !summaries.contains_key(&path) {
                let more = lint_summaries(root, std::slice::from_ref(&path), cache, Some(1))
                    .map_err(|e| e.to_string())?;
                summaries.extend(more);
            }
            let summary = summaries
                .get(&path)
                .ok_or_else(|| format!("{}: missing source summary", path.display()))?;
            let text = crate::workspace_policy::read(&root.join(&path))?;
            if INCLUDES.iter().any(|needle| text.contains(needle)) {
                return Err(format!(
                    "{}: proof modules may not include files by macro",
                    path.display()
                ));
            }
            for decl in resolve_mod_tree(&path, &summary.mod_tree) {
                let found = decl
                    .candidates
                    .iter()
                    .map(|candidate| normalize(candidate))
                    .find(|candidate| root.join(candidate).is_file())
                    .ok_or_else(|| format!("{}: unresolved module", path.display()))?;
                queue.push(found);
            }
        }
        out.push(seen.into_iter().collect());
    }
    Ok(out)
}

const SHARED_ADMISSION_FILES: [(&str, &str); 5] = [
    (
        "crates/norn-skeleton-guard/src/ci/cache.rs",
        include_str!("../ci/cache.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/ci/stat_memo.rs",
        include_str!("../ci/stat_memo.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs.rs",
        include_str!("../proofs.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/tools.rs",
        include_str!("tools.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/units.rs",
        include_str!("units.rs"),
    ),
];

const VERUS_ADMISSION_FILES: [(&str, &str); 8] = [
    (
        "crates/norn-skeleton-guard/src/ci/modules.rs",
        include_str!("../ci/modules.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/laws.rs",
        include_str!("../laws.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/laws/features.rs",
        include_str!("../laws/features.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/production_ast.rs",
        include_str!("../production_ast.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/contracts.rs",
        include_str!("contracts.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/obligations.rs",
        include_str!("obligations.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/results.rs",
        include_str!("results.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/surface.rs",
        include_str!("surface.rs"),
    ),
];

const SPOCK_ADMISSION_FILES: [(&str, &str); 2] = [
    (
        "crates/norn-skeleton-guard/spock-obligations.json",
        include_str!("../../spock-obligations.json"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/spock_obligations.rs",
        include_str!("spock_obligations.rs"),
    ),
];

const VERUS_CONTROLS_ADMISSION_FILES: [(&str, &str); 3] = [
    (
        "crates/norn-skeleton-guard/src/proofs/contracts.rs",
        include_str!("contracts.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/controls.rs",
        include_str!("controls.rs"),
    ),
    (
        "crates/norn-skeleton-guard/src/proofs/results.rs",
        include_str!("results.rs"),
    ),
];

#[derive(Clone, Copy)]
enum AdmissionKind {
    Verus,
    VerusControls,
    Spock,
}

fn admission_digest(kind: AdmissionKind) -> String {
    let mut files = BTreeMap::from(SHARED_ADMISSION_FILES);
    match kind {
        AdmissionKind::Verus => files.extend(VERUS_ADMISSION_FILES),
        AdmissionKind::VerusControls => files.extend(VERUS_CONTROLS_ADMISSION_FILES),
        AdmissionKind::Spock => files.extend(SPOCK_ADMISSION_FILES),
    }
    let mut digest = Sha256::new();
    for (path, source) in files {
        digest.update(path.as_bytes());
        digest.update([0]);
        digest.update(Sha256::digest(source.as_bytes()));
    }
    hex::encode(digest.finalize())
}

pub(super) fn verus_modules(root: &Path) -> Result<Vec<String>, String> {
    let path = crate::soundness_guards::VERUS_MANIFEST_PATH;
    let raw = crate::workspace_policy::read(&root.join(path))?;
    let inventory: Inventory =
        serde_json::from_str(&raw).map_err(|err| format!("{path}: {err}"))?;
    if inventory.modules.is_empty()
        || inventory.modules.iter().collect::<BTreeSet<_>>().len() != inventory.modules.len()
    {
        return Err(format!("{path}: missing or duplicate Verus modules"));
    }
    Ok(inventory.modules)
}

fn plan_verus(
    root: &Path,
    modules: &[String],
    cache: Option<&Path>,
    jobs: Option<usize>,
    units: &mut Vec<Unit>,
) -> Result<(), String> {
    let registry = obligations::Registry::read(root, modules)?;
    let admission_sha256 = admission_digest(AdmissionKind::Verus);
    let inputs = closures(root, modules, cache, jobs)?;
    for (module, inputs) in modules.iter().cloned().zip(inputs) {
        let source = crate::workspace_policy::read(&root.join(&module))?;
        let (obligations, specification_sha256) = registry.check(&module, &source)?;
        units.push(Unit {
            id: module.clone(),
            tool: Tool::Verus,
            check: Check::Verus {
                module,
                flags: VERUS_FLAGS,
                obligations,
                specification_sha256,
                admission_sha256: admission_sha256.clone(),
                version: VERUS_VERSION,
            },
            inputs,
            runtime: RuntimeSpec::None,
        });
    }
    Ok(())
}

fn plan_controls(root: &Path, modules: &[String], units: &mut Vec<Unit>) -> Result<String, String> {
    let manifest = controls::load_manifest(root, modules)?;
    let admission_sha256 = admission_digest(AdmissionKind::VerusControls);
    for (module, cases) in manifest.modules {
        let cases_sha256 = hex::encode(Sha256::digest(super::canonical_json(&cases)?));
        let input = PathBuf::from(&module);
        units.push(Unit {
            id: format!("verus-control:module:{module}"),
            tool: Tool::Verus,
            check: Check::VerusControlModule {
                module,
                flags: controls::CONTROL_FLAGS,
                cases_sha256,
                admission_sha256: admission_sha256.clone(),
                version: VERUS_VERSION,
            },
            inputs: vec![input],
            runtime: RuntimeSpec::ControlModule(cases),
        });
    }
    for (group, entries) in [
        (BridgeGroup::Handoff, manifest.bridges),
        (BridgeGroup::LocalComposition, manifest.local_compositions),
    ] {
        for (name, spec) in entries {
            let spec_sha256 = hex::encode(Sha256::digest(super::canonical_json(&spec)?));
            let mut input_set: BTreeSet<PathBuf> = spec.files.iter().map(PathBuf::from).collect();
            input_set.insert(PathBuf::from(&spec.path));
            let label = group.label();
            units.push(Unit {
                id: format!("verus-control:{label}:{name}"),
                tool: Tool::Verus,
                check: Check::VerusControlBridge {
                    group,
                    name,
                    path: spec.path.clone(),
                    flags: controls::CONTROL_FLAGS,
                    spec_sha256,
                    admission_sha256: admission_sha256.clone(),
                    version: VERUS_VERSION,
                },
                inputs: input_set.into_iter().collect(),
                runtime: RuntimeSpec::ControlBridge(Box::new(spec)),
            });
        }
    }
    Ok(manifest.policy_sha256)
}

fn plan_spock(root: &Path, units: &mut Vec<Unit>) -> Result<(), String> {
    let admission_sha256 = admission_digest(AdmissionKind::Spock);
    let traces = tree(root, TRACES)?;
    let kernel = tree(root, KERNEL)?;
    let protocol_ids: Vec<String> = PROTOCOLS
        .iter()
        .map(|(_, spec, _, _)| format!("spock:prove:{spec}"))
        .collect();
    let spock_registry = spock_obligations::Registry::read(root, &protocol_ids)?;
    units.push(Unit {
        id: "spock:traces".to_owned(),
        tool: Tool::Spock,
        check: Check::SpockTraces {
            admission_sha256: admission_sha256.clone(),
            version: SPOCK_VERSION,
        },
        inputs: traces,
        runtime: RuntimeSpec::None,
    });
    for (dir, spec, model, obligations) in PROTOCOLS {
        let id = format!("spock:prove:{spec}");
        let rel = format!("{dir}/{spec}.spock");
        let source = crate::workspace_policy::read(&root.join(&rel))?;
        let pinned = spock_registry.check(&id, model, &source)?;
        units.push(Unit {
            id,
            tool: Tool::Spock,
            check: Check::SpockProve {
                dir,
                spec,
                model,
                obligations,
                obligation_statements: pinned.obligation_statements,
                specification_sha256: pinned.specification_sha256,
                admission_sha256: admission_sha256.clone(),
                version: SPOCK_VERSION,
            },
            inputs: vec![PathBuf::from(rel)],
            runtime: RuntimeSpec::None,
        });
    }
    for script in SCRIPTS {
        units.push(Unit {
            id: format!("spock:{script}"),
            tool: Tool::Spock,
            check: Check::SpockScript {
                script,
                admission_sha256: admission_sha256.clone(),
                version: SPOCK_VERSION,
            },
            inputs: kernel.clone(),
            runtime: RuntimeSpec::None,
        });
    }
    Ok(())
}

pub(super) fn plan(
    root: &Path,
    stages: Stages,
    cache: Option<&Path>,
    jobs: Option<usize>,
) -> Result<Plan, String> {
    let mut units = Vec::new();
    let mut policy_sha256 = None;
    let enrolled_verus = (stages.verus || stages.controls)
        .then(|| verus_modules(root))
        .transpose()?;
    if stages.verus
        && let Some(modules) = enrolled_verus.as_deref()
    {
        plan_verus(root, modules, cache, jobs, &mut units)?;
    }
    if stages.controls
        && let Some(modules) = enrolled_verus.as_deref()
    {
        policy_sha256 = Some(plan_controls(root, modules, &mut units)?);
    }
    if stages.spock {
        plan_spock(root, &mut units)?;
    }
    Ok(Plan {
        units,
        policy_sha256,
    })
}

pub(super) fn preflight(tool: Tool, resolved: &Resolved, root: &Path) -> Result<(), String> {
    let output = capture_with(&resolved.binary, &["--version"], root, Some(resolved))?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = match tool {
        Tool::Verus => format!("Version: {VERUS_VERSION}"),
        Tool::Spock => SPOCK_VERSION.to_owned(),
    };
    if output.status.success() && text.lines().any(|line| line.trim() == expected) {
        Ok(())
    } else {
        Err(match tool {
            Tool::Verus => "expected the CI Verus release".to_owned(),
            Tool::Spock => format!("expected {SPOCK_VERSION}"),
        })
    }
}

fn proved(stdout: &str, model: &str, obligations: u64) -> bool {
    let values: Result<Vec<serde_json::Value>, _> = serde_json::Deserializer::from_str(stdout)
        .into_iter()
        .collect();
    let Ok(values) = values else {
        return false;
    };
    let [value] = values.as_slice() else {
        return false;
    };
    let field = |name: &str| value.get(name);
    let count = |name: &str| field(name).and_then(serde_json::Value::as_u64);
    field("model").and_then(serde_json::Value::as_str) == Some(model)
        && value
            .pointer("/outcome/kind")
            .and_then(serde_json::Value::as_str)
            == Some("proved")
        && count("obligations") == Some(obligations)
        && count("proved") == Some(obligations)
        && count("failed") == Some(0)
        && count("unknown") == Some(0)
        && field("unchecked")
            .and_then(serde_json::Value::as_array)
            .is_some_and(Vec::is_empty)
        && field("passed").and_then(serde_json::Value::as_bool) == Some(true)
}

fn owned(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

fn execute_control(unit: &Unit, resolved: &Resolved, root: &Path) -> Option<Execution> {
    match &unit.check {
        Check::VerusControlModule { module, .. } => Some(match &unit.runtime {
            RuntimeSpec::ControlModule(cases) => {
                controls::execute_module(root, module, cases, resolved)
            }
            RuntimeSpec::None | RuntimeSpec::ControlBridge(_) => Execution {
                failure: Some(format!("missing control module spec for {}", unit.id)),
                output: String::new(),
                payload: None,
            },
        }),
        Check::VerusControlBridge { group, name, .. } => Some(match &unit.runtime {
            RuntimeSpec::ControlBridge(spec) => {
                controls::execute_bridge(root, *group, name, spec, resolved)
            }
            RuntimeSpec::None | RuntimeSpec::ControlModule(_) => Execution {
                failure: Some(format!("missing control bridge spec for {}", unit.id)),
                output: String::new(),
                payload: None,
            },
        }),
        Check::Verus { .. }
        | Check::SpockTraces { .. }
        | Check::SpockProve { .. }
        | Check::SpockScript { .. } => None,
    }
}

fn command_for<'a>(unit: &Unit, resolved: &'a Resolved) -> Result<(&'a Path, Vec<String>), String> {
    let spock = resolved.binary.to_string_lossy().into_owned();
    let node = resolved
        .node
        .as_deref()
        .unwrap_or_else(|| Path::new("node"));
    match &unit.check {
        Check::VerusControlModule { .. } | Check::VerusControlBridge { .. } => {
            Err(format!("unexpected control unit {}", unit.id))
        }
        Check::Verus { module, flags, .. } => {
            let mut args = owned(flags);
            args.push(module.clone());
            Ok((resolved.binary.as_path(), args))
        }
        Check::SpockTraces { .. } => Ok((
            node,
            owned(&[
                "formal/spock/validate_traces.mjs",
                "--self-test",
                "--require-spock",
                "--spock",
                spock.as_str(),
            ]),
        )),
        Check::SpockProve {
            dir, spec, model, ..
        } => {
            let spec = format!("{dir}/{spec}.spock");
            Ok((
                resolved.binary.as_path(),
                owned(&[
                    "prove",
                    "--solver",
                    "z3",
                    spec.as_str(),
                    "--model",
                    *model,
                    "--ignore-expect",
                    "--json",
                ]),
            ))
        }
        Check::SpockScript { script, .. } => {
            Ok((node, vec![format!("{KERNEL}/{script}.mjs"), spock]))
        }
    }
}

pub(super) fn execute(unit: &Unit, resolved: &Resolved, root: &Path) -> Execution {
    if let Some(result) = execute_control(unit, resolved, root) {
        return result;
    }
    let (program, args) = match command_for(unit, resolved) {
        Ok(pair) => pair,
        Err(err) => {
            return Execution {
                failure: Some(err),
                output: String::new(),
                payload: None,
            };
        }
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let output = match capture_with(program, &args, root, Some(resolved)) {
        Ok(output) => output,
        Err(err) => {
            return Execution {
                failure: Some(err),
                output: String::new(),
                payload: None,
            };
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    let text = if matches!(unit.check, Check::Verus { .. }) && stdout.trim_start().starts_with('{')
    {
        diagnostics.into_owned()
    } else {
        format!("{stdout}\n{diagnostics}")
    };
    let name = program
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let failure = if output.status.success() {
        match &unit.check {
            Check::Verus {
                module,
                obligations,
                ..
            } => super::results::verify(module, &stdout, obligations).err(),
            Check::SpockProve {
                model, obligations, ..
            } => (!proved(&stdout, model, *obligations))
                .then(|| format!("missing or partial Spock proof for {}", unit.id)),
            Check::SpockTraces { .. } | Check::SpockScript { .. } => None,
            Check::VerusControlModule { .. } | Check::VerusControlBridge { .. } => {
                Some(format!("unexpected control unit {}", unit.id))
            }
        }
    } else {
        Some(format!(
            "{name} failed with {} for {}",
            output.status, unit.id
        ))
    };
    Execution {
        failure,
        output: text,
        payload: None,
    }
}
