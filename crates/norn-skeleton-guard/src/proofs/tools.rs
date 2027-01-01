use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};

use super::units::{SPOCK_RELEASE, VERUS_VERSION};
use crate::ci::stat_memo::StatMemo;

pub(super) struct Resolved {
    pub(super) binary: PathBuf,
    pub(super) node: Option<PathBuf>,
    pub(super) extra_path: Option<PathBuf>,
    pub(super) verus_z3: Option<PathBuf>,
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
        let json = super::canonical_json(self)?;
        Ok(hex::encode(Sha256::digest(json)))
    }
}

pub(super) fn capture(program: &Path, args: &[&str], root: &Path) -> Result<Output, String> {
    capture_with(program, args, root, None)
}

#[expect(
    clippy::disallowed_methods,
    reason = "host boundary for explicitly requested proof tools"
)]
fn build_command(
    program: &Path,
    args: &[&str],
    root: &Path,
    resolved: Option<&Resolved>,
) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(root).args(args);
    if let Some(res) = resolved {
        if let Some(dir) = &res.extra_path {
            let mut entries = vec![dir.clone()];
            if let Some(existing) = std::env::var_os("PATH") {
                entries.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(entries) {
                cmd.env("PATH", joined);
            }
        }
        if let Some(z3) = &res.verus_z3 {
            cmd.env("VERUS_Z3_PATH", z3);
        }
    }
    cmd
}

pub(super) fn capture_with(
    program: &Path,
    args: &[&str],
    root: &Path,
    resolved: Option<&Resolved>,
) -> Result<Output, String> {
    build_command(program, args, root, resolved)
        .output()
        .map_err(|err| format!("{} unavailable: {err}", program.display()))
}

pub(super) fn capture_with_timeout(
    program: &Path,
    args: &[&str],
    root: &Path,
    resolved: Option<&Resolved>,
    timeout: Duration,
) -> Result<Output, String> {
    let mut cmd = build_command(program, args, root, resolved);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("{} unavailable: {err}", program.display()))?;
    let stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| format!("{}: stdout pipe unavailable", program.display()))?;
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| format!("{}: stderr pipe unavailable", program.display()))?;
    let stdout_reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut pipe = stdout_pipe;
        let mut buf = Vec::new();
        let _bytes = pipe.read_to_end(&mut buf)?;
        Ok(buf)
    });
    let stderr_reader = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut pipe = stderr_pipe;
        let mut buf = Vec::new();
        let _bytes = pipe.read_to_end(&mut buf)?;
        Ok(buf)
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    drop(child.kill());
                    drop(child.wait());
                    return Err(format!(
                        "{} timed out after {}s",
                        program.display(),
                        timeout.as_secs()
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                drop(child.kill());
                drop(child.wait());
                return Err(format!("{} wait failed: {err}", program.display()));
            }
        }
    };
    let stdout = match stdout_reader.join() {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return Err(format!("{} stdout read failed: {err}", program.display())),
        Err(_panic) => return Err(format!("{} stdout reader panicked", program.display())),
    };
    let stderr = match stderr_reader.join() {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(err)) => return Err(format!("{} stderr read failed: {err}", program.display())),
        Err(_panic) => return Err(format!("{} stderr reader panicked", program.display())),
    };
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn tool_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("NORN_TOOLS_DIR").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(dir));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let home = PathBuf::from(home);
        roots.push(home.join(".cache/norn/tools"));
        roots.push(home.join(".cache/norn-tools"));
    }
    roots
}

fn find_verus_in(roots: &[PathBuf]) -> Option<PathBuf> {
    for root in roots {
        let candidates = [
            root.join("verus")
                .join(VERUS_VERSION)
                .join("verus-x86-linux/verus"),
            root.join(format!("verus-{VERUS_VERSION}"))
                .join("verus-x86-linux/verus"),
            root.join("verus/verus-x86-linux/verus"),
            root.join("verus-x86-linux/verus"),
            root.join("bin/verus"),
            root.join("verus"),
        ];
        if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
            return Some(found);
        }
    }
    None
}

