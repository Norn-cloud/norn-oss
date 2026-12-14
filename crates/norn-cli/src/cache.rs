//! Best-effort, invocation-scoped cache shared by CLI processes and worktrees.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use clap::Args;
pub(crate) use norn_api::uploads::sha256_hex;
use serde::Serialize;
use serde::de::DeserializeOwned;

const SCHEMA: &str = "v2";
const MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
const PROFILE_SHA256: &str = include_str!(concat!(env!("OUT_DIR"), "/profile_sha256.txt"));
const HASH_HEX_LEN: usize = 64;
const CMD_RECORD_HEADER_LEN: usize = 1 + 4 + HASH_HEX_LEN;

#[derive(Debug, Args)]
pub(crate) struct CacheArgs {
    /// Bypass the local compilation, checker, and scenario caches.
    #[arg(long, global = true)]
    no_cache: bool,
    /// Override the directory used for local cache entries.
    #[arg(long, global = true)]
    cache_dir: Option<PathBuf>,
}

struct Invocation {
    args: CacheArgs,
    cache: OnceLock<Option<Cache>>,
    stages: Option<Mutex<BTreeMap<&'static str, StageStats>>>,
    effect_fingerprints: Mutex<BTreeMap<PathBuf, Option<String>>>,
}

#[derive(Default)]
struct StageStats {
    elapsed: Duration,
    wall: Duration,
    active: usize,
    active_since: Option<Instant>,
    parallel: bool,
    hits: usize,
    misses: usize,
}

thread_local! {
    static INVOCATION: RefCell<Context> = const { RefCell::new(Context(None)) };
}

#[derive(Clone)]
pub(crate) struct Context(Option<Arc<Invocation>>);

impl Context {
    pub(crate) fn current() -> Self {
        INVOCATION.with_borrow(Clone::clone)
    }

    pub(crate) fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        struct Restore(Context);
        impl Drop for Restore {
            fn drop(&mut self) {
                INVOCATION.with_borrow_mut(|current| std::mem::swap(current, &mut self.0));
            }
        }
        let _restore = Restore(INVOCATION.replace(self.clone()));
        work()
    }
}

pub(crate) fn begin(args: CacheArgs, timings: bool) {
    INVOCATION.replace(Context(Some(Arc::new(Invocation {
        args,
        cache: OnceLock::new(),
        stages: (timings || enabled("NORN_TIMINGS")).then(Mutex::default),
        effect_fingerprints: Mutex::default(),
    }))));
}

pub(crate) fn finish() {
    let Context(invocation) = INVOCATION.replace(Context(None));
    if let Some(stages) = invocation
        .as_ref()
        .and_then(|current| current.stages.as_ref())
    {
        let stages = stages
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut stderr = io::stderr().lock();
        for (stage, stats) in stages.iter() {
            let _written = writeln!(stderr, "{}", format_stage_timing(stage, stats));
        }
    }
}

fn format_stage_timing(stage: &str, stats: &StageStats) -> String {
    if stats.parallel {
        format!(
            "timings {stage}: {:.3}ms wall, {:.3}ms (cpu-sum) (hits={} misses={})",
            stats.wall.as_secs_f64() * 1_000.0,
            stats.elapsed.as_secs_f64() * 1_000.0,
            stats.hits,
            stats.misses,
        )
    } else {
        format!(
            "timings {stage}: {:.3}ms (hits={} misses={})",
            stats.elapsed.as_secs_f64() * 1_000.0,
            stats.hits,
            stats.misses,
        )
    }
}

fn enabled(name: &str) -> bool {
    env::var(name).as_deref() == Ok("1")
}

fn stats(stage: &'static str, update: impl FnOnce(&mut StageStats)) {
    INVOCATION.with_borrow(|current| {
        if let Some(stages) = current
            .0
            .as_ref()
            .and_then(|current| current.stages.as_ref())
        {
            let mut stages = stages
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            update(stages.entry(stage).or_default());
        }
    });
}

