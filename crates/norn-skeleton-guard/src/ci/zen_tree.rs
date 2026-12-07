//! Vendored zen dependency-tree gate (replaces `scripts/zen-dependency-tree.sh`).

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

const DEFAULT_PIN: &str = "crates/norn-skeleton-guard/zen-pin.json";

struct PinConfig {
    tag: String,
    commit: String,
    vendor_path: String,
    vendor_crates: BTreeMap<String, String>,
    profile: BTreeMap<String, String>,
    consumers: Vec<String>,
    forbidden: Vec<String>,
    forbidden_wasm32: Vec<String>,
}

fn require_string(value: &Value, pointer: &str, pin: &Path) -> Result<String, String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{} : {pointer} must be a non-empty string", pin.display()))
}

fn require_string_list(value: &Value, pointer: &str, pin: &Path) -> Result<Vec<String>, String> {
    let arr = value
        .pointer(pointer)
        .and_then(Value::as_array)
        .ok_or_else(|| {
            format!(
                "{}: {pointer} must be a non-empty string array",
                pin.display()
            )
        })?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            format!(
                "{}: {pointer} must be a non-empty string array",
                pin.display()
            )
        })?;
        out.push(s.to_owned());
    }
    if out.is_empty() {
        return Err(format!("{}: {pointer} is empty", pin.display()));
    }
    Ok(out)
}

fn load_pin(pin: &Path) -> Result<PinConfig, String> {
    let text = std::fs::read_to_string(pin).map_err(|err| format!("{}: {err}", pin.display()))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|err| format!("{}: {err}", pin.display()))?;
    let tag = require_string(&value, "/fork/tag", pin)?;
    let commit = require_string(&value, "/fork/commit", pin)?;
    let vendor_path = require_string(&value, "/vendor/path", pin)?;
    let consumers = require_string_list(&value, "/tree_gate/consumers", pin)?;
    let forbidden = require_string_list(&value, "/tree_gate/forbidden", pin)?;
    let forbidden_wasm32 = require_string_list(&value, "/tree_gate/forbidden_wasm32", pin)?;

    let mut vendor_crates = BTreeMap::new();
    if let Some(map) = value.pointer("/vendor/crates").and_then(Value::as_object) {
        for (name, dir) in map {
            if let Some(dir) = dir.as_str() {
                vendor_crates.insert(name.clone(), dir.to_owned());
            }
        }
    }
    let mut profile = BTreeMap::new();
    if let Some(map) = value.pointer("/profile").and_then(Value::as_object) {
        for (name, features) in map {
            if let Some(arr) = features.as_array() {
                let mut sorted: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                sorted.sort_unstable();
                profile.insert(name.clone(), sorted.join(","));
            }
        }
    }
    Ok(PinConfig {
        tag,
        commit,
        vendor_path,
        vendor_crates,
        profile,
        consumers,
        forbidden,
        forbidden_wasm32,
    })
}

#[expect(
    clippy::disallowed_methods,
    reason = "queries rustc host triple for native dependency-tree check"
)]
fn rustc_host() -> Result<String, String> {
    let out = Command::new("rustc")
        .arg("-vV")
        .output()
        .map_err(|err| format!("run rustc -vV: {err}"))?;
    if !out.status.success() {
        return Err("cannot determine the rustc host triple".to_owned());
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::trim))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "cannot determine the rustc host triple".to_owned())
}

