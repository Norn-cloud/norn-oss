//! `norn check --artifacts <FILE|DIR>`: bounded, symlink-free candidate loading,
//! tenant scope resolution (`--org`/`--env`, else the enclosing `norn.json`
//! `scope`), and the checker call with optional `--context` and `--base` packs.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use serde_json::value::RawValue;

use super::fs_io::{InvocationBudget, LoadedFile, is_json_file};
use super::trusted_dir::{PinnedSourceTarget, TrustedDir, open_source_target_pinned};
use super::zero_ci::{AppRootMatch, find_norn_app_root_from_dir};
use super::{AuthoringFailure, CommandOutput, MAX_CHECK_CONTEXT_BYTES, base_packs};
use crate::cache::{self, Entry, sha256_hex};
use crate::check_render::{CheckFormat, CheckRun, render_run};
use crate::red_team::CheckPolicy;

/// Size ceiling of one `--artifacts` JSON file (matches the `--context` ceiling).
const MAX_CANDIDATE_FILE_BYTES: u64 = MAX_CHECK_CONTEXT_BYTES;

const MISSING_SCOPE: &str = "missing tenant scope for --artifacts: the checker needs an explicit org/environment or a context. Pass --org <ID> --env <ID>, pass --context <FILE>, or run inside a norn.json project with scope.{orgId,environmentId} (for example: norn check --artifacts dist/ --org org_demo --env dev)";

/// Inputs for `norn check --artifacts`.
pub(crate) struct CheckArtifactsRequest<'a> {
    pub(crate) artifacts: &'a Path,
    pub(crate) context: Option<&'a Path>,
    pub(crate) base: &'a [PathBuf],
    pub(crate) scope: super::ExplicitScope<'a>,
    pub(crate) boundary_root: Option<&'a Path>,
}

/// Candidate text read from the pinned input before parsing any artifacts.
enum Candidates {
    File(String),
    Directory(Vec<LoadedFile>),
}

#[derive(serde::Deserialize)]
struct PackJsonCandidateBundle {
    artifacts: Vec<Box<RawValue>>,
    #[serde(default)]
    scope: Option<Value>,
}

fn parse_candidate_bundle(text: &str) -> Option<PackJsonCandidateBundle> {
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    serde_json::from_str::<PackJsonCandidateBundle>(trimmed).ok()
}

fn unwrap_candidate_file(text: &str) -> Option<Vec<Box<RawValue>>> {
    parse_candidate_bundle(text).map(|bundle| bundle.artifacts)
}

fn infer_bundle_scope(candidates: &Candidates) -> CheckScope {
    let Candidates::File(text) = candidates else {
        return None;
    };
    let bundle = parse_candidate_bundle(text)?;
    if let Some(scope_val) = bundle.scope {
        let parsed = serde_json::json!({ "scope": scope_val });
        if let Some(scope) = super::parse_norn_scope(&parsed) {
            return Some(scope);
        }
    }
    let mut found: CheckScope = None;
    for raw in &bundle.artifacts {
        let Ok(item) = serde_json::from_str::<Value>(raw.get()) else {
            continue;
        };
        let Some(scope) = super::parse_norn_scope(&item) else {
            continue;
        };
        if let Some(prev) = &found {
            if prev != &scope {
                return None;
            }
        } else {
            found = Some(scope);
        }
    }
    found
}

impl Candidates {
    fn json(self, path: &Path) -> Result<String, String> {
        match self {
            Self::File(json) => {
                if let Some(items) = unwrap_candidate_file(&json) {
                    let parts: Vec<&str> = items.iter().map(|item| item.get()).collect();
                    return Ok(format!("[{}]", parts.join(",")));
                }
                Ok(json)
            }
            Self::Directory(files) => join_candidates(&files, path),
        }
    }

    fn key(&self) -> Vec<(&[u8], String)> {
        match self {
            Self::File(text) => vec![(&[], sha256_hex(text.as_bytes()))],
            Self::Directory(files) => files.iter().map(file_key).collect(),
        }
    }
}

