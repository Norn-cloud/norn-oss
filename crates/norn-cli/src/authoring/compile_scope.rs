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
    let mut budget = InvocationBudget::new();
    let target = open_source_target_pinned(&args.path).map_err(AuthoringFailure::Io)?;
    let start_dir = match &target {
        PinnedSourceTarget::Directory(dir) => dir,
        PinnedSourceTarget::File { parent_dir, .. } => parent_dir,
    };
    // The enclosing project is needed for its scope, or to make absolute
    // source paths project-relative; explicit relative compiles never walk up.
    let needs_scope = args.org.is_none() && args.env.is_none();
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
    // Without a project, a confining workspace (MCP) is the natural root.
    let provenance_root = match (&app_root, boundary_root) {
        (None, Some(boundary))
            if boundary.is_absolute() && start_dir.display_path().starts_with(boundary) =>
        {
            boundary.to_path_buf()
        }
        _ => root_dir.display_path().to_path_buf(),
    };
    let (org, env) = resolve_scope(args, app_root.is_some(), root_dir, &mut budget)?;
    validate_non_empty_scope("--org", &org)?;
    validate_non_empty_scope("--env", &env)?;
    let opts = CompileDirOptions {
        org: &org,
        env: &env,
        forbid_unsafe_zen: args.forbid_unsafe_zen,
        tool_root: args.tool_root.as_deref(),
        boundary_root,
        allow_empty: false,
        provenance_root: Some(&provenance_root),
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
            &mut budget,
        ),
        PinnedSourceTarget::Directory(dir) => {
            let manifest =
                read_norn_manifest_from_dir(&dir, &mut budget).map_err(AuthoringFailure::Io)?;
            compile_directory_pinned(&dir, manifest.as_ref(), &opts, &mut budget)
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
    match (args.org.as_deref(), args.env.as_deref()) {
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
    use super::{lexical_relative, provenance_source_path};
    use crate::authoring::{CompileArgs, execute_compile};
    use serde_json::Value;
    use std::error::Error;
    use std::path::{Path, PathBuf};

    fn compile_args(path: PathBuf, scope: Option<(&str, &str)>) -> CompileArgs {
        CompileArgs {
            path,
            org: scope.map(|(org, _)| org.to_owned()),
            env: scope.map(|(_, env)| env.to_owned()),
            forbid_unsafe_zen: false,
            out: None,
            tool_root: None,
            pack_json: false,
            registry: None,
            root: None,
            source_path: None,
            modules: None,
            allow_empty: false,
            max_expansion_work: None,
        }
    }

    #[test]
    fn compile_reads_ancestor_scope_and_emits_project_relative_source_paths()
    -> Result<(), Box<dyn Error>> {
        let root = std::env::temp_dir().join(format!("norn-compile-scope-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(
            root.join("norn.json"),
            r#"{"sources":["src"],"scope":{"orgId":"org_scope","environmentId":"stage"}}"#,
        )?;
        let task = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/norn-ts/fixtures/quickstart/task.ts");
        std::fs::copy(task, root.join("src/task.ts"))?;
        let absolute = std::fs::canonicalize(root.join("src/task.ts"))?;
        let inherited = execute_compile(&compile_args(absolute.clone(), None));
        let orphan_dir =
            std::env::temp_dir().join(format!("norn-compile-orphan-{}", std::process::id()));
        let _stale_orphan = std::fs::remove_dir_all(&orphan_dir);
        std::fs::create_dir_all(&orphan_dir)?;
        std::fs::copy(&absolute, orphan_dir.join("task.ts"))?;
        let orphan = execute_compile(&compile_args(orphan_dir.join("task.ts"), None));
        let _cleaned = std::fs::remove_dir_all(&root);
        let _cleaned_orphan = std::fs::remove_dir_all(&orphan_dir);
        assert_eq!(
            inherited.exit_code, 0,
            "stdout={} stderr={}",
            inherited.stdout, inherited.stderr
        );
        let artifacts: Vec<Value> = serde_json::from_str(&inherited.stdout)?;
        let first = artifacts.first().ok_or("no compiled artifacts")?;
        assert_eq!(
            first.pointer("/scope/orgId").and_then(Value::as_str),
            Some("org_scope")
        );
        assert_eq!(
            first
                .pointer("/provenance/sourcePath")
                .and_then(Value::as_str),
            Some("src/task.ts")
        );
        assert!(!inherited.stdout.contains(&root.display().to_string()));
        assert_eq!(orphan.exit_code, 2, "{}", orphan.stderr);
        assert!(
            orphan.stderr.contains("missing --org and --env")
                && orphan.stderr.contains("norn.json"),
            "{}",
            orphan.stderr
        );
        Ok(())
    }

    #[test]
    fn absolute_source_paths_become_root_relative() {
        assert_eq!(
            lexical_relative(Path::new("/w/app/src/task.ts"), Path::new("/w/app")),
            "src/task.ts"
        );
        assert_eq!(
            lexical_relative(Path::new("/w/shared/x.ts"), Path::new("/w/app/./src/..")),
            "../shared/x.ts"
        );
    }

    #[test]
    fn only_absolute_paths_under_an_absolute_root_are_relativized() {
        let root = Some(Path::new("/w/app"));
        assert_eq!(provenance_source_path("/w/app/src/a.ts", root), "src/a.ts");
        assert_eq!(provenance_source_path("src/b.ts", root), "src/b.ts");
        assert_eq!(
            provenance_source_path("/w/app/src/a.ts", Some(Path::new("app"))),
            "/w/app/src/a.ts"
        );
        assert_eq!(
            provenance_source_path("/w/app/src/a.ts", None),
            "/w/app/src/a.ts"
        );
    }

    /// Compiles absolute `src/<name>` (copied from `fixture`, edited by `edit`) in a scoped project.
    fn compile_absolute_in_project(
        label: &str,
        fixture: &Path,
        name: &str,
        edit: impl Fn(String) -> String,
    ) -> Result<(PathBuf, crate::authoring::CommandOutput), Box<dyn Error>> {
        let root =
            std::env::temp_dir().join(format!("norn-compile-{label}-{}", std::process::id()));
        let _stale = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(
            root.join("norn.json"),
            r#"{"sources":["src"],"scope":{"orgId":"org_scope","environmentId":"stage"}}"#,
        )?;
        std::fs::write(
            root.join("src").join(name),
            edit(std::fs::read_to_string(fixture)?),
        )?;
        let absolute = std::fs::canonicalize(root.join("src").join(name))?;
        let canonical_root = std::fs::canonicalize(&root)?;
        let output = execute_compile(&compile_args(absolute, None));
        let _cleaned = std::fs::remove_dir_all(&root);
        Ok((canonical_root, output))
    }

    #[test]
    fn absolute_typescript_law_payload_source_path_is_project_relative()
    -> Result<(), Box<dyn Error>> {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tools/norn-ts/fixtures/decisions/governed-create.source.ts");
        let (root, out) =
            compile_absolute_in_project("ts-law", &fixture, "invoice.ts", |text| text)?;
        assert_eq!(
            out.exit_code, 0,
            "stdout={} stderr={}",
            out.stdout, out.stderr
        );
        assert!(
            out.stdout.contains("\"sourcePath\":\"src/invoice.ts\""),
            "{}",
            out.stdout
        );
        assert!(
            !out.stdout.contains(&root.display().to_string()),
            "{}",
            out.stdout
        );
        Ok(())
    }

    #[test]
    fn absolute_python_with_law_and_large_u64_compiles_with_relative_paths()
    -> Result<(), Box<dyn Error>> {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/norn-py/examples/hr_pilot.py");
        let (root, out) = compile_absolute_in_project("py-law", &fixture, "hr.py", |text| {
            text.replace("mask_last_n(4)", "mask_last_n(18446744073709551615)")
        })?;
        assert_eq!(
            out.exit_code, 0,
            "stdout={} stderr={}",
            out.stdout, out.stderr
        );
        assert!(
            out.stdout.contains("18446744073709551615"),
            "{}",
            out.stdout
        );
        assert!(
            out.stdout.contains("\"sourcePath\":\"src/hr.py\""),
            "{}",
            out.stdout
        );
        assert!(
            !out.stdout.contains(&root.display().to_string()),
            "{}",
            out.stdout
        );
        Ok(())
    }
}
