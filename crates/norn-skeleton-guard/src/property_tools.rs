use std::path::Path;

use crate::workspace_files::{Entry, source};
use crate::{Violation, violation};

pub(crate) const GUARD: &str = "hegel-only-properties";

const BANNED: [&str; 3] = ["proptest", "proptest-state-machine", "quickcheck"];
const TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

fn scan(path: &str, scope: &str, table: &toml::Table, out: &mut Vec<Violation>) {
    for kind in TABLES {
        let Some(deps) = table.get(kind).and_then(toml::Value::as_table) else {
            continue;
        };
        for (name, spec) in deps {
            let package = spec
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(name);
            if BANNED.contains(&package) {
                out.push(violation(
                    GUARD,
                    format!("{path}: {scope}{kind}.{name} depends on {package}; use hegel"),
                ));
            }
        }
    }
}

pub(crate) fn check(root: &Path, files: &[Entry]) -> Result<Vec<Violation>, String> {
    let mut out = Vec::new();
    for entry in files {
        let path = entry.path.as_str();
        if path.rsplit('/').next() != Some("Cargo.toml") {
            continue;
        }
        let Some(text) = source(root, path)? else {
            continue;
        };
        let manifest: toml::Table =
            toml::from_str(&text).map_err(|err| format!("{path}: {err}"))?;
        scan(path, "", &manifest, &mut out);
        if let Some(workspace) = manifest.get("workspace").and_then(toml::Value::as_table) {
            scan(path, "workspace.", workspace, &mut out);
        }
        for (target, table) in manifest
            .get("target")
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
        {
            if let Some(table) = table.as_table() {
                scan(path, &format!("target.{target}."), table, &mut out);
            }
        }
    }
    Ok(out)
}
