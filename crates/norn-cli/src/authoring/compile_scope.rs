use std::path::{Path, PathBuf};

use super::fs_io::{
    InvocationBudget, PinnedSourceTarget, TrustedDir, display_posix_path, normalized,
};
use super::{
    AuthoringFailure, CompileArgs, CompileDirOptions, compile_directory_pinned,
    compile_single_file_pinned, read_norn_manifest_from_dir, read_norn_scope_from_dir,
    validate_non_empty_scope,
};

const MISSING_SCOPE: &str = "missing --org and --env: compiled artifacts need an explicit tenant scope; pass --org <ID> --env <ID> or add scope.{orgId,environmentId} to norn.json (for example: norn compile src --org org_demo --env dev)";

pub(super) fn compile_with_project_scope(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
) -> Result<String, AuthoringFailure> {
    compile_with_budget(args, boundary_root, &mut InvocationBudget::new())
}

pub(super) fn compile_with_budget(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    let (target, app_root) = super::project::check_target(Some(&args.path), boundary_root, budget)?;
    let start_dir = super::project::start_dir(&target);
    let root_dir = app_root
        .as_ref()
        .map_or(start_dir, |matched| matched.as_dir(start_dir));
    let provenance_root = provenance_root(start_dir, app_root.as_ref(), boundary_root);
    let timezone = super::project::timezone(start_dir, app_root.as_ref(), budget)?;
    let (org, env) = resolve_scope(args, app_root.is_some(), root_dir, budget)?;
    validate_non_empty_scope("--org", &org)?;
    validate_non_empty_scope("--env", &env)?;
    let opts = CompileDirOptions {
        org: &org,
        env: &env,
        boundary_root,
        sources: crate::authoring::CompileSourceOptions {
            allow_empty: false,
            provenance_root: &provenance_root,
            timezone: timezone.as_deref(),
        },
    };
    match target {
        PinnedSourceTarget::File {
            parent_dir,
            file_name,
            display_path,
            opened,
        } => compile_single_file_pinned(
            &parent_dir,
            &file_name,
            &display_path,
            opened,
            &opts,
            budget,
        ),
        PinnedSourceTarget::Directory(dir) => {
            let manifest =
                read_norn_manifest_from_dir(&dir, budget).map_err(AuthoringFailure::Io)?;
            compile_directory_pinned(&dir, manifest.as_ref(), &opts, budget)
        }
    }
}