fn file_key(file: &LoadedFile) -> (&[u8], String) {
    (
        file.rel_path.as_os_str().as_encoded_bytes(),
        sha256_hex(file.content.as_bytes()),
    )
}

/// Executes the artifact check. CLI callers pass a format so the cache includes the grading
/// sidecar and other rendering work. In-process callers can request the original report.
pub(crate) fn execute_check_artifacts(
    req: &CheckArtifactsRequest<'_>,
    policy: CheckPolicy,
    format: Option<CheckFormat>,
) -> CheckRun {
    match check_artifacts(req, policy, format) {
        Ok(run) => run,
        Err(failure) => format_run(failure.into_output().into(), format),
    }
}

fn format_run(run: CheckRun, format: Option<CheckFormat>) -> CheckRun {
    match format {
        Some(format) => render_run(run, format).into(),
        None => run,
    }
}

fn check_artifacts(
    req: &CheckArtifactsRequest<'_>,
    policy: CheckPolicy,
    format: Option<CheckFormat>,
) -> Result<CheckRun, AuthoringFailure> {
    let explicit = explicit_scope(req.scope.org, req.scope.env)?;
    let legacy_input = req.context.is_some() && req.base.is_empty() && explicit.is_none();
    let input_failure = |err| artifact_input_failure(err, legacy_input);
    let stage = cache::stage("check_inputs");
    let mut budget = InvocationBudget::new();
    let (candidates, start_dir) = match load_candidates(req.artifacts, &mut budget) {
        Ok(input) => input,
        Err(err) => return input_failure(err),
    };
    let mut project = match read_project_options(
        &start_dir,
        req.boundary_root,
        explicit.is_none(),
        &mut budget,
    ) {
        Ok(options) => options,
        Err(err) => return input_failure(candidates.json(req.artifacts).err().unwrap_or(err)),
    };
    if project.manifest_hash.is_none()
        && req.boundary_root.is_none()
        && let Ok(cwd) = std::env::current_dir()
        && let Ok(cwd_dir) = TrustedDir::open(&cwd)
    {
        let cwd_dir = Arc::new(cwd_dir);
        let cwd_opts = match read_project_options(&cwd_dir, None, explicit.is_none(), &mut budget) {
            Ok(opts) => opts,
            Err(err) => return input_failure(candidates.json(req.artifacts).err().unwrap_or(err)),
        };
        if cwd_opts.manifest_hash.is_some() {
            project = cwd_opts;
        }
    }
    let foundation = project.foundation.is_enabled();
    let strict_anchoring = project.anchoring.is_strict();
    let has_manifest_base_packs = !project.base_packs.is_empty();
    let manifest_base_packs = if has_manifest_base_packs {
        base_packs::expand_foundation_base(foundation, &project.base_packs)
    } else {
        Vec::new()
    };
    let effective_base = if has_manifest_base_packs {
        req.base.to_vec()
    } else {
        base_packs::expand_foundation_base(foundation, req.base)
    };
    let scope = explicit
        .or(project.scope)
        .or_else(|| infer_bundle_scope(&candidates));
    let raw_context = read_context(req.context, scope.is_some());
    let snapshot = match (&raw_context, format) {
        (Ok(context), Some(format))
            if cache::active() && !has_manifest_base_packs && !policy.gates_data_paths() =>
        {
            RawInputs {
                policy: &policy,
                format,
                scope: &scope,
                strict_anchoring,
                manifest_hash: project.manifest_hash.as_deref(),
                context,
            }
            .snapshot(req, &effective_base, &candidates, budget.clone())
        }
        _ => None,
    };
    if let Some(output) = snapshot
        .as_ref()
        .and_then(|(entry, _)| entry.read::<CommandOutput>())
    {
        return Ok(output.into());
    }

    drop(stage);
    let run = run_artifact_check(
        &ArtifactCheckMiss {
            req,
            app_root: project.app_root.as_deref(),
            manifest_base_packs: &manifest_base_packs,
            base: &effective_base,
            policy: policy.with_manifest(strict_anchoring),
            format,
            legacy_input,
            scope: &scope,
            packs: snapshot.as_ref().map(|(_, packs)| packs.as_slice()),
        },
        candidates,
        raw_context,
        &mut budget,
    )?;
    if let Some((entry, _)) = snapshot {
        entry.write(&run.output);
    }
    Ok(run)
}

