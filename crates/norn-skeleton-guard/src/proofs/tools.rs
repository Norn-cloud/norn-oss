use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::ci::stat_memo::StatMemo;

pub(super) struct Resolved {
    pub(super) binary: PathBuf,
    pub(super) node: Option<PathBuf>,
    pub(super) fingerprint: String,
}

#[derive(Serialize)]
struct Fingerprint<'a> {
    files: BTreeMap<String, String>,
    versions: BTreeMap<&'a str, String>,
    env: BTreeMap<&'a str, Option<String>>,
}

impl Fingerprint<'_> {
    fn digest(&self) -> Result<String, String> {
        let json = norn_canonical::canonical_json_of(self).map_err(|err| err.to_string())?;
        Ok(hex::encode(Sha256::digest(json)))
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "host boundary for explicitly requested proof tools"
)]
pub(super) fn capture(program: &Path, args: &[&str], root: &Path) -> Result<Output, String> {
    Command::new(program)
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|err| format!("{} unavailable: {err}", program.display()))
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn version(memo: &StatMemo, program: &Path, root: &Path) -> Result<String, String> {
    memo.value(program, "version", |program| {
        let output = capture(program, &["--version"], root)?;
        if !output.status.success() {
            return Err(format!("{} --version failed", program.display()));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    })
}

fn env(names: &[&'static str]) -> BTreeMap<&'static str, Option<String>> {
    names
        .iter()
        .map(|name| (*name, std::env::var(name).ok()))
        .collect()
}

pub(super) fn verus(memo: &StatMemo) -> Result<Resolved, String> {
    let binary = which("verus")
        .ok_or("verus unavailable: supply the CI Verus release on PATH")?
        .canonicalize()
        .map_err(|err| format!("resolve verus: {err}"))?;
    let dir = std::env::var_os("VERUS_ROOT").map_or_else(
        || binary.parent().map_or_else(PathBuf::new, Path::to_path_buf),
        PathBuf::from,
    );
    let mut files = BTreeMap::new();
    for entry in walkdir::WalkDir::new(&dir).sort_by_file_name() {
        let entry = entry.map_err(|err| format!("walk {}: {err}", dir.display()))?;
        if entry.file_type().is_file() {
            let rel = entry
                .path()
                .strip_prefix(&dir)
                .unwrap_or_else(|_| entry.path());
            files.insert(
                rel.to_string_lossy().into_owned(),
                memo.digest(entry.path())?,
            );
        }
    }
    let z3 = std::env::var_os("VERUS_Z3_PATH").map(PathBuf::from);
    let z3_digest = match &z3 {
        Some(path) if path.is_file() => memo.digest(path)?,
        Some(_) | None => "absent".to_owned(),
    };
    files.insert("$VERUS_Z3_PATH".to_owned(), z3_digest);
    let fingerprint = Fingerprint {
        files,
        versions: BTreeMap::new(),
        env: env(&["RUSTUP_TOOLCHAIN", "VERUS_USE_RUSTUP"]),
    }
    .digest()?;
    Ok(Resolved {
        binary,
        node: None,
        fingerprint,
    })
}

pub(super) fn spock(
    memo: &StatMemo,
    explicit: Option<&Path>,
    root: &Path,
) -> Result<Resolved, String> {
    let binary = explicit
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("SPOCK_BIN").map(PathBuf::from))
        .or_else(|| which("spock"))
        .ok_or("spock unavailable: pass --spock PATH or set SPOCK_BIN")?
        .canonicalize()
        .map_err(|err| format!("resolve spock: {err}"))?;
    let node = which("node").ok_or("node unavailable on PATH")?;
    let mut files = BTreeMap::from([("spock".to_owned(), memo.digest(&binary)?)]);
    let mut versions = BTreeMap::from([("node", version(memo, &node, root)?)]);
    if let Some(z3) = which("z3") {
        files.insert("z3".to_owned(), memo.digest(&z3)?);
        versions.insert("z3", version(memo, &z3, root)?);
    }
    let fingerprint = Fingerprint {
        files,
        versions,
        env: BTreeMap::new(),
    }
    .digest()?;
    Ok(Resolved {
        binary,
        node: Some(node),
        fingerprint,
    })
}
