use std::io::{Read as _, Write as _};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) const MAX_SOURCE_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub(crate) const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const MAX_WALK_DEPTH: usize = 32;
pub(crate) const MAX_SCANNED_ENTRIES: usize = 16_384;
pub(crate) const MAX_TREE_FILES: usize = 1_024;
pub(crate) const MAX_TREE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_ANCESTOR_DEPTH: usize = 64;

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub(crate) struct InvocationBudget {
    pub(super) questions: Option<Vec<norn_authoring::RetainedDefinitionDoc>>,
    max_scanned_entries: usize,
    scanned_entries: usize,
    max_accepted_files: usize,
    accepted_files: usize,
    max_file_bytes: u64,
    max_bytes_read: u64,
    bytes_read: u64,
    max_output_bytes: usize,
    retained_output_bytes: usize,
    pub(super) inputs: Option<std::collections::BTreeMap<PathBuf, Vec<String>>>,
}

impl InvocationBudget {
    pub(crate) const fn new() -> Self {
        Self {
            questions: None,
            inputs: None,
            max_scanned_entries: MAX_SCANNED_ENTRIES,
            scanned_entries: 0,
            max_accepted_files: MAX_TREE_FILES,
            accepted_files: 0,
            max_file_bytes: MAX_SOURCE_FILE_BYTES,
            max_bytes_read: MAX_TREE_BYTES,
            bytes_read: 0,
            max_output_bytes: MAX_OUTPUT_BYTES,
            retained_output_bytes: 0,
        }
    }

    #[cfg(test)]
    pub(crate) const fn with_limits(
        max_scanned_entries: usize,
        max_accepted_files: usize,
        max_file_bytes: u64,
        max_bytes_read: u64,
        max_output_bytes: usize,
    ) -> Self {
        Self {
            questions: None,
            inputs: None,
            max_scanned_entries,
            scanned_entries: 0,
            max_accepted_files,
            accepted_files: 0,
            max_file_bytes,
            max_bytes_read,
            bytes_read: 0,
            max_output_bytes,
            retained_output_bytes: 0,
        }
    }

    pub(crate) fn charge_scanned_entry(&mut self, dir: &Path) -> Result<(), String> {
        let next = self
            .scanned_entries
            .checked_add(1)
            .filter(|&count| count <= self.max_scanned_entries)
            .ok_or_else(|| {
                format!(
                    "{}: directory scan exceeds {} entry invocation limit",
                    dir.display(),
                    self.max_scanned_entries
                )
            })?;
        self.scanned_entries = next;
        Ok(())
    }

    pub(crate) fn charge_accepted_file(&mut self, path: &Path) -> Result<(), String> {
        let next = self
            .accepted_files
            .checked_add(1)
            .filter(|&count| count <= self.max_accepted_files)
            .ok_or_else(|| {
                format!(
                    "{}: invocation exceeds {} file limit",
                    path.display(),
                    self.max_accepted_files
                )
            })?;
        self.accepted_files = next;
        Ok(())
    }

    pub(crate) fn check_file_size_hint(
        &self,
        path: &Path,
        reported_len: u64,
    ) -> Result<(), String> {
        if reported_len > self.max_file_bytes {
            return Err(format!(
                "{}: exceeds {} byte authoring source limit",
                path.display(),
                self.max_file_bytes
            ));
        }
        if self
            .bytes_read
            .checked_add(reported_len)
            .is_none_or(|total| total > self.max_bytes_read)
        {
            return Err(format!(
                "{}: invocation exceeds {} byte read limit",
                path.display(),
                self.max_bytes_read
            ));
        }
        Ok(())
    }

    pub(crate) fn charge_read_chunk(
        &mut self,
        path: &Path,
        file_bytes_so_far: u64,
        chunk_bytes: u64,
    ) -> Result<(), String> {
        if file_bytes_so_far > self.max_file_bytes {
            return Err(format!(
                "{}: exceeds {} byte authoring source limit",
                path.display(),
                self.max_file_bytes
            ));
        }
        let next = self
            .bytes_read
            .checked_add(chunk_bytes)
            .filter(|&total| total <= self.max_bytes_read)
            .ok_or_else(|| {
                format!(
                    "{}: invocation exceeds {} byte read limit",
                    path.display(),
                    self.max_bytes_read
                )
            })?;
        self.bytes_read = next;
        Ok(())
    }

    pub(crate) fn charge_output_bytes(&mut self, label: &str, bytes: usize) -> Result<(), String> {
        let next = self
            .retained_output_bytes
            .checked_add(bytes)
            .filter(|&total| total <= self.max_output_bytes)
            .ok_or_else(|| {
                format!(
                    "{label}: invocation exceeds {} byte output limit",
                    self.max_output_bytes
                )
            })?;
        self.retained_output_bytes = next;
        Ok(())
    }

    #[cfg(test)]
    pub(crate) const fn bytes_read(&self) -> u64 {
        self.bytes_read
    }

    #[cfg(test)]
    pub(crate) const fn scanned_entries(&self) -> usize {
        self.scanned_entries
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceLang {
    TypeScript,
}

pub(crate) struct BoundedJsonWriter<'a> {
    label: &'a str,
    out: &'a mut Vec<u8>,
    budget: &'a mut InvocationBudget,
}

impl<'a> BoundedJsonWriter<'a> {
    pub(crate) fn new(
        label: &'a str,
        out: &'a mut Vec<u8>,
        budget: &'a mut InvocationBudget,
    ) -> Self {
        Self { label, out, budget }
    }
}

impl std::io::Write for BoundedJsonWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.budget
            .charge_output_bytes(self.label, buf.len())
            .map_err(std::io::Error::other)?;
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) struct BoundedJsonArray {
    out: Vec<u8>,
    count: usize,
}

impl BoundedJsonArray {
    pub(crate) const fn new() -> Self {
        Self {
            out: Vec::new(),
            count: 0,
        }
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.count == 0
    }

    fn push_prefix(&mut self, label: &str, budget: &mut InvocationBudget) -> Result<(), String> {
        let prefix: &[u8] = if self.count == 0 { b"[" } else { b"," };
        BoundedJsonWriter::new(label, &mut self.out, budget)
            .write_all(prefix)
            .map_err(|err| err.to_string())
    }

    pub(crate) fn push_value(
        &mut self,
        label: &str,
        value: &serde_json::Value,
        budget: &mut InvocationBudget,
    ) -> Result<(), String> {
        let _captured = self.push_value_capturing(label, value, budget, false)?;
        Ok(())
    }

