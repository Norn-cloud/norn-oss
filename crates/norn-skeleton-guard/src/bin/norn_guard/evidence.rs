//! Replay selected evidence on a build host. A successful process without
//! corresponding proof or exploration results is insufficient.
use super::local::BuildTool;
use norn_skeleton_guard::ci::cache::resolve_cache_dir;
use norn_skeleton_guard::proofs::{self, Outcome, Stages};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Prove,
    Explore,
}

impl Mode {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Prove => "prove",
            Self::Explore => "explore",
        }
    }
}

#[derive(Default)]
pub(super) struct Args {
    pub(super) root: Option<PathBuf>,
    stages: Stages,
    cold: bool,
    mode: proofs::Mode,
    spock: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    no_cache: bool,
    jobs: Option<usize>,
    json: bool,
}

impl Args {
    pub(super) fn flag(
        &mut self,
        mode: Mode,
        flag: &str,
        bare: bool,
        value: &mut impl FnMut() -> Result<String, String>,
    ) -> Result<bool, String> {
        if flag == "--root" {
            self.root = Some(value()?.into());
            return Ok(true);
        }
        if matches!(mode, Mode::Explore) {
            return Ok(false);
        }
        match flag {
            "--verus" if bare => self.stages.verus = true,
            "--spock" if bare => self.stages.spock = true,
            "--spock-bin" => self.spock = Some(value()?.into()),
            "--cold" if bare => self.cold = true,
            "--cached-only" if bare => self.mode = proofs::Mode::CachedOnly,
            "--print-key" if bare => self.mode = proofs::Mode::PrintKey,
            "--cache-dir" => self.cache_dir = Some(value()?.into()),
            "--no-cache" if bare => self.no_cache = true,
            "--json" if bare => self.json = true,
            "--jobs" => self.jobs = Some(super::jobs(&value()?)?),
            _ => return Ok(false),
        }
        Ok(true)
    }
}

pub(super) fn run(root: &Path, mode: Mode, args: &Args) -> Result<bool, String> {
    if !matches!(args.mode, proofs::Mode::PrintKey) {
        let mut check = super::CheckArgs {
            no_cargo: true,
            only: Some("verus-manifest".to_owned()),
            ..super::CheckArgs::default()
        };
        check.workspace.root = Some(root.to_owned());
        if !super::run(super::Cli {
            config: None,
            command: super::CliCommand::Check(check),
        })? {
            return Ok(false);
        }
    }
    match mode {
        Mode::Prove => prove(root, args),
        Mode::Explore => explore(root),
    }
}

fn capture(root: &Path, tool: BuildTool, args: &[&str]) -> Result<String, String> {
    let name = tool.name();
    let output = tool
        .command()
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|error| format!("{name} unavailable: {error}"))?;
    io::stderr()
        .write_all(&output.stderr)
        .map_err(|e| e.to_string())?;
    io::stdout()
        .write_all(&output.stdout)
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("{name} failed with {}", output.status));
    }
    String::from_utf8(output.stdout).map_err(|e| e.to_string())
}

fn prove(root: &Path, args: &Args) -> Result<bool, String> {
    let stages = if args.stages.verus || args.stages.spock {
        args.stages
    } else {
        Stages {
            verus: true,
            spock: true,
        }
    };
    let cache = resolve_cache_dir(root, args.cache_dir.as_deref(), args.no_cache);
    let report = proofs::run(
        root,
        &proofs::Options {
            cache: cache.as_deref(),
            cold: args.cold,
            stages,
            mode: args.mode,
            jobs: args.jobs,
            spock: args.spock.as_deref(),
        },
    )?;
    let mut out = io::stdout().lock();
    if args.json {
        let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        writeln!(out, "{json}").map_err(|e| e.to_string())?;
    } else if matches!(args.mode, proofs::Mode::PrintKey) {
        writeln!(out, "{}", report.key).map_err(|e| e.to_string())?;
    } else {
        for unit in &report.units {
            if matches!(unit.outcome, Outcome::Missing) {
                writeln!(out, "MISS  {}", unit.id).map_err(|e| e.to_string())?;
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
        .map_err(|e| e.to_string())?;
    }
    let failures = report.failures();
    if !failures.is_empty() {
        return Err(failures.join("; "));
    }
    Ok(report.ok)
}

fn explore(root: &Path) -> Result<bool, String> {
    let result = capture(
        root,
        BuildTool::Cargo,
        &[
            "test",
            "--locked",
            "-p",
            "norn-kernel",
            "--test",
            "suites",
            "stateright_",
            "--",
            "--format",
            "pretty",
            "--color",
            "never",
            "--test-threads=1",
        ],
    )?;
    check_models(&result)?;
    writeln!(
        io::stderr().lock(),
        "Bounded kernel exploration passed. Hosted progress remains unknown."
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

const MODELS: &[&str] = &[
    "action_commit::stateright_approval::stateright_approval",
    "outbox_ledger::stateright_operation_ledger_verifies_invariants_reachability_and_fence_bypass",
    "stateright_admission::stateright_admission",
    "stateright_ifc_migration::stateright_ifc_pair_and_reveal_migration",
    "stateright_timer_overlay::stateright_commit_overlay_bfs_and_host_parity",
    "stateright_timer_overlay::stateright_timer_schedule_bfs_and_host_parity",
];

fn check_models(result: &str) -> Result<(), String> {
    for case in MODELS {
        let expected = format!("test {case} ... ok");
        if !result.lines().any(|line| line.trim_end() == expected) {
            return Err(format!("missing bounded exploration result for {case}"));
        }
    }
    Ok(())
}
