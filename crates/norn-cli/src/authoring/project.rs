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

pub(super) fn check_layout(
    root: &TrustedDir,
    budget: &mut InvocationBudget,
) -> Result<(), AuthoringFailure> {
    let mut findings = Vec::new();
    visit(root, Path::new(""), 0, budget, &mut findings).map_err(AuthoringFailure::Io)?;
    if findings.is_empty() {
        return Ok(());
    }
    Err(AuthoringFailure::Diagnostics(
        json!({
            "ok": false,
            "diagnostics": findings,
        })
        .to_string(),
    ))
}

fn visit(
    dir: &TrustedDir,
    relative: &Path,
    depth: usize,
    budget: &mut InvocationBudget,
    findings: &mut Vec<Value>,
) -> Result<(), String> {
    if depth > MAX_WALK_DEPTH {
        return Err(format!(
            "{}: directory nesting exceeds {MAX_WALK_DEPTH}",
            relative.display()
        ));
    }
    for_each_child_no_follow(dir, budget, &mut |name, path, entry, budget| {
        let rel = relative.join(name);
        let opened = match entry {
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
                return visit(&child, &rel, depth.saturating_add(1), budget, findings);
            }
            DirEntryKind::File(file) => file,
        };
        let file = display_posix_path(&rel);
        let lower = file.to_ascii_lowercase();
        let basename = name.to_ascii_lowercase();
        let extension = basename.rsplit_once('.').map_or("", |(_, ext)| ext);
        let mut report = |code: &str, message: &str| {
            findings
                .push(json!({"code": code, "severity": "error", "file": file, "message": message}));
        };
        if is_pipeline(&lower, &basename, extension) {
            report(
                "NORN-PROJECT-CI",
                "Remove the downstream CI pipeline. Check the project and run its scenarios with the installed Norn CLI.",
            );
        } else if matches!(extension, "jsx" | "vue" | "svelte" | "astro")
            || basename == "index.html"
        {
            report(
                "NORN-PROJECT-UI",
                "Use an admitted screen or a shared UI pack instead of a separate frontend.",
            );
        } else if matches!(
            extension,
            "js" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"
        ) || matches!(basename.as_str(), "package.json" | "norn-packs.lock.json")
        {
            budget.charge_accepted_file(&path)?;
            let content = read_opened_file_budgeted(opened, &path, budget)?;
            let ui = match basename.as_str() {
                "norn-packs.lock.json" => {
                    let _sources = crate::pack_lock::project_sources(content.as_bytes())?;
                    None
                }
                "package.json" => {
                    package_ui(&content).map_err(|error| format!("{file}: {error}"))?
                }
                _ => norn_authoring::project_ui_dependency(&basename, &content)
                    .map_err(|error| format!("{file}: {error}"))?,
            };
            if let Some(dependency) = ui {
                report(
                    "NORN-PROJECT-UI",
                    &format!("Use an admitted screen or a shared UI pack instead of {dependency}."),
                );
            }
        }
        Ok(())
    })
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

fn package_ui(content: &str) -> Result<Option<String>, serde_json::Error> {
    let doc: Value = serde_json::from_str(content)?;
    for key in [
        "dependencies",
        "devDependencies",
        "optionalDependencies",
        "peerDependencies",
    ] {
        if let Some(entries) = doc.get(key).and_then(Value::as_object) {
            for (name, version) in entries {
                if norn_authoring::is_ui_dependency(name)
                    || version
                        .as_str()
                        .is_some_and(norn_authoring::is_ui_dependency)
                {
                    return Ok(Some(name.clone()));
                }
            }
        }
    }
    Ok(None)
}
