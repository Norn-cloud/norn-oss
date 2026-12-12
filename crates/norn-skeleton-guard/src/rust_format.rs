//! Fast non-compiling Rust formatting guard backed by standalone `rustfmt`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use sha2::{Digest, Sha256};

use crate::{Violation, violation};

/// Stable guard name for `norn-gate check --only rust-format`.
pub(crate) const GUARD: &str = "rust-format";

const CONFIG_FILE: &str = "rustfmt.toml";
const BATCH_SIZE: usize = 128;
const MAX_DIFF_LINES: usize = 12;

enum GitStatus {
    InsideWorkTree,
    Skipped(&'static str),
}

enum Discovery {
    Files(Vec<PathBuf>),
    Skipped(&'static str),
}

struct FileDiff {
    first_line: String,
    diff_lines: Vec<String>,
    omitted_lines: usize,
}

#[expect(
    clippy::disallowed_methods,
    reason = "invokes git to discover changed Rust files without Cargo"
)]
fn run_git(root: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new("git").current_dir(root).args(args).output()
}

fn check_git_repo(root: &Path) -> Result<GitStatus, String> {
    match run_git(root, &["rev-parse", "--is-inside-work-tree"]) {
        Ok(output) if output.status.success() => Ok(GitStatus::InsideWorkTree),
        Ok(_) => Ok(GitStatus::Skipped("not a Git repository")),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            Ok(GitStatus::Skipped("git not installed"))
        }
        Err(err) => Err(format!("run git: {err}")),
    }
}

fn git_has_commit(root: &Path, rev: &str) -> Result<bool, String> {
    let target = format!("{rev}^{{commit}}");
    let output = run_git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &target,
        ],
    )
    .map_err(|err| format!("git rev-parse {rev}: {err}"))?;
    Ok(output.status.success())
}

fn git_paths(root: &Path, args: &[&str]) -> Result<Vec<PathBuf>, String> {
    let output = run_git(root, args).map_err(|err| format!("git {args:?}: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let text = String::from_utf8(output.stdout).map_err(|err| format!("git {args:?}: {err}"))?;
    Ok(text.split_terminator('\0').map(PathBuf::from).collect())
}

fn collect_base_diff(root: &Path, base: &str) -> Result<Vec<PathBuf>, String> {
    if base.is_empty() || base.starts_with('-') {
        return Err("invalid --base revision".to_owned());
    }
    let comparison = format!("{base}...HEAD");
    match git_paths(root, &["diff", "--name-only", "-z", &comparison, "--"]) {
        Ok(paths) => Ok(paths),
        Err(err) => {
            if git_has_commit(root, base)? {
                git_paths(root, &["diff", "--name-only", "-z", base, "HEAD", "--"])
            } else {
                Err(err)
            }
        }
    }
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

fn changed_rust_files(
    root: &Path,
    base: Option<&str>,
    selected: impl Fn(&Path) -> bool,
) -> Result<Discovery, String> {
    match check_git_repo(root)? {
        GitStatus::InsideWorkTree => {}
        GitStatus::Skipped(reason) => return Ok(Discovery::Skipped(reason)),
    }
    let mut paths: BTreeSet<PathBuf> =
        git_paths(root, &["ls-files", "--others", "--exclude-standard", "-z"])?
            .into_iter()
            .collect();
    if git_has_commit(root, "HEAD")? {
        if let Some(base) = base {
            paths.extend(collect_base_diff(root, base)?);
        }
        paths.extend(git_paths(
            root,
            &["diff", "--name-only", "-z", "HEAD", "--"],
        )?);
    } else {
        paths.extend(git_paths(
            root,
            &["diff", "--cached", "--name-only", "-z", "--"],
        )?);
        paths.extend(git_paths(root, &["diff", "--name-only", "-z", "--"])?);
    }
    let rust_files = paths
        .into_iter()
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "rs")
                && workspace_file(path)
                && selected(path)
                && regular_file(root, path)
        })
        .collect();
    Ok(Discovery::Files(rust_files))
}

