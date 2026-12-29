use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

use cargo_metadata::{Error, Metadata};
use serde::Serialize;

use crate::Violation;
use crate::ci::cache::{ScanStats, Summaries, scan_summaries, workspace_metadata};
use crate::production_ast::ModuleGraph;
use crate::ring0_boundary::{
    cached_ui_modules, check_member_source_seam, check_ring0_dependencies, check_ring0_ui_modules,
    check_ring1_ui_feature_seam,
};
use crate::workspace_policy::{self as policy, FileEntry, Members};

const GUARD_DIR: &str = "crates/norn-skeleton-guard";
const IR_SRC: &str = "crates/norn-ir/src";

pub(crate) fn registered(name: &str) -> bool {
    GUARDS.iter().any(|g| g.name == name)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Metadata,
    FullScan,
    WorkspaceFiles,
}

#[derive(Clone, Copy)]
struct GuardSpec {
    id: Guard,
    name: &'static str,
    inputs: &'static [Input],
}

macro_rules! guards {
    ($($id:ident, $name:expr $(, $input:ident)*;)*) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Guard { $($id),* }
        const GUARDS: &[GuardSpec] = &[$(GuardSpec { id: Guard::$id, name: $name, inputs: &[$(Input::$input),*] }),*];
    };
}

guards! {
    SkeletonDependencies, "skeleton-dependencies", Metadata;
    AscentNoClock, "ascent-no-clock", Metadata;
    BoundaryFiles, "boundary-files", Metadata;
    IrValidators, "ir-validators", FullScan;
    Ring0WasmTargets, "ring0-wasm-targets";
    DefaultMembers, "default-members", Metadata;
    JiffClockBans, "jiff-clock-bans";
    ZenPin, "zen-pin", Metadata;
    ZenProvenance, "zen-provenance", Metadata;
    CiProfile, "guard-ci-profile";
    WorkspacePolicy, "guard-workspace", Metadata;
    Ring0Io, "ring0-io", Metadata;
    MachineBoundaries, "machine-boundaries";
    Ring0Boundary, "ring0-boundary", Metadata, FullScan;
    Laws, "laws", FullScan;
    BaselineShrink, "baseline-shrink-only";
    FixtureByteBudget, crate::ci::size_budget::FIXTURE_GUARD, WorkspaceFiles;
    DevOnlyImport, "dev-only-import", FullScan;
    DiagnosticRegistry, "diagnostic-registry", WorkspaceFiles;
    RouteAuthz, "route-authz-coverage", FullScan;
    ProductionAst, "production-ast", FullScan;
    SourceComments, crate::comments::GUARD, WorkspaceFiles;
    ActorLinkReadBoundary, crate::soundness_guards::ACTOR_LINK_READ_GUARD, WorkspaceFiles;
    NoPreconditionErrorCoercion, crate::soundness_guards::NO_PRECONDITION_COERCION_GUARD;
    ObligationsSubtypeWriterMatch, crate::soundness_guards::OBLIGATIONS_SUBTYPE_GUARD, WorkspaceFiles;
    VerusManifest, crate::soundness_guards::VERUS_MANIFEST_GUARD, WorkspaceFiles;
    ProofPins, crate::proofs::GUARD;
    ReleaseEvidence, "release-evidence";
    Assurance, crate::assurance::GUARD, FullScan;
    NoNewPython, crate::norn_style::PYTHON_GUARD, WorkspaceFiles;
    NoNewExampleTests, crate::norn_style::EXAMPLE_TEST_GUARD, FullScan, WorkspaceFiles;
    NoNewSuppressions, crate::norn_style::SUPPRESSION_GUARD, FullScan, WorkspaceFiles;
    NoNewMatchers, crate::norn_style::MATCHER_GUARD, FullScan, WorkspaceFiles;
}

#[derive(Default)]
pub struct Options<'a> {
    pub base: Option<&'a str>,
    pub cache: Option<&'a Path>,
    pub no_cargo: bool,
    pub only: &'a [&'a str],
    pub paths: &'a [PathBuf],
    pub jobs: Option<usize>,
}

#[derive(Serialize)]
pub struct CheckResult {
    pub name: &'static str,
    pub ok: bool,
    pub elapsed_ms: u128,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<&'static str>,
    pub violations: Vec<Violation>,
}

#[derive(Serialize)]
pub struct GuardReport {
    pub ok: bool,
    pub elapsed_ms: u128,
    pub total_violations: usize,
    pub scan: ScanStats,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo_fallback: Option<String>,
    pub checks: Vec<CheckResult>,
}

