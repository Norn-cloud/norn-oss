//! Bundle the canonical foundation packs from `registry/catalog.json` into one
//! minified embedded JSON artifact array for `--base std`, `--base foundation`,
//! and `--foundation`, and precompute the `norn-effect` profile SHA-256 digest.

use std::fmt::Write as _;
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

const PROFILE_REL_PATH: &str = "tools/norn-ts/profile/norn-effect-1.json";

/// Minifies valid JSON losslessly by stripping ASCII whitespace outside string literals.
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

const SHA256_K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

fn sha256_hex(data: &[u8]) -> String {
    let mut state: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];
    let bit_len = u64::try_from(data.len()).unwrap_or(0).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len().saturating_add(72));
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len().rem_euclid(64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut words = [0_u32; 64];
        for (slot, word) in words.iter_mut().take(16).zip(chunk.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for idx in 16_usize..64 {
            let w15 = words.get(idx.saturating_sub(15)).copied().unwrap_or(0);
            let w2 = words.get(idx.saturating_sub(2)).copied().unwrap_or(0);
            let w16 = words.get(idx.saturating_sub(16)).copied().unwrap_or(0);
            let w7 = words.get(idx.saturating_sub(7)).copied().unwrap_or(0);
            let s0 = w15.rotate_right(7) ^ w15.rotate_right(18) ^ (w15 >> 3);
            let s1 = w2.rotate_right(17) ^ w2.rotate_right(19) ^ (w2 >> 10);
            if let Some(slot) = words.get_mut(idx) {
                *slot = w16.wrapping_add(s0).wrapping_add(w7).wrapping_add(s1);
            }
        }
        let [
            mut v0,
            mut v1,
            mut v2,
            mut v3,
            mut v4,
            mut v5,
            mut v6,
            mut v7,
        ] = state;
        for (&ki, &wi) in SHA256_K.iter().zip(words.iter()) {
            let s1 = v4.rotate_right(6) ^ v4.rotate_right(11) ^ v4.rotate_right(25);
            let ch = (v4 & v5) ^ ((!v4) & v6);
            let t1 = v7
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(ki)
                .wrapping_add(wi);
            let s0 = v0.rotate_right(2) ^ v0.rotate_right(13) ^ v0.rotate_right(22);
            let maj = (v0 & v1) ^ (v0 & v2) ^ (v1 & v2);
            let t2 = s0.wrapping_add(maj);
            v7 = v6;
            v6 = v5;
            v5 = v4;
            v4 = v3.wrapping_add(t1);
            v3 = v2;
            v2 = v1;
            v1 = v0;
            v0 = t1.wrapping_add(t2);
        }
        for (slot, delta) in state.iter_mut().zip([v0, v1, v2, v3, v4, v5, v6, v7]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut hex = String::with_capacity(64);
    for word in state {
        let _written = write!(hex, "{word:08x}");
    }
    hex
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

fn main() -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");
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
    let out_file = out_dir.join("foundation_artifacts.json");
    fs::write(&out_file, bundle).map_err(|err| format!("{}: {err}", out_file.display()))?;

    let profile_path = repo_root.join(PROFILE_REL_PATH);
    println!("cargo:rerun-if-changed={}", profile_path.display());
    let profile_bytes =
        fs::read(&profile_path).map_err(|err| format!("{}: {err}", profile_path.display()))?;
    let profile_sha_file = out_dir.join("profile_sha256.txt");
    fs::write(&profile_sha_file, sha256_hex(&profile_bytes))
        .map_err(|err| format!("{}: {err}", profile_sha_file.display()))
}
