//! Standalone `norn-guard` CLI with a worktree-shared content-addressed cache.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use cargo_metadata::Metadata;
use norn_skeleton_guard::ci::cache::{
    ScanStats, resolve_cache_dir, scan_workspace_metrics, workspace_metadata,
};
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

const HELP: &str = "Fast workspace architecture and quality guard with worktree-shared caching

Usage: norn-guard [--config PATH] <check|report> [OPTIONS]

Commands:
  check   Run the core workspace guards
  report  Report duplicate functions, complexity, workspace shape, and test paradigms

Options:
  --config PATH  Override the optional workspace norn-guard.toml file
  -h, --help     Print help";

const CHECK_HELP: &str = "Usage: norn-guard check [OPTIONS]

  --root PATH       Override the auto-detected workspace root
  --json            Emit structured JSON
  --no-cache        Disable caching
  --config PATH     Override the optional workspace norn-guard.toml file
  --base REF        Base Git ref (defaults to NORN_CI_BASE when set)
  --cache-dir PATH  Override the content-addressed cache directory
  -h, --help        Print help";

const REPORT_HELP: &str = "Usage: norn-guard report [OPTIONS]

  --root PATH    Override the auto-detected workspace root
  --json         Emit structured JSON
  --no-cache     Disable caching
  --config PATH  Override the optional workspace norn-guard.toml file
  --clones       Find duplicate production functions
  --complexity   Report function complexity and source limits
  --shape        Show first-party crate and workspace size
  --tests        Audit test functions for structured paradigms
  --lcov PATH    Use LCOV line coverage to calculate CRAP scores
  --strict       Fail when any selected report finds a violation
  --base REF     Base Git ref (defaults to NORN_CI_BASE or HEAD)
  -h, --help     Print help

All reports run when no section is selected. Exit status is advisory by default.";

struct Cli {
    config: Option<PathBuf>,
    command: CliCommand,
}

enum CliCommand {
    Check(CheckArgs),
    Report(ReportArgs),
}

#[derive(Default)]
struct CheckArgs {
    workspace: WorkspaceArgs,
    base: Option<String>,
    cache_dir: Option<PathBuf>,
}

#[derive(Default)]
struct WorkspaceArgs {
    root: Option<PathBuf>,
    json: bool,
    no_cache: bool,
}

#[derive(Default)]
struct ReportArgs {
    workspace: WorkspaceArgs,
    sections: Sections,
    lcov: Option<PathBuf>,
    strict: bool,
    base: Option<String>,
}

fn command_help(command: Option<&CliCommand>) -> &'static str {
    match command {
        Some(CliCommand::Check(_)) => CHECK_HELP,
        Some(CliCommand::Report(_)) => REPORT_HELP,
        None => HELP,
    }
}

fn parse_cli(mut args: impl Iterator<Item = String>) -> Result<Result<Cli, &'static str>, String> {
    let mut config = None;
    let mut command = None;
    let mut seen = std::collections::BTreeSet::new();
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(key, value)| (key, Some(value)));
        let mut value = || {
            inline
                .map(str::to_owned)
                .or_else(|| args.next().filter(|next| !next.starts_with('-')))
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match flag {
            "-h" | "--help" if inline.is_none() => return Ok(Err(command_help(command.as_ref()))),
            "help" if command.is_none() && inline.is_none() => {
                return match args.next().as_deref() {
                    None => Ok(Err(HELP)),
                    Some("check") => Ok(Err(CHECK_HELP)),
                    Some("report") => Ok(Err(REPORT_HELP)),
                    Some(other) => Err(format!("unknown command {other}")),
                };
            }
            "check" if command.is_none() && inline.is_none() => {
                command = Some(CliCommand::Check(CheckArgs::default()));
                continue;
            }
            "report" if command.is_none() && inline.is_none() => {
                command = Some(CliCommand::Report(ReportArgs::default()));
                continue;
            }
            _ => {}
        }
        if !seen.insert(flag.to_owned()) {
            return Err(format!("{flag} can only be used once"));
        }
        if flag == "--config" {
            config = Some(value()?.into());
            continue;
        }
        let workspace = match command.as_mut() {
            Some(CliCommand::Check(check)) => &mut check.workspace,
            Some(CliCommand::Report(report)) => &mut report.workspace,
            None => return Err(format!("expected check or report, got {arg}")),
        };
        match flag {
            "--root" => workspace.root = Some(value()?.into()),
            "--json" if inline.is_none() => workspace.json = true,
            "--no-cache" if inline.is_none() => workspace.no_cache = true,
            _ => match (command.as_mut(), flag) {
                (Some(CliCommand::Check(check)), "--base") => check.base = Some(value()?),
                (Some(CliCommand::Check(check)), "--cache-dir") => {
                    check.cache_dir = Some(value()?.into());
                }
                (Some(CliCommand::Report(report)), "--base") => report.base = Some(value()?),
                (Some(CliCommand::Report(report)), "--lcov") => report.lcov = Some(value()?.into()),
                (Some(CliCommand::Report(report)), _) if inline.is_none() => match flag {
                    "--clones" => report.sections.clones = true,
                    "--complexity" => report.sections.complexity = true,
                    "--shape" => report.sections.shape = true,
                    "--tests" => report.sections.tests = true,
                    "--strict" => report.strict = true,
                    _ => return Err(format!("unknown option {arg}")),
                },
                _ => return Err(format!("unknown option {arg}")),
            },
        }
    }
    let command = command.ok_or_else(|| HELP.to_owned())?;
    Ok(Ok(Cli { config, command }))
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

