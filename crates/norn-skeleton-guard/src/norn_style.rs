//! Bind the `NornStyle` contract to the live guard registry and workspace settings.

use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;

use crate::config::{Config, TestMode};
use crate::violation;
use crate::workspace_policy::{Findings, manifest, read};

pub(crate) const MANIFEST: &str = "NORN_STYLE.toml";
pub(crate) const GUARD: &str = "norn-style";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Style {
    toolchain: String,
    edition: String,
    minimum_test_mode: TestMode,
    #[serde(default)] // The comparison base can predate the TypeScript audit.
    typescript_tests: String,
    guards: Vec<String>,
    rustfmt: toml::Table,
    release: toml::Table,
    sources: Sources,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sources {
    lints: String,
    laws: String,
    budgets: String,
    tests: String,
    proofs: String,
    documentation: String,
}

fn parse(text: &str) -> Result<Style, String> {
    let style: Style = toml::from_str(text).map_err(|err| format!("{MANIFEST}: {err}"))?;
    if style.guards.is_empty()
        || style.guards.iter().collect::<BTreeSet<_>>().len() != style.guards.len()
    {
        return Err(format!(
            "{MANIFEST}: expected a nonempty list of unique guards"
        ));
    }
    if style.minimum_test_mode == TestMode::Advisory
        || style
            .release
            .get("overflow-checks")
            .and_then(toml::Value::as_bool)
            != Some(true)
        || !["strip", "lto"]
            .iter()
            .all(|key| style.release.contains_key(*key))
        || !["style_edition", "newline_style"]
            .iter()
            .all(|key| style.rustfmt.contains_key(*key))
        || style.toolchain.is_empty()
    {
        return Err(format!(
            "{MANIFEST}: require a toolchain, formatting, checked release profile and test ratchet"
        ));
    }
    Ok(style)
}

pub(crate) fn monotonic(old: &str, current: &str) -> Findings {
    let old = parse(old)?;
    let current = parse(current)?;
    let mut findings = Vec::new();
    for guard in old.guards {
        if !current.guards.contains(&guard) {
            findings.push(violation(
                GUARD,
                format!("{MANIFEST}: removed required guard {guard}"),
            ));
        }
    }
    if old.minimum_test_mode == TestMode::Deny && current.minimum_test_mode != TestMode::Deny {
        findings.push(violation(
            GUARD,
            format!("{MANIFEST}: weakened test enforcement"),
        ));
    }
    Ok(findings)
}

fn test_task(root: &Path, script: &str) -> Result<bool, String> {
    use crate::ci::yaml::{self, Value};
    let project = yaml::parse(&read(&root.join("scripts/moon.yml"))?)?;
    let Some(tasks) = project.get("tasks") else {
        return Ok(false);
    };
    let Some(audit) = tasks.get("test-policy") else {
        return Ok(false);
    };
    let scheduled = tasks
        .get("core-checks")
        .and_then(|task| task.get("deps"))
        .is_some_and(|deps| {
            deps.items()
                .iter()
                .any(|dep| dep.as_str() == Some("~:test-policy"))
        });
    let covers = |path: &str| {
        audit.get("inputs").is_some_and(|inputs| {
            inputs
                .items()
                .iter()
                .any(|input| input.as_str() == Some(path))
        })
    };
    Ok(script == "tools/norn-ts/test-policy.ts"
        && root.join(script).is_file()
        && scheduled
        && covers("/tools/norn-ts/**/*")
        && covers("/packages/norn-sdk/**/*")
        && audit.get("command").and_then(Value::as_str) == Some("bun tools/norn-ts/test-policy.ts")
        && audit
            .get("options")
            .and_then(|opts| opts.get("cache"))
            .and_then(Value::as_str)
            == Some("false"))
}

pub(crate) fn check(
    root: &Path,
    config: &Config,
    guards: impl Iterator<Item = &'static str>,
) -> Findings {
    let style = parse(&read(&root.join(MANIFEST))?)?;
    let required: BTreeSet<_> = style.guards.iter().map(String::as_str).collect();
    let actual: BTreeSet<_> = guards.collect();
    let mut findings = Vec::new();
    let mut reject =
        |detail: String| findings.push(violation(GUARD, format!("{MANIFEST}: {detail}")));
    if !test_task(root, &style.typescript_tests)? {
        reject("missing uncached TypeScript test audit for authoring and SDK".into());
    }
    for guard in required.difference(&actual) {
        reject(format!("missing implementation for {guard}"));
    }
    for guard in actual.difference(&required) {
        reject(format!("unlisted guard {guard}"));
    }
    for (path, expected) in [
        (style.sources.lints, crate::lint_pin::PIN),
        (style.sources.laws, crate::laws::MANIFEST),
        (style.sources.budgets, crate::ci::size_budget::MANIFEST),
        (style.sources.tests, crate::config::CONFIG_FILE),
        (
            style.sources.proofs,
            crate::soundness_guards::VERUS_MANIFEST_PATH,
        ),
        (
            style.sources.documentation,
            crate::markdown::MARKDOWN_BASELINE,
        ),
    ] {
        if path != expected || !root.join(expected).is_file() {
            reject(format!(
                "expected policy source {expected}, declared {path}"
            ));
        }
    }
    let cargo = manifest(&root.join("Cargo.toml"))?;
    let edition = cargo
        .get("workspace")
        .and_then(|v| v.get("package"))
        .and_then(|v| v.get("edition"))
        .and_then(toml::Value::as_str);
    if edition != Some(style.edition.as_str()) {
        reject(format!(
            "Cargo.toml workspace.package.edition must be {}",
            style.edition
        ));
    }
    let release = cargo.get("profile").and_then(|v| v.get("release"));
    for (key, value) in style.release {
        if release.and_then(|table| table.get(key.as_str())) != Some(&value) {
            reject(format!("Cargo.toml profile.release.{key} must be {value}"));
        }
    }
    if manifest(&root.join("rustfmt.toml"))?.as_table() != Some(&style.rustfmt) {
        reject("rustfmt.toml differs from [rustfmt]".into());
    }
    if config.tests.mode != TestMode::Deny && config.tests.mode != style.minimum_test_mode {
        reject(format!(
            "norn-guard.toml tests.mode must be at least {:?}",
            style.minimum_test_mode
        ));
    }
    Ok(findings)
}
