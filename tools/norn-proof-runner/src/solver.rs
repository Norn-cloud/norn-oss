//! Standalone bounded Quint/Veil solver execution and strict report binding.
//!
//! Invokes the pinned `quint verify --backend veil` toolchain in a fresh working
//! directory under a Linux GNU `timeout` process-tree limit, validates the model
//! digest before and after execution, cross-checks the raw solver report and ITF
//! trace, and writes a deterministic, host-path-free, driver-compatible result
//! report at `job.result`.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Write as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

type SolverResult<T> = std::result::Result<T, Box<dyn Error>>;

const TRACE_BACKEND: &str = "quint-veil";
const COMPLETE_REASON: &str = "complete Veil result";
const EXPECTED_MAIN: &str = "generated";
const EXPECTED_STAGE: &str = "verifying";
const REPORT_FILE: &str = "report.json";
const TRACE_FILE: &str = "trace.itf.json";
const STDOUT_LOG_FILE: &str = "stdout.log";
const STDERR_LOG_FILE: &str = "stderr.log";
const SOLVER_TIMEOUT_SECS: u64 = 300;
const SOLVER_KILL_AFTER_SECS: u64 = 10;
const SYSTEM_PATH_DIRS: [&str; 3] = ["/usr/local/bin", "/usr/bin", "/bin"];
#[cfg(target_os = "linux")]
const GNU_TIMEOUT_PATHS: [&str; 3] = ["/usr/bin/timeout", "/bin/timeout", "/usr/local/bin/timeout"];
const FORBIDDEN_HOST_MARKERS: [&str; 10] = [
    "/home/",
    "/usr/",
    "/tmp/",
    "/var/",
    "/etc/",
    "/opt/",
    "/root/",
    "/Users/",
    "\\Users\\",
    "agent-scratch",
];

static NEXT_UNIQUE_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepKind {
    Idle,
    Step,
}

impl StepKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Step => "step",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct JobSpec {
    model_path: PathBuf,
    result_path: PathBuf,
    model_sha: String,
    invariant: String,
    step: StepKind,
    expected_states: u64,
}

impl JobSpec {
    const fn expected_explored_states(&self) -> u64 {
        match self.step {
            StepKind::Idle => 1,
            StepKind::Step => self.expected_states,
        }
    }

    fn is_non_vacuity(&self) -> bool {
        self.invariant == "unreachable"
    }
}

struct ToolEnv {
    timeout_bin: PathBuf,
    tools_abs: PathBuf,
    quint_bin: PathBuf,
    elan_home: PathBuf,
    quint_home: PathBuf,
    path_env: OsString,
}

struct FreshDir(PathBuf);

impl FreshDir {
    fn create() -> SolverResult<Self> {
        let base = std::env::temp_dir();
        for _ in 0..64_u8 {
            let candidate = base.join(format!("norn-proof-veil-{}", unique_suffix()));
            match fs::create_dir(&candidate) {
                Ok(()) => return Ok(Self(candidate)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(Box::new(err)),
            }
        }
        Err("could not allocate a fresh solver working directory".into())
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for FreshDir {
    fn drop(&mut self) {
        if let Err(_err) = fs::remove_dir_all(&self.0) {}
    }
}

struct TempFileGuard {
    path: PathBuf,
    keep: bool,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if !self.keep
            && let Err(_err) = fs::remove_file(&self.path)
        {}
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedItf {
    vars: Vec<String>,
    states: Vec<BTreeMap<String, Value>>,
}

struct ResolvedPaths {
    model_abs: PathBuf,
    result_abs: PathBuf,
}

struct VerifiedVerdict {
    explored_states: Value,
    violated: Value,
    itf_vars: Value,
    trace: Value,
}

/// Execute a single prepared Quint/Veil job using the pinned toolchain at `tools`,
/// write the validated driver-compatible result report to `job.result`, and return
/// the lowercase hex SHA-256 digest of the newly written report bytes.
pub fn execute(
    job: &serde_json::Value,
    tools: &std::path::Path,
) -> Result<String, Box<dyn std::error::Error>> {
    let spec = parse_job_spec(job)?;
    let resolved = resolve_job_paths(&spec)?;

    remove_stale_result(&spec.result_path)?;

    let tool_env = validate_tool_env(tools)?;
    verify_model_digest(&resolved.model_abs, &spec.model_sha, "before")?;

    let run_dir = FreshDir::create()?;
    let exit_code = run_quint_under_timeout(&spec, &resolved.model_abs, &tool_env, run_dir.path())?;
    check_timeout_exit_code(exit_code)?;

    verify_model_digest(&resolved.model_abs, &spec.model_sha, "after")?;

    let raw_report = read_regular_json(&run_dir.path().join(REPORT_FILE))?;
    let raw_itf = read_optional_regular_json(&run_dir.path().join(TRACE_FILE))?;

    let bound_report = build_bound_report(&spec, exit_code, &raw_report, raw_itf.as_ref())?;
    let runtime_paths = collect_runtime_paths(
        &spec.model_path,
        &resolved.model_abs,
        &spec.result_path,
        &resolved.result_abs,
        tools,
        &tool_env.tools_abs,
        run_dir.path(),
    );
    let report_bytes = serialize_checked_report(&bound_report, &runtime_paths)?;
    let report_sha = sha256_hex(&report_bytes);

    write_file_atomically(&spec.result_path, &report_bytes)?;
    let written_sha = sha256_hex(&fs::read(&spec.result_path)?);
    if written_sha != report_sha {
        remove_stale_result(&spec.result_path)?;
        return Err("written result report digest mismatch".into());
    }

    Ok(report_sha)
}

fn resolve_job_paths(spec: &JobSpec) -> SolverResult<ResolvedPaths> {
    let model_meta = fs::metadata(&spec.model_path)?;
    if !model_meta.is_file() {
        return Err("job model path is not a regular file".into());
    }
    let model_abs = fs::canonicalize(&spec.model_path)?;

    let result_parent = match spec.result_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        Some(_) | None => Path::new("."),
    };
    let result_name = spec
        .result_path
        .file_name()
        .ok_or("job result path must include a file name")?;
    if !result_parent.is_dir() {
        return Err("job result parent directory does not exist".into());
    }
    let result_abs = fs::canonicalize(result_parent)?.join(result_name);
    if result_abs == model_abs {
        return Err("job result path must not equal job model path".into());
    }

    Ok(ResolvedPaths {
        model_abs,
        result_abs,
    })
}

fn run_quint_under_timeout(
    spec: &JobSpec,
    model_abs: &Path,
    tool_env: &ToolEnv,
    run_dir: &Path,
) -> SolverResult<i32> {
    let run_home = run_dir.join("home");
    let run_tmp = run_dir.join("tmp");
    fs::create_dir(&run_home)?;
    fs::create_dir(&run_tmp)?;

    let stdout_file = File::create(run_dir.join(STDOUT_LOG_FILE))?;
    let stderr_file = File::create(run_dir.join(STDERR_LOG_FILE))?;

    let exit_status = Command::new(&tool_env.timeout_bin)
        .arg("--signal=TERM")
        .arg(format!("--kill-after={SOLVER_KILL_AFTER_SECS}s"))
        .arg("--")
        .arg(format!("{SOLVER_TIMEOUT_SECS}s"))
        .arg(&tool_env.quint_bin)
        .arg("verify")
        .arg("--backend")
        .arg("veil")
        .arg(model_abs)
        .arg("--main")
        .arg(EXPECTED_MAIN)
        .arg("--step")
        .arg(spec.step.as_str())
        .arg("--invariants")
        .arg(&spec.invariant)
        .arg("--out")
        .arg(REPORT_FILE)
        .arg("--out-itf")
        .arg(TRACE_FILE)
        .current_dir(run_dir)
        .env_clear()
        .env("ELAN_HOME", &tool_env.elan_home)
        .env("QUINT_HOME", &tool_env.quint_home)
        .env("PATH", &tool_env.path_env)
        .env("HOME", &run_home)
        .env("TMPDIR", &run_tmp)
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file))
        .status()?;

    exit_status
        .code()
        .ok_or_else(|| "solver process terminated by signal".into())
}

fn read_optional_regular_json(path: &Path) -> SolverResult<Option<Value>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_file() {
                return Err("solver ITF trace output is not a regular file".into());
            }
            Ok(Some(parse_json_bytes(&fs::read(path)?)?))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Box::new(err)),
    }
}

