//! Verifies `tools/norn-ref` is a standalone workspace with zero `norn-*` dependencies.

use std::fs;
use std::path::Path;

const ALLOWED: [&str; 3] = ["serde", "serde_json", "sha2"];
const FORBIDDEN_KEYS: [&str; 5] = ["path", "git", "workspace", "registry", "registry-index"];

fn parse_quoted(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    trimmed.strip_prefix('"')?.split('"').next()
}

fn check_manifest(text: &str) {
    let mut section = String::new();
    let mut has_workspace = false;
    let mut has_root_name = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = header.trim().to_owned();
            assert!(
                !section.starts_with("patch") && !section.starts_with("replace"),
                "forbidden manifest section: [{section}]"
            );
            if section == "workspace" {
                has_workspace = true;
            }
            continue;
        }
        let Some((key, rhs)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let rhs = rhs.trim();
        if section == "package" && key == "name" {
            assert_eq!(parse_quoted(rhs), Some("norn-ref"));
            has_root_name = true;
        } else if section == "workspace" && key == "members" {
            assert_eq!(rhs, "[]", "norn-ref workspace must have no members");
        } else if section.ends_with("dependencies") {
            let pkg = rhs
                .split("package")
                .nth(1)
                .and_then(|rest| rest.split_once('='))
                .and_then(|(_, val)| parse_quoted(val))
                .unwrap_or(key);
            assert!(
                ALLOWED.contains(&pkg),
                "non-independent dependency `{key}` (`{pkg}`)"
            );
            for bad in FORBIDDEN_KEYS {
                assert!(
                    !rhs.contains(&format!("{bad} =")) && !rhs.contains(&format!("{bad}=")),
                    "forbidden dependency attribute `{bad}` on `{key}`"
                );
            }
        }
    }
    assert!(has_workspace, "tools/norn-ref must declare [workspace]");
    assert!(has_root_name, "tools/norn-ref must name package norn-ref");
}

fn check_lockfile(text: &str) {
    let mut current_name: Option<String> = None;
    let mut has_source = false;
    let mut in_deps = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line == "[[package]]" {
            if let Some(name) = current_name.take() {
                let is_root = name == "norn-ref" && !has_source;
                assert!(is_root || !name.starts_with("norn-"), "locked crate {name}");
            }
            has_source = false;
            in_deps = false;
            continue;
        }
        if in_deps {
            if line.starts_with(']') {
                in_deps = false;
            } else if let Some(dep) = parse_quoted(line) {
                let dep_name = dep.split_whitespace().next().unwrap_or("");
                assert!(!dep_name.starts_with("norn-"), "locked edge to {dep}");
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("name = ") {
            current_name = parse_quoted(rest).map(str::to_owned);
        } else if line.starts_with("source = ") {
            has_source = true;
        } else if line == "dependencies = [" {
            in_deps = true;
        }
    }
    if let Some(name) = current_name {
        let is_root = name == "norn-ref" && !has_source;
        assert!(is_root || !name.starts_with("norn-"), "locked crate {name}");
    }
}

#[test]
fn standalone_workspace_has_zero_shared_norn_dependencies() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    check_manifest(&manifest);
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("read Cargo.lock");
    check_lockfile(&lock);
}
