use std::collections::BTreeSet;
use std::path::Path;

use syn::visit::Visit;

use crate::ci::yaml::{self, Value};
use crate::violation;
use crate::workspace_policy::{Findings, manifest, read};

pub(crate) const MANIFEST: &str = "crates/norn-skeleton-guard/src/norn_style.rs";
pub(crate) const GUARD: &str = "norn-style";

pub const TOOLCHAIN: &str = "1.100.0";
const EDITION: &str = "2024";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TestMode {
    Deny,
}

pub(crate) const TEST_MODE: TestMode = TestMode::Deny;

const RUSTFMT: [(&str, &str); 2] = [("style_edition", "2024"), ("newline_style", "Unix")];

#[derive(Clone, Copy)]
enum Setting {
    Flag(bool),
    Text(&'static str),
}

const RELEASE: [(&str, Setting); 3] = [
    ("overflow-checks", Setting::Flag(true)),
    ("strip", Setting::Text("symbols")),
    ("lto", Setting::Text("thin")),
];

#[derive(Clone, Copy, Debug)]
enum Source {
    Lints,
    Laws,
    Budgets,
    Tests,
    Proofs,
    Documentation,
}

const SOURCES: [(Source, &str); 6] = [
    (Source::Lints, crate::lint_pin::PIN),
    (Source::Laws, crate::laws::MANIFEST),
    (Source::Budgets, crate::ci::size_budget::MANIFEST),
    (Source::Tests, crate::config::SOURCE),
    (Source::Proofs, crate::soundness_guards::VERUS_MANIFEST_PATH),
    (Source::Documentation, crate::markdown::MARKDOWN_BASELINE),
];

const TOOLCHAIN_JOBS: [(&str, &str); 3] = [
    ("core", ""),
    ("test", ""),
    ("verus", "-x86_64-unknown-linux-gnu"),
];

const WORKFLOW: &str = ".github/workflows/ci.yml";

const GUARDS: [&str; 58] = [
    "actor-link-read-boundary",
    "alchemy-only-iac",
    "ascent-no-clock",
    "baseline-shrink-only",
    "boundary-files",
    "datalog-laws",
    "dead-enum-variants",
    "default-members",
    "dev-only-import",
    "diagnostic-registry",
    "disclosure-boundary",
    "fixture-byte-budget",
    "frozen-allowlists",
    "guard-ci-profile",
    "guard-function-length",
    "guard-workspace",
    "hegel-only-properties",
    "ir-validators",
    "jiff-clock-bans",
    "laws",
    "lint-pin",
    "loc-cap",
    "machine-boundaries",
    "markdown-budget",
    "no-float-money",
    "no-hardcoded-locale-maps",
    "no-precondition-error-coercion",
    "no-stub-boundary-args",
    "no-wire-usize",
    "non-doc-comments",
    "norn-style",
    "obligations-subtype-writer-match",
    "perf-antipatterns",
    "production-constructed-variants",
    "proof-hygiene",
    "quality",
    "ratchets",
    "raw-json",
    "ring0-boundary",
    "ring0-io",
    "ring0-wasm-targets",
    "route-authz-coverage",
    "runtime-reachability",
    "rust-format",
    "script-hygiene",
    "shared-fixture-root",
    "skeleton-dependencies",
    "spec-links",
    "test-loc",
    "toml-first",
    "tool-toml-only",
    "typed-inputs",
    "tzdb-pin",
    "v2-artifact-parity",
    "v2-runtime-reachability",
    "verus-manifest",
    "zen-pin",
    "zen-provenance",
];

#[derive(Default)]
struct Contract {
    guards: BTreeSet<String>,
    test_mode: Option<String>,
}

#[derive(Default)]
struct Strings(BTreeSet<String>);

impl Visit<'_> for Strings {
    fn visit_lit_str(&mut self, lit: &syn::LitStr) {
        self.0.insert(lit.value());
    }
}

fn contract(text: &str) -> Result<Contract, String> {
    let file = syn::parse_file(text).map_err(|err| format!("{MANIFEST}: {err}"))?;
    let mut contract = Contract::default();
    for item in &file.items {
        let syn::Item::Const(item) = item else {
            continue;
        };
        if item.ident == "GUARDS" {
            let mut strings = Strings::default();
            strings.visit_expr(&item.expr);
            contract.guards = strings.0;
        } else if item.ident == "TEST_MODE"
            && let syn::Expr::Path(path) = &*item.expr
        {
            contract.test_mode = path.path.segments.last().map(|s| s.ident.to_string());
        }
    }
    Ok(contract)
}

