use std::path::{Path, PathBuf};

use super::base_packs::{
    BasePackScope, merge_base_packs_into_context, read_manifest_check_options_from_dir,
};
use super::fs_io::{
    InvocationBudget, PinnedSourceTarget, TrustedDir, display_posix_path, normalized,
};
use super::{
    AuthoringFailure, CompileArgs, CompileDirOptions, ExplicitScope, compile_directory_pinned,
    compile_single_file_pinned, read_norn_manifest_from_dir, read_norn_scope_from_dir,
    validate_non_empty_scope,
};

const MISSING_SCOPE: &str = "missing --org and --env: compiled artifacts need an explicit tenant scope; pass --org <ID> --env <ID> or add scope.{orgId,environmentId} to norn.json (for example: norn compile src --org org_demo --env dev)";

pub(super) fn compile_with_project_scope(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
) -> Result<String, AuthoringFailure> {
    compile_scoped(args, boundary_root, &mut InvocationBudget::new(), true)
}

pub(super) fn compile_with_budget(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    compile_scoped(args, boundary_root, budget, false)
}

fn compile_scoped(
    args: &CompileArgs,
    boundary_root: Option<&Path>,
    budget: &mut InvocationBudget,
    resolve_manifest_base: bool,
) -> Result<String, AuthoringFailure> {
    let (target, app_root) = super::project::check_target(Some(&args.path), boundary_root, budget)?;
    let start_dir = super::project::start_dir(&target);
    let matched_root = app_root.as_ref().map(|matched| matched.as_dir(start_dir));
    let root_dir = matched_root.unwrap_or(start_dir);
    let provenance_root = provenance_root(start_dir, app_root.as_ref(), boundary_root);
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
        },
    };
    if resolve_manifest_base && let Some(root) = matched_root {
        let (mut packs, _) =
            read_manifest_check_options_from_dir(root, budget).map_err(AuthoringFailure::Io)?;
        limit_declared_bases(&target, root, &mut packs).map_err(AuthoringFailure::Io)?;
        if !packs.is_empty() {
            let context = merge_manifest_base_context(root, &packs, args, &opts, budget)?;
            let compiled = super::ts::v2::with_base_context_json(&context, || {
                compile_pinned_target(target, &opts, budget)
            })?;
            return super::base_packs::strip_shadowed_v2_interface_stubs(&compiled, &context)
                .map_err(AuthoringFailure::Io);
        }
    }
    compile_pinned_target(target, &opts, budget)
}

pub(super) fn limit_declared_bases(
    target: &PinnedSourceTarget,
    root: &TrustedDir,
    packs: &mut Vec<PathBuf>,
) -> Result<(), String> {
    if packs.is_empty() {
        return Ok(());
    }
    let path = match target {
        PinnedSourceTarget::Directory(dir) => dir.display_path(),
        PinnedSourceTarget::File { display_path, .. } => display_path.as_path(),
    };
    let path = super::fs_io::lexical_absolute(path)?;
    let parent = super::fs_io::lexical_absolute(root.display_path())?;
    if let Ok(relative) = path.strip_prefix(parent)
        && !relative.as_os_str().is_empty()
        && let Some(index) = packs.iter().position(|pack| {
            !super::base_packs::is_foundation_alias(pack)
                && (relative.starts_with(pack)
                    || matches!(target, PinnedSourceTarget::Directory(_))
                        && pack.starts_with(relative))
        })
    {
        packs.truncate(index);
    }
    Ok(())
}

fn merge_manifest_base_context(
    app_root: &TrustedDir,
    manifest_base_packs: &[PathBuf],
    args: &CompileArgs,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    let base_scope = BasePackScope {
        scope: ExplicitScope {
            org: Some(opts.org),
            env: Some(opts.env),
        },
        forbid_unsafe_zen: args.scope.forbid_unsafe_zen,
        tool_root: args.scope.tool_root.as_deref(),
        boundary_root: opts.boundary_root,
    };
    merge_base_packs_into_context(
        "{}",
        Some(app_root),
        manifest_base_packs,
        &[],
        &base_scope,
        budget,
    )
}

