use std::path::Path;

use crate::typed_inputs::first_party;
use crate::workspace_files::Entry;
use crate::{Violation, violation};

mod exceptions;
mod tools;

pub(crate) const GUARD: &str = "yaml-policy";
const EXCEPTIONS: &str = "yaml_policy/exceptions.rs";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Owner {
    GitHubWorkflow,
    GitHubAction,
    Moon,
}

#[derive(Clone, Copy)]
enum Place {
    Children(&'static str),
    Exact(&'static str),
    Named(&'static str, &'static str),
}

const MANDATED: [(Owner, Place); 6] = [
    (Owner::GitHubWorkflow, Place::Children(".github/workflows/")),
    (
        Owner::GitHubAction,
        Place::Named(".github/actions/", "action"),
    ),
    (Owner::Moon, Place::Exact(".moon/workspace.yml")),
    (Owner::Moon, Place::Exact(".moon/toolchains.yml")),
    (Owner::Moon, Place::Children(".moon/tasks/")),
    (Owner::Moon, Place::Named("", "moon")),
];

impl Owner {
    fn accepts(self, extension: &str) -> bool {
        match self {
            Self::GitHubWorkflow | Self::GitHubAction => matches!(extension, "yml" | "yaml"),
            Self::Moon => extension == "yml",
        }
    }
}

impl Place {
    fn holds(self, path: &str, stem: &str) -> bool {
        match self {
            Self::Children(dir) => path
                .strip_prefix(dir)
                .is_some_and(|rest| !rest.contains('/')),
            Self::Exact(file) => path == file,
            Self::Named(dir, name) => path.starts_with(dir) && stem == name,
        }
    }
}

fn extension(path: &str) -> Option<(&str, String)> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    matches!(ext.as_str(), "yml" | "yaml").then_some((stem, ext))
}

fn owner(path: &str, stem: &str, ext: &str) -> Option<Owner> {
    MANDATED
        .into_iter()
        .find(|(owner, place)| owner.accepts(ext) && place.holds(path, stem))
        .map(|(owner, _)| owner)
}

pub(crate) fn check(
    root: &Path,
    base: Option<&str>,
    cache: Option<&Path>,
    entries: &[Entry],
) -> Result<(Vec<Violation>, Option<&'static str>), String> {
    crate::baseline_shrink::frozen_lines(root, base, EXCEPTIONS)?;
    let mut findings = Vec::new();
    let mut audited = Vec::new();
    for entry in entries {
        let path = entry.path.as_str();
        let Some((stem, ext)) = extension(path) else {
            continue;
        };
        if !first_party(path)
            || !root
                .join(path)
                .symlink_metadata()
                .is_ok_and(|meta| meta.is_file())
        {
            continue;
        }
        match owner(path, stem, &ext) {
            Some(Owner::GitHubWorkflow) => audited.push(tools::Input::Workflow(path)),
            Some(Owner::GitHubAction) => audited.push(tools::Input::Action(path)),
            Some(Owner::Moon) => {}
            None => findings.push(violation(
                GUARD,
                format!("{path}: YAML only where a tool requires it; use TOML or typed code"),
            )),
        }
    }
    let (audit, skipped) = tools::audit(root, cache, &audited)?;
    let mut remaining = exceptions::FINDINGS.to_vec();
    for finding in audit {
        if let Some(pos) = remaining
            .iter()
            .position(|&(path, rule)| path == finding.path && rule == finding.rule)
        {
            remaining.swap_remove(pos);
            continue;
        }
        findings.push(violation(GUARD, finding.to_string()));
    }
    if skipped.is_none() {
        for (path, rule) in remaining {
            findings.push(violation(
                GUARD,
                format!("crates/norn-skeleton-guard/src/{EXCEPTIONS}: remove stale exception {path} {rule}"),
            ));
        }
    }
    Ok((findings, skipped))
}
