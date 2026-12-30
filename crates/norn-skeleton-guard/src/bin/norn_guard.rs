use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use norn_skeleton_guard::ci::cache::{
    repository, resolve_cache_dir, resolve_cache_dir_from_common,
};
use norn_skeleton_guard::proofs::{self, Outcome, Stages};
use norn_skeleton_guard::workspace::{self, GuardReport};
use serde::Serialize;

#[path = "norn_guard/local.rs"]
mod local;
#[path = "norn_guard/runnable_status.rs"]
mod runnable_status;

const HELP: &str = "norn-gate [COMMAND] [OPTIONS]
  check [PATHS...]       Full CI-confidence check (default): guards + rustfmt/locks/name-gate + Verus/Spock proofs + cargo
                         Opt out: --no-proofs, --no-locks, --no-fmt, --no-cargo; narrow: --verus, --spock, --only; lint: --clippy
  lint | local           Run guards/lints, rustfmt, optional --proofs/--check/--clippy/--test (aliases: pre-push, preflight)
  prove                  Verify Verus modules and Spock models (--controls runs formal controls; --json --bind includes source identity)
  assurance              Reconcile feature contracts with sources and print the open obligations
                         --json, --require-complete, --verus, --spock, --cold, --cached-only
                         --entry ENTRY --profile ID --observer ID selects one declared journey
  runnable-status        Check registered release evidence (--junit PATH)
  rivetkit-channel       Verify RivetKit lockfile/channel (--base REF --require-lock)
  zen-dependency-tree    Verify vendored zen tree/profile (--pin PATH --fixture PATH)
  public-api-boundary    Verify norn-expr public API (--toolchain NAME)
  size-budget            Check artifact/fixture size budgets (--check PATH)
  registry NAME          Print boundaries, laws or verus-specs as JSON
  local --merge --base REF [--with REF ...] | local --ci --base REF
  0=ok 1=violations 2=usage or execution error";

const COMMANDS: &[(&str, &str, &str)] = &[
    (
        "check",
        "--json --no-cache --no-cargo --verbose --proofs --no-proofs --verus --spock --cold --cached-only --no-locks --no-fmt --clippy",
        "--root --top --base --only --cache-dir --jobs --spock-bin",
    ),
    (
        "lint",
        "--json --no-cache --fmt --no-fmt --changed",
        "--root --top --base --cache-dir --jobs",
    ),
    (
        "local",
        "--json --no-cache --fmt --no-fmt --fast --no-cargo --check --clippy --test --ci --merge --all --proofs --no-proofs --verus --spock --cold --cached-only --no-locks",
        "--root --top --base --cache-dir --jobs --with --spock-bin",
    ),
    (
        "prove",
        "--verus --spock --controls --cold --cached-only --print-key --no-cache --json --bind",
        "--root --spock-bin --cache-dir --jobs --controls-out",
    ),
    (
        "assurance",
        "--json --require-complete --verus --spock --cold --cached-only --no-cache",
        "--root --base --cache-dir --jobs --spock-bin --entry --profile --observer",
    ),
    ("runnable-status", "", "--root --junit"),
    ("rivetkit-channel", "--require-lock", "--root --base"),
    ("zen-dependency-tree", "", "--root --pin --fixture"),
    ("public-api-boundary", "", "--root --toolchain"),
    ("size-budget", "", "--root --check"),
    ("registry", "", "--root"),
];

pub(crate) struct Parsed {
    pub(crate) cmd: &'static str,
    pub(crate) flags: BTreeSet<String>,
    pub(crate) opts: BTreeMap<String, String>,
    pub(crate) with: Vec<String>,
    pub(crate) paths: Vec<PathBuf>,
    pub(crate) registry: Option<String>,
}

