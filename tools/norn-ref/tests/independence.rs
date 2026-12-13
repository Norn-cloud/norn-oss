//! Verifies `tools/norn-ref` is a standalone workspace with zero `norn-*` dependencies.

mod finite;
use std::fs;
use std::path::Path;

const ALLOWED: [&str; 3] = ["serde", "serde_json", "sha2"];
const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some('"') if ch == '\\' => escaped = true,
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '#' => return &line[..idx],
            None => {}
        }
    }
    line
}

fn is_bare_key(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn parse_string(value: &str) -> Option<&str> {
    let s = value.trim();
    if let Some(inner) = s
        .strip_prefix('"')
        .and_then(|r| r.strip_suffix('"'))
        .filter(|inner| !inner.contains('"'))
    {
        return Some(inner);
    }
    s.strip_prefix('\'')
        .and_then(|r| r.strip_suffix('\''))
        .filter(|inner| !inner.contains('\''))
}

fn split_inline_entries(body: &str) -> Result<Vec<&str>, String> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0usize;
    let mut quote = None;
    let mut escaped = false;
    for (idx, ch) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match quote {
            Some('"') if ch == '\\' => escaped = true,
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '[' || ch == '{' => depth += 1,
            None if ch == ']' || ch == '}' => {
                depth = depth.checked_sub(1).ok_or("unbalanced inline table")?;
            }
            None if ch == ',' && depth == 0 => {
                parts.push(body[start..idx].trim());
                start = idx + 1;
            }
            None => {}
        }
    }
    if quote.is_some() || depth != 0 {
        return Err("unterminated inline table".into());
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    Ok(parts)
}

fn check_dependency_rhs(key: &str, rhs: &str) -> Result<(), String> {
    if parse_string(rhs).is_some() {
        return Ok(());
    }
    let Some(inner) = rhs.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return Err(format!("unsupported dependency spec for `{key}`"));
    };
    let entries = split_inline_entries(inner)?;
    if entries.is_empty() {
        return Err(format!("empty dependency table for `{key}`"));
    }
    let mut has_version = false;
    for entry in entries {
        let Some((attr, val)) = entry.split_once('=') else {
            return Err(format!("malformed dependency entry `{entry}` on `{key}`"));
        };
        let attr = attr.trim();
        let val = val.trim();
        if !is_bare_key(attr) {
            return Err(format!("forbidden dependency key `{attr}` on `{key}`"));
        }
        match attr {
            "version" => {
                if parse_string(val).is_none() {
                    return Err(format!("invalid version for `{key}`"));
                }
                has_version = true;
            }
            "features" => {
                if !val.starts_with('[') || !val.ends_with(']') {
                    return Err(format!("invalid features for `{key}`"));
                }
            }
            other => {
                return Err(format!(
                    "forbidden dependency attribute `{other}` on `{key}`"
                ));
            }
        }
    }
    if !has_version {
        return Err(format!(
            "dependency `{key}` must specify a registry version"
        ));
    }
    Ok(())
}

fn check_guard(text: &str) -> Result<(), String> {
    let mut section = String::new();
    let mut has_workspace = false;
    let mut has_root_name = false;
    for raw in text.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            if line.starts_with("[[") || !line.ends_with(']') {
                return Err(format!("forbidden manifest header: {line}"));
            }
            let header = line[1..line.len() - 1].trim();
            if !matches!(header, "workspace" | "package" | "dependencies") {
                return Err(format!("forbidden manifest section: [{header}]"));
            }
            section = header.to_owned();
            if section == "workspace" {
                has_workspace = true;
            }
            continue;
        }
        let Some((key, rhs)) = line.split_once('=') else {
            return Err(format!("unexpected manifest line: {line}"));
        };
        let key = key.trim();
        let rhs = rhs.trim();
        if !is_bare_key(key) {
            return Err(format!("forbidden manifest key: `{key}`"));
        }
        match section.as_str() {
            "workspace" => match key {
                "resolver" => {}
                "members" if rhs == "[]" => {}
                other => return Err(format!("forbidden [workspace] key: `{other}`")),
            },
            "package" => {
                if key == "name" {
                    if parse_string(rhs) != Some("norn-ref") {
                        return Err(format!("unexpected package name: {rhs}"));
                    }
                    has_root_name = true;
                }
            }
            "dependencies" => {
                if !ALLOWED.contains(&key) {
                    return Err(format!("non-independent dependency `{key}`"));
                }
                check_dependency_rhs(key, rhs)?;
            }
            _ => return Err(format!("key `{key}` outside allowed section")),
        }
    }
    if !has_workspace {
        return Err("tools/norn-ref must declare [workspace]".into());
    }
    if !has_root_name {
        return Err("tools/norn-ref must name package norn-ref".into());
    }
    Ok(())
}