fn compile_pinned_target(
    target: PinnedSourceTarget,
    opts: &CompileDirOptions<'_>,
    budget: &mut InvocationBudget,
) -> Result<String, AuthoringFailure> {
    match target {
        PinnedSourceTarget::File {
            parent_dir,
            file_name,
            display_path,
            opened,
        } => {
            compile_single_file_pinned(&parent_dir, &file_name, &display_path, opened, opts, budget)
        }
        PinnedSourceTarget::Directory(dir) => {
            let manifest =
                read_norn_manifest_from_dir(&dir, budget).map_err(AuthoringFailure::Io)?;
            compile_directory_pinned(&dir, manifest.as_ref(), opts, budget)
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
    const PRODUCT_V2_TS: &str = "import { Norn, T } from \"@norn/authoring/v2\"\nexport const catalog = Norn.domain({ namespace: \"catalog\", version: \"1.0.0\", scope: [\"org\", \"environment\"], access: \"catalog.desk\" })\nexport const desk = Norn.access(catalog, { id: \"desk\", roles: [\"member\"] })\nexport const Product = Norn.object(catalog, { name: \"Product\", extends: \"canon.Item\", properties: { sku: T.text({ maxBytes: 32 }) } })\n";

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

    #[test]
    fn compiling_a_declared_base_uses_only_its_predecessors()
    -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let base = root.join("catalog");
        std::fs::create_dir(&base)?;
        let file = base.join("product.ts");
        std::fs::write(&file, PRODUCT_V2_TS)?;
        std::fs::create_dir(root.join("catalog-app"))?;
        std::fs::write(root.join("catalog-app/usage.ts"), TASK_V2_TS)?;
        for declared in ["catalog", "catalog/product.ts"] {
            let manifest = serde_json::json!({
                "sources": ["catalog-app"],
                "foundation": true,
                "basePacks": [declared, "std", "missing-later-base"],
                "scope": { "orgId": "org_demo", "environmentId": "dev" }
            });
            std::fs::write(root.join("norn.json"), manifest.to_string())?;
            for path in [&base, &file] {
                let result = execute_compile(&compile_args(path.clone(), None));
                assert_eq!(result.exit_code, 0, "{}", result.stderr);
                assert!(result.stdout.contains("catalog.Product.entity"));
                assert!(!result.stdout.contains("synthesizedStub"));
            }
        }
        let app = execute_compile(&compile_args(root.join("catalog-app"), None));
        assert_ne!(app.exit_code, 0);
        assert!(app.stderr.contains("missing-later-base"), "{}", app.stderr);
        Ok(())
    }

    #[test]
    fn compile_resolves_declared_foundation_for_directory_file_and_client()
    -> Result<(), Box<dyn std::error::Error>> {
        let project = tempfile::tempdir()?;
        let out_dir = tempfile::tempdir()?;
        let root = project.path().canonicalize()?;
        let src_file = root.join("src/product.ts");
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(&src_file, PRODUCT_V2_TS)?;
        let foundation_manifest = serde_json::json!({
            "sources": ["src"],
            "foundation": true,
            "scope": { "orgId": "org_demo", "environmentId": "dev" }
        });
        std::fs::write(root.join("norn.json"), foundation_manifest.to_string())?;

        let client_path = out_dir.path().join("norn.ts");
        let mut dir_args = compile_args(root.clone(), None);
        dir_args.client.client_out = Some(client_path.clone());
        let dir_out = execute_compile(&dir_args);
        assert_eq!(
            dir_out.exit_code, 0,
            "stdout={} stderr={}",
            dir_out.stdout, dir_out.stderr
        );

        let file_out = execute_compile(&compile_args(src_file.clone(), None));
        assert_eq!(
            file_out.exit_code, 0,
            "stdout={} stderr={}",
            file_out.stdout, file_out.stderr
        );

        let dir_artifacts: Vec<Value> = serde_json::from_str(&dir_out.stdout)?;
        let file_artifacts: Vec<Value> = serde_json::from_str(&file_out.stdout)?;
        assert_eq!(dir_artifacts, file_artifacts);
        assert!(
            dir_artifacts.iter().all(
                |artifact| artifact.get("namespace").and_then(Value::as_str) == Some("catalog")
            )
        );
        assert!(!dir_artifacts.iter().any(|artifact| {
            artifact.get("artifactId").and_then(Value::as_str) == Some("canon.Item.entity")
        }));
        let product = dir_artifacts
            .iter()
            .find(|artifact| {
                artifact.get("artifactId").and_then(Value::as_str) == Some("catalog.Product.entity")
            })
            .ok_or("missing catalog.Product.entity")?;
        assert_eq!(
            product
                .pointer("/payload/objectType/extends")
                .and_then(Value::as_str),
            Some("canon.Item")
        );
        let own_props: Vec<&str> = product
            .pointer("/payload/objectType/properties")
            .and_then(Value::as_array)
            .ok_or("missing objectType properties")?
            .iter()
            .filter_map(|prop| prop.get("id").and_then(Value::as_str))
            .collect();
        assert_eq!(own_props, ["sku"]);
        let v2_props = product
            .get("payload")
            .and_then(|payload| payload.get("extensions"))
            .and_then(|ext| ext.get(norn_authoring::v2::EXTENSION_KEY))
            .and_then(|v2| v2.pointer("/object/properties"))
            .and_then(Value::as_object)
            .ok_or("missing v2 object properties")?;
        for field in ["id", "code", "label", "sku"] {
            assert!(v2_props.contains_key(field), "missing field {field}");
        }
        let client_code = std::fs::read_to_string(&client_path)?;
        assert!(
            client_code.contains("export interface Product"),
            "{client_code}"
        );
        assert!(
            client_code.contains("readonly code: string"),
            "{client_code}"
        );
        assert!(
            client_code.contains("readonly sku: string"),
            "{client_code}"
        );

        let plain_manifest = serde_json::json!({
            "sources": ["src"],
            "scope": { "orgId": "org_demo", "environmentId": "dev" }
        });
        std::fs::write(root.join("norn.json"), plain_manifest.to_string())?;
        for target in [root, src_file] {
            let denied = execute_compile(&compile_args(target, None));
            assert_eq!(
                denied.exit_code, 1,
                "stdout={} stderr={}",
                denied.stdout, denied.stderr
            );
            assert!(
                denied.stdout.contains("NORN-V2-EXTENDS"),
                "{}",
                denied.stdout
            );
        }
        Ok(())
    }
}
