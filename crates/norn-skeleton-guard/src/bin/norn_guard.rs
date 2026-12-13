//! Standalone `norn-gate` CLI with a worktree-shared content-addressed cache.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use norn_skeleton_guard::ci::cache::{repository, resolve_cache_dir_from_common};

#[path = "norn_guard/evidence.rs"]
mod evidence;
#[path = "norn_guard/local.rs"]
mod local;
#[path = "norn_guard/runnable_status.rs"]
mod runnable_status;
use norn_skeleton_guard::config::Config;
use norn_skeleton_guard::quality::QualityReport;
use norn_skeleton_guard::report::{Options, Report, Sections};
use norn_skeleton_guard::workspace::{self, GuardReport};
use serde::Serialize;

const HELP: &str = "norn-gate [COMMAND] [OPTIONS]
  check [PATHS...]       Run workspace guards (default command)
  lint                   Check Rust and configuration syntax without Cargo
  local                  Run guards and check changed Rust files with rustfmt by default
  pre-push, preflight    Aliases for local
  prove                  Check the manifest and run all Verus modules on a build host
  explore                Check the manifest and run kernel Stateright tests on a build host
  report                 Audit clones, complexity, shape and tests
  quality                Report source quality findings
  runnable-status        Check registered release evidence
  moon-crates            Sync or check Moon crate graphs against Cargo manifests
  rivetkit-channel       Verify RivetKit lockfile and storage-version channel rules
  zen-dependency-tree    Verify vendored zen dependency tree and feature profile
  public-api-boundary    Verify norn-expr exposes only Norn-owned APIs
  size-budget            Check built binary and WebAssembly sizes against size-budgets.toml

  --root PATH            Use the specified workspace root
  --config PATH          Override the workspace configuration for check, lint, local and report
  --json                 Write the report to stdout and tool output and errors to stderr
  --no-cache --top N (0=all)
  check: --base REF --only NAME,... --verbose --no-cargo --cache-dir PATH --jobs N
  lint: --base REF --changed --fmt --no-fmt --jobs N --cache-dir PATH
  prove: supply the CI Verus release on PATH and set VERUS_Z3_PATH to its bundled solver
  prove and explore: retained Lean claims and hosted liveness require separate evidence
  local --merge --base REF [--with REF ...]  Check committed HEAD and optional branches together without building
  local --ci --base REF  Run affected core, checks and native groups on a clean committed merge on a build host
  local: --base REF --fast (alias --no-cargo) --clippy --test --all --jobs N --fmt --no-fmt --cache-dir PATH
  quality: --crate NAME
  report: --base REF --clones --complexity --shape --tests --lcov PATH --strict
  runnable-status: --write or --junit PATH (defaults to NORN_NEXTEST_JUNIT when set)
  moon-crates: --check
  rivetkit-channel: --base REF --require-lock
  zen-dependency-tree: --pin PATH --fixture PATH
  public-api-boundary: --toolchain NAME
  size-budget: --manifest PATH --check PATH
  0=ok 1=violations 2=usage or execution error";

struct Cli {
    config: Option<PathBuf>,
    command: CliCommand,
}

enum CliCommand {
    Check(CheckArgs),
    Report(ReportArgs),
    Quality(QualityArgs),
    Lint(local::Args),
    Local(local::Args),
    Evidence(evidence::Mode, Option<PathBuf>),
    RunnableStatus(runnable_status::Args),
    MoonCrates(MoonCratesArgs),
    RivetkitChannel(RivetkitChannelArgs),
    ZenDependencyTree(ZenTreeArgs),
    PublicApiBoundary(PublicApiArgs),
    SizeBudget(SizeBudgetArgs),
}

impl CliCommand {
    fn name(&self) -> &'static str {
        match self {
            Self::Check(_) => "check",
            Self::Report(_) => "report",
            Self::Quality(_) => "quality",
            Self::Lint(_) => "lint",
            Self::Local(_) => "local",
            Self::Evidence(mode, _) => mode.name(),
            Self::RunnableStatus(_) => "runnable-status",
            Self::MoonCrates(_) => "moon-crates",
            Self::RivetkitChannel(_) => "rivetkit-channel",
            Self::ZenDependencyTree(_) => "zen-dependency-tree",
            Self::PublicApiBoundary(_) => "public-api-boundary",
            Self::SizeBudget(_) => "size-budget",
        }
    }

    fn supports_config(&self) -> bool {
        matches!(
            self,
            Self::Check(_) | Self::Report(_) | Self::Lint(_) | Self::Local(_)
        )
    }
}

