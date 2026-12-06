//! Shared workspace guard suite for the command line and integration tests.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use cargo_metadata::{Error, Metadata};
use serde::Serialize;

use crate::ci::cache::{ScanStats, scan_scoped_metrics, workspace_metadata};
use crate::ci::source::SourceMetrics;
use crate::config::Config;
use crate::lint_pin::LintPinCheck;
use crate::loc_cap::check_loc_cap_with_limit;
use crate::markdown::{MARKDOWN_BASELINE, check_markdown_docs};
use crate::ratchet::check_ratchets;
use crate::ring0_boundary::{
    check_member_source_seam, check_ring0_dependencies, check_ring0_ui_modules,
    check_ring1_ui_feature_seam, ring0_ui_modules,
};
use crate::source_guards;
use crate::test_loc::{TEST_LOC_BASELINE, check_test_loc, ts_test_loc};
use crate::workspace_policy::{self as policy, Findings, Members, read};
use crate::{Violation, violation};

const GUARD_DIR: &str = "crates/norn-skeleton-guard";
const IR_SRC: &str = "crates/norn-ir/src";
const GUARDS: [&str; 31] = [
    "skeleton-dependencies",
    "ascent-no-clock",
    "boundary-files",
    "markdown-budget",
    "non-doc-comments",
    "ir-validators",
    "raw-json",
    "ring0-wasm-targets",
    "default-members",
    "jiff-clock-bans",
    "tzdb-pin",
    "zen-pin",
    "zen-provenance",
    "frozen-allowlists",
    "guard-ci-profile",
    "guard-workspace",
    "ring0-io",
    "machine-boundaries",
    "ring0-boundary",
    "ratchets",
    "loc-cap",
    "test-loc",
    "lint-pin",
    "laws",
    "quality",
    "baseline-shrink-only",
    "script-hygiene",
    "runtime-reachability",
    crate::perf_antipatterns::GUARD,
    crate::no_float_money::GUARD,
    crate::dead_enum_variants::GUARD,
];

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
}

/// Result of an individual guard.
#[derive(Serialize)]
pub struct CheckResult {
    /// Stable command-line guard name.
    pub name: &'static str,
    /// Whether this guard reported any violations.
    pub ok: bool,
    /// Cargo-dependent checks omitted from this guard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<&'static str>,
    /// Violations in deterministic order.
    pub violations: Vec<Violation>,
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
    chosen: Vec<&'static str>,
}

