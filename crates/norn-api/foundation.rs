use std::fs;
use std::path::{Path, PathBuf};

const FOUNDATION_PACK_PATHS: &[&str] = &[
    "registry/core",
    "registry/packs/quantity-units",
    "registry/packs/rea",
    "registry/packs/org",
    "registry/packs/place",
    "registry/packs/time",
    "registry/packs/data",
    "registry/packs/goals",
    "registry/packs/governance",
    "registry/packs/agreements",
    "registry/packs/canon",
    "registry/packs/analytics",
    "registry/packs/sources",
];

const FOUNDATION_EXTRA_ARTIFACTS: &[&str] =
    &["registry/privacy/artifacts/privacy.markings.entity.json"];

fn append_minified_json(src: &str, out: &mut Vec<u8>) {
    let mut in_string = false;
    let mut escaped = false;
    for &byte in src.as_bytes() {
        if in_string {
            out.push(byte);
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
        } else if !matches!(byte, b' ' | b'\n' | b'\r' | b'\t') {
            if byte == b'"' {
                in_string = true;
            }
            out.push(byte);
        }
    }
}

fn append_artifact_file(
    file: &Path,
    bundle: &mut Vec<u8>,
    count: &mut usize,
) -> Result<(), String> {
    println!("cargo:rerun-if-changed={}", file.display());
    let raw = fs::read_to_string(file).map_err(|err| format!("{}: {err}", file.display()))?;
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return Err(format!(
            "{}: expected a JSON artifact envelope object",
            file.display()
        ));
    }
    if *count > 0 {
        bundle.push(b',');
    }
    append_minified_json(trimmed, bundle);
    *count = count.saturating_add(1);
    Ok(())
}

pub(super) fn pack_relocations() {
    let is = |name: &str, wanted: &str| std::env::var(name).is_ok_and(|value| value == wanted);
    if is("PROFILE", "release") && is("TARGET", "x86_64-unknown-linux-gnu") {
        println!("cargo:rustc-link-arg-bins=-Wl,-z,pack-relative-relocs");
    }
}

pub(super) fn write_bundle(
    filename: &str,
    encode: impl FnOnce(Vec<u8>) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../norn-api/foundation.rs");
    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR")
            .map_err(|err| format!("missing CARGO_MANIFEST_DIR: {err}"))?,
    );
    let repo_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| "unable to resolve workspace root from CARGO_MANIFEST_DIR".to_owned())?;
    let catalog_path = repo_root.join("registry/catalog.json");
    println!("cargo:rerun-if-changed={}", catalog_path.display());
    let catalog_text = fs::read_to_string(&catalog_path)
        .map_err(|err| format!("{}: {err}", catalog_path.display()))?;
    for pack_rel in FOUNDATION_PACK_PATHS {
        let needle = format!("\"path\": \"{pack_rel}\"");
        if !catalog_text.contains(&needle) {
            return Err(format!(
                "foundation pack `{pack_rel}` is missing from {}",
                catalog_path.display()
            ));
        }
    }

    let mut bundle = vec![b'['];
    let mut count = 0_usize;
    for pack_rel in FOUNDATION_PACK_PATHS {
        let artifacts_dir = repo_root.join(pack_rel).join("artifacts");
        println!("cargo:rerun-if-changed={}", artifacts_dir.display());
        let mut entries: Vec<PathBuf> = fs::read_dir(&artifacts_dir)
            .map_err(|err| format!("{}: {err}", artifacts_dir.display()))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("{}: {err}", artifacts_dir.display()))?
            .into_iter()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .collect();
        entries.sort();
        if entries.is_empty() {
            return Err(format!(
                "{}: foundation pack contains no JSON artifacts",
                artifacts_dir.display()
            ));
        }
        for file in entries {
            append_artifact_file(&file, &mut bundle, &mut count)?;
        }
    }
    for artifact_rel in FOUNDATION_EXTRA_ARTIFACTS {
        append_artifact_file(&repo_root.join(artifact_rel), &mut bundle, &mut count)?;
    }
    bundle.push(b']');

    let out_dir =
        PathBuf::from(std::env::var("OUT_DIR").map_err(|err| format!("missing OUT_DIR: {err}"))?);
    let out_file = out_dir.join(filename);
    fs::write(&out_file, encode(bundle)?).map_err(|err| format!("{}: {err}", out_file.display()))
}