#[derive(Default)]
struct MoonCratesArgs {
    root: Option<PathBuf>,
    check: bool,
}

#[derive(Default)]
struct RivetkitChannelArgs {
    root: Option<PathBuf>,
    base: Option<String>,
    require_lock: bool,
}

#[derive(Default)]
struct ZenTreeArgs {
    root: Option<PathBuf>,
    pin: Option<PathBuf>,
    fixture: Option<PathBuf>,
}

#[derive(Default)]
struct PublicApiArgs {
    root: Option<PathBuf>,
    toolchain: Option<String>,
}

#[derive(Default)]
struct SizeBudgetArgs {
    root: Option<PathBuf>,
    manifest: Option<PathBuf>,
    check: Option<PathBuf>,
}

#[derive(Default)]
struct CheckArgs {
    workspace: WorkspaceArgs,
    base: Option<String>,
    cache_dir: Option<PathBuf>,
    no_cargo: bool,
    only: Option<String>,
    paths: Vec<PathBuf>,
    verbose: bool,
    jobs: Option<usize>,
}

#[derive(Default)]
struct WorkspaceArgs {
    root: Option<PathBuf>,
    json: bool,
    no_cache: bool,
    top: Option<usize>,
}

#[derive(Default)]
struct ReportArgs {
    workspace: WorkspaceArgs,
    sections: Sections,
    lcov: Option<PathBuf>,
    strict: bool,
    base: Option<String>,
}

#[derive(Default)]
struct QualityArgs {
    workspace: WorkspaceArgs,
    crate_name: Option<String>,
}

fn named_command(name: &str) -> Option<CliCommand> {
    Some(match name {
        "check" => default_command(),
        "lint" => CliCommand::Lint(local::Args::default()),
        "prove" => CliCommand::Evidence(evidence::Mode::Prove, None),
        "explore" => CliCommand::Evidence(evidence::Mode::Explore, None),
        "local" | "pre-push" | "preflight" => CliCommand::Local(local::Args::default()),
        "report" => CliCommand::Report(ReportArgs::default()),
        "quality" => CliCommand::Quality(QualityArgs::default()),
        "runnable-status" => CliCommand::RunnableStatus(runnable_status::Args::default()),
        "moon-crates" => CliCommand::MoonCrates(MoonCratesArgs::default()),
        "rivetkit-channel" => CliCommand::RivetkitChannel(RivetkitChannelArgs::default()),
        "zen-dependency-tree" => CliCommand::ZenDependencyTree(ZenTreeArgs::default()),
        "public-api-boundary" => CliCommand::PublicApiBoundary(PublicApiArgs::default()),
        "size-budget" => CliCommand::SizeBudget(SizeBudgetArgs::default()),
        _ => return None,
    })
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
        if inline.is_none() {
            if matches!(flag, "-h" | "--help") {
                return Ok(Err(HELP));
            }
            if command.is_none() {
                if flag == "help" {
                    return match args.next() {
                        Some(other) if named_command(&other).is_none() => {
                            Err(format!("unknown command {other}"))
                        }
                        _ => Ok(Err(HELP)),
                    };
                }
                if let Some(selected) = named_command(flag) {
                    command = Some(selected);
                    continue;
                }
            }
        }
        if arg == "--" || !arg.starts_with('-') {
            let cmd = command.get_or_insert_with(default_command);
            let CliCommand::Check(check) = cmd else {
                return Err(format!("{} does not support positional paths", cmd.name()));
            };
            if arg == "--" {
                check.paths.extend(args.map(PathBuf::from));
                break;
            }
            check.paths.push(PathBuf::from(arg));
            continue;
        }
        if flag != "--with" && !seen.insert(flag.to_owned()) {
            return Err(format!("{flag} can only be used once"));
        }
        if flag == "--config" && command.is_none() {
            config = Some(value()?.into());
            continue;
        }
        let cmd = command.get_or_insert_with(default_command);
        if flag == "--config" {
            config = Some(value()?.into());
            continue;
        }
        if parse_standalone_flag(cmd, flag, inline.is_none(), &arg, &mut value)? {
            continue;
        }
        if matches!(cmd, CliCommand::Quality(_)) && flag == "--no-cache" {
            return Err("quality does not support --no-cache".to_owned());
        }
        let workspace = match cmd {
            CliCommand::Check(check) => &mut check.workspace,
            CliCommand::Report(report) => &mut report.workspace,
            CliCommand::Quality(quality) => &mut quality.workspace,
            CliCommand::Lint(args) | CliCommand::Local(args) => &mut args.workspace,
            CliCommand::RunnableStatus(_)
            | CliCommand::MoonCrates(_)
            | CliCommand::RivetkitChannel(_)
            | CliCommand::ZenDependencyTree(_)
            | CliCommand::PublicApiBoundary(_)
            | CliCommand::Evidence(_, _)
            | CliCommand::SizeBudget(_) => continue,
        };
        match flag {
            "--root" => workspace.root = Some(value()?.into()),
            "--json" if inline.is_none() => workspace.json = true,
            "--no-cache" if inline.is_none() => workspace.no_cache = true,
            "--top" => {
                workspace.top = Some(
                    value()?
                        .parse()
                        .map_err(|_err| "--top requires a nonnegative integer")?,
                );
            }
            _ => parse_command_flag(cmd, flag, inline.is_none(), &arg, value)?,
        }
    }
    let command = command.unwrap_or_else(default_command);
    if config.is_some() && !command.supports_config() {
        return Err(format!("{} does not support --config", command.name()));
    }
    Ok(Ok(Cli { config, command }))
}