fn unique_suffix() -> String {
    let pid = std::process::id();
    let seq = NEXT_UNIQUE_ID.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    format!("{pid}-{nanos}-{seq}")
}

fn hex_nibble(nibble: u8) -> char {
    match nibble {
        0..=9 => char::from(b'0'.saturating_add(nibble)),
        10..=15 => char::from(b'a'.saturating_add(nibble.saturating_sub(10))),
        _ => '0',
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let raw: &[u8] = &digest;
    let mut out = String::with_capacity(64);
    for &byte in raw {
        out.push(hex_nibble(byte >> 4));
        out.push(hex_nibble(byte & 0x0f));
    }
    out
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_valid_quint_ident(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn is_safe_path_str(value: &str) -> bool {
    !value.is_empty() && !value.bytes().any(|byte| byte == 0)
}

fn parse_job_spec(job: &Value) -> SolverResult<JobSpec> {
    let obj = job.as_object().ok_or("job must be a JSON object")?;

    let model_str = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|value| is_safe_path_str(value))
        .ok_or("missing or invalid job.model")?;
    let result_str = obj
        .get("result")
        .and_then(Value::as_str)
        .filter(|value| is_safe_path_str(value))
        .ok_or("missing or invalid job.result")?;
    let model_sha = obj
        .get("modelSha")
        .and_then(Value::as_str)
        .filter(|value| is_sha256_hex(value))
        .ok_or("missing or invalid job.modelSha")?;
    let invariant = obj
        .get("invariant")
        .and_then(Value::as_str)
        .filter(|value| is_valid_quint_ident(value))
        .ok_or("missing or invalid job.invariant")?;
    let step = match obj.get("step").and_then(Value::as_str) {
        Some("idle") => StepKind::Idle,
        Some("step") => StepKind::Step,
        Some(_) | None => return Err("missing or unsupported job.step".into()),
    };
    if invariant == "unreachable" && step != StepKind::Step {
        return Err("non-vacuity invariant requires step transition".into());
    }
    let expected_states = obj
        .get("expectedStates")
        .and_then(Value::as_u64)
        .filter(|&count| count > 0)
        .ok_or("missing or invalid job.expectedStates")?;

    if let Some(key) = obj.get("key")
        && key.as_str().is_none_or(str::is_empty)
    {
        return Err("invalid job.key".into());
    }
    if let Some(challenge) = obj.get("challenge")
        && challenge.as_str().is_none_or(|value| !is_sha256_hex(value))
    {
        return Err("invalid job.challenge".into());
    }
    if let Some(seed) = obj.get("seed")
        && seed.as_u64().is_none()
    {
        return Err("invalid job.seed".into());
    }

    Ok(JobSpec {
        model_path: PathBuf::from(model_str),
        result_path: PathBuf::from(result_str),
        model_sha: model_sha.to_owned(),
        invariant: invariant.to_owned(),
        step,
        expected_states,
    })
}

fn remove_stale_result(path: &Path) -> SolverResult<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let file_type = meta.file_type();
            if file_type.is_symlink() {
                return Err("job result path must not be a symlink".into());
            }
            if file_type.is_dir() {
                return Err("job result path must not be a directory".into());
            }
            fs::remove_file(path)?;
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Box::new(err)),
    }
}

#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &fs::Metadata) -> bool {
    true
}

#[cfg(target_os = "linux")]
fn find_gnu_timeout() -> SolverResult<PathBuf> {
    for candidate in GNU_TIMEOUT_PATHS {
        let path = Path::new(candidate);
        if let Ok(meta) = fs::metadata(path)
            && meta.is_file()
            && is_executable(&meta)
        {
            return Ok(path.to_path_buf());
        }
    }
    Err("GNU timeout binary not found in standard Linux system directories".into())
}

#[cfg(not(target_os = "linux"))]
fn find_gnu_timeout() -> SolverResult<PathBuf> {
    Err("process-tree hard timeout requires Linux GNU timeout".into())
}

fn validate_tool_env(tools: &Path) -> SolverResult<ToolEnv> {
    let timeout_bin = find_gnu_timeout()?;
    let tools_meta = fs::metadata(tools)?;
    if !tools_meta.is_dir() {
        return Err("tools root is not a directory".into());
    }
    let tools_abs = fs::canonicalize(tools)?;
    let tools_bin = tools_abs.join("bin");
    if !tools_bin.is_dir() {
        return Err("tools/bin directory is missing".into());
    }
    let quint_bin = tools_bin.join("quint");
    let quint_meta = fs::metadata(&quint_bin)?;
    if !quint_meta.is_file() || !is_executable(&quint_meta) {
        return Err("pinned tools/bin/quint binary is missing or not executable".into());
    }
    let elan_home = tools_abs.join("elan");
    if !elan_home.is_dir() {
        return Err("tools/elan directory is missing".into());
    }
    let quint_home = tools_abs.join("quint-home");
    if !quint_home.is_dir() {
        return Err("tools/quint-home directory is missing".into());
    }

    let mut path_entries: Vec<&OsStr> = Vec::with_capacity(4);
    path_entries.push(tools_bin.as_os_str());
    for dir in SYSTEM_PATH_DIRS {
        path_entries.push(OsStr::new(dir));
    }
    let path_env = std::env::join_paths(path_entries)?;

    Ok(ToolEnv {
        timeout_bin,
        tools_abs,
        quint_bin,
        elan_home,
        quint_home,
        path_env,
    })
}

