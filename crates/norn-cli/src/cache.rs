use std::cell::RefCell;
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use clap::Args;
pub(crate) use norn_api::uploads::sha256_hex;
use serde::Serialize;
use serde::de::DeserializeOwned;

const SCHEMA: &str = "v2";
const MAX_ENTRY_BYTES: u64 = 32 * 1024 * 1024;
const PROFILE_TAG: &str = "norn-v2";
const HASH_HEX_LEN: usize = 64;
const CMD_RECORD_HEADER_LEN: usize = 1 + 4 + HASH_HEX_LEN;

#[derive(Debug, Args)]
pub(crate) struct CacheArgs {
    #[doc = " Bypass the local compilation, checker, and scenario caches."]
    #[arg(long, global = true)]
    no_cache: bool,
    #[doc = " Override the directory used for local cache entries."]
    #[arg(long, global = true)]
    cache_dir: Option<PathBuf>,
}

struct Invocation {
    args: CacheArgs,
    cache: OnceLock<Option<Cache>>,
    stages: Option<Mutex<BTreeMap<&'static str, StageStats>>>,
    #[cfg(all(test, unix))]
    warnings: Mutex<Vec<String>>,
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
        #[cfg(all(test, unix))]
        warnings: Mutex::default(),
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

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrustFailure {
    Symlink,
    NotDirectory,
    NotRegularFile,
    WrongOwner,
    WritableByOthers,
    Unreadable,
}

#[cfg(unix)]
impl TrustFailure {
    const fn reason(self) -> &'static str {
        match self {
            Self::Symlink => "symlink is not allowed",
            Self::NotDirectory => "path is not a directory",
            Self::NotRegularFile => "entry is not a regular file",
            Self::WrongOwner => "not owned by current user",
            Self::WritableByOthers => "writable by group or others",
            Self::Unreadable => "could not verify ownership and permissions",
        }
    }
}

#[cfg(unix)]
fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpectedKind {
    Directory,
    RegularFile,
}

#[cfg(unix)]
fn check_unix_metadata(
    expected: ExpectedKind,
    is_symlink: bool,
    matches_kind: bool,
    owner_uid: u32,
    mode: u32,
    expected_uid: u32,
) -> Result<(), TrustFailure> {
    if is_symlink {
        return Err(TrustFailure::Symlink);
    }
    if !matches_kind {
        return Err(match expected {
            ExpectedKind::Directory => TrustFailure::NotDirectory,
            ExpectedKind::RegularFile => TrustFailure::NotRegularFile,
        });
    }
    if owner_uid != expected_uid {
        return Err(TrustFailure::WrongOwner);
    }
    if (mode & 0o022) != 0 {
        return Err(TrustFailure::WritableByOthers);
    }
    Ok(())
}