pub(crate) struct Stage {
    name: &'static str,
    start: Option<Instant>,
}

impl Drop for Stage {
    fn drop(&mut self) {
        if let Some(start) = self.start {
            let elapsed = start.elapsed();
            stats(self.name, |stats| {
                stats.elapsed = stats.elapsed.saturating_add(elapsed);
                stats.active = stats.active.saturating_sub(1);
                if stats.active == 0
                    && let Some(since) = stats.active_since.take()
                {
                    stats.wall = stats.wall.saturating_add(since.elapsed());
                }
            });
        }
    }
}

/// Mark a timing stage as executed across parallel workers so `--timings`
/// labels its cumulative worker time clearly as `(cpu-sum)` alongside wall time.
pub(crate) fn mark_parallel(name: &'static str) {
    stats(name, |stats| {
        stats.parallel = true;
    });
}

pub(crate) fn stage(name: &'static str) -> Stage {
    let active = INVOCATION.with_borrow(|current| {
        current
            .0
            .as_ref()
            .is_some_and(|current| current.stages.is_some())
    });
    let start = active.then(Instant::now);
    if start.is_some() {
        stats(name, |stats| {
            if stats.active == 0 {
                stats.active_since = Some(Instant::now());
            } else {
                stats.parallel = true;
            }
            stats.active = stats.active.saturating_add(1);
        });
    }
    Stage { name, start }
}

struct Cache {
    dir: PathBuf,
    fingerprint: String,
}

impl Cache {
    fn new(args: &CacheArgs) -> Option<Self> {
        if args.no_cache || enabled("NORN_NO_CACHE") {
            return None;
        }
        let dir = args
            .cache_dir
            .clone()
            .or_else(|| env_path("NORN_CACHE_DIR"))
            .or_else(|| git_common_dir().map(|dir| dir.join("norn-cli-cache").join(SCHEMA)))
            .or_else(|| {
                env_path("XDG_CACHE_HOME")
                    .or_else(|| env_path("HOME").map(|dir| dir.join(".cache")))
                    .map(|dir| dir.join("norn").join("cli-cache").join(SCHEMA))
            })?;
        Some(Self {
            dir,
            fingerprint: binary_fingerprint()?,
        })
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
}

fn git_common_dir() -> Option<PathBuf> {
    let cwd = env::current_dir().ok()?;
    if let Some(common) = env_path("GIT_COMMON_DIR") {
        let resolved = if common.is_absolute() {
            common
        } else {
            cwd.join(common)
        };
        return fs::canonicalize(&resolved).ok().or(Some(resolved));
    }
    let git_dir = if let Some(explicit) = env_path("GIT_DIR") {
        if explicit.is_absolute() {
            explicit
        } else {
            cwd.join(explicit)
        }
    } else {
        find_git_dir(&cwd)?
    };
    let commondir_file = git_dir.join("commondir");
    if let Ok(raw) = fs::read_to_string(&commondir_file) {
        let rel = raw.trim();
        if !rel.is_empty() {
            let candidate = Path::new(rel);
            let joined = if candidate.is_absolute() {
                candidate.to_path_buf()
            } else {
                git_dir.join(candidate)
            };
            return fs::canonicalize(&joined).ok().or(Some(joined));
        }
    }
    fs::canonicalize(&git_dir).ok().or(Some(git_dir))
}

fn find_git_dir(start: &Path) -> Option<PathBuf> {
    for ancestor in start.ancestors() {
        let dot_git = ancestor.join(".git");
        let Ok(meta) = fs::metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            return Some(dot_git);
        }
        if meta.is_file() {
            let content = fs::read_to_string(&dot_git).ok()?;
            let first = content.lines().next()?.trim();
            let raw = first.strip_prefix("gitdir:")?.trim();
            if raw.is_empty() {
                return None;
            }
            let target = Path::new(raw);
            return Some(if target.is_absolute() {
                target.to_path_buf()
            } else {
                ancestor.join(target)
            });
        }
    }
    None
}

