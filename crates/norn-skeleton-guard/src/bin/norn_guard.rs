//! Standalone `norn-guard` CLI with a worktree-shared content-addressed cache.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use cargo_metadata::{Metadata, MetadataCommand};
use clap::{Args, Parser, Subcommand};
use norn_skeleton_guard::ci::cache::{ScanStats, resolve_cache_dir, scan_workspace_metrics};
use norn_skeleton_guard::config::Config;
use norn_skeleton_guard::loc_cap::check_loc_cap_with_limit;
use norn_skeleton_guard::markdown::{MARKDOWN_BASELINE, check_markdown_docs};
use norn_skeleton_guard::ratchet::check_ratchets;
use norn_skeleton_guard::report::{Options, Report, Sections};
use norn_skeleton_guard::ring0_boundary::{
    check_ring0_dependencies, check_ring0_ui_modules, check_ring1_ui_feature_seam,
    check_ring1_ui_source_seam, ring0_ui_modules,
};
use norn_skeleton_guard::test_loc::{TEST_LOC_BASELINE, check_test_loc, ts_test_loc};
use norn_skeleton_guard::{
    Violation, ZenPin, check_dependencies, check_ring0_io_free, check_zen_lock, check_zen_packages,
    check_zen_vendor,
};
use serde::Serialize;

const GUARD_REL: &str = "crates/norn-skeleton-guard";

#[derive(Parser)]
#[command(
    name = "norn-guard",
    about = "Fast workspace architecture and quality guard with worktree-shared caching"
)]
struct Cli {
    /// Override the optional workspace norn-guard.toml file.
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: CliCommand,
}

#[derive(Subcommand)]
enum CliCommand {
    /// Run the core workspace guards.
    Check(CheckArgs),
    /// Report duplicate functions, complexity, workspace shape, and test paradigms.
    Report(ReportArgs),
}

#[derive(Args)]
struct CheckArgs {
    #[command(flatten)]
    workspace: WorkspaceArgs,
    /// Base git ref for shrink-only and ratchet checks (defaults to `NORN_CI_BASE` when set).
    #[arg(long)]
    base: Option<String>,
    /// Override the content-addressed cache directory.
    #[arg(long)]
    cache_dir: Option<PathBuf>,
}

#[derive(Args)]
struct WorkspaceArgs {
    /// Workspace root directory (auto-detected from current directory when omitted).
    #[arg(long)]
    root: Option<PathBuf>,
    /// Emit structured JSON report to stdout.
    #[arg(long)]
    json: bool,
    /// Disable the worktree-shared content-addressed cache.
    #[arg(long)]
    no_cache: bool,
}

#[derive(Args)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each report selector is an independent CLI flag"
)]
#[command(
    after_help = "All reports run when no section is selected. Exit status is advisory by default."
)]
struct ReportArgs {
    #[command(flatten)]
    workspace: WorkspaceArgs,
    /// Find duplicate production functions.
    #[arg(long)]
    clones: bool,
    /// Report function complexity and source limits.
    #[arg(long)]
    complexity: bool,
    /// Show first-party crate and workspace size.
    #[arg(long)]
    shape: bool,
    /// Audit test functions for structured paradigms.
    #[arg(long)]
    tests: bool,
    /// Use LCOV line coverage to calculate CRAP scores.
    #[arg(long, value_name = "PATH")]
    lcov: Option<PathBuf>,
    /// Fail when any selected report finds a violation.
    #[arg(long)]
    strict: bool,
    /// Base Git ref for the test ratchet (defaults to `NORN_CI_BASE` or `HEAD`).
    #[arg(long, value_name = "REF")]
    base: Option<String>,
}

#[derive(Serialize)]
struct CheckResult {
    name: &'static str,
    ok: bool,
    violations: Vec<Violation>,
}

#[derive(Serialize)]
struct GuardReport {
    ok: bool,
    elapsed_ms: u128,
    total_violations: usize,
    scan: ScanStats,
    checks: Vec<CheckResult>,
}

fn find_workspace_root(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(root) = explicit {
        return root
            .canonicalize()
            .map_err(|err| format!("resolve --root {}: {err}", root.display()));
    }
    let cwd = std::env::current_dir().map_err(|err| format!("read current_dir: {err}"))?;
    let mut cursor = cwd.as_path();
    loop {
        if cursor.join("Cargo.toml").is_file() && cursor.join("crates").is_dir() {
            return Ok(cursor.to_path_buf());
        }
        let Some(parent) = cursor.parent() else {
            return Ok(cwd);
        };
        cursor = parent;
    }
}

fn read_text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|err| format!("read {}: {err}", path.display()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "workspace guard reads the trusted base ref baseline with git"
)]
fn base_test_loc_baseline(root: &Path, base: Option<&str>) -> Result<Option<String>, String> {
    let Some(base) = base else {
        return Ok(None);
    };
    let output = Command::new("git")
        .current_dir(root)
        .args(["show", &format!("{base}:{TEST_LOC_BASELINE}")])
        .output()
        .map_err(|err| format!("run git show for {base}: {err}"))?;
    if output.status.success() {
        let text = String::from_utf8(output.stdout)
            .map_err(|err| format!("decode {base}:{TEST_LOC_BASELINE}: {err}"))?;
        Ok(Some(text))
    } else {
        Ok(Some(
            serde_json::json!({ "rust": {}, "ts": {} }).to_string(),
        ))
    }
}