    pub(crate) fn push_value_capturing(
        &mut self,
        label: &str,
        value: &serde_json::Value,
        budget: &mut InvocationBudget,
        capture: bool,
    ) -> Result<Option<Box<serde_json::value::RawValue>>, String> {
        self.push_prefix(label, budget)?;
        let body_start = self.out.len();
        {
            let mut writer = BoundedJsonWriter::new(label, &mut self.out, budget);
            write_canonical_json_value(&mut writer, value)?;
        }
        let captured = if capture {
            let slice = self
                .out
                .get(body_start..)
                .ok_or_else(|| format!("{label}: internal buffer range error"))?;
            let json = std::str::from_utf8(slice)
                .map_err(|err| format!("{label}: invalid UTF-8: {err}"))?;
            let raw = serde_json::value::RawValue::from_string(json.to_owned())
                .map_err(|err| format!("{label}: invalid canonical JSON: {err}"))?;
            Some(raw)
        } else {
            None
        };
        self.count = self.count.saturating_add(1);
        Ok(captured)
    }

    pub(crate) fn push_raw_json(
        &mut self,
        label: &str,
        raw_json: &str,
        budget: &mut InvocationBudget,
    ) -> Result<(), String> {
        self.push_prefix(label, budget)?;
        BoundedJsonWriter::new(label, &mut self.out, budget)
            .write_all(raw_json.as_bytes())
            .map_err(|err| err.to_string())?;
        self.count = self.count.saturating_add(1);
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        label: &str,
        budget: &mut InvocationBudget,
    ) -> Result<String, String> {
        let suffix: &[u8] = if self.count == 0 { b"[]\n" } else { b"]\n" };
        BoundedJsonWriter::new(label, &mut self.out, budget)
            .write_all(suffix)
            .map_err(|err| err.to_string())?;
        String::from_utf8(self.out).map_err(|err| format!("{label}: invalid UTF-8: {err}"))
    }
}

pub(crate) fn write_canonical_json_value(
    writer: &mut BoundedJsonWriter<'_>,
    value: &serde_json::Value,
) -> Result<(), String> {
    let rendered = norn_authoring::compact_canonical_json(value).map_err(|err| err.to_string())?;
    writer
        .write_all(rendered.as_bytes())
        .map_err(|err| err.to_string())
}

#[derive(Clone, Debug)]
pub(crate) struct LoadedFile {
    pub(crate) display_path: PathBuf,
    pub(crate) rel_path: PathBuf,
    pub(crate) content: String,
}

pub(crate) fn is_declaration_file(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    bytes.ends_with(b".d.ts") || bytes.ends_with(b".d.mts") || bytes.ends_with(b".d.cts")
}

pub(crate) fn is_tooling_file(file_name: &str) -> bool {
    matches!(
        file_name,
        "tsconfig.json" | "package.json" | "package-lock.json" | "moon.yml"
    )
}

pub(crate) fn has_typescript_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ts") || ext.eq_ignore_ascii_case("tsx"))
}

pub(crate) fn classify_source_file(path: &Path) -> Option<SourceLang> {
    if has_typescript_extension(path) {
        let name = path.file_name().and_then(std::ffi::OsStr::to_str)?;
        if !is_declaration_file(name) {
            return Some(SourceLang::TypeScript);
        }
    }
    None
}

pub(crate) fn is_json_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

pub(crate) fn is_formattable_file(name: &str, path: &Path) -> bool {
    !is_declaration_file(name) && classify_source_file(path).is_some()
}

pub(crate) fn display_posix_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    raw.strip_prefix("./").unwrap_or(&raw).to_owned()
}

pub(crate) fn should_skip_dir(name: &str) -> bool {
    name.starts_with('.') || name == "node_modules" || name == "target"
}

pub(crate) fn validate_safe_relative(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return Err(format!("invalid relative source path `{raw}`"));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(format!("source path `{raw}` must be relative"));
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => clean.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("source path `{raw}` must stay inside the project"));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("source path `{raw}` must not be empty"));
    }
    Ok(clean)
}

pub(crate) fn read_opened_file_budgeted(
    mut file: std::fs::File,
    display_path: &Path,
    budget: &mut InvocationBudget,
) -> Result<String, String> {
    let meta = file
        .metadata()
        .map_err(|err| format!("{}: {err}", display_path.display()))?;
    if !meta.file_type().is_file() {
        return Err(format!("{}: not a regular file", display_path.display()));
    }
    budget.check_file_size_hint(display_path, meta.len())?;

    let mut bytes = Vec::new();
    let mut file_bytes: u64 = 0;
    let mut chunk = [0_u8; 16_384];
    loop {
        let count = match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(read_len) => read_len,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(format!("{}: {err}", display_path.display())),
        };
        let count_u64 =
            u64::try_from(count).map_err(|err| format!("{}: {err}", display_path.display()))?;
        file_bytes = file_bytes
            .checked_add(count_u64)
            .ok_or_else(|| format!("{}: file size overflow", display_path.display()))?;
        budget.charge_read_chunk(display_path, file_bytes, count_u64)?;
        if let Some(slice) = chunk.get(..count) {
            bytes.extend_from_slice(slice);
        }
    }
    if let Some(inputs) = &mut budget.inputs {
        inputs
            .entry(display_path.to_owned())
            .or_default()
            .push(crate::cache::sha256_hex(&bytes));
    }
    String::from_utf8(bytes)
        .map_err(|err| format!("{}: invalid UTF-8: {err}", display_path.display()))
}

#[cfg(unix)]
pub(crate) fn ancestor_dir_flags() -> rustix::fs::OFlags {
    use rustix::fs::OFlags;
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "freebsd"))]
    {
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
    }
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "freebsd")))]
    {
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
    }
}

