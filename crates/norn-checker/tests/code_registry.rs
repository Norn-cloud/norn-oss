#![allow(
    clippy::expect_used,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

//! The diagnostic code registry is complete and exact.
//!
//! Codes are emitted as string literals at the emission sites (or in the
//! constants those sites use), so the check scans the crate's non-test
//! source for every dotted lower-case literal. Each one must be either a
//! registered code or an explicitly listed non-code literal (a legacy dotted
//! path or a hash domain separator), and every registered code must be
//! emitted somewhere. Neither direction can pass vacuously: a new code
//! literal fails until it is registered, and a registered code that no source
//! references fails until it is removed from the scan's reach or re-emitted.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use norn_checker::codes::{self, REGISTRY};

/// Dotted lower-case literals in checker source that are not diagnostic
/// codes. Every entry must still occur in the source, and the list must equal
/// `tests/non_code_literals.baseline.json`, which CI keeps shrink-only
/// (`norn-guard check --only baseline-shrink-only`): a new code cannot be
/// smuggled past the registry by listing it here.
const NON_CODE_LITERALS: &[&str] = &[
    "norn.quantity.evaluation.v1",
    "norn.quantity.parameters.v1",
    "payload.approval.required",
    "payload.approval.state",
    "payload.auth.kind",
    "payload.auth.name",
    "payload.auth.placement",
    "payload.auth.scopes",
    "payload.calc.fields",
    "payload.calc.kind",
    "payload.decision.inputs",
    "payload.decision.kind",
    "payload.decision.rows",
    "payload.decision.value",
    "payload.executable.boundary",
    "payload.intent.summary",
    "payload.overlay.kind",
    "payload.overlay.operations",
    "payload.review.state",
    "payload.supersedes.version",
];

/// The registry module itself only lists codes; it emits none.
const REGISTRY_FILE: &str = "codes.rs";