pub(crate) fn monotonic(old: &str, current: &str) -> Findings {
    let old = contract(old)?;
    let current = contract(current)?;
    let mut findings = Vec::new();
    for guard in old.guards.difference(&current.guards) {
        findings.push(violation(
            GUARD,
            format!("{MANIFEST}: removed required guard {guard}"),
        ));
    }
    if old.test_mode.as_deref() == Some("Deny") && current.test_mode != old.test_mode {
        findings.push(violation(
            GUARD,
            format!("{MANIFEST}: weakened test enforcement"),
        ));
    }
    Ok(findings)
}

fn test_task(root: &Path) -> Result<bool, String> {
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
    Ok(root.join("tools/norn-ts/test-policy.ts").is_file()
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

fn toolchain_pins(root: &Path) -> Result<Vec<String>, String> {
    let docs = yaml_rust2::YamlLoader::load_from_str(&read(&root.join(WORKFLOW))?)
        .map_err(|err| format!("{WORKFLOW}: {err}"))?;
    let jobs = docs.first().map(|doc| &doc["jobs"]);
    Ok(TOOLCHAIN_JOBS
        .into_iter()
        .filter_map(|(job, suffix)| {
            let pinned = jobs.and_then(|jobs| jobs[job]["env"]["RUSTUP_TOOLCHAIN"].as_str());
            let expected = format!("{TOOLCHAIN}{suffix}");
            (pinned != Some(expected.as_str()))
                .then(|| format!("{WORKFLOW} jobs.{job}.env.RUSTUP_TOOLCHAIN must be {expected}"))
        })
        .collect())
}

fn release_value(setting: Setting) -> toml::Value {
    match setting {
        Setting::Flag(flag) => toml::Value::Boolean(flag),
        Setting::Text(text) => toml::Value::String(text.to_owned()),
    }
}

pub(crate) fn check(root: &Path, guards: impl Iterator<Item = &'static str>) -> Findings {
    let required: BTreeSet<_> = GUARDS.into_iter().collect();
    let actual: BTreeSet<_> = guards.collect();
    let mut findings = Vec::new();
    let mut reject =
        |detail: String| findings.push(violation(GUARD, format!("{MANIFEST}: {detail}")));
    if required.len() != GUARDS.len() {
        reject("guard inventory lists a guard twice".into());
    }
    if !test_task(root)? {
        reject("missing uncached TypeScript test audit for authoring and SDK".into());
    }
    for guard in required.difference(&actual) {
        reject(format!("missing implementation for {guard}"));
    }
    for guard in actual.difference(&required) {
        reject(format!("unlisted guard {guard}"));
    }
    for (source, path) in SOURCES {
        if !root.join(path).is_file() {
            reject(format!("missing {source:?} policy source {path}"));
        }
    }
    for pin in toolchain_pins(root)? {
        reject(pin);
    }
    let cargo = manifest(&root.join("Cargo.toml"))?;
    let edition = cargo
        .get("workspace")
        .and_then(|v| v.get("package"))
        .and_then(|v| v.get("edition"))
        .and_then(toml::Value::as_str);
    if edition != Some(EDITION) {
        reject(format!(
            "Cargo.toml workspace.package.edition must be {EDITION}"
        ));
    }
    let release = cargo.get("profile").and_then(|v| v.get("release"));
    for (key, setting) in RELEASE {
        let value = release_value(setting);
        if release.and_then(|table| table.get(key)) != Some(&value) {
            reject(format!("Cargo.toml profile.release.{key} must be {value}"));
        }
    }
    let rustfmt: toml::Table = RUSTFMT
        .into_iter()
        .map(|(key, value)| (key.to_owned(), toml::Value::String(value.to_owned())))
        .collect();
    if manifest(&root.join("rustfmt.toml"))?.as_table() != Some(&rustfmt) {
        reject("rustfmt.toml differs from the typed rustfmt settings".into());
    }
    Ok(findings)
}