#[expect(
    clippy::disallowed_methods,
    reason = "queries cargo metadata workspace_root to match cargo tree path output"
)]
fn cargo_workspace_root(root: &Path) -> Result<String, String> {
    let out = Command::new("cargo")
        .current_dir(root)
        .args(["metadata", "--locked", "--no-deps", "--format-version", "1"])
        .output()
        .map_err(|err| format!("run cargo metadata: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let value: Value = serde_json::from_slice(&out.stdout)
        .map_err(|err| format!("parse cargo metadata: {err}"))?;
    value
        .get("workspace_root")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| "cargo metadata missing workspace_root".to_owned())
}

#[expect(
    clippy::disallowed_methods,
    reason = "runs cargo tree to inspect transitive dependencies for target"
)]
fn resolve_cargo_tree(root: &Path, target: &str, consumers: &[String]) -> Result<String, String> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root).args([
        "tree",
        "--locked",
        "--no-dedupe",
        "-e",
        "normal,build",
        "--target",
        target,
        "--prefix",
        "none",
        "-f",
        "{p}|{f}",
    ]);
    for consumer in consumers {
        cmd.args(["-p", consumer]);
    }
    let out = cmd
        .output()
        .map_err(|err| format!("run cargo tree: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo tree failed for {target}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[expect(
    clippy::disallowed_methods,
    reason = "runs cargo tree -i for diagnostic output when a banned crate is found"
)]
fn explain_banned(root: &Path, target: &str, consumers: &[String], krate: &str) -> String {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .args(["tree", "--locked", "-e", "normal,build", "--target", target]);
    for consumer in consumers {
        cmd.args(["-p", consumer]);
    }
    cmd.args(["-i", krate]);
    let Ok(out) = cmd.output() else {
        return String::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = String::new();
    for line in text.lines().take(40) {
        lines.push_str(line);
        lines.push('\n');
    }
    lines
}

fn push_line(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

fn check_zen_packages(
    cfg: &PinConfig,
    workspace_root: &str,
    target: &str,
    tree: &BTreeSet<String>,
    out: &mut String,
) -> bool {
    let zen_lines: Vec<&str> = tree
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with("zen-") || line.starts_with("zen_"))
        .collect();
    let mut fail = false;
    if zen_lines.is_empty() {
        push_line(
            out,
            &format!(
                "::error::{target}: no zen-* package in the integrated tree; the gate would be vacuous"
            ),
        );
        fail = true;
    }
    for line in zen_lines {
        let name = line.split(' ').next().unwrap_or("");
        let features_raw = line.rsplit_once('|').map_or("", |(_, f)| f);
        let mut features: Vec<&str> = features_raw.split(',').filter(|s| !s.is_empty()).collect();
        features.sort_unstable();
        let actual = features.join(",");
        let (Some(expected), Some(dir)) = (cfg.profile.get(name), cfg.vendor_crates.get(name))
        else {
            push_line(
                out,
                &format!(
                    "::error::{target}: `{name}` is not a package of the Norn zen profile (zen-pin.json)"
                ),
            );
            fail = true;
            continue;
        };
        let mut ok = true;
        if &actual != expected {
            push_line(
                out,
                &format!(
                    "::error::{target}: `{name}` resolved features [{actual}] != Norn profile [{expected}]"
                ),
            );
            fail = true;
            ok = false;
        }
        let expected_path = format!(" ({workspace_root}/{}/{dir})|", cfg.vendor_path);
        if !line.contains(&expected_path) {
            push_line(
                out,
                &format!(
                    "::error::{target}: `{name}` is not the vendored crate {workspace_root}/{}/{dir}: {line}",
                    cfg.vendor_path
                ),
            );
            fail = true;
            ok = false;
        }
        if ok {
            push_line(out, &format!("ok {name} [{actual}]"));
        }
    }
    fail
}

fn check_target(
    cfg: &PinConfig,
    workspace_root: &str,
    target: &str,
    raw: &str,
    is_fixture: bool,
    explain: &impl Fn(&str, &[String], &str) -> String,
    out: &mut String,
) -> Result<bool, ()> {
    let tree: BTreeSet<String> = raw
        .lines()
        .map(|line| line.strip_suffix(" (*)").unwrap_or(line).to_owned())
        .filter(|line| !line.is_empty())
        .collect();

    let mut bans: Vec<&str> = cfg.forbidden.iter().map(String::as_str).collect();
    if target.starts_with("wasm32-") {
        bans.extend(cfg.forbidden_wasm32.iter().map(String::as_str));
    }
    if bans.is_empty() {
        push_line(
            out,
            "::error::no forbidden crates configured; refusing a vacuous pass",
        );
        return Err(());
    }
    push_line(
        out,
        &format!("checking {} banned crates: {}", bans.len(), bans.join(" ")),
    );
    let mut fail = false;
    for krate in &bans {
        let prefix = format!("{krate} v");
        let hits: Vec<&str> = tree
            .iter()
            .map(String::as_str)
            .filter(|line| line.starts_with(&prefix))
            .collect();
        if !hits.is_empty() {
            push_line(
                out,
                &format!(
                    "::error::{target}: forbidden crate `{krate}` in the integrated tree: {}",
                    hits.join("; ")
                ),
            );
            fail = true;
            if !is_fixture {
                out.push_str(&explain(target, &cfg.consumers, krate));
            }
        }
    }
    fail |= check_zen_packages(cfg, workspace_root, target, &tree, out);
    Ok(fail)
}

fn check_with_resolver(
    pin_path: &Path,
    workspace_root: &str,
    host_target: &str,
    is_fixture: bool,
    resolve: impl Fn(&str, &[String]) -> Result<String, String>,
    explain: impl Fn(&str, &[String], &str) -> String,
) -> (bool, String) {
    let mut out = String::new();
    let cfg = match load_pin(pin_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            push_line(&mut out, &format!("::error::{err}"));
            return (false, out);
        }
    };
    let mut fail = false;
    for target in [host_target, "wasm32-unknown-unknown"] {
        push_line(
            &mut out,
            &format!("== {target}: {}", cfg.consumers.join(" ")),
        );
        let raw = match resolve(target, &cfg.consumers) {
            Ok(raw) => raw,
            Err(err) => {
                push_line(&mut out, &format!("::error::{err}"));
                return (false, out);
            }
        };
        match check_target(
            &cfg,
            workspace_root,
            target,
            &raw,
            is_fixture,
            &explain,
            &mut out,
        ) {
            Ok(target_failed) => fail |= target_failed,
            Err(()) => return (false, out),
        }
    }
    if fail {
        push_line(
            &mut out,
            "zen dependency-tree gate FAILED (see zen-fork-ledger.md).",
        );
        return (false, out);
    }
    push_line(
        &mut out,
        &format!(
            "zen dependency-tree gate passed for {} (imported from {} = {}).",
            cfg.vendor_path, cfg.tag, cfg.commit
        ),
    );
    (true, out)
}