fn join_check<T>(
    handle: std::thread::ScopedJoinHandle<'_, Result<T, String>>,
    name: &str,
) -> Result<T, String> {
    handle
        .join()
        .map_err(|_panic| format!("{name} thread panicked"))?
}

struct ParallelChecks {
    metrics: norn_skeleton_guard::ci::source::SourceMetrics,
    scan: ScanStats,
    ts_loc: norn_skeleton_guard::test_loc::TestLoc,
    md_violations: Vec<Violation>,
    ring0_violations: Vec<Violation>,
    zen_violations: Vec<Violation>,
    lint_violations: Vec<Violation>,
}

fn run_parallel_checks(
    root: &Path,
    cache: Option<&Path>,
    baseline_json: &str,
    md_baseline_json: &str,
    lint_pin_json: &str,
    ratchet_md: bool,
) -> Result<ParallelChecks, String> {
    std::thread::scope(|scope| {
        let metrics = scope.spawn(move || {
            scan_workspace_metrics(root, cache).map_err(|err| format!("scan crate sources: {err}"))
        });
        let ts =
            scope.spawn(|| ts_test_loc(root).map_err(|err| format!("scan TS test LOC: {err}")));
        let md = scope.spawn(|| {
            check_markdown_docs(root, md_baseline_json, ratchet_md)
                .map_err(|err| format!("check markdown docs: {err}"))
        });
        let lint = scope.spawn(|| {
            norn_skeleton_guard::lint_pin::LintPinCheck::prepare(root, lint_pin_json)
                .map_err(|err| format!("check lint pin: {err}"))
        });
        let ui = scope.spawn(|| {
            ring0_ui_modules(root).map_err(|err| format!("scan Ring-0 UI modules: {err}"))
        });
        let architecture = scope.spawn(move || {
            let metadata = workspace_metadata(root, cache)
                .map_err(|err| format!("run cargo metadata: {err}"))?;
            std::thread::scope(|scope| {
                let zen = scope.spawn(|| check_zen(root, &metadata));
                let ring = check_ring0_and_skeleton(
                    &metadata,
                    &join_check(ui, "Ring-0 UI")?,
                    baseline_json,
                );
                Ok::<_, String>((ring?, join_check(zen, "zen pin")?))
            })
        });
        let (metrics, scan) = join_check(metrics, "source scan")?;
        let lint = metrics
            .finish_lint_pin(join_check(lint, "lint pin")?)
            .map_err(|err| format!("check lint pin: {err}"))?;
        let (ring, zen) = join_check(architecture, "architecture")?;
        Ok(ParallelChecks {
            metrics,
            scan,
            ts_loc: join_check(ts, "TS test LOC")?,
            md_violations: join_check(md, "markdown")?,
            ring0_violations: ring,
            zen_violations: zen,
            lint_violations: lint,
        })
    })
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

    let ParallelChecks {
        metrics,
        scan,
        ts_loc,
        md_violations,
        ring0_violations,
        zen_violations,
        lint_violations,
    } = run_parallel_checks(
        root,
        cache_dir.as_deref(),
        &baseline_json,
        &md_baseline_json,
        &lint_pin_json,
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
    push_check(&mut checks, "ring0-boundary", ring0_violations);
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
    push_check(&mut checks, "lint-pin", lint_violations);
    push_check(&mut checks, "zen-pin", zen_violations);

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
                    sections: args.sections,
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
    let result = match parse_cli(std::env::args().skip(1)) {
        Ok(Ok(cli)) => run(cli),
        Ok(Err(help)) => writeln!(io::stdout().lock(), "{help}")
            .map(|()| true)
            .map_err(|err| format!("output error: {err}")),
        Err(err) => Err(err),
    };
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(err) => {
            drop(writeln!(io::stderr().lock(), "norn-guard error: {err}"));
            ExitCode::from(2)
        }
    }
}