impl Workspace<'_> {
    fn has(&self, names: &[&str]) -> bool {
        names.iter().any(|name| self.chosen.contains(name))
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
        if !self.has(&[
            "skeleton-dependencies",
            "ascent-no-clock",
            "boundary-files",
            "default-members",
            "zen-pin",
            "zen-provenance",
            "guard-workspace",
            "ring0-io",
            "ring0-boundary",
        ]) {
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

    fn metrics(&self) -> Result<(Option<SourceMetrics>, ScanStats), String> {
        if !self.has(&[
            "non-doc-comments",
            "loc-cap",
            "raw-json",
            "ratchets",
            "test-loc",
            "lint-pin",
        ]) {
            return Ok((None, ScanStats::default()));
        }
        let selected = |path: &Path| self.selected(path);
        let pred: &dyn Fn(&Path) -> bool = &selected;
        let scope = (!self.options.paths.is_empty()
            && !self.has(&["loc-cap", "ratchets", "test-loc", "lint-pin"]))
        .then_some(pred);
        let (metrics, scan) = scan_scoped_metrics(self.root, self.options.cache, scope)
            .map_err(|err| err.to_string())?;
        Ok((Some(metrics), scan))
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
                | "non-doc-comment"
                | "raw-json-bytes"
                | "loop-linear-scan"
                | "loop-heavy-work"
                | "loop-sql"
                | "no-float-money"
                | "source-baseline-stale"
                | "inner-level-lowered"
                | "markdown-file-type"
                | "markdown-unlisted"
                | "markdown-ceiling"
                | "markdown-ratchet"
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
        let found = ring0_ui_modules(self.root).map_err(|err| err.to_string())?;
        let mut out = check_ring0_ui_modules(&found, baseline).map_err(|err| err.to_string())?;
        out.extend(
            check_member_source_seam(self.root, inputs.members, inputs.metadata, |path| {
                self.selected(path)
            })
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

    fn check_source_guard(
        &self,
        name: &'static str,
        guard: &Path,
        baseline: &dyn Fn() -> Result<String, String>,
        metrics: &SourceMetrics,
    ) -> Result<Option<Vec<Violation>>, String> {
        let out = match name {
            "non-doc-comments" if !self.config.limits.allow_non_doc_comments => {
                metrics.rust_comments.clone()
            }
            "raw-json" => metrics
                .raw_json_calls
                .iter()
                .map(|call| violation("raw-json-bytes", call.clone()))
                .collect(),
            "ratchets" => {
                check_ratchets(&metrics.ratchets, &baseline()?).map_err(|err| err.to_string())?
            }
            "loc-cap" => check_loc_cap_with_limit(
                &metrics.non_test,
                &read(&guard.join("loc-baseline.json"))?,
                self.config.limits.max_file_loc,
            )
            .map_err(|err| err.to_string())?,
            "test-loc" => self.test_loc(metrics)?,
            "lint-pin" => {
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

    fn check_scripts(&self, name: &str) -> Result<(Vec<Violation>, Option<&'static str>), String> {
        let allowlist = &self.config.script_hygiene.allowlist;
        if name == "script-hygiene" {
            return Ok((crate::script_hygiene::check(self.root, allowlist)?, None));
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

    fn check(&self, name: &'static str, inputs: &Inputs<'_>) -> Result<CheckResult, String> {
        let root = self.root;
        let guard = root.join(GUARD_DIR);
        let baseline = || read(&guard.join("baseline.json"));
        let selected = |path: &Path| self.selected(path);
        let metadata = inputs.metadata;
        let global = |path: &str| selected(Path::new(path));
        let mut skipped = None;
        let findings = if let Some(metrics) = inputs.metrics
            && let Some(out) = self.check_source_guard(name, &guard, &baseline, metrics)?
        {
            out
        } else {
            match name {
                "script-hygiene" | "baseline-shrink-only" => {
                    let (out, skip) = self.check_scripts(name)?;
                    skipped = skip;
                    out
                }
                "skeleton-dependencies" | "ascent-no-clock" | "ring0-io" => {
                    let (out, skip) = check_dependencies(name, metadata)?;
                    skipped = skip;
                    out
                }
                "boundary-files" => policy::check_member_layout(root, inputs.members, selected),
                "markdown-budget" => check_markdown_docs(
                    root,
                    &read(&root.join(MARKDOWN_BASELINE))?,
                    self.options.base.is_some(),
                )
                .map_err(|err| err.to_string())?,
                "ir-validators" if self.overlaps(Path::new(IR_SRC)) => {
                    let found = crate::pub_validate_fns(&root.join(IR_SRC))
                        .map_err(|err| err.to_string())?;
                    crate::check_norn_ir_validators(&found)
                }
                "ring0-wasm-targets" if global("crates/norn-checker-wasm/moon.yml") => {
                    policy::wasm_targets(root)?
                }
                "default-members" => policy::default_members(inputs.members, inputs.defaults),
                "jiff-clock-bans" if global("clippy.toml") => policy::jiff_bans(root)?,
                "tzdb-pin"
                    if ["vendor", "crates"]
                        .iter()
                        .any(|dir| self.overlaps(Path::new(dir))) =>
                {
                    crate::tzdb_pin::check_tzdb_bundles(root)
                }
                "zen-pin" => {
                    if metadata.is_none() {
                        skipped = Some("resolved zen dependency");
                    }
                    policy::zen_vendor(root, metadata)?
                }
                "zen-provenance" => {
                    if metadata.is_none() {
                        skipped = Some("resolved zen consumers");
                    }
                    policy::zen_provenance(root, inputs.members, metadata)?
                }
                "frozen-allowlists" => policy::allowlists(&baseline()?)?,
                "guard-ci-profile"
                    if global(".config/nextest.toml")
                        || global("crates/norn-skeleton-guard/.config/nextest.toml") =>
                {
                    policy::ci_profile(root, &guard)?
                }
                "guard-workspace" => policy::guard_workspace(&guard, inputs.members, metadata)?,
                "laws" => crate::laws::check(root)?,
                name if inputs.production_checks.contains_key(name) => inputs
                    .production_checks
                    .get(name)
                    .cloned()
                    .unwrap_or_default(),
                "quality" => crate::quality::check(root)?,
                "runtime-reachability" => crate::runtime_reachability::check(
                    root,
                    &self.config.runtime_reachability.baseline,
                )?,
                "machine-boundaries" => policy::machine_boundaries(root, selected)?,
                "ring0-boundary" => {
                    let (out, skip) = self.check_ring0_boundary(inputs, &baseline()?)?;
                    skipped = skip;
                    out
                }
                "non-doc-comments" | "ir-validators" | "ring0-wasm-targets" | "jiff-clock-bans"
                | "tzdb-pin" | "guard-ci-profile" => Vec::new(),
                _ => return Err(format!("unknown guard {name}")),
            }
        };
        let mut violations = self.filter(findings);
        violations.sort();
        violations.dedup();
        Ok(CheckResult {
            name,
            ok: violations.is_empty(),
            skipped,
            violations,
        })
    }
}

fn check_dependencies(
    name: &str,
    metadata: Option<&Metadata>,
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    let Some(metadata) = metadata else {
        return Ok((Vec::new(), Some("resolved dependency graph")));
    };
    let findings = match name {
        "skeleton-dependencies" => crate::check_dependencies(metadata),
        "ascent-no-clock" => crate::ascent::check(metadata),
        "ring0-io" => policy::ring0_io(metadata)?,
        _ => return Err(format!("unknown dependency guard {name}")),
    };
    Ok((findings, None))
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
    metrics: Option<&'a SourceMetrics>,
    members: &'a Members,
    defaults: &'a BTreeSet<String>,
    production_checks: &'a source_guards::Checks,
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
        if !GUARDS.contains(name) {
            return Err(format!(
                "unknown guard {name}; choose from {}",
                GUARDS.join(",")
            ));
        }
    }
    let chosen = GUARDS
        .into_iter()
        .filter(|name| options.only.is_empty() || options.only.contains(name))
        .collect();
    let workspace = Workspace {
        root,
        config,
        options,
        chosen,
    };
    std::thread::scope(|scope| {
        let metadata_task = scope.spawn(|| workspace.metadata());
        let production_task =
            scope.spawn(|| source_guards::check(root, &config.production_ast, &workspace.chosen));
        let metrics_task = scope.spawn(|| workspace.metrics());
        let (metadata, cargo_fallback) = join(metadata_task, "metadata")?;
        let (metrics, scan) = join(metrics_task, "source scan")?;
        let (members, defaults) = if let Some(meta) = &metadata {
            let members = policy::members(meta);
            let defaults = meta
                .workspace_default_members
                .iter()
                .map(|id| meta[id].name.to_string())
                .collect();
            (members, defaults)
        } else if cargo_fallback.is_some() {
            policy::manifest_members(root)?
        } else {
            (Members::new(), BTreeSet::new())
        };
        let production_checks = join(production_task, "production AST scan")?;
        let inputs = Inputs {
            metadata: metadata.as_ref(),
            metrics: metrics.as_ref(),
            members: &members,
            defaults: &defaults,
            production_checks: &production_checks,
        };
        let checks = std::thread::scope(|scope| {
            let workspace = &workspace;
            let inputs = &inputs;
            #[allow(
                clippy::needless_collect,
                reason = "spawn all guard threads before joining"
            )]
            let tasks: Vec<_> = workspace
                .chosen
                .iter()
                .map(|&name| (name, scope.spawn(move || workspace.check(name, inputs))))
                .collect();
            tasks
                .into_iter()
                .map(|(name, task)| join(task, name).map_err(|err| format!("{name}: {err}")))
                .collect::<Result<Vec<_>, _>>()
        })?;
        let total_violations = checks.iter().fold(0_usize, |sum, check| {
            sum.saturating_add(check.violations.len())
        });
        Ok(GuardReport {
            ok: total_violations == 0,
            elapsed_ms: started.elapsed().as_millis(),
            total_violations,
            scan,
            cargo_fallback,
            checks,
        })
    })
}
