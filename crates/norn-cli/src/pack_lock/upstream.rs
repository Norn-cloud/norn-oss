use super::store::{Files, PackKind, Source, check_collisions, checked_relative};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const INDEX_FILE: &str = "norn-packs.json";
const INDEX_FORMAT: &str = "norn-packs-index/1";
const MAX_PACK_FILES: usize = 10_000;
const MAX_PACK_BYTES: usize = 64 * 1024 * 1024;
const HARDENING: [&str; 4] = [
    "core.hooksPath=/dev/null",
    "core.fsmonitor=false",
    "credential.interactive=false",
    "protocol.allow=never",
];

pub(super) fn git_command(dir: &Path, transport: &str, args: &[&str]) -> Command {
    #[allow(
        clippy::disallowed_methods,
        reason = "pack commands read upstream packs through git, isolated in a private cache"
    )]
    let mut command = Command::new("git");
    command
        .env_clear()
        .env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        )
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C");
    for setting in HARDENING {
        command.arg("-c").arg(setting);
    }
    command
        .arg("-c")
        .arg(format!("protocol.{transport}.allow=always"))
        .arg("-C")
        .arg(dir)
        .args(args);
    command
}

pub(super) fn git(
    dir: &Path,
    transport: &str,
    args: &[&str],
    input: Option<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    let mut command = git_command(dir, transport, args);
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run git: {error}"))?;
    let writer = match (input, child.stdin.take()) {
        (Some(bytes), Some(mut stdin)) => Some(std::thread::spawn(move || stdin.write_all(&bytes))),
        (Some(_) | None, _) => None,
    };
    let output = child
        .wait_with_output()
        .map_err(|error| format!("git failed: {error}"))?;
    if let Some(writer) = writer {
        writer
            .join()
            .map_err(|panic| format!("git input writer stopped: {panic:?}"))?
            .map_err(|error| format!("cannot write to git: {error}"))?;
    }
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

pub(super) fn cache_root() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
        .ok_or("neither XDG_CACHE_HOME nor HOME names a cache directory")?;
    Ok(base.join("norn").join("pack-cache"))
}