fn verify_model_digest(model_abs: &Path, expected_sha: &str, phase: &str) -> SolverResult<()> {
    let bytes = fs::read(model_abs)?;
    if bytes.is_empty() {
        return Err(format!("model file is empty {phase} solver execution").into());
    }
    let actual = sha256_hex(&bytes);
    if actual != expected_sha {
        return Err(format!(
            "model sha256 mismatch {phase} solver execution: expected {expected_sha}, got {actual}"
        )
        .into());
    }
    Ok(())
}

fn check_timeout_exit_code(exit_code: i32) -> SolverResult<()> {
    match exit_code {
        124 | 137 => Err(format!("solver timed out (exit code {exit_code})").into()),
        125 => Err("GNU timeout wrapper failed (exit code 125)".into()),
        126 => Err("pinned quint binary could not be invoked (exit code 126)".into()),
        127 => Err("pinned quint binary was not found (exit code 127)".into()),
        0 | 1 => Ok(()),
        other => Err(format!("unexpected solver exit code {other}").into()),
    }
}

fn read_regular_json(path: &Path) -> SolverResult<Value> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err("expected regular JSON output file".into());
    }
    parse_json_bytes(&fs::read(path)?)
}

fn parse_json_bytes(bytes: &[u8]) -> SolverResult<Value> {
    if bytes.is_empty() {
        return Err("solver JSON output is empty".into());
    }
    Ok(serde_json::from_slice(bytes)?)
}

fn is_single_match(items: &[String], expected: &str) -> bool {
    items.len() == 1 && items.first().map(String::as_str) == Some(expected)
}

fn validate_ok_report(
    spec: &JobSpec,
    exit_code: i32,
    report: &Map<String, Value>,
    raw_itf: Option<&Value>,
) -> SolverResult<VerifiedVerdict> {
    if exit_code != 0 {
        return Err(format!("ok status requires exit code 0, got {exit_code}").into());
    }
    if spec.is_non_vacuity() {
        return Err("non-vacuity check failed: unreachable invariant held with no witness".into());
    }
    let expected = spec.expected_explored_states();
    let explored = report
        .get("exploredStates")
        .and_then(Value::as_u64)
        .ok_or("ok report missing integer exploredStates")?;
    if explored != expected {
        return Err(format!("exploredStates mismatch: expected {expected}, got {explored}").into());
    }
    if report.get("violated").is_some_and(|value| !value.is_null()) {
        return Err("ok report must not report violated invariants".into());
    }
    if report.get("trace").is_some_and(|value| !value.is_null()) {
        return Err("ok report must not include a counterexample trace".into());
    }
    if raw_itf.is_some() {
        return Err("ok run must not emit trace.itf.json".into());
    }
    Ok(VerifiedVerdict {
        explored_states: Value::from(explored),
        violated: Value::Null,
        itf_vars: Value::Null,
        trace: Value::Null,
    })
}

fn validate_violation_report(
    spec: &JobSpec,
    exit_code: i32,
    report: &Map<String, Value>,
    raw_itf: Option<&Value>,
) -> SolverResult<VerifiedVerdict> {
    if exit_code != 1 {
        return Err(format!("violation status requires exit code 1, got {exit_code}").into());
    }
    if spec.step != StepKind::Step {
        return Err("violation status is only valid for step jobs".into());
    }
    let violated_list = parse_string_array(
        report
            .get("violated")
            .ok_or("violation report missing violated array")?,
        "violated",
    )?;
    if !is_single_match(&violated_list, &spec.invariant) {
        return Err("violation report violated invariants disagree with job".into());
    }
    let explored_states = match report.get("exploredStates") {
        None | Some(Value::Null) => Value::Null,
        Some(value) => Value::from(
            value
                .as_u64()
                .ok_or("violation report exploredStates must be unsigned integer")?,
        ),
    };
    let raw_itf = raw_itf.ok_or("violation run missing required trace.itf.json")?;
    let parsed_itf = parse_itf_trace(raw_itf)?;
    validate_one_create_states(&parsed_itf.states)?;

    if let Some(raw_report_trace) = report.get("trace").filter(|value| !value.is_null()) {
        let rec_states = parse_quint_rec_trace(raw_report_trace)?;
        if rec_states != parsed_itf.states {
            return Err("report.json trace disagrees with trace.itf.json".into());
        }
    }

    let violated = Value::Array(
        violated_list
            .into_iter()
            .map(Value::String)
            .collect::<Vec<_>>(),
    );
    let itf_vars = Value::Array(
        parsed_itf
            .vars
            .into_iter()
            .map(Value::String)
            .collect::<Vec<_>>(),
    );
    let trace = build_driver_trace(&parsed_itf.states);

    Ok(VerifiedVerdict {
        explored_states,
        violated,
        itf_vars,
        trace,
    })
}