fn rust_files(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("source directory should be readable") {
        let path = entry.expect("directory entry should be readable").path();
        if path.is_dir() {
            rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}

/// Every dotted lower-case string literal in non-test, non-comment source,
/// with the files it occurs in.
fn dotted_source_literals() -> BTreeMap<String, BTreeSet<String>> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    let ui_src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../norn-ui-checker/src");
    rust_files(&ui_src, &mut files);
    assert_ne!(
        files.len(),
        0,
        "no checker source found under {}",
        src.display()
    );

    let literal = regex_lite::Regex::new(r#""([a-z][a-z0-9_]*(?:\.[a-z0-9_]+){2,})""#)
        .expect("literal pattern should compile");
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for file in files {
        if file.file_name().is_some_and(|name| name == REGISTRY_FILE) {
            continue;
        }
        let text = fs::read_to_string(&file).expect("source file should be readable");
        let display = file
            .strip_prefix(&src)
            .or_else(|_| file.strip_prefix(&ui_src))
            .expect("file is under checker src")
            .display()
            .to_string();
        for line in text.lines() {
            if line.starts_with("#[cfg(test)]") {
                break;
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            for capture in literal.captures_iter(line) {
                if let Some(code) = capture.get(1) {
                    found
                        .entry(code.as_str().to_owned())
                        .or_default()
                        .insert(display.clone());
                }
            }
        }
    }
    let tool = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/norn-ts");
    #[allow(
        clippy::disallowed_methods,
        reason = "test-only scan of the TypeScript CLI diagnostics; not a runtime capability"
    )]
    let output = std::process::Command::new("bun")
        .arg(tool.join("src/cli-code-registry.ts"))
        .output()
        .expect("Bun is required to validate CLI diagnostic emission sites");
    assert!(
        output.status.success(),
        "CLI emission scanner failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let codes: Vec<String> = serde_json::from_slice(&output.stdout).expect("CLI emissions JSON");
    add_tool_emissions(&mut found, codes);
    found
}

fn add_tool_emissions(found: &mut BTreeMap<String, BTreeSet<String>>, codes: Vec<String>) {
    for code in codes {
        if code.starts_with("cli.") {
            found
                .entry(code)
                .or_default()
                .insert("tools/norn-ts".to_owned());
        }
    }
}

#[test]
fn emitted_and_registered_codes_match_exactly() {
    let found = dotted_source_literals();
    let unregistered: Vec<String> = found
        .iter()
        .filter(|(literal, _)| {
            codes::lookup(literal).is_none() && !NON_CODE_LITERALS.contains(&literal.as_str())
        })
        .map(|(literal, files)| format!("{literal} ({files:?})"))
        .collect();
    assert_eq!(
        unregistered.len(),
        0,
        "dotted literals that are neither registered codes (conformance/diagnostic-codes/) nor \
         listed non-code literals:\n{}",
        unregistered.join("\n")
    );
    let unreferenced: Vec<&str> = REGISTRY
        .iter()
        .map(|entry| entry.code)
        .filter(|code| !found.contains_key(*code))
        .collect();
    assert_eq!(
        unreferenced.len(),
        0,
        "registered codes no checker source emits: {unreferenced:?}"
    );
    let stale: Vec<&&str> = NON_CODE_LITERALS
        .iter()
        .filter(|literal| !found.contains_key(**literal))
        .collect();
    assert_eq!(
        stale.len(),
        0,
        "non-code literals no longer in source: {stale:?}"
    );
    assert!(
        NON_CODE_LITERALS
            .iter()
            .all(|literal| codes::lookup(literal).is_none()),
        "a registered code is also listed as a non-code literal"
    );
}

#[test]
fn non_code_literals_match_the_shrink_only_baseline() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/non_code_literals.baseline.json");
    let baseline: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(&path).expect("non-code literal baseline should be readable"),
    )
    .expect("non-code literal baseline should be JSON");
    let baseline: BTreeSet<&str> = baseline
        .get("non_code_literals")
        .and_then(serde_json::Value::as_array)
        .expect("baseline lists non_code_literals")
        .iter()
        .map(|literal| literal.as_str().expect("baseline entries are strings"))
        .collect();
    let listed: BTreeSet<&str> = NON_CODE_LITERALS.iter().copied().collect();
    assert_eq!(
        listed.len(),
        NON_CODE_LITERALS.len(),
        "NON_CODE_LITERALS has duplicates"
    );
    let unbaselined: Vec<&&str> = listed.difference(&baseline).collect();
    assert_eq!(
        unbaselined.len(),
        0,
        "NON_CODE_LITERALS entries missing from {} (the baseline is shrink-only; register \
         new codes in conformance/diagnostic-codes/ instead): {unbaselined:?}",
        path.display()
    );
    let stale: Vec<&&str> = baseline.difference(&listed).collect();
    assert_eq!(
        stale.len(),
        0,
        "baseline entries no longer in NON_CODE_LITERALS; remove them from {}: {stale:?}",
        path.display()
    );
}

#[path = "../build.rs"]
mod registry_build;

#[test]
fn conformance_directory_matches_the_public_manifest() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("conformance/diagnostic-codes");
    let mut files: Vec<_> = fs::read_dir(path)
        .expect("code directory")
        .map(|entry| entry.expect("entry").path())
        .collect();
    files.sort();
    let mut codes: Vec<serde_json::Value> = files
        .iter()
        .map(|path| {
            serde_json::from_str(&fs::read_to_string(path).expect("code bytes")).expect("code JSON")
        })
        .collect();
    let guidance: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../conformance/diagnostic-guidance.json"))
            .expect("guidance");
    for code in &mut codes {
        let guide = guidance
            .iter()
            .find(|guide| guide.get("code") == code.get("code"))
            .expect("registered guidance");
        let fields = code.as_object_mut().expect("code object");
        for key in ["fix", "no_fix"] {
            if let Some(value) = guide.get(key) {
                fields.insert(key.to_owned(), value.clone());
            }
        }
    }
    assert_eq!(
        codes::conformance_manifest()["codes"],
        serde_json::json!(codes)
    );
}

#[test]
fn registry_is_strictly_ordered_for_binary_search() {
    assert!(
        REGISTRY
            .windows(2)
            .all(|pair| matches!(pair, [a, b] if a.code < b.code))
    );
    assert!(
        REGISTRY
            .iter()
            .all(|entry| codes::lookup(entry.code).is_some())
    );
}