struct Inputs<'a> {
    metadata: Option<&'a Metadata>,
    members: &'a Members,
    defaults: &'a BTreeSet<String>,
    summaries: &'a Summaries,
    files: &'a [FileEntry],
    graph: OnceLock<ModuleGraph<'a>>,
}

impl<'a> Inputs<'a> {
    fn graph(&self) -> &ModuleGraph<'a> {
        self.graph.get_or_init(|| ModuleGraph::new(self.summaries))
    }
}

struct Workspace<'a> {
    root: &'a Path,
    options: &'a Options<'a>,
    chosen: Vec<GuardSpec>,
}

impl Workspace<'_> {
    fn needs(&self, input: Input) -> bool {
        self.chosen.iter().any(|g| g.inputs.contains(&input))
    }

    fn selected(&self, path: &Path) -> bool {
        let abs = self.root.join(path);
        self.options.paths.is_empty()
            || self
                .options
                .paths
                .iter()
                .any(|req| abs.starts_with(self.root.join(req)))
    }

    fn metadata(&self) -> Result<(Option<Metadata>, Option<String>), String> {
        if !self.needs(Input::Metadata) {
            return Ok((None, None));
        }
        if self.options.no_cargo {
            return Ok((None, Some("--no-cargo".to_owned())));
        }
        let ci = ["CI", "GITHUB_ACTIONS"]
            .into_iter()
            .any(|k| std::env::var(k).is_ok_and(|v| v == "true" || v == "1"));
        match workspace_metadata(self.root, self.options.cache) {
            Ok(meta) => Ok((Some(meta), None)),
            Err(Error::Io(e))
                if !ci
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                    ) =>
            {
                Ok((None, Some(e.to_string())))
            }
            Err(Error::CargoMetadata { stderr })
                if !ci && {
                    let l = stderr.to_ascii_lowercase();
                    l.contains("not allowed") || l.contains("disabled") || l.contains("blocked")
                } =>
            {
                Ok((
                    None,
                    Some(
                        stderr
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("cargo metadata unavailable")
                            .to_owned(),
                    ),
                ))
            }
            Err(Error::NoJson) if !ci => {
                Ok((None, Some("cargo metadata returned no JSON".to_owned())))
            }
            Err(err) => Err(format!("run cargo metadata: {err}")),
        }
    }

    fn retain_path_findings(&self, spec: GuardSpec, violations: &mut Vec<Violation>) {
        if self.options.paths.is_empty() || spec.id == Guard::Assurance {
            return;
        }
        violations.retain(|e| {
            (e.rule == "route-dispatch-uncovered"
                && self.selected(Path::new(crate::route_authz::TABLE)))
                || e.message
                    .split_once(':')
                    .map(|(p, _)| p)
                    .is_none_or(|p| self.selected(Path::new(p)))
        });
    }

    fn check_one(&self, spec: GuardSpec, inputs: &Inputs<'_>) -> Result<CheckResult, String> {
        let started = Instant::now();
        let (mut violations, skipped) = self.dispatch_guard(spec, inputs)?;
        self.retain_path_findings(spec, &mut violations);
        violations.sort();
        violations.dedup();
        Ok(CheckResult {
            name: spec.name,
            skipped,
            elapsed_ms: started.elapsed().as_millis(),
            ok: violations.is_empty(),
            violations,
        })
    }

    #[expect(clippy::too_many_lines, reason = "central single-table guard dispatch")]
    fn dispatch_guard(
        &self,
        spec: GuardSpec,
        inputs: &Inputs<'_>,
    ) -> Result<(Vec<Violation>, Option<&'static str>), String> {
        let (root, guard) = (self.root, self.root.join(GUARD_DIR));
        let global = |p: &str| self.selected(Path::new(p));
        Ok(match spec.id {
            Guard::SkeletonDependencies => match inputs.metadata {
                Some(m) => (crate::check_dependencies(m), None),
                None => (
                    crate::check_declared_dependencies(root)?,
                    Some("transitive dependency graph and resolved vendored paths"),
                ),
            },
            Guard::AscentNoClock => inputs
                .metadata
                .map_or((Vec::new(), Some("resolved dependency graph")), |m| {
                    (crate::ascent::check(m), None)
                }),
            Guard::Ring0Io => match inputs.metadata {
                Some(m) => (policy::ring0_io(m), None),
                None => (Vec::new(), Some("resolved dependency graph")),
            },
            Guard::BoundaryFiles => (
                policy::check_member_layout(root, inputs.members, |p| self.selected(p)),
                None,
            ),
            Guard::IrValidators => {
                let abs = root.join(IR_SRC);
                let run = self.selected(Path::new(IR_SRC))
                    || self
                        .options
                        .paths
                        .iter()
                        .any(|r| root.join(r).starts_with(&abs));
                let found = if run {
                    inputs
                        .summaries
                        .iter()
                        .filter_map(|(p, s)| {
                            Some((p.strip_prefix(IR_SRC).ok()?, &s.facts.validators))
                        })
                        .flat_map(|(p, ns)| ns.iter().map(move |n| format!("{}::{n}", p.display())))
                        .collect()
                } else {
                    BTreeSet::new()
                };
                (
                    if run {
                        crate::check_norn_ir_validators(&found)
                    } else {
                        Vec::new()
                    },
                    None,
                )
            }
            Guard::Ring0WasmTargets => (
                if global("crates/norn-checker-wasm/moon.yml") {
                    policy::wasm_targets(root)?
                } else {
                    Vec::new()
                },
                None,
            ),
            Guard::DefaultMembers => (
                policy::default_members(inputs.members, inputs.defaults),
                None,
            ),
            Guard::JiffClockBans => (
                if global("clippy.toml") {
                    policy::jiff_bans(root)?
                } else {
                    Vec::new()
                },
                None,
            ),
            Guard::ZenPin => (
                policy::zen_vendor(root, inputs.metadata)?,
                inputs
                    .metadata
                    .is_none()
                    .then_some("resolved zen dependency"),
            ),
            Guard::ZenProvenance => (
                policy::zen_provenance(root, inputs.members, inputs.metadata)?,
                inputs
                    .metadata
                    .is_none()
                    .then_some("resolved zen consumers"),
            ),
            Guard::CiProfile => (
                if global(".config/nextest.toml")
                    || global("crates/norn-skeleton-guard/.config/nextest.toml")
                {
                    policy::ci_profile(root, &guard)?
                } else {
                    Vec::new()
                },
                None,
            ),
            Guard::WorkspacePolicy => (
                policy::guard_workspace(&guard, inputs.members, inputs.metadata)?,
                None,
            ),
            Guard::MachineBoundaries => (policy::machine_boundaries(root), None),
            Guard::Ring0Boundary => {
                let mut out = check_ring0_ui_modules(
                    &cached_ui_modules(root, inputs.summaries).map_err(|e| e.to_string())?,
                );
                out.extend(
                    check_member_source_seam(
                        root,
                        inputs.members,
                        |p| self.selected(p),
                        Some(inputs.summaries),
                    )
                    .map_err(|e| e.to_string())?,
                );
                let skipped = if let Some(m) = inputs.metadata {
                    out.extend(check_ring0_dependencies(m));
                    out.extend(check_ring1_ui_feature_seam(m));
                    None
                } else {
                    Some("resolved dependencies, features and external Cargo targets")
                };
                (out, skipped)
            }
            Guard::Laws => (
                crate::laws::check(root, inputs.summaries, &crate::laws::load())?,
                None,
            ),
            Guard::BaselineShrink => match self.options.base {
                Some(b) => (crate::baseline_shrink::check(root, b)?, None),
                None => (Vec::new(), Some("Git comparison base")),
            },
            Guard::FixtureByteBudget => (
                crate::ci::size_budget::check_directories(root, inputs.files)?,
                None,
            ),
            Guard::DevOnlyImport => (
                crate::dependency_manifest::dev_imports(root, inputs.graph())?,
                None,
            ),
            Guard::DiagnosticRegistry => (crate::diagnostic_registry::check(root)?, None),
            Guard::RouteAuthz => (crate::route_authz::check(root, inputs.graph()), None),
            Guard::SourceComments => (
                crate::comments::check(root, inputs.files, inputs.summaries)?,
                None,
            ),
            Guard::ProductionAst => (
                crate::ast_guards::check_production_ast(root, inputs.summaries, inputs.graph()),
                None,
            ),
            Guard::ActorLinkReadBoundary => (
                crate::soundness_guards::check_actor_link_read_boundary(root, inputs.files)?,
                None,
            ),
            Guard::NoPreconditionErrorCoercion => (
                crate::soundness_guards::check_no_precondition_error_coercion(root)?,
                None,
            ),
            Guard::ObligationsSubtypeWriterMatch => (
                crate::soundness_guards::check_obligations_subtype_writer_match(
                    root,
                    inputs.files,
                )?,
                None,
            ),
            Guard::VerusManifest => (
                crate::soundness_guards::check_verus_manifest(root, inputs.files)?,
                None,
            ),
            Guard::ProofPins => (crate::proofs::check(root)?, None),
            Guard::NoNewPython => (crate::norn_style::check_python(root, inputs.files)?, None),
            Guard::NoNewExampleTests => (
                crate::norn_style::check_example_tests(root, inputs.files, inputs.summaries)?,
                None,
            ),
            Guard::NoNewSuppressions => (
                crate::norn_style::check_suppressions(root, inputs.files, inputs.summaries)?,
                None,
            ),
            Guard::NoNewMatchers => (
                crate::norn_style::check_matchers(root, inputs.files, inputs.summaries)?,
                None,
            ),
            Guard::Assurance => {
                let findings = if root.join("crates/norn-api/Cargo.toml").is_file()
                    || root.join(crate::assurance::CONTRACTS).is_file()
                {
                    crate::assurance::check(root, inputs.graph(), self.options.base)?
                } else {
                    Vec::new()
                };
                (findings, None)
            }
            Guard::ReleaseEvidence => {
                if guard.join("src/release.rs").is_file() {
                    crate::release::check(root)?;
                }
                (Vec::new(), None)
            }
        })
    }
}