#[cfg(unix)]
pub(crate) fn final_dir_flags() -> rustix::fs::OFlags {
    use rustix::fs::OFlags;
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

#[cfg(unix)]
pub(crate) fn format_dir_open_error(
    parent_fd: std::os::fd::BorrowedFd<'_>,
    segment: &std::ffi::OsStr,
    walked: &Path,
    err: rustix::io::Errno,
) -> String {
    use rustix::fs::{AtFlags, FileType, statat};
    use rustix::io::Errno;

    if err == Errno::LOOP {
        return format!("{}: symlinks are refused", walked.display());
    }
    if err == Errno::NOTDIR
        && let Ok(stat) = statat(parent_fd, segment, AtFlags::SYMLINK_NOFOLLOW)
        && FileType::from_raw_mode(stat.st_mode) == FileType::Symlink
    {
        return format!("{}: symlinks are refused", walked.display());
    }
    if err == Errno::NOTDIR {
        return format!("{}: not a directory", walked.display());
    }
    format!("{}: {err}", walked.display())
}

#[cfg(unix)]
pub(crate) fn open_dir_components_no_follow(dir: &Path) -> Result<std::os::fd::OwnedFd, String> {
    use rustix::fs::{CWD, Mode, openat};
    use std::os::fd::AsFd as _;

    let mut is_absolute = false;
    let mut segments: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in dir.components() {
        match comp {
            Component::RootDir => is_absolute = true,
            Component::CurDir => {}
            Component::ParentDir => segments.push(std::ffi::OsStr::new("..")),
            Component::Normal(seg) => segments.push(seg),
            Component::Prefix(_) => {
                return Err(format!("{}: unsupported path prefix", dir.display()));
            }
        }
    }
    let start_name = if is_absolute { "/" } else { "." };
    if segments.is_empty() {
        return openat(CWD, start_name, final_dir_flags(), Mode::empty())
            .map_err(|err| format!("{}: {err}", dir.display()));
    }
    let mut current = openat(CWD, start_name, ancestor_dir_flags(), Mode::empty())
        .map_err(|err| format!("{start_name}: {err}"))?;
    let mut walked = if is_absolute {
        PathBuf::from("/")
    } else {
        PathBuf::new()
    };
    let last_idx = segments.len().saturating_sub(1);
    for (idx, segment) in segments.iter().enumerate() {
        let flags = if idx == last_idx {
            final_dir_flags()
        } else {
            ancestor_dir_flags()
        };
        walked.push(segment);
        current = openat(current.as_fd(), *segment, flags, Mode::empty())
            .map_err(|err| format_dir_open_error(current.as_fd(), segment, &walked, err))?;
    }
    Ok(current)
}

#[cfg(unix)]
pub(crate) fn open_entry_no_follow<P: rustix::path::Arg>(
    dir: impl std::os::fd::AsFd,
    name: P,
    display_path: &Path,
) -> Result<std::fs::File, String> {
    use rustix::fs::{Mode, OFlags, openat};
    use rustix::io::Errno;

    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    openat(dir, name, flags, Mode::empty())
        .map(std::fs::File::from)
        .map_err(|err| {
            if err == Errno::LOOP {
                format!("{}: symlinks are refused", display_path.display())
            } else if err == Errno::NXIO || err == Errno::OPNOTSUPP {
                format!("{}: not a regular file", display_path.display())
            } else {
                format!("{}: {err}", display_path.display())
            }
        })
}

#[cfg(not(unix))]
fn verify_no_symlink_ancestors_non_unix(dir: &Path) -> Result<(), String> {
    let mut cursor = PathBuf::new();
    for comp in dir.components() {
        cursor.push(comp.as_os_str());
        if matches!(comp, Component::Normal(_)) {
            let meta = std::fs::symlink_metadata(&cursor)
                .map_err(|err| format!("{}: {err}", cursor.display()))?;
            if meta.file_type().is_symlink() {
                return Err(format!("{}: symlinks are refused", cursor.display()));
            }
            if !meta.is_dir() {
                return Err(format!("{}: not a directory", cursor.display()));
            }
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(crate) struct TrustedDir {
    #[cfg(unix)]
    fd: std::os::fd::OwnedFd,
    display_path: PathBuf,
}

pub(crate) struct PinnedLoadedFile {
    pub(crate) parent: Arc<TrustedDir>,
    pub(crate) file_name: String,
    pub(crate) display_path: PathBuf,
    pub(crate) content: String,
}

#[derive(Debug)]
pub(crate) struct TopLevelScan {
    pub(crate) files: Vec<LoadedFile>,
    pub(crate) subdirs: Vec<(PathBuf, Arc<TrustedDir>)>,
}

pub(crate) enum PinnedSourceTarget {
    Directory(TrustedDir),
    File {
        parent_dir: TrustedDir,
        file_name: String,
        display_path: PathBuf,
        opened: std::fs::File,
    },
}

pub(super) fn normalized(path: &Path) -> Vec<Component<'_>> {
    let mut parts: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(parts.last(), Some(Component::Normal(_))) {
                    parts.pop();
                } else if !matches!(
                    parts.last(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    parts.push(component);
                }
            }
            Component::Normal(_) | Component::RootDir | Component::Prefix(_) => {
                parts.push(component);
            }
        }
    }
    parts
}

pub(crate) fn lexical_absolute(path: &Path) -> Result<PathBuf, String> {
    let absolute =
        std::path::absolute(path).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(normalized(&absolute).into_iter().collect())
}

impl TrustedDir {
    pub(super) fn project_parent(
        &self,
        boundary: Option<&Path>,
    ) -> Result<Option<(PathBuf, Self)>, String> {
        let path = lexical_absolute(self.display_path())?;
        let Some(parent) = path.parent() else {
            return Ok(None);
        };
        if boundary.is_some_and(|floor| !parent.starts_with(floor)) {
            return Ok(None);
        }
        let dir = Self::open(parent)?;
        #[cfg(unix)]
        {
            let identity = |current: &Self| {
                rustix::fs::fstat(current.as_fd())
                    .map(|stat| (stat.st_dev, stat.st_ino))
                    .map_err(|error| format!("{}: {error}", current.display_path().display()))
            };
            let relative = path
                .strip_prefix(parent)
                .map_err(|error| error.to_string())?;
            if identity(self)? != identity(&dir.open_subdir_rel(relative)?)? {
                return Err(format!(
                    "{}: project path changed while checking",
                    path.display()
                ));
            }
        }
        Ok(Some((path, dir)))
    }

    #[cfg(unix)]
    pub(crate) const fn from_fd(fd: std::os::fd::OwnedFd, display_path: PathBuf) -> Self {
        Self { fd, display_path }
    }

    #[cfg(unix)]
    pub(crate) fn as_fd(&self) -> std::os::fd::BorrowedFd<'_> {
        use std::os::fd::AsFd as _;
        self.fd.as_fd()
    }

    pub(crate) fn open(dir: &Path) -> Result<Self, String> {
        #[cfg(unix)]
        {
            Ok(Self {
                fd: open_dir_components_no_follow(dir)?,
                display_path: dir.to_path_buf(),
            })
        }
        #[cfg(not(unix))]
        {
            verify_no_symlink_ancestors_non_unix(dir)?;
            let meta = std::fs::symlink_metadata(dir)
                .map_err(|err| format!("{}: {err}", dir.display()))?;
            if meta.file_type().is_symlink() {
                return Err(format!("{}: symlinks are refused", dir.display()));
            }
            if !meta.is_dir() {
                return Err(format!("{}: not a directory", dir.display()));
            }
            Ok(Self {
                display_path: dir.to_path_buf(),
            })
        }
    }

    pub(crate) fn display_path(&self) -> &Path {
        &self.display_path
    }

    pub(crate) fn open_subdir_rel(&self, rel: &Path) -> Result<Self, String> {
        let mut segments: Vec<&std::ffi::OsStr> = Vec::new();
        for comp in rel.components() {
            match comp {
                Component::Normal(seg) => segments.push(seg),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(format!(
                        "{}: relative path `{}` must stay inside directory",
                        self.display_path.display(),
                        rel.display()
                    ));
                }
            }
        }
        if segments.is_empty() {
            return Err(format!(
                "{}: relative subdirectory path must not be empty",
                self.display_path.display()
            ));
        }
        #[cfg(unix)]
        {
            use rustix::fs::{Mode, openat};
            use std::os::fd::AsFd;

            let mut walked = self.display_path.clone();
            let mut current_opt: Option<std::os::fd::OwnedFd> = None;
            let last_idx = segments.len().saturating_sub(1);
            for (idx, seg) in segments.iter().enumerate() {
                let flags = if idx == last_idx {
                    final_dir_flags()
                } else {
                    ancestor_dir_flags()
                };
                walked.push(seg);
                let parent_ref = current_opt
                    .as_ref()
                    .map_or_else(|| self.fd.as_fd(), AsFd::as_fd);
                current_opt = Some(
                    openat(parent_ref, *seg, flags, Mode::empty())
                        .map_err(|err| format_dir_open_error(parent_ref, seg, &walked, err))?,
                );
            }
            let fd = current_opt.ok_or_else(|| {
                format!(
                    "{}: failed to open relative subdirectory",
                    self.display_path.display()
                )
            })?;
            Ok(Self {
                fd,
                display_path: walked,
            })
        }
        #[cfg(not(unix))]
        {
            let mut walked = self.display_path.clone();
            for seg in segments {
                walked.push(seg);
                let meta = std::fs::symlink_metadata(&walked)
                    .map_err(|err| format!("{}: {err}", walked.display()))?;
                if meta.file_type().is_symlink() {
                    return Err(format!("{}: symlinks are refused", walked.display()));
                }
                if !meta.is_dir() {
                    return Err(format!("{}: not a directory", walked.display()));
                }
            }
            Ok(Self {
                display_path: walked,
            })
        }
    }

    pub(crate) fn try_read_regular_file_rel(
        &self,
        rel: &Path,
        budget: &mut InvocationBudget,
    ) -> Result<Option<String>, String> {
        let Some((parent_segs, final_seg)) = split_rel_components(rel, false, &self.display_path)?
        else {
            return Err(format!(
                "{}: empty relative file path",
                self.display_path.display()
            ));
        };
        self.open_and_read_segments(&parent_segs, final_seg, false, budget)
    }

    pub(crate) fn probe_import_file_rel(
        &self,
        rel: &Path,
        budget: &mut InvocationBudget,
    ) -> Result<Option<String>, String> {
        let Some((parent_segs, final_seg)) = split_rel_components(rel, true, &self.display_path)?
        else {
            return Ok(None);
        };
        self.open_and_read_segments(&parent_segs, final_seg, true, budget)
    }

    pub(crate) fn probe_confined_file_rel(
        &self,
        rel: &Path,
        budget: &mut InvocationBudget,
    ) -> Result<Option<String>, String> {
        if cfg!(not(unix)) {
            return Err(format!(
                "{}: confined imports need no-follow opens, supported only on Unix",
                self.display_path.join(rel).display()
            ));
        }
        let Some((parent_segs, final_seg)) = split_rel_components(rel, false, &self.display_path)?
        else {
            return Ok(None);
        };
        self.open_and_read_segments(&parent_segs, final_seg, true, budget)
    }

    #[cfg(unix)]
    fn open_and_read_segments(
        &self,
        parent_segs: &[&std::ffi::OsStr],
        final_seg: &std::ffi::OsStr,
        ignore_dir_target: bool,
        budget: &mut InvocationBudget,
    ) -> Result<Option<String>, String> {
        use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
        use rustix::io::Errno;
        use std::os::fd::AsFd;

        let mut walked = self.display_path.clone();
        let mut dir_owned: Option<std::os::fd::OwnedFd> = None;
        for seg in parent_segs {
            walked.push(seg);
            let parent_ref = dir_owned
                .as_ref()
                .map_or_else(|| self.fd.as_fd(), AsFd::as_fd);
            match openat(parent_ref, *seg, ancestor_dir_flags(), Mode::empty()) {
                Ok(opened) => dir_owned = Some(opened),
                Err(err) if err == Errno::NOENT => return Ok(None),
                Err(err) if err == Errno::NOTDIR => {
                    if let Ok(stat) = statat(parent_ref, *seg, AtFlags::SYMLINK_NOFOLLOW)
                        && FileType::from_raw_mode(stat.st_mode) == FileType::Symlink
                    {
                        return Err(format!("{}: symlinks are refused", walked.display()));
                    }
                    if ignore_dir_target {
                        return Ok(None);
                    }
                    return Err(format!("{}: not a directory", walked.display()));
                }
                Err(err) => return Err(format_dir_open_error(parent_ref, seg, &walked, err)),
            }
        }
        walked.push(final_seg);
        let parent_ref = dir_owned
            .as_ref()
            .map_or_else(|| self.fd.as_fd(), AsFd::as_fd);
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let opened = match openat(parent_ref, final_seg, flags, Mode::empty()) {
            Ok(fd) => std::fs::File::from(fd),
            Err(err) if err == Errno::NOENT => return Ok(None),
            Err(err) if err == Errno::LOOP => {
                return Err(format!("{}: symlinks are refused", walked.display()));
            }
            Err(err) if err == Errno::NXIO || err == Errno::OPNOTSUPP => {
                return Err(format!("{}: not a regular file", walked.display()));
            }
            Err(err) => return Err(format!("{}: {err}", walked.display())),
        };
        let meta = opened
            .metadata()
            .map_err(|err| format!("{}: {err}", walked.display()))?;
        if meta.file_type().is_dir() {
            return if ignore_dir_target {
                Ok(None)
            } else {
                Err(format!("{}: not a regular file", walked.display()))
            };
        }
        if !meta.file_type().is_file() {
            return Err(format!("{}: not a regular file", walked.display()));
        }
        budget.charge_accepted_file(&walked)?;
        read_opened_file_budgeted(opened, &walked, budget).map(Some)
    }

    #[cfg(not(unix))]
    fn open_and_read_segments(
        &self,
        parent_segs: &[&std::ffi::OsStr],
        final_seg: &std::ffi::OsStr,
        ignore_dir_target: bool,
        budget: &mut InvocationBudget,
    ) -> Result<Option<String>, String> {
        let mut walked = self.display_path.clone();
        for seg in parent_segs {
            walked.push(seg);
            let meta = match std::fs::symlink_metadata(&walked) {
                Ok(meta) => meta,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(format!("{}: {err}", walked.display())),
            };
            if meta.file_type().is_symlink() {
                return Err(format!("{}: symlinks are refused", walked.display()));
            }
            if !meta.is_dir() {
                return if ignore_dir_target {
                    Ok(None)
                } else {
                    Err(format!("{}: not a directory", walked.display()))
                };
            }
        }
        walked.push(final_seg);
        let meta = match std::fs::symlink_metadata(&walked) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{}: {err}", walked.display())),
        };
        if meta.file_type().is_symlink() {
            return Err(format!("{}: symlinks are refused", walked.display()));
        }
        if meta.is_dir() {
            return if ignore_dir_target {
                Ok(None)
            } else {
                Err(format!("{}: not a regular file", walked.display()))
            };
        }
        if !meta.is_file() {
            return Err(format!("{}: not a regular file", walked.display()));
        }
        let opened =
            std::fs::File::open(&walked).map_err(|err| format!("{}: {err}", walked.display()))?;
        budget.charge_accepted_file(&walked)?;
        read_opened_file_budgeted(opened, &walked, budget).map(Some)
    }

    pub(crate) fn scan_top_level(
        &self,
        budget: &mut InvocationBudget,
    ) -> Result<TopLevelScan, String> {
        let mut files = Vec::new();
        let mut subdirs = Vec::new();
        for_each_child_no_follow(
            self,
            budget,
            &mut |name, child, entry, budget| match entry {
                DirEntryKind::File(opened) => {
                    budget.charge_accepted_file(&child)?;
                    let content = read_opened_file_budgeted(opened, &child, budget)?;
                    files.push(LoadedFile {
                        display_path: child,
                        rel_path: PathBuf::from(name),
                        content,
                    });
                    Ok(())
                }
                DirEntryKind::Dir(child_dir) => {
                    if !should_skip_dir(name) {
                        subdirs.push((PathBuf::from(name), Arc::new(child_dir)));
                    }
                    Ok(())
                }
            },
        )?;
        Ok(TopLevelScan { files, subdirs })
    }

    pub(crate) fn walk_files_pinned(
        self: &Arc<Self>,
        accept: fn(&str, &Path) -> bool,
        budget: &mut InvocationBudget,
    ) -> Result<Vec<PinnedLoadedFile>, String> {
        let mut files = Vec::new();
        walk_dir_shared(
            self,
            Path::new(""),
            0,
            accept,
            false,
            budget,
            &mut |parent, name, display_path, _rel_path, content| {
                files.push(PinnedLoadedFile {
                    parent: Arc::clone(parent),
                    file_name: name.to_owned(),
                    display_path,
                    content,
                });
            },
        )?;
        Ok(files)
    }

    pub(crate) fn walk_files(
        self: &Arc<Self>,
        accept: fn(&str, &Path) -> bool,
        budget: &mut InvocationBudget,
    ) -> Result<Vec<LoadedFile>, String> {
        let mut files = Vec::new();
        walk_dir_shared(
            self,
            Path::new(""),
            0,
            accept,
            false,
            budget,
            &mut |_parent, _name, display_path, rel_path, content| {
                files.push(LoadedFile {
                    display_path,
                    rel_path,
                    content,
                });
            },
        )?;
        Ok(files)
    }
}

