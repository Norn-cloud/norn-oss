use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;

use crate::workspace_files::Entry;
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) const GUARD: &str = "tsrs-only";
pub(crate) const EFFECT_PLUGIN: &str = "@effect/language-service";
const PACKAGES: [&str; 9] = [
    "typescript",
    "@typescript/native",
    "@typescript/native-preview",
    "@effect/language-service",
    "oxlint-tsgolint",
    "vue-tsc",
    "tsc-alias",
    "ts-node",
    "fork-ts-checker-webpack-plugin",
];
const SCOPES: [&str; 3] = ["@typescript/", "@oxlint-tsgolint/", "@biomejs/"];
const CONFIGS: [&str; 3] = ["biome.json", "biome.jsonc", "eslint.config."];
const COMMANDS: [&str; 8] = [
    "tsc",
    "tsgo",
    "vue-tsc",
    "tsserver",
    "tsgolint",
    "effect-language-service",
    "biome",
    "eslint",
];
const KINDS: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "peerDependencies",
    "optionalDependencies",
];

fn banned(name: &str) -> bool {
    PACKAGES.contains(&name) || SCOPES.iter().any(|scope| name.starts_with(scope))
}

fn first_party(path: &str) -> bool {
    crate::typed_inputs::first_party(path) && !path.starts_with("fixtures/")
}

fn invocation(text: &str) -> Option<(usize, &'static str)> {
    text.lines().enumerate().find_map(|(index, line)| {
        let code = line.split_once(" #").map_or(line, |(code, _)| code);
        if code.trim_start().starts_with('#') {
            return None;
        }
        code.split(|ch: char| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    ';' | '&' | '|' | '(' | ')' | '"' | '\'' | '$' | '{' | '}' | '=' | ','
                )
        })
        .filter_map(|token| token.rsplit('/').next())
        .find_map(|name| COMMANDS.iter().find(|command| **command == name).copied())
        .map(|command| (index.saturating_add(1), command))
    })
}

fn command_file(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "moon.yml"
        || path.starts_with(".moon/")
        || path.starts_with(".github/workflows/")
        || path.starts_with("scripts/githooks/")
        || path.starts_with("scripts/dev/")
        || Path::new(path).extension().is_some_and(|ext| ext == "sh")
}

fn jsonc(text: &str) -> Result<Value, serde_json::Error> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in chars.iter().enumerate() {
        if quoted {
            quoted = escaped || *ch != '"';
            escaped = !escaped && *ch == '\\';
        } else if *ch == '"' {
            quoted = true;
        } else if *ch == ','
            && chars
                .get(index.saturating_add(1)..)
                .unwrap_or_default()
                .iter()
                .find(|next| !next.is_whitespace())
                .is_some_and(|next| matches!(next, '}' | ']'))
        {
            continue;
        }
        out.push(*ch);
    }
    serde_json::from_str(&out)
}

fn manifest(path: &str, text: &str, findings: &mut Vec<Violation>) -> Result<(), String> {
    let json: Value = serde_json::from_str(text).map_err(|err| format!("{path}: {err}"))?;
    for kind in KINDS {
        let names = json
            .get(kind)
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|deps| deps.keys());
        for name in names.filter(|name| banned(name)) {
            findings.push(violation(
                GUARD,
                format!("{path}: {kind}.{name} is a non-tsrs type checker"),
            ));
        }
    }
    let scripts = json
        .get("scripts")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    for (name, script) in scripts {
        if let Some((_, command)) = script.as_str().and_then(invocation) {
            findings.push(violation(
                GUARD,
                format!("{path}: script {name} runs {command}; norn-gate runs tsrs and oxlint"),
            ));
        }
    }
    Ok(())
}

fn tsconfig(path: &str, text: &str, findings: &mut Vec<Violation>) -> Result<(), String> {
    let json = jsonc(text).map_err(|err| format!("{path}: {err}"))?;
    let gated = super::PROJECTS
        .iter()
        .any(|dir| path == format!("{dir}/tsconfig.json"));
    let plugins = json
        .pointer("/compilerOptions/plugins")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    for plugin in plugins {
        if plugin.get("name").and_then(Value::as_str) == Some(EFFECT_PLUGIN) && !gated {
            findings.push(violation(
                GUARD,
                format!(
                    "{path}: Effect diagnostics run only through effect-tsgo tsrs in {:?}",
                    super::PROJECTS
                ),
            ));
        }
    }
    Ok(())
}