impl Parsed {
    pub(crate) fn has(&self, f: &str) -> bool {
        self.flags.contains(f)
    }
    pub(crate) fn opt(&self, k: &str) -> Option<&str> {
        self.opts.get(k).map(String::as_str)
    }
    pub(crate) fn path(&self, k: &str) -> Option<&Path> {
        self.opt(k).map(Path::new)
    }
    pub(crate) fn jobs(&self) -> Result<Option<usize>, String> {
        let Some(v) = self.opt("--jobs") else {
            return Ok(None);
        };
        v.parse()
            .ok()
            .filter(|&n| n > 0)
            .map(Some)
            .ok_or_else(|| "--jobs needs >0".into())
    }
    pub(crate) fn top(&self) -> Result<usize, String> {
        self.opt("--top")
            .map_or(Ok(20), |v| v.parse().map_err(|_e| "--top needs >=0".into()))
    }
}

fn canonical_cmd(name: &str) -> Option<&'static str> {
    let key = if matches!(name, "pre-push" | "preflight") {
        "local"
    } else {
        name
    };
    COMMANDS
        .iter()
        .find(|&&(c, _, _)| c == key)
        .map(|&(c, _, _)| c)
}

fn parse_cli(
    mut args: impl Iterator<Item = String>,
) -> Result<Result<Parsed, &'static str>, String> {
    let mut cmd = None;
    let mut flags = BTreeSet::new();
    let mut opts = BTreeMap::new();
    let (mut with, mut paths, mut registry) = (Vec::new(), Vec::new(), None);
    while let Some(arg) = args.next() {
        let (flag, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        if inline.is_none()
            && (matches!(flag, "-h" | "--help") || (cmd.is_none() && flag == "help"))
        {
            if flag == "help" && args.next().is_some_and(|o| canonical_cmd(&o).is_none()) {
                return Err("unknown command".into());
            }
            return Ok(Err(HELP));
        }
        if inline.is_none()
            && cmd.is_none()
            && let Some(c) = canonical_cmd(flag)
        {
            cmd = Some(c);
            continue;
        }
        let active = *cmd.get_or_insert("check");
        if arg == "--" || !arg.starts_with('-') {
            if active == "registry" && registry.is_none() {
                registry = Some(arg);
                continue;
            }
            if active != "check" {
                return Err(format!("{active} does not take paths"));
            }
            if arg == "--" {
                paths.extend(args.map(PathBuf::from));
                break;
            }
            paths.push(PathBuf::from(arg));
            continue;
        }
        if flag != "--with" && (flags.contains(flag) || opts.contains_key(flag)) {
            return Err(format!("duplicate flag {flag}"));
        }
        let &(_, bare_ok, val_ok) = COMMANDS
            .iter()
            .find(|&&(c, _, _)| c == active)
            .ok_or_else(|| format!("unknown command {active}"))?;
        if inline.is_none() && bare_ok.split(' ').any(|f| f == flag) {
            flags.insert(flag.to_owned());
        } else if val_ok.split(' ').any(|f| f == flag) {
            let v = inline
                .map(str::to_owned)
                .or_else(|| args.next().filter(|n| !n.starts_with('-')))
                .ok_or_else(|| format!("{flag} requires a value"))?;
            if flag == "--with" {
                with.push(v);
            } else {
                opts.insert(flag.to_owned(), v);
            }
        } else {
            return Err(format!("{active} does not support {arg}"));
        }
    }
    let parsed = Parsed {
        cmd: cmd.unwrap_or("check"),
        flags,
        opts,
        with,
        paths,
        registry,
    };
    Ok(Ok(parsed))
}

#[expect(
    clippy::disallowed_methods,
    reason = "discovers the local repository and base ref"
)]
pub(crate) fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout)
        .ok()
        .map(|t| t.trim_end().to_owned())
}

fn workspace_paths(
    explicit: Option<&Path>,
    cwd: &Path,
) -> Result<(PathBuf, Option<PathBuf>), String> {
    if let Some(root) = explicit {
        let r = root
            .canonicalize()
            .map_err(|e| format!("--root {}: {e}", root.display()))?;
        return Ok((r.clone(), repository(&r).map(|(_, c)| c)));
    }
    Ok(repository(cwd).map_or_else(|| (cwd.to_path_buf(), None), |(r, c)| (r, Some(c))))
}

