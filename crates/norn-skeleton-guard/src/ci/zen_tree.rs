//! Vendored zen dependency-tree gate.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::ZenPin;

const DEFAULT_PIN: &str = "crates/norn-skeleton-guard/zen-pin.json";

#[expect(
    clippy::disallowed_methods,
    reason = "runs rustc/cargo for zen dependency-tree gate"
)]
fn cmd_stdout(root: Option<&Path>, bin: &str, args: &[&str]) -> Result<String, String> {
    let mut cmd = Command::new(bin);
    if let Some(dir) = root {
        cmd.current_dir(dir);
    }
    let out = cmd
        .args(args)
        .output()
        .map_err(|e| format!("run {bin}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{bin} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn tree_cmd(
    root: &Path,
    target: &str,
    consumers: &[String],
    extra: &[&str],
) -> Result<String, String> {
    let mut args = vec!["tree", "--locked", "-e", "normal,build", "--target", target];
    args.extend_from_slice(extra);
    for c in consumers {
        args.extend(["-p", c.as_str()]);
    }
    cmd_stdout(Some(root), "cargo", &args)
}

fn log(out: &mut String, args: std::fmt::Arguments<'_>) {
    if out.write_fmt(args).is_ok() {
        out.push('\n');
    }
}

fn check_zen_lines(
    pin: &ZenPin,
    ws_root: &str,
    target: &str,
    tree: &BTreeSet<String>,
    out: &mut String,
) -> bool {
    let zen: Vec<&str> = tree
        .iter()
        .map(String::as_str)
        .filter(|l| l.starts_with("zen-") || l.starts_with("zen_"))
        .collect();
    if zen.is_empty() {
        log(
            out,
            format_args!("::error::{target}: no zen-* package in tree"),
        );
        return true;
    }
    let mut fail = false;
    for line in zen {
        let name = line.split(' ').next().unwrap_or("");
        let mut feats: Vec<&str> = line
            .rsplit_once('|')
            .map_or("", |(_, f)| f)
            .split(',')
            .filter(|s| !s.is_empty())
            .collect();
        feats.sort_unstable();
        let actual = feats.join(",");
        let (Some(prof), Some(dir)) = (pin.profile.get(name), pin.vendor.crates.get(name)) else {
            log(
                out,
                format_args!("::error::{target}: `{name}` not in Norn zen profile"),
            );
            fail = true;
            continue;
        };
        let expected: String = prof.iter().cloned().collect::<Vec<_>>().join(",");
        let mut ok = true;
        if actual != expected {
            log(
                out,
                format_args!("::error::{target}: `{name}` features [{actual}] != [{expected}]"),
            );
            (fail, ok) = (true, false);
        }
        if !line.contains(&format!(" ({ws_root}/{}/{dir})|", pin.vendor.path)) {
            log(
                out,
                format_args!(
                    "::error::{target}: `{name}` is not vendored at {ws_root}/{}/{dir}",
                    pin.vendor.path
                ),
            );
            (fail, ok) = (true, false);
        }
        if ok {
            log(out, format_args!("ok {name} [{actual}]"));
        }
    }
    fail
}

fn check_with(
    pin_path: &Path,
    ws_root: &str,
    host: &str,
    is_fixture: bool,
    resolve: impl Fn(&str, &[String]) -> Result<String, String>,
    explain: impl Fn(&str, &[String], &str) -> String,
) -> (bool, String) {
    let mut out = String::new();
    let pin = match std::fs::read_to_string(pin_path)
        .map_err(|e| e.to_string())
        .and_then(|t| ZenPin::parse(&t).map_err(|e| e.0))
    {
        Ok(p) => p,
        Err(err) => {
            log(&mut out, format_args!("::error::{err}"));
            return (false, out);
        }
    };
    let mut fail = false;
    for target in [host, "wasm32-unknown-unknown"] {
        log(
            &mut out,
            format_args!("== {target}: {}", pin.tree_gate.consumers.join(" ")),
        );
        let raw = match resolve(target, &pin.tree_gate.consumers) {
            Ok(r) => r,
            Err(err) => {
                log(&mut out, format_args!("::error::{err}"));
                return (false, out);
            }
        };
        let tree: BTreeSet<String> = raw
            .lines()
            .map(|l| l.strip_suffix(" (*)").unwrap_or(l).to_owned())
            .filter(|l| !l.is_empty())
            .collect();
        let mut bans: Vec<&str> = pin.tree_gate.forbidden.iter().map(String::as_str).collect();
        if target.starts_with("wasm32-") {
            bans.extend(pin.tree_gate.forbidden_wasm32.iter().map(String::as_str));
        }
        log(
            &mut out,
            format_args!("checking {} banned crates: {}", bans.len(), bans.join(" ")),
        );
        for krate in &bans {
            let prefix = format!("{krate} v");
            let hits: Vec<&str> = tree
                .iter()
                .map(String::as_str)
                .filter(|l| l.starts_with(&prefix))
                .collect();
            if !hits.is_empty() {
                log(
                    &mut out,
                    format_args!(
                        "::error::{target}: forbidden crate `{krate}`: {}",
                        hits.join("; ")
                    ),
                );
                fail = true;
                if !is_fixture {
                    out.push_str(&explain(target, &pin.tree_gate.consumers, krate));
                }
            }
        }
        fail |= check_zen_lines(&pin, ws_root, target, &tree, &mut out);
    }
    if fail {
        out.push_str("zen dependency-tree gate FAILED.\n");
        return (false, out);
    }
    log(
        &mut out,
        format_args!(
            "zen dependency-tree gate passed for {} ({} = {}).",
            pin.vendor.path, pin.fork.tag, pin.fork.commit
        ),
    );
    (true, out)
}

#[must_use]
pub fn check_fixture(root: &Path, pin_path: &Path, fixture_text: &str) -> (bool, String) {
    check_with(
        pin_path,
        &root.to_string_lossy(),
        "native-fixture",
        true,
        |_, _| Ok(fixture_text.to_owned()),
        |_, _, _| String::new(),
    )
}

pub fn run(root: &Path, pin: Option<&Path>, fixture: Option<&Path>) -> Result<bool, String> {
    let pin_path = pin.map_or_else(|| root.join(DEFAULT_PIN), Path::to_path_buf);
    let fixture_path = fixture.map(Path::to_path_buf).or_else(|| {
        std::env::var_os("ZEN_TREE_FIXTURE")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
    });
    let (ok, output) = if let Some(fp) = fixture_path {
        check_fixture(
            root,
            &pin_path,
            &std::fs::read_to_string(&fp).map_err(|e| format!("{}: {e}", fp.display()))?,
        )
    } else {
        let host = cmd_stdout(None, "rustc", &["-vV"])?
            .lines()
            .find_map(|l| l.strip_prefix("host: ").map(str::trim))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| "cannot determine rustc host triple".to_owned())?;
        let raw = cmd_stdout(
            Some(root),
            "cargo",
            &["metadata", "--locked", "--no-deps", "--format-version", "1"],
        )?;
        let ws_root = serde_json::from_str::<Value>(&raw)
            .map_err(|e| format!("parse cargo metadata: {e}"))?
            .get("workspace_root")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "cargo metadata missing workspace_root".to_owned())?;
        check_with(
            &pin_path,
            &ws_root,
            &host,
            false,
            |t, c| {
                tree_cmd(
                    root,
                    t,
                    c,
                    &["--no-dedupe", "--prefix", "none", "-f", "{p}|{f}"],
                )
            },
            |t, c, k| {
                tree_cmd(root, t, c, &["-i", k])
                    .map_or_default(|s| s.lines().take(40).collect::<Vec<_>>().join("\n") + "\n")
            },
        )
    };
    io::stdout()
        .lock()
        .write_all(output.as_bytes())
        .map_err(|e| format!("output error: {e}"))?;
    Ok(ok)
}
