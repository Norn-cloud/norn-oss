//! Shared workspace guard suite for the command line and integration tests.

mod dispatch;
use dispatch::{check_dependencies, check_soundness_guard, check_zen_guard};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Instant;

use cargo_metadata::{Error, Metadata};
use serde::Serialize;

use crate::ci::cache::{
    ScanStats, Summaries, aggregate_metrics, available_jobs, scan_summaries, workspace_metadata,
};
use crate::ci::source::SourceMetrics;
use crate::config::Config;
use crate::lint_pin::LintPinCheck;
use crate::loc_cap::check_loc_cap_with_limit;
use crate::markdown::{self, MARKDOWN_BASELINE};
use crate::production_ast::ModuleGraph;
use crate::ratchet::check_ratchets;
use crate::ring0_boundary::{
    cached_ui_modules, check_member_source_seam, check_ring0_dependencies, check_ring0_ui_modules,
    check_ring1_ui_feature_seam,
};
use crate::source_guards;
use crate::test_loc::{TEST_LOC_BASELINE, check_test_loc, ts_test_loc};
use crate::workspace_policy::{self as policy, Findings, Members, read};
use crate::{Violation, violation, workspace_files};

const GUARD_DIR: &str = "crates/norn-skeleton-guard";
pub(crate) fn registered(name: &str) -> bool {
    GUARDS.iter().any(|guard| guard.name == name)
}

const IR_SRC: &str = "crates/norn-ir/src";
#[derive(Clone, Copy, PartialEq, Eq)]
enum Input {
    Metadata,
    SourceMetrics,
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

        const GUARDS: &[GuardSpec] = &[
            $(GuardSpec { id: Guard::$id, name: $name, inputs: &[$(Input::$input),*] }),*
        ];
    };
}

guards! {
    SkeletonDependencies, "skeleton-dependencies", Metadata;
    AscentNoClock, "ascent-no-clock", Metadata;
    BoundaryFiles, "boundary-files", Metadata;
    MarkdownBudget, "markdown-budget", WorkspaceFiles;
    NonDocComments, "non-doc-comments", SourceMetrics;
    IrValidators, "ir-validators", FullScan;
    RawJson, "raw-json", SourceMetrics;
    Ring0WasmTargets, "ring0-wasm-targets";
    DefaultMembers, "default-members", Metadata;
    JiffClockBans, "jiff-clock-bans";
    TzdbPin, "tzdb-pin";
    ZenPin, "zen-pin", Metadata;
    ZenProvenance, "zen-provenance", Metadata;
    FrozenAllowlists, "frozen-allowlists";
    CiProfile, "guard-ci-profile";
    WorkspacePolicy, "guard-workspace", Metadata;
    Ring0Io, "ring0-io", Metadata;
    MachineBoundaries, "machine-boundaries";
    Ring0Boundary, "ring0-boundary", Metadata, FullScan;
    Ratchets, "ratchets", SourceMetrics, FullScan;
    LocCap, "loc-cap", SourceMetrics, FullScan;
    TestLoc, "test-loc", SourceMetrics, FullScan;
    LintPin, "lint-pin", SourceMetrics, FullScan;
    Laws, "laws", FullScan;
    Quality, "quality", FullScan, WorkspaceFiles;
    BaselineShrink, "baseline-shrink-only";
    ScriptHygiene, "script-hygiene", WorkspaceFiles;
    RuntimeReachability, "runtime-reachability", FullScan;
    Perf, crate::perf_antipatterns::GUARD, FullScan;
    Money, crate::no_float_money::GUARD, FullScan;
    DeadVariants, crate::dead_enum_variants::GUARD, FullScan;
    ProductionConstructedVariants, crate::constructed_variants::GUARD, FullScan;
    NoStubBoundaryArgs, crate::stub_boundary_args::GUARD, FullScan;
    NoWireUsize, crate::no_wire_usize::GUARD, FullScan;
    FixtureByteBudget, crate::ci::size_budget::FIXTURE_GUARD, WorkspaceFiles;
    JsonKinds, crate::json_kinds::GUARD, WorkspaceFiles;
    ProofHygiene, "proof-hygiene", FullScan, WorkspaceFiles;
    AlchemyOnlyIac, "alchemy-only-iac", WorkspaceFiles;
    DisclosureBoundary, crate::disclosure_boundary::GUARD, FullScan;
    SpecLinks, "spec-links";
    TomlFirst, "toml-first", WorkspaceFiles;
    SharedFixture, crate::shared_fixture::GUARD, FullScan;
    GateFunctionLength, "guard-function-length", FullScan;
    DevOnlyImport, "dev-only-import", FullScan;
    DiagnosticRegistry, "diagnostic-registry", WorkspaceFiles;
    RouteAuthz, "route-authz-coverage", FullScan;
    V2RuntimeReachability, crate::v2_reachability::GUARD, FullScan;
    DatalogLaws, "datalog-laws", FullScan;
    ActorLinkReadBoundary, crate::soundness_guards::ACTOR_LINK_READ_GUARD, WorkspaceFiles;
    NoPreconditionErrorCoercion, crate::soundness_guards::NO_PRECONDITION_COERCION_GUARD;
    ObligationsSubtypeWriterMatch, crate::soundness_guards::OBLIGATIONS_SUBTYPE_GUARD, WorkspaceFiles;
    VerusManifest, crate::soundness_guards::VERUS_MANIFEST_GUARD, WorkspaceFiles;
    ProofPins, crate::proofs::GUARD;
    V2ArtifactParity, crate::v2_artifact_parity::GUARD;
    NoHardcodedLocaleMaps, crate::locale_maps::GUARD, WorkspaceFiles;
    NornStyle, crate::norn_style::GUARD, FullScan;
    HegelOnlyProperties, crate::property_tools::GUARD, WorkspaceFiles;
    RustFormat, crate::rust_format::GUARD;
    TypeScript, crate::typescript::GUARD, WorkspaceFiles;
    TsrsOnly, crate::typescript::tsrs_only::GUARD, WorkspaceFiles;
    TypedInputs, crate::typed_inputs::GUARD, WorkspaceFiles;
    ToolToml, crate::typed_inputs::FILES_GUARD, WorkspaceFiles;
    YamlPolicy, crate::yaml_policy::GUARD, WorkspaceFiles;
}