#[expect(
    clippy::disallowed_methods,
    reason = "invokes standalone rustfmt without Cargo"
)]
fn run_rustfmt(
    program: &Path,
    root: &Path,
    config_path: Option<&Path>,
    batch: &[PathBuf],
) -> io::Result<Output> {
    let mut command = Command::new(program);
    command
        .current_dir(root)
        .args(["--edition", "2024", "--check", "--color", "never"]);
    if let Some(config) = config_path {
        command.arg("--config-path").arg(config);
    }
    command
        .args(["--config", "skip_children=true", "--"])
        .args(batch);
    command.output()
}

fn normalize_path(root: &Path, canonical_root: &Path, raw: &str) -> String {
    let candidate = Path::new(raw.trim());
    let rel = candidate
        .strip_prefix(canonical_root)
        .or_else(|_err| candidate.strip_prefix(root))
        .unwrap_or(candidate);
    rel.to_string_lossy().replace('\\', "/")
}

fn parse_diff_header(root: &Path, canonical_root: &Path, line: &str) -> Option<(String, String)> {
    let rest = line.strip_prefix("Diff in ")?;
    let head = rest.strip_suffix(':').unwrap_or(rest);
    if let Some((path, line_no)) = head.rsplit_once(" at line ")
        && !line_no.is_empty()
        && line_no.bytes().all(|b| b.is_ascii_digit())
    {
        return Some((
            normalize_path(root, canonical_root, path),
            line_no.to_owned(),
        ));
    }
    if let Some((path, line_no)) = head.rsplit_once(':')
        && !line_no.is_empty()
        && line_no.bytes().all(|b| b.is_ascii_digit())
    {
        return Some((
            normalize_path(root, canonical_root, path),
            line_no.to_owned(),
        ));
    }
    Some((normalize_path(root, canonical_root, head), String::new()))
}

fn strip_line_col(raw: &str) -> &str {
    let mut path = raw;
    for _ in 0..2 {
        if let Some((head, tail)) = path.rsplit_once(':')
            && !tail.is_empty()
            && tail.bytes().all(|b| b.is_ascii_digit())
        {
            path = head;
        } else {
            break;
        }
    }
    path
}

fn parse_error_location(root: &Path, canonical_root: &Path, text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("--> ")?;
        Some(normalize_path(root, canonical_root, strip_line_col(rest)))
    })
}

fn format_file_violation(path: &str, diff: &FileDiff) -> Violation {
    let location = if diff.first_line.is_empty() {
        path.to_owned()
    } else {
        format!("{path}:{}", diff.first_line)
    };
    let mut lines = vec![format!(
        "{location}: not formatted according to rustfmt (run `rustfmt --edition 2024 {path}`)"
    )];
    for diff_line in &diff.diff_lines {
        lines.push(format!("    {diff_line}"));
    }
    if diff.omitted_lines > 0 {
        lines.push(format!("    ... (+{} more diff lines)", diff.omitted_lines));
    }
    violation(GUARD, lines.join("\n"))
}

fn fallback_violation(
    root: &Path,
    canonical_root: &Path,
    stdout: &str,
    stderr: &str,
    batch: &[PathBuf],
) -> Violation {
    let diagnostic = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    let preview: Vec<&str> = diagnostic.lines().take(MAX_DIFF_LINES).collect();
    let detail = if preview.is_empty() {
        "rustfmt exited with a non-zero status".to_owned()
    } else {
        preview.join("\n    ")
    };
    let subject = parse_error_location(root, canonical_root, diagnostic)
        .or_else(|| {
            batch
                .first()
                .map(|path| path.to_string_lossy().replace('\\', "/"))
        })
        .unwrap_or_else(|| "rustfmt".to_owned());
    violation(
        GUARD,
        format!("{subject}: rustfmt check failed:\n    {detail}"),
    )
}