pub(super) enum DirEntryKind {
    File(std::fs::File),
    Dir(TrustedDir),
}

pub(super) type OnChildEntry<'a> =
    dyn FnMut(&str, PathBuf, DirEntryKind, &mut InvocationBudget) -> Result<(), String> + 'a;

pub(super) fn for_each_child_no_follow(
    dir: &TrustedDir,
    budget: &mut InvocationBudget,
    on_entry: &mut OnChildEntry<'_>,
) -> Result<(), String> {
    let dir_display = dir.display_path();
    #[cfg(unix)]
    {
        let mut names = Vec::new();
        for item in rustix::fs::Dir::read_from(dir.as_fd())
            .map_err(|err| format!("{}: {err}", dir_display.display()))?
        {
            let entry = item.map_err(|err| format!("{}: {err}", dir_display.display()))?;
            let owned = entry.file_name().to_owned();
            if owned.as_bytes() == b"." || owned.as_bytes() == b".." {
                continue;
            }
            budget.charge_scanned_entry(dir_display)?;
            names.push(owned);
        }
        names.sort();
        for entry in names {
            let name = entry
                .to_str()
                .map_err(|err| format!("non-UTF-8 name under {}: {err}", dir_display.display()))?;
            if name == "node_modules" {
                continue;
            }
            let child = dir_display.join(name);
            let opened = open_entry_no_follow(dir.as_fd(), entry.as_c_str(), &child)?;
            let kind = opened
                .metadata()
                .map_err(|err| format!("{}: {err}", child.display()))?
                .file_type();
            if kind.is_file() {
                on_entry(name, child, DirEntryKind::File(opened), budget)?;
            } else if kind.is_dir() {
                let child_dir =
                    TrustedDir::from_fd(std::os::fd::OwnedFd::from(opened), child.clone());
                on_entry(name, child, DirEntryKind::Dir(child_dir), budget)?;
            } else {
                return Err(format!("{}: not a regular file", child.display()));
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let mut entries = Vec::new();
        for item in std::fs::read_dir(dir_display)
            .map_err(|err| format!("{}: {err}", dir_display.display()))?
        {
            let entry = item.map_err(|err| format!("{}: {err}", dir_display.display()))?;
            budget.charge_scanned_entry(dir_display)?;
            entries.push(entry);
        }
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let raw_name = entry.file_name();
            let Some(name) = raw_name.to_str() else {
                return Err(format!("non-UTF-8 name under {}", dir_display.display()));
            };
            if name == "node_modules" {
                continue;
            }
            let child = entry.path();
            let kind = std::fs::symlink_metadata(&child)
                .map_err(|err| format!("{}: {err}", child.display()))?
                .file_type();
            if kind.is_symlink() {
                return Err(format!("{}: symlinks are refused", child.display()));
            }
            if kind.is_file() {
                let opened = std::fs::File::open(&child)
                    .map_err(|err| format!("{}: {err}", child.display()))?;
                on_entry(name, child, DirEntryKind::File(opened), budget)?;
            } else if kind.is_dir() {
                let child_dir = TrustedDir {
                    display_path: child.clone(),
                };
                on_entry(name, child, DirEntryKind::Dir(child_dir), budget)?;
            } else {
                return Err(format!("{}: not a regular file", child.display()));
            }
        }
        Ok(())
    }
}

pub(crate) fn read_files_in_pinned_subdirs(
    subdirs: &[(PathBuf, Arc<TrustedDir>)],
    accept: fn(&str, &Path) -> bool,
    budget: &mut InvocationBudget,
) -> Result<Vec<LoadedFile>, String> {
    read_subdirs(subdirs, accept, false, budget)
}

pub(super) fn read_project_source_subdirs(
    subdirs: &[(PathBuf, Arc<TrustedDir>)],
    budget: &mut InvocationBudget,
) -> Result<Vec<LoadedFile>, String> {
    read_subdirs(subdirs, is_formattable_file, true, budget)
}

fn read_subdirs(
    subdirs: &[(PathBuf, Arc<TrustedDir>)],
    accept: fn(&str, &Path) -> bool,
    stop_at_manifest: bool,
    budget: &mut InvocationBudget,
) -> Result<Vec<LoadedFile>, String> {
    let mut files = Vec::new();
    for (rel_dir, child_dir) in subdirs {
        walk_dir_shared(
            child_dir,
            rel_dir,
            1,
            accept,
            stop_at_manifest,
            budget,
            &mut |_parent, _fname, display_path, rel_path, content| {
                files.push(LoadedFile {
                    display_path,
                    rel_path,
                    content,
                });
            },
        )?;
    }
    Ok(files)
}

type OnWalkFile<'a> = dyn FnMut(&Arc<TrustedDir>, &str, PathBuf, PathBuf, String) + 'a;

fn walk_dir_shared(
    dir: &Arc<TrustedDir>,
    rel_prefix: &Path,
    depth: usize,
    accept: fn(&str, &Path) -> bool,
    stop_at_manifest: bool,
    budget: &mut InvocationBudget,
    on_file: &mut OnWalkFile<'_>,
) -> Result<(), String> {
    if depth > MAX_WALK_DEPTH {
        return Err(format!(
            "{}: directory nesting exceeds {MAX_WALK_DEPTH}",
            dir.display_path().display()
        ));
    }
    if stop_at_manifest
        && dir
            .try_read_regular_file_rel(Path::new("norn.json"), budget)?
            .is_some()
    {
        return Ok(());
    }
    for_each_child_no_follow(dir, budget, &mut |name, child_display, entry, budget| {
        let child_rel = rel_prefix.join(name);
        match entry {
            DirEntryKind::Dir(child_dir) => {
                if !should_skip_dir(name) {
                    walk_dir_shared(
                        &Arc::new(child_dir),
                        &child_rel,
                        depth.saturating_add(1),
                        accept,
                        stop_at_manifest,
                        budget,
                        on_file,
                    )?;
                }
            }
            DirEntryKind::File(opened) => {
                if accept(name, &child_display) {
                    budget.charge_accepted_file(&child_display)?;
                    let content = read_opened_file_budgeted(opened, &child_display, budget)?;
                    on_file(dir, name, child_display, child_rel, content);
                }
            }
        }
        Ok(())
    })
}

fn split_rel_components<'a>(
    rel: &'a Path,
    allow_parent_dir: bool,
    base_display: &Path,
) -> Result<Option<(Vec<&'a std::ffi::OsStr>, &'a std::ffi::OsStr)>, String> {
    let mut segments: Vec<&'a std::ffi::OsStr> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => segments.push(seg),
            Component::ParentDir => {
                if !allow_parent_dir {
                    return Err(format!(
                        "{}: relative path `{}` must stay inside directory",
                        base_display.display(),
                        rel.display()
                    ));
                }
                segments.push(std::ffi::OsStr::new(".."));
            }
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "{}: expected relative path, got `{}`",
                    base_display.display(),
                    rel.display()
                ));
            }
        }
    }
    let Some(final_seg) = segments.pop() else {
        return Ok(None);
    };
    if final_seg == std::ffi::OsStr::new("..") {
        return Err(format!(
            "{}: relative file path `{}` cannot end with `..`",
            base_display.display(),
            rel.display()
        ));
    }
    Ok(Some((segments, final_seg)))
}