fn resolve_scope(
    args: &CompileArgs,
    in_project: bool,
    project_dir: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<(String, String), AuthoringFailure> {
    match (args.scope.org.as_deref(), args.scope.env.as_deref()) {
        (Some(org), Some(env)) => Ok((org.to_owned(), env.to_owned())),
        (None, None) if in_project => read_norn_scope_from_dir(project_dir, budget)
            .map_err(AuthoringFailure::Io)?
            .ok_or_else(|| AuthoringFailure::Io(MISSING_SCOPE.to_owned())),
        (None, None) => Err(AuthoringFailure::Io(MISSING_SCOPE.to_owned())),
        (Some(_), None) | (None, Some(_)) => Err(AuthoringFailure::Io(
            "--org and --env must be supplied together (or omit both to use norn.json scope)"
                .to_owned(),
        )),
    }
}

pub(super) fn provenance_root(
    start: &TrustedDir,
    project: Option<&super::AppRootMatch>,
    boundary: Option<&Path>,
) -> PathBuf {
    if let Some(project) = project {
        return project.as_dir(start).display_path().to_path_buf();
    }
    boundary
        .filter(|root| root.is_absolute() && start.display_path().starts_with(root))
        .unwrap_or_else(|| start.display_path())
        .to_path_buf()
}

pub(super) fn provenance_source_path(
    display: &str,
    root: &Path,
) -> Result<String, AuthoringFailure> {
    let path = Path::new(display);
    if path.is_absolute() && root.is_absolute() {
        return Ok(lexical_relative(path, root));
    }
    let cwd = std::env::current_dir().map_err(|error| AuthoringFailure::Io(error.to_string()))?;
    Ok(lexical_relative(&cwd.join(path), &cwd.join(root)))
}

fn lexical_relative(path: &Path, root: &Path) -> String {
    let path_parts = normalized(path);
    let root_parts = normalized(root);
    let shared = path_parts
        .iter()
        .zip(root_parts.iter())
        .take_while(|(left, right)| left == right)
        .count();
    let mut relative = PathBuf::new();
    for _ in shared..root_parts.len() {
        relative.push("..");
    }
    for part in path_parts.iter().skip(shared) {
        relative.push(part.as_os_str());
    }
    display_posix_path(&relative)
}

#[cfg(test)]
mod tests {
    use norn_testkit::hegel::generators as gs;

    use crate::authoring::{CompileArgs, execute_compile};
    use serde_json::Value;
    use std::path::PathBuf;

    const TASK_V2_TS: &str = "import { Norn, T } from \"@norn/authoring/v2\"\nexport const tasks = Norn.domain({ namespace: \"tasks\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"tasks.desk\" })\nexport const desk = Norn.access(tasks, { id: \"desk\", roles: [\"member\"] })\nexport const Task = Norn.object(tasks, { name: \"Task\", implements: [\"tasks.Item\"], properties: { title: T.text({ maxBytes: 128 }) } })\n";

    fn compile_args(path: PathBuf, scope: Option<(&str, &str)>) -> CompileArgs {
        CompileArgs {
            path,
            scope: crate::authoring::CompileScope {
                org: scope.map(|(org, _)| org.to_owned()),
                env: scope.map(|(_, env)| env.to_owned()),
                ..crate::authoring::CompileScope::default()
            },
            ..CompileArgs::default()
        }
    }

    #[cfg(unix)]
    #[test]
    fn relative_project_lookup_rejects_replaced_directories() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let project = base.join("project");
        std::fs::create_dir(&project).unwrap();
        let relative = super::lexical_relative(&project, &std::env::current_dir().unwrap());
        let pinned = super::TrustedDir::open(std::path::Path::new(&relative)).unwrap();
        assert_eq!(
            pinned.project_parent(Some(&base)).unwrap().unwrap().0,
            project
        );
        std::fs::rename(&project, base.join("prior")).unwrap();
        std::fs::create_dir(&project).unwrap();
        assert!(
            pinned
                .project_parent(Some(&base))
                .unwrap_err()
                .contains("project path changed")
        );
    }

    #[test]
    fn domains_without_a_timezone_take_the_project_timezone() {
        const ZONES: [&str; 4] = ["Africa/Cairo", "America/New_York", "Asia/Tokyo", "UTC"];
        crate::test_support::assert_hegel(16, |tc| {
            let zone = gs::optional(gs::sampled_from(ZONES.to_vec()));
            let (project_zone, own_zone) = (tc.draw(&zone), tc.draw(&zone));
            let single_file = tc.draw(gs::booleans());
            let project = tempfile::tempdir()?;
            let root = std::fs::canonicalize(project.path())?;
            std::fs::create_dir(root.join("src"))?;
            let manifest = serde_json::json!({
                "sources": ["src"],
                "scope": {"orgId": "org_demo", "environmentId": "dev"},
                "timezone": project_zone,
            });
            std::fs::write(root.join("norn.json"), manifest.to_string())?;
            let source = own_zone.map_or_else(
                || TASK_V2_TS.to_owned(),
                |own| {
                    TASK_V2_TS.replace(
                        "access: \"tasks.desk\"",
                        &format!("access: \"tasks.desk\", timezone: \"{own}\""),
                    )
                },
            );
            std::fs::write(root.join("src/task.ts"), source)?;
            let target = if single_file {
                root.join("src/task.ts")
            } else {
                root
            };
            let compiled = execute_compile(&compile_args(target, None));
            assert_eq!(compiled.exit_code, 0, "{}", compiled.stderr);
            let artifacts: Vec<Value> = serde_json::from_str(&compiled.stdout)?;
            let task = artifacts
                .iter()
                .find(|artifact| artifact["artifactId"] == "tasks.Task.entity")
                .ok_or("the compiled object is missing")?;
            assert_eq!(
                task.pointer("/payload/extensions/norn.v2~11.0.0/object/timezone")
                    .and_then(Value::as_str),
                own_zone.or(project_zone)
            );
            Ok(())
        });
    }

    #[test]
    fn a_malformed_project_timezone_is_refused() {
        for timezone in [
            serde_json::json!(""),
            serde_json::json!("Africa /Cairo"),
            serde_json::json!("/Cairo"),
            serde_json::json!("Africa/"),
            serde_json::json!(2),
            serde_json::json!(["UTC"]),
        ] {
            let project = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(project.path()).unwrap();
            let manifest = serde_json::json!({
                "sources": ["src"],
                "scope": {"orgId": "org_demo", "environmentId": "dev"},
                "timezone": timezone,
            });
            std::fs::write(root.join("norn.json"), manifest.to_string()).unwrap();
            std::fs::create_dir(root.join("src")).unwrap();
            std::fs::write(root.join("src/task.ts"), TASK_V2_TS).unwrap();
            let compiled = execute_compile(&compile_args(root, None));
            assert_ne!(compiled.exit_code, 0, "{manifest}");
            assert!(
                compiled
                    .stderr
                    .contains("`timezone` must be an IANA timezone"),
                "{manifest}: {}",
                compiled.stderr
            );
        }
    }

    #[test]
    fn a_base_pack_takes_the_timezone_of_the_project_that_owns_it() {
        for (own, expected) in [(None, "Africa/Cairo"), (Some("Asia/Tokyo"), "Asia/Tokyo")] {
            let project = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(project.path()).unwrap();
            std::fs::create_dir(root.join("src")).unwrap();
            std::fs::create_dir_all(root.join(own.map_or("base", |_| "base/src"))).unwrap();
            let manifest = serde_json::json!({
                "sources": ["src"],
                "basePacks": ["base"],
                "scope": {"orgId": "org_demo", "environmentId": "dev"},
                "timezone": "Africa/Cairo",
            });
            std::fs::write(root.join("norn.json"), manifest.to_string()).unwrap();
            let task = if let Some(own) = own {
                let manifest = serde_json::json!({
                    "sources": ["src"],
                    "scope": {"orgId": "org_demo", "environmentId": "dev"},
                    "timezone": own,
                });
                std::fs::write(root.join("base/norn.json"), manifest.to_string()).unwrap();
                "base/src/task.ts"
            } else {
                "base/task.ts"
            };
            std::fs::write(root.join(task), TASK_V2_TS).unwrap();
            let source = TASK_V2_TS
                .replace("tasks", "visits")
                .replace("Task", "Visit");
            std::fs::write(root.join("src/visit.ts"), source).unwrap();
            let run = crate::run_check_args_with_boundary(
                &crate::CheckArgs::default(),
                Some(&root),
                None,
            );
            let context: Value =
                serde_json::from_str(run.context_json.as_deref().unwrap()).unwrap();
            let task = context["base"]
                .as_array()
                .unwrap()
                .iter()
                .find(|artifact| artifact["artifactId"] == "tasks.Task.entity")
                .unwrap();
            assert_eq!(
                task.pointer("/payload/extensions/norn.v2~11.0.0/object/timezone")
                    .and_then(Value::as_str),
                Some(expected)
            );
        }
    }

    #[test]
    fn compile_reads_ancestor_scope_and_emits_project_relative_source_paths() {
        crate::test_support::assert_hegel(6, |tc| {
            let dir = tc.draw(gs::from_regex("s[a-z]{2,6}").fullmatch(true));
            let file = tc.draw(gs::from_regex("t[a-z]{2,6}[.]ts").fullmatch(true));
            let org = tc.draw(gs::from_regex("org_[a-z]{3,8}").fullmatch(true));
            let env = tc.draw(gs::from_regex("[a-z]{3,8}").fullmatch(true));
            let rel = format!("{dir}/{file}");
            let (project, orphan_dir) = (tempfile::tempdir()?, tempfile::tempdir()?);
            let root = project.path();
            std::fs::create_dir_all(root.join(&dir))?;
            let manifest =
                serde_json::json!({"sources":[dir],"scope":{"orgId":org,"environmentId":env}});
            std::fs::write(root.join("norn.json"), manifest.to_string())?;
            std::fs::write(root.join(&rel), TASK_V2_TS)?;
            let absolute = std::fs::canonicalize(root.join(&rel))?;
            let inherited = execute_compile(&compile_args(absolute.clone(), None));
            let orphan_task = orphan_dir.path().join(&file);
            std::fs::copy(&absolute, &orphan_task)?;
            let orphan = execute_compile(&compile_args(orphan_task, None));
            assert_eq!(
                inherited.exit_code, 0,
                "stdout={} stderr={}",
                inherited.stdout, inherited.stderr
            );
            let artifacts: Vec<Value> = serde_json::from_str(&inherited.stdout)?;
            assert!(!artifacts.is_empty(), "no compiled artifacts");
            for artifact in &artifacts {
                let text = |pointer: &str| artifact.pointer(pointer).and_then(Value::as_str);
                assert_eq!(text("/scope/orgId"), Some(org.as_str()));
                assert_eq!(text("/scope/environmentId"), Some(env.as_str()));
                assert_eq!(text("/provenance/sourcePath"), Some(rel.as_str()));
            }
            assert!(!inherited.stdout.contains(&root.display().to_string()));
            assert_eq!(orphan.exit_code, 2, "{}", orphan.stderr);
            assert!(
                ["missing --org and --env", "norn.json"]
                    .iter()
                    .all(|n| orphan.stderr.contains(n))
            );
            Ok(())
        });
    }
}
