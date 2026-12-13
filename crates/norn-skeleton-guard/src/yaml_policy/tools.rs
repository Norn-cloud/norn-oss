use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Copy)]
pub(super) enum Input<'a> {
    Workflow(&'a str),
    Action(&'a str),
}

impl<'a> Input<'a> {
    fn path(self) -> &'a str {
        match self {
            Self::Workflow(path) | Self::Action(path) => path,
        }
    }
}

struct Pin {
    name: &'static str,
    version: &'static str,
    url: &'static str,
    sha256: &'static str,
    member: &'static str,
}

const PLATFORM: (&str, &str) = ("linux", "x86_64");

const ACTIONLINT: Pin = Pin {
    name: "actionlint",
    version: "1.7.12",
    url: "https://github.com/rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz",
    sha256: "8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8",
    member: "actionlint",
};

const SHELLCHECK: Pin = Pin {
    name: "shellcheck",
    version: "0.12.0",
    url: "https://github.com/koalaman/shellcheck/releases/download/v0.12.0/shellcheck-v0.12.0.linux.x86_64.tar.gz",
    sha256: "11b3672390576d2dc9d7172d52d51a90f917100b07e0f840a1a96bcc6bc9294e",
    member: "shellcheck-v0.12.0/shellcheck",
};

const ZIZMOR: Pin = Pin {
    name: "zizmor",
    version: "1.33.1",
    url: "https://github.com/zizmorcore/zizmor/releases/download/v1.33.1/zizmor-x86_64-unknown-linux-gnu.tar.gz",
    sha256: "3e6a301c7a820a2501915f5a9de8c0486da82bdec7965f068477538a98743d43",
    member: "zizmor",
};

const PINS: [&Pin; 3] = [&ACTIONLINT, &SHELLCHECK, &ZIZMOR];

const ACTIONLINT_ARGS: [&str; 4] = ["-no-color", "-format", "{{json .}}", "-pyflakes="];

const ZIZMOR_ARGS: [&str; 11] = [
    "--quiet",
    "--quiet",
    "--offline",
    "--collect=all",
    "--strict-collection",
    "--no-config",
    "--no-ignores",
    "--pedantic",
    "--no-progress",
    "--format",
    "json",
];

static SCRATCH: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct Finding {
    pub(super) path: String,
    line: usize,
    column: usize,
    tool: String,
    pub(super) rule: String,
    message: String,
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {} {}: {}",
            self.path, self.line, self.column, self.tool, self.rule, self.message
        )
    }
}

enum Failure {
    Unavailable,
    Broken(String),
}