fn parse_standalone_flag(
    command: &mut CliCommand,
    flag: &str,
    bare: bool,
    arg: &str,
    value: &mut impl FnMut() -> Result<String, String>,
) -> Result<bool, String> {
    let name = command.name();
    match command {
        CliCommand::Evidence(_, root) => match flag {
            "--root" => *root = Some(value()?.into()),
            _ => return Err(format!("{name} does not support {arg}")),
        },
        CliCommand::RunnableStatus(args) => match flag {
            "--root" => args.root = Some(value()?.into()),
            "--write" if bare => args.write = true,
            "--junit" => args.junit = Some(value()?.into()),
            _ => return Err(format!("{name} does not support {arg}")),
        },
        CliCommand::MoonCrates(args) => match flag {
            "--root" => args.root = Some(value()?.into()),
            "--check" if bare => args.check = true,
            _ => return Err(format!("{name} does not support {arg}")),
        },
        CliCommand::RivetkitChannel(args) => match flag {
            "--root" => args.root = Some(value()?.into()),
            "--base" => args.base = Some(value()?),
            "--require-lock" if bare => args.require_lock = true,
            _ => return Err(format!("{name} does not support {arg}")),
        },
        CliCommand::ZenDependencyTree(args) => match flag {
            "--root" => args.root = Some(value()?.into()),
            "--pin" => args.pin = Some(value()?.into()),
            "--fixture" => args.fixture = Some(value()?.into()),
            _ => return Err(format!("{name} does not support {arg}")),
        },
        CliCommand::PublicApiBoundary(args) => match flag {
            "--root" => args.root = Some(value()?.into()),
            "--toolchain" => args.toolchain = Some(value()?),
            _ => return Err(format!("{name} does not support {arg}")),
        },
        CliCommand::SizeBudget(args) => match flag {
            "--root" => args.root = Some(value()?.into()),
            "--manifest" => args.manifest = Some(value()?.into()),
            "--check" => args.check = Some(value()?.into()),
            _ => return Err(format!("{name} does not support {arg}")),
        },
        CliCommand::Check(_)
        | CliCommand::Report(_)
        | CliCommand::Quality(_)
        | CliCommand::Lint(_)
        | CliCommand::Local(_) => return Ok(false),
    }
    Ok(true)
}

