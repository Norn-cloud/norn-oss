//! Shared inventory for workspace checks that do not need a Rust syntax tree.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;

use crate::baseline_shrink::git;
use crate::production_ast::ModuleGraph;
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) struct Entry {
    pub(crate) path: String,
    pub(crate) index_mode: Option<String>,
}

pub(crate) const NON_TOML_ALLOWLIST: &str = "crates/norn-skeleton-guard/non-toml-allowlist.toml";

pub(crate) fn non_toml_paths(text: &str) -> Result<BTreeSet<String>, String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Allowlist {
        paths: BTreeSet<String>,
    }

    toml::from_str::<Allowlist>(text)
        .map(|allowlist| allowlist.paths)
        .map_err(|err| format!("{NON_TOML_ALLOWLIST}: {err}"))
}

pub(crate) fn requires_toml(path: &str) -> bool {
    let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
    let Some((stem, ext @ ("json" | "yml" | "yaml"))) = name.rsplit_once('.') else {
        return false;
    };
    if matches!(
        name,
        "package.json" | "tsconfig.json" | "biome.json" | "moon.yml"
    ) || [".schema.json", ".baseline.json", ".widget.json"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || (stem.starts_with("tsconfig.") && ext == "json")
    {
        return false;
    }
    ![
        "vendor/",
        "third_party/",
        ".github/workflows/",
        ".moon/",
        "crates/norn-builtins/src/schemas/",
        "crates/norn-checker-wasm/tests/parity/",
        "crates/norn-skeleton-guard/",
        "registry/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
        && !parent.split('/').any(|dir| {
            matches!(
                dir,
                "node_modules"
                    | "fixtures"
                    | "conformance"
                    | "traces"
                    | "corpus"
                    | "schema"
                    | "packs"
            )
        })
}

pub(crate) fn toml_first(root: &Path, entries: &[Entry]) -> Result<Vec<Violation>, String> {
    let allowed = non_toml_paths(&read(&root.join(NON_TOML_ALLOWLIST))?)?;
    let mut findings = Vec::new();
    for entry in entries {
        let path = &entry.path;
        if requires_toml(path) && !allowed.contains(path) {
            match root.join(path).symlink_metadata() {
                Ok(_) => findings.push(violation("toml-first", format!("{path}: use TOML"))),
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => return Err(format!("{path}: {err}")),
            }
        }
    }
    Ok(findings)
}

pub(crate) fn list(root: &Path) -> Result<Vec<Entry>, String> {
    let output = git(
        root,
        &[
            "ls-files",
            "--stage",
            "--others",
            "--exclude-standard",
            "-z",
        ],
    )?;
    Ok(output
        .split_terminator('\0')
        .map(|entry| {
            let staged = entry.split_once('\t').filter(|(index, _)| {
                let mut fields = index.split(' ');
                fields.next().is_some_and(|mode| {
                    mode.len() == 6 && mode.bytes().all(|byte| matches!(byte, b'0'..=b'7'))
                }) && fields.next().is_some_and(|hash| {
                    matches!(hash.len(), 40 | 64)
                        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                }) && fields
                    .next()
                    .is_some_and(|stage| matches!(stage, "0" | "1" | "2" | "3"))
                    && fields.next().is_none()
            });
            let (index_mode, path) = staged.map_or((None, entry), |(index, path)| {
                (index.split(' ').next().map(str::to_owned), path)
            });
            Entry {
                path: path.to_owned(),
                index_mode,
            }
        })
        .collect())
}

pub(crate) fn source(root: &Path, path: &str) -> Result<Option<String>, String> {
    let path = root.join(path);
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() => read(&path).map(Some),
        Ok(_) => Ok(None),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

fn lean_findings(path: &str, text: &str, findings: &mut Vec<Violation>) {
    let mut chars = text.char_indices().peekable();
    let mut nesting = 0_usize;
    let mut line = 1_usize;
    while let Some((offset, ch)) = chars.next() {
        match (ch, chars.peek().map(|(_, next)| *next)) {
            ('\n', _) => line = line.saturating_add(1),
            ('/', Some('-')) => {
                chars.next();
                nesting = nesting.saturating_add(1);
            }
            ('-', Some('/')) if nesting != 0 => {
                chars.next();
                nesting = nesting.saturating_sub(1);
            }
            _ if nesting != 0 => {}
            ('-', Some('-')) => {
                for (_, next) in chars.by_ref() {
                    if next == '\n' {
                        line = line.saturating_add(1);
                        break;
                    }
                }
            }
            ('"' | '«', _) => {
                let terminator = if ch == '"' { '"' } else { '»' };
                let mut escaped = false;
                for (_, next) in chars.by_ref() {
                    if next == '\n' {
                        line = line.saturating_add(1);
                    }
                    if next == terminator && !escaped {
                        break;
                    }
                    escaped = ch == '"' && next == '\\' && !escaped;
                }
            }
            _ if ch.is_alphabetic() || ch == '_' => {
                let mut end = offset.saturating_add(ch.len_utf8());
                while let Some((start, next)) = chars.next_if(|(_, next)| {
                    next.is_alphanumeric() || matches!(next, '_' | '\'' | '!' | '?')
                }) {
                    end = start.saturating_add(next.len_utf8());
                }
                if let Some(word @ ("sorry" | "admit" | "axiom")) = text.get(offset..end) {
                    findings.push(violation(
                        "proof-hygiene",
                        format!("{path}:{line}: Lean {word}"),
                    ));
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn proof(
    root: &Path,
    entries: &[Entry],
    graph: &ModuleGraph<'_>,
) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for file in entries {
        let path = Path::new(&file.path);
        if path.starts_with("verification")
            && !path.starts_with("verification/archive")
            && path.extension().is_some_and(|ext| ext == "lean")
            && let Some(text) = source(root, &file.path)?
        {
            lean_findings(&file.path, &text, &mut findings);
        }
    }
    for &path in graph.production_files().keys() {
        if let Some(summary) = graph.file(path) {
            findings.extend(
                summary
                    .facts
                    .proof
                    .iter()
                    .map(|hit| violation("proof-hygiene", hit.violation(path).message)),
            );
        }
    }
    Ok(findings)
}

fn forbidden_config(path: &Path) -> bool {
    path.file_name()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|name| {
            matches!(
                name,
                "wrangler.toml"
                    | "wrangler.json"
                    | "wrangler.jsonc"
                    | "Pulumi.yaml"
                    | "Pulumi.yml"
                    | "serverless.yml"
                    | "serverless.yaml"
                    | "cdk.json"
                    | "samconfig.toml"
                    | "fly.toml"
            ) || name.starts_with("sst.config.")
                || matches!(
                    path.extension().and_then(std::ffi::OsStr::to_str),
                    Some("tf" | "tfvars")
                )
        })
}

fn uncomment(line: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    let mut boundary = true;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' && quote != Some('\'') {
            escaped = true;
        } else if let Some(open) = quote {
            if ch == open {
                quote = None;
            }
        } else if matches!(ch, '\'' | '"') {
            quote = Some(ch);
        } else if ch == '#' && boundary {
            return line.get(..index).unwrap_or_default();
        }
        boundary = ch.is_whitespace();
    }
    line
}

fn deploy_command(line: &str) -> Option<&'static str> {
    let mut words = uncomment(line)
        .split(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '-' | '_' | '/'))
        .filter(|word| !word.is_empty());
    let mut previous = "";
    let mut before = "";
    for word in &mut words {
        let command = match (before, previous, word) {
            ("wrangler", "pages", "deploy") => Some("wrangler pages deploy"),
            (_, "wrangler", "deploy") => Some("wrangler deploy"),
            (_, "terraform", "apply") => Some("terraform apply"),
            (_, "pulumi", "up") => Some("pulumi up"),
            (_, "sst", "deploy") => Some("sst deploy"),
            _ => None,
        };
        if command.is_some() {
            return command;
        }
        before = previous;
        previous = word.rsplit('/').next().unwrap_or(word);
    }
    None
}

pub(crate) fn alchemy(root: &Path, entries: &[Entry]) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for file in entries {
        let path = Path::new(&file.path);
        if path.iter().any(|part| part == "node_modules") {
            continue;
        }
        if file.index_mode.is_some() && forbidden_config(path) {
            findings.push(violation(
                "alchemy-only-iac",
                format!("{}: use Alchemy infrastructure configuration", file.path),
            ));
        }
        if (path.file_name().is_some_and(|name| name == "package.json")
            || path.starts_with("scripts")
            || path.starts_with(".github/workflows"))
            && let Some(text) = source(root, &file.path)?
        {
            for (line, text) in text.lines().enumerate() {
                if let Some(command) = deploy_command(text) {
                    findings.push(violation(
                        "alchemy-only-iac",
                        format!(
                            "{}:{}: replace {command} with an Alchemy deployment",
                            file.path,
                            line.saturating_add(1)
                        ),
                    ));
                }
            }
        }
    }
    Ok(findings)
}

pub(crate) fn spec_links(root: &Path) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for manifest in [
        "registry/standards/coverage.toml",
        "registry/packs/projection.toml",
        "docs/repo-settings.toml",
        crate::laws::MANIFEST,
        "verification/ordered-fold-v1/contract.toml",
        "verification/ordered-fold-v1/partition-reads.toml",
    ] {
        let source = crate::workspace_policy::read(&root.join(manifest))?;
        let document: toml::Value =
            toml::from_str(&source).map_err(|err| format!("{manifest}: {err}"))?;
        let mut paths = std::collections::BTreeSet::new();
        spec_paths(&document, &mut paths);
        for link in paths {
            let path = Path::new(link);
            if path.as_os_str().is_empty()
                || path.components().any(|part| {
                    !matches!(
                        part,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                })
                || !root.join(path).is_file()
            {
                findings.push(violation(
                    "spec-links",
                    format!("{manifest}: missing repository file {link:?}"),
                ));
            }
        }
    }
    Ok(findings)
}

fn spec_paths<'a>(value: &'a toml::Value, paths: &mut std::collections::BTreeSet<&'a str>) {
    if let Some(table) = value.as_table() {
        for (key, value) in table {
            match key.as_str() {
                "path" => paths.extend(value.as_str()),
                "evidence" => {
                    paths.extend(value.as_str());
                    paths.extend(
                        value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(toml::Value::as_str),
                    );
                }
                _ => spec_paths(value, paths),
            }
        }
    } else if let Some(array) = value.as_array() {
        for item in array {
            spec_paths(item, paths);
        }
    }
}
