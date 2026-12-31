use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::fs_io::{DirEntryKind, MAX_WALK_DEPTH, TopLevelScan, for_each_child_no_follow};
use super::{
    AppRootMatch, AuthoringFailure, InvocationBudget, PinnedSourceTarget, TrustedDir,
    display_posix_path, find_norn_app_root_from_dir, open_source_target_pinned,
    read_opened_file_budgeted,
};

pub(super) fn start_dir(target: &PinnedSourceTarget) -> &TrustedDir {
    match target {
        PinnedSourceTarget::Directory(dir) => dir,
        PinnedSourceTarget::File { parent_dir, .. } => parent_dir,
    }
}

pub(super) fn project_root(
    start: &TrustedDir,
    boundary: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<Option<AppRootMatch>, String> {
    let Some(mut root) = find_norn_app_root_from_dir(start, boundary)? else {
        return Ok(None);
    };
    while let Some(owner) = super::installed_source_owner(root.as_dir(start), boundary, budget)? {
        root = AppRootMatch::Ancestor(owner);
    }
    Ok(Some(root))
}

pub(super) fn timezone(
    start: &TrustedDir,
    project: Option<&AppRootMatch>,
    budget: &mut InvocationBudget,
) -> Result<Option<String>, AuthoringFailure> {
    let Some(root) = project.map(|matched| matched.as_dir(start)) else {
        return Ok(None);
    };
    let Some(raw) = root
        .try_read_regular_file_rel(Path::new("norn.json"), budget)
        .map_err(AuthoringFailure::Io)?
    else {
        return Ok(None);
    };
    let display = root.display_path().join("norn.json");
    let parsed: Value = serde_json::from_str(&raw).map_err(|err| {
        AuthoringFailure::Io(format!("{}: invalid JSON: {err}", display.display()))
    })?;
    match parsed.get("timezone") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(name)) if norn_authoring::v2::is_timezone_name(name) => {
            Ok(Some(name.clone()))
        }
        Some(_) => Err(AuthoringFailure::Io(format!(
            "{}: `timezone` must be an IANA timezone such as \"Africa/Cairo\"",
            display.display()
        ))),
    }
}

