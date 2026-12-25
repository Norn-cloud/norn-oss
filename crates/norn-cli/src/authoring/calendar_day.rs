use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{AppRootMatch, InvocationBudget, TrustedDir};

const TODAY: &str = "/payload/extensions/norn.v2~11.0.0/action/systemParams/__norn_today";
const TIMEZONE: &str = "/payload/extensions/norn.v2~11.0.0/action/timezone";

pub(super) fn installed_packs(
    start: &TrustedDir,
    project: Option<&AppRootMatch>,
    budget: &mut InvocationBudget,
) -> Result<Option<Vec<PathBuf>>, String> {
    let Some(root) = project.map(|matched| matched.as_dir(start)) else {
        return Ok(None);
    };
    let installed = root
        .try_read_regular_file_rel(Path::new("norn-packs.lock.json"), budget)?
        .map(|lock| crate::pack_lock::project_sources(lock.as_bytes()))
        .transpose()?
        .unwrap_or_default();
    Ok(Some(installed))
}

pub(super) fn check(
    installed: &[PathBuf],
    timezone: Option<&str>,
    artifacts: &str,
) -> Result<(), String> {
    let artifacts: Vec<Value> = serde_json::from_str(artifacts)
        .map_err(|error| format!("invalid candidate definitions: {error}"))?;
    let (mut unset, mut fixed) = (Vec::new(), Vec::new());
    for artifact in artifacts
        .iter()
        .filter(|artifact| artifact.pointer(TODAY).is_some())
    {
        let name = artifact
            .get("artifactId")
            .and_then(Value::as_str)
            .unwrap_or("an unnamed action");
        match artifact.pointer(TIMEZONE).and_then(Value::as_str) {
            None => unset.push(name),
            own if own != timezone && is_installed(artifact, installed) => fixed.push(name),
            Some(_) => {}
        }
    }
    let mut problems = Vec::new();
    if !unset.is_empty() {
        let actions = unset.join(", ");
        problems.push(if timezone.is_none() {
            format!("these actions use today's date but no time zone is set: {actions}. Set `timezone` in norn.json, for example \"Africa/Cairo\"")
        } else {
            format!("these compiled JSON actions use today's date but name no time zone: {actions}. JSON sources do not take `timezone` from norn.json. Compile them again in a project that sets it, or use their TypeScript source")
        });
    }
    if !fixed.is_empty() {
        problems.push(format!(
            "these actions of installed packs use today's date in the pack's own time zone: {}. Set `timezone` in norn.json and remove it from the pack's `Norn.domain`",
            fixed.join(", ")
        ));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\nnorn: "))
    }
}

fn is_installed(artifact: &Value, targets: &[PathBuf]) -> bool {
    artifact
        .pointer("/provenance/sourcePath")
        .and_then(Value::as_str)
        .is_some_and(|source| {
            targets
                .iter()
                .any(|target| Path::new(source).starts_with(target))
        })
}