struct ArtifactCheckMiss<'a, 'r> {
    req: &'a CheckArtifactsRequest<'r>,
    app_root: Option<&'a TrustedDir>,
    manifest_base_packs: &'a [PathBuf],
    base: &'a [PathBuf],
    policy: CheckPolicy,
    format: Option<CheckFormat>,
    legacy_input: bool,
    scope: &'a CheckScope,
    packs: Option<&'a [base_packs::JsonBasePack]>,
}

fn run_artifact_check(
    miss: &ArtifactCheckMiss<'_, '_>,
    candidates: Candidates,
    raw_context: Result<String, String>,
    budget: &mut InvocationBudget,
) -> Result<CheckRun, AuthoringFailure> {
    let input_failure = |err| artifact_input_failure(err, miss.legacy_input);
    let artifacts_json = match candidates.json(miss.req.artifacts) {
        Ok(json) => json,
        Err(err) => return input_failure(err),
    };
    if let Some((org, env)) = miss.scope {
        verify_candidate_scope(&artifacts_json, org, env).map_err(AuthoringFailure::Io)?;
    }
    let raw_context = match raw_context {
        Ok(text) => text,
        Err(err) => return input_failure(err),
    };
    let base_scope = base_packs::BasePackScope {
        scope: crate::authoring::ExplicitScope {
            org: miss.scope.as_ref().map(|(org, _)| org.as_str()),
            env: miss.scope.as_ref().map(|(_, env)| env.as_str()),
        },
        forbid_unsafe_zen: false,
        tool_root: None,
        boundary_root: miss.req.boundary_root,
    };
    let context_json = match miss.packs {
        Some(packs) => base_packs::merge_json_base_packs(&raw_context, packs)?,
        None => base_packs::merge_base_packs_into_context(
            &raw_context,
            miss.app_root,
            miss.manifest_base_packs,
            miss.base,
            &base_scope,
            budget,
        )?,
    };
    let artifacts_json =
        base_packs::strip_shadowed_v2_interface_stubs(&artifacts_json, &context_json)
            .map_err(AuthoringFailure::Io)?;
    let output = match miss
        .policy
        .check(&artifacts_json, &context_json, &base_scope.scope)
    {
        Ok(output) => output,
        Err(err) => CommandOutput {
            stdout: String::new(),
            stderr: format!("norn: {err}"),
            exit_code: 1,
        },
    };
    let prove = miss.policy.prove();
    Ok(format_run(
        CheckRun {
            output,
            artifacts_json: Some(artifacts_json),
            context_json: Some(context_json),
            prove,
        },
        miss.format,
    ))
}

fn artifact_input_failure(error: String, legacy_input: bool) -> Result<CheckRun, AuthoringFailure> {
    if legacy_input {
        Ok(CommandOutput {
            stdout: String::new(),
            stderr: format!("norn: {error}"),
            exit_code: 1,
        }
        .into())
    } else {
        Err(AuthoringFailure::Io(error))
    }
}

fn read_context(path: Option<&Path>, has_scope: bool) -> Result<String, String> {
    match path {
        Some(path) => crate::cell::read_regular_file_bounded(
            path,
            MAX_CHECK_CONTEXT_BYTES,
            "16 MiB check input limit",
        ),
        None if has_scope => Ok("{}".to_owned()),
        None => Err(MISSING_SCOPE.to_owned()),
    }
}

type CheckScope = Option<(String, String)>;

fn explicit_scope(org: Option<&str>, env: Option<&str>) -> Result<CheckScope, AuthoringFailure> {
    match (org, env) {
        (Some(org), Some(env)) => Ok(Some((org.to_owned(), env.to_owned()))),
        (None, None) => Ok(None),
        (Some(_), None) | (None, Some(_)) => Err(AuthoringFailure::Io(
            "--org and --env must be supplied together (or omit both to use norn.json scope)"
                .to_owned(),
        )),
    }
}