fn flush_package(
    name: &str,
    source: Option<&str>,
    deps: &[String],
    saw_root: &mut bool,
) -> Result<(), String> {
    if name == "norn-ref" && source.is_none() {
        if *saw_root {
            return Err("duplicate root norn-ref entry in Cargo.lock".into());
        }
        *saw_root = true;
        for dep in deps {
            let dep_name = dep.split_whitespace().next().unwrap_or("");
            if !ALLOWED.contains(&dep_name) {
                return Err(format!("disallowed root dependency in lockfile: {dep}"));
            }
        }
        return Ok(());
    }
    if name.starts_with("norn-") {
        return Err(format!("locked crate {name}"));
    }
    if source != Some(CRATES_IO) {
        return Err(format!(
            "locked crate `{name}` missing crates.io source: {source:?}"
        ));
    }
    for dep in deps {
        let dep_name = dep.split_whitespace().next().unwrap_or("");
        if dep_name.starts_with("norn-") {
            return Err(format!("locked edge to {dep}"));
        }
    }
    Ok(())
}

fn check_lock(text: &str) -> Result<(), String> {
    let mut current_name: Option<String> = None;
    let mut current_source: Option<String> = None;
    let mut current_deps: Vec<String> = Vec::new();
    let mut in_deps = false;
    let mut saw_root = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line == "[[package]]" {
            if let Some(name) = current_name.take() {
                flush_package(
                    &name,
                    current_source.as_deref(),
                    &current_deps,
                    &mut saw_root,
                )?;
            }
            current_source = None;
            current_deps.clear();
            in_deps = false;
            continue;
        }
        if in_deps {
            if line.starts_with(']') {
                in_deps = false;
            } else {
                let item = line.trim_end_matches(',').trim();
                let dep = parse_string(item).ok_or_else(|| format!("bad lock dep: {line}"))?;
                current_deps.push(dep.to_owned());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("name = ") {
            current_name = parse_string(rest).map(str::to_owned);
        } else if let Some(rest) = line.strip_prefix("source = ") {
            current_source = parse_string(rest).map(str::to_owned);
        } else if line == "dependencies = [" {
            in_deps = true;
        } else if let Some(rest) = line.strip_prefix("dependencies = [") {
            let inner = rest.strip_suffix(']').ok_or("malformed inline lock deps")?;
            for item in inner.split(',') {
                let item = item.trim();
                if !item.is_empty() {
                    let dep = parse_string(item).ok_or_else(|| format!("bad lock dep: {item}"))?;
                    current_deps.push(dep.to_owned());
                }
            }
        }
    }
    if let Some(name) = current_name {
        flush_package(
            &name,
            current_source.as_deref(),
            &current_deps,
            &mut saw_root,
        )?;
    }
    if !saw_root {
        return Err("Cargo.lock missing root norn-ref package".into());
    }
    Ok(())
}

#[test]
fn standalone_workspace_has_zero_shared_norn_dependencies() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest = fs::read_to_string(root.join("Cargo.toml")).expect("read Cargo.toml");
    check_guard(&manifest).expect("Cargo.toml independence");
    let lock = fs::read_to_string(root.join("Cargo.lock")).expect("read Cargo.lock");
    check_lock(&lock).expect("Cargo.lock independence");
}

#[test]
fn manifest_guard_rejects_toml_bypasses() {
    let base = "\
[workspace]
resolver = \"3\"

[package]
name = \"norn-ref\"

[dependencies]
";
    let bad_cases = [
        format!("{base}\n[dependencies.norn-core]\npath = \"../../crates/norn-core\"\n"),
        format!("{base}\n[dev-dependencies]\nnorn-core = \"0.1\"\n"),
        format!("{base}\n[build-dependencies]\nnorn-core = \"0.1\"\n"),
        format!("{base}\n[target.'cfg(unix)'.dependencies]\nnorn-core = \"0.1\"\n"),
        format!("{base}\n[\"patch\".crates-io]\nserde = {{ path = \"../x\" }}\n"),
        format!("{base}dependencies.norn-core = \"0.1\"\n"),
        format!("{base}serde = {{ package = 'norn-core', version = \"1\" }}\n"),
        format!("{base}serde = {{ version = \"1\", path = \"../x\" }}\n"),
        format!("{base}serde = {{ version = \"1\", git = \"https://example.invalid/r\" }}\n"),
        format!("{base}serde = {{ version = \"1\", workspace = true }}\n"),
        format!("{base}serde = {{ version = \"1\", registry = \"alt\" }}\n"),
    ];
    finite::check_property(&bad_cases, |case| {
        assert!(check_guard(case).is_err(), "must reject:\n{case}");
    });
}

#[test]
fn lockfile_guard_rejects_non_registry_and_extra_root_deps() {
    finite::check_property(["extra", "norn-core", "norn-ir"], |dependency| {
        let path_dep = "\
[[package]]
name = \"norn-ref\"
version = \"0.1.0\"
dependencies = [\"serde\"]

[[package]]
name = \"serde\"
version = \"1.0.0\"
";
        assert!(check_lock(path_dep).is_err());

        let extra_root = format!(
            "\
[[package]]
name = \"norn-ref\"
version = \"0.1.0\"
dependencies = [\"serde\", \"extra\"]

[[package]]
name = \"serde\"
version = \"1.0.0\"
source = \"{CRATES_IO}\"

[[package]]
name = \"extra\"
version = \"1.0.0\"
source = \"{CRATES_IO}\"
"
        );
        assert!(check_lock(&extra_root.replace("extra", dependency)).is_err());
    });
}