/// Input and scope for a workspace check.
#[derive(Default)]
pub struct Options<'a> {
    /// Git revision used by the baseline checks.
    pub base: Option<&'a str>,
    /// Optional shared source and metadata cache.
    pub cache: Option<&'a Path>,
    /// Skip Cargo metadata and read the manifests directly.
    pub no_cargo: bool,
    /// Guard names to select, or an empty slice to run every guard.
    pub only: &'a [&'a str],
    /// File or directory paths, relative to the workspace root or absolute.
    pub paths: &'a [PathBuf],
    /// Maximum scan and guard workers.
    pub jobs: Option<usize>,
}

/// Result of an individual guard.
#[derive(Serialize)]
pub struct CheckResult {
    /// Stable command-line guard name.
    pub name: &'static str,
    /// Whether this guard reported any violations.
    pub ok: bool,
    /// Time spent evaluating this guard after the shared scan.
    pub elapsed_ms: u128,
    /// Cargo-dependent checks omitted from this guard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<&'static str>,
    /// Violations in deterministic order.
    pub violations: Vec<Violation>,
}

impl CheckResult {
    fn new(
        name: &'static str,
        skipped: Option<&'static str>,
        started: Instant,
        mut violations: Vec<Violation>,
    ) -> Self {
        violations.sort();
        violations.dedup();
        Self {
            name,
            skipped,
            elapsed_ms: started.elapsed().as_millis(),
            ok: violations.is_empty(),
            violations,
        }
    }
}

/// Result of the selected workspace guards.
#[derive(Serialize)]
pub struct GuardReport {
    /// Whether all executed checks passed.
    pub ok: bool,
    /// Total elapsed milliseconds.
    pub elapsed_ms: u128,
    /// Total violations before truncating terminal output.
    pub total_violations: usize,
    /// Source scan counters.
    pub scan: ScanStats,
    pub examples: std::collections::BTreeMap<String, usize>,
    pub json_kinds: std::collections::BTreeMap<String, usize>,
    /// Explanation for using Cargo-free mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cargo_fallback: Option<String>,
    /// Results in registration order.
    pub checks: Vec<CheckResult>,
}

struct Workspace<'a> {
    root: &'a Path,
    config: &'a Config,
    options: &'a Options<'a>,
    chosen: Vec<GuardSpec>,
}

