use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Component, Path};

use serde::{Serialize, Serializer};

use crate::{Violation, violation};

mod coverage;
mod ordered_fold;
mod partition_reads;
mod projection;
mod repo_settings;

const SOURCE: &str = "crates/norn-skeleton-guard/src/specs";

pub(crate) struct Map<V: 'static>(&'static [(&'static str, V)]);

impl<V: Serialize> Serialize for Map<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
    }
}

#[derive(Serialize)]
#[serde(untagged)]
pub(crate) enum Param {
    Bool(bool),
    Int(u64),
    Str(&'static str),
    Ints(&'static [u64]),
    Strs(&'static [&'static str]),
    Ratio { numerator: u64, denominator: u64 },
}

#[derive(Serialize)]
pub(crate) struct Section {
    id: &'static str,
    title: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    evidence: Option<&'static [&'static str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    core_requirement_ids: Option<&'static [&'static str]>,
}

#[derive(Serialize)]
pub(crate) struct Clause {
    id: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    section: Option<&'static str>,
    description: &'static str,
    evidence: &'static [&'static str],
    #[serde(flatten)]
    params: Map<Param>,
}

fn empty<T>(items: &&[T]) -> bool {
    items.is_empty()
}

#[derive(Serialize)]
pub(crate) struct Contract {
    spec_version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    semantics_version: Option<&'static str>,
    title: &'static str,
    #[serde(rename = "section", skip_serializing_if = "empty")]
    sections: &'static [Section],
    #[serde(rename = "rule", skip_serializing_if = "empty")]
    rules: &'static [Clause],
    #[serde(rename = "invariant")]
    invariants: &'static [Clause],
}

const NAMES: [&str; 7] = [
    "laws",
    "boundaries",
    "repo-settings",
    "projection",
    "coverage",
    "ordered-fold",
    "partition-reads",
];

fn value(name: &str) -> Option<(String, Result<serde_json::Value, serde_json::Error>)> {
    let module = |file: &str| format!("{SOURCE}/{file}.rs");
    Some(match name {
        "laws" => (
            crate::laws::MANIFEST.to_owned(),
            serde_json::to_value(crate::laws::load()),
        ),
        "boundaries" => (
            crate::boundaries::SOURCE.to_owned(),
            serde_json::to_value(crate::boundaries::REGISTRY),
        ),
        "repo-settings" => (
            module("repo_settings"),
            serde_json::to_value(repo_settings::SETTINGS),
        ),
        "projection" => (
            module("projection"),
            serde_json::to_value(projection::PROJECTIONS),
        ),
        "coverage" => (module("coverage"), serde_json::to_value(coverage::COVERAGE)),
        "ordered-fold" => (
            module("ordered_fold"),
            serde_json::to_value(ordered_fold::CONTRACT),
        ),
        "partition-reads" => (
            module("partition_reads"),
            serde_json::to_value(partition_reads::PARTITION_READS),
        ),
        _ => return None,
    })
}

/// Prints one typed registry as JSON for scripts.
///
/// # Errors
///
/// Returns an error for an unknown name or when stdout cannot be written.
pub fn print(name: &str) -> Result<bool, String> {
    let (_, json) =
        value(name).ok_or_else(|| format!("unknown registry {name}; use one of {NAMES:?}"))?;
    let text = serde_json::to_string_pretty(&json.map_err(|err| err.to_string())?)
        .map_err(|err| err.to_string())?;
    writeln!(std::io::stdout().lock(), "{text}").map_err(|err| format!("output error: {err}"))?;
    Ok(true)
}

fn links<'a>(value: &'a serde_json::Value, paths: &mut BTreeSet<&'a str>) {
    match value {
        serde_json::Value::Object(table) => {
            for (key, value) in table {
                if matches!(key.as_str(), "path" | "evidence") {
                    paths.extend(value.as_str());
                    paths.extend(
                        value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(serde_json::Value::as_str),
                    );
                } else {
                    links(value, paths);
                }
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                links(item, paths);
            }
        }
        serde_json::Value::Null
        | serde_json::Value::Bool(_)
        | serde_json::Value::Number(_)
        | serde_json::Value::String(_) => {}
    }
}

pub(crate) fn spec_links(root: &Path) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for name in [
        "coverage",
        "projection",
        "repo-settings",
        "laws",
        "ordered-fold",
        "partition-reads",
    ] {
        let (source, json) = value(name).ok_or_else(|| format!("unknown registry {name}"))?;
        let json = json.map_err(|err| format!("{source}: {err}"))?;
        let mut paths = BTreeSet::new();
        links(&json, &mut paths);
        for link in paths {
            let path = Path::new(link);
            if path.as_os_str().is_empty()
                || path
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
                || !root.join(path).is_file()
            {
                findings.push(violation(
                    "spec-links",
                    format!("{source}: missing repository file {link:?}"),
                ));
            }
        }
    }
    Ok(findings)
}