fn parse_command_flag(
    command: &mut CliCommand,
    flag: &str,
    bare: bool,
    arg: &str,
    mut value: impl FnMut() -> Result<String, String>,
) -> Result<(), String> {
    let name = command.name();
    match (command, flag) {
        (CliCommand::Check(check), "--no-cargo") if bare => {
            check.no_cargo = true;
        }
        (CliCommand::Check(check), "--verbose") if bare => {
            check.verbose = true;
        }
        (CliCommand::Lint(args), _) => args.flag(false, flag, bare, arg, value)?,
        (CliCommand::Local(args), _) => args.flag(true, flag, bare, arg, value)?,
        (CliCommand::Check(check), "--jobs") => check.jobs = Some(jobs(&value()?)?),
        (CliCommand::Check(check), "--only") => check.only = Some(value()?),
        (CliCommand::Check(check), "--base") => check.base = Some(value()?),
        (CliCommand::Check(check), "--cache-dir") => {
            check.cache_dir = Some(value()?.into());
        }
        (CliCommand::Quality(quality), "--crate") => {
            quality.crate_name = Some(value()?);
        }
        (CliCommand::Report(report), "--base") => report.base = Some(value()?),
        (CliCommand::Report(report), "--lcov") => report.lcov = Some(value()?.into()),
        (CliCommand::Report(report), _) if bare => match flag {
            "--clones" => report.sections.clones = true,
            "--complexity" => report.sections.complexity = true,
            "--shape" => report.sections.shape = true,
            "--tests" => report.sections.tests = true,
            "--strict" => report.strict = true,
            _ => return Err(format!("{name} does not support {arg}")),
        },
        _ => return Err(format!("{name} does not support {arg}")),
    }
    Ok(())
}

fn default_command() -> CliCommand {
    CliCommand::Check(CheckArgs::default())
}

#[expect(
    clippy::disallowed_methods,
    reason = "discovers the local repository and base ref"
)]
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim_end().to_owned())
}

fn jobs(value: &str) -> Result<usize, String> {
    value
        .parse()
        .ok()
        .filter(|count| *count > 0)
        .ok_or_else(|| "--jobs requires a positive integer".to_owned())
}

fn workspace_paths(
    explicit: Option<&Path>,
    cwd: &Path,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    if let Some(root) = explicit {
        let root = root
            .canonicalize()
            .map_err(|err| format!("resolve --root {}: {err}", root.display()))?;
        let common = repository(&root).map(|(_, common)| common);
        return Ok((root, common));
    }
    Ok(repository(cwd).map_or_else(
        || (cwd.to_path_buf(), None),
        |(root, common)| (root, Some(common)),
    ))
}

fn default_base(root: &Path) -> Option<String> {
    ["oss/main", "origin/main"]
        .into_iter()
        .find(|base| {
            git(
                root,
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    &format!("{base}^{{commit}}"),
                ],
            )
            .is_some()
        })
        .map(str::to_owned)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            std::path::Component::Prefix(_)
            | std::path::Component::RootDir
            | std::path::Component::Normal(_) => normalized.push(part.as_os_str()),
        }
    }
    normalized
}