impl Workspace<'_> {
    /// Start independent work before other guards wait on shared metrics or the module graph.
    fn schedule(&self) -> Vec<(usize, GuardSpec)> {
        let mut queue: Vec<_> = self.chosen.iter().copied().enumerate().collect();
        queue.sort_by_key(|(_, spec)| {
            !matches!(
                spec.id,
                Guard::TypeScript
                    | Guard::RustFormat
                    | Guard::DatalogLaws
                    | Guard::NonDocComments
                    | Guard::Quality
            )
        });
        queue
    }

    fn needs(&self, input: Input) -> bool {
        self.chosen
            .iter()
            .any(|guard| guard.inputs.contains(&input))
    }

    fn selected(&self, path: &Path) -> bool {
        let abs = self.root.join(path);
        self.options.paths.is_empty()
            || self
                .options
                .paths
                .iter()
                .any(|requested| abs.starts_with(self.root.join(requested)))
    }

    fn overlaps(&self, path: &Path) -> bool {
        let abs = self.root.join(path);
        self.selected(path)
            || self
                .options
                .paths
                .iter()
                .any(|requested| self.root.join(requested).starts_with(&abs))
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
            .any(|name| std::env::var(name).is_ok_and(|value| value == "true" || value == "1"));
        match workspace_metadata(self.root, self.options.cache) {
            Ok(metadata) => Ok((Some(metadata), None)),
            Err(Error::Io(err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
                ) && !ci =>
            {
                Ok((None, Some(err.to_string())))
            }
            Err(Error::CargoMetadata { stderr }) if !ci && cargo_disabled(&stderr) => {
                let reason = stderr
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("cargo metadata produced no diagnostics");
                Ok((None, Some(reason.to_owned())))
            }
            Err(Error::NoJson) if !ci => {
                Ok((None, Some("cargo metadata returned no JSON".to_owned())))
            }
            Err(err) => Err(format!("run cargo metadata: {err}")),
        }
    }

    fn sources(&self) -> Result<(Summaries, ScanStats), String> {
        let full = self.needs(Input::FullScan);
        if !self.needs(Input::SourceMetrics) && !full {
            return Ok((Summaries::new(), ScanStats::default()));
        }
        let selected = |path: &Path| self.selected(path);
        let predicate: &dyn Fn(&Path) -> bool = &selected;
        let scope = (!self.options.paths.is_empty() && !full).then_some(predicate);
        scan_summaries(self.root, self.options.cache, scope, self.options.jobs)
            .map_err(|err| err.to_string())
    }

    fn filter(&self, mut violations: Vec<Violation>) -> Vec<Violation> {
        if self.options.paths.is_empty() {
            return violations;
        }
        violations.retain(|entry| {
            let message = entry.message.as_str();
            let before = |separator| message.split_once(separator).map(|(path, _)| path);
            let quoted = || message.split('`').nth(1);
            let path = match entry.rule {
                "script-not-allowed"
                | "script-allowlist-stale"
                | "script-strict-mode"
                | "script-dangerous-bash"
                | "proof-hygiene"
                | "alchemy-only-iac"
                | "non-doc-comment"
                | "raw-json-bytes"
                | "loop-linear-scan"
                | "loop-heavy-work"
                | "loop-sql"
                | "no-float-money"
                | "disclosure-boundary"
                | "no-stub-boundary-args"
                | "no-wire-usize"
                | "fixture-byte-budget"
                | "json-kinds"
                | "actor-link-read-boundary"
                | "no-precondition-error-coercion"
                | "obligations-subtype-writer-match"
                | "verus-manifest"
                | "v2-artifact-parity"
                | "no-hardcoded-locale-maps"
                | "hegel-only-properties"
                | "example-test"
                | "guard-function-length"
                | "rust-format"
                | "typescript"
                | "tsrs-only"
                | "diagnostic-registry"
                | "spec-links"
                | "source-baseline-stale"
                | "inner-level-lowered"
                | "cli-contract"
                | "documentation-path"
                | "markdown-file-type"
                | "markdown-unlisted"
                | "markdown-ceiling"
                | "markdown-ratchet"
                | "route-table-invalid"
                | "route-authz-invalid"
                | "route-effect-invalid"
                | "route-public-unapproved"
                | "route-dispatch-uncovered"
                | "datalog-crate-cycle"
                | "datalog-ring-inversion"
                | "datalog-undeclared-dep"
                | "datalog-sm-unreachable"
                | "datalog-sm-deadlock"
                | "datalog-v2-consumer-matrix"
                | "datalog-shelfware-bypass"
                | "datalog-kernel-record-registry-sync"
                | "datalog-silent-policy-degrade"
                | "datalog-law-violation"
                | "tzdb-bundle-missing"
                | "tzdb-bundle-digest"
                | "tzdb-bundle-format"
                | "tzdb-source-pin"
                | "tzdb-rust-pin" => before(":"),
                "loc-cap-exceeded" | "ratchet-exceeded" => before(" has "),
                "ratchet-stale" => before(" is down to "),
                "ring0-ui-module" | "stale-ring0-ui-baseline" => quoted(),
                _ => None,
            };
            if entry.rule == "route-dispatch-uncovered"
                && self.selected(Path::new(crate::route_authz::TABLE))
            {
                return true;
            }
            if matches!(entry.rule, "norn-ir-validate" | "stale-allowlist") {
                return quoted()
                    .and_then(|item| item.trim_start_matches("pub fn ").split_once("::"))
                    .is_none_or(|(file, _)| self.selected(&Path::new(IR_SRC).join(file)));
            }
            path.is_none_or(|path| {
                self.selected(Path::new(
                    path.split_once(": ").map_or(path, |(file, _)| file),
                ))
            })
        });
        violations
    }

    fn test_loc(&self, metrics: &SourceMetrics) -> Findings {
        let rust = &metrics.rust_test;
        let ts = ts_test_loc(self.root).map_err(|err| err.to_string())?;
        let base = base_test_loc(self.root, self.options.base)?;
        let mut findings = check_test_loc(
            rust,
            &ts,
            &read(&self.root.join(TEST_LOC_BASELINE))?,
            base.as_deref(),
        )
        .map_err(|err| err.to_string())?;
        if !self.options.paths.is_empty() && !self.selected(Path::new(TEST_LOC_BASELINE)) {
            let units = crate::test_loc::selected_units(self.root, |path| self.overlaps(path))
                .map_err(|err| err.to_string())?;
            findings.retain(|finding| {
                units.iter().any(|unit| {
                    finding
                        .message
                        .strip_prefix(unit)
                        .is_some_and(|tail| tail.starts_with(" has "))
                        || finding.message.contains(&format!(".\"{unit}\"`"))
                })
            });
        }
        Ok(findings)
    }

    fn check_ring0_boundary(
        &self,
        inputs: &Inputs<'_>,
        baseline: &str,
    ) -> Result<(Vec<Violation>, Option<&'static str>), String> {
        let found =
            cached_ui_modules(self.root, inputs.summaries).map_err(|err| err.to_string())?;
        let mut out = check_ring0_ui_modules(&found, baseline).map_err(|err| err.to_string())?;
        out.extend(
            check_member_source_seam(
                self.root,
                inputs.members,
                inputs.metadata,
                |path| self.selected(path),
                Some(inputs.summaries),
            )
            .map_err(|err| err.to_string())?,
        );
        let skipped = if let Some(meta) = inputs.metadata {
            out.extend(check_ring0_dependencies(meta));
            out.extend(check_ring1_ui_feature_seam(meta));
            None
        } else {
            Some("resolved dependencies, features and external Cargo targets")
        };
        Ok((out, skipped))
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only source metric guards run in this stage"
    )]
    fn check_source_guard(
        &self,
        id: Guard,
        guard: &Path,
        baseline: &dyn Fn() -> Result<String, String>,
        metrics: &SourceMetrics,
    ) -> Result<Option<Vec<Violation>>, String> {
        let out = match id {
            Guard::NonDocComments if !self.config.limits.allow_non_doc_comments => {
                metrics.rust_comments.clone()
            }
            Guard::RawJson => metrics
                .raw_json_calls
                .iter()
                .map(|call| violation("raw-json-bytes", call.clone()))
                .collect(),
            Guard::Ratchets => {
                check_ratchets(&metrics.ratchets, &baseline()?).map_err(|err| err.to_string())?
            }
            Guard::LocCap => check_loc_cap_with_limit(
                &metrics.non_test,
                &read(&guard.join("loc-baseline.json"))?,
                self.config.limits.max_file_loc,
            )
            .map_err(|err| err.to_string())?,
            Guard::TestLoc => self.test_loc(metrics)?,
            Guard::LintPin => {
                let pin = LintPinCheck::prepare(self.root, &read(&guard.join("lint-pin.json"))?)
                    .map_err(|err| err.to_string())?;
                metrics
                    .finish_lint_pin(pin)
                    .map_err(|err| err.to_string())?
            }
            _ => return Ok(None),
        };
        Ok(Some(out))
    }

    fn check_repo_guard(
        &self,
        id: Guard,
        files: &[workspace_files::Entry],
    ) -> Result<(Vec<Violation>, Option<&'static str>), String> {
        if id == Guard::RustFormat {
            return crate::rust_format::check(
                available_jobs(self.options.jobs),
                self.options.cache,
                self.root,
                self.options.base,
                |path| self.selected(path),
            );
        }
        if id == Guard::TypeScript {
            return crate::typescript::check(self.root, self.options.cache, files);
        }
        if id == Guard::TsrsOnly {
            return Ok((crate::typescript::tsrs_only::check(self.root, files)?, None));
        }
        if id == Guard::YamlPolicy {
            return crate::yaml_policy::check(
                self.root,
                self.options.base,
                self.options.cache,
                files,
            );
        }
        let allowlist = &self.config.script_hygiene.allowlist;
        if id == Guard::ScriptHygiene {
            return Ok((
                crate::script_hygiene::check(self.root, allowlist, files)?,
                None,
            ));
        }
        let Some(base) = self.options.base else {
            return Ok((Vec::new(), Some("Git comparison base")));
        };
        Ok((
            crate::baseline_shrink::check(
                self.root,
                base,
                allowlist,
                &self.config.runtime_reachability.baseline,
                &self.config.production_ast,
            )?,
            None,
        ))
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "dispatches the guards selected by the cached stage"
    )]
    fn check_cached(&self, guard: GuardSpec, inputs: &Inputs<'_>) -> Findings {
        match guard.id {
            Guard::IrValidators if self.overlaps(Path::new(IR_SRC)) => {
                let found = inputs
                    .summaries
                    .iter()
                    .filter_map(|(path, summary)| {
                        Some((path.strip_prefix(IR_SRC).ok()?, &summary.facts.validators))
                    })
                    .flat_map(|(path, names)| {
                        names
                            .iter()
                            .map(move |name| format!("{}::{name}", path.display()))
                    })
                    .collect();
                Ok(crate::check_norn_ir_validators(&found))
            }
            Guard::IrValidators => Ok(Vec::new()),
            Guard::Laws => crate::laws::check(self.root, inputs.summaries, &crate::laws::load()),
            Guard::DevOnlyImport => {
                crate::dependency_manifest::dev_imports(self.root, inputs.graph())
            }
            Guard::GateFunctionLength => Ok(crate::ci::lint::gate_lengths(inputs.summaries)),
            Guard::Quality => {
                let mut out = crate::quality::check(self.root, inputs.graph())?;
                let mut audit = crate::examples::check(self.root, inputs.files)?;
                out.append(&mut audit.findings);
                if inputs.examples.set(audit).is_err() {
                    return Err("duplicate test audit".into());
                }
                Ok(out)
            }
            Guard::RuntimeReachability => crate::runtime_reachability::check(
                self.root,
                &self.config.runtime_reachability.baseline,
                inputs.graph(),
            ),
            Guard::ProofHygiene => workspace_files::proof(self.root, inputs.files, inputs.graph()),
            Guard::AlchemyOnlyIac => workspace_files::alchemy(self.root, inputs.files),
            Guard::SpecLinks => crate::specs::spec_links(self.root),
            Guard::RouteAuthz => Ok(crate::route_authz::check(self.root, inputs.graph())),
            Guard::V2RuntimeReachability => Ok(crate::v2_reachability::check(inputs.graph())),
            Guard::TomlFirst => workspace_files::toml_first(self.root, inputs.files),
            Guard::ProductionConstructedVariants => {
                Ok(crate::constructed_variants::check(inputs.graph()))
            }
            Guard::Perf
            | Guard::Money
            | Guard::DeadVariants
            | Guard::DisclosureBoundary
            | Guard::NoStubBoundaryArgs
            | Guard::NoWireUsize => inputs
                .production_checks
                .get_or_init(|| {
                    let names: Vec<_> = self.chosen.iter().map(|spec| spec.name).collect();
                    source_guards::check(
                        self.root,
                        &self.config.production_ast,
                        &names,
                        inputs.graph(),
                    )
                })
                .as_ref()
                .map_err(Clone::clone)?
                .get(guard.name)
                .cloned()
                .ok_or_else(|| format!("missing source check for {}", guard.name)),
            _ => Err(format!("{} is outside the cached guard stage", guard.name)),
        }
    }

    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "only layout guards run in this helper"
    )]
    fn check_layout_guard(
        &self,
        id: Guard,
        guard: &Path,
        inputs: &Inputs<'_>,
    ) -> Result<Vec<Violation>, String> {
        match id {
            Guard::WorkspacePolicy => {
                policy::guard_workspace(guard, inputs.members, inputs.metadata)
            }
            Guard::MachineBoundaries => Ok(policy::machine_boundaries(self.root)),
            Guard::DatalogLaws => crate::datalog_laws::check(
                self.root,
                inputs.graph(),
                inputs.summaries,
                &crate::laws::load(),
            ),
            _ => Ok(Vec::new()),
        }
    }

    fn check_typed(&self, id: Guard, files: &[workspace_files::Entry]) -> Findings {
        if id == Guard::ToolToml {
            return Ok(crate::typed_inputs::tool_files(self.root, files));
        }
        crate::typed_inputs::check(self.root, files, self.options.cache, self.options.jobs)
    }

    fn check(&self, spec: GuardSpec, inputs: &Inputs<'_>) -> Result<CheckResult, String> {
        let started = Instant::now();
        let root = self.root;
        let guard = root.join(GUARD_DIR);
        let baseline = || read(&guard.join("baseline.json"));
        let mut skipped = None;
        let mut record = |(findings, reason)| {
            skipped = reason;
            findings
        };
        let findings = if spec.inputs.contains(&Input::SourceMetrics)
            && let Some(out) =
                self.check_source_guard(spec.id, &guard, &baseline, inputs.metrics(root)?)?
        {
            out
        } else {
            self.dispatch_guard(spec, inputs, &guard, &baseline, &mut record)?
        };
        let violations = self.filter(findings);
        Ok(CheckResult::new(spec.name, skipped, started, violations))
    }

    fn dispatch_guard(
        &self,
        spec: GuardSpec,
        inputs: &Inputs<'_>,
        guard: &Path,
        baseline: &dyn Fn() -> Result<String, String>,
        record: &mut dyn FnMut((Vec<Violation>, Option<&'static str>)) -> Vec<Violation>,
    ) -> Findings {
        let root = self.root;
        let selected = |path: &Path| self.selected(path);
        let global = |path: &str| selected(Path::new(path));
        Ok(match spec.id {
            Guard::ScriptHygiene
            | Guard::BaselineShrink
            | Guard::RustFormat
            | Guard::TypeScript
            | Guard::TsrsOnly
            | Guard::YamlPolicy => record(self.check_repo_guard(spec.id, inputs.files)?),
            Guard::SkeletonDependencies | Guard::AscentNoClock | Guard::Ring0Io => {
                record(check_dependencies(spec.id, inputs.metadata, root)?)
            }
            Guard::BoundaryFiles => policy::check_member_layout(root, inputs.members, selected),
            Guard::NornStyle => self.check_style(inputs.summaries)?,
            Guard::MarkdownBudget => self.check_markdown_budget(inputs.files)?,
            Guard::SharedFixture => crate::shared_fixture::check(root, inputs.summaries)?,
            Guard::DiagnosticRegistry => crate::diagnostic_registry::check(root)?,
            Guard::Ring0WasmTargets if global("crates/norn-checker-wasm/moon.yml") => {
                policy::wasm_targets(root)?
            }
            Guard::DefaultMembers => policy::default_members(inputs.members, inputs.defaults),
            Guard::JiffClockBans if global("clippy.toml") => policy::jiff_bans(root)?,
            Guard::TzdbPin
                if ["vendor", "crates"]
                    .iter()
                    .any(|dir| self.overlaps(Path::new(dir))) =>
            {
                crate::tzdb_pin::check_tzdb_bundles(root)
            }
            Guard::ZenPin | Guard::ZenProvenance => record(check_zen_guard(spec.id, root, inputs)?),
            Guard::FrozenAllowlists => policy::allowlists(&baseline()?)?,
            Guard::CiProfile
                if global(".config/nextest.toml")
                    || global("crates/norn-skeleton-guard/.config/nextest.toml") =>
            {
                policy::ci_profile(root, guard)?
            }
            Guard::WorkspacePolicy | Guard::MachineBoundaries | Guard::DatalogLaws => {
                self.check_layout_guard(spec.id, guard, inputs)?
            }
            Guard::ActorLinkReadBoundary
            | Guard::NoPreconditionErrorCoercion
            | Guard::ObligationsSubtypeWriterMatch
            | Guard::VerusManifest
            | Guard::V2ArtifactParity
            | Guard::NoHardcodedLocaleMaps
            | Guard::HegelOnlyProperties
            | Guard::ProofPins => check_soundness_guard(spec.id, root, inputs.files)?,
            Guard::FixtureByteBudget => {
                crate::ci::size_budget::check_directories(root, inputs.files)?
            }
            Guard::TypedInputs | Guard::ToolToml => self.check_typed(spec.id, inputs.files)?,
            Guard::JsonKinds => self.check_json(inputs)?,
            Guard::Laws
            | Guard::DevOnlyImport
            | Guard::GateFunctionLength
            | Guard::IrValidators
            | Guard::Quality
            | Guard::RuntimeReachability
            | Guard::ProofHygiene
            | Guard::AlchemyOnlyIac
            | Guard::Perf
            | Guard::Money
            | Guard::DeadVariants
            | Guard::ProductionConstructedVariants
            | Guard::NoStubBoundaryArgs
            | Guard::NoWireUsize
            | Guard::DisclosureBoundary
            | Guard::SpecLinks
            | Guard::RouteAuthz
            | Guard::V2RuntimeReachability
            | Guard::TomlFirst => self.check_cached(spec, inputs)?,
            Guard::Ring0Boundary => record(self.check_ring0_boundary(inputs, &baseline()?)?),
            Guard::NonDocComments
            | Guard::Ring0WasmTargets
            | Guard::JiffClockBans
            | Guard::TzdbPin
            | Guard::CiProfile => Vec::new(),
            Guard::RawJson | Guard::Ratchets | Guard::LocCap | Guard::TestLoc | Guard::LintPin => {
                return Err(format!("missing inputs for {}", spec.name));
            }
        })
    }

    fn check_style(&self, summaries: &Summaries) -> Findings {
        let mut findings =
            crate::norn_style::check(self.root, GUARDS.iter().map(|guard| guard.name))?;
        for (path, summary) in summaries {
            if self.selected(path) {
                findings.extend(
                    summary
                        .facts
                        .lint
                        .iter()
                        .map(|hit| hit.violation(path))
                        .filter(|finding| {
                            finding.rule != "guard-function-length"
                                && !crate::ci::lint::is_advisory(finding)
                        }),
                );
            }
        }
        Ok(findings)
    }

    fn check_json(&self, inputs: &Inputs<'_>) -> Findings {
        let report = crate::json_kinds::check(
            self.root,
            self.options.cache,
            self.options.jobs,
            inputs.files,
        )?;
        if inputs.json_kinds.set(report.counts).is_err() {
            return Err("duplicate JSON classification".into());
        }
        Ok(report.findings)
    }

    fn check_markdown_budget(
        &self,
        files: &[crate::workspace_files::Entry],
    ) -> Result<Vec<Violation>, String> {
        if self.root.join(GUARD_DIR).join("src/release.rs").is_file() {
            crate::release::check(self.root)?;
        }
        crate::baseline_shrink::frozen_lines(self.root, self.options.base, "release/examples.rs")?;
        markdown::check_files(
            self.root,
            &read(&self.root.join(MARKDOWN_BASELINE))?,
            self.options.base.is_some(),
            files,
        )
        .map_err(|err| err.to_string())
    }
}

fn cargo_disabled(stderr: &str) -> bool {
    let stderr = stderr.to_ascii_lowercase();
    stderr.trim().is_empty()
        || [
            "permission denied",
            "operation not permitted",
            "disabled",
            "cargo: not found",
            "cargo: command not found",
            "no default toolchain",
            "toolchain is not installed",
            "no override and no default is set",
        ]
        .iter()
        .any(|message| stderr.contains(message))
}

struct Inputs<'a> {
    metadata: Option<&'a Metadata>,
    examples: OnceLock<crate::examples::Audit>,
    json_kinds: OnceLock<std::collections::BTreeMap<String, usize>>,
    metrics: OnceLock<Result<SourceMetrics, String>>,
    members: &'a Members,
    defaults: &'a BTreeSet<String>,
    summaries: &'a Summaries,
    production_checks: OnceLock<Result<source_guards::Checks, String>>,
    graph: OnceLock<ModuleGraph<'a>>,
    files: &'a [workspace_files::Entry],
}

