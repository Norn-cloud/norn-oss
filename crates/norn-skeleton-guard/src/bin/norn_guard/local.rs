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

#[derive(Default)]
pub(super) struct Args {
    pub(super) workspace: WorkspaceArgs,
    pub(super) base: Option<String>,
    pub(super) cache_dir: Option<PathBuf>,
    pub(super) jobs: Option<usize>,
    pub(super) fmt: Option<bool>,
    pub(super) changed: bool,
    pub(super) fast: bool,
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
        match flag {
            "--base" => self.base = Some(value()?),
            "--cache-dir" => self.cache_dir = Some(value()?.into()),
            "--jobs" => self.jobs = Some(super::jobs(&value()?)?),
            "--fmt" if bare => self.fmt = Some(true),
            "--no-fmt" if bare => self.fmt = Some(false),
            "--changed" if bare && !local => self.changed = true,
            "--fast" | "--no-cargo" if bare && local => self.fast = true,
            "--clippy" if bare && local => {
                self.cargo.insert("clippy");
            }
            "--test" if bare && local => {
                self.cargo.insert("test");
            }
            "--all" if bare && local => self.all = true,
            _ => return Err(format!("unknown option {arg}")),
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
    violations: Vec<Violation>,
    timings: BTreeMap<&'static str, u128>,
}

fn run_tool(
    root: &Path,
    invocation: &mut Command,
    missing_ok: bool,
    json: bool,
) -> Result<bool, String> {
    invocation.current_dir(root);
    if json {
        invocation.stdout(Stdio::from(io::stderr()));
    }
    match invocation.status() {
        Ok(status) => Ok(status.success()),
        Err(err) if missing_ok && err.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(err) => Err(format!("run {}: {err}", invocation.get_program().display())),
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "invokes rustfmt directly without Cargo"
)]
fn format_files(root: &Path, rust: &[PathBuf], json: bool) -> Result<bool, String> {
    for paths in rust.chunks(128) {
        if !run_tool(
            root,
            Command::new("rustfmt")
                .args([
                    "--edition",
                    "2024",
                    "--check",
                    "--config",
                    "skip_children=true",
                    "--",
                ])
                .args(paths),
            true,
            json,
        )? {
            return Ok(false);
        }
    }
    Ok(true)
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
        ok &= run_tool(root, &mut cargo, false, json)?;
    }
    Ok(ok)
}

pub(super) fn run(
    root: &Path,
    args: &Args,
    local: bool,
    base: Option<&str>,
    cache: Option<&Path>,
    config: &Config,
) -> Result<bool, String> {
    let start = Instant::now();
    let mut report = LocalReport {
        ok: true,
        guards: None,
        violations: Vec::new(),
        timings: BTreeMap::new(),
    };
    if local {
        let stage = Instant::now();
        let guards = workspace::run(
            root,
            config,
            &workspace::Options {
                base,
                cache,
                no_cargo: true,
                jobs: args.jobs,
                ..workspace::Options::default()
            },
        )?;
        report.timings.insert("guards", stage.elapsed().as_millis());
        report.ok &= guards.ok;
        report.guards = Some(guards);
    }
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
    if !local {
        let stage = Instant::now();
        report.violations = lint::rust(root, &rust, cache, args.jobs)?;
        report.timings.insert("lint", stage.elapsed().as_millis());
    }
    let stage = Instant::now();
    report.violations.extend(lint::config(root, &config)?);
    report.timings.insert("config", stage.elapsed().as_millis());
    report.ok &= report.violations.is_empty();
    if args.fmt.unwrap_or(local) {
        let stage = Instant::now();
        report.ok &= format_files(root, &rust, args.workspace.json)?;
        report.timings.insert("fmt", stage.elapsed().as_millis());
    }
    if local && !args.fast && !args.cargo.is_empty() && report.ok {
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