pub(crate) fn render_human(
    report: &GuardReport,
    verbose: bool,
    top: usize,
    out: &mut impl Write,
) -> io::Result<()> {
    let limit = if top == 0 { usize::MAX } else { top };
    let (mut rem, mut rules) = (limit, BTreeSet::new());
    for c in &report.checks {
        if let Some(s) = c.skipped {
            let ms = if verbose {
                format!(" ({}ms)", c.elapsed_ms)
            } else {
                String::new()
            };
            writeln!(out, "SKIP  {}{ms}: {s}", c.name)?;
        }
        if c.ok {
            if verbose && c.skipped.is_none() {
                writeln!(out, "PASS  {} ({}ms)", c.name, c.elapsed_ms)?;
            }
            continue;
        }
        let extra = if verbose {
            format!(" findings, {}ms", c.elapsed_ms)
        } else {
            String::new()
        };
        writeln!(out, "FAIL  {} ({}{extra})", c.name, c.violations.len())?;
        for v in c.violations.iter().take(rem) {
            if rules.insert(v.rule) {
                writeln!(out, "  [{}]", v.rule)?;
            }
            writeln!(out, "  {}", v.message)?;
            rem = rem.saturating_sub(1);
        }
    }
    if report.total_violations > limit {
        writeln!(
            out,
            "... +{} more (--top 0 for all)",
            report.total_violations.saturating_sub(limit)
        )?;
    }
    if report.ok {
        if let Some(r) = &report.cargo_fallback {
            writeln!(out, "Cargo metadata unavailable ({r})")?;
        }
        let ok = report.checks.iter().filter(|c| c.skipped.is_none()).count();
        let (n, ms, f, h) = (
            report.checks.len(),
            report.elapsed_ms,
            report.scan.files_scanned,
            report.scan.cache_hits,
        );
        writeln!(out, "OK {ok}/{n} guards ({ms}ms, files={f} hits={h})")?;
    }
    Ok(())
}

pub(crate) fn write_report<T: Serialize>(
    report: &T,
    json: bool,
    render: impl FnOnce(&T, &mut io::StdoutLock<'_>) -> io::Result<()>,
) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    let res = if json {
        serde_json::to_string_pretty(report)
            .map_err(io::Error::other)
            .and_then(|s| writeln!(stdout, "{s}"))
    } else {
        render(report, &mut stdout)
    };
    res.map_err(|e| format!("output: {e}"))
}

fn is_github_actions() -> bool {
    std::env::var("GITHUB_ACTIONS").is_ok_and(|v| v == "true")
}

pub(crate) fn rustup_toolchain() -> String {
    std::env::var("RUSTUP_TOOLCHAIN")
        .unwrap_or_else(|_err| norn_skeleton_guard::TOOLCHAIN.to_owned())
}

pub(crate) fn validate_proof_flags(p: &Parsed) -> Result<(), String> {
    if p.has("--no-proofs") && (p.has("--proofs") || p.has("--verus") || p.has("--spock")) {
        return Err("--no-proofs cannot be combined with --proofs, --verus, or --spock".into());
    }
    Ok(())
}

fn proof_stages(p: &Parsed) -> Stages {
    let verus = p.has("--verus");
    let spock = p.has("--spock");
    let controls = p.has("--controls");
    if !verus && !spock && !controls {
        return Stages::BOTH;
    }
    Stages {
        verus,
        spock,
        controls,
    }
}

pub(crate) fn run_proof_stage(
    root: &Path,
    p: &Parsed,
    cache: Option<&Path>,
) -> Result<proofs::Report, String> {
    let mode = if p.has("--cached-only") {
        proofs::Mode::CachedOnly
    } else {
        proofs::Mode::Run
    };
    let opts = proofs::Options {
        cache,
        cold: p.has("--cold"),
        stages: proof_stages(p),
        mode,
        jobs: p.jobs()?,
        spock: p.path("--spock-bin"),
    };
    proofs::run(root, &opts)
}

