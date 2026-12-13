use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use crate::ci::yaml;
use crate::norn_style::GUARD;
use crate::violation;
use crate::workspace_files::Entry;
use crate::workspace_policy::{Findings, read};

pub(crate) const LIMITS: &str = "crates/norn-skeleton-guard/effect-exceptions.ts";
type Limits = BTreeMap<String, BTreeMap<String, u32>>;

fn limits(source: &str) -> Result<Limits, String> {
    let (_, json) = source
        .split_once("export const limits: Limits = ")
        .ok_or(LIMITS)?;
    serde_json::from_str(json).map_err(|error| format!("{LIMITS}: {error}"))
}

pub(crate) fn monotonic(old: &str, current: &str) -> Findings {
    let old = limits(old)?;
    let mut findings = Vec::new();
    for (path, rules) in limits(current)? {
        for (rule, count) in rules {
            let previous = old
                .get(&path)
                .and_then(|row| row.get(&rule))
                .copied()
                .unwrap_or_default();
            if count > previous {
                findings.push(violation(
                    GUARD,
                    format!("{path}: Effect {rule} exceptions grew from {previous} to {count}"),
                ));
            }
        }
    }
    Ok(findings)
}

#[derive(Deserialize)]
struct Project {
    #[serde(default)]
    files: BTreeSet<String>,
    #[serde(default)]
    include: Vec<String>,
    exclude: Option<Vec<String>>,
    extends: Option<String>,
    #[serde(rename = "compilerOptions")]
    options: Options,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Options {
    strict: Option<bool>,
    allow_js: Option<bool>,
    check_js: Option<bool>,
    plugins: Option<Vec<Plugin>>,
}

#[derive(Deserialize)]
struct Plugin {
    name: String,
    diagnostics: bool,
}

#[derive(Deserialize)]
struct Package {
    scripts: BTreeMap<String, String>,
}

fn project(root: &Path) -> Result<Project, String> {
    serde_json::from_str(&read(&root.join("tsconfig.json"))?).map_err(|error| error.to_string())
}

fn check_package(root: &Path, directory: &str, expected: &[&str]) -> Result<bool, String> {
    let path = root.join(directory);
    let config = project(&path)?;
    let package: Package = serde_json::from_str(&read(&path.join("package.json"))?)
        .map_err(|error| error.to_string())?;
    let task = yaml::parse(&read(&path.join("moon.yml"))?)?;
    let lint = task.get("tasks").and_then(|tasks| tasks.get("lint-effect"));
    let command = lint
        .and_then(|task| task.get("command"))
        .and_then(yaml::Value::as_str);
    let diagnostics = "bun ./node_modules/.bin/effect-language-service diagnostics --project tsconfig.json --strict --format text";
    let script = if directory == "tools/norn-ts" {
        format!(
            "{diagnostics} && {} && bun lint-effect.ts",
            diagnostics.replace("tsconfig.json", "../../tsconfig.json")
        )
    } else {
        diagnostics.to_owned()
    };
    Ok(config.include == expected
        && config.exclude.is_none()
        && config.extends.is_none()
        && config.options.strict == Some(true)
        && config.options.plugins.is_some_and(|plugins| {
            plugins
                .iter()
                .any(|plugin| plugin.name == "@effect/language-service" && plugin.diagnostics)
        })
        && package.scripts.get("lint:effect") == Some(&script)
        && command == Some("bun run lint:effect"))
}

fn excluded(path: &str) -> bool {
    [
        "fixtures/",
        "tools/norn-ts/fixtures/",
        "tools/norn-ts/corpus/",
        "tools/lint/corpus/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
        || path == "tools/norn-ts/generated/ui-sdk.ts"
        || path == "packages/norn-sdk/src/generated/norn-api.ts"
        || (Path::new(path).extension().is_some_and(|ext| ext == "mjs")
            && (path.starts_with("formal/spock/") || path.starts_with("verification/kernel-v2/")))
}

pub(crate) fn check(root: &Path, entries: &[Entry]) -> Findings {
    let mut findings = Vec::new();
    let config = project(root)?;
    if config.extends.as_deref() != Some("./tools/norn-ts/tsconfig.json")
        || config.options.plugins.is_some()
        || config.options.strict == Some(false)
        || config.options.allow_js != Some(true)
        || config.options.check_js != Some(true)
        || config.exclude.is_some()
        || !config.include.is_empty()
    {
        findings.push(violation(
            GUARD,
            "tsconfig.json must inherit strict Effect diagnostics and check JavaScript".into(),
        ));
    }
    let mut covered = config.files;
    for directory in ["tools/norn-ts", "packages/norn-sdk"] {
        let mut patterns = vec!["src/**/*.ts", "test/**/*.ts"];
        if directory == "tools/norn-ts" {
            patterns.push("templates/agent-v2/**/*.ts");
        }
        if !check_package(root, directory, &patterns)? {
            findings.push(violation(
                GUARD,
                format!("{directory}: expected strict lint:effect project and task"),
            ));
        }
        for pattern in patterns {
            let prefix = format!("{directory}/{}", pattern.trim_end_matches("**/*.ts"));
            covered.extend(
                entries
                    .iter()
                    .filter(|entry| {
                        entry.path.starts_with(&prefix)
                            && Path::new(&entry.path)
                                .extension()
                                .is_some_and(|ext| ext == "ts")
                    })
                    .map(|entry| entry.path.clone()),
            );
        }
    }
    for entry in entries {
        let path = &entry.path;
        if [".ts", ".tsx", ".mjs"]
            .iter()
            .any(|suffix| path.ends_with(suffix))
            && !excluded(path)
            && !covered.contains(path)
        {
            findings.push(violation(
                GUARD,
                format!("{path}: add to tsconfig.json files for lint:effect"),
            ));
        }
    }
    for path in limits(&read(&root.join(LIMITS))?)?.keys() {
        if !covered.contains(path) || !root.join(path).is_file() {
            findings.push(violation(
                GUARD,
                format!("{path}: remove obsolete Effect exceptions"),
            ));
        }
    }
    Ok(findings)
}