/// Evaluates the zen dependency-tree gate against a synthetic `cargo tree` fixture.
#[must_use]
pub fn check_fixture(root: &Path, pin_path: &Path, fixture_text: &str) -> (bool, String) {
    let root_str = root.to_string_lossy().into_owned();
    check_with_resolver(
        pin_path,
        &root_str,
        "native-fixture",
        true,
        |_, _| Ok(fixture_text.to_owned()),
        |_, _, _| String::new(),
    )
}

/// Runs `norn-guard zen-dependency-tree [--pin PATH] [--fixture PATH]`.
pub fn run(root: &Path, pin: Option<&Path>, fixture: Option<&Path>) -> Result<bool, String> {
    let pin_path = pin.map_or_else(|| root.join(DEFAULT_PIN), Path::to_path_buf);
    let env_fixture = std::env::var_os("ZEN_TREE_FIXTURE")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);
    let fixture_path = fixture.map(Path::to_path_buf).or(env_fixture);
    let (ok, output) = if let Some(fixture_path) = fixture_path {
        let text = std::fs::read_to_string(&fixture_path)
            .map_err(|err| format!("{}: {err}", fixture_path.display()))?;
        check_fixture(root, &pin_path, &text)
    } else {
        let host = rustc_host()?;
        let ws_root = cargo_workspace_root(root)?;
        check_with_resolver(
            &pin_path,
            &ws_root,
            &host,
            false,
            |target, consumers| resolve_cargo_tree(root, target, consumers),
            |target, consumers, krate| explain_banned(root, target, consumers, krate),
        )
    };
    io::stdout()
        .lock()
        .write_all(output.as_bytes())
        .map_err(|err| format!("output error: {err}"))?;
    Ok(ok)
}