pub(crate) fn render_proofs(report: &proofs::Report, out: &mut impl Write) -> io::Result<()> {
    for u in &report.units {
        match u.outcome {
            Outcome::Missing => writeln!(out, "MISS  {}", u.id)?,
            Outcome::Failed => {
                let detail = u.failure.as_deref().unwrap_or("failed");
                writeln!(out, "FAIL  {}: {detail}", u.id)?;
            }
            Outcome::Cached | Outcome::Proved => {}
        }
    }
    writeln!(
        out,
        "proofs: {} units, {} cached, {} proved, {} failed, {} missing ({}ms) key {}",
        report.units.len(),
        report.count(Outcome::Cached),
        report.count(Outcome::Proved),
        report.count(Outcome::Failed),
        report.count(Outcome::Missing),
        report.elapsed_ms,
        report.key
    )
}

#[expect(
    clippy::disallowed_methods,
    reason = "invokes bun lockfile and name-gate scripts for Stage 2 of norn-gate check"
)]
fn run_locks_stage(
    root: &Path,
    p: &Parsed,
    base: Option<&str>,
    json: bool,
) -> Result<Vec<&'static str>, String> {
    let mut failed = Vec::new();
    if !p.has("--no-fmt") && git(root, &["rev-parse", "--git-dir"]).is_some() {
        let changed = local::changed_paths(root, base)?;
        if !local::run_rustfmt_changed(root, &changed, json)? {
            failed.push("rustfmt");
        }
    }
    let mut moon = Command::new("bun");
    moon.args(["scripts/ci/moon-crates.ts", "--check", "--check-locks"]);
    if !local::run_tool(root, &mut moon, json)? {
        failed.push("moon-crates");
    }
    let mut name_gate = Command::new("bun");
    if let Some(b) = base {
        if b.starts_with('-') {
            return Err("invalid --base revision".to_owned());
        }
        name_gate.args(["scripts/ci/name-gate.ts", "changed", "--base", b]);
    } else {
        name_gate.args(["scripts/ci/name-gate.ts", "tree"]);
    }
    if !local::run_tool(root, &mut name_gate, json)? {
        failed.push("name-gate");
    }
    Ok(failed)
}

#[expect(
    clippy::disallowed_methods,
    reason = "invokes cargo check or clippy for Stage 4 of norn-gate check"
)]
fn run_cargo_stage(root: &Path, clippy: bool, json: bool) -> Result<bool, String> {
    let mut cmd = Command::new("cargo");
    cmd.env("RUSTUP_TOOLCHAIN", rustup_toolchain());
    if clippy {
        cmd.args(["clippy", "--workspace", "--", "-D", "warnings"]);
    } else {
        cmd.args(["check", "--workspace"]);
    }
    local::run_tool(root, &mut cmd, json)
}

#[derive(Serialize)]
struct CheckReport<'a> {
    ok: bool,
    elapsed_ms: u128,
    guards: &'a GuardReport,
    locks_ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    proofs: Option<&'a proofs::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cargo_ok: Option<bool>,
}

fn normalize_paths(
    root: &Path,
    base_dir: &Path,
    raw_paths: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::with_capacity(raw_paths.len());
    for raw in raw_paths {
        let mut norm = PathBuf::new();
        for part in base_dir.join(raw).components() {
            match part {
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    norm.pop();
                }
                std::path::Component::Prefix(_)
                | std::path::Component::RootDir
                | std::path::Component::Normal(_) => {
                    norm.push(part.as_os_str());
                }
            }
        }
        if !norm.starts_with(root) {
            return Err(format!("path outside workspace: {}", norm.display()));
        }
        paths.push(norm);
    }
    Ok(paths)
}