fn render_human(
    report: &GuardReport,
    verbose: bool,
    top: usize,
    out: &mut impl Write,
) -> io::Result<()> {
    let limit = if top == 0 { usize::MAX } else { top };
    let mut remaining = limit;
    let mut rules = std::collections::BTreeSet::new();
    let mut prose = std::collections::BTreeSet::new();
    if verbose {
        for (package, [base, current]) in &report.examples {
            writeln!(out, "examples {package} {base} -> {current}")?;
        }
    }
    for check in &report.checks {
        if let Some(skipped) = check.skipped {
            if verbose {
                writeln!(
                    out,
                    "SKIP  {} ({}ms): {skipped}",
                    check.name, check.elapsed_ms
                )?;
            } else {
                writeln!(out, "SKIP  {}: {skipped}", check.name)?;
            }
        }
        if check.ok {
            if verbose && check.skipped.is_none() {
                writeln!(out, "PASS  {} ({}ms)", check.name, check.elapsed_ms)?;
            }
            continue;
        }
        if verbose {
            writeln!(
                out,
                "FAIL  {} ({} findings, {}ms)",
                check.name,
                check.violations.len(),
                check.elapsed_ms
            )?;
        } else {
            writeln!(out, "FAIL  {} ({})", check.name, check.violations.len())?;
        }
        for violation in check.violations.iter().take(remaining) {
            if rules.insert(violation.rule) {
                writeln!(out, "  [{}]", violation.rule)?;
                if violation.rule == "raw-json-bytes" {
                    writeln!(
                        out,
                        "  Use norn_canonical::canonical_json_of / domain_hash_hex."
                    )?;
                }
            }
            let mut sentences = violation.message.split(". ");
            if let Some(first) = sentences.next() {
                write!(out, "  {first}")?;
            }
            for sentence in sentences {
                if prose.insert(sentence) {
                    write!(out, ". {sentence}")?;
                }
            }
            writeln!(out)?;
            remaining = remaining.saturating_sub(1);
        }
    }
    let omitted = report.total_violations.saturating_sub(limit);
    if omitted != 0 {
        writeln!(out, "... +{omitted} more (--top 0 for all)")?;
    }
    if report.ok {
        if let Some(reason) = &report.cargo_fallback {
            writeln!(out, "Cargo metadata unavailable ({reason})")?;
        }
        let completed = report
            .checks
            .iter()
            .filter(|check| check.skipped.is_none())
            .count();
        writeln!(
            out,
            "OK {completed}/{} guards ({}ms, files={} hits={})",
            report.checks.len(),
            report.elapsed_ms,
            report.scan.files_scanned,
            report.scan.cache_hits
        )?;
    }
    Ok(())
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

fn run_check(
    root: &Path,
    cwd: &Path,
    config: &Config,
    cache: Option<&Path>,
    args: CheckArgs,
) -> Result<bool, String> {
    let base = args
        .base
        .or_else(|| std::env::var("NORN_CI_BASE").ok())
        .or_else(|| default_base(root));
    let only: Vec<_> = args
        .only
        .as_deref()
        .map_or_else(Vec::new, |names| names.split(',').map(str::trim).collect());
    let path_base = if args.workspace.root.is_some() {
        root
    } else {
        cwd
    };
    let paths: Vec<_> = args
        .paths
        .iter()
        .map(|path| normalize_path(&path_base.join(path)))
        .collect();
    if let Some(path) = paths.iter().find(|path| !path.starts_with(root)) {
        return Err(format!("path is outside the workspace: {}", path.display()));
    }
    let report = workspace::run(
        root,
        config,
        &workspace::Options {
            base: base.as_deref(),
            cache,
            no_cargo: args.no_cargo,
            only: &only,
            paths: &paths,
            jobs: args.jobs,
        },
    )?;
    write_report(&report, args.workspace.json, |value, out| {
        render_human(value, args.verbose, args.workspace.top.unwrap_or(20), out)
    })?;
    Ok(report.ok)
}

fn run_standalone(command: &CliCommand) -> Option<Result<bool, String>> {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(err) => return Some(Err(format!("read current directory: {err}"))),
    };
    let resolve_root = |explicit: Option<&Path>| workspace_paths(explicit, &cwd).map(|(r, _)| r);
    Some(match command {
        CliCommand::Evidence(mode, path) => {
            resolve_root(path.as_deref()).and_then(|root| evidence::run(&root, *mode))
        }
        CliCommand::RunnableStatus(args) => runnable_status::run(args),
        CliCommand::MoonCrates(args) => resolve_root(args.root.as_deref())
            .and_then(|root| norn_skeleton_guard::ci::moon_crates::run(&root, args.check)),
        CliCommand::RivetkitChannel(args) => resolve_root(args.root.as_deref()).and_then(|root| {
            norn_skeleton_guard::ci::rivetkit_channel::run(
                &root,
                args.base.as_deref(),
                args.require_lock,
            )
        }),
        CliCommand::ZenDependencyTree(args) => {
            resolve_root(args.root.as_deref()).and_then(|root| {
                norn_skeleton_guard::ci::zen_tree::run(
                    &root,
                    args.pin.as_deref(),
                    args.fixture.as_deref(),
                )
            })
        }
        CliCommand::PublicApiBoundary(args) => {
            resolve_root(args.root.as_deref()).and_then(|root| {
                norn_skeleton_guard::ci::public_api_boundary::run(&root, args.toolchain.as_deref())
            })
        }
        CliCommand::SizeBudget(args) => resolve_root(args.root.as_deref()).and_then(|root| {
            norn_skeleton_guard::ci::size_budget::run(
                &root,
                args.manifest.as_deref(),
                args.check.as_deref(),
            )
        }),
        CliCommand::Check(_)
        | CliCommand::Report(_)
        | CliCommand::Quality(_)
        | CliCommand::Lint(_)
        | CliCommand::Local(_) => return None,
    })
}

