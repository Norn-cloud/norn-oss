#![doc = " Expression and kernel dependency-tree gate (post-zen retirement)."]

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

const CONSUMERS: &[&str] = &["norn-expr", "norn-kernel"];
const FORBIDDEN: &[&str] = &[
    "tokio", "rquickjs", "reqwest", "hyper", "ureq", "isahc", "surf",
];
const FORBIDDEN_WASM32: &[&str] = &["getrandom"];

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
    reason = "runs cargo tree to inspect transitive dependencies for target"
)]
fn resolve_cargo_tree(root: &Path, target: &str) -> Result<String, String> {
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
    for consumer in CONSUMERS {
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
fn explain_banned(root: &Path, target: &str, krate: &str) -> String {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root)
        .args(["tree", "--locked", "-e", "normal,build", "--target", target]);
    for consumer in CONSUMERS {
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

fn check_no_zen_packages(target: &str, tree: &BTreeSet<String>, out: &mut String) -> bool {
    let mut fail = false;
    for line in tree
        .iter()
        .map(String::as_str)
        .filter(|line| line.starts_with("zen-") || line.starts_with("zen_"))
    {
        let name = line.split(' ').next().unwrap_or("");
        push_line(
            out,
            &format!("::error::{target}: retired zen package `{name}` found in tree: {line}"),
        );
        fail = true;
    }
    fail
}

fn check_target(
    target: &str,
    raw: &str,
    is_fixture: bool,
    explain: &impl Fn(&str, &str) -> String,
    out: &mut String,
) -> bool {
    let tree: BTreeSet<String> = raw
        .lines()
        .map(|line| line.strip_suffix(" (*)").unwrap_or(line).to_owned())
        .filter(|line| !line.is_empty())
        .collect();

    let mut bans: Vec<&str> = FORBIDDEN.to_vec();
    if target.starts_with("wasm32-") {
        bans.extend_from_slice(FORBIDDEN_WASM32);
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
                out.push_str(&explain(target, krate));
            }
        }
    }
    fail |= check_no_zen_packages(target, &tree, out);
    fail
}

fn check_with_resolver(
    host_target: &str,
    is_fixture: bool,
    resolve: impl Fn(&str) -> Result<String, String>,
    explain: impl Fn(&str, &str) -> String,
) -> (bool, String) {
    let mut out = String::new();
    let mut fail = false;
    for target in [host_target, "wasm32-unknown-unknown"] {
        push_line(&mut out, &format!("== {target}: {}", CONSUMERS.join(" ")));
        let raw = match resolve(target) {
            Ok(raw) => raw,
            Err(err) => {
                push_line(&mut out, &format!("::error::{err}"));
                return (false, out);
            }
        };
        fail |= check_target(target, &raw, is_fixture, &explain, &mut out);
    }
    if fail {
        push_line(
            &mut out,
            "zen dependency-tree gate FAILED (retired zen or forbidden transitive crate found).",
        );
        return (false, out);
    }
    push_line(
        &mut out,
        "zen dependency-tree gate passed (zen retired; no zen-* or banned transitive crates).",
    );
    (true, out)
}

#[doc = " Evaluates the dependency-tree gate against a synthetic `cargo tree` fixture."]
#[must_use]
pub fn check_fixture(fixture_text: &str) -> (bool, String) {
    check_with_resolver(
        "native-fixture",
        true,
        |_| Ok(fixture_text.to_owned()),
        |_, _| String::new(),
    )
}

#[doc = " Runs `norn-gate zen-dependency-tree [--pin PATH] [--fixture PATH]`."]
pub fn run(root: &Path, _pin: Option<&Path>, fixture: Option<&Path>) -> Result<bool, String> {
    let env_fixture = std::env::var_os("ZEN_TREE_FIXTURE")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from);
    let fixture_path = fixture.map(Path::to_path_buf).or(env_fixture);
    let (ok, output) = if let Some(fixture_path) = fixture_path {
        let text = std::fs::read_to_string(&fixture_path)
            .map_err(|err| format!("{}: {err}", fixture_path.display()))?;
        check_fixture(&text)
    } else {
        let host = rustc_host()?;
        check_with_resolver(
            &host,
            false,
            |target| resolve_cargo_tree(root, target),
            |target, krate| explain_banned(root, target, krate),
        )
    };
    io::stdout()
        .lock()
        .write_all(output.as_bytes())
        .map_err(|err| format!("output error: {err}"))?;
    Ok(ok)
}