fn check_ring0_and_skeleton(
    metadata: &Metadata,
    ring0_ui_found: &std::collections::BTreeSet<String>,
    baseline_json: &str,
) -> Result<Vec<Violation>, String> {
    let mut violations = check_dependencies(metadata);
    violations.extend(check_ring0_dependencies(metadata));
    violations.extend(check_ring0_io_free(metadata));
    violations.extend(
        check_ring0_ui_modules(ring0_ui_found, baseline_json)
            .map_err(|err| format!("check ring0 ui modules: {err}"))?,
    );
    violations.extend(check_ring1_ui_feature_seam(metadata));
    violations.extend(
        check_ring1_ui_source_seam(metadata)
            .map_err(|err| format!("check ring1 ui source seam: {err}"))?,
    );
    violations.sort();
    violations.dedup();
    Ok(violations)
}

fn check_zen(root: &Path, metadata: &Metadata) -> Result<Vec<Violation>, String> {
    let pin = ZenPin::checked_in().map_err(|err| format!("parse zen-pin.json: {err}"))?;
    let lock_text = read_text(&root.join("Cargo.lock"))?;
    let mut violations = check_zen_lock(&lock_text, &pin)
        .map_err(|err| format!("check Cargo.lock zen pin: {err}"))?;
    violations.extend(check_zen_vendor(root, &pin));
    violations.extend(check_zen_packages(metadata, &pin));
    violations.sort();
    violations.dedup();
    Ok(violations)
}

fn push_check(checks: &mut Vec<CheckResult>, name: &'static str, violations: Vec<Violation>) {
    checks.push(CheckResult {
        name,
        ok: violations.is_empty(),
        violations,
    });
}

type AuxScanOutput = (
    norn_skeleton_guard::test_loc::TestLoc,
    Vec<Violation>,
    std::collections::BTreeSet<String>,
);

fn run_parallel_scans(
    root: &Path,
    cache_dir: Option<&Path>,
    md_baseline_json: &str,
    ratchet_md: bool,
) -> Result<
    (
        norn_skeleton_guard::ci::source::SourceMetrics,
        ScanStats,
        Metadata,
        AuxScanOutput,
    ),
    String,
> {
    let (metrics_res, metadata_res, aux_res) = std::thread::scope(|scope| {
        let metrics_handle = scope.spawn(move || scan_workspace_metrics(root, cache_dir));
        let metadata_handle = scope.spawn(move || {
            MetadataCommand::new()
                .manifest_path(root.join("Cargo.toml"))
                .exec()
        });
        let aux_handle = scope.spawn(move || {
            let ts = ts_test_loc(root).map_err(|err| format!("scan TS test LOC: {err}"))?;
            let md = check_markdown_docs(root, md_baseline_json, ratchet_md)
                .map_err(|err| format!("check markdown docs: {err}"))?;
            let ui =
                ring0_ui_modules(root).map_err(|err| format!("scan Ring-0 UI modules: {err}"))?;
            Ok::<_, String>((ts, md, ui))
        });

        let metrics_res = metrics_handle
            .join()
            .map_err(|_panic| "source scan thread panicked".to_owned())
            .and_then(|res| res.map_err(|err| format!("scan crate sources: {err}")));
        let metadata_res = metadata_handle
            .join()
            .map_err(|_panic| "cargo metadata thread panicked".to_owned())
            .and_then(|res| res.map_err(|err| format!("run cargo metadata: {err}")));
        let aux_res = aux_handle
            .join()
            .map_err(|_panic| "auxiliary scan thread panicked".to_owned())
            .and_then(|res| res);
        (metrics_res, metadata_res, aux_res)
    });

    let (metrics, scan) = metrics_res?;
    Ok((metrics, scan, metadata_res?, aux_res?))
}