struct RawInputs<'a> {
    policy: &'a CheckPolicy,
    format: CheckFormat,
    scope: &'a CheckScope,
    strict_anchoring: bool,
    manifest_hash: Option<&'a str>,
    context: &'a str,
}

impl RawInputs<'_> {
    fn snapshot(
        &self,
        req: &CheckArtifactsRequest<'_>,
        base: &[PathBuf],
        candidates: &Candidates,
        mut budget: InvocationBudget,
    ) -> Option<(Entry, Vec<base_packs::JsonBasePack>)> {
        let packs = base
            .iter()
            .map(|path| {
                base_packs::JsonBasePack::read(path, &mut budget)
                    .ok()
                    .flatten()
            })
            .collect::<Option<Vec<_>>>()?;
        let bases: Vec<_> = packs
            .iter()
            .map(|pack| {
                (
                    pack.path.as_os_str().as_encoded_bytes(),
                    pack.directory,
                    pack.files.iter().map(file_key).collect::<Vec<_>>(),
                )
            })
            .collect();
        let entry = Entry::new(
            "check_inputs",
            (
                self.policy,
                self.format,
                self.scope,
                self.strict_anchoring,
                self.manifest_hash,
                req.scope.org,
                req.scope.env,
                req.artifacts.as_os_str().as_encoded_bytes(),
                req.context.map(|path| path.as_os_str().as_encoded_bytes()),
                sha256_hex(self.context.as_bytes()),
                candidates.key(),
                bases,
            ),
        )?;
        Some((entry, packs))
    }
}

fn load_candidates(
    path: &Path,
    budget: &mut InvocationBudget,
) -> Result<(Candidates, Arc<TrustedDir>), String> {
    match open_source_target_pinned(path)? {
        PinnedSourceTarget::File {
            parent_dir,
            display_path,
            opened,
            ..
        } => Ok((
            Candidates::File(read_candidate_file(opened, &display_path)?),
            Arc::new(parent_dir),
        )),
        PinnedSourceTarget::Directory(dir) => {
            let dir = Arc::new(dir);
            let files = dir.walk_files(is_candidate_json, budget)?;
            Ok((Candidates::Directory(files), dir))
        }
    }
}

#[derive(Clone, Copy, Default)]
enum AnchoringPolicy {
    #[default]
    Standard,
    Strict,
}

impl AnchoringPolicy {
    const fn from_flag(strict: bool) -> Self {
        if strict { Self::Strict } else { Self::Standard }
    }

    const fn is_strict(self) -> bool {
        matches!(self, Self::Strict)
    }
}

#[derive(Clone, Copy, Default)]
enum FoundationPolicy {
    #[default]
    Disabled,
    Enabled,
}

impl FoundationPolicy {
    const fn from_flag(enabled: bool) -> Self {
        if enabled {
            Self::Enabled
        } else {
            Self::Disabled
        }
    }

    const fn is_enabled(self) -> bool {
        matches!(self, Self::Enabled)
    }
}

#[derive(Default)]
struct ProjectCheckOptions {
    scope: CheckScope,
    anchoring: AnchoringPolicy,
    foundation: FoundationPolicy,
    base_packs: Vec<PathBuf>,
    app_root: Option<Arc<TrustedDir>>,
    manifest_hash: Option<String>,
}