fn build_bound_report(
    spec: &JobSpec,
    exit_code: i32,
    raw_report: &Value,
    raw_itf: Option<&Value>,
) -> SolverResult<Value> {
    check_timeout_exit_code(exit_code)?;

    let report = raw_report
        .as_object()
        .ok_or("solver report.json must be a JSON object")?;

    let stage = report
        .get("stage")
        .and_then(Value::as_str)
        .ok_or("solver report missing stage")?;
    if stage != EXPECTED_STAGE {
        return Err(format!("solver stopped at unexpected stage {stage}").into());
    }

    let main_module = report
        .get("main")
        .and_then(Value::as_str)
        .ok_or("solver report missing main module")?;
    if main_module != EXPECTED_MAIN {
        return Err(format!("solver checked unexpected main module {main_module}").into());
    }

    let errors = report
        .get("errors")
        .and_then(Value::as_array)
        .ok_or("solver report missing errors array")?;
    if !errors.is_empty() {
        return Err(format!("solver reported {} error(s)", errors.len()).into());
    }

    let warnings = report
        .get("warnings")
        .and_then(Value::as_array)
        .ok_or("solver report missing warnings array")?;

    let invariants = parse_string_array(
        report
            .get("invariants")
            .ok_or("solver report missing invariants")?,
        "invariants",
    )?;
    if !is_single_match(&invariants, &spec.invariant) {
        return Err("solver report invariants disagree with job invariant".into());
    }

    let status = report
        .get("status")
        .and_then(Value::as_str)
        .ok_or("solver report missing status")?;

    let message = match report.get("message") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(text)) => Value::String(text.clone()),
        Some(_) => return Err("solver report message must be string or null".into()),
    };

    let verdict = match status {
        "ok" => validate_ok_report(spec, exit_code, report, raw_itf)?,
        "violation" => validate_violation_report(spec, exit_code, report, raw_itf)?,
        other => return Err(format!("unsupported solver status {other}").into()),
    };

    let invariants_json = Value::Array(
        invariants
            .into_iter()
            .map(Value::String)
            .collect::<Vec<_>>(),
    );

    // Insert keys in strict lexicographical order for canonical serialization
    // even if a caller enables `serde_json/preserve_order`.
    let mut checker = Map::new();
    checker.insert("exploredStates".into(), verdict.explored_states);
    checker.insert("invariants".into(), invariants_json);
    checker.insert("itfVars".into(), verdict.itf_vars);
    checker.insert("main".into(), Value::String(main_module.to_owned()));
    checker.insert("message".into(), message);
    checker.insert("stage".into(), Value::String(stage.to_owned()));
    checker.insert("status".into(), Value::String(status.to_owned()));
    checker.insert("violated".into(), verdict.violated);
    checker.insert("warnings".into(), Value::Array(warnings.clone()));

    let mut out = Map::new();
    out.insert("checker".into(), Value::Object(checker));
    out.insert("errors".into(), Value::Array(Vec::new()));
    out.insert("exitCode".into(), Value::from(i64::from(exit_code)));
    out.insert("modelSha256".into(), Value::String(spec.model_sha.clone()));
    out.insert("reason".into(), Value::String(COMPLETE_REASON.into()));
    out.insert("status".into(), Value::String(status.to_owned()));
    out.insert("timedOut".into(), Value::Bool(false));
    out.insert("trace".into(), verdict.trace);
    out.insert("traceBackend".into(), Value::String(TRACE_BACKEND.into()));

    Ok(Value::Object(out))
}

fn parse_string_array(value: &Value, field: &str) -> SolverResult<Vec<String>> {
    let items = value
        .as_array()
        .ok_or_else(|| format!("solver report {field} must be an array"))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("solver report {field} must contain non-empty strings"))?;
        out.push(text.to_owned());
    }
    Ok(out)
}

fn parse_itf_trace(raw_itf: &Value) -> SolverResult<ParsedItf> {
    let obj = raw_itf
        .as_object()
        .ok_or("ITF trace must be a JSON object")?;

    let raw_vars = obj
        .get("vars")
        .and_then(Value::as_array)
        .ok_or("ITF trace missing vars array")?;
    if raw_vars.is_empty() {
        return Err("ITF trace vars must not be empty".into());
    }
    let mut vars = Vec::with_capacity(raw_vars.len());
    let mut var_set = BTreeSet::new();
    for raw_var in raw_vars {
        let name = raw_var
            .as_str()
            .filter(|value| is_valid_quint_ident(value))
            .ok_or("ITF trace contains invalid variable name")?;
        if !var_set.insert(name.to_owned()) {
            return Err(format!("ITF trace contains duplicate variable {name}").into());
        }
        vars.push(name.to_owned());
    }

    let raw_states = obj
        .get("states")
        .and_then(Value::as_array)
        .ok_or("ITF trace missing states array")?;
    if raw_states.is_empty() {
        return Err("ITF trace states must not be empty".into());
    }

    let mut states = Vec::with_capacity(raw_states.len());
    for (frame_index, raw_state) in raw_states.iter().enumerate() {
        let state_obj = raw_state
            .as_object()
            .ok_or("ITF trace state must be a JSON object")?;
        let mut decoded = BTreeMap::new();
        for (key, val) in state_obj {
            if key == "#meta" {
                let meta = val
                    .as_object()
                    .ok_or("ITF state #meta must be a JSON object")?;
                if let Some(index_val) = meta.get("index") {
                    let expected_index = u64::try_from(frame_index)?;
                    if index_val.as_u64() != Some(expected_index) {
                        return Err("ITF state #meta.index does not match frame order".into());
                    }
                }
                continue;
            }
            if key.starts_with('#') {
                return Err(format!("unsupported ITF state metadata key {key}").into());
            }
            if !var_set.contains(key) {
                return Err(format!("ITF state contains undeclared variable {key}").into());
            }
            decoded.insert(key.clone(), decode_itf_value(val)?);
        }
        if decoded.len() != var_set.len() {
            return Err("ITF state is missing one or more declared variables".into());
        }
        states.push(decoded);
    }

    Ok(ParsedItf { vars, states })
}

fn decode_itf_value(value: &Value) -> SolverResult<Value> {
    match value {
        Value::Bool(flag) => Ok(Value::Bool(*flag)),
        Value::Number(num) => {
            let integer = num
                .as_i64()
                .ok_or("ITF numeric value must be an exact i64")?;
            Ok(Value::from(integer))
        }
        Value::Object(obj) => {
            if obj.len() != 1 {
                return Err("unsupported ITF object value".into());
            }
            let raw = obj
                .get("#bigint")
                .and_then(Value::as_str)
                .ok_or("unsupported ITF tagged object")?;
            let integer = parse_itf_bigint(raw)?;
            Ok(Value::from(integer))
        }
        Value::Null | Value::String(_) | Value::Array(_) => {
            Err("unsupported ITF scalar value".into())
        }
    }
}

fn parse_itf_bigint(raw: &str) -> SolverResult<i64> {
    if raw == "0" {
        return Ok(0);
    }
    let digits = raw.strip_prefix('-').unwrap_or(raw);
    let mut bytes = digits.bytes();
    let Some(first) = bytes.next() else {
        return Err("empty ITF #bigint".into());
    };
    if !matches!(first, b'1'..=b'9') || !bytes.all(|byte| byte.is_ascii_digit()) {
        return Err(format!("invalid ITF #bigint token {raw:?}").into());
    }
    Ok(raw.parse::<i64>()?)
}

fn validate_one_create_states(states: &[BTreeMap<String, Value>]) -> SolverResult<()> {
    let [init, write] = states else {
        return Err("expected exactly one creation transition (2 states) in trace".into());
    };
    for (state, expected_present) in [(init, false), (write, true)] {
        if state.get("present").and_then(Value::as_bool) != Some(expected_present) {
            return Err("trace state disagrees with expected one-create present flag".into());
        }
        let mut saw_field = false;
        for (key, value) in state {
            if key == "present" {
                continue;
            }
            saw_field = true;
            let integer = value
                .as_i64()
                .ok_or("trace state variable must be an exact i64")?;
            if !expected_present && integer != 0 {
                return Err("initial absent trace state must have zero-valued variables".into());
            }
        }
        if !saw_field {
            return Err("trace state must contain at least one model variable".into());
        }
    }
    Ok(())
}