/// On Linux, stat the running image even when a new binary replaced its pathname.
fn binary_fingerprint() -> Option<String> {
    let exe = env::current_exe().ok()?;
    #[cfg(target_os = "linux")]
    let stat = fs::metadata("/proc/self/exe").ok()?;
    #[cfg(not(target_os = "linux"))]
    let stat = fs::metadata(&exe).ok()?;
    let modified = stat.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt as _;
        (stat.dev(), stat.ino(), stat.ctime(), stat.ctime_nsec())
    };
    #[cfg(not(unix))]
    let identity = ();
    let mut key = KeyBuilder::new();
    key.push_str(SCHEMA);
    key.push_bytes(exe.as_os_str().as_encoded_bytes());
    key.push_bytes(&modified.as_nanos().to_le_bytes());
    key.push_u64(stat.len());
    #[cfg(unix)]
    {
        key.push_u64(identity.0);
        key.push_u64(identity.1);
        key.push_bytes(&identity.2.to_le_bytes());
        key.push_bytes(&identity.3.to_le_bytes());
    }
    key.push_str(PROFILE_SHA256);
    Some(sha256_hex(key.as_bytes()))
}

/// Zero-`serde_json` length-prefixed binary cache key builder.
#[derive(Default)]
pub(crate) struct KeyBuilder(Vec<u8>);

impl KeyBuilder {
    pub(crate) fn new() -> Self {
        Self(Vec::with_capacity(256))
    }

    pub(crate) fn push_bool(&mut self, value: bool) {
        self.0.push(u8::from(value));
    }

