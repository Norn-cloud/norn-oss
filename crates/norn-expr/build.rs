//! Bind fuel evidence to the complete checker/evaluator implementation.
#![allow(clippy::print_stdout, reason = "Cargo build protocol")]

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

include!("build_support.rs");

fn collect_sources(
    root: &Path,
    manifest: &Path,
    rel: &Path,
    entries: &mut Vec<(String, String)>,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed={}", rel.display());
    let full = manifest.join(rel);
    if full.is_dir() {
        let mut dir_entries = fs::read_dir(&full)?.collect::<Result<Vec<_>, _>>()?;
        dir_entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in dir_entries {
            collect_sources(root, manifest, &rel.join(entry.file_name()), entries)?;
        }
    } else if full.extension().is_some_and(|extension| extension == "rs")
        || full.file_name().is_some_and(|name| name == "Cargo.toml")
    {
        let canonical = full.canonicalize()?;
        let name = canonical
            .strip_prefix(root)?
            .iter()
            .map(|component| component.to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let contents = normalize_source(&fs::read_to_string(&canonical)?);
        entries.push((name, contents));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let root = manifest.join("../..").canonicalize()?;
    let mut entries = Vec::new();
    for rel in [
        "src",
        "build.rs",
        "build_support.rs",
        "Cargo.toml",
        "../norn-core/src",
        "../norn-core/Cargo.toml",
        "../norn-ir/src",
        "../norn-ir/Cargo.toml",
        "../norn-canonical/src",
        "../norn-canonical/Cargo.toml",
    ] {
        collect_sources(&root, &manifest, Path::new(rel), &mut entries)?;
    }
    let digest = norn_canonical::domain_hash_hex(b"norn.expression-fuel/1\0", &entries)?;
    let mut output = String::new();
    writeln!(
        output,
        "/// Content identity of the cost-bearing checker and evaluator sources."
    )?;
    writeln!(output, "pub const FUEL_SEMANTICS: &str = {digest:?};")?;
    fs::write(
        PathBuf::from(std::env::var("OUT_DIR")?).join("fuel_semantics.rs"),
        output,
    )?;
    Ok(())
}
