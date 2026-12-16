#![doc = " Cargo-free local stages (`local` and `lint`) and optional Cargo checks."]

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

use norn_skeleton_guard::ast_guards::lint_config;
use norn_skeleton_guard::workspace;

use super::{
    Parsed, render_human, render_proofs, run_proof_stage, rustup_toolchain, validate_proof_flags,
    write_report,
};

#[expect(
    clippy::disallowed_methods,
    reason = "enumerates Git paths for local checks"
)]
fn git(root: &Path, args: &[&str]) -> Result<Vec<PathBuf>, String> {
    let out = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|e| format!("git {args:?}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8(out.stdout)
        .map_err(|e| e.to_string())?
        .split_terminator('\0')
        .map(PathBuf::from)
        .collect())
}

pub(super) fn changed_paths(root: &Path, base: Option<&str>) -> Result<BTreeSet<PathBuf>, String> {
    let mut paths: BTreeSet<_> = git(root, &["ls-files", "--others", "--exclude-standard", "-z"])?
        .into_iter()
        .collect();
    if super::git(root, &["rev-parse", "--verify", "--quiet", "HEAD"]).is_some() {
        if let Some(base) = base {
            let cmp = format!("{base}...HEAD");
            if cmp.starts_with('-') {
                return Err("invalid --base revision".to_owned());
            }
            paths.extend(git(root, &["diff", "--name-only", "-z", &cmp, "--"])?);
        }
        paths.extend(git(root, &["diff", "--name-only", "-z", "HEAD", "--"])?);
    }
    paths.retain(|x| {
        !x.iter()
            .any(|c| matches!(c.to_str(), Some("node_modules" | "target")))
            && root.join(x).symlink_metadata().is_ok_and(|m| m.is_file())
    });
    Ok(paths)
}

#[expect(
    clippy::disallowed_methods,
    reason = "invokes rustfmt on changed Rust files"
)]
pub(super) fn run_rustfmt_changed(
    root: &Path,
    paths: &BTreeSet<PathBuf>,
    json: bool,
) -> Result<bool, String> {
    let rust: Vec<_> = paths
        .iter()
        .filter(|x| x.extension().is_some_and(|e| e == "rs"))
        .collect();
    let mut ok = true;
    for chunk in rust.chunks(128) {
        let mut cmd = Command::new("rustfmt");
        cmd.env("RUSTUP_TOOLCHAIN", rustup_toolchain())
            .args([
                "--edition",
                "2024",
                "--check",
                "--config",
                "skip_children=true",
                "--",
            ])
            .args(chunk);
        ok &= run_tool(root, &mut cmd, json)?;
    }
    Ok(ok)
}

pub(super) fn run_tool(root: &Path, cmd: &mut Command, json: bool) -> Result<bool, String> {
    cmd.current_dir(root);
    if json {
        cmd.stdout(Stdio::from(io::stderr()));
    }
    cmd.status()
        .map(|s| s.success())
        .map_err(|e| format!("run {}: {e}", cmd.get_program().display()))
}