fn parse_quint_rec_trace(raw_trace: &Value) -> SolverResult<Vec<BTreeMap<String, Value>>> {
    let frames = raw_trace
        .as_array()
        .ok_or("solver report trace must be an array")?;
    let mut states = Vec::with_capacity(frames.len());
    for frame in frames {
        let obj = frame
            .as_object()
            .ok_or("solver report trace frame must be an object")?;
        if obj.get("kind").and_then(Value::as_str) != Some("app")
            || obj.get("opcode").and_then(Value::as_str) != Some("Rec")
        {
            return Err("solver report trace frame must be a Quint Rec application".into());
        }
        let args = obj
            .get("args")
            .and_then(Value::as_array)
            .ok_or("solver report trace Rec missing args")?;
        let chunks = args.chunks_exact(2);
        if !chunks.remainder().is_empty() {
            return Err("solver report trace Rec args must have even length".into());
        }
        let mut state = BTreeMap::new();
        for pair in chunks {
            let [key_node, val_node] = pair else {
                return Err("solver report trace Rec pair malformed".into());
            };
            let key_obj = key_node
                .as_object()
                .ok_or("solver report trace key must be an object")?;
            if key_obj.get("kind").and_then(Value::as_str) != Some("str") {
                return Err("solver report trace key must have kind str".into());
            }
            let key = key_obj
                .get("value")
                .and_then(Value::as_str)
                .filter(|value| is_valid_quint_ident(value))
                .ok_or("solver report trace key invalid")?;
            if state.contains_key(key) {
                return Err(format!("solver report trace duplicate key {key}").into());
            }
            state.insert(key.to_owned(), decode_quint_expr_scalar(val_node)?);
        }
        states.push(state);
    }
    Ok(states)
}

fn decode_quint_expr_scalar(node: &Value) -> SolverResult<Value> {
    let obj = node
        .as_object()
        .ok_or("solver report trace value must be an object")?;
    match obj.get("kind").and_then(Value::as_str) {
        Some("bool") => {
            let flag = obj
                .get("value")
                .and_then(Value::as_bool)
                .ok_or("solver report bool node missing boolean value")?;
            Ok(Value::Bool(flag))
        }
        Some("int") => match obj.get("value") {
            Some(Value::Number(num)) => Ok(Value::from(
                num.as_i64()
                    .ok_or("solver report int node must be an exact i64")?,
            )),
            Some(Value::String(raw)) => Ok(Value::from(parse_itf_bigint(raw)?)),
            Some(_) | None => Err("solver report int node missing integer value".into()),
        },
        Some("app") if obj.get("opcode").and_then(Value::as_str) == Some("iuminus") => {
            let args = obj
                .get("args")
                .and_then(Value::as_array)
                .ok_or("solver report iuminus missing args")?;
            let [inner] = args.as_slice() else {
                return Err("solver report iuminus must have one arg".into());
            };
            let inner_obj = inner
                .as_object()
                .ok_or("solver report iuminus arg must be an object")?;
            if inner_obj.get("kind").and_then(Value::as_str) != Some("int") {
                return Err("solver report iuminus arg must be int".into());
            }
            let negated = match inner_obj.get("value") {
                Some(Value::Number(num)) => {
                    if let Some(value) = num.as_i64() {
                        value
                            .checked_neg()
                            .ok_or("solver report iuminus overflow")?
                    } else if num.as_u64() == Some(i64::MIN.unsigned_abs()) {
                        i64::MIN
                    } else {
                        return Err("solver report iuminus out of i64 range".into());
                    }
                }
                Some(Value::String(raw)) => {
                    if raw == "0" {
                        0
                    } else {
                        parse_itf_bigint(&format!("-{raw}"))?
                    }
                }
                Some(_) | None => return Err("solver report iuminus missing value".into()),
            };
            Ok(Value::from(negated))
        }
        Some(_) | None => Err("unsupported solver report trace scalar node".into()),
    }
}

fn build_driver_trace(states: &[BTreeMap<String, Value>]) -> Value {
    let mut frames = Vec::with_capacity(states.len());
    for state in states {
        let mut state_map = Map::new();
        for (key, value) in state {
            state_map.insert(key.clone(), value.clone());
        }
        let mut frame = Map::new();
        frame.insert("state".into(), Value::Object(state_map));
        frames.push(Value::Object(frame));
    }
    Value::Array(frames)
}

fn collect_runtime_paths(
    model_path: &Path,
    model_abs: &Path,
    result_path: &Path,
    result_abs: &Path,
    tools: &Path,
    tools_abs: &Path,
    run_dir: &Path,
) -> Vec<String> {
    let mut out = BTreeSet::new();
    let candidates = [
        Some(model_path),
        Some(model_abs),
        model_abs.parent(),
        Some(result_path),
        Some(result_abs),
        result_abs.parent(),
        Some(tools),
        Some(tools_abs),
        Some(run_dir),
    ];
    for candidate in candidates.into_iter().flatten() {
        let text = candidate.to_string_lossy();
        if text.len() >= 4 && (text.contains('/') || text.contains('\\')) {
            out.insert(text.into_owned());
        }
    }
    out.into_iter().collect()
}

fn serialize_checked_report(report: &Value, runtime_paths: &[String]) -> SolverResult<Vec<u8>> {
    check_value_no_host_paths(report, runtime_paths)?;
    let bytes = serde_json::to_vec(report)?;
    let serialized = std::str::from_utf8(&bytes)?;
    check_str_no_host_paths(serialized, runtime_paths)?;
    Ok(bytes)
}