pub(crate) fn open_child_target_pinned(
    parent_dir: TrustedDir,
    final_seg: &std::ffi::OsStr,
    display_path: PathBuf,
    must_be_dir: bool,
) -> Result<PinnedSourceTarget, String> {
    #[cfg(unix)]
    {
        let opened = open_entry_no_follow(parent_dir.as_fd(), final_seg, &display_path)?;
        let kind = opened
            .metadata()
            .map_err(|err| format!("{}: {err}", display_path.display()))?
            .file_type();
        if kind.is_dir() {
            return Ok(PinnedSourceTarget::Directory(TrustedDir::from_fd(
                std::os::fd::OwnedFd::from(opened),
                display_path,
            )));
        }
        if kind.is_file() {
            if must_be_dir {
                return Err(format!("{}: not a directory", display_path.display()));
            }
            let file_name = final_seg.to_str().ok_or_else(|| {
                format!(
                    "{}: path must end with a UTF-8 file name",
                    display_path.display()
                )
            })?;
            return Ok(PinnedSourceTarget::File {
                parent_dir,
                file_name: file_name.to_owned(),
                display_path,
                opened,
            });
        }
        Err(format!(
            "{}: not a regular file or directory",
            display_path.display()
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = must_be_dir;
        let meta = std::fs::symlink_metadata(&display_path)
            .map_err(|err| format!("{}: {err}", display_path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{}: symlinks are refused", display_path.display()));
        }
        if meta.is_dir() {
            return Ok(PinnedSourceTarget::Directory(TrustedDir::open(
                &display_path,
            )?));
        }
        if meta.is_file() {
            let file_name = final_seg.to_str().ok_or_else(|| {
                format!(
                    "{}: path must end with a UTF-8 file name",
                    display_path.display()
                )
            })?;
            let opened = std::fs::File::open(&display_path)
                .map_err(|err| format!("{}: {err}", display_path.display()))?;
            return Ok(PinnedSourceTarget::File {
                parent_dir,
                file_name: file_name.to_owned(),
                display_path,
                opened,
            });
        }
        Err(format!(
            "{}: not a regular file or directory",
            display_path.display()
        ))
    }
}

pub(crate) fn open_source_target_pinned(path: &Path) -> Result<PinnedSourceTarget, String> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let raw = path.as_os_str().as_bytes();
        let must_be_dir = raw.ends_with(b"/") || raw.ends_with(b"/.");
        let Some(final_name) = path.file_name() else {
            return Ok(PinnedSourceTarget::Directory(TrustedDir::open(path)?));
        };
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        open_child_target_pinned(
            TrustedDir::open(parent)?,
            final_name,
            path.to_path_buf(),
            must_be_dir,
        )
    }
    #[cfg(not(unix))]
    {
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            verify_no_symlink_ancestors_non_unix(parent)?;
        }
        let meta =
            std::fs::symlink_metadata(path).map_err(|err| format!("{}: {err}", path.display()))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{}: symlinks are refused", path.display()));
        }
        if meta.is_dir() {
            return Ok(PinnedSourceTarget::Directory(TrustedDir::open(path)?));
        }
        if meta.is_file() {
            let file_name = path
                .file_name()
                .and_then(std::ffi::OsStr::to_str)
                .ok_or_else(|| {
                    format!("{}: path must end with a UTF-8 file name", path.display())
                })?;
            let parent = path
                .parent()
                .filter(|dir| !dir.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let opened =
                std::fs::File::open(path).map_err(|err| format!("{}: {err}", path.display()))?;
            return Ok(PinnedSourceTarget::File {
                parent_dir: TrustedDir::open(parent)?,
                file_name: file_name.to_owned(),
                display_path: path.to_path_buf(),
                opened,
            });
        }
        Err(format!(
            "{}: not a regular file or directory",
            path.display()
        ))
    }
}