fn run_check(
    root: &Path,
    cwd: &Path,
    p: &Parsed,
    base: Option<&str>,
    cache: Option<&Path>,
) -> Result<bool, String> {
    validate_proof_flags(p)?;
    if p.has("--no-cargo") && p.has("--clippy") {
        return Err("--no-cargo cannot be combined with --clippy".into());
    }
    let started = Instant::now();
    let json = p.has("--json");
    let in_gha = is_github_actions();
    let only: Vec<_> = p
        .opt("--only")
        .map_or_else(Vec::new, |s| s.split(',').map(str::trim).collect());
    let has_only = !only.is_empty();
    let explicit_proofs = p.has("--proofs") || p.has("--verus") || p.has("--spock");
    let base_dir = if p.path("--root").is_some() {
        root
    } else {
        cwd
    };
    let paths = normalize_paths(root, base_dir, &p.paths)?;
    let opts = workspace::Options {
        base,
        cache,
        no_cargo: p.has("--no-cargo"),
        only: &only,
        paths: &paths,
        jobs: p.jobs()?,
    };
    let guards = workspace::run(root, &opts)?;
    let run_locks = !has_only && !p.has("--no-locks") && !in_gha;
    let failed_locks = if run_locks {
        run_locks_stage(root, p, base, json)?
    } else {
        Vec::new()
    };
    let locks_ok = failed_locks.is_empty();
    let run_proofs = !p.has("--no-proofs") && (explicit_proofs || (!has_only && !in_gha));
    let proofs_report = if run_proofs {
        Some(run_proof_stage(root, p, cache)?)
    } else {
        None
    };
    let run_cargo = !p.has("--no-cargo") && !has_only && !in_gha;
    let cargo_ok = if run_cargo {
        Some(run_cargo_stage(root, p.has("--clippy"), json)?)
    } else {
        None
    };
    let ok = guards.ok
        && locks_ok
        && proofs_report.as_ref().is_none_or(|r| r.ok)
        && cargo_ok.unwrap_or(true);
    let report = CheckReport {
        ok,
        elapsed_ms: started.elapsed().as_millis(),
        guards: &guards,
        locks_ok,
        proofs: proofs_report.as_ref(),
        cargo_ok,
    };
    let top = p.top()?;
    let verbose = p.has("--verbose");
    let clippy = p.has("--clippy");
    write_report(&report, json, |rep, out| {
        render_human(rep.guards, verbose, top, out)?;
        if run_locks {
            if rep.locks_ok {
                writeln!(out, "PASS  locks (fmt/moon-crates/name-gate)")?;
            } else {
                writeln!(out, "FAIL  locks ({})", failed_locks.join(", "))?;
            }
        }
        if let Some(pr) = rep.proofs {
            render_proofs(pr, out)?;
        }
        if let Some(c_ok) = rep.cargo_ok {
            let label = if clippy {
                "cargo clippy --workspace -- -D warnings"
            } else {
                "cargo check --workspace"
            };
            writeln!(out, "{}  {label}", if c_ok { "PASS" } else { "FAIL" })?;
        }
        if run_locks || rep.proofs.is_some() || rep.cargo_ok.is_some() {
            writeln!(
                out,
                "{} check ({}ms)",
                if rep.ok { "OK" } else { "FAIL" },
                rep.elapsed_ms
            )?;
        }
        Ok(())
    })?;
    Ok(ok)
}

#[derive(Serialize)]
struct BoundProofReport<'a> {
    binding: norn_skeleton_guard::assurance::Binding,
    #[serde(flatten)]
    replay: &'a proofs::Report,
}

fn write_controls_file(path: &Path, controls: &proofs::ControlsReport) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let payload = serde_json::to_string_pretty(controls).map_err(|e| e.to_string())?;
    std::fs::write(path, format!("{payload}\n"))
        .map_err(|e| format!("write {}: {e}", path.display()))
}