impl From<String> for Failure {
    fn from(err: String) -> Self {
        Self::Broken(err)
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn ci() -> bool {
    ["CI", "GITHUB_ACTIONS"]
        .into_iter()
        .any(|name| std::env::var(name).is_ok_and(|value| value == "true" || value == "1"))
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn key(root: &Path, inputs: &[Input<'_>]) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(b"yaml-policy-v1");
    hash.update(PLATFORM.0);
    hash.update(PLATFORM.1);
    for pin in PINS {
        for part in [pin.name, pin.version, pin.sha256, pin.member] {
            hash.update(part);
            hash.update([0]);
        }
    }
    for arg in ACTIONLINT_ARGS.iter().chain(&ZIZMOR_ARGS) {
        hash.update(arg);
        hash.update([0]);
    }
    for input in inputs {
        let path = input.path();
        let bytes = std::fs::read(root.join(path)).map_err(|err| format!("{path}: {err}"))?;
        hash.update(match input {
            Input::Workflow(_) => "workflow",
            Input::Action(_) => "action",
        });
        hash.update(path);
        hash.update([0]);
        hash.update(Sha256::digest(bytes));
    }
    Ok(hex::encode(hash.finalize()))
}

#[expect(
    clippy::disallowed_methods,
    reason = "runs pinned workflow audit tools and their fetcher"
)]
fn command(program: &Path) -> Command {
    Command::new(program)
}

fn run(command: &mut Command) -> Result<Output, String> {
    command
        .output()
        .map_err(|err| format!("run {command:?}: {err}"))
}

fn fetch(pin: &Pin, store: &Path) -> Result<PathBuf, Failure> {
    let archive = store.join(format!("{}-{}.tar.gz", pin.name, pin.sha256));
    if std::fs::read(&archive).is_ok_and(|bytes| sha256(&bytes) == pin.sha256) {
        return Ok(archive);
    }
    std::fs::create_dir_all(store).map_err(|err| format!("{}: {err}", store.display()))?;
    let part = store.join(format!(
        ".{}-{}-{}.part",
        pin.name,
        std::process::id(),
        SCRATCH.fetch_add(1, Ordering::Relaxed)
    ));
    let fetched = command(Path::new("curl"))
        .args(["-fsSL", "--retry", "3", "--proto", "=https", "-o"])
        .arg(&part)
        .arg(pin.url)
        .output();
    if !fetched.is_ok_and(|output| output.status.success()) {
        drop(std::fs::remove_file(&part));
        return Err(Failure::Unavailable);
    }
    let bytes = std::fs::read(&part).map_err(|err| format!("{}: {err}", part.display()))?;
    let actual = sha256(&bytes);
    if actual != pin.sha256 {
        drop(std::fs::remove_file(&part));
        return Err(Failure::Broken(format!(
            "{} {}: sha256 {actual} differs from pinned {}",
            pin.name, pin.version, pin.sha256
        )));
    }
    std::fs::rename(&part, &archive).map_err(|err| format!("{}: {err}", archive.display()))?;
    Ok(archive)
}

fn install(pin: &Pin, store: &Path, scratch: &Path) -> Result<PathBuf, Failure> {
    let archive = fetch(pin, store)?;
    let dir = scratch.join(pin.name);
    std::fs::create_dir_all(&dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    let output = run(command(Path::new("tar"))
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&dir)
        .arg(pin.member))?;
    if !output.status.success() {
        return Err(Failure::Broken(format!(
            "extract {}: {}",
            pin.name,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(dir.join(pin.member))
}

#[derive(Deserialize)]
struct Lint {
    message: String,
    filepath: String,
    line: usize,
    column: usize,
    kind: String,
}

fn lint_rule(lint: &Lint) -> String {
    if lint.kind != "shellcheck" {
        return lint.kind.clone();
    }
    lint.message
        .split_once(": ")
        .and_then(|(_, rest)| rest.split(':').next())
        .map_or_else(|| lint.kind.clone(), |code| format!("shellcheck:{code}"))
}

fn actionlint(
    root: &Path,
    program: &Path,
    shellcheck: &Path,
    workflows: &[&str],
) -> Result<Vec<Finding>, String> {
    if workflows.is_empty() {
        return Ok(Vec::new());
    }
    let output = run(command(program)
        .current_dir(root)
        .args(ACTIONLINT_ARGS)
        .arg(format!("-shellcheck={}", shellcheck.display()))
        .args(workflows))?;
    if !matches!(output.status.code(), Some(0 | 1)) {
        return Err(format!(
            "actionlint failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let lints: Option<Vec<Lint>> =
        serde_json::from_slice(&output.stdout).map_err(|err| format!("actionlint JSON: {err}"))?;
    Ok(lints
        .unwrap_or_default()
        .into_iter()
        .map(|lint| Finding {
            rule: lint_rule(&lint),
            path: lint.filepath,
            line: lint.line,
            column: lint.column,
            tool: ACTIONLINT.name.to_owned(),
            message: lint.message,
        })
        .collect())
}

#[derive(Deserialize)]
struct Audit {
    ident: String,
    desc: String,
    locations: Vec<Location>,
}

#[derive(Deserialize)]
struct Location {
    symbolic: Symbolic,
    concrete: Concrete,
}

#[derive(Deserialize)]
struct Symbolic {
    key: Key,
    kind: String,
}

#[derive(Deserialize)]
struct Key {
    #[serde(rename = "Local")]
    local: Option<Local>,
}

#[derive(Deserialize)]
struct Local {
    verbatim_path: String,
}

#[derive(Deserialize)]
struct Concrete {
    location: Span,
}

#[derive(Deserialize)]
struct Span {
    start_point: Point,
}

#[derive(Deserialize)]
struct Point {
    row: usize,
    column: usize,
}

fn audit_finding(audit: Audit) -> Result<Finding, String> {
    let location = audit
        .locations
        .iter()
        .find(|location| location.symbolic.kind == "Primary")
        .or_else(|| audit.locations.first())
        .ok_or_else(|| format!("zizmor {} has no location", audit.ident))?;
    let path = location
        .symbolic
        .key
        .local
        .as_ref()
        .map(|local| local.verbatim_path.clone())
        .ok_or_else(|| format!("zizmor {} has no local path", audit.ident))?;
    let point = &location.concrete.location.start_point;
    Ok(Finding {
        path,
        line: point.row.saturating_add(1),
        column: point.column.saturating_add(1),
        tool: ZIZMOR.name.to_owned(),
        rule: audit.ident,
        message: audit.desc,
    })
}

fn zizmor(root: &Path, program: &Path, inputs: &[&str]) -> Result<Vec<Finding>, String> {
    let output = run(command(program)
        .current_dir(root)
        .args(ZIZMOR_ARGS)
        .args(inputs))?;
    if !matches!(output.status.code(), Some(0 | 10..=14)) {
        return Err(format!(
            "zizmor failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let audits: Vec<Audit> =
        serde_json::from_slice(&output.stdout).map_err(|err| format!("zizmor JSON: {err}"))?;
    audits.into_iter().map(audit_finding).collect()
}

fn scan(root: &Path, store: &Path, inputs: &[Input<'_>]) -> Result<Vec<Finding>, Failure> {
    if (std::env::consts::OS, std::env::consts::ARCH) != PLATFORM {
        return Err(Failure::Unavailable);
    }
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "norn-gate-yaml-{}-{}",
        std::process::id(),
        SCRATCH.fetch_add(1, Ordering::Relaxed)
    )));
    let lint = install(&ACTIONLINT, store, &scratch.0)?;
    let shellcheck = install(&SHELLCHECK, store, &scratch.0)?;
    let audit = install(&ZIZMOR, store, &scratch.0)?;
    let workflows: Vec<_> = inputs
        .iter()
        .filter(|input| matches!(input, Input::Workflow(_)))
        .map(|input| input.path())
        .collect();
    let all: Vec<_> = inputs.iter().map(|input| input.path()).collect();
    let mut found = actionlint(root, &lint, &shellcheck, &workflows)?;
    found.extend(zizmor(root, &audit, &all)?);
    found.sort();
    found.dedup();
    Ok(found)
}

pub(super) fn audit(
    root: &Path,
    cache: Option<&Path>,
    inputs: &[Input<'_>],
) -> Result<(Vec<Finding>, Option<&'static str>), String> {
    if inputs.is_empty() {
        return Ok((Vec::new(), None));
    }
    let key = key(root, inputs)?;
    let memo = cache.map(|dir| dir.join("yaml-policy").join(format!("{key}.json")));
    if let Some(found) = memo
        .as_ref()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    {
        return Ok((found, None));
    }
    let temp;
    let store = if let Some(dir) = cache {
        dir.join("yaml-tools")
    } else {
        temp = Scratch(std::env::temp_dir().join(format!(
            "norn-gate-yaml-tools-{}-{}",
            std::process::id(),
            SCRATCH.fetch_add(1, Ordering::Relaxed)
        )));
        temp.0.clone()
    };
    match scan(root, &store, inputs) {
        Ok(found) => {
            if let Some(path) = memo {
                let text = serde_json::to_string(&found).map_err(|err| err.to_string())?;
                crate::ci::cache::write_atomic(&path, text.as_bytes());
            }
            Ok((found, None))
        }
        Err(Failure::Unavailable) if !ci() => {
            Ok((Vec::new(), Some("pinned workflow audit tools unavailable")))
        }
        Err(Failure::Unavailable) => Err(format!(
            "fetch pinned workflow audit tools for {}-{}",
            PLATFORM.0, PLATFORM.1
        )),
        Err(Failure::Broken(err)) => Err(err),
    }
}