fn check_value_no_host_paths(value: &Value, runtime_paths: &[String]) -> SolverResult<()> {
    match value {
        Value::String(text) => check_str_no_host_paths(text, runtime_paths),
        Value::Array(items) => {
            for item in items {
                check_value_no_host_paths(item, runtime_paths)?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (key, val) in map {
                check_str_no_host_paths(key, runtime_paths)?;
                check_value_no_host_paths(val, runtime_paths)?;
            }
            Ok(())
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => Ok(()),
    }
}

fn check_str_no_host_paths(text: &str, runtime_paths: &[String]) -> SolverResult<()> {
    for marker in FORBIDDEN_HOST_MARKERS {
        if text.contains(marker) {
            return Err("bound report leaked a forbidden host path marker".into());
        }
    }
    for path in runtime_paths {
        if !path.is_empty() && text.contains(path.as_str()) {
            return Err("bound report leaked a runtime host path".into());
        }
    }
    Ok(())
}

fn write_file_atomically(dest: &Path, bytes: &[u8]) -> SolverResult<()> {
    let parent = match dest.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        Some(_) | None => Path::new("."),
    };
    for _ in 0..64_u8 {
        let tmp_path = parent.join(format!(".norn-proof-result-{}.tmp", unique_suffix()));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(mut file) => {
                let mut guard = TempFileGuard {
                    path: tmp_path,
                    keep: false,
                };
                file.write_all(bytes)?;
                file.flush()?;
                drop(file);
                fs::rename(&guard.path, dest)?;
                guard.keep = true;
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(Box::new(err)),
        }
    }
    Err("could not create temporary file for atomic result write".into())
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    reason = "table-driven parser mutation test suite"
)]
mod tests {
    use super::{
        JobSpec, StepKind, build_bound_report, parse_itf_bigint, parse_itf_trace, parse_job_spec,
        serialize_checked_report, sha256_hex,
    };
    use serde_json::{Value, json};
    use std::path::PathBuf;

    const SAMPLE_SHA: &str = "2b6c3e7d767dbee72e2caf96dd3d595f1fc963e4259579023d137f7427211041";
    const SAMPLE_CHALLENGE: &str =
        "38b81e029dda4b4e41c155db562fc1eef758792ee95b17792e378bb306ae4cd5";

    type JobMutator = fn(&mut Value);
    type ReportMutator = fn(&mut JobSpec, &mut i32, &mut Value, &mut Option<Value>);

    fn sample_job_json(step: &str, invariant: &str) -> Value {
        json!({
            "key": "sample-0",
            "model": "model.qnt",
            "result": "result.json",
            "modelSha": SAMPLE_SHA,
            "challenge": SAMPLE_CHALLENGE,
            "invariant": invariant,
            "step": step,
            "seed": 0,
            "expectedStates": 78
        })
    }

    fn sample_spec(step: StepKind, invariant: &str) -> JobSpec {
        JobSpec {
            model_path: PathBuf::from("model.qnt"),
            result_path: PathBuf::from("result.json"),
            model_sha: SAMPLE_SHA.to_owned(),
            invariant: invariant.to_owned(),
            step,
            expected_states: 78,
        }
    }

    fn sample_ok_report(invariant: &str, explored_states: u64, elapsed_ms: u64) -> Value {
        json!({
            "stage": "verifying",
            "warnings": [],
            "errors": [],
            "status": "ok",
            "invariants": [invariant],
            "exploredStates": explored_states,
            "elapsedMs": elapsed_ms,
            "main": "generated"
        })
    }

    fn sample_violation_report(
        invariant: &str,
        v1: i64,
        v2: i64,
        v3: i64,
        elapsed_ms: u64,
    ) -> Value {
        json!({
            "stage": "verifying",
            "warnings": [],
            "errors": [],
            "status": "violation",
            "invariants": [invariant],
            "violated": [invariant],
            "elapsedMs": elapsed_ms,
            "message": "found a counterexample",
            "main": "generated",
            "trace": [
                {
                    "id": 0,
                    "kind": "app",
                    "opcode": "Rec",
                    "args": [
                        {"id": 0, "kind": "str", "value": "present"},
                        {"id": 0, "kind": "bool", "value": false},
                        {"id": 0, "kind": "str", "value": "v1"},
                        {"id": 0, "kind": "int", "value": 0},
                        {"id": 0, "kind": "str", "value": "v2"},
                        {"id": 0, "kind": "int", "value": 0},
                        {"id": 0, "kind": "str", "value": "v3"},
                        {"id": 0, "kind": "int", "value": 0}
                    ]
                },
                {
                    "id": 0,
                    "kind": "app",
                    "opcode": "Rec",
                    "args": [
                        {"id": 0, "kind": "str", "value": "present"},
                        {"id": 0, "kind": "bool", "value": true},
                        {"id": 0, "kind": "str", "value": "v1"},
                        {"id": 0, "kind": "int", "value": v1},
                        {"id": 0, "kind": "str", "value": "v2"},
                        {"id": 0, "kind": "int", "value": v2},
                        {"id": 0, "kind": "str", "value": "v3"},
                        {"id": 0, "kind": "int", "value": v3}
                    ]
                }
            ]
        })
    }

    fn sample_itf(v1: &str, v2: &str, v3: &str) -> Value {
        json!({
            "vars": ["v1", "v2", "v3", "present"],
            "states": [
                {
                    "#meta": {"index": 0},
                    "v1": {"#bigint": "0"},
                    "v2": {"#bigint": "0"},
                    "v3": {"#bigint": "0"},
                    "present": false
                },
                {
                    "#meta": {"index": 1},
                    "v1": {"#bigint": v1},
                    "v2": {"#bigint": v2},
                    "v3": {"#bigint": v3},
                    "present": true
                }
            ]
        })
    }

    #[test]
    fn valid_reports_are_driver_compatible_and_timing_invariant() {
        let cases = [
            (
                "init-ok",
                sample_spec(StepKind::Idle, "law"),
                0,
                sample_ok_report("law", 1, 6269),
                sample_ok_report("law", 1, 38),
                None,
                "ok",
            ),
            (
                "preservation-ok",
                sample_spec(StepKind::Step, "law"),
                0,
                sample_ok_report("law", 78, 6842),
                sample_ok_report("law", 78, 38),
                None,
                "ok",
            ),
            (
                "non-vacuity-witness",
                sample_spec(StepKind::Step, "unreachable"),
                1,
                sample_violation_report("unreachable", 6, 0, 6, 6845),
                sample_violation_report("unreachable", 6, 0, 6, 40),
                Some(sample_itf("6", "0", "6")),
                "violation",
            ),
            (
                "preservation-counterexample",
                sample_spec(StepKind::Step, "law"),
                1,
                sample_violation_report("law", 6, 0, 5, 7359),
                sample_violation_report("law", 6, 0, 5, 41),
                Some(sample_itf("6", "0", "5")),
                "violation",
            ),
        ];

        for (label, spec, exit_code, cold_report, warm_report, itf, expected_status) in cases {
            let cold = build_bound_report(&spec, exit_code, &cold_report, itf.as_ref())
                .expect("valid cold report");
            let warm = build_bound_report(&spec, exit_code, &warm_report, itf.as_ref())
                .expect("valid warm report");

            let cold_bytes = serialize_checked_report(&cold, &[]).expect("serialize cold report");
            let warm_bytes = serialize_checked_report(&warm, &[]).expect("serialize warm report");

            assert_eq!(
                cold_bytes, warm_bytes,
                "{label}: bound report must not depend on elapsedMs"
            );
            let digest = sha256_hex(&cold_bytes);
            assert_eq!(digest.len(), 64, "{label}");
            assert!(
                digest
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
                "{label}"
            );
            assert_eq!(cold["status"], expected_status, "{label}");
            assert_eq!(cold["checker"]["status"], expected_status, "{label}");
            assert_eq!(cold["exitCode"], exit_code, "{label}");
            assert_eq!(cold["timedOut"], false, "{label}");
            assert_eq!(cold["traceBackend"], "quint-veil", "{label}");
            assert_eq!(cold["modelSha256"], SAMPLE_SHA, "{label}");
            assert_eq!(cold["errors"], json!([]), "{label}");
            assert_eq!(cold["checker"]["stage"], "verifying", "{label}");
            assert_eq!(cold["checker"]["main"], "generated", "{label}");
            assert_eq!(
                cold["checker"]["invariants"],
                json!([spec.invariant]),
                "{label}"
            );

            let top_keys: Vec<&str> = cold
                .as_object()
                .expect("top object")
                .keys()
                .map(String::as_str)
                .collect();
            let mut sorted_top = top_keys.clone();
            sorted_top.sort_unstable();
            assert_eq!(top_keys, sorted_top, "{label}: canonical top-level keys");

            let checker_keys: Vec<&str> = cold["checker"]
                .as_object()
                .expect("checker object")
                .keys()
                .map(String::as_str)
                .collect();
            let mut sorted_checker = checker_keys.clone();
            sorted_checker.sort_unstable();
            assert_eq!(
                checker_keys, sorted_checker,
                "{label}: canonical checker keys"
            );
        }
    }