fn validate_single_file_name(name: &str, display_path: &Path) -> Result<(), String> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(format!(
            "{}: output path must end with a safe regular file name",
            display_path.display()
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn refuse_unsafe_existing_target(
    parent_fd: std::os::fd::BorrowedFd<'_>,
    final_name: &str,
    display_path: &Path,
) -> Result<(), String> {
    use rustix::fs::{AtFlags, FileType, statat};
    use rustix::io::Errno;

    match statat(parent_fd, final_name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Ok(()),
            FileType::Symlink => Err(format!(
                "{}: refusing to overwrite symlink",
                display_path.display()
            )),
            FileType::Directory => Err(format!(
                "{}: target path is a directory",
                display_path.display()
            )),
            FileType::Fifo
            | FileType::Socket
            | FileType::CharacterDevice
            | FileType::BlockDevice
            | FileType::Unknown => Err(format!(
                "{}: target path is not a regular file",
                display_path.display()
            )),
        },
        Err(err) if err == Errno::NOENT => Ok(()),
        Err(err) => Err(format!("{}: {err}", display_path.display())),
    }
}

#[derive(Clone, Copy)]
enum Durability {
    Durable,
    Disposable,
}

#[cfg(unix)]
fn write_bytes_atomic_in_dir(
    parent_fd: std::os::fd::BorrowedFd<'_>,
    final_name: &str,
    display_path: &Path,
    content: &[u8],
    durability: Durability,
) -> Result<(), String> {
    use rustix::fs::{AtFlags, Mode, OFlags, openat, renameat, unlinkat};

    if content.len() > MAX_OUTPUT_BYTES {
        return Err(format!(
            "{}: output exceeds {MAX_OUTPUT_BYTES} byte limit",
            display_path.display()
        ));
    }
    validate_single_file_name(final_name, display_path)?;
    refuse_unsafe_existing_target(parent_fd, final_name, display_path)?;

    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".{final_name}.norn-tmp-{}-{seq}", std::process::id());
    let create_flags =
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::RUSR | Mode::WUSR | Mode::RGRP | Mode::ROTH;
    let tmp_fd = openat(parent_fd, tmp_name.as_str(), create_flags, mode)
        .map_err(|err| format!("{}: {err}", display_path.display()))?;
    let mut handle = std::fs::File::from(tmp_fd);
    let write_res = handle
        .write_all(content)
        .and_then(|()| handle.flush())
        .and_then(|()| match durability {
            Durability::Durable => handle.sync_data(),
            Durability::Disposable => Ok(()),
        });
    drop(handle);
    if let Err(err) = write_res {
        if let Err(_cleanup) = unlinkat(parent_fd, tmp_name.as_str(), AtFlags::empty()) {}
        return Err(format!("{}: {err}", display_path.display()));
    }
    if let Err(err) = refuse_unsafe_existing_target(parent_fd, final_name, display_path) {
        if let Err(_cleanup) = unlinkat(parent_fd, tmp_name.as_str(), AtFlags::empty()) {}
        return Err(err);
    }
    if let Err(err) = renameat(parent_fd, tmp_name.as_str(), parent_fd, final_name) {
        if let Err(_cleanup) = unlinkat(parent_fd, tmp_name.as_str(), AtFlags::empty()) {}
        return Err(format!("{}: {err}", display_path.display()));
    }
    Ok(())
}

