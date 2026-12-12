//! Cargo-free local stages and explicitly requested Cargo checks.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use norn_skeleton_guard::Violation;
use norn_skeleton_guard::ci::lint;
use norn_skeleton_guard::config::Config;
use norn_skeleton_guard::workspace::{self, GuardReport};
use serde::Serialize;

use super::{WorkspaceArgs, render_human, write_report};

#[derive(Default, PartialEq, Eq)]
enum LocalMode {
    #[default]
    Standard,
    Fast,
    Merge,
    Ci,
}

#[derive(Default)]
pub(super) struct Args {
    pub(super) workspace: WorkspaceArgs,
    pub(super) base: Option<String>,
    pub(super) cache_dir: Option<PathBuf>,
    pub(super) jobs: Option<usize>,
    pub(super) fmt: Option<bool>,
    pub(super) changed: bool,
    mode: LocalMode,
    partners: Vec<String>,
    cargo: BTreeSet<&'static str>,
    pub(super) all: bool,
}

impl Args {
    pub(super) fn flag(
        &mut self,
        local: bool,
        flag: &str,
        bare: bool,
        arg: &str,
        mut value: impl FnMut() -> Result<String, String>,
    ) -> Result<(), String> {
        let command = if local { "local" } else { "lint" };
        match flag {
            "--with" if local => self.partners.push(value()?),
            "--base" => self.base = Some(value()?),
            "--cache-dir" => self.cache_dir = Some(value()?.into()),
            "--jobs" => self.jobs = Some(super::jobs(&value()?)?),
            "--fmt" if bare => self.fmt = Some(true),
            "--no-fmt" if bare => self.fmt = Some(false),
            "--changed" if bare && !local => self.changed = true,
            "--fast" | "--no-cargo"
                if bare && local && matches!(self.mode, LocalMode::Standard | LocalMode::Fast) =>
            {
                self.mode = LocalMode::Fast;
            }
            "--clippy" if bare && local => {
                self.cargo.insert("clippy");
            }
            "--test" if bare && local => {
                self.cargo.insert("test");
            }
            "--ci" if bare && local && self.mode == LocalMode::Standard => {
                self.mode = LocalMode::Ci;
            }
            "--merge" if bare && local && self.mode == LocalMode::Standard => {
                self.mode = LocalMode::Merge;
            }
            "--all" if bare && local => self.all = true,
            _ => return Err(format!("{command} does not support {arg}")),
        }
        Ok(())
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "enumerates Git paths for the local check"
)]
fn git(root: &Path, args: &[&str]) -> Result<Vec<PathBuf>, String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|err| format!("git {args:?}: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let paths = String::from_utf8(output.stdout).map_err(|err| err.to_string())?;
    Ok(paths.split_terminator('\0').map(PathBuf::from).collect())
}

fn changed_files(root: &Path, base: Option<&str>) -> Result<BTreeSet<PathBuf>, String> {
    let mut paths: BTreeSet<_> = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?
        .into_iter()
        .collect();
    if let Some(base) = base {
        let comparison = format!("{base}...HEAD");
        if comparison.starts_with('-') {
            return Err("invalid --base revision".to_owned());
        }
        paths.extend(git(
            root,
            &["diff", "--name-only", "-z", &comparison, "--"],
        )?);
    }
    paths.extend(git(root, &["diff", "--name-only", "-z", "HEAD", "--"])?);
    paths.retain(|path| workspace_file(path));
    Ok(paths)
}

fn workspace_file(path: &Path) -> bool {
    !path
        .iter()
        .any(|part| matches!(part.to_str(), Some("node_modules" | "target")))
}

fn regular_file(root: &Path, path: &Path) -> bool {
    root.join(path)
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
}

fn rust_paths(
    root: &Path,
    changed: &BTreeSet<PathBuf>,
    full: bool,
) -> Result<Vec<PathBuf>, String> {
    let mut paths: BTreeSet<_> = changed
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .cloned()
        .collect();
    if full {
        paths.extend(git(root, &["ls-files", "--cached", "-z", "--", "*.rs"])?);
    }
    Ok(paths
        .into_iter()
        .filter(|path| workspace_file(path) && regular_file(root, path))
        .collect())
}

#[derive(Serialize)]
struct LocalReport {
    ok: bool,
    guards: Option<GuardReport>,
    warnings: Vec<Violation>,
    violations: Vec<Violation>,
    timings: BTreeMap<&'static str, u128>,
}