#[cfg(unix)]
fn check_existing_dir(path: &Path, expected_uid: u32) -> Result<bool, TrustFailure> {
    use std::os::unix::fs::MetadataExt as _;
    match fs::symlink_metadata(path) {
        Ok(meta) => check_unix_metadata(
            ExpectedKind::Directory,
            meta.file_type().is_symlink(),
            meta.is_dir(),
            meta.uid(),
            meta.mode(),
            expected_uid,
        )
        .map(|()| true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(TrustFailure::Unreadable),
    }
}

#[cfg(unix)]
fn check_present_dir(path: &Path, expected_uid: u32) -> Result<(), TrustFailure> {
    if check_existing_dir(path, expected_uid)? {
        Ok(())
    } else {
        Err(TrustFailure::Unreadable)
    }
}

#[cfg(unix)]
fn check_existing_entry(path: &Path, expected_uid: u32) -> Result<bool, TrustFailure> {
    use std::os::unix::fs::MetadataExt as _;
    match fs::symlink_metadata(path) {
        Ok(meta) => check_unix_metadata(
            ExpectedKind::RegularFile,
            meta.file_type().is_symlink(),
            meta.is_file(),
            meta.uid(),
            meta.mode(),
            expected_uid,
        )
        .map(|()| true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(TrustFailure::Unreadable),
    }
}

#[cfg(unix)]
fn format_trust_warning(path: &Path, failure: TrustFailure) -> String {
    format!(
        "norn: ignoring cache {} ({}); running without cache",
        path.display(),
        failure.reason()
    )
}

#[cfg(all(unix, test))]
fn record_trust_warning(invocation: &Invocation, line: &str) {
    invocation
        .warnings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(line.to_owned());
}

#[cfg(all(unix, not(test)))]
fn record_trust_warning(_invocation: &Invocation, _line: &str) {}

#[cfg(unix)]
fn emit_trust_warning(invocation: &Invocation, path: &Path, failure: TrustFailure) {
    let line = format_trust_warning(path, failure);
    record_trust_warning(invocation, &line);
    let mut stderr = io::stderr().lock();
    let _written = writeln!(stderr, "{line}");
}

struct Cache {
    dir: PathBuf,
    fingerprint: String,
    #[cfg(unix)]
    owner_uid: u32,
    disabled: AtomicBool,
}

impl Cache {
    fn resolve_dir(
        args: &CacheArgs,
        env_lookup: impl Fn(&str) -> Option<PathBuf>,
    ) -> Option<PathBuf> {
        args.cache_dir
            .clone()
            .or_else(|| env_lookup("NORN_CACHE_DIR"))
            .or_else(|| git_common_dir().map(|dir| dir.join("norn-cli-cache").join(SCHEMA)))
            .or_else(|| {
                env_lookup("XDG_CACHE_HOME")
                    .or_else(|| env_lookup("HOME").map(|dir| dir.join(".cache")))
                    .map(|dir| dir.join("norn").join("cli-cache").join(SCHEMA))
            })
    }

    fn new(invocation: &Invocation) -> Option<Self> {
        Self::new_with_env(invocation, env_path)
    }

    fn new_with_env(
        invocation: &Invocation,
        env_lookup: impl Fn(&str) -> Option<PathBuf>,
    ) -> Option<Self> {
        if invocation.args.no_cache || enabled("NORN_NO_CACHE") {
            return None;
        }
        let dir = Self::resolve_dir(&invocation.args, env_lookup)?;
        let fingerprint = binary_fingerprint()?;
        Self::open_for_platform(invocation, dir, fingerprint)
    }

    #[cfg(unix)]
    fn open_for_platform(
        invocation: &Invocation,
        dir: PathBuf,
        fingerprint: String,
    ) -> Option<Self> {
        Self::checked(invocation, dir, fingerprint, current_uid())
    }

    #[cfg(not(unix))]
    fn open_for_platform(
        _invocation: &Invocation,
        dir: PathBuf,
        fingerprint: String,
    ) -> Option<Self> {
        Some(Self {
            dir,
            fingerprint,
            disabled: AtomicBool::new(false),
        })
    }

    #[cfg(unix)]
    fn checked(
        invocation: &Invocation,
        dir: PathBuf,
        fingerprint: String,
        owner_uid: u32,
    ) -> Option<Self> {
        if let Err(failure) = check_existing_dir(&dir, owner_uid) {
            emit_trust_warning(invocation, &dir, failure);
            return None;
        }
        Some(Self {
            dir,
            fingerprint,
            owner_uid,
            disabled: AtomicBool::new(false),
        })
    }

    fn is_disabled(&self) -> bool {
        self.disabled.load(Ordering::Relaxed)
    }

    #[cfg(unix)]
    fn disable(&self, invocation: &Invocation, path: &Path, failure: TrustFailure) {
        if !self.disabled.swap(true, Ordering::Relaxed) {
            emit_trust_warning(invocation, path, failure);
        }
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
    key.push_str(PROFILE_TAG);
    Some(sha256_hex(key.as_bytes()))
}

#[derive(Default)]
struct KeyBuilder(Vec<u8>);

impl KeyBuilder {
    fn new() -> Self {
        Self(Vec::with_capacity(256))
    }

    fn push_u64(&mut self, value: u64) {
        self.0.extend_from_slice(&value.to_le_bytes());
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        self.push_u64(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        self.0.extend_from_slice(bytes);
    }

    fn push_str(&mut self, text: &str) {
        self.push_bytes(text.as_bytes());
    }

    fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

pub(crate) fn active() -> bool {
    with_cache(|_, _| ()).is_some()
}

fn with_cache<T>(f: impl FnOnce(&Invocation, &Cache) -> T) -> Option<T> {
    INVOCATION.with_borrow(|current| {
        let current = current.0.as_ref()?;
        let cache = current.cache.get_or_init(|| Cache::new(current)).as_ref()?;
        if cache.is_disabled() {
            return None;
        }
        Some(f(current, cache))
    })
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Entry {
    path: PathBuf,
    stage: &'static str,
}

impl Entry {
    pub(crate) fn new(stage: &'static str, inputs: impl Serialize) -> Option<Self> {
        with_cache(|_, cache| {
            let key = serde_json::to_string(&(&cache.fingerprint, inputs)).ok()?;
            let digest = sha256_hex(key.as_bytes());
            Some(Self {
                path: cache.dir.join(stage).join(digest),
                stage,
            })
        })
        .flatten()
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

    #[cfg(unix)]
    fn read_verified_bytes(&self) -> Option<Vec<u8>> {
        with_cache(|invocation, cache| {
            use std::os::unix::fs::MetadataExt as _;
            match check_existing_dir(&cache.dir, cache.owner_uid) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(failure) => {
                    cache.disable(invocation, &cache.dir, failure);
                    return None;
                }
            }
            let parent = self.path.parent()?;
            match check_existing_dir(parent, cache.owner_uid) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(failure) => {
                    cache.disable(invocation, parent, failure);
                    return None;
                }
            }
            match fs::symlink_metadata(&self.path) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    cache.disable(invocation, &self.path, TrustFailure::Symlink);
                    return None;
                }
                Ok(meta) if !meta.is_file() => {
                    cache.disable(invocation, &self.path, TrustFailure::NotRegularFile);
                    return None;
                }
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => return None,
                Err(_) => {
                    cache.disable(invocation, &self.path, TrustFailure::Unreadable);
                    return None;
                }
            }
            let Ok(opened) = crate::cell::open_regular_file_no_follow(&self.path) else {
                if fs::symlink_metadata(&self.path)
                    .is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
                {
                    return None;
                }
                cache.disable(invocation, &self.path, TrustFailure::Unreadable);
                return None;
            };
            let Ok(meta) = opened.metadata() else {
                cache.disable(invocation, &self.path, TrustFailure::Unreadable);
                return None;
            };
            if let Err(failure) = check_unix_metadata(
                ExpectedKind::RegularFile,
                false,
                meta.is_file(),
                meta.uid(),
                meta.mode(),
                cache.owner_uid,
            ) {
                cache.disable(invocation, &self.path, failure);
                return None;
            }
            crate::cell::read_file_bytes_bounded(
                &self.path,
                opened,
                MAX_ENTRY_BYTES,
                "cache entry size limit",
            )
            .ok()
        })
        .flatten()
    }

    #[cfg(not(unix))]
    fn read_verified_bytes(&self) -> Option<Vec<u8>> {
        with_cache(|_, _| {
            crate::cell::read_regular_file_bytes_bounded(
                &self.path,
                MAX_ENTRY_BYTES,
                "cache entry size limit",
            )
            .ok()
        })
        .flatten()
    }

    #[cfg(unix)]
    fn prepare_write_dir(&self) -> bool {
        with_cache(|invocation, cache| {
            let Some(parent) = self.path.parent() else {
                return false;
            };
            if let Err(failure) = check_existing_dir(&cache.dir, cache.owner_uid) {
                cache.disable(invocation, &cache.dir, failure);
                return false;
            }
            if let Err(failure) = check_existing_dir(parent, cache.owner_uid) {
                cache.disable(invocation, parent, failure);
                return false;
            }
            if let Err(failure) = check_existing_entry(&self.path, cache.owner_uid) {
                cache.disable(invocation, &self.path, failure);
                return false;
            }
            if create_private_dir(parent).is_err() {
                return false;
            }
            if let Err(failure) = check_present_dir(&cache.dir, cache.owner_uid) {
                cache.disable(invocation, &cache.dir, failure);
                return false;
            }
            if let Err(failure) = check_present_dir(parent, cache.owner_uid) {
                cache.disable(invocation, parent, failure);
                return false;
            }
            true
        })
        .unwrap_or(false)
    }

    #[cfg(not(unix))]
    fn prepare_write_dir(&self) -> bool {
        with_cache(|_, _| {
            let Some(parent) = self.path.parent() else {
                return false;
            };
            create_private_dir(parent).is_ok()
        })
        .unwrap_or(false)
    }

    fn read_raw_checked(&self) -> Option<Vec<u8>> {
        let key = self.key_bytes()?;
        let mut buf = self.read_verified_bytes()?;
        let header = buf.get_mut(..HASH_HEX_LEN)?;
        let mut stored = [0_u8; HASH_HEX_LEN];
        stored.copy_from_slice(header);
        header.copy_from_slice(&key);
        if sha256_hex(&buf).as_bytes() != stored {
            return None;
        }
        Some(buf.split_off(HASH_HEX_LEN))
    }

    fn write_raw(&self, payload: &[u8]) {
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
        if !self.prepare_write_dir() {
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
        drop(crate::authoring::atomic_io::write_bytes_atomic_nosync(
            &self.path, &buf,
        ));
    }

    pub(crate) fn read_command_output(&self) -> Option<crate::authoring::CommandOutput> {
        let output = self.read_command_output_checked();
        self.record_stats(output.is_some());
        output
    }

    fn read_command_output_checked(&self) -> Option<crate::authoring::CommandOutput> {
        let key = self.key_bytes()?;
        let mut buf = self.read_verified_bytes()?;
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
        if !self.prepare_write_dir() {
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
        drop(crate::authoring::atomic_io::write_bytes_atomic_nosync(
            &self.path, &buf,
        ));
    }
}

#[cfg(test)]
pub(crate) fn with_test_cache<T>(dir: &Path, work: impl FnOnce() -> T) -> T {
    #[cfg(unix)]
    let expected_uid = current_uid();
    with_test_cache_inner(
        dir,
        #[cfg(unix)]
        expected_uid,
        work,
    )
}

#[cfg(all(test, unix))]
pub(crate) fn with_test_cache_uid<T>(dir: &Path, expected_uid: u32, work: impl FnOnce() -> T) -> T {
    with_test_cache_inner(dir, expected_uid, work)
}

#[cfg(test)]
fn with_test_cache_inner<T>(
    dir: &Path,
    #[cfg(unix)] expected_uid: u32,
    work: impl FnOnce() -> T,
) -> T {
    let invocation = Arc::new(Invocation {
        args: CacheArgs {
            no_cache: false,
            cache_dir: Some(dir.to_owned()),
        },
        cache: OnceLock::new(),
        stages: Some(Mutex::default()),
        #[cfg(unix)]
        warnings: Mutex::default(),
    });
    #[cfg(unix)]
    let checked = Cache::checked(&invocation, dir.to_owned(), "test".into(), expected_uid);
    #[cfg(not(unix))]
    let checked = Some(Cache {
        dir: dir.to_owned(),
        fingerprint: "test".into(),
        disabled: AtomicBool::new(false),
    });
    let _initialized = invocation.cache.set(checked);
    Context(Some(invocation)).run(work)
}

#[cfg(all(test, unix))]
pub(crate) fn with_test_env_cache_dir<T>(dir: &Path, work: impl FnOnce() -> T) -> T {
    let invocation = Arc::new(Invocation {
        args: CacheArgs {
            no_cache: false,
            cache_dir: None,
        },
        cache: OnceLock::new(),
        stages: Some(Mutex::default()),
        warnings: Mutex::default(),
    });
    let env_dir = dir.to_owned();
    let checked = Cache::new_with_env(&invocation, |name| {
        (name == "NORN_CACHE_DIR").then(|| env_dir.clone())
    });
    let _initialized = invocation.cache.set(checked);
    Context(Some(invocation)).run(work)
}

#[cfg(all(test, unix))]
pub(crate) fn warnings() -> Vec<String> {
    INVOCATION.with_borrow(|current| {
        current.0.as_ref().map_or_else(Vec::new, |invocation| {
            invocation
                .warnings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    })
}

#[cfg(test)]
pub(crate) fn counts(stage: &'static str) -> (usize, usize) {
    let mut result = (0, 0);
    stats(stage, |stats| result = (stats.hits, stats.misses));
    result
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

#[cfg(all(test, unix))]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt as _, symlink};
    use std::path::PathBuf;

    use clap::Parser as _;

    use super::{
        Cache, CacheArgs, Entry, ExpectedKind, TrustFailure, active, check_existing_entry,
        check_unix_metadata, counts, current_uid, warnings, with_test_cache, with_test_cache_uid,
        with_test_env_cache_dir,
    };
    use crate::test_support::TempWorkspace;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn unix_metadata_check_enforces_symlink_kind_owner_and_write_bits() {
        assert_eq!(
            check_unix_metadata(ExpectedKind::Directory, false, true, 1000, 0o40700, 1000),
            Ok(())
        );
        assert_eq!(
            check_unix_metadata(
                ExpectedKind::RegularFile,
                false,
                true,
                1000,
                0o100_644,
                1000
            ),
            Ok(())
        );
        assert_eq!(
            check_unix_metadata(ExpectedKind::Directory, true, false, 1000, 0o120_777, 1000),
            Err(TrustFailure::Symlink)
        );
        assert_eq!(
            check_unix_metadata(ExpectedKind::Directory, false, false, 1000, 0o100_600, 1000),
            Err(TrustFailure::NotDirectory)
        );
        assert_eq!(
            check_unix_metadata(ExpectedKind::RegularFile, false, false, 1000, 0o40700, 1000),
            Err(TrustFailure::NotRegularFile)
        );
        assert_eq!(
            check_unix_metadata(ExpectedKind::Directory, false, true, 0, 0o40700, 1000),
            Err(TrustFailure::WrongOwner)
        );
        assert_eq!(
            check_unix_metadata(ExpectedKind::RegularFile, false, true, 0, 0o100_600, 1000),
            Err(TrustFailure::WrongOwner)
        );
        for mode in [0o40720, 0o40770, 0o40775, 0o40702, 0o40777] {
            assert_eq!(
                check_unix_metadata(ExpectedKind::Directory, false, true, 1000, mode, 1000),
                Err(TrustFailure::WritableByOthers)
            );
        }
        for mode in [0o100_620, 0o100_660, 0o100_602, 0o100_666] {
            assert_eq!(
                check_unix_metadata(ExpectedKind::RegularFile, false, true, 1000, mode, 1000),
                Err(TrustFailure::WritableByOthers)
            );
        }
    }

    #[test]
    fn resolve_dir_prefers_cli_flag_then_env_override() {
        let env_dir = PathBuf::from("/tmp/norn-env-cache");
        let flag_dir = PathBuf::from("/tmp/norn-flag-cache");
        let env_only = CacheArgs {
            no_cache: false,
            cache_dir: None,
        };
        assert_eq!(
            Cache::resolve_dir(&env_only, |name| (name == "NORN_CACHE_DIR")
                .then(|| env_dir.clone())),
            Some(env_dir.clone())
        );
        let with_flag = CacheArgs {
            no_cache: false,
            cache_dir: Some(flag_dir.clone()),
        };
        assert_eq!(
            Cache::resolve_dir(&with_flag, |name| (name == "NORN_CACHE_DIR")
                .then(|| env_dir.clone())),
            Some(flag_dir)
        );
    }

    #[test]
    fn untrusted_cache_dirs_from_flag_or_env_disable_cache_with_one_warning() -> TestResult {
        let scratch = TempWorkspace::new("cache-dir-trust")?;
        let real_target = scratch.path().join("real");
        fs::create_dir(&real_target)?;
        fs::set_permissions(&real_target, Permissions::from_mode(0o700))?;

        let symlink_dir = scratch.path().join("link-cache");
        symlink(&real_target, &symlink_dir)?;

        let file_path = scratch.path().join("file-cache");
        fs::write(&file_path, b"not a directory")?;
        fs::set_permissions(&file_path, Permissions::from_mode(0o600))?;

        let group_writable = scratch.path().join("group-writable");
        fs::create_dir(&group_writable)?;
        fs::set_permissions(&group_writable, Permissions::from_mode(0o720))?;

        let world_writable = scratch.path().join("world-writable");
        fs::create_dir(&world_writable)?;
        fs::set_permissions(&world_writable, Permissions::from_mode(0o702))?;

        let cases = [
            (&symlink_dir, "symlink is not allowed"),
            (&file_path, "path is not a directory"),
            (&group_writable, "writable by group or others"),
            (&world_writable, "writable by group or others"),
        ];

        for (dir, expected_reason) in cases {
            let cli = crate::Cli::try_parse_from([
                "norn",
                "check",
                "--cache-dir",
                dir.to_str().ok_or("utf8 path")?,
                "--source",
                "model.ts",
            ])?;
            super::Context::current().run(|| {
                super::begin(cli.cache, false);
                assert!(!active());
                assert!(Entry::new("check_source", "k").is_none());
                assert!(Entry::new("check_source", "k2").is_none());
                let emitted = warnings();
                assert_eq!(emitted.len(), 1, "{emitted:?}");
                assert!(
                    emitted
                        .first()
                        .is_some_and(|line| line.contains(expected_reason)),
                    "{emitted:?}"
                );
            });

            with_test_env_cache_dir(dir, || {
                assert!(!active());
                assert!(Entry::new("check_source", "k").is_none());
                let emitted = warnings();
                assert_eq!(emitted.len(), 1, "{emitted:?}");
                assert!(
                    emitted
                        .first()
                        .is_some_and(|line| line.contains(expected_reason)),
                    "{emitted:?}"
                );
            });
        }

        let wrong_owner = current_uid().wrapping_add(1);
        with_test_cache_uid(&real_target, wrong_owner, || {
            assert!(!active());
            assert!(Entry::new("check_source", "k").is_none());
            let emitted = warnings();
            assert_eq!(emitted.len(), 1, "{emitted:?}");
            assert!(
                emitted
                    .first()
                    .is_some_and(|line| line.contains("not owned by current user")),
                "{emitted:?}"
            );
        });
        Ok(())
    }

    #[test]
    fn untrusted_stage_dirs_and_entry_files_fall_back_without_overwriting() -> TestResult {
        let scratch = TempWorkspace::new("cache-entry-trust")?;
        let dir = scratch.path().join("private");
        fs::create_dir(&dir)?;
        fs::set_permissions(&dir, Permissions::from_mode(0o700))?;

        with_test_cache(&dir, || -> TestResult {
            let entry = Entry::new("check_source", "alpha").ok_or("active entry")?;
            entry.write(&"ok");
            assert_eq!(entry.read::<String>().as_deref(), Some("ok"));
            assert_eq!(warnings(), Vec::<String>::new());
            Ok(())
        })?;

        let entry_path = fs::read_dir(dir.join("check_source"))?
            .next()
            .ok_or("missing cache entry")??
            .path();
        let original = fs::read(&entry_path)?;
        assert_eq!(
            check_existing_entry(&entry_path, current_uid().wrapping_add(1)),
            Err(TrustFailure::WrongOwner)
        );

        for mode in [0o620, 0o602] {
            fs::set_permissions(&entry_path, Permissions::from_mode(mode))?;
            with_test_cache(&dir, || -> TestResult {
                let entry = Entry::new("check_source", "alpha").ok_or("active entry")?;
                assert_eq!(entry.read::<String>(), None);
                assert!(!active());
                entry.write(&"tampered-overwrite");
                let emitted = warnings();
                assert_eq!(emitted.len(), 1, "{emitted:?}");
                assert!(
                    emitted
                        .first()
                        .is_some_and(|line| line.contains("writable by group or others")),
                    "{emitted:?}"
                );
                Ok(())
            })?;
            assert_eq!(fs::read(&entry_path)?, original);
        }

        let target = scratch.path().join("symlink-target");
        fs::write(&target, &original)?;
        fs::set_permissions(&target, Permissions::from_mode(0o600))?;
        fs::remove_file(&entry_path)?;
        symlink(&target, &entry_path)?;

        with_test_cache(&dir, || -> TestResult {
            let entry = Entry::new("check_source", "alpha").ok_or("active entry")?;
            assert_eq!(entry.read::<String>(), None);
            assert!(!active());
            entry.write(&"should-not-overwrite");
            let emitted = warnings();
            assert_eq!(emitted.len(), 1, "{emitted:?}");
            assert!(
                emitted
                    .first()
                    .is_some_and(|line| line.contains("symlink is not allowed")),
                "{emitted:?}"
            );
            Ok(())
        })?;
        assert!(fs::symlink_metadata(&entry_path)?.file_type().is_symlink());
        assert_eq!(fs::read(&target)?, original);

        let stage_dir = dir.join("check_source");
        fs::remove_file(&entry_path)?;
        fs::set_permissions(&stage_dir, Permissions::from_mode(0o720))?;
        with_test_cache(&dir, || -> TestResult {
            let entry = Entry::new("check_source", "beta").ok_or("active entry")?;
            assert_eq!(entry.read::<String>(), None);
            assert!(!active());
            entry.write(&"blocked");
            let emitted = warnings();
            assert_eq!(emitted.len(), 1, "{emitted:?}");
            assert_eq!(counts("check_source"), (0, 1));
            Ok(())
        })?;
        assert_eq!(fs::read_dir(&stage_dir)?.count(), 0);
        Ok(())
    }
}