    #[test]
    fn job_spec_mutation_table_rejects_malformed_inputs() {
        let cases: [(&str, JobMutator); 15] = [
            ("non-object-job", |job| {
                *job = json!(["not", "an", "object"])
            }),
            ("empty-model", |job| job["model"] = json!("")),
            ("nul-in-result", |job| job["result"] = json!("out\0.json")),
            ("short-model-sha", |job| job["modelSha"] = json!("abcd")),
            ("uppercase-model-sha", |job| {
                job["modelSha"] = json!(SAMPLE_SHA.to_ascii_uppercase());
            }),
            ("flag-like-invariant", |job| {
                job["invariant"] = json!("--invariants");
            }),
            ("digit-leading-invariant", |job| {
                job["invariant"] = json!("1law");
            }),
            ("unknown-step", |job| job["step"] = json!("write")),
            ("unreachable-with-idle", |job| {
                job["invariant"] = json!("unreachable");
                job["step"] = json!("idle");
            }),
            ("zero-expected-states", |job| {
                job["expectedStates"] = json!(0);
            }),
            ("float-expected-states", |job| {
                job["expectedStates"] = json!(78.0);
            }),
            ("missing-expected-states", |job| {
                job.as_object_mut()
                    .expect("object")
                    .remove("expectedStates");
            }),
            ("bad-challenge-hex", |job| {
                job["challenge"] = json!("not-a-digest");
            }),
            ("negative-seed", |job| job["seed"] = json!(-1)),
            ("empty-key", |job| job["key"] = json!("")),
        ];

        assert!(parse_job_spec(&sample_job_json("idle", "law")).is_ok());
        assert!(parse_job_spec(&sample_job_json("step", "unreachable")).is_ok());

        for (label, mutate) in cases {
            let mut job = sample_job_json("step", "law");
            mutate(&mut job);
            assert!(
                parse_job_spec(&job).is_err(),
                "expected job mutation {label} to fail"
            );
        }
    }

    #[test]
    fn ok_report_mutation_table_enforces_exact_states_exit_and_nonvacuity() {
        let cases: [(&str, ReportMutator); 25] = [
            ("timeout-124", |_, code, _, _| *code = 124),
            ("timeout-kill-137", |_, code, _, _| *code = 137),
            ("timeout-wrapper-125", |_, code, _, _| *code = 125),
            ("exec-denied-126", |_, code, _, _| *code = 126),
            ("exec-missing-127", |_, code, _, _| *code = 127),
            ("ok-with-exit-1", |_, code, _, _| *code = 1),
            ("vacuous-unreachable-ok", |spec, _, rep, _| {
                spec.invariant = "unreachable".into();
                rep["invariants"] = json!(["unreachable"]);
            }),
            ("wrong-stage", |_, _, rep, _| {
                rep["stage"] = json!("typechecking");
            }),
            ("wrong-main", |_, _, rep, _| rep["main"] = json!("other")),
            ("non-empty-errors", |_, _, rep, _| {
                rep["errors"] = json!([{"message": "boom"}]);
            }),
            ("missing-errors", |_, _, rep, _| {
                rep.as_object_mut().expect("object").remove("errors");
            }),
            ("non-array-warnings", |_, _, rep, _| {
                rep["warnings"] = json!("none");
            }),
            ("wrong-invariant-list", |_, _, rep, _| {
                rep["invariants"] = json!(["other"]);
            }),
            ("extra-invariant-in-list", |_, _, rep, _| {
                rep["invariants"] = json!(["law", "extra"]);
            }),
            ("unknown-status", |_, _, rep, _| {
                rep["status"] = json!("unknown");
            }),
            ("under-explored-step", |_, _, rep, _| {
                rep["exploredStates"] = json!(77);
            }),
            ("over-explored-step", |_, _, rep, _| {
                rep["exploredStates"] = json!(79);
            }),
            ("zero-explored-step", |_, _, rep, _| {
                rep["exploredStates"] = json!(0);
            }),
            ("wrong-idle-explored", |spec, _, rep, _| {
                spec.step = StepKind::Idle;
                rep["exploredStates"] = json!(78);
            }),
            ("float-explored", |_, _, rep, _| {
                rep["exploredStates"] = json!(78.0);
            }),
            ("null-explored", |_, _, rep, _| {
                rep["exploredStates"] = Value::Null;
            }),
            ("ok-with-violated-array", |_, _, rep, _| {
                rep["violated"] = json!([]);
            }),
            ("ok-with-report-trace", |_, _, rep, _| {
                rep["trace"] = json!([]);
            }),
            ("ok-with-stray-itf", |_, _, _, itf| {
                *itf = Some(sample_itf("6", "0", "6"));
            }),
            ("non-string-message", |_, _, rep, _| {
                rep["message"] = json!(42);
            }),
        ];

        for (label, mutate) in cases {
            let mut spec = sample_spec(StepKind::Step, "law");
            let mut exit_code = 0;
            let mut report = sample_ok_report("law", 78, 10);
            let mut itf = None;
            mutate(&mut spec, &mut exit_code, &mut report, &mut itf);
            assert!(
                build_bound_report(&spec, exit_code, &report, itf.as_ref()).is_err(),
                "expected ok mutation {label} to fail"
            );
        }
    }