fn run(cli: Cli) -> Result<bool, String> {
    if let Some(result) = run_standalone(&cli.command) {
        return result;
    }
    let workspace = match &cli.command {
        CliCommand::Check(args) => &args.workspace,
        CliCommand::Report(args) => &args.workspace,
        CliCommand::Quality(args) => &args.workspace,
        CliCommand::Lint(args) | CliCommand::Local(args) => &args.workspace,
        CliCommand::RunnableStatus(_)
        | CliCommand::MoonCrates(_)
        | CliCommand::RivetkitChannel(_)
        | CliCommand::ZenDependencyTree(_)
        | CliCommand::PublicApiBoundary(_)
        | CliCommand::Evidence(_, _)
        | CliCommand::SizeBudget(_) => {
            return Err("standalone command was already dispatched".to_owned());
        }
    };
    let cwd = std::env::current_dir().map_err(|err| format!("read current directory: {err}"))?;
    let (root, common) = workspace_paths(workspace.root.as_deref(), &cwd)?;
    norn_skeleton_guard::load_crates(&root)?;
    let cache_dir = |explicit: Option<&Path>, no_cache| {
        resolve_cache_dir_from_common(&root, common.as_deref(), explicit, no_cache)
    };
    let is_local = matches!(&cli.command, CliCommand::Local(_));
    match cli.command {
        CliCommand::Check(args) => {
            let config = Config::load(&root, cli.config.as_deref())?;
            let cache = cache_dir(args.cache_dir.as_deref(), args.workspace.no_cache);
            run_check(&root, &cwd, &config, cache.as_deref(), args)
        }
        CliCommand::Report(args) => {
            let config = Config::load(&root, cli.config.as_deref())?;
            let cache = cache_dir(None, args.workspace.no_cache);
            let base = args.base.or_else(|| std::env::var("NORN_CI_BASE").ok());
            let top = args.workspace.top.unwrap_or(10);
            let report = Report::run(
                &root,
                &config,
                &Options {
                    sections: args.sections,
                    cache: cache.as_deref(),
                    lcov: args.lcov.as_deref(),
                    base: base.as_deref().unwrap_or("HEAD"),
                    strict: args.strict,
                    top: if args.workspace.json { 50 } else { top },
                },
            )?;
            write_report(&report, args.workspace.json, |value, out| {
                value.render(out, top)
            })?;
            Ok(report.ok())
        }
        CliCommand::Lint(args) | CliCommand::Local(args) => {
            let base = args
                .base
                .clone()
                .or_else(|| std::env::var("NORN_CI_BASE").ok())
                .or_else(|| default_base(&root));
            let cache = cache_dir(args.cache_dir.as_deref(), args.workspace.no_cache);
            local::run(
                &root,
                &args,
                is_local,
                base.as_deref(),
                cache.as_deref(),
                cli.config.as_deref(),
            )
        }
        CliCommand::RunnableStatus(_)
        | CliCommand::MoonCrates(_)
        | CliCommand::RivetkitChannel(_)
        | CliCommand::ZenDependencyTree(_)
        | CliCommand::PublicApiBoundary(_)
        | CliCommand::Evidence(_, _)
        | CliCommand::SizeBudget(_) => Err("standalone command was already dispatched".to_owned()),
        CliCommand::Quality(args) => {
            let report = QualityReport::run(
                &root,
                args.crate_name.as_deref(),
                args.workspace.top.unwrap_or(20),
            )?;
            write_report(&report, args.workspace.json, |value, out| value.render(out))?;
            Ok(true)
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
            drop(writeln!(io::stderr().lock(), "norn-gate error: {err}"));
            ExitCode::from(2)
        }
    }
}