pub(crate) fn write_file_atomic_in_trusted_dir(
    parent: &TrustedDir,
    final_name: &str,
    display_path: &Path,
    content: &str,
) -> Result<(), String> {
    #[cfg(unix)]
    {
        write_bytes_atomic_in_dir(
            parent.as_fd(),
            final_name,
            display_path,
            content.as_bytes(),
            Durability::Durable,
        )
    }
    #[cfg(not(unix))]
    {
        validate_single_file_name(final_name, display_path)?;
        write_bytes_atomic(&parent.display_path().join(final_name), content.as_bytes())
    }
}

pub(crate) fn write_file_atomic(path: &Path, content: &str) -> Result<(), String> {
    write_bytes_atomic(path, content.as_bytes())
}

pub(crate) fn write_bytes_atomic_nosync(path: &Path, content: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        if content.len() > MAX_OUTPUT_BYTES {
            return Err(format!(
                "{}: output exceeds {MAX_OUTPUT_BYTES} byte limit",
                path.display()
            ));
        }
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let final_name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| {
                format!(
                    "{}: target path must end in a valid UTF-8 file name",
                    path.display()
                )
            })?;
        if final_name.contains('/')
            || final_name.contains('\0')
            || final_name == "."
            || final_name == ".."
        {
            return Err(format!("{}: invalid target file name", path.display()));
        }
        let parent_fd = open_dir_components_no_follow(parent)?;
        write_bytes_atomic_in_dir(
            parent_fd.as_fd(),
            final_name,
            path,
            content,
            Durability::Disposable,
        )
    }
    #[cfg(not(unix))]
    {
        write_bytes_atomic(path, content)
    }
}

pub(crate) fn write_bytes_atomic(path: &Path, content: &[u8]) -> Result<(), String> {
    if content.len() > MAX_OUTPUT_BYTES {
        return Err(format!(
            "{}: output exceeds {MAX_OUTPUT_BYTES} byte limit",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let raw = path.as_os_str().as_bytes();
        if raw.ends_with(b"/") || raw.ends_with(b"/.") {
            return Err(format!("{}: target path is a directory", path.display()));
        }
    }
    let final_name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .ok_or_else(|| {
            format!(
                "{}: output path must have a UTF-8 file name",
                path.display()
            )
        })?;
    validate_single_file_name(final_name, path)?;
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    #[cfg(unix)]
    {
        use std::os::fd::AsFd as _;
        let parent_fd = open_dir_components_no_follow(parent)?;
        write_bytes_atomic_in_dir(
            parent_fd.as_fd(),
            final_name,
            path,
            content,
            Durability::Durable,
        )
    }
    #[cfg(not(unix))]
    {
        verify_no_symlink_ancestors_non_unix(parent)?;
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("{}: refusing to overwrite symlink", path.display()));
            }
            Ok(meta) if meta.is_dir() => {
                return Err(format!("{}: target path is a directory", path.display()));
            }
            Ok(meta) if !meta.is_file() => {
                return Err(format!(
                    "{}: target path is not a regular file",
                    path.display()
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("{}: {err}", path.display())),
        }
        let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(
            ".{final_name}.norn-tmp-{}-{seq}",
            std::process::id()
        ));
        let mut handle = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|err| format!("{}: {err}", tmp_path.display()))?;
        let write_res = handle
            .write_all(content)
            .and_then(|()| handle.flush())
            .and_then(|()| handle.sync_data());
        drop(handle);
        if let Err(err) = write_res {
            if let Err(_cleanup) = std::fs::remove_file(&tmp_path) {}
            return Err(format!("{}: {err}", path.display()));
        }
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            if let Err(_cleanup) = std::fs::remove_file(&tmp_path) {}
            return Err(format!("{}: {err}", path.display()));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) enum AppRootMatch {
    SameAsStart,
    Ancestor(TrustedDir),
}