fn run_prove(root: &Path, p: &Parsed) -> Result<bool, String> {
    if p.has("--bind") && (!p.has("--json") || p.has("--print-key")) {
        return Err("--bind requires a JSON replay report".to_owned());
    }
    if p.has("--bind") && p.has("--controls") {
        return Err("--bind cannot be combined with --controls".to_owned());
    }
    if p.path("--controls-out").is_some() && !p.has("--controls") {
        return Err("--controls-out requires --controls".to_owned());
    }
    let initial = p
        .has("--bind")
        .then(|| norn_skeleton_guard::assurance::binding(root))
        .transpose()?;
    let mode = if p.has("--print-key") {
        proofs::Mode::PrintKey
    } else if p.has("--cached-only") {
        proofs::Mode::CachedOnly
    } else {
        proofs::Mode::Run
    };
    if !matches!(mode, proofs::Mode::PrintKey) {
        let opts = workspace::Options {
            no_cargo: true,
            only: &["verus-manifest"],
            ..workspace::Options::default()
        };
        let rep = workspace::run(root, &opts)?;
        if !p.has("--json") || !rep.ok {
            write_report(&rep, p.has("--json"), |v, out| {
                render_human(v, false, 20, out)
            })?;
        }
        if !rep.ok {
            return Ok(false);
        }
    }
    let cache = resolve_cache_dir(root, p.path("--cache-dir"), p.has("--no-cache"));
    let opts = proofs::Options {
        cache: cache.as_deref(),
        cold: p.has("--cold"),
        stages: proof_stages(p),
        mode,
        jobs: p.jobs()?,
        spock: p.path("--spock-bin"),
    };
    let report = proofs::run(root, &opts)?;
    if let Some(controls_path) = p.path("--controls-out")
        && let Some(controls) = &report.controls
    {
        write_controls_file(controls_path, controls)?;
    }
    let controls_only_json = p.has("--controls")
        && !p.has("--verus")
        && !p.has("--spock")
        && p.has("--json")
        && p.path("--controls-out").is_none();
    let mut out = io::stdout().lock();
    if controls_only_json {
        if let Some(controls) = &report.controls {
            let line = serde_json::to_string_pretty(controls).map_err(|e| e.to_string())?;
            writeln!(out, "{line}").map_err(|e| e.to_string())?;
        } else {
            let mut err = io::stderr().lock();
            render_proofs(&report, &mut err).map_err(|e| e.to_string())?;
        }
    } else if p.has("--json") {
        let line = if let Some(binding) = initial {
            if binding != norn_skeleton_guard::assurance::binding(root)? {
                return Err("engine sources changed during proof replay".to_owned());
            }
            serde_json::to_string_pretty(&BoundProofReport {
                binding,
                replay: &report,
            })
        } else {
            serde_json::to_string_pretty(&report)
        }
        .map_err(|e| e.to_string())?;
        writeln!(out, "{line}").map_err(|e| e.to_string())?;
    } else if matches!(mode, proofs::Mode::PrintKey) {
        writeln!(out, "{}", report.key).map_err(|e| e.to_string())?;
    } else {
        render_proofs(&report, &mut out).map_err(|e| e.to_string())?;
    }
    let failures = report.failures();
    if !failures.is_empty() {
        return Err(failures.join("; "));
    }
    Ok(report.ok)
}