fn run_check(root: &Path, config: &Config, args: &CheckArgs) -> Result<GuardReport, String> {
    let started = Instant::now();
    let guard_dir = root.join(GUARD_REL);
    let base_ref = args
        .base
        .clone()
        .or_else(|| std::env::var("NORN_CI_BASE").ok());
    let cache_dir = resolve_cache_dir(root, args.cache_dir.as_deref(), args.workspace.no_cache);

    let baseline_json = read_text(&guard_dir.join("baseline.json"))?;
    let loc_baseline_json = read_text(&guard_dir.join("loc-baseline.json"))?;
    let test_loc_baseline_json = read_text(&root.join(TEST_LOC_BASELINE))?;
    let md_baseline_json = read_text(&root.join(MARKDOWN_BASELINE))?;
    let lint_pin_json = read_text(&guard_dir.join("lint-pin.json"))?;
    let base_baseline = base_test_loc_baseline(root, base_ref.as_deref())?;

    let (metrics, scan, metadata, (ts_loc, md_violations, ring0_ui_found)) = run_parallel_scans(
        root,
        cache_dir.as_deref(),
        &md_baseline_json,
        base_ref.is_some(),
    )?;

    let mut checks = Vec::with_capacity(9);
    push_check(
        &mut checks,
        "non-doc-comments",
        if config.limits.allow_non_doc_comments {
            Vec::new()
        } else {
            metrics.rust_comments.clone()
        },
    );
    push_check(
        &mut checks,
        "loc-cap",
        check_loc_cap_with_limit(
            &metrics.non_test,
            &loc_baseline_json,
            config.limits.max_file_loc,
        )
        .map_err(|err| format!("check loc cap: {err}"))?,
    );
    push_check(
        &mut checks,
        "test-loc",
        check_test_loc(
            &metrics.rust_test,
            &ts_loc,
            &test_loc_baseline_json,
            base_baseline.as_deref(),
        )
        .map_err(|err| format!("check test loc: {err}"))?,
    );
    push_check(&mut checks, "markdown-budget", md_violations);
    push_check(
        &mut checks,
        "ratchets",
        check_ratchets(&metrics.ratchets, &baseline_json)
            .map_err(|err| format!("check ratchets: {err}"))?,
    );
    push_check(
        &mut checks,
        "ring0-boundary",
        check_ring0_and_skeleton(&metadata, &ring0_ui_found, &baseline_json)?,
    );
    let raw_json_violations = metrics
        .raw_json_calls
        .iter()
        .map(|call| Violation {
            rule: "raw-json-bytes",
            message: format!(
                "{call} (use norn_canonical::canonical_json_of / domain_hash_hex instead)"
            ),
        })
        .collect();
    push_check(&mut checks, "raw-json", raw_json_violations);
    let (lint_violations, _) = metrics
        .check_lint_pin(root, &lint_pin_json)
        .map_err(|err| format!("check lint pin: {err}"))?;
    push_check(&mut checks, "lint-pin", lint_violations);
    push_check(&mut checks, "zen-pin", check_zen(root, &metadata)?);

    let total_violations = checks.iter().fold(0_usize, |acc, check| {
        acc.saturating_add(check.violations.len())
    });

    Ok(GuardReport {
        ok: total_violations == 0,
        elapsed_ms: started.elapsed().as_millis(),
        total_violations,
        scan,
        checks,
    })
}

fn render_human(report: &GuardReport, out: &mut impl Write) -> io::Result<()> {
    for check in &report.checks {
        if check.ok {
            writeln!(out, "PASS  {}", check.name)?;
        } else {
            writeln!(
                out,
                "FAIL  {} ({} violation(s))",
                check.name,
                check.violations.len()
            )?;
            for violation in &check.violations {
                writeln!(out, "  {violation}")?;
            }
        }
    }
    writeln!(
        out,
        "norn-guard: {} ({} violation(s), {} ms, files={} hits={} misses={} workers={})",
        if report.ok { "OK" } else { "FAILED" },
        report.total_violations,
        report.elapsed_ms,
        report.scan.files_scanned,
        report.scan.cache_hits,
        report.scan.cache_misses,
        report.scan.workers,
    )
}

fn write_report<T: Serialize>(
    report: &T,
    json: bool,
    render: impl FnOnce(&T, &mut io::StdoutLock<'_>) -> io::Result<()>,
) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    let written = if json {
        serde_json::to_string_pretty(report)
            .map_err(io::Error::other)
            .and_then(|json| writeln!(stdout, "{json}"))
    } else {
        render(report, &mut stdout)
    };
    written.map_err(|err| format!("output error: {err}"))
}

fn run(cli: Cli) -> Result<bool, String> {
    let workspace = match &cli.command {
        CliCommand::Check(args) => &args.workspace,
        CliCommand::Report(args) => &args.workspace,
    };
    let root = find_workspace_root(workspace.root.as_deref())?;
    let config = Config::load(&root, cli.config.as_deref())?;
    match cli.command {
        CliCommand::Check(args) => {
            let report = run_check(&root, &config, &args)?;
            write_report(&report, args.workspace.json, |value, out| {
                render_human(value, out)
            })?;
            Ok(report.ok)
        }
        CliCommand::Report(args) => {
            let cache = resolve_cache_dir(&root, None, args.workspace.no_cache);
            let base = args.base.or_else(|| std::env::var("NORN_CI_BASE").ok());
            let report = Report::run(
                &root,
                &config,
                &Options {
                    sections: Sections {
                        clones: args.clones,
                        complexity: args.complexity,
                        shape: args.shape,
                        tests: args.tests,
                    },
                    cache: cache.as_deref(),
                    lcov: args.lcov.as_deref(),
                    base: base.as_deref().unwrap_or("HEAD"),
                    strict: args.strict,
                },
            )?;
            write_report(&report, args.workspace.json, |value, out| value.render(out))?;
            Ok(report.ok())
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            drop(writeln!(io::stderr().lock(), "norn-guard error: {err}"));
            ExitCode::from(2)
        }
    }
}