#[cfg(unix)]
fn private_dir(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let metadata =
        std::fs::symlink_metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !metadata.is_dir() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(format!(
            "{}: the pack cache must be a real directory only you can read (mode 0700)",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn private_dir(path: &Path) -> Result<(), String> {
    Err(format!(
        "{}: private pack caches need Unix permissions",
        path.display()
    ))
}

pub(super) fn checked_reference(reference: &str) -> Result<&str, String> {
    let usable = !reference.is_empty()
        && !reference.starts_with('-')
        && reference
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'));
    if usable {
        Ok(reference)
    } else {
        Err(format!("`{reference}` is not a branch, tag or commit name"))
    }
}

pub(super) struct Upstream {
    cache: PathBuf,
    transport: &'static str,
}

impl Upstream {
    pub(super) fn fetch(
        cache_root: &Path,
        source: &Source,
        project_path: &Path,
    ) -> Result<Self, String> {
        let project = project_path
            .canonicalize()
            .map_err(|error| format!("{}: {error}", project_path.display()))?;
        if let Source::Local(path) = source {
            let canonical = path
                .canonicalize()
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if canonical.starts_with(&project) {
                return Err(format!(
                    "{}: a local pack source may not be the project or inside it",
                    canonical.display()
                ));
            }
        }
        if cache_root.starts_with(&project) || cache_root.starts_with(project_path) {
            return Err(format!(
                "{}: the pack cache may not live inside the project",
                cache_root.display()
            ));
        }
        let url = source.fetch_target();
        let transport = match source {
            Source::Git(_) => "https",
            Source::Local(_) => "file",
        };
        private_dir(cache_root)?;
        let cache = cache_root.join(format!(
            "{}.git",
            norn_api::uploads::sha256_hex(url.as_bytes())
        ));
        private_dir(&cache)?;
        let cache = cache
            .canonicalize()
            .map_err(|error| format!("{}: {error}", cache.display()))?;
        if cache.starts_with(&project) {
            return Err(format!(
                "{}: the pack cache may not live inside the project",
                cache.display()
            ));
        }
        let upstream = Self { cache, transport };
        if !upstream.cache.join("HEAD").is_file() {
            upstream.run(&["init", "--quiet", "--bare"], None)?;
        }
        upstream
            .run(
                &[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--prune",
                    "--",
                    &url,
                    "+refs/heads/*:refs/remotes/upstream/*",
                    "+refs/tags/*:refs/tags/*",
                ],
                None,
            )
            .map_err(|error| format!("cannot fetch {url}: {error}"))?;
        Ok(upstream)
    }

    fn run(&self, args: &[&str], input: Option<Vec<u8>>) -> Result<Vec<u8>, String> {
        git(&self.cache, self.transport, args, input)
    }

    pub(super) fn resolve(&self, reference: &str) -> Result<String, String> {
        let reference = checked_reference(reference)?;
        let candidates = [
            format!("refs/remotes/upstream/{reference}^{{commit}}"),
            format!("refs/tags/{reference}^{{commit}}"),
            format!("{reference}^{{commit}}"),
        ];
        for candidate in &candidates {
            if let Ok(out) = self.run(
                &[
                    "rev-parse",
                    "--verify",
                    "--quiet",
                    "--end-of-options",
                    candidate.as_str(),
                ],
                None,
            ) {
                let commit = String::from_utf8_lossy(&out).trim().to_owned();
                if is_commit_id(&commit) {
                    return Ok(commit);
                }
            }
        }
        Err(format!(
            "upstream has no branch, tag or commit named `{reference}`"
        ))
    }

    fn object_type(&self, commit: &str, path: &str) -> Option<String> {
        let spec = format!("{commit}:{path}");
        self.run(&["cat-file", "-t", "--end-of-options", &spec], None)
            .ok()
            .map(|out| String::from_utf8_lossy(&out).trim().to_owned())
    }

    pub(super) fn pack_info(
        &self,
        commit: &str,
        pack: &str,
    ) -> Result<(String, Option<PackKind>), String> {
        if !is_commit_id(commit) {
            return Err(format!("`{commit}` is not a full commit id"));
        }
        let spec = format!("{commit}:{INDEX_FILE}");
        let bytes = self
            .run(&["cat-file", "blob", "--end-of-options", &spec], None)
            .map_err(|error| format!("upstream {commit} has no {INDEX_FILE}: {error}"))?;
        let index: serde_json::Value = serde_json::from_slice(&bytes)
            .map_err(|error| format!("{INDEX_FILE} at {commit}: {error}"))?;
        if index.get("format").and_then(serde_json::Value::as_str) != Some(INDEX_FORMAT) {
            return Err(format!("{INDEX_FILE} at {commit} is not {INDEX_FORMAT}"));
        }
        let entry = index
            .get("packs")
            .and_then(|packs| packs.get(pack))
            .ok_or_else(|| format!("upstream {INDEX_FILE} at {commit} has no pack `{pack}`"))?;
        let path = entry
            .get("path")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                format!("upstream {INDEX_FILE} at {commit} has no path for pack `{pack}`")
            })?
            .trim_end_matches('/')
            .to_owned();
        let pack_kind = match entry.get("kind") {
            None => None,
            Some(serde_json::Value::String(kind)) if kind == "source-v2" => {
                Some(PackKind::SourceV2)
            }
            Some(serde_json::Value::String(_)) => None,
            Some(_) => {
                return Err(format!(
                    "{INDEX_FILE} at {commit} has an invalid kind for pack `{pack}`"
                ));
            }
        };
        checked_relative(&path)?;
        if self.object_type(commit, &path).as_deref() != Some("tree") {
            return Err(format!(
                "upstream {INDEX_FILE} at {commit} points `{pack}` at {path}, which is not a directory there"
            ));
        }
        Ok((path, pack_kind))
    }

    pub(super) fn files(&self, commit: &str, path: &str) -> Result<Files, String> {
        if self.object_type(commit, path).as_deref() != Some("tree") {
            return Err(format!("{path} is not a directory at upstream {commit}"));
        }
        let listing = self.run(
            &["ls-tree", "-r", "-z", "--full-tree", commit, "--", path],
            None,
        )?;
        let prefix = format!("{path}/");
        let mut entries = Vec::new();
        for record in listing
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let text = std::str::from_utf8(record)
                .map_err(|error| format!("upstream path is not UTF-8: {error}"))?;
            let (meta, full) = text
                .split_once('\t')
                .ok_or_else(|| format!("unexpected git listing `{text}`"))?;
            let mut fields = meta.split(' ');
            let (Some(mode), Some(kind), Some(object)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return Err(format!("unexpected git listing `{text}`"));
            };
            let relative = full
                .strip_prefix(&prefix)
                .ok_or_else(|| format!("{full} is outside {path}"))?;
            if kind != "blob" || mode == "120000" {
                return Err(format!("{full}: only regular files belong to a pack"));
            }
            checked_relative(relative)?;
            entries.push((relative.to_owned(), object.to_owned()));
        }
        if entries.is_empty() {
            return Err(format!("{path} at upstream {commit} has no files"));
        }
        if entries.len() > MAX_PACK_FILES {
            return Err(format!("{path} has more than {MAX_PACK_FILES} files"));
        }
        check_collisions(entries.iter().map(|(relative, _)| relative))?;
        self.read_blobs(&entries)
    }

    fn read_blobs(&self, entries: &[(String, String)]) -> Result<Files, String> {
        let mut request = String::new();
        for (_, object) in entries {
            request.push_str(object);
            request.push('\n');
        }
        let raw = self.run(&["cat-file", "--batch"], Some(request.into_bytes()))?;
        let mut rest = raw.as_slice();
        let mut files = BTreeMap::new();
        let mut total = 0_usize;
        for (relative, object) in entries {
            let newline = rest
                .iter()
                .position(|byte| *byte == b'\n')
                .ok_or("truncated git object stream")?;
            let (header, tail) = rest.split_at(newline);
            let header = String::from_utf8_lossy(header);
            let mut fields = header.split(' ');
            if fields.next() != Some(object.as_str()) || fields.next() != Some("blob") {
                return Err(format!("git could not read {relative}"));
            }
            let size: usize = fields
                .next()
                .and_then(|size| size.parse().ok())
                .ok_or_else(|| format!("git could not size {relative}"))?;
            total = total.saturating_add(size);
            if total > MAX_PACK_BYTES {
                return Err("pack is larger than 64 MiB".to_owned());
            }
            let body = tail.get(1..).ok_or("truncated git object stream")?;
            let content = body.get(..size).ok_or("truncated git object stream")?;
            rest = body.get(size.saturating_add(1)..).unwrap_or_default();
            files.insert(relative.clone(), content.to_vec());
        }
        Ok(files)
    }
}

pub(super) fn is_commit_id(text: &str) -> bool {
    text.len() == 40
        && text
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