pub fn run(root: &Path, options: &Options<'_>) -> Result<GuardReport, String> {
    let started = Instant::now();
    let chosen = if options.only.is_empty() {
        GUARDS.to_vec()
    } else {
        let (mut list, mut seen) = (Vec::new(), BTreeSet::new());
        for &name in options.only.iter().filter(|n| !n.is_empty()) {
            let spec = GUARDS
                .iter()
                .copied()
                .find(|g| g.name == name)
                .ok_or_else(|| format!("unknown guard `{name}`"))?;
            if seen.insert(spec.name) {
                list.push(spec);
            }
        }
        list
    };
    let ws = Workspace {
        root,
        options,
        chosen,
    };
    let (metadata, cargo_fallback) = ws.metadata()?;
    let (members, defaults) = if let Some(meta) = &metadata {
        (policy::members(meta), policy::manifest_members(root)?.1)
    } else if ws.needs(Input::Metadata) {
        policy::manifest_members(root)?
    } else {
        (Members::new(), BTreeSet::new())
    };
    let (summaries, scan) = if ws.needs(Input::FullScan) {
        scan_summaries(root, options.cache, None, options.jobs).map_err(|e| e.to_string())?
    } else {
        (Summaries::new(), ScanStats::default())
    };
    let files = if ws.needs(Input::WorkspaceFiles) {
        policy::list_files(root)?
    } else {
        Vec::new()
    };
    let inputs = Inputs {
        metadata: metadata.as_ref(),
        members: &members,
        defaults: &defaults,
        summaries: &summaries,
        files: &files,
        graph: OnceLock::new(),
    };
    let checks: Vec<CheckResult> = ws
        .chosen
        .iter()
        .map(|&s| ws.check_one(s, &inputs))
        .collect::<Result<_, _>>()?;
    Ok(GuardReport {
        ok: checks.iter().all(|c| c.ok),
        elapsed_ms: started.elapsed().as_millis(),
        total_violations: checks.iter().map(|c| c.violations.len()).sum(),
        scan,
        cargo_fallback,
        checks,
    })
}