pub(super) fn owning_timezone(
    start: &TrustedDir,
    boundary: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<Option<String>, AuthoringFailure> {
    let project = project_root(start, boundary, budget).map_err(AuthoringFailure::Io)?;
    timezone(start, project.as_ref(), budget)
}

pub(super) fn check_target(
    source: Option<&Path>,
    boundary: Option<&Path>,
    budget: &mut InvocationBudget,
) -> Result<(PinnedSourceTarget, Option<AppRootMatch>), AuthoringFailure> {
    let target = if let Some(path) = source {
        open_source_target_pinned(path).map_err(AuthoringFailure::Io)?
    } else {
        let cwd = match boundary {
            Some(root) => root.to_owned(),
            None => std::env::current_dir().map_err(|e| AuthoringFailure::Io(e.to_string()))?,
        };
        PinnedSourceTarget::Directory(TrustedDir::open(&cwd).map_err(AuthoringFailure::Io)?)
    };
    let start = start_dir(&target);
    let Some(root) = project_root(start, boundary, budget).map_err(AuthoringFailure::Io)? else {
        if source.is_none() {
            return Err(AuthoringFailure::Io(
                "no norn.json project found. Specify --source <PATH> or --artifacts <PATH> for standalone input".to_owned()
            ));
        }
        return Ok((target, None));
    };
    check_layout(root.as_dir(start), budget)?;
    match (source, root) {
        (None, AppRootMatch::Ancestor(dir)) => Ok((
            PinnedSourceTarget::Directory(dir),
            Some(AppRootMatch::SameAsStart),
        )),
        (_, root) => Ok((target, Some(root))),
    }
}

pub(super) fn installed_sources(
    root: &TrustedDir,
    target: &Path,
    budget: &mut InvocationBudget,
) -> Result<Vec<PathBuf>, String> {
    let dir = root.open_subdir_rel(target)?;
    let Some(raw) = dir.try_read_regular_file_rel(Path::new("norn.json"), budget)? else {
        return Ok(vec![target.to_owned()]);
    };
    let path = target.join("norn.json");
    let parsed = serde_json::from_str(&raw).map_err(|err| format!("{}: {err}", path.display()))?;
    let sources = super::declared_sources(&parsed, &path)?;
    if sources.is_empty() {
        return Err(format!(
            "{}: source-v2 pack declares no sources",
            path.display()
        ));
    }
    Ok(sources
        .into_iter()
        .map(|source| target.join(source))
        .collect())
}

pub(super) fn scan_sources(
    root: &TrustedDir,
    sources: &[PathBuf],
    budget: &mut InvocationBudget,
) -> Result<TopLevelScan, String> {
    let mut files: BTreeMap<String, super::fs_io::LoadedFile> = BTreeMap::new();
    for source in sources {
        let mut scan = root.open_subdir_rel(source)?.scan_top_level(budget)?;
        let nested = super::fs_io::read_project_source_subdirs(&scan.subdirs, budget)?;
        scan.files.extend(nested);
        for mut file in scan.files {
            file.rel_path = source.join(file.rel_path);
            match files.entry(display_posix_path(&file.rel_path)) {
                Entry::Vacant(slot) => {
                    slot.insert(file);
                }
                Entry::Occupied(slot) if slot.get().rel_path != file.rel_path => {
                    return Err(format!("ambiguous project source path {:?}", slot.key()));
                }
                Entry::Occupied(_) => {}
            }
        }
    }
    Ok(TopLevelScan {
        files: files.into_values().collect(),
        subdirs: Vec::new(),
    })
}

#[derive(Default)]
struct Layout {
    findings: Vec<Value>,
    renderers: Vec<PathBuf>,
    hosts: Vec<(String, String)>,
}

impl Layout {
    fn report(&mut self, file: &str, code: &str, message: &str) {
        self.findings
            .push(json!({"code": code, "severity": "error", "file": file, "message": message}));
    }

    fn report_stack(&mut self, file: &str, dependency: &str) {
        self.report(
            file,
            "NORN-PROJECT-STACK",
            &format!("Store records and serve requests through Norn instead of {dependency}."),
        );
    }
}

pub(super) fn check_layout(
    root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<(), AuthoringFailure> {
    let mut layout = Layout::default();
    visit(root, Path::new(""), 0, budget, &mut layout).map_err(AuthoringFailure::Io)?;
    let settled = layout.renderers.is_empty() && layout.hosts.is_empty();
    if !settled && !shared_renderer(root, budget)? {
        for (file, module) in std::mem::take(&mut layout.hosts) {
            layout.report_stack(&file, &module);
        }
        let locked = locked_sources(root, budget).map_err(AuthoringFailure::Io)?;
        for file in std::mem::take(&mut layout.renderers) {
            if !locked.iter().any(|dir| file.starts_with(dir)) {
                layout.report(
                    &display_posix_path(&file),
                    "NORN-PROJECT-UI",
                    "Use an admitted screen or a shared UI pack instead of renderer source. Only the shared renderer sets renderer to true in norn.json.",
                );
            }
        }
    }
    if layout.findings.is_empty() {
        return Ok(());
    }
    Err(AuthoringFailure::Diagnostics(
        json!({
            "ok": false,
            "diagnostics": layout.findings,
        })
        .to_string(),
    ))
}

fn shared_renderer(
    root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<bool, AuthoringFailure> {
    let (_, policy) = super::base_packs::read_manifest_check_options_from_dir(root, budget)
        .map_err(AuthoringFailure::Io)?;
    Ok(policy.renderer)
}

fn locked_sources(
    root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<Vec<PathBuf>, String> {
    match root.try_read_regular_file_rel(Path::new("norn-packs.lock.json"), budget)? {
        Some(raw) => crate::pack_lock::project_sources(raw.as_bytes()),
        None => Ok(Vec::new()),
    }
}

fn visit(
    dir: &TrustedDir,
    relative: &Path,
    depth: usize,
    budget: &mut InvocationBudget,
    layout: &mut Layout,
) -> Result<(), String> {
    if depth > MAX_WALK_DEPTH {
        return Err(format!(
            "{}: directory nesting exceeds {MAX_WALK_DEPTH}",
            relative.display()
        ));
    }
    for_each_child_no_follow(dir, budget, &mut |name, path, entry, budget| {
        let rel = relative.join(name);
        match entry {
            DirEntryKind::Dir(child) => {
                if matches!(name, ".git" | ".norn")
                    || (name == "target"
                        && child
                            .try_read_regular_file_rel(Path::new("CACHEDIR.TAG"), budget)?
                            .is_some_and(|tag| {
                                tag.lines().next()
                                    == Some("Signature: 8a477f597d28d172789f06886806bc55")
                            }))
                {
                    return Ok(());
                }
                visit(&child, &rel, depth.saturating_add(1), budget, layout)
            }
            DirEntryKind::File(file) => inspect(name, &rel, &path, file, budget, layout),
        }
    })
}

fn inspect(
    name: &str,
    rel: &Path,
    path: &Path,
    opened: std::fs::File,
    budget: &mut InvocationBudget,
    layout: &mut Layout,
) -> Result<(), String> {
    let file = display_posix_path(rel);
    let basename = name.to_ascii_lowercase();
    let extension = basename.rsplit_once('.').map_or("", |(_, ext)| ext);
    if is_pipeline(&file.to_ascii_lowercase(), &basename, extension) {
        layout.report(
            &file,
            "NORN-PROJECT-CI",
            "Remove the downstream CI pipeline. Check the project and run its scenarios with the installed Norn CLI.",
        );
    } else if is_build_file(&basename, extension) {
        layout.report(
            &file,
            "NORN-PROJECT-CI",
            "Remove the container, compiler or build file. The released Norn runtime builds and runs the project.",
        );
    } else if is_python_file(&basename, extension) {
        layout.report(
            &file,
            "NORN-PROJECT-STACK",
            "Declare the rule, import or calculation in Norn instead of a separate Python program.",
        );
    } else if matches!(
        extension,
        "jsx" | "tsx" | "vue" | "svelte" | "astro" | "html" | "htm"
    ) {
        layout.report(
            &file,
            "NORN-PROJECT-UI",
            "Use an admitted screen or a shared UI pack instead of a separate frontend.",
        );
    } else if matches!(extension, "forma" | "contract") {
        layout.renderers.push(rel.to_owned());
    } else if matches!(extension, "js" | "mjs" | "cjs" | "ts" | "mts" | "cts")
        || matches!(basename.as_str(), "package.json" | "norn-packs.lock.json")
    {
        budget.charge_accepted_file(path)?;
        let content = read_opened_file_budgeted(opened, path, budget)?;
        let found = match basename.as_str() {
            "norn-packs.lock.json" => {
                let _sources = crate::pack_lock::project_sources(content.as_bytes())?;
                return Ok(());
            }
            "package.json" => {
                let package: Value =
                    serde_json::from_str(&content).map_err(|error| format!("{file}: {error}"))?;
                if let Some(script) = package_script(&package) {
                    layout.report(
                        &file,
                        "NORN-PROJECT-CI",
                        &format!("Remove the {script} script. The released Norn runtime needs no compiler or container step."),
                    );
                }
                norn_authoring::ProjectDependencies {
                    ui: package_dependency(&package, norn_authoring::is_ui_dependency),
                    stack: package_dependency(&package, norn_authoring::is_stack_dependency),
                    host: None,
                }
            }
            _ => norn_authoring::scan_project_dependencies(&basename, &content)
                .map_err(|error| format!("{file}: {error}"))?,
        };
        report_dependencies(&file, found, layout);
    }
    Ok(())
}

fn report_dependencies(
    file: &str,
    found: norn_authoring::ProjectDependencies,
    layout: &mut Layout,
) {
    if let Some(dependency) = found.ui {
        layout.report(
            file,
            "NORN-PROJECT-UI",
            &format!("Use an admitted screen or a shared UI pack instead of {dependency}."),
        );
    }
    if let Some(dependency) = found.stack {
        layout.report_stack(file, &dependency);
    }
    if let Some(module) = found.host {
        layout.hosts.push((file.to_owned(), module));
    }
}

fn is_python_file(name: &str, extension: &str) -> bool {
    matches!(extension, "py" | "ipynb") || matches!(name, "pyproject.toml" | "requirements.txt")
}

fn is_build_file(name: &str, extension: &str) -> bool {
    let stem = name.split_once('.').map_or(name, |(stem, _)| stem);
    let document = matches!(extension, "md" | "mdx" | "txt" | "rst" | "adoc");
    (matches!(stem, "dockerfile" | "containerfile") && !document)
        || matches!(extension, "dockerfile" | "containerfile" | "rs")
        || matches!(
            name,
            "cargo.toml" | "go.mod" | "makefile" | "gnumakefile" | "justfile" | ".justfile"
        )
        || (matches!(extension, "yml" | "yaml")
            && (matches!(stem, "compose" | "taskfile") || stem.starts_with("docker-compose")))
}

fn is_pipeline(path: &str, name: &str, ext: &str) -> bool {
    if name == "jenkinsfile" {
        return true;
    }
    if !matches!(ext, "yml" | "yaml") {
        return false;
    }
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let dir = path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let within = |location: &str| {
        dir == location || dir.strip_suffix(location).is_some_and(|s| s.ends_with('/'))
    };
    matches!(
        stem,
        ".gitlab-ci"
            | "azure-pipelines"
            | ".travis"
            | "bitbucket-pipelines"
            | ".drone"
            | ".woodpecker"
    ) || within(".github/workflows")
        || within(".gitea/workflows")
        || within(".forgejo/workflows")
        || within(".woodpecker")
        || (stem == "config" && within(".circleci"))
        || (stem == "pipeline" && within(".buildkite"))
}

fn package_script(package: &Value) -> Option<&str> {
    let scripts = package.get("scripts")?.as_object()?;
    scripts
        .iter()
        .find(|(_, command)| command.as_str().is_some_and(runs_build_tool))
        .map(|(name, _)| name.as_str())
}

pub(super) fn runs_build_tool(script: &str) -> bool {
    script
        .split(['&', '|', ';', '(', ')', '`', '\n'])
        .filter_map(|command| {
            command
                .split_whitespace()
                .map(|word| word.trim_matches(['"', '\'']))
                .find(|word| !is_command_prefix(word))
        })
        .any(|word| {
            let program = word.rsplit('/').next().unwrap_or(word);
            matches!(
                program,
                "cargo" | "docker" | "docker-compose" | "podman" | "make"
            )
        })
}

fn is_command_prefix(word: &str) -> bool {
    word.starts_with('-')
        || word.contains('=')
        || matches!(
            word,
            "" | "bash" | "command" | "cross-env" | "env" | "exec" | "sh" | "sudo" | "time"
        )
}

fn package_dependency(package: &Value, matches: fn(&str) -> bool) -> Option<String> {
    [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ]
    .into_iter()
    .filter_map(|key| package.get(key)?.as_object())
    .flatten()
    .find(|(name, version)| matches(name) || version.as_str().is_some_and(matches))
    .map(|(name, _)| name.clone())
}