impl AppRootMatch {
    pub(crate) fn as_dir<'a>(&'a self, start_dir: &'a TrustedDir) -> &'a TrustedDir {
        match self {
            Self::SameAsStart => start_dir,
            Self::Ancestor(dir) => dir,
        }
    }
}

pub(crate) fn find_norn_app_root_from_dir(
    start_dir: &TrustedDir,
    boundary_root: Option<&Path>,
) -> Result<Option<AppRootMatch>, String> {
    find_norn_app_root_from_dir_with_limit(start_dir, MAX_ANCESTOR_DEPTH, boundary_root)
}

#[cfg(unix)]
fn check_norn_json_in_dir_unix(
    dir_fd: std::os::fd::BorrowedFd<'_>,
    dir_display: &Path,
) -> Result<bool, String> {
    use rustix::fs::{AtFlags, FileType, statat};
    use rustix::io::Errno;

    let candidate = dir_display.join("norn.json");
    match statat(dir_fd, "norn.json", AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => Ok(true),
            FileType::Symlink => Err(format!("{}: symlinks are refused", candidate.display())),
            FileType::Directory
            | FileType::Fifo
            | FileType::Socket
            | FileType::CharacterDevice
            | FileType::BlockDevice
            | FileType::Unknown => Err(format!(
                "{}: norn.json is not a regular file",
                candidate.display()
            )),
        },
        Err(err) if err == Errno::NOENT => Ok(false),
        Err(err) => Err(format!("{}: {err}", candidate.display())),
    }
}

#[cfg(unix)]
pub(crate) fn find_norn_app_root_from_dir_with_limit(
    start_dir: &TrustedDir,
    max_depth: usize,
    boundary_root: Option<&Path>,
) -> Result<Option<AppRootMatch>, String> {
    use rustix::fs::{Mode, fstat, openat};
    use std::os::fd::AsFd as _;

    let boundary_stat = boundary_root
        .map(|root| -> Result<rustix::fs::Stat, String> {
            let canonical_start = std::fs::canonicalize(start_dir.display_path())
                .map_err(|err| format!("{}: {err}", start_dir.display_path().display()))?;
            if !canonical_start.starts_with(root) {
                return Err(format!(
                    "{}: path is outside workspace boundary {}",
                    start_dir.display_path().display(),
                    root.display()
                ));
            }
            let boundary_dir = TrustedDir::open(root)?;
            fstat(boundary_dir.as_fd()).map_err(|err| format!("{}: {err}", root.display()))
        })
        .transpose()?;

    if check_norn_json_in_dir_unix(start_dir.as_fd(), start_dir.display_path())? {
        return Ok(Some(AppRootMatch::SameAsStart));
    }

    let mut ancestor: Option<TrustedDir> = None;
    for _step in 0..max_depth {
        let current = ancestor.as_ref().unwrap_or(start_dir);
        let cur_stat = fstat(current.as_fd())
            .map_err(|err| format!("{}: {err}", current.display_path().display()))?;
        if let Some(bound) = boundary_stat.as_ref()
            && cur_stat.st_dev == bound.st_dev
            && cur_stat.st_ino == bound.st_ino
        {
            return Ok(None);
        }
        let parent_fd = openat(current.as_fd(), "..", final_dir_flags(), Mode::empty())
            .map_err(|err| format!("{}: {err}", current.display_path().display()))?;
        let parent_stat = fstat(parent_fd.as_fd())
            .map_err(|err| format!("{}: {err}", current.display_path().display()))?;
        if parent_stat.st_dev == cur_stat.st_dev && parent_stat.st_ino == cur_stat.st_ino {
            return Ok(None);
        }
        let next_display = current
            .display_path()
            .parent()
            .filter(|dir| {
                !dir.as_os_str().is_empty() && current.display_path().file_name().is_some()
            })
            .map_or_else(|| current.display_path().join(".."), Path::to_path_buf);
        let next_dir = TrustedDir::from_fd(parent_fd, next_display);
        if check_norn_json_in_dir_unix(next_dir.as_fd(), next_dir.display_path())? {
            return Ok(Some(AppRootMatch::Ancestor(next_dir)));
        }
        ancestor = Some(next_dir);
    }

    Err(format!(
        "{}: ancestor norn.json search exceeded {max_depth} levels",
        start_dir.display_path().display()
    ))
}

#[cfg(not(unix))]
pub(crate) fn find_norn_app_root_from_dir_with_limit(
    start_dir: &TrustedDir,
    max_depth: usize,
    boundary_root: Option<&Path>,
) -> Result<Option<AppRootMatch>, String> {
    let start_path = start_dir.display_path();
    let resolved = if start_path.is_absolute() {
        start_path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|err| format!("{}: {err}", start_path.display()))?
            .join(start_path)
    };
    let search_start = if let Some(bound) = boundary_root {
        let canonical_start = std::fs::canonicalize(&resolved)
            .map_err(|err| format!("{}: {err}", start_path.display()))?;
        if !canonical_start.starts_with(bound) {
            return Err(format!(
                "{}: path is outside workspace boundary {}",
                start_path.display(),
                bound.display()
            ));
        }
        canonical_start
    } else {
        resolved
    };
    for (step, ancestor) in search_start.ancestors().enumerate() {
        if let Some(bound) = boundary_root
            && !ancestor.starts_with(bound)
        {
            return Ok(None);
        }
        if step > max_depth {
            return Err(format!(
                "{}: ancestor norn.json search exceeded {max_depth} levels",
                start_path.display()
            ));
        }
        let candidate = ancestor.join("norn.json");
        match std::fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!("{}: symlinks are refused", candidate.display()));
            }
            Ok(meta) if meta.is_file() => {
                return if step == 0 {
                    Ok(Some(AppRootMatch::SameAsStart))
                } else {
                    Ok(Some(AppRootMatch::Ancestor(TrustedDir::open(ancestor)?)))
                };
            }
            Ok(_) => {
                return Err(format!(
                    "{}: norn.json is not a regular file",
                    candidate.display()
                ));
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(format!("{}: {err}", candidate.display())),
        }
    }
    Ok(None)
}