    #[test]
    fn violation_and_itf_mutation_table_enforces_trace_and_cross_checks() {
        let cases: [(&str, ReportMutator); 25] = [
            ("violation-exit-0", |_, code, _, _| *code = 0),
            ("violation-exit-2", |_, code, _, _| *code = 2),
            ("violation-on-idle", |spec, _, _, _| {
                spec.step = StepKind::Idle;
            }),
            ("missing-violated", |_, _, rep, _| {
                rep.as_object_mut().expect("object").remove("violated");
            }),
            ("wrong-violated-name", |_, _, rep, _| {
                rep["violated"] = json!(["unreachable"]);
            }),
            ("multiple-violated-names", |_, _, rep, _| {
                rep["violated"] = json!(["law", "unreachable"]);
            }),
            ("string-explored-on-violation", |_, _, rep, _| {
                rep["exploredStates"] = json!("78");
            }),
            ("missing-itf", |_, _, _, itf| *itf = None),
            ("itf-report-value-disagreement", |_, _, _, itf| {
                *itf = Some(sample_itf("5", "0", "5"));
            }),
            ("itf-non-object", |_, _, _, itf| *itf = Some(json!([]))),
            ("itf-empty-vars", |_, _, _, itf| {
                itf.as_mut().expect("itf")["vars"] = json!([]);
            }),
            ("itf-duplicate-vars", |_, _, _, itf| {
                itf.as_mut().expect("itf")["vars"] = json!(["v1", "v1", "v2", "v3", "present"]);
            }),
            ("itf-meta-index-mismatch", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]["#meta"]["index"] = json!(2);
            }),
            ("itf-unknown-hash-key", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][0]["#extra"] = json!(1);
            }),
            ("itf-undeclared-var", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]["v9"] = json!({"#bigint": "1"});
            }),
            ("itf-missing-var", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]
                    .as_object_mut()
                    .expect("state")
                    .remove("v3");
            }),
            ("itf-bad-bigint-plus", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]["v1"] = json!({"#bigint": "+6"});
            }),
            ("itf-bad-bigint-neg-zero", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]["v2"] = json!({"#bigint": "-0"});
            }),
            ("itf-bad-bigint-overflow", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]["v1"] =
                    json!({"#bigint": "99999999999999999999999999999"});
            }),
            ("itf-bigint-extra-key", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]["v1"] =
                    json!({"#bigint": "6", "extra": true});
            }),
            ("itf-unsupported-set", |_, _, _, itf| {
                itf.as_mut().expect("itf")["states"][1]["v1"] = json!({"#set": [6]});
            }),
            ("itf-only-one-state", |_, _, rep, itf| {
                rep["trace"] = Value::Null;
                itf.as_mut().expect("itf")["states"]
                    .as_array_mut()
                    .expect("states")
                    .pop();
            }),
            ("itf-init-present-true", |_, _, rep, itf| {
                rep["trace"] = Value::Null;
                itf.as_mut().expect("itf")["states"][0]["present"] = json!(true);
            }),
            ("itf-write-present-false", |_, _, rep, itf| {
                rep["trace"] = Value::Null;
                itf.as_mut().expect("itf")["states"][1]["present"] = json!(false);
            }),
            ("itf-init-nonzero-var", |_, _, rep, itf| {
                rep["trace"] = Value::Null;
                itf.as_mut().expect("itf")["states"][0]["v1"] = json!({"#bigint": "1"});
            }),
        ];

        for (label, mutate) in cases {
            let mut spec = sample_spec(StepKind::Step, "law");
            let mut exit_code = 1;
            let mut report = sample_violation_report("law", 6, 0, 5, 10);
            let mut itf = Some(sample_itf("6", "0", "5"));
            mutate(&mut spec, &mut exit_code, &mut report, &mut itf);
            assert!(
                build_bound_report(&spec, exit_code, &report, itf.as_ref()).is_err(),
                "expected violation mutation {label} to fail"
            );
        }
    }

    #[test]
    fn bigint_boundaries_and_iuminus_trace_values_cross_check() {
        let valid_bigints = [
            ("0", 0_i64),
            ("1", 1_i64),
            ("-1", -1_i64),
            ("9223372036854775807", i64::MAX),
            ("-9223372036854775808", i64::MIN),
        ];
        for (raw, expected) in valid_bigints {
            assert_eq!(parse_itf_bigint(raw).expect("valid bigint"), expected);
        }
        for invalid in [
            "",
            "00",
            "01",
            "-0",
            "-01",
            "+1",
            " 1",
            "1 ",
            "9223372036854775808",
            "-9223372036854775809",
        ] {
            assert!(
                parse_itf_bigint(invalid).is_err(),
                "expected invalid bigint {invalid:?} to fail"
            );
        }

        let spec = sample_spec(StepKind::Step, "law");
        let mut report = sample_violation_report("law", 6, 0, 5, 10);
        report["trace"][1]["args"][5] = json!({
            "id": 0,
            "kind": "app",
            "opcode": "iuminus",
            "args": [{"id": 0, "kind": "int", "value": 7}]
        });
        let itf = sample_itf("6", "-7", "5");

        let parsed = parse_itf_trace(&itf).expect("negative bigint parses");
        assert_eq!(parsed.states[1].get("v2"), Some(&json!(-7)));

        let bound = build_bound_report(&spec, 1, &report, Some(&itf))
            .expect("negative value cross-checks against Quint iuminus");
        assert_eq!(bound["trace"][1]["state"]["v2"], json!(-7));
    }

    #[test]
    fn host_path_leak_table_rejects_markers_and_runtime_paths() {
        let runtime_paths = vec![
            "/srv/work/model-0.qnt".to_owned(),
            "/srv/tools/bin/quint".to_owned(),
        ];
        let leaks = [
            "/home/dev/model.qnt",
            "/usr/bin/quint",
            "/tmp/norn-proof-veil-1/report.json",
            "/var/run/solver",
            "/Users/alice/model.qnt",
            "C:\\Users\\alice\\model.qnt",
            "cache/agent-scratch/veil",
            "failed at /srv/work/model-0.qnt:1",
            "invoked /srv/tools/bin/quint",
        ];

        for leaked in leaks {
            let mut report = sample_ok_report("law", 78, 10);
            report["warnings"] = json!([leaked]);
            let bound = build_bound_report(&sample_spec(StepKind::Step, "law"), 0, &report, None)
                .expect("syntactically valid report before host-path gate");
            assert!(
                serialize_checked_report(&bound, &runtime_paths).is_err(),
                "expected host path leak {leaked:?} to be rejected"
            );
        }
    }
}