#[expect(
    clippy::disallowed_methods,
    clippy::too_many_lines,
    reason = "invokes rustfmt and optional cargo/bun preflight across local modes"
)]
pub(super) fn run(
    root: &Path,
    p: &Parsed,
    base: Option<&str>,
    cache: Option<&Path>,
) -> Result<bool, String> {
    validate_proof_flags(p)?;
    let (is_local, is_fast, is_merge, is_ci) = (
        p.cmd == "local",
        p.has("--fast") || p.has("--no-cargo"),
        p.has("--merge"),
        p.has("--ci"),
    );
    if !p.with.is_empty() && !is_merge {
        return Err("--with requires local --merge".into());
    }
    let cargo_cmds: Vec<&'static str> = ["check", "clippy", "test"]
        .into_iter()
        .filter(|c| p.has(&format!("--{c}")))
        .collect();
    if is_fast && !cargo_cmds.is_empty() {
        return Err(
            "--fast/--no-cargo cannot be combined with --check, --clippy, or --test".into(),
        );
    }
    if is_merge || is_ci {
        let base = base.ok_or("preflight needs a fetched base ref")?;
        if is_merge {
            let mut hook = Command::new("bun");
            hook.args(["scripts/githooks/pre-push.ts", "--merge", base])
                .args(&p.with)
                .env(
                    "NORN_GATE_BIN",
                    std::env::current_exe().map_err(|e| e.to_string())?,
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
        .ok_or_else(|| format!("fetch comparison base {base:?} before preflight"))?;
        let mut ok = true;
        for group in ["core", "checks", "native-1", "native-2"] {
            let mut cmd = Command::new("bun");
            cmd.args(["scripts/ci/moon-group.ts", group, "--summary", "detailed"])
                .env("NORN_CI_SCOPE", "affected")
                .env("NORN_CI_BASE", &pin)
                .env("NORN_GUARD_CACHE_HIT", "false")
                .env("RUSTUP_TOOLCHAIN", norn_skeleton_guard::TOOLCHAIN);
            ok &= run_tool(root, &mut cmd, false)?;
        }
        return Ok(ok);
    }
    let (start, jobs, json, top) = (Instant::now(), p.jobs()?, p.has("--json"), p.top()?);
    let paths = changed_paths(root, base)?;
    let only: &[&str] = if is_local {
        &[]
    } else {
        &["production-ast", "source-comments"]
    };
    let guards = workspace::run(
        root,
        &workspace::Options {
            base,
            cache,
            no_cargo: true,
            only,
            jobs,
            ..workspace::Options::default()
        },
    )?;
    let config: Vec<_> = paths
        .iter()
        .filter(|x| {
            matches!(
                x.extension().and_then(std::ffi::OsStr::to_str),
                Some("json" | "toml")
            )
        })
        .cloned()
        .collect();
    let violations = lint_config(root, &config)?;
    let mut ok = guards.ok && violations.is_empty();
    if p.has("--fmt") || (!p.has("--no-fmt") && is_local) {
        ok &= run_rustfmt_changed(root, &paths, json)?;
    }
    let run_proofs = is_local
        && !p.has("--no-proofs")
        && (p.has("--proofs") || p.has("--verus") || p.has("--spock"));
    let proofs_report = if run_proofs {
        let rep = run_proof_stage(root, p, cache)?;
        ok &= rep.ok;
        Some(rep)
    } else {
        None
    };
    if is_local && !is_fast && ok {
        for sub in cargo_cmds {
            let mut cargo = Command::new("cargo");
            cargo
                .env("RUSTUP_TOOLCHAIN", rustup_toolchain())
                .arg(sub)
                .arg("--workspace");
            if let Some(j) = jobs {
                cargo.args(["--jobs", &j.to_string()]);
            }
            if sub == "check" {
                cargo.arg("--all-targets");
            } else if sub == "clippy" {
                cargo.args(["--all-targets", "--", "-D", "warnings"]);
            }
            ok &= run_tool(root, &mut cargo, json)?;
        }
    }
    let mut payload = serde_json::json!({
        "ok": ok,
        "guards": &guards,
        "violations": &violations,
        "elapsed_ms": start.elapsed().as_millis(),
    });
    if let (Some(rep), Some(obj)) = (&proofs_report, payload.as_object_mut()) {
        obj.insert(
            "proofs".to_owned(),
            serde_json::to_value(rep).map_err(|e| e.to_string())?,
        );
    }
    write_report(&payload, json, |_, out| {
        render_human(&guards, false, top, out)?;
        if let Some(rep) = &proofs_report {
            render_proofs(rep, out)?;
        }
        for f in violations
            .iter()
            .take(if top == 0 { usize::MAX } else { top })
        {
            writeln!(out, "{f}")?;
        }
        writeln!(out, "total: {}ms", start.elapsed().as_millis())
    })?;
    Ok(ok)
}