fn read_project_options(
    start_dir: &Arc<TrustedDir>,
    boundary_root: Option<&Path>,
    want_project_scope: bool,
    budget: &mut InvocationBudget,
) -> Result<ProjectCheckOptions, String> {
    let Some(app_root) = find_norn_app_root_from_dir(start_dir, boundary_root)? else {
        return Ok(ProjectCheckOptions::default());
    };
    let root_arc = match app_root {
        AppRootMatch::SameAsStart => Arc::clone(start_dir),
        AppRootMatch::Ancestor(dir) => Arc::new(dir),
    };
    let Some(raw) = root_arc.try_read_regular_file_rel(Path::new("norn.json"), budget)? else {
        return Ok(ProjectCheckOptions::default());
    };
    let manifest_display = root_arc.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", manifest_display.display()))?;
    let scope = want_project_scope
        .then(|| super::parse_norn_scope(&parsed))
        .flatten();
    let anchoring = AnchoringPolicy::from_flag(base_packs::parse_manifest_strict_anchoring(
        &parsed,
        &manifest_display,
    )?);
    let foundation = FoundationPolicy::from_flag(base_packs::parse_manifest_foundation(
        &parsed,
        &manifest_display,
    )?);
    let base_packs = base_packs::parse_manifest_base_packs(&parsed, &manifest_display)?;
    Ok(ProjectCheckOptions {
        scope,
        anchoring,
        foundation,
        base_packs,
        app_root: Some(root_arc),
        manifest_hash: cache::json_key(&raw),
    })
}

/// Reads one artifact file exactly (its bytes are the receipt's source text).
fn read_candidate_file(opened: std::fs::File, display_path: &Path) -> Result<String, String> {
    let mut text = String::new();
    opened
        .take(MAX_CANDIDATE_FILE_BYTES.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|err| format!("{}: {err}", display_path.display()))?;
    let used =
        u64::try_from(text.len()).map_err(|err| format!("{}: {err}", display_path.display()))?;
    if used > MAX_CANDIDATE_FILE_BYTES {
        return Err(format!(
            "{}: exceeds 16 MiB check input limit",
            display_path.display()
        ));
    }
    Ok(text)
}

/// A `*.json` file that may hold artifacts; a `norn.json` project manifest never does.
fn is_candidate_json(name: &str, path: &Path) -> bool {
    is_json_file(path) && name != "norn.json"
}

/// Joins every candidate `*.json` envelope (or envelope array) below `dir`, depth-first in sorted
/// name order, into one array; other files are never read.
fn join_candidates(files: &[LoadedFile], path: &Path) -> Result<String, String> {
    let mut items: Vec<Box<RawValue>> = Vec::new();
    for file in files {
        let trimmed = file.content.trim();
        let shown = file.display_path.display();
        if trimmed.starts_with('[') {
            let array: Vec<Box<RawValue>> = serde_json::from_str(trimmed)
                .map_err(|err| format!("{shown}: invalid JSON artifact array: {err}"))?;
            items.extend(array);
        } else if trimmed.starts_with('{') {
            if let Some(bundle_items) = unwrap_candidate_file(trimmed) {
                items.extend(bundle_items);
            } else {
                items.push(
                    serde_json::from_str(trimmed)
                        .map_err(|err| format!("{shown}: invalid JSON artifact: {err}"))?,
                );
            }
        } else {
            return Err(format!(
                "{shown}: expected a JSON artifact envelope object or array"
            ));
        }
    }
    if items.is_empty() {
        return Err(format!(
            "{}: --artifacts directory contains no *.json artifacts",
            path.display()
        ));
    }
    let parts: Vec<&str> = items.iter().map(|item| item.get()).collect();
    Ok(format!("[{}]", parts.join(",")))
}

