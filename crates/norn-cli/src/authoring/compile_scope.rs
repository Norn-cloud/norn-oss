//! `norn compile` without `--pack-json`: tenant scope from `--org`/`--env`, else
//! from the enclosing `norn.json` `scope`, and `provenance.sourcePath` values
//! that never carry the host's absolute filesystem prefix.

use std::path::{Component, Path, PathBuf};

use super::fs_io::{InvocationBudget, display_posix_path};
use super::trusted_dir::{PinnedSourceTarget, TrustedDir, open_source_target_pinned};
use super::zero_ci::find_norn_app_root_from_dir;
use super::{
    AuthoringFailure, CompileArgs, CompileDirOptions, compile_directory_pinned,
    compile_single_file_pinned, read_norn_manifest_from_dir, read_norn_scope_from_dir,
    validate_non_empty_scope,
};

const MISSING_SCOPE: &str = "missing --org and --env: compiled artifacts need an explicit tenant scope; pass --org <ID> --env <ID> or add scope.{orgId,environmentId} to norn.json (for example: norn compile src --org org_demo --env dev)";

/// Compiles `args.path` with explicit or `norn.json` scope and returns the canonical artifact array.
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
    let target = open_source_target_pinned(&args.path).map_err(AuthoringFailure::Io)?;
    let start_dir = match &target {
        PinnedSourceTarget::Directory(dir) => dir,
        PinnedSourceTarget::File { parent_dir, .. } => parent_dir,
    };
    let needs_scope = args.scope.org.is_none() && args.scope.env.is_none();
    let app_root = if needs_scope {
        find_norn_app_root_from_dir(start_dir, boundary_root).map_err(AuthoringFailure::Io)?
    } else if start_dir.display_path().is_absolute() {
        find_norn_app_root_from_dir(start_dir, boundary_root)
            .ok()
            .flatten()
    } else {
        None
    };
    let root_dir = app_root
        .as_ref()
        .map_or(start_dir, |matched| matched.as_dir(start_dir));
    let provenance_root = match (&app_root, boundary_root) {
        (None, Some(boundary))
            if boundary.is_absolute() && start_dir.display_path().starts_with(boundary) =>
        {
            boundary.to_path_buf()
        }
        _ => root_dir.display_path().to_path_buf(),
    };
    let (org, env) = resolve_scope(args, app_root.is_some(), root_dir, budget)?;
    validate_non_empty_scope("--org", &org)?;
    validate_non_empty_scope("--env", &env)?;
    let opts = CompileDirOptions {
        org: &org,
        env: &env,
        forbid_unsafe_zen: args.scope.forbid_unsafe_zen,
        tool_root: args.scope.tool_root.as_deref(),
        boundary_root,
        sources: crate::authoring::CompileSourceOptions {
            allow_empty: false,
            provenance_root: Some(&provenance_root),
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

/// Explicit `--org`/`--env`, else the enclosing project's `norn.json` scope.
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

/// The `provenance.sourcePath` for a POSIX display path: relative to an absolute `root` when both are absolute.
pub(super) fn provenance_source_path(display: &str, root: Option<&Path>) -> String {
    match root {
        Some(root) if root.is_absolute() && Path::new(display).is_absolute() => {
            lexical_relative(Path::new(display), root)
        }
        _ => display.to_owned(),
    }
}

fn normalized(path: &Path) -> Vec<Component<'_>> {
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

/// `path` relative to `root` using only lexical components, as a POSIX path.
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
    use std::error::Error;
    use std::path::{Path, PathBuf};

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
            let task = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tools/norn-ts/fixtures/quickstart/task.ts");
            std::fs::copy(task, root.join(&rel))?;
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
            let first = artifacts.first().ok_or("no compiled artifacts")?;
            let text = |pointer: &str| first.pointer(pointer).and_then(Value::as_str);
            assert_eq!(text("/scope/orgId"), Some(org.as_str()));
            assert_eq!(text("/scope/environmentId"), Some(env.as_str()));
            assert_eq!(text("/provenance/sourcePath"), Some(rel.as_str()));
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