fn parse_rustfmt_output(
    root: &Path,
    canonical_root: &Path,
    output: &Output,
    batch: &[PathBuf],
) -> Vec<Violation> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut files: BTreeMap<String, FileDiff> = BTreeMap::new();
    let mut current_file: Option<String> = None;
    for line in stdout.lines() {
        if let Some((path, line_no)) = parse_diff_header(root, canonical_root, line) {
            files.entry(path.clone()).or_insert_with(|| FileDiff {
                first_line: line_no,
                diff_lines: Vec::new(),
                omitted_lines: 0,
            });
            current_file = Some(path);
        } else if let Some(path) = current_file.as_deref()
            && let Some(entry) = files.get_mut(path)
            && !line.trim().is_empty()
        {
            if entry.diff_lines.len() < MAX_DIFF_LINES {
                entry.diff_lines.push(line.to_owned());
            } else {
                entry.omitted_lines = entry.omitted_lines.saturating_add(1);
            }
        }
    }
    if files.is_empty() {
        return vec![fallback_violation(
            root,
            canonical_root,
            &stdout,
            &stderr,
            batch,
        )];
    }
    files
        .iter()
        .map(|(path, diff)| format_file_violation(path, diff))
        .collect()
}

/// Balance formatter processes by source bytes, keeping small changes in one process.
fn partitions(root: &Path, rust: Vec<PathBuf>, jobs: usize) -> Vec<Vec<PathBuf>> {
    let jobs = jobs.min(rust.len().div_ceil(16)).max(1);
    if jobs == 1 {
        return vec![rust];
    }
    let mut files: Vec<_> = rust
        .into_iter()
        .map(|path| {
            let bytes = root.join(&path).metadata().map_or(0, |meta| meta.len());
            (bytes, path)
        })
        .collect();
    files.sort_unstable_by(|left, right| right.cmp(left));
    let mut batches = vec![(0u64, Vec::new()); jobs];
    for (bytes, path) in files {
        if let Some((total, batch)) = batches.iter_mut().min_by_key(|(total, _)| *total) {
            *total = total.saturating_add(bytes);
            batch.push(path);
        }
    }

    batches.into_iter().map(|(_, files)| files).collect()
}