fn run_assurance(
    root: &Path,
    p: &Parsed,
    cache: Option<&Path>,
    base: Option<&str>,
) -> Result<bool, String> {
    let requested = p.has("--verus") || p.has("--spock");
    if !requested && (p.has("--cached-only") || p.has("--cold") || p.path("--spock-bin").is_some())
    {
        return Err("select --verus or --spock to replay evidence".to_owned());
    }
    let proof_options = proofs::Options {
        cache,
        cold: p.has("--cold"),
        stages: proof_stages(p),
        mode: if p.has("--cached-only") {
            proofs::Mode::CachedOnly
        } else {
            proofs::Mode::Run
        },
        jobs: p.jobs()?,
        spock: p.path("--spock-bin"),
    };
    let selectors = [p.opt("--entry"), p.opt("--profile"), p.opt("--observer")];
    let selection = match selectors {
        [Some(entry), Some(profile), Some(observer)] => {
            Some(norn_skeleton_guard::assurance::JourneySelection {
                entry,
                profile,
                observer,
            })
        }
        [None, None, None] => None,
        _ => return Err("--entry, --profile and --observer must be provided together".into()),
    };
    norn_skeleton_guard::assurance::run(
        root,
        &workspace::Options {
            base,
            cache,
            jobs: p.jobs()?,
            ..workspace::Options::default()
        },
        requested.then_some(&proof_options),
        p.has("--require-complete"),
        p.has("--json"),
        selection.as_ref(),
    )
}

fn run(p: &Parsed) -> Result<bool, String> {
    if p.cmd == "registry" {
        let name = p
            .registry
            .as_deref()
            .ok_or("registry requires boundaries, laws or verus-specs")?;
        if name == "verus-specs" {
            let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
            let (root, _) = workspace_paths(p.path("--root"), &cwd)?;
            write_report(&proofs::specification_digests(&root)?, true, |_, _| Ok(()))?;
            return Ok(true);
        }
        return norn_skeleton_guard::print_registry(name);
    }
    let cwd = std::env::current_dir().map_err(|e| format!("cwd: {e}"))?;
    let (root, common) = workspace_paths(p.path("--root"), &cwd)?;
    let resolve_base = || {
        p.opt("--base")
            .map(str::to_owned)
            .or_else(|| std::env::var("NORN_CI_BASE").ok())
            .or_else(|| {
                ["oss/main", "origin/main"]
                    .into_iter()
                    .find(|b| {
                        git(
                            &root,
                            &[
                                "rev-parse",
                                "--verify",
                                "--quiet",
                                &format!("{b}^{{commit}}"),
                            ],
                        )
                        .is_some()
                    })
                    .map(str::to_owned)
            })
    };
    let resolve_cache = || {
        resolve_cache_dir_from_common(
            &root,
            common.as_deref(),
            p.path("--cache-dir"),
            p.has("--no-cache"),
        )
    };
    match p.cmd {
        "prove" => run_prove(&root, p),
        "assurance" => run_assurance(
            &root,
            p,
            resolve_cache().as_deref(),
            resolve_base().as_deref(),
        ),
        "runnable-status" => runnable_status::run(&root, p.path("--junit")),
        "rivetkit-channel" => norn_skeleton_guard::ci::rivetkit_channel::run(
            &root,
            p.opt("--base"),
            p.has("--require-lock"),
        ),
        "zen-dependency-tree" => {
            norn_skeleton_guard::ci::zen_tree::run(&root, p.path("--pin"), p.path("--fixture"))
        }
        "public-api-boundary" => {
            norn_skeleton_guard::ci::public_api_boundary::run(&root, p.opt("--toolchain"))
        }
        "size-budget" => norn_skeleton_guard::ci::size_budget::run(&root, p.path("--check")),
        "check" => {
            norn_skeleton_guard::load_crates(&root)?;
            let (base, cache) = (resolve_base(), resolve_cache());
            run_check(&root, &cwd, p, base.as_deref(), cache.as_deref())
        }
        "lint" | "local" => {
            norn_skeleton_guard::load_crates(&root)?;
            local::run(
                &root,
                p,
                resolve_base().as_deref(),
                resolve_cache().as_deref(),
            )
        }
        other => Err(format!("unknown command {other}")),
    }
}

fn main() -> ExitCode {
    let result = match parse_cli(std::env::args().skip(1)) {
        Ok(Ok(parsed)) => run(&parsed),
        Ok(Err(help)) => writeln!(io::stdout().lock(), "{help}")
            .map(|()| true)
            .map_err(|e| format!("output: {e}")),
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