fn run_tool(root: &Path, invocation: &mut Command, json: bool) -> Result<bool, String> {
    invocation.current_dir(root);
    if json {
        invocation.stdout(Stdio::from(io::stderr()));
    }
    match invocation.status() {
        Ok(status) => Ok(status.success()),
        Err(err) => Err(format!("run {}: {err}", invocation.get_program().display())),
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "invokes rustfmt directly without Cargo"
)]
fn formatter(rust: &[&Path]) -> Command {
    let mut command = Command::new("rustfmt");
    command
        .args([
            "--edition",
            "2024",
            "--check",
            "--config",
            "skip_children=true",
            "--",
        ])
        .args(rust);
    command
}

fn format_files(root: &Path, rust: &[PathBuf], args: &Args) -> Result<bool, String> {
    let jobs = if args.mode == LocalMode::Fast {
        args.jobs
            .or_else(|| std::env::var("NORN_GUARD_JOBS").ok()?.parse().ok())
            .filter(|jobs| *jobs > 0)
            .unwrap_or_else(|| {
                std::thread::available_parallelism().map_or(1, |jobs| jobs.get().min(8))
            })
    } else {
        1
    }
    .min(rust.len().max(1));
    if jobs == 1 {
        let rust: Vec<_> = rust.iter().map(PathBuf::as_path).collect();
        for paths in rust.chunks(128) {
            if !run_tool(root, &mut formatter(paths), args.workspace.json)? {
                return Ok(false);
            }
        }
        return Ok(true);
    }

    let mut files: Vec<_> = rust
        .iter()
        .map(|path| {
            let bytes = root.join(path).metadata().map_or(0, |meta| meta.len());
            (bytes, path.as_path())
        })
        .collect();
    files.sort_unstable_by(|left, right| right.cmp(left));
    let mut batches = vec![(0u64, Vec::new()); jobs];
    for (bytes, path) in files {
        if let Some((total, batch)) = batches.iter_mut().min_by_key(|(total, _)| *total) {
            *total = total.saturating_add(bytes);
            batch.push(path);
        }
    }

    std::thread::scope(|scope| {
        let workers: Vec<_> = batches
            .into_iter()
            .map(|(_, batch)| {
                scope.spawn(move || {
                    batch
                        .chunks(128)
                        .map(|paths| formatter(paths).current_dir(root).output())
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut ok = true;
        for worker in workers {
            for result in worker.join().map_err(|_panic| "rustfmt thread panicked")? {
                match result {
                    Ok(output) => {
                        let outcome = if args.workspace.json {
                            io::stderr().lock().write_all(&output.stdout)
                        } else {
                            io::stdout().lock().write_all(&output.stdout)
                        };
                        outcome
                            .and_then(|()| io::stderr().lock().write_all(&output.stderr))
                            .map_err(|err| err.to_string())?;
                        ok &= output.status.success();
                    }
                    Err(err) => return Err(format!("run rustfmt: {err}")),
                }
            }
        }
        Ok(ok)
    })
}

type Packages = BTreeMap<PathBuf, BTreeSet<String>>;

fn packages(root: &Path, paths: &BTreeSet<PathBuf>, all: bool) -> Result<Packages, String> {
    let manifest = read_manifest(&root.join("Cargo.toml"))?;
    let members = manifest
        .get("workspace")
        .and_then(|workspace| workspace.get("members"))
        .and_then(toml::Value::as_array);
    let mut packages = Packages::new();
    if all || paths.contains(Path::new("Cargo.toml")) || paths.contains(Path::new("Cargo.lock")) {
        packages.insert(root.to_path_buf(), BTreeSet::new());
    }
    let dirs: BTreeSet<_> = paths
        .iter()
        .filter_map(|path| path.parent())
        .filter_map(|dir| {
            dir.ancestors()
                .find(|dir| root.join(dir).join("Cargo.toml").is_file())
        })
        .collect();
    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let manifest = read_manifest(&root.join(dir).join("Cargo.toml"))?;
        let Some(name) = manifest
            .get("package")
            .and_then(|package| package.get("name"))
            .and_then(toml::Value::as_str)
        else {
            continue;
        };
        let local = manifest.contains_key("workspace");
        if !local
            && !members
                .into_iter()
                .flatten()
                .any(|member| member.as_str() == dir.to_str())
        {
            continue;
        }
        let dir = if local {
            root.join(dir)
        } else {
            root.to_path_buf()
        };
        if local || !packages.get(&dir).is_some_and(BTreeSet::is_empty) {
            packages.entry(dir).or_default().insert(name.to_owned());
        }
    }
    Ok(packages)
}

fn read_manifest(path: &Path) -> Result<toml::Table, String> {
    let source =
        std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
    toml::from_str(&source).map_err(|err| format!("{}: {err}", path.display()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "checks whether the optional Cargo test runner is installed"
)]
fn nextest(root: &Path) -> bool {
    Command::new("cargo")
        .current_dir(root)
        .args(["nextest", "--version"])
        .output()
        .is_ok_and(|output| output.status.success())
}

#[expect(
    clippy::disallowed_methods,
    reason = "runs the user-selected Cargo check"
)]
fn cargo_stage(
    packages: &Packages,
    command: &str,
    jobs: Option<usize>,
    json: bool,
) -> Result<bool, String> {
    let mut ok = true;
    for (root, names) in packages {
        let mut cargo = Command::new("cargo");
        let nextest = command == "test" && nextest(root);
        if nextest {
            cargo.args(["nextest", "run"]);
        } else {
            cargo.arg(command);
        }
        if let Some(jobs) = jobs {
            let jobs = jobs.to_string();
            if nextest {
                cargo.args(["--build-jobs", &jobs, "--test-threads", &jobs]);
            } else {
                cargo.args(["--jobs", &jobs]);
            }
        }
        if names.is_empty() {
            cargo.arg("--workspace");
        }
        for name in names {
            cargo.arg("-p").arg(name);
        }
        if command == "clippy" {
            cargo.args(["--all-targets", "--", "-D", "warnings"]);
        }
        ok &= run_tool(root, &mut cargo, json)?;
    }
    Ok(ok)
}

fn check_changed(
    root: &Path,
    args: &Args,
    local: bool,
    base: Option<&str>,
    cache: Option<&Path>,
    report: &mut LocalReport,
) -> Result<BTreeSet<PathBuf>, String> {
    let paths = changed_files(root, base)?;
    let rust = rust_paths(root, &paths, !local && !args.changed)?;
    let config: Vec<_> = paths
        .iter()
        .filter(|path| {
            matches!(
                path.extension().and_then(std::ffi::OsStr::to_str),
                Some("json" | "toml" | "yml" | "yaml")
            ) && regular_file(root, path)
        })
        .cloned()
        .collect();
    if !local || args.mode == LocalMode::Fast {
        let stage = Instant::now();
        (report.warnings, report.violations) = lint::rust(root, &rust, cache, args.jobs)?
            .into_iter()
            .partition(|hit| hit.rule == "similar-binding");
        report.timings.insert("lint", stage.elapsed().as_millis());
    }
    let stage = Instant::now();
    report.violations.extend(lint::config(root, &config)?);
    report.timings.insert("config", stage.elapsed().as_millis());
    report.ok &= report.violations.is_empty();
    if args.fmt.unwrap_or(local) {
        let stage = Instant::now();
        report.ok &= format_files(root, &rust, args)?;
        report.timings.insert("fmt", stage.elapsed().as_millis());
    }
    Ok(paths)
}

pub(super) fn run(
    root: &Path,
    args: &Args,
    local: bool,
    base: Option<&str>,
    cache: Option<&Path>,
    config: Option<&Path>,
) -> Result<bool, String> {
    if !args.partners.is_empty() && args.mode != LocalMode::Merge {
        return Err("--with requires local --merge".into());
    }
    if matches!(args.mode, LocalMode::Ci | LocalMode::Merge) {
        return affected_ci(root, args, base, config);
    }
    let start = Instant::now();
    let mut report = LocalReport {
        ok: true,
        guards: None,
        warnings: Vec::new(),
        violations: Vec::new(),
        timings: BTreeMap::new(),
    };
    let guards = || {
        let config = Config::load(root, config)?;
        workspace::run(
            root,
            &config,
            &workspace::Options {
                base,
                cache,
                no_cargo: true,
                jobs: args.jobs,
                ..workspace::Options::default()
            },
        )
    };
    let record_guards = |report: &mut LocalReport, guards: GuardReport, elapsed| {
        report.timings.insert("guards", elapsed);
        report.ok &= guards.ok;
        report.guards = Some(guards);
    };
    let paths = if local && args.mode == LocalMode::Fast {
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                let stage = Instant::now();
                guards().map(|guards| (guards, stage.elapsed().as_millis()))
            });
            let paths = check_changed(root, args, local, base, cache, &mut report);
            let (guards, elapsed) = task.join().map_err(|_panic| "guards thread panicked")??;
            record_guards(&mut report, guards, elapsed);
            paths
        })?
    } else {
        if local {
            let stage = Instant::now();
            record_guards(&mut report, guards()?, stage.elapsed().as_millis());
        } else {
            Config::load(root, config)?;
        }
        check_changed(root, args, local, base, cache, &mut report)?
    };
    if local && args.mode == LocalMode::Standard && !args.cargo.is_empty() && report.ok {
        let packages = packages(root, &paths, args.all)?;
        let jobs = args
            .jobs
            .or_else(|| std::env::var("NORN_GUARD_JOBS").ok()?.parse().ok())
            .filter(|jobs| *jobs > 0);
        for &command in &args.cargo {
            let stage = Instant::now();
            report.ok &= cargo_stage(&packages, command, jobs, args.workspace.json)?;
            report.timings.insert(command, stage.elapsed().as_millis());
        }
    }
    report.timings.insert("total", start.elapsed().as_millis());
    write_report(&report, args.workspace.json, |report, out| {
        let top = args.workspace.top.unwrap_or(20);
        if let Some(guards) = &report.guards {
            render_human(guards, false, top, out)?;
        }
        for warning in &report.warnings {
            writeln!(out, "warning: {warning}")?;
        }
        for finding in report
            .violations
            .iter()
            .take(if top == 0 { usize::MAX } else { top })
        {
            writeln!(out, "{finding}")?;
        }
        for stage in ["guards", "lint", "fmt", "config", "clippy", "test"] {
            if let Some(time) = report.timings.get(stage) {
                write!(out, "{stage}: {time}ms | ")?;
            }
        }
        let total = report.timings.get("total").copied().unwrap_or_default();
        writeln!(out, "total: {total}ms")
    })?;
    Ok(report.ok)
}

