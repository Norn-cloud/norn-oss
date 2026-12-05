//! `norn check --artifacts <FILE|DIR>`: bounded, symlink-free candidate loading,
//! tenant scope resolution (`--org`/`--env`, else the enclosing `norn.json`
//! `scope`), and the checker call with optional `--context` and `--base` packs.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use serde_json::value::RawValue;

use super::fs_io::{InvocationBudget, is_json_file};
use super::trusted_dir::{PinnedSourceTarget, TrustedDir, open_source_target_pinned};
use super::zero_ci::find_norn_app_root_from_dir;
use super::{AuthoringFailure, CommandOutput, MAX_CHECK_CONTEXT_BYTES, base_packs};
use crate::check_render::CheckRun;

/// Size ceiling of one `--artifacts` JSON file (matches the `--context` ceiling).
const MAX_CANDIDATE_FILE_BYTES: u64 = MAX_CHECK_CONTEXT_BYTES;

const MISSING_SCOPE: &str = "missing tenant scope for --artifacts: the checker needs an explicit org/environment or a context. Pass --org <ID> --env <ID>, pass --context <FILE>, or run inside a norn.json project with scope.{orgId,environmentId} (for example: norn check --artifacts dist/ --org org_demo --env dev)";

/// Inputs for `norn check --artifacts`.
pub(crate) struct CheckArtifactsRequest<'a> {
    pub(crate) artifacts: &'a Path,
    pub(crate) context: Option<&'a Path>,
    pub(crate) base: &'a [PathBuf],
    pub(crate) org: Option<&'a str>,
    pub(crate) env: Option<&'a str>,
    pub(crate) boundary_root: Option<&'a Path>,
}

/// Candidate artifact array text and enclosing `norn.json` options, if any.
struct Candidates {
    json: String,
    project_scope: Option<(String, String)>,
    strict_anchoring: bool,
}

/// Executes `norn check --artifacts <FILE|DIR> [--context <FILE>] [--base <PATH>...] [--org <ID> --env <ID>]`.
pub(crate) fn execute_check_artifacts(req: &CheckArtifactsRequest<'_>) -> CheckRun {
    match check_artifacts(req) {
        Ok(run) => run,
        Err(failure) => failure.into_output().into(),
    }
}

fn check_artifacts(req: &CheckArtifactsRequest<'_>) -> Result<CheckRun, AuthoringFailure> {
    let explicit = match (req.org, req.env) {
        (Some(org), Some(env)) => Some((org.to_owned(), env.to_owned())),
        (None, None) => None,
        (Some(_), None) | (None, Some(_)) => {
            return Err(AuthoringFailure::Io(
                "--org and --env must be supplied together (or omit both to use norn.json scope)"
                    .to_owned(),
            ));
        }
    };
    // Legacy `--artifacts FILE --context FILE` (no --base, no scope flags) exits 1 on input I/O failure.
    let legacy_input = req.context.is_some() && req.base.is_empty() && explicit.is_none();
    let input_failure = |err: String| -> Result<CheckRun, AuthoringFailure> {
        if legacy_input {
            Ok(CommandOutput {
                stdout: String::new(),
                stderr: format!("norn: {err}"),
                exit_code: 1,
            }
            .into())
        } else {
            Err(AuthoringFailure::Io(err))
        }
    };
    let mut budget = InvocationBudget::new();
    let candidates = match load_candidates(
        req.artifacts,
        req.boundary_root,
        explicit.is_none(),
        &mut budget,
    ) {
        Ok(candidates) => candidates,
        Err(err) => return input_failure(err),
    };
    let scope = explicit.or(candidates.project_scope);
    if let Some((org, env)) = &scope {
        for (label, value) in [("--org", org), ("--env", env)] {
            if value.trim().is_empty() {
                return Err(AuthoringFailure::Io(format!(
                    "{label} must be a non-empty scope identifier"
                )));
            }
        }
        verify_candidate_scope(&candidates.json, org, env).map_err(AuthoringFailure::Io)?;
    }
    let raw_context = match (req.context, &scope) {
        (Some(path), _) => match crate::cell::read_regular_file_bounded(
            path,
            MAX_CHECK_CONTEXT_BYTES,
            "16 MiB check input limit",
        ) {
            Ok(text) => text,
            Err(err) => return input_failure(err),
        },
        (None, Some(_)) => "{}".to_owned(),
        (None, None) => return Err(AuthoringFailure::Io(MISSING_SCOPE.to_owned())),
    };
    let base_scope = base_packs::BasePackScope {
        org: scope.as_ref().map(|(org, _)| org.as_str()),
        env: scope.as_ref().map(|(_, env)| env.as_str()),
        forbid_unsafe_zen: false,
        tool_root: None,
        boundary_root: req.boundary_root,
    };
    let context_json = base_packs::merge_base_packs_into_context(
        &raw_context,
        None,
        &[],
        req.base,
        &base_scope,
        &mut budget,
    )?;
    let output = match crate::red_team::check_with_red_team(&candidates.json, &context_json) {
        Ok((report, true)) => CommandOutput::ok(report),
        Ok((report, false)) => CommandOutput::refused(report),
        Err(err) => CommandOutput {
            stdout: String::new(),
            stderr: format!("norn: {err}"),
            exit_code: 1,
        },
    };
    Ok(CheckRun {
        output,
        artifacts_json: Some(candidates.json),
        strict_anchoring: candidates.strict_anchoring,
    })
}