fn package_name(spec: &str) -> &str {
    spec.char_indices()
        .skip(1)
        .find(|(_, ch)| *ch == '@')
        .and_then(|(at, _)| spec.get(..at))
        .unwrap_or(spec)
}

fn lockfile(path: &str, text: &str, findings: &mut Vec<Violation>) -> Result<(), String> {
    let json = jsonc(text).map_err(|err| format!("{path}: {err}"))?;
    let packages = json
        .get("packages")
        .and_then(Value::as_object)
        .into_iter()
        .flatten();
    let mut resolved = BTreeSet::new();
    let mut peers: BTreeSet<(String, String)> = BTreeSet::new();
    for entry in packages.filter_map(|(_, entry)| entry.as_array()) {
        let name =
            package_name(entry.first().and_then(Value::as_str).unwrap_or_default()).to_owned();
        let meta = entry.iter().find_map(Value::as_object);
        let declared = meta
            .and_then(|meta| meta.get("peerDependencies"))
            .and_then(Value::as_object)
            .into_iter()
            .flatten();
        peers.extend(declared.map(|(peer, _)| (name.clone(), peer.clone())));
        resolved.insert(name);
    }
    let allowed: BTreeSet<(&str, &str)> = super::backlog::PEERS
        .iter()
        .filter(|(lock, _, _)| *lock == path)
        .map(|(_, name, via)| (*name, *via))
        .filter(|(name, via)| {
            resolved.contains(*via) && peers.contains(&((*via).to_owned(), (*name).to_owned()))
        })
        .collect();
    for name in resolved.iter().filter(|name| banned(name)) {
        if !allowed.iter().any(|(peer, _)| peer == name) {
            findings.push(violation(
                GUARD,
                format!("{path}: resolves non-tsrs type checker {name}"),
            ));
        }
    }
    for (lock, name, via) in super::backlog::PEERS {
        if *lock == path && !(resolved.contains(*name) && allowed.contains(&(*name, *via))) {
            findings.push(violation(
                GUARD,
                format!(
                    "{path}: remove the {name} peer of {via} from PEERS in typescript/backlog.rs"
                ),
            ));
        }
    }
    Ok(())
}

pub(crate) fn check(root: &Path, entries: &[Entry]) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    let paths: BTreeSet<&str> = entries
        .iter()
        .map(|entry| entry.path.as_str())
        .filter(|path| first_party(path))
        .collect();
    for path in paths {
        let name = path.rsplit('/').next().unwrap_or(path);
        let is_tsconfig = name.starts_with("tsconfig")
            && Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        if CONFIGS.iter().any(|config| name.starts_with(config)) || name.starts_with(".eslintrc") {
            findings.push(violation(
                GUARD,
                format!("{path}: second linter config; oxlint is the only linter"),
            ));
            continue;
        }
        if !matches!(name, "package.json" | "bun.lock") && !is_tsconfig && !command_file(path) {
            continue;
        }
        let Some(text) = crate::workspace_files::source(root, path)? else {
            continue;
        };
        if name == "package.json" {
            manifest(path, &text, &mut findings)?;
        } else if name == "bun.lock" {
            lockfile(path, &text, &mut findings)?;
        } else if is_tsconfig {
            tsconfig(path, &text, &mut findings)?;
        } else if let Some((line, command)) = invocation(&text) {
            findings.push(violation(
                GUARD,
                format!("{path}:{line}: runs {command}; norn-gate runs tsrs and oxlint"),
            ));
        }
    }
    for (lock, _, _) in super::backlog::PEERS {
        if read(&root.join(lock)).is_err() {
            findings.push(violation(
                GUARD,
                format!("{lock}: remove its PEERS entries from typescript/backlog.rs"),
            ));
        }
    }
    Ok(findings)
}
