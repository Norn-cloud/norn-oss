use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::workspace_files::Entry;
use crate::{ScanError, Violation, violation};

mod permitted;
mod rust;
mod script;
mod typescript;

pub(crate) use permitted::ToolFile;

pub(crate) const GUARD: &str = "typed-inputs";
pub(crate) const FILES_GUARD: &str = "tool-toml-only";
const PARSERS: &str = "syn-2.0.119+oxc-0.160.0";

fn tool() -> &'static str {
    use sha2::{Digest as _, Sha256};
    static TOOL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOOL.get_or_init(|| {
        let mut hash = Sha256::new();
        for source in [
            include_str!("typed_inputs.rs"),
            include_str!("typed_inputs/rust.rs"),
            include_str!("typed_inputs/typescript.rs"),
            include_str!("typed_inputs/script.rs"),
        ] {
            hash.update(source.as_bytes());
        }
        format!("{PARSERS}+{}", hex::encode(hash.finalize()))
    })
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Target {
    Literal(String),
    Name(Vec<String>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Read {
    line: usize,
    target: Target,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Facts {
    tool: String,
    reads: Vec<Read>,
    consts: Vec<(String, Vec<String>)>,
    error: Option<String>,
}

impl Facts {
    fn failed(error: String) -> Self {
        Self {
            error: Some(error),
            ..Self::default()
        }
    }
}

pub(crate) fn data_file(value: &str) -> bool {
    Path::new(value)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("toml"))
}

pub(crate) fn first_party(path: &str) -> bool {
    !path.starts_with("vendor/")
        && !path.starts_with("third_party/")
        && !path.split('/').any(|dir| dir == "node_modules")
}

#[derive(Clone, Copy)]
enum Language {
    Rust,
    TypeScript,
    Python,
    Shell,
}

fn language(path: &str) -> Option<Language> {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("rs") => Some(Language::Rust),
        Some("ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "mts" | "cts") => {
            Some(Language::TypeScript)
        }
        Some("py") => Some(Language::Python),
        Some("sh") => Some(Language::Shell),
        _ => None,
    }
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the shared cached scanner signature"
)]
fn summarize(path: &Path, text: &str) -> Result<Facts, ScanError> {
    let facts = match path.to_str().and_then(language) {
        Some(Language::Rust) => rust::scan(text),
        Some(Language::TypeScript) => typescript::scan(path, text),
        Some(Language::Python) => script::python(text),
        Some(Language::Shell) => script::shell(text),
        None => Facts::default(),
    };
    Ok(Facts {
        tool: tool().to_owned(),
        ..facts
    })
}

fn crate_of(path: &Path) -> Option<&std::ffi::OsStr> {
    let mut parts = path.iter();
    (parts.next()? == "crates").then(|| parts.next()).flatten()
}

fn module(path: &Path) -> Option<&str> {
    let stem = path.file_stem()?.to_str()?;
    if stem == "mod" {
        path.parent()?.file_name()?.to_str()
    } else {
        Some(stem)
    }
}

fn resolve<'a>(
    facts: &'a BTreeMap<PathBuf, Facts>,
    from: &Path,
    segments: &[String],
) -> BTreeSet<&'a str> {
    let (Some(name), Some(owner)) = (segments.last(), segments.iter().rev().nth(1)) else {
        return BTreeSet::new();
    };
    let relative = matches!(owner.as_str(), "crate" | "super" | "self");
    facts
        .iter()
        .filter(|(path, _)| {
            if relative {
                crate_of(path) == crate_of(from)
            } else {
                module(path) == Some(owner.as_str())
            }
        })
        .flat_map(|(_, facts)| facts.consts.iter())
        .filter(|(constant, _)| constant == name)
        .flat_map(|(_, values)| values.iter().map(String::as_str))
        .collect()
}