/// Cache only explicit root configuration. Automatic discovery can vary by directory.
#[expect(
    clippy::disallowed_methods,
    reason = "identify the active standalone formatter"
)]
fn cache_namespace(root: &Path, program: &Path, config: &Path, cache: &Path) -> Option<PathBuf> {
    let output = Command::new(program)
        .current_dir(root)
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() || !output.stdout.starts_with(b"rustfmt ") {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(b"rustfmt-v1:edition=2024:skip_children=true");
    hash.update(Sha256::digest(output.stdout));
    hash.update(std::fs::read(config).ok()?);
    Some(cache.join("rustfmt").join(hex::encode(hash.finalize())))
}

fn marker(root: &Path, file: &Path, namespace: &Path) -> Option<(PathBuf, [u8; 32])> {
    let mut hash = Sha256::new();
    hash.update(Sha256::digest(file.as_os_str().as_encoded_bytes()));
    hash.update(std::fs::read(root.join(file)).ok()?);
    let digest: [u8; 32] = hash.finalize().into();
    Some((namespace.join(hex::encode(digest)), digest))
}

fn check_with_program(
    root: &Path,
    base: Option<&str>,
    selected: impl Fn(&Path) -> bool,
    program: &Path,
    jobs: usize,
    cache: Option<&Path>,
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    let mut files = match changed_rust_files(root, base, selected)? {
        Discovery::Files(files) => files,
        Discovery::Skipped(reason) => return Ok((Vec::new(), Some(reason))),
    };
    if files.is_empty() {
        return Ok((Vec::new(), None));
    }
    let config = root.join(CONFIG_FILE);
    let config_path = config.is_file().then_some(config.as_path());
    let namespace = cache.and_then(|dir| cache_namespace(root, program, config_path?, dir));
    let mut pending = Vec::new();
    if let Some(dir) = &namespace {
        files.retain(|file| {
            let Some((path, digest)) = marker(root, file, dir) else {
                return true;
            };
            if std::fs::read(&path).is_ok_and(|bytes| bytes == digest) {
                return false;
            }
            pending.push((file.clone(), path, digest));
            true
        });
        if files.is_empty() {
            return Ok((Vec::new(), None));
        }
    }
    let canonical_root = root
        .canonicalize()
        .unwrap_or_else(|_err| root.to_path_buf());
    std::thread::scope(|scope| {
        let canonical = &canonical_root;
        let workers: Vec<_> = partitions(root, files, jobs)
            .into_iter()
            .map(|files| {
                scope.spawn(move || {
                    let mut violations = Vec::new();
                    for batch in files.chunks(BATCH_SIZE) {
                        let output = run_rustfmt(program, root, config_path, batch)?;
                        if !output.status.success() {
                            violations
                                .extend(parse_rustfmt_output(root, canonical, &output, batch));
                        }
                    }
                    Ok::<_, io::Error>(violations)
                })
            })
            .collect();
        let mut violations = Vec::new();
        for worker in workers {
            match worker.join().map_err(|_panic| "rustfmt thread panicked")? {
                Ok(found) => violations.extend(found),
                Err(err) if err.kind() == ErrorKind::NotFound => {
                    return Ok((Vec::new(), Some("rustfmt not installed")));
                }
                Err(err) => return Err(format!("run {}: {err}", program.display())),
            }
        }
        if violations.is_empty()
            && let (Some(dir), Some(cache)) = (&namespace, cache)
            && cache_namespace(root, program, &config, cache).as_ref() == Some(dir)
        {
            for (file, path, digest) in pending {
                if marker(root, &file, dir).is_some_and(|(_, current)| current == digest) {
                    crate::ci::cache::write_atomic(&path, &digest);
                }
            }
        }
        Ok((violations, None))
    })
}

/// Verify that changed and untracked Rust files match `rustfmt` without Cargo.
pub(crate) fn check(
    jobs: usize,
    cache: Option<&Path>,
    root: &Path,
    base: Option<&str>,
    selected: impl Fn(&Path) -> bool,
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    check_with_program(root, base, selected, Path::new("rustfmt"), jobs, cache)
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    use crate::baseline_shrink::git;
    #[test]
    fn clean_pass_fail_and_missing_binary_cases() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?; let root = dir.path();
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(root.join(CONFIG_FILE), "style_edition = \"2024\"\nnewline_style = \"Unix\"\n")?;
        std::fs::write(root.join("src/lib.rs"), "pub fn base() {}\n")?;
        for args in [&["init", "-q"][..], &["config", "user.email", "t@e.com"], &["config", "user.name", "T"], &["config", "commit.gpgsign", "false"], &["add", "."], &["commit", "-q", "-m", "base"]] { git(root, args)?; }
        let cache = root.join("cache"); assert_eq!(check(2, Some(&cache), root, Some("HEAD"), |_| true)?, (Vec::new(), None));
        std::fs::write(root.join("README.md"), "unchanged rust\n")?; assert_eq!(check(2, Some(&cache), root, None, |_| true)?, (Vec::new(), None));
        std::fs::write(root.join("src/good.rs"), "pub fn good() -> u32 {\n    42\n}\n")?; assert_eq!(check(2, Some(&cache), root, None, |_| true)?, (Vec::new(), None));
        let good = root.join("src/good.rs"); let clean = std::fs::read(&good)?; std::fs::write(&good, "fn   broken( ){}")?; assert_eq!(check(2, Some(&cache), root, None, |_| true)?.0.len(), 1); std::fs::write(good, clean)?;
        assert_eq!(check_with_program(root, None, |_| true, Path::new("norn-nonexistent-rustfmt-binary"), 1, Some(&cache))?, (Vec::new(), Some("rustfmt not installed")));
        for i in 0..32 { std::fs::write(root.join(format!("src/extra{i}.rs")), "pub fn good() {}\n")?; } std::fs::write(root.join("src/bad.rs"), "pub fn   bad( ){\nlet x=1;\n}\n")?;
        let (findings, skipped) = check(2, Some(&cache), root, None, |_| true)?;
        assert!(skipped.is_none() && findings.len() == 1 && findings[0].rule == GUARD && findings[0].message.starts_with("src/bad.rs:") && findings[0].message.contains("let x = 1;"), "{findings:?}");
        assert_eq!(check(2, Some(&cache), root, None, |path| path == Path::new("src/good.rs"))?, (Vec::new(), None));
        git(root, &["add", "src/bad.rs"])?; git(root, &["commit", "-q", "-m", "bad"])?;
        let (base_findings, base_skipped) = check(2, Some(&cache), root, Some("HEAD~1"), |_| true)?;
        assert!(base_skipped.is_none() && base_findings.len() == 1 && base_findings[0].message.starts_with("src/bad.rs:"), "{base_findings:?}");
        Ok(())
    }
}