fn load_candidates(
    path: &Path,
    boundary_root: Option<&Path>,
    want_project_scope: bool,
    budget: &mut InvocationBudget,
) -> Result<Candidates, String> {
    let (json, start_dir) = match open_source_target_pinned(path)? {
        PinnedSourceTarget::File {
            parent_dir,
            display_path,
            opened,
            ..
        } => (
            read_candidate_file(opened, &display_path)?,
            Arc::new(parent_dir),
        ),
        PinnedSourceTarget::Directory(dir) => {
            let dir = Arc::new(dir);
            (read_candidate_dir(&dir, budget)?, dir)
        }
    };
    let app_root = find_norn_app_root_from_dir(&start_dir, boundary_root)?;
    let project_scope = if want_project_scope {
        match app_root.as_ref() {
            Some(matched) => super::read_norn_scope_from_dir(matched.as_dir(&start_dir), budget)?,
            None => None,
        }
    } else {
        None
    };
    let strict_anchoring = match app_root.as_ref() {
        Some(matched) => {
            base_packs::read_manifest_strict_anchoring_from_dir(matched.as_dir(&start_dir), budget)?
        }
        None => false,
    };
    Ok(Candidates {
        json,
        project_scope,
        strict_anchoring,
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
fn read_candidate_dir(
    dir: &Arc<TrustedDir>,
    budget: &mut InvocationBudget,
) -> Result<String, String> {
    let mut items: Vec<Box<RawValue>> = Vec::new();
    for file in &dir.walk_files(is_candidate_json, budget)? {
        let trimmed = file.content.trim();
        let shown = file.display_path.display();
        if trimmed.starts_with('[') {
            let array: Vec<Box<RawValue>> = serde_json::from_str(trimmed)
                .map_err(|err| format!("{shown}: invalid JSON artifact array: {err}"))?;
            items.extend(array);
        } else if trimmed.starts_with('{') {
            items.push(
                serde_json::from_str(trimmed)
                    .map_err(|err| format!("{shown}: invalid JSON artifact: {err}"))?,
            );
        } else {
            return Err(format!(
                "{shown}: expected a JSON artifact envelope object or array"
            ));
        }
    }
    if items.is_empty() {
        return Err(format!(
            "{}: --artifacts directory contains no *.json artifacts",
            dir.display_path().display()
        ));
    }
    let parts: Vec<&str> = items.iter().map(|item| item.get()).collect();
    Ok(format!("[{}]", parts.join(",")))
}

/// Fails closed when a candidate artifact declares a different org or environment than the resolved scope.
fn verify_candidate_scope(artifacts_json: &str, org: &str, env: &str) -> Result<(), String> {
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
    use super::{CheckArtifactsRequest, execute_check_artifacts};
    use serde_json::Value;
    use std::error::Error;
    use std::path::{Path, PathBuf};

    type TestResult = Result<(), Box<dyn Error>>;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Result<Self, Box<dyn Error>> {
            let root = std::env::temp_dir().join(format!(
                "norn-check-artifacts-{label}-{}",
                std::process::id()
            ));
            let _stale = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root)?;
            Ok(Self(root))
        }

        fn write(&self, rel: &str, text: &str) -> Result<PathBuf, Box<dyn Error>> {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, text)?;
            Ok(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _cleaned = std::fs::remove_dir_all(&self.0);
        }
    }

    fn crm_ir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/norn-ts/fixtures/definitions/crm.ir.json")
    }

    fn crm_scope() -> Result<(String, String), Box<dyn Error>> {
        let items: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(crm_ir())?)?;
        let first = items.first().ok_or("crm fixture is empty")?;
        let scope = |key: &str| {
            first
                .pointer(&format!("/scope/{key}"))
                .and_then(Value::as_str)
                .map(str::to_owned)
                .ok_or("crm fixture lacks an explicit scope")
        };
        Ok((scope("orgId")?, scope("environmentId")?))
    }

    fn request<'a>(
        artifacts: &'a Path,
        org: Option<&'a str>,
        env: Option<&'a str>,
    ) -> CheckArtifactsRequest<'a> {
        CheckArtifactsRequest {
            artifacts,
            context: None,
            base: &[],
            org,
            env,
            boundary_root: None,
        }
    }

    #[test]
    fn artifact_directory_with_explicit_scope_checks_without_context() -> TestResult {
        let scratch = Scratch::new("dir-scope")?;
        let (org, env) = crm_scope()?;
        let items: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(crm_ir())?)?;
        let (head, tail) = items.split_at(items.len() / 2);
        scratch.write("dist/a.json", &serde_json::to_string(head)?)?;
        for (index, item) in tail.iter().enumerate() {
            scratch.write(&format!("dist/nested/{index:03}.json"), &item.to_string())?;
        }
        let dist = scratch.0.join("dist");
        let run = execute_check_artifacts(&request(&dist, Some(&org), Some(&env)));
        assert_eq!(
            run.output.exit_code, 0,
            "stdout={} stderr={}",
            run.output.stdout, run.output.stderr
        );
        let report: Value = serde_json::from_str(&run.output.stdout)?;
        assert_eq!(report.get("admitted").and_then(Value::as_bool), Some(true));
        let joined: Vec<Value> =
            serde_json::from_str(run.artifacts_json.as_deref().ok_or("no artifacts")?)?;
        assert_eq!(joined.len(), items.len());
        Ok(())
    }

    #[test]
    fn missing_scope_and_mismatched_scope_fail_closed() -> TestResult {
        let scratch = Scratch::new("no-scope")?;
        let (org, env) = crm_scope()?;
        let file = scratch.write("crm.json", &std::fs::read_to_string(crm_ir())?)?;
        let missing = execute_check_artifacts(&request(&file, None, None));
        assert_eq!(missing.output.exit_code, 2);
        assert!(
            missing.output.stderr.contains("missing tenant scope")
                && missing.output.stderr.contains("--org <ID> --env <ID>"),
            "{}",
            missing.output.stderr
        );
        let wrong = execute_check_artifacts(&request(&file, Some("org_other"), Some(&env)));
        assert_eq!(wrong.output.exit_code, 2);
        assert!(
            wrong.output.stderr.contains("scope.orgId"),
            "{}",
            wrong.output.stderr
        );
        let half = execute_check_artifacts(&request(&file, Some(&org), None));
        assert_eq!(half.output.exit_code, 2);
        Ok(())
    }

    #[test]
    fn enclosing_norn_json_scope_is_used_when_flags_are_omitted() -> TestResult {
        let scratch = Scratch::new("manifest-scope")?;
        let (org, env) = crm_scope()?;
        scratch.write(
            "norn.json",
            &serde_json::json!({"sources": ["src"], "scope": {"orgId": org, "environmentId": env}})
                .to_string(),
        )?;
        let file = scratch.write("dist/crm.json", &std::fs::read_to_string(crm_ir())?)?;
        let run = execute_check_artifacts(&request(&file, None, None));
        assert_eq!(
            run.output.exit_code, 0,
            "stdout={} stderr={}",
            run.output.stdout, run.output.stderr
        );
        Ok(())
    }

    #[test]
    fn artifact_directory_skips_its_own_norn_json_and_reads_its_scope() -> TestResult {
        let scratch = Scratch::new("dir-manifest")?;
        let (org, env) = crm_scope()?;
        let items: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(crm_ir())?)?;
        scratch.write(
            "dist/norn.json",
            &serde_json::json!({"sources": ["src"], "scope": {"orgId": org, "environmentId": env}})
                .to_string(),
        )?;
        scratch.write("dist/crm.json", &serde_json::to_string(&items)?)?;
        let dist = scratch.0.join("dist");
        let run = execute_check_artifacts(&request(&dist, None, None));
        assert_eq!(
            run.output.exit_code, 0,
            "stdout={} stderr={}",
            run.output.stdout, run.output.stderr
        );
        let joined: Vec<Value> =
            serde_json::from_str(run.artifacts_json.as_deref().ok_or("no artifacts")?)?;
        assert_eq!(joined.len(), items.len());
        Ok(())
    }

    #[test]
    fn non_json_files_in_artifact_directory_are_never_read() -> TestResult {
        let scratch = Scratch::new("dir-binary")?;
        let (org, env) = crm_scope()?;
        scratch.write("dist/crm.json", &std::fs::read_to_string(crm_ir())?)?;
        std::fs::write(scratch.0.join("dist/logo.png"), [0x89_u8, 0xff, 0xfe, 0x00])?;
        let dist = scratch.0.join("dist");
        let run = execute_check_artifacts(&request(&dist, Some(&org), Some(&env)));
        assert_eq!(
            run.output.exit_code, 0,
            "stdout={} stderr={}",
            run.output.stdout, run.output.stderr
        );
        Ok(())
    }

    #[test]
    fn legacy_artifacts_with_context_keeps_exit_one_on_missing_input() -> TestResult {
        let scratch = Scratch::new("legacy-io")?;
        let context = scratch.write("context.json", "{}")?;
        let missing = scratch.0.join("missing.json");
        let run = execute_check_artifacts(&CheckArtifactsRequest {
            context: Some(&context),
            ..request(&missing, None, None)
        });
        assert_eq!(run.output.exit_code, 1, "{}", run.output.stderr);
        Ok(())
    }
}