#[cfg(test)]
mod tests {
    use super::{GUARDS, Guard, Options, Workspace};
    use crate::Violation;
    use std::path::PathBuf;

    #[test]
    fn assurance_findings_are_not_filtered_to_selected_paths() {
        let selected = PathBuf::from("crates/norn-api");
        let options = Options {
            paths: std::slice::from_ref(&selected),
            ..Options::default()
        };
        let root = PathBuf::from(".");
        let workspace = Workspace {
            root: &root,
            options: &options,
            chosen: Vec::new(),
        };
        let assurance = *GUARDS
            .iter()
            .find(|spec| spec.id == Guard::Assurance)
            .unwrap();
        let local = *GUARDS
            .iter()
            .find(|spec| spec.id == Guard::WorkspacePolicy)
            .unwrap();
        let cross_file = Violation {
            rule: "assurance-domain",
            message: "crates/norn-checker/src/lib.rs: missing link".to_owned(),
        };
        let mut assurance_findings = vec![cross_file.clone()];
        workspace.retain_path_findings(assurance, &mut assurance_findings);
        assert_eq!(assurance_findings, vec![cross_file.clone()]);
        let mut local_findings = vec![cross_file];
        workspace.retain_path_findings(local, &mut local_findings);
        assert_eq!(local_findings, Vec::<Violation>::new());
    }
}