#[expect(
    clippy::disallowed_methods,
    reason = "explicitly requested repository CI groups"
)]
fn affected_ci(
    root: &Path,
    args: &Args,
    base: Option<&str>,
    config: Option<&Path>,
) -> Result<bool, String> {
    if args.all
        || !args.cargo.is_empty()
        || args.workspace.json
        || args.fmt.is_some()
        || config.is_some()
        || args.jobs.is_some()
        || args.cache_dir.is_some()
        || args.workspace.no_cache
        || args.workspace.top.is_some()
    {
        return Err(
            "use --root and --base for preflight, with optional --with refs for --merge".into(),
        );
    }
    let base = base.ok_or("preflight needs a fetched base ref")?;
    if args.mode == LocalMode::Merge {
        let mut hook = Command::new("bash");
        hook.args(["scripts/githooks/pre-push", "--merge", base])
            .args(&args.partners)
            .env(
                "NORN_GATE_BIN",
                std::env::current_exe().map_err(|err| err.to_string())?,
            );
        return run_tool(root, &mut hook, false);
    }
    let pin = super::git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{base}^{{commit}}"),
        ],
    )
    .ok_or_else(|| format!("fetch the comparison base {base:?} before preflight"))?;
    let head = super::git(root, &["rev-parse", "HEAD"]).ok_or("cannot identify HEAD")?;
    if pin == head || super::git(root, &["merge-base", &pin, &head]).as_ref() != Some(&pin) {
        return Err(format!(
            "merge {base} ({pin}) into the candidate before preflight, and check a distinct commit"
        ));
    }
    let clean = || {
        super::git(root, &["status", "--porcelain", "--untracked-files=normal"])
            .is_some_and(|s| s.is_empty())
    };
    if !clean() {
        return Err("CI selects committed files. Commit changes before local --ci".into());
    }
    let hooks = super::git(root, &["config", "--get", "core.hooksPath"]);
    if hooks.as_deref() != Some("scripts/githooks") {
        writeln!(io::stderr().lock(),
            "repository pre-push hook path is inactive. Run bash scripts/ci/install-githooks.sh to install it"
        ).map_err(|err| err.to_string())?;
    }
    writeln!(io::stderr().lock(),
        "Affected CI groups for {head} against {pin}, Rust 1.100.0. Hosted workflow checks remain separate."
    ).map_err(|err| err.to_string())?;
    let mut passed = true;
    for group in ["core", "checks", "native-1", "native-2"] {
        let mut command = Command::new("bash");
        command
            .args(["scripts/ci/moon-group.sh", group, "--summary", "detailed"])
            .env("NORN_CI_SCOPE", "affected")
            .env("NORN_CI_BASE", &pin)
            .env("NORN_GUARD_CACHE_HIT", "false")
            .env("RUSTUP_TOOLCHAIN", "1.100.0");
        passed &= run_tool(root, &mut command, false)?;
        if !clean() || super::git(root, &["rev-parse", "HEAD"]).as_ref() != Some(&head) {
            return Err(format!(
                "checkout changed during {group}. Preflight invalidated"
            ));
        }
    }
    Ok(passed)
}