pub(crate) fn check(
    root: &Path,
    entries: &[Entry],
    cache: Option<&Path>,
    jobs: Option<usize>,
) -> Result<Vec<Violation>, String> {
    let files: Vec<&str> = entries
        .iter()
        .map(|entry| entry.path.as_str())
        .filter(|path| first_party(path) && language(path).is_some())
        .filter(|path| root.join(path).is_file())
        .collect();
    let facts = crate::ci::cache::scan_listed_files(
        root,
        &files,
        cache,
        summarize,
        |facts: &Facts| facts.tool == tool(),
        tool(),
        jobs,
    )
    .map_err(|err| err.to_string())?;
    let mut findings = Vec::new();
    for (path, file) in &facts {
        let display = path.display().to_string();
        if let Some(error) = &file.error {
            findings.push(violation(
                GUARD,
                format!("{display}: cannot parse: {error}"),
            ));
        }
        for read in &file.reads {
            let targets = match &read.target {
                Target::Literal(value) => BTreeSet::from([value.as_str()]),
                Target::Name(segments) => resolve(&facts, path, segments),
            };
            for target in targets {
                if data_file(target) && !permitted::allowed(target) {
                    findings.push(violation(
                        GUARD,
                        format!(
                            "{display}:{}: reads {target}; move its data to typed code",
                            read.line
                        ),
                    ));
                }
            }
        }
    }
    Ok(findings)
}

pub(crate) fn tool_files(root: &Path, entries: &[Entry]) -> Vec<Violation> {
    entries
        .iter()
        .map(|entry| entry.path.as_str())
        .filter(|path| {
            first_party(path)
                && Path::new(path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
                && ToolFile::find(path).is_none()
                && root.join(path).is_file()
        })
        .map(|path| {
            violation(
                FILES_GUARD,
                format!("{path}: only tool-mandated TOML may exist; move this data into typed code owned by its reader"),
            )
        })
        .collect()
}

#[cfg(test)]
#[rustfmt::skip]
mod tests {
    use super::*;
    #[test]
    fn reads_are_found_through_syntax_and_bindings() {
        let assert_oracle = |path: &str, text: &str, expected: &[&str]| { assert_eq!( summarize(Path::new(path), text).unwrap_or_default().reads.into_iter().map(|read| match read.target { Target::Literal(value) => value, Target::Name(path) => path.join("::") }).collect::<Vec<_>>(), expected); };
        let rust = "const DOC: &str = \"docs/a.md\";\nfn f(root: &Path) { let path = root.join(DOC); let _ = std::fs::read_to_string(&path); let _ = include_str!(\"../b.toml\"); let _ = read(&root.join(crate::laws::MANIFEST)); let note = \"c.md\"; println!(\"{note}\"); }";
        assert_oracle("crates/a/src/lib.rs", rust, &["docs/a.md", "../b.toml", "crate::laws::MANIFEST"]);
        let ts = "import x from \"./a.md\"\nconst guide = join(root, \"docs/b.md\")\nreadFileSync(guide, \"utf8\")\nwriteFileSync(\"c.md\", x)\nawait import(`./d.toml`)";
        assert_oracle("tools/a.ts", ts, &["./a.md", "docs/b.md", "./d.toml"]);
        assert_oracle("scripts/a.py", "DOC = ROOT / \"docs/a.md\"\ntext = DOC.read_text()\nopen('b.toml').read()\nPath('c.md').write_text('x')\n", &["docs/a.md", "b.toml"]);
        assert_oracle("scripts/a.sh", "cfg=docs/a.toml\ncat \"$cfg\"\necho x.md > out.md\npython3 tool.py b.md\ncat <<EOF > c.md\nd.md\nEOF\ngrep x < e.md\n", &["docs/a.toml", "b.md", "e.md"]);
        assert!(permitted::allowed("crates/a/Cargo.toml") && permitted::allowed("skills/x/SKILL.md") && !permitted::allowed("LAWS.toml") && summarize(Path::new("a.rs"), "fn (").is_ok_and(|facts| facts.error.is_some()));
    }
}