fn find_spock_in(roots: &[PathBuf], tmp_dir: &Path) -> Option<PathBuf> {
    let bare_ver = SPOCK_RELEASE.trim_start_matches('v');
    for root in roots {
        let candidates = [
            root.join("spock").join(SPOCK_RELEASE).join("spock"),
            root.join(format!("spock-{SPOCK_RELEASE}")).join("spock"),
            root.join(format!("spock-{bare_ver}")).join("spock"),
            root.join("spock/spock"),
            root.join("bin/spock"),
            root.join("spock"),
        ];
        if let Some(found) = candidates.into_iter().find(|p| p.is_file()) {
            return Some(found);
        }
    }
    let Ok(entries) = std::fs::read_dir(tmp_dir) else {
        return None;
    };
    let mut tmp_hits: Vec<(bool, String, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_owned();
            if !name.starts_with("spock-") {
                return None;
            }
            let bin = entry.path().join("spock");
            bin.is_file().then(|| {
                let exact = name.contains(SPOCK_RELEASE) || name.contains(bare_ver);
                (!exact, name, bin)
            })
        })
        .collect();
    tmp_hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    tmp_hits.into_iter().next().map(|(_, _, p)| p)
}

fn find_z3_in(roots: &[PathBuf]) -> Option<PathBuf> {
    for root in roots {
        for rel in ["bin/z3", "z3/bin/z3"] {
            let p = root.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
        let mut sub_hits = Vec::new();
        if let Ok(entries) = std::fs::read_dir(root.join("z3")) {
            for entry in entries.filter_map(Result::ok) {
                let p = entry.path().join("bin/z3");
                if p.is_file() {
                    sub_hits.push(p);
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.filter_map(Result::ok) {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("z3-"))
                {
                    let p = entry.path().join("bin/z3");
                    if p.is_file() {
                        sub_hits.push(p);
                    }
                }
            }
        }
        sub_hits.sort();
        if let Some(found) = sub_hits.into_iter().next() {
            return Some(found);
        }
    }
    None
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
    let from_root = std::env::var_os("VERUS_ROOT").and_then(|root| {
        let root = PathBuf::from(root);
        [root.join("verus"), root.join("verus-x86-linux/verus")]
            .into_iter()
            .find(|p| p.is_file())
    });
    let binary = which("verus")
        .or(from_root)
        .or_else(|| find_verus_in(&tool_roots()))
        .ok_or_else(|| {
            format!(
                "verus unavailable: install pinned Verus {VERUS_VERSION} \
                 (`bun scripts/ci/local-fast-loop.ts --bootstrap-only`), \
                 place it in $NORN_TOOLS_DIR, ~/.cache/norn/tools/, or PATH, \
                 or pass --no-proofs"
            )
        })?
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
    let env_z3 = std::env::var_os("VERUS_Z3_PATH").map(PathBuf::from);
    let verus_z3 = env_z3
        .is_none()
        .then(|| {
            binary
                .parent()
                .map(|p| p.join("z3"))
                .filter(|p| p.is_file())
        })
        .flatten();
    let z3_digest = match &env_z3 {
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
        extra_path: None,
        verus_z3,
        fingerprint,
    })
}

pub(super) fn spock(
    memo: &StatMemo,
    explicit: Option<&Path>,
    root: &Path,
) -> Result<Resolved, String> {
    let roots = tool_roots();
    let binary = explicit
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("SPOCK_BIN").map(PathBuf::from))
        .or_else(|| which("spock"))
        .or_else(|| find_spock_in(&roots, Path::new("/tmp")))
        .ok_or_else(|| {
            format!(
                "spock unavailable: install pinned Spock {SPOCK_RELEASE} \
                 (`bun scripts/ci/local-fast-loop.ts --bootstrap-only`), \
                 pass --spock-bin PATH, set SPOCK_BIN, place it in \
                 $NORN_TOOLS_DIR, ~/.cache/norn/tools/, /tmp/spock-*/, or PATH, \
                 or pass --no-proofs"
            )
        })?
        .canonicalize()
        .map_err(|err| format!("resolve spock: {err}"))?;
    let node = which("node").ok_or("node unavailable on PATH")?;
    let mut files = BTreeMap::from([("spock".to_owned(), memo.digest(&binary)?)]);
    let mut versions = BTreeMap::from([("node", version(memo, &node, root)?)]);
    let (z3_path, extra_path) = match which("z3") {
        Some(z3) => (Some(z3), None),
        None => match find_z3_in(&roots) {
            Some(z3) => {
                let dir = z3.parent().map(Path::to_path_buf);
                (Some(z3), dir)
            }
            None => (None, None),
        },
    };
    if let Some(z3) = z3_path {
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
        extra_path,
        verus_z3: None,
        fingerprint,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"stub").unwrap();
    }

    #[test]
    fn discovers_verus_spock_and_z3_from_tool_roots_and_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let tools_a = dir.path().join("tools-a");
        let tools_b = dir.path().join("tools-b");
        let tmp = dir.path().join("tmp");
        std::fs::create_dir_all(&tmp).unwrap();

        let verus_a = tools_a
            .join("verus")
            .join(VERUS_VERSION)
            .join("verus-x86-linux/verus");
        touch(&verus_a);
        assert_eq!(find_verus_in(std::slice::from_ref(&tools_a)), Some(verus_a));

        let verus_b = tools_b
            .join(format!("verus-{VERUS_VERSION}"))
            .join("verus-x86-linux/verus");
        touch(&verus_b);
        assert_eq!(find_verus_in(std::slice::from_ref(&tools_b)), Some(verus_b));

        let spock_tmp_other = tmp.join("spock-0.0.0-other/spock");
        let spock_tmp_pin = tmp.join(format!("spock-{SPOCK_RELEASE}/spock"));
        touch(&spock_tmp_other);
        assert_eq!(find_spock_in(&[], &tmp), Some(spock_tmp_other));
        touch(&spock_tmp_pin);
        assert_eq!(find_spock_in(&[], &tmp), Some(spock_tmp_pin));

        let spock_tools = tools_a.join("spock").join(SPOCK_RELEASE).join("spock");
        touch(&spock_tools);
        assert_eq!(
            find_spock_in(std::slice::from_ref(&tools_a), &tmp),
            Some(spock_tools)
        );

        let z3_tools = tools_b.join("z3-4.15.4.0/bin/z3");
        touch(&z3_tools);
        assert_eq!(find_z3_in(&[tools_b]), Some(z3_tools));
    }

    #[cfg(unix)]
    #[test]
    fn capture_with_timeout_returns_promptly_when_descendant_holds_pipes() {
        let dir = tempfile::tempdir().unwrap();
        let started = Instant::now();
        let res = capture_with_timeout(
            Path::new("sh"),
            &["-c", "sleep 10 & echo started; sleep 10"],
            dir.path(),
            None,
            Duration::from_millis(200),
        );
        let elapsed = started.elapsed();
        assert!(res.is_err(), "expected timeout error, got {res:?}");
        assert!(
            res.unwrap_err().contains("timed out"),
            "expected timeout message"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "timeout waited on descendant holding pipe: {elapsed:?}"
        );

        let fast = capture_with_timeout(
            Path::new("sh"),
            &["-c", "printf out; printf err >&2"],
            dir.path(),
            None,
            Duration::from_secs(5),
        )
        .unwrap();
        assert!(fast.status.success());
        assert_eq!(fast.stdout, b"out");
        assert_eq!(fast.stderr, b"err");
    }
}