    pub(crate) fn push_u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) {
        self.push_u64(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        self.0.extend_from_slice(bytes);
    }

    pub(crate) fn push_str(&mut self, text: &str) {
        self.push_bytes(text.as_bytes());
    }

    pub(crate) fn push_opt_str(&mut self, text: Option<&str>) {
        self.push_bool(text.is_some());
        if let Some(text) = text {
            self.push_str(text);
        }
    }

    pub(crate) fn push_opt_path(&mut self, path: Option<&Path>) {
        self.push_bool(path.is_some());
        if let Some(path) = path {
            self.push_bytes(path.as_os_str().as_encoded_bytes());
        }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

pub(crate) fn active() -> bool {
    with_cache(|_| ()).is_some()
}

/// Memoizes a pinned `effect` directory fingerprint for the current CLI invocation.
///
/// Post-mount revalidation on a compile cache miss must bypass this helper so concurrent
/// edits during mounting are still detected.
pub(crate) fn memoized_effect_fingerprint(
    effect_dir: &Path,
    compute: impl FnOnce(&Path) -> Option<String>,
) -> Option<String> {
    let existing = INVOCATION.with_borrow(|current| {
        let current = current.0.as_ref()?;
        let map = current
            .effect_fingerprints
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        map.get(effect_dir).cloned()
    });
    if let Some(cached) = existing {
        return cached;
    }
    let computed = compute(effect_dir);
    INVOCATION.with_borrow(|current| {
        if let Some(current) = current.0.as_ref() {
            let mut map = current
                .effect_fingerprints
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.insert(effect_dir.to_path_buf(), computed.clone());
        }
    });
    computed
}

fn with_cache<T>(f: impl FnOnce(&Cache) -> T) -> Option<T> {
    INVOCATION.with_borrow(|current| {
        let current = current.0.as_ref()?;
        current
            .cache
            .get_or_init(|| Cache::new(&current.args))
            .as_ref()
            .map(f)
    })
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Entry {
    path: PathBuf,
    stage: &'static str,
}

impl Entry {
    pub(crate) fn new(stage: &'static str, inputs: impl Serialize) -> Option<Self> {
        with_cache(|cache| {
            let key = serde_json::to_string(&(&cache.fingerprint, inputs)).ok()?;
            let digest = sha256_hex(key.as_bytes());
            Some(Self {
                path: cache.dir.join(stage).join(digest),
                stage,
            })
        })
        .flatten()
    }

    pub(crate) fn new_raw(stage: &'static str, key_bytes: &[u8]) -> Option<Self> {
        with_cache(|cache| {
            let mut full = Vec::with_capacity(
                cache
                    .fingerprint
                    .len()
                    .saturating_add(1)
                    .saturating_add(key_bytes.len()),
            );
            full.extend_from_slice(cache.fingerprint.as_bytes());
            full.push(0);
            full.extend_from_slice(key_bytes);
            let digest = sha256_hex(&full);
            Self {
                path: cache.dir.join(stage).join(digest),
                stage,
            }
        })
    }

    fn key_bytes(&self) -> Option<[u8; HASH_HEX_LEN]> {
        let key = self.path.file_name()?.to_str()?.as_bytes();
        <[u8; HASH_HEX_LEN]>::try_from(key).ok()
    }

    fn record_stats(&self, hit: bool) {
        stats(self.stage, |stats| {
            if hit {
                stats.hits = stats.hits.saturating_add(1);
            } else {
                stats.misses = stats.misses.saturating_add(1);
            }
        });
    }

    pub(crate) fn read<T: DeserializeOwned>(&self) -> Option<T> {
        let value = self.read_checked();
        self.record_stats(value.is_some());
        value
    }

    fn read_checked<T: DeserializeOwned>(&self) -> Option<T> {
        let payload = self.read_raw_checked()?;
        serde_json::from_slice(&payload).ok()
    }

    pub(crate) fn write(&self, value: &impl Serialize) {
        if let Ok(payload) = norn_ir::canonical::canonical_json_of(value) {
            self.write_raw(&payload);
        }
    }

    /// Reads a raw key-bound binary record `[hash (64B)][payload]` with one SHA-256 pass.
    pub(crate) fn read_raw(&self) -> Option<Vec<u8>> {
        let payload = self.read_raw_checked();
        self.record_stats(payload.is_some());
        payload
    }

    fn read_raw_checked(&self) -> Option<Vec<u8>> {
        let key = self.key_bytes()?;
        let mut buf = crate::cell::read_regular_file_bytes_bounded(
            &self.path,
            MAX_ENTRY_BYTES,
            "cache entry size limit",
        )
        .ok()?;
        let header = buf.get_mut(..HASH_HEX_LEN)?;
        let mut stored = [0_u8; HASH_HEX_LEN];
        stored.copy_from_slice(header);
        header.copy_from_slice(&key);
        if sha256_hex(&buf).as_bytes() != stored {
            return None;
        }
        Some(buf.split_off(HASH_HEX_LEN))
    }

    /// Writes a raw key-bound binary record `[hash (64B)][payload]` with one SHA-256 pass.
    pub(crate) fn write_raw(&self, payload: &[u8]) {
        let Some(key) = self.key_bytes() else {
            return;
        };
        let total = HASH_HEX_LEN.saturating_add(payload.len());
        if u64::try_from(total)
            .ok()
            .is_none_or(|len| len > MAX_ENTRY_BYTES)
        {
            return;
        }
        let Some(parent) = self.path.parent() else {
            return;
        };
        if create_private_dir(parent).is_err() {
            return;
        }
        let mut buf = Vec::with_capacity(total);
        buf.extend_from_slice(&key);
        buf.extend_from_slice(payload);
        let digest = sha256_hex(&buf);
        if let Some(header) = buf.get_mut(..HASH_HEX_LEN) {
            header.copy_from_slice(digest.as_bytes());
        } else {
            return;
        }
        drop(crate::authoring::atomic_io::write_bytes_atomic(
            &self.path, &buf,
        ));
    }

    /// Reads a raw binary [`CommandOutput`] record `[exit_code][stderr_len][hash][stderr][stdout]`.
    pub(crate) fn read_command_output(&self) -> Option<crate::authoring::CommandOutput> {
        let output = self.read_command_output_checked();
        self.record_stats(output.is_some());
        output
    }

    fn read_command_output_checked(&self) -> Option<crate::authoring::CommandOutput> {
        let key = self.key_bytes()?;
        let mut buf = crate::cell::read_regular_file_bytes_bounded(
            &self.path,
            MAX_ENTRY_BYTES,
            "cache entry size limit",
        )
        .ok()?;
        let header = buf.get_mut(..CMD_RECORD_HEADER_LEN)?;
        let exit_code = *header.first()?;
        let len_bytes: [u8; 4] = header.get(1..5)?.try_into().ok()?;
        let stderr_len = usize::try_from(u32::from_le_bytes(len_bytes)).ok()?;
        let mut stored_hash = [0_u8; HASH_HEX_LEN];
        stored_hash.copy_from_slice(header.get(5..CMD_RECORD_HEADER_LEN)?);
        let stderr_end = CMD_RECORD_HEADER_LEN.checked_add(stderr_len)?;
        if stderr_end > buf.len() {
            return None;
        }
        let header = buf.get_mut(..CMD_RECORD_HEADER_LEN)?;
        header.get_mut(..HASH_HEX_LEN)?.copy_from_slice(&key);
        if let Some(slot) = header.get_mut(HASH_HEX_LEN) {
            *slot = exit_code;
        }
        header
            .get_mut(HASH_HEX_LEN.saturating_add(1)..CMD_RECORD_HEADER_LEN)?
            .copy_from_slice(&len_bytes);
        if sha256_hex(&buf).as_bytes() != stored_hash {
            return None;
        }
        let stdout_bytes = buf.split_off(stderr_end);
        let stderr_bytes = buf.split_off(CMD_RECORD_HEADER_LEN);
        Some(crate::authoring::CommandOutput {
            stdout: String::from_utf8(stdout_bytes).ok()?,
            stderr: String::from_utf8(stderr_bytes).ok()?,
            exit_code,
        })
    }

    /// Writes a raw binary [`CommandOutput`] record `[exit_code][stderr_len][hash][stderr][stdout]`.
    pub(crate) fn write_command_output(&self, output: &crate::authoring::CommandOutput) {
        let Some(key) = self.key_bytes() else {
            return;
        };
        let Ok(stderr_len) = u32::try_from(output.stderr.len()) else {
            return;
        };
        let total = CMD_RECORD_HEADER_LEN
            .saturating_add(output.stderr.len())
            .saturating_add(output.stdout.len());
        if u64::try_from(total)
            .ok()
            .is_none_or(|len| len > MAX_ENTRY_BYTES)
        {
            return;
        }
        let Some(parent) = self.path.parent() else {
            return;
        };
        if create_private_dir(parent).is_err() {
            return;
        }
        let len_bytes = stderr_len.to_le_bytes();
        let mut buf = Vec::with_capacity(total);
        buf.extend_from_slice(&key);
        buf.push(output.exit_code);
        buf.extend_from_slice(&len_bytes);
        buf.extend_from_slice(output.stderr.as_bytes());
        buf.extend_from_slice(output.stdout.as_bytes());
        let digest = sha256_hex(&buf);
        let Some(header) = buf.get_mut(..CMD_RECORD_HEADER_LEN) else {
            return;
        };
        if let Some(slot) = header.first_mut() {
            *slot = output.exit_code;
        }
        if let Some(slot) = header.get_mut(1..5) {
            slot.copy_from_slice(&len_bytes);
        }
        if let Some(slot) = header.get_mut(5..CMD_RECORD_HEADER_LEN) {
            slot.copy_from_slice(digest.as_bytes());
        } else {
            return;
        }
        drop(crate::authoring::atomic_io::write_bytes_atomic(
            &self.path, &buf,
        ));
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.recursive(true).create(path)
}

/// Retain exact JSON spelling. Some checker inputs include exact numeric tokens and diagnostics
/// whose output depends on the original envelope, so a lossy Value hash is insufficient.
pub(crate) fn json_key(text: &str) -> Option<String> {
    let size = u64::try_from(text.len()).ok()?;
    (size <= MAX_ENTRY_BYTES).then(|| sha256_hex(text.as_bytes()))
}

pub(crate) fn report<T, E, K: Serialize>(
    stage_name: &'static str,
    inputs: impl FnOnce() -> Option<K>,
    compute: impl FnOnce() -> Result<T, E>,
) -> Result<T, E>
where
    T: Serialize + DeserializeOwned,
{
    let _stage = stage(stage_name);
    let entry = active()
        .then(inputs)
        .flatten()
        .and_then(|key| Entry::new(stage_name, key));
    if let Some(report) = entry.as_ref().and_then(Entry::read) {
        return Ok(report);
    }
    let report = compute()?;
    if let Some(entry) = entry {
        entry.write(&report);
    }
    Ok(report)
}

static SNAPSHOT_TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SnapshotEntry {
    meta: Entry,
    sqlite_path: PathBuf,
}

impl SnapshotEntry {
    pub(crate) fn new(stage: &'static str, inputs: impl Serialize) -> Option<Self> {
        let meta = Entry::new(stage, inputs)?;
        let sqlite_path = meta.path.with_extension("sqlite");
        Some(Self { meta, sqlite_path })
    }

    pub(crate) fn key(&self) -> Option<&str> {
        self.meta.path.file_name()?.to_str()
    }

    pub(crate) fn try_open<T>(&self, open: impl FnOnce(&Path) -> Option<T>) -> Option<T> {
        let opened = self.verified_path().and_then(open);
        stats(self.meta.stage, |stats| {
            if opened.is_some() {
                stats.hits = stats.hits.saturating_add(1);
            } else {
                stats.misses = stats.misses.saturating_add(1);
            }
        });
        opened
    }

    fn verified_path(&self) -> Option<&Path> {
        let expected_sha: String = self.meta.read_checked()?;
        let meta = fs::symlink_metadata(&self.sqlite_path).ok()?;
        if !meta.file_type().is_file() || meta.len() > MAX_ENTRY_BYTES {
            return None;
        }
        let bytes = fs::read(&self.sqlite_path).ok()?;
        (sha256_hex(&bytes) == expected_sha).then_some(self.sqlite_path.as_path())
    }

    pub(crate) fn save(&self, write_snapshot: impl FnOnce(&Path) -> bool) {
        let Some(parent) = self.sqlite_path.parent() else {
            return;
        };
        if create_private_dir(parent).is_err() {
            return;
        }
        let Some(name) = self.sqlite_path.file_name().and_then(|s| s.to_str()) else {
            return;
        };
        let seq = SNAPSHOT_TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp_path = parent.join(format!(".{name}.tmp-{}-{seq}", std::process::id()));
        if !write_snapshot(&tmp_path) {
            drop(fs::remove_file(&tmp_path));
            return;
        }
        let Ok(bytes) = fs::read(&tmp_path) else {
            drop(fs::remove_file(&tmp_path));
            return;
        };
        if !u64::try_from(bytes.len()).is_ok_and(|len| len <= MAX_ENTRY_BYTES) {
            drop(fs::remove_file(&tmp_path));
            return;
        }
        let digest = sha256_hex(&bytes);
        if fs::rename(&tmp_path, &self.sqlite_path).is_ok() {
            self.meta.write(&digest);
        } else {
            drop(fs::remove_file(&tmp_path));
        }
    }
}