impl<'a> Inputs<'a> {
    fn metrics(&self, root: &Path) -> Result<&SourceMetrics, String> {
        self.metrics
            .get_or_init(|| aggregate_metrics(root, self.summaries).map_err(|err| err.to_string()))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn graph(&self) -> &ModuleGraph<'a> {
        self.graph.get_or_init(|| ModuleGraph::new(self.summaries))
    }
}

struct WorkspaceMetadata {
    cargo: Option<Metadata>,
    fallback: Option<String>,
    members: Members,
    defaults: BTreeSet<String>,
}

impl WorkspaceMetadata {
    fn load(workspace: &Workspace<'_>) -> Result<Self, String> {
        let (cargo, fallback) = workspace.metadata()?;
        let (members, defaults) = if let Some(metadata) = &cargo {
            let defaults = metadata
                .workspace_default_members
                .iter()
                .map(|id| metadata[id].name.to_string())
                .collect();
            (policy::members(metadata), defaults)
        } else if fallback.is_some() {
            policy::manifest_members(workspace.root)?
        } else {
            (Members::new(), BTreeSet::new())
        };
        Ok(Self {
            cargo,
            fallback,
            members,
            defaults,
        })
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "reads the trusted base revision's test LOC baseline"
)]
fn base_test_loc(root: &Path, base: Option<&str>) -> Result<Option<String>, String> {
    let Some(base) = base else {
        return Ok(None);
    };
    let output = Command::new("git")
        .current_dir(root)
        .args(["show", &format!("{base}:{TEST_LOC_BASELINE}")])
        .output()
        .map_err(|err| format!("read {base}:{TEST_LOC_BASELINE}: {err}"))?;
    if output.status.success() {
        String::from_utf8(output.stdout)
            .map(Some)
            .map_err(|err| err.to_string())
    } else {
        Ok(Some(
            serde_json::json!({ "rust": {}, "ts": {} }).to_string(),
        ))
    }
}