/// Fails closed when a candidate artifact declares a different org or environment than the resolved scope.
fn verify_candidate_scope(artifacts_json: &str, org: &str, env: &str) -> Result<(), String> {
    for (flag, value) in [("--org", org), ("--env", env)] {
        if value.trim().is_empty() {
            return Err(format!("{flag} must be a non-empty scope identifier"));
        }
    }
    let parsed: Value = serde_json::from_str(artifacts_json)
        .map_err(|err| format!("--artifacts: invalid JSON artifact array: {err}"))?;
    let Some(items) = parsed.as_array() else {
        return Ok(());
    };
    for item in items {
        let id = item
            .get("artifactId")
            .and_then(Value::as_str)
            .unwrap_or("<unnamed>");
        for (field, flag, expected) in [("orgId", "--org", org), ("environmentId", "--env", env)] {
            if let Some(actual) = item
                .pointer(&format!("/scope/{field}"))
                .and_then(Value::as_str)
                && actual != expected
            {
                return Err(format!(
                    "artifact `{id}` declares scope.{field} `{actual}` but the check scope is {flag} `{expected}`; recompile it for this scope or pass the matching --org/--env"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{CheckArtifactsRequest, CheckPolicy, execute_check_artifacts};
    use crate::test_support::TempWorkspace;
    use norn_testkit::hegel::generators as gs;
    use serde_json::Value;
    use std::error::Error;
    use std::path::{Path, PathBuf};

    fn crm_ir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/norn-ts/fixtures/definitions/crm.ir.json")
    }

    fn crm_scope() -> Result<(String, String), Box<dyn Error>> {
        let items: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(crm_ir())?)?;
        let first = items.first().ok_or("crm fixture is empty")?;
        let scope = |k: &str| {
            first
                .pointer(&format!("/scope/{k}"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or("missing scope")
        };
        Ok((scope("orgId")?, scope("environmentId")?))
    }

    fn check(artifacts: &Path, org: Option<&str>, env: Option<&str>) -> super::CheckRun {
        execute_check_artifacts(
            &CheckArtifactsRequest {
                artifacts,
                context: None,
                base: &[],
                scope: crate::authoring::ExplicitScope { org, env },
                boundary_root: None,
            },
            CheckPolicy::default(),
            None,
        )
    }

    #[test]
    fn oracle_admission_matches_artifact_scope_and_directory_contents() {
        crate::test_support::assert_hegel(8, |tc| {
            let scratch = TempWorkspace::new("scope")?;
            let (org, env) = crm_scope()?;
            let raw = std::fs::read_to_string(crm_ir())?;
            let items: Vec<Value> = serde_json::from_str(&raw)?;
            let split = tc.draw(
                gs::integers::<usize>()
                    .min_value(1)
                    .max_value(items.len().saturating_sub(1).max(1)),
            );
            let (head, tail) = items.split_at(split.min(items.len()));
            let suffix = tc.draw(gs::from_regex("[a-z]{1,8}"));
            let (other_org, other_env) = (format!("{org}_{suffix}"), format!("{env}_{suffix}"));
            scratch.write("dist/a.json", &serde_json::to_string(head)?)?;
            for (i, item) in tail.iter().enumerate() {
                scratch.write(&format!("dist/nested/{i:03}.json"), &item.to_string())?;
            }
            let file = scratch.write("crm.json", &raw)?;
            let bundle = scratch.write(
                "bundle.json",
                &format!(r#"{{"ok":true,"artifacts":{raw}}}"#),
            )?;
            let bundled = check(&bundle, None, None);
            assert_eq!(bundled.output.exit_code, 0);
            for path in [file, scratch.path().join("dist")] {
                for o in [None, Some(org.as_str()), Some(other_org.as_str())] {
                    for e in [None, Some(env.as_str()), Some(other_env.as_str())] {
                        let run = check(&path, o, e);
                        if o == Some(org.as_str()) && e == Some(env.as_str()) {
                            assert_eq!(run.output.exit_code, 0);
                            let joined: Vec<Value> = serde_json::from_str(
                                run.artifacts_json.as_deref().ok_or("no artifacts")?,
                            )?;
                            assert_eq!(joined, items);
                            let report: Value = serde_json::from_str(&run.output.stdout)?;
                            assert_eq!(report["admitted"], true);
                        } else {
                            assert_eq!(run.output.exit_code, 2);
                            let reason = match (o, e) {
                                (None, None) => "missing tenant scope",
                                (None, _) | (_, None) => "--org and --env",
                                (Some(id), _) if id != org => "scope.orgId",
                                _ => "scope.environmentId",
                            };
                            assert!(run.output.stderr.contains(reason), "{}", run.output.stderr);
                        }
                    }
                }
            }
            Ok(())
        });
    }
}