fn join<T>(
    task: std::thread::ScopedJoinHandle<'_, Result<T, String>>,
    name: &str,
) -> Result<T, String> {
    task.join()
        .map_err(|_panic| format!("{name} thread panicked"))?
}

/// Run the selected guards concurrently and return them in registration order.
pub fn run(root: &Path, config: &Config, options: &Options<'_>) -> Result<GuardReport, String> {
    let started = Instant::now();
    for name in options.only {
        if !GUARDS.iter().any(|spec| spec.name == *name) {
            return Err(format!(
                "unknown guard {name}; choose from {}",
                GUARDS
                    .iter()
                    .map(|spec| spec.name)
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }
    }
    let chosen = GUARDS
        .iter()
        .copied()
        .filter(|spec| options.only.is_empty() || options.only.contains(&spec.name))
        .collect();
    let workspace = Workspace {
        root,
        config,
        options,
        chosen,
    };
    std::thread::scope(|scope| {
        let metadata_task = scope.spawn(|| WorkspaceMetadata::load(&workspace));
        let inventory_task = scope.spawn(|| {
            if workspace.needs(Input::WorkspaceFiles) {
                workspace_files::list(root)
            } else {
                Ok(Vec::new())
            }
        });
        let (summaries, scan) = workspace.sources()?;
        let metadata = join(metadata_task, "metadata")?;
        let files = join(inventory_task, "workspace files")?;
        let inputs = Inputs {
            metadata: metadata.cargo.as_ref(),
            examples: OnceLock::new(),
            json_kinds: OnceLock::new(),
            metrics: OnceLock::new(),
            members: &metadata.members,
            defaults: &metadata.defaults,
            summaries: &summaries,
            production_checks: OnceLock::new(),
            graph: OnceLock::new(),
            files: &files,
        };
        let workers = available_jobs(options.jobs).min(workspace.chosen.len().max(1));
        let queue = workspace.schedule();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let mut checks = std::thread::scope(|scope| {
            let tasks: Vec<_> = (0..workers)
                .map(|_| {
                    scope.spawn(|| {
                        let mut checks = Vec::new();
                        loop {
                            let position = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let Some(&(index, spec)) = queue.get(position) else {
                                break;
                            };
                            let report = workspace
                                .check(spec, &inputs)
                                .map_err(|err| format!("{}: {err}", spec.name))?;
                            checks.push((index, report));
                        }
                        Ok(checks)
                    })
                })
                .collect();
            let mut checks = Vec::new();
            for task in tasks {
                checks.extend(join(task, "guard")?);
            }
            Ok::<_, String>(checks)
        })?;
        checks.sort_unstable_by_key(|(index, _)| *index);
        let checks: Vec<_> = checks.into_iter().map(|(_, check)| check).collect();
        let total_violations = checks.iter().fold(0_usize, |sum, check| {
            sum.saturating_add(check.violations.len())
        });
        Ok(GuardReport {
            ok: total_violations == 0,
            elapsed_ms: started.elapsed().as_millis(),
            total_violations,
            scan,
            examples: inputs.examples.into_inner().unwrap_or_default().counts,
            json_kinds: inputs.json_kinds.into_inner().unwrap_or_default(),
            cargo_fallback: metadata.fallback,
            checks,
        })
    })
}
