//! Workspace skeleton guard (P0-SKEL-2): `cargo test --manifest-path crates/norn-skeleton-guard/Cargo.toml`.
//!
//! The `*_detects_*` tests inject deliberate violations into a copy of the
//! real `cargo metadata` output and assert the guard reports them, so the
//! guard is proven to fail without committing a violation.
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test helpers fail fast on malformed cargo metadata fixtures"
)]

use std::path::{Path, PathBuf};

use cargo_metadata::{Metadata, MetadataCommand};
use norn_skeleton_guard::{
    CRATES, NON_CARGO_SURFACES, RAW_JSON_BYTES_OWNER, Ring, Violation, ZenPin, check_baseline,
    check_baseline_against, check_dependencies, check_layout, check_norn_ir_validators,
    check_ring0_io_free, check_validators_against, check_zen_lock, check_zen_packages,
    check_zen_vendor, pub_validate_fns, raw_json_byte_calls, raw_json_byte_calls_in,
};
use serde_json::{Value, json};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn metadata() -> Metadata {
    MetadataCommand::new()
        .manifest_path(workspace_root().join("Cargo.toml"))
        .no_deps()
        .exec()
        .expect("cargo metadata")
}

fn render(violations: &[Violation]) -> String {
    violations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
/// The fork tag zen came from before it was vendored: no longer admitted.
const FORK_TAG_SOURCE: &str = "git+https://example.invalid/zen-fork?tag=norn-v2.0.1-12";

fn zen_pin() -> ZenPin {
    ZenPin::checked_in().expect("zen-pin.json parses")
}

/// The Norn profile features of `krate` from `zen-pin.json` (empty if absent).
fn profile_features(krate: &str) -> Vec<String> {
    zen_pin()
        .profile
        .get(krate)
        .map_or_default(|set| set.iter().cloned().collect())
}

/// The vendored directory of zen crate `krate` in the real workspace, as
/// `cargo metadata` reports path dependencies.
fn vendored_dir(krate: &str) -> Option<String> {
    zen_pin()
        .crate_dir(metadata().workspace_root.as_std_path(), krate)
        .map(|dir| dir.display().to_string())
}

/// Returns metadata with an extra dependency `from → to` injected.
///
/// `kind` is `None` (normal), `Some("dev")`, or `Some("build")`. `source`
/// defaults to none for `norn-*` and `zen-*`, and crates.io otherwise. A
/// `zen-*` dependency is a path dependency on its vendored directory (none
/// for a crate that is not vendored) with the Norn profile (default features
/// off, exactly the profile features); other crates keep defaults on.
fn with_dep_as(from: &str, to: &str, kind: Option<&str>, source: Option<&str>) -> Metadata {
    let mut value = serde_json::to_value(metadata()).expect("serialize metadata");
    let packages = value["packages"].as_array_mut().expect("packages");
    let pkg = packages
        .iter_mut()
        .find(|pkg| pkg["name"] == from)
        .expect("package present");
    let zen = to.starts_with("zen-");
    let default_source = if to.starts_with("norn-") || zen {
        None
    } else {
        Some(CRATES_IO)
    };
    let path = if zen { vendored_dir(to) } else { None };
    pkg["dependencies"]
        .as_array_mut()
        .expect("dependencies")
        .push(json!({
            "name": to,
            "source": source.or(default_source).map_or(Value::Null, |src| json!(src)),
            "req": "*",
            "kind": kind,
            "rename": null,
            "optional": false,
            "uses_default_features": !zen,
            "features": if zen { profile_features(to) } else { Vec::new() },
            "target": null,
            "registry": null,
            "path": path
        }));
    serde_json::from_value(value).expect("deserialize metadata")
}

fn with_dep(from: &str, to: &str) -> Metadata {
    with_dep_as(from, to, None, None)
}

fn rules_of(violations: &[Violation]) -> Vec<&'static str> {
    violations.iter().map(|v| v.rule).collect()
}

#[test]
fn workspace_dependencies_match_skeleton() {
    let violations = check_dependencies(&metadata());
    assert_eq!(
        violations,
        [],
        "skeleton violations:\n{}",
        render(&violations)
    );
}

#[test]
fn every_crate_and_surface_has_boundary_files() {
    let violations = check_layout(&workspace_root(), &metadata());
    assert_eq!(
        violations,
        [],
        "missing boundary files:\n{}",
        render(&violations)
    );
}

#[test]
fn required_surface_boundary_files_are_enforced() {
    let dir = tempfile::tempdir().expect("layout fixture");
    let mut metadata = metadata();
    metadata.workspace_members.clear();
    assert_eq!(
        check_layout(dir.path(), &metadata).len(),
        NON_CARGO_SURFACES
            .len()
            .checked_mul(2)
            .expect("bounded surface count")
    );
    for surface in NON_CARGO_SURFACES {
        let path = dir.path().join(surface);
        std::fs::create_dir_all(&path).expect("surface");
        std::fs::write(path.join("README.md"), "").expect("README");
        std::fs::write(path.join("boundary.json"), "").expect("boundary");
    }
    assert_eq!(check_layout(dir.path(), &metadata), []);
}

#[test]
fn norn_ir_validate_fns_only_shrink() {
    let found =
        pub_validate_fns(&workspace_root().join("crates/norn-ir/src")).expect("scan norn-ir");
    let violations = check_norn_ir_validators(&found);
    assert_eq!(
        violations,
        [],
        "norn-ir validate_* drift:\n{}",
        render(&violations)
    );
}

/// hashed bytes must be canonical JSON; no production code outside
/// `norn-canonical` may encode raw `serde_json` bytes.
#[test]
fn raw_json_bytes_only_in_norn_canonical() {
    let mut found = Vec::new();
    let crates_dir = workspace_root().join("crates");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&crates_dir)
        .expect("read crates/")
        .map(|entry| entry.expect("crates/ entry").path())
        .collect();
    dirs.sort();
    for dir in dirs {
        if dir
            .file_name()
            .is_some_and(|name| name == RAW_JSON_BYTES_OWNER)
        {
            continue;
        }
        let src = dir.join("src");
        if src.is_dir() {
            found.extend(raw_json_byte_calls_in(&src).expect("scan crate sources"));
        }
    }
    assert_eq!(
        found.len(),
        0,
        "raw serde_json byte encoding outside norn-canonical; hash via \
         norn_canonical::canonical_json_of / domain_hash_hex instead:\n{}",
        found.join("\n")
    );
}

#[test]
fn guard_detects_raw_json_bytes() {
    let cases: [(&str, &[&str]); 7] = [
        (
            r"
            use serde_json::{to_writer, Value};
            fn a(v: &Value) -> Vec<u8> { serde_json::to_vec(v).unwrap() }
            fn b(v: &Value) -> String { serde_json::to_string(v).unwrap() }
            ",
            &["serde_json::to_writer", "serde_json::to_vec"],
        ),
        (
            "use serde_json as json; fn a() { json::to_vec(&1); }",
            &["serde_json::to_vec"],
        ),
        (
            "use serde_json::{self as j}; fn a() { j::to_vec_pretty(&1); }",
            &["serde_json::to_vec_pretty"],
        ),
        (
            "extern crate serde_json as sj; fn a() { sj::to_writer(w, &1); }",
            &["serde_json::to_writer"],
        ),
        (
            "use serde_json::*; fn a() { to_vec(&1); }",
            &["serde_json::*"],
        ),
        (
            "fn a() { hash(&format!(\"{:?}\", serde_json::to_vec(&1))); }",
            &["serde_json::to_vec"],
        ),
        (
            "fn a() { let my_serde_json = 1; my_serde_json::to_vec_x(); serde_json::to_string(&1); }",
            &[],
        ),
    ];
    for (source, expected) in cases {
        let found = raw_json_byte_calls(source).expect("parses");
        assert_eq!(found, expected, "{source}");
    }
}

#[test]
fn ring0_crates_are_the_wasm32_set() {
    // The enabled WASM target checks cover every ring-0 crate.
    let ring0: Vec<&str> = CRATES
        .iter()
        .filter(|rule| rule.ring == Ring::Zero)
        .map(|rule| rule.name)
        .collect();
    let project =
        std::fs::read_to_string(workspace_root().join("crates/norn-checker-wasm/moon.yml"))
            .expect("read WASM Moon project");
    let project = norn_skeleton_guard::ci::yaml::parse(&project).expect("parse WASM Moon project");
    let checks = project
        .get("tasks")
        .and_then(|tasks| tasks.get("target"))
        .and_then(|task| task.get("script"))
        .and_then(norn_skeleton_guard::ci::yaml::Value::as_str)
        .expect("wasm:target shell script");
    for name in ring0 {
        let checked = checks.lines().any(|line| {
            if !line.starts_with("cargo check --locked ")
                || !line.contains("--target wasm32-unknown-unknown")
            {
                return false;
            }
            let words = line.split_whitespace();
            words
                .clone()
                .zip(words.skip(1))
                .any(|(argument, package)| argument == "-p" && package == name)
        });
        assert!(
            checked,
            "ring-0 crate `{name}` missing from the wasm32 CI task"
        );
    }
}

/// Workspace members kept out of `default-members` because they pull large
/// native builds; CI covers them via `--workspace` or a dedicated `-p` job.
const NON_DEFAULT_MEMBERS: &[&str] = &["norn-analytics-duckdb"];

#[test]
fn default_members_are_all_members_except_native_heavy_crates() {
    let metadata = metadata();
    let names = |ids: &[cargo_metadata::PackageId]| -> Vec<String> {
        let mut out: Vec<String> = ids.iter().map(|id| metadata[id].name.to_string()).collect();
        out.sort();
        out
    };
    let expected: Vec<String> = names(&metadata.workspace_members)
        .into_iter()
        .filter(|name| !NON_DEFAULT_MEMBERS.contains(&name.as_str()))
        .collect();
    assert_eq!(
        names(&metadata.workspace_default_members),
        expected,
        "root Cargo.toml `default-members` must list every workspace member except {NON_DEFAULT_MEMBERS:?}"
    );
}

#[test]
fn guard_detects_ring_inversion() {
    let v = check_dependencies(&with_dep("norn-kernel", "norn-cell"));
    assert_eq!(rules_of(&v), ["norn-edge"], "{}", render(&v));
}

#[test]
fn guard_detects_ring0_host_dependency() {
    for host in ["tokio", "rquickjs", "reqwest", "wasmtime-wasi"] {
        let v = check_dependencies(&with_dep("norn-kernel", host));
        assert!(
            rules_of(&v).contains(&"ring0-host"),
            "{host}: {}",
            render(&v)
        );
    }
}

#[test]
fn guard_detects_rusqlite_outside_norn_cell() {
    let v = check_dependencies(&with_dep("norn-cli", "rusqlite"));
    assert_eq!(rules_of(&v), ["single-owner"], "{}", render(&v));
    let v = check_dependencies(&metadata());
    assert_eq!(v, [], "{}", render(&v));
}

#[test]
fn guard_confines_workers_rs_to_the_cloudflare_adapter() {
    let host = check_dependencies(&with_dep("norn-api", "worker"));
    assert!(
        rules_of(&host).contains(&"single-owner"),
        "{}",
        render(&host)
    );
    let v = check_dependencies(&with_dep("norn-kernel", "worker"));
    assert!(rules_of(&v).contains(&"single-owner"), "{}", render(&v));
    assert!(rules_of(&v).contains(&"ring0-unlisted"), "{}", render(&v));
    let v = check_dependencies(&metadata());
    assert_eq!(v, [], "{}", render(&v));
}

#[test]
fn guard_enforces_norn_cell_native_dependencies_are_optional_normal_dependencies() {
    let valid = check_dependencies(&metadata());
    assert_eq!(valid, [], "{}", render(&valid));

    let required = edit_package(&metadata(), "norn-cell", |pkg| {
        let sqlite = pkg["dependencies"]
            .as_array_mut()
            .expect("dependencies")
            .iter_mut()
            .find(|dep| dep["name"] == "rusqlite" && dep["kind"] == "normal")
            .expect("normal rusqlite dependency");
        sqlite["optional"] = json!(false);
    });
    let violations = check_dependencies(&required);
    assert!(
        violations.iter().any(|v| {
            v.rule == "norn-cell-native-feature"
                && v.message.contains("rusqlite")
                && v.message.contains("optional normal")
        }),
        "{}",
        render(&violations)
    );

    let build_only = edit_package(&metadata(), "norn-cell", |pkg| {
        let sqlite = pkg["dependencies"]
            .as_array_mut()
            .expect("dependencies")
            .iter_mut()
            .find(|dep| dep["name"] == "rusqlite" && dep["kind"] == "normal")
            .expect("normal rusqlite dependency");
        sqlite["kind"] = json!("build");
    });
    let violations = check_dependencies(&build_only);
    assert!(
        violations.iter().any(|v| {
            v.rule == "norn-cell-native-feature"
                && v.message.contains("rusqlite")
                && v.message.contains("optional normal")
        }),
        "{}",
        render(&violations)
    );
}

#[test]
fn guard_enforces_norn_cell_native_is_default_and_only_native_exposure() {
    let wrong_default = edit_package(&metadata(), "norn-cell", |pkg| {
        pkg["features"]["default"] = json!([]);
    });
    let violations = check_dependencies(&wrong_default);
    assert!(
        violations
            .iter()
            .any(|v| { v.rule == "norn-cell-native-feature" && v.message.contains("default =") }),
        "{}",
        render(&violations)
    );

    let missing_native_dependency = edit_package(&metadata(), "norn-cell", |pkg| {
        let native = pkg["features"]["native"]
            .as_array_mut()
            .expect("native feature");
        native.retain(|feature| feature != "dep:object_store");
    });
    let violations = check_dependencies(&missing_native_dependency);
    assert!(
        violations.iter().any(|v| {
            v.rule == "norn-cell-native-feature" && v.message.contains("object_store")
        }),
        "{}",
        render(&violations)
    );

    let portable_leak = edit_package(&metadata(), "norn-cell", |pkg| {
        pkg["features"]["portable"] = json!(["dep:tempfile"]);
    });
    let violations = check_dependencies(&portable_leak);
    assert!(
        violations.iter().any(|v| {
            v.rule == "norn-cell-native-feature"
                && v.message.contains("portable")
                && v.message.contains("tempfile")
        }),
        "{}",
        render(&violations)
    );
}

#[test]
fn guard_refuses_temporal_clock_and_locale_features() {
    let base = metadata();
    assert_eq!(check_dependencies(&base), []);
    let package_name = "norn-expr";
    let rule = "norn-expr-temporal-features";
    for (defaults, features) in [
        (true, vec!["std".to_owned()]),
        (false, vec!["std".to_owned(), "tz-system".to_owned()]),
        (false, vec!["std".to_owned(), "tzdb-zoneinfo".to_owned()]),
        (
            false,
            vec!["std".to_owned(), "tzdb-bundle-always".to_owned()],
        ),
    ] {
        let changed = edit_dependency(&base, package_name, "jiff", |dependency| {
            dependency["uses_default_features"] = json!(defaults);
            dependency["features"] = json!(features);
        });
        let violations = check_dependencies(&changed);
        assert!(
            rules_of(&violations).contains(&rule),
            "{package_name}: {}",
            render(&violations)
        );
    }
}

/// jiff's `std` feature, the only one the guard admits, still compiles its
/// clock and host-tz entry points, and jiff calls `SystemTime::now` inside the
/// dependency where that ban cannot see it. The root `clippy.toml` bans the
/// five entry points directly; this pins that the bans stay in place.
#[test]
fn clippy_bans_jiff_clock_and_host_tz() {
    let text = std::fs::read_to_string(workspace_root().join("clippy.toml")).expect("clippy.toml");
    let config: toml::Table = text.parse().expect("clippy.toml parses");
    let banned: Vec<&str> = config["disallowed-methods"]
        .as_array()
        .expect("disallowed-methods is an array")
        .iter()
        .filter_map(|entry| entry.get("path").and_then(toml::Value::as_str))
        .collect();
    for path in [
        "std::time::SystemTime::now",
        "jiff::Timestamp::now",
        "jiff::Zoned::now",
        "jiff::tz::TimeZone::system",
        "jiff::tz::TimeZone::try_system",
        "jiff::tz::db",
    ] {
        assert!(
            banned.contains(&path),
            "clippy.toml must ban `{path}`: {banned:?}"
        );
    }
}

#[test]
fn guard_requires_pinned_std_only_timezone_reader() {
    let base = metadata();
    assert_eq!(check_dependencies(&base), []);

    let defaults_on = edit_dependency(&base, "norn-expr", "jiff", |dependency| {
        dependency["uses_default_features"] = json!(true);
    });
    assert!(rules_of(&check_dependencies(&defaults_on)).contains(&"norn-expr-temporal-features"));

    let extra_feature = edit_dependency(&base, "norn-expr", "jiff", |dependency| {
        dependency["features"] = json!(["std", "serde"]);
    });
    assert!(rules_of(&check_dependencies(&extra_feature)).contains(&"norn-expr-temporal-features"));

    let floating_pin = edit_dependency(&base, "norn-expr", "jiff", |dependency| {
        dependency["req"] = json!("^0.2.37");
    });
    assert!(rules_of(&check_dependencies(&floating_pin)).contains(&"norn-expr-timezone-features"));

    for consumer in ["norn-expr", "zen-expression"] {
        let reintroduced = with_dep(consumer, "jiff-tzdb");
        let violations = check_dependencies(&reintroduced);
        assert!(
            rules_of(&violations).contains(&"norn-expr-timezone-features"),
            "{consumer}: {}",
            render(&violations)
        );
    }
}

#[test]
fn pinned_offline_tzdb_bundles_match_headers_digests_and_sources() {
    let violations = norn_skeleton_guard::tzdb_pin::check_tzdb_bundles(&workspace_root());
    assert_eq!(
        violations,
        [],
        "tzdb bundle pin violations:\n{}",
        render(&violations)
    );
}

#[test]
fn guard_detects_corrupted_tzdb_bundle_structure() -> Result<(), Box<dyn std::error::Error>> {
    use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, validate_bundle_structure};

    let root = workspace_root();
    let pin = *PINNED_TZDB_BUNDLES.first().ok_or("missing 2025b pin")?;
    let good_bytes = std::fs::read(root.join(pin.path))?;
    assert_eq!(
        validate_bundle_structure(&good_bytes, pin.release, pin.zone_count),
        Ok(())
    );

    // 1. Bad magic header rejected.
    let mut bad_magic = good_bytes.clone();
    *bad_magic.first_mut().ok_or("missing byte 0")? = b'X';
    assert!(
        validate_bundle_structure(&bad_magic, pin.release, pin.zone_count)
            .is_err_and(|e| e.contains("magic"))
    );

    // 2. Wrong embedded release rejected.
    assert!(
        validate_bundle_structure(&good_bytes, "2099z", pin.zone_count)
            .is_err_and(|e| e.contains("embedded release"))
    );

    // 3. Wrong zone count rejected.
    assert!(
        validate_bundle_structure(&good_bytes, pin.release, 598)
            .is_err_and(|e| e.contains("expected 598 zones"))
    );

    // 4. Synthetic bundle containing `Factory` rejected.
    let mut factory_bundle = Vec::new();
    let tzif_stub = [b'T', b'Z', b'i', b'f', b'2', 0];
    let mut tzif_44 = vec![0_u8; 44];
    tzif_44
        .get_mut(..tzif_stub.len())
        .ok_or("tzif stub slot")?
        .copy_from_slice(&tzif_stub);
    factory_bundle.extend_from_slice(b"NTZDB01\0");
    factory_bundle.extend_from_slice(&5_u16.to_le_bytes());
    factory_bundle.extend_from_slice(&0_u16.to_le_bytes());
    factory_bundle.extend_from_slice(&1_u32.to_le_bytes());
    factory_bundle.extend_from_slice(&7_u32.to_le_bytes());
    factory_bundle.extend_from_slice(&44_u32.to_le_bytes());
    factory_bundle.extend_from_slice(b"2025b");
    factory_bundle.extend_from_slice(&0_u32.to_le_bytes());
    factory_bundle.extend_from_slice(&7_u32.to_le_bytes());
    factory_bundle.extend_from_slice(&0_u32.to_le_bytes());
    factory_bundle.extend_from_slice(&44_u32.to_le_bytes());
    factory_bundle.extend_from_slice(b"Factory");
    factory_bundle.extend_from_slice(&tzif_44);
    assert!(
        validate_bundle_structure(&factory_bundle, "2025b", 1)
            .is_err_and(|e| e.contains("Factory"))
    );
    Ok(())
}

#[test]
fn guard_detects_tzdb_digest_source_and_swapped_rust_pins() -> Result<(), Box<dyn std::error::Error>>
{
    use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, check_tzdb_bundles_against};

    let root = workspace_root();
    let pin = *PINNED_TZDB_BUNDLES.first().ok_or("missing 2025b pin")?;
    let pin_26 = *PINNED_TZDB_BUNDLES.get(1).ok_or("missing 2026c pin")?;
    let mut tampered = std::fs::read(root.join(pin.path))?;
    if let Some(last) = tampered.last_mut() {
        *last ^= 0xff;
    }

    // 1. Digest drift, source-pin drift, and commented-out Rust hash detected.
    let dir = tempfile::tempdir()?;
    let bundle_dest = dir.path().join(pin.path);
    std::fs::create_dir_all(bundle_dest.parent().ok_or("bundle parent")?)?;
    std::fs::write(&bundle_dest, &tampered)?;

    let source_dest = dir.path().join(pin.source_json);
    std::fs::create_dir_all(source_dest.parent().ok_or("source parent")?)?;
    std::fs::write(
        &source_dest,
        r#"{"releaseId":"2025b","crateVersion":"0.1.9","crateSha256":"bad","files":[]}"#,
    )?;

    let rust_dest = dir.path().join("crates/norn-expr/src/tzdb.rs");
    std::fs::create_dir_all(rust_dest.parent().ok_or("rust parent")?)?;
    std::fs::write(&rust_dest, format!("// {}\n", pin.sha256))?;

    let single = [pin];
    let violations = check_tzdb_bundles_against(dir.path(), &single);
    let rules = rules_of(&violations);
    assert!(
        rules.contains(&"tzdb-bundle-digest"),
        "{}",
        render(&violations)
    );
    assert!(
        rules.contains(&"tzdb-source-pin"),
        "{}",
        render(&violations)
    );
    assert!(rules.contains(&"tzdb-rust-pin"), "{}", render(&violations));

    // 2. Swapped 2025b / 2026c SHA-256 constants rejected even when both hashes appear.
    let make_rust = |sha25: &str, sha26: &str, inc25: &str, inc26: &str| {
        format!(
            "pub const TZDB_RELEASE_2025B: &str = \"2025b\";\n\
             pub const TZDB_RELEASE_2026C: &str = \"2026c\";\n\
             pub const TZDB_SHA256_2025B: &str = \"{sha25}\";\n\
             pub const TZDB_SHA256_2026C: &str = \"{sha26}\";\n\
             const BUILTIN_2025B_BYTES: &[u8] = include_bytes!(\"{inc25}\");\n\
             const BUILTIN_2026C_BYTES: &[u8] = include_bytes!(\"{inc26}\");\n\
             struct TzdbBundle;\n\
             impl TzdbBundle {{\n\
                 pub fn v2025b() -> &'static Self {{\n\
                     static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                     BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
                 }}\n\
                 pub fn v2026c() -> &'static Self {{\n\
                     static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                     BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2026C_BYTES, TZDB_SHA256_2026C).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
                 }}\n\
             }}\n"
        )
    };
    let swapped_rust = make_rust(
        pin_26.sha256,
        pin.sha256,
        pin.include_rel_path,
        pin_26.include_rel_path,
    );
    std::fs::write(&rust_dest, swapped_rust)?;
    let swapped_violations = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES);
    assert!(
        rules_of(&swapped_violations).contains(&"tzdb-rust-pin"),
        "swapped SHA-256 constants must fail tzdb-rust-pin: {}",
        render(&swapped_violations)
    );

    // 3. Swapped include_bytes! paths rejected.
    let swapped_paths = make_rust(
        pin.sha256,
        pin_26.sha256,
        pin_26.include_rel_path,
        pin.include_rel_path,
    );
    std::fs::write(&rust_dest, swapped_paths)?;
    let path_violations = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES);
    assert!(
        rules_of(&path_violations).contains(&"tzdb-rust-pin"),
        "swapped include_bytes! paths must fail tzdb-rust-pin: {}",
        render(&path_violations)
    );
    Ok(())
}

#[test]
fn guard_rejects_decoy_and_non_inherent_tzdb_loaders() -> Result<(), Box<dyn std::error::Error>> {
    use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, check_tzdb_bundles_against};

    let pin = *PINNED_TZDB_BUNDLES.first().ok_or("missing 2025b pin")?;
    let pin_26 = *PINNED_TZDB_BUNDLES.get(1).ok_or("missing 2026c pin")?;
    let dir = tempfile::tempdir()?;
    let rust_dest = dir.path().join("crates/norn-expr/src/tzdb.rs");
    std::fs::create_dir_all(rust_dest.parent().ok_or("rust parent")?)?;

    // 1. Dead decoy statement preceding a different returned loader must be rejected.
    let decoy = format!(
        "pub const TZDB_RELEASE_2025B: &str = \"2025b\";\n\
         pub const TZDB_RELEASE_2026C: &str = \"2026c\";\n\
         pub const TZDB_SHA256_2025B: &str = \"{}\";\n\
         pub const TZDB_SHA256_2026C: &str = \"{}\";\n\
         const BUILTIN_2025B_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2025b.tzdb\");\n\
         const BUILTIN_2026C_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2026c.tzdb\");\n\
         struct TzdbBundle;\n\
         impl TzdbBundle {{\n\
             pub fn v2025b() -> &'static Self {{\n\
                 let _ = Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B);\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2026C_BYTES, TZDB_SHA256_2026C).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
             pub fn v2026c() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2026C_BYTES, TZDB_SHA256_2026C).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
         }}\n",
        pin.sha256, pin_26.sha256
    );
    std::fs::write(&rust_dest, decoy)?;
    let decoy_violations = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES);
    assert!(
        rules_of(&decoy_violations).contains(&"tzdb-rust-pin"),
        "decoy statement must fail tzdb-rust-pin: {}",
        render(&decoy_violations)
    );

    // 2. Non-inherent / wrong-type impl must be rejected even with exact loader body.
    let wrong_impl = format!(
        "pub const TZDB_RELEASE_2025B: &str = \"2025b\";\n\
         pub const TZDB_RELEASE_2026C: &str = \"2026c\";\n\
         pub const TZDB_SHA256_2025B: &str = \"{}\";\n\
         pub const TZDB_SHA256_2026C: &str = \"{}\";\n\
         const BUILTIN_2025B_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2025b.tzdb\");\n\
         const BUILTIN_2026C_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2026c.tzdb\");\n\
         struct DecoyBundle;\n\
         impl DecoyBundle {{\n\
             pub fn v2025b() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
             pub fn v2026c() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2026C_BYTES, TZDB_SHA256_2026C).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
         }}\n",
        pin.sha256, pin_26.sha256
    );
    std::fs::write(&rust_dest, wrong_impl)?;
    let wrong_impl_violations = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES);
    assert!(
        rules_of(&wrong_impl_violations).contains(&"tzdb-rust-pin"),
        "non-TzdbBundle impl must fail tzdb-rust-pin: {}",
        render(&wrong_impl_violations)
    );
    Ok(())
}

#[test]
fn guard_rejects_cfg_gated_and_qualified_wrong_tzdb_loaders()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, check_tzdb_bundles_against};

    let pin = *PINNED_TZDB_BUNDLES.first().ok_or("missing 2025b pin")?;
    let pin_26 = *PINNED_TZDB_BUNDLES.get(1).ok_or("missing 2026c pin")?;
    let dir = tempfile::tempdir()?;
    let rust_dest = dir.path().join("crates/norn-expr/src/tzdb.rs");
    std::fs::create_dir_all(rust_dest.parent().ok_or("rust parent")?)?;

    // 1. Disabled #[cfg(any())] impl TzdbBundle (valid pins) + live qualified impl (wrong pins) -> rejected.
    let cfg_bypass = format!(
        "pub const TZDB_RELEASE_2025B: &str = \"2025b\";\n\
         pub const TZDB_RELEASE_2026C: &str = \"2026c\";\n\
         pub const TZDB_SHA256_2025B: &str = \"{}\";\n\
         pub const TZDB_SHA256_2026C: &str = \"{}\";\n\
         const BUILTIN_2025B_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2025b.tzdb\");\n\
         const BUILTIN_2026C_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2026c.tzdb\");\n\
         struct TzdbBundle;\n\
         #[cfg(any())]\n\
         impl TzdbBundle {{\n\
             pub fn v2025b() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
             pub fn v2026c() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2026C_BYTES, TZDB_SHA256_2026C).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
         }}\n\
         impl crate::tzdb::TzdbBundle {{\n\
             pub fn v2025b() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2026C_BYTES, TZDB_SHA256_2026C).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
             pub fn v2026c() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
         }}\n",
        pin.sha256, pin_26.sha256
    );
    std::fs::write(&rust_dest, cfg_bypass)?;
    let cfg_violations = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES);
    assert!(
        rules_of(&cfg_violations).contains(&"tzdb-rust-pin"),
        "cfg-gated decoy impl + live qualified wrong impl must fail tzdb-rust-pin: {}",
        render(&cfg_violations)
    );

    // 2. cfg-gated const pin must be rejected even with valid impl.
    let cfg_const = format!(
        "pub const TZDB_RELEASE_2025B: &str = \"2025b\";\n\
         pub const TZDB_RELEASE_2026C: &str = \"2026c\";\n\
         #[cfg(any())]\n\
         pub const TZDB_SHA256_2025B: &str = \"{}\";\n\
         pub const TZDB_SHA256_2026C: &str = \"{}\";\n\
         const BUILTIN_2025B_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2025b.tzdb\");\n\
         const BUILTIN_2026C_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2026c.tzdb\");\n\
         struct TzdbBundle;\n\
         impl crate::tzdb::TzdbBundle {{\n\
             pub fn v2025b() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
             pub fn v2026c() -> &'static Self {{\n\
                 static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                 BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2026C_BYTES, TZDB_SHA256_2026C).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
             }}\n\
         }}\n",
        pin.sha256, pin_26.sha256
    );
    std::fs::write(&rust_dest, cfg_const)?;
    let const_violations = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES);
    assert!(
        rules_of(&const_violations).contains(&"tzdb-rust-pin"),
        "cfg-gated const must fail tzdb-rust-pin: {}",
        render(&const_violations)
    );
    Ok(())
}

#[test]
fn guard_accepts_valid_qualified_tzdb_impl_and_flags_mismatched_loader()
-> Result<(), Box<dyn std::error::Error>> {
    use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, check_tzdb_bundles_against};

    let pin = *PINNED_TZDB_BUNDLES.first().ok_or("missing 2025b pin")?;
    let pin_26 = *PINNED_TZDB_BUNDLES.get(1).ok_or("missing 2026c pin")?;
    let dir = tempfile::tempdir()?;
    let rust_dest = dir.path().join("crates/norn-expr/src/tzdb.rs");
    std::fs::create_dir_all(rust_dest.parent().ok_or("rust parent")?)?;

    let qualified_source = |v26_bytes: &str, v26_sha: &str| {
        format!(
            "pub const TZDB_RELEASE_2025B: &str = \"2025b\";\n\
             pub const TZDB_RELEASE_2026C: &str = \"2026c\";\n\
             pub const TZDB_SHA256_2025B: &str = \"{}\";\n\
             pub const TZDB_SHA256_2026C: &str = \"{}\";\n\
             const BUILTIN_2025B_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2025b.tzdb\");\n\
             const BUILTIN_2026C_BYTES: &[u8] = include_bytes!(\"../data/tzdb/2026c.tzdb\");\n\
             struct TzdbBundle;\n\
             impl crate::tzdb::TzdbBundle {{\n\
                 pub fn v2025b() -> &'static Self {{\n\
                     static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                     BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
                 }}\n\
                 pub fn v2026c() -> &'static Self {{\n\
                     static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();\n\
                     BUNDLE.get_or_init(|| Self::from_bytes_verified({v26_bytes}, {v26_sha}).unwrap_or_else(|_| Self::fail_closed_empty()))\n\
                 }}\n\
             }}\n",
            pin.sha256, pin_26.sha256
        )
    };

    // 1. Valid qualified `impl crate::tzdb::TzdbBundle` produces zero `tzdb-rust-pin` violations.
    std::fs::write(
        &rust_dest,
        qualified_source("BUILTIN_2026C_BYTES", "TZDB_SHA256_2026C"),
    )?;
    let valid_rust_pins: Vec<_> = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES)
        .into_iter()
        .filter(|v| v.rule == "tzdb-rust-pin")
        .collect();
    assert_eq!(
        valid_rust_pins,
        [],
        "valid qualified impl must produce zero tzdb-rust-pin violations:\n{}",
        render(&valid_rust_pins)
    );

    // 2. Mutating only `v2026c` to load 2025b produces one exact `v2026c`-specific violation.
    std::fs::write(
        &rust_dest,
        qualified_source("BUILTIN_2025B_BYTES", "TZDB_SHA256_2025B"),
    )?;
    let mismatched_rust_pins: Vec<_> = check_tzdb_bundles_against(dir.path(), PINNED_TZDB_BUNDLES)
        .into_iter()
        .filter(|v| v.rule == "tzdb-rust-pin")
        .collect();
    assert_eq!(
        mismatched_rust_pins.len(),
        1,
        "expected exactly one tzdb-rust-pin violation for v2026c:\n{}",
        render(&mismatched_rust_pins)
    );
    let only = mismatched_rust_pins
        .first()
        .ok_or("missing v2026c violation")?;
    assert!(
        only.message.contains("TzdbBundle::v2026c")
            && only.message.contains("BUILTIN_2026C_BYTES")
            && only.message.contains("TZDB_SHA256_2026C"),
        "expected v2026c-specific mismatch detail, got: {}",
        only.message
    );
    Ok(())
}

#[test]
fn guard_enforces_expr_and_decisions_only_lists() {
    assert_eq!(
        check_dependencies(&with_dep("norn-expr", "zen-expression")),
        []
    );
    let v = check_dependencies(&with_dep("norn-expr", "serde"));
    assert_eq!(rules_of(&v), ["ring0-unlisted"], "{}", render(&v));
    for ok in ["zen-engine", "serde", "thiserror", "norn-expr"] {
        let v = check_dependencies(&with_dep("norn-decisions", ok));
        assert_eq!(v, [], "{ok}: {}", render(&v));
    }
    let v = check_dependencies(&with_dep("norn-decisions", "serde_json"));
    assert_eq!(rules_of(&v), ["ring0-unlisted"], "{}", render(&v));
    let v = check_dependencies(&with_dep("norn-kernel", "zen-engine"));
    assert!(rules_of(&v).contains(&"single-owner"), "{}", render(&v));
    assert_eq!(
        check_dependencies(&with_dep("norn-kernel", "norn-decisions")),
        []
    );
}

#[test]
fn guard_detects_alternate_ring0_evaluator_and_cedar_leak() {
    let v = check_dependencies(&with_dep("norn-checker", "rhai"));
    assert!(rules_of(&v).contains(&"ring0-evaluator"), "{}", render(&v));
    let v = check_dependencies(&with_dep("norn-kernel", "cedar-policy"));
    assert!(rules_of(&v).contains(&"single-owner"), "{}", render(&v));
    assert_eq!(
        check_dependencies(&with_dep("norn-authz", "cedar-policy")),
        []
    );
}

#[test]
fn guard_detects_unlisted_ring0_third_party_dependency() {
    for (krate, dep) in [
        ("norn-kernel", "serde_json"),
        ("norn-checker", "itertools"),
        ("norn-ir", "chrono"),
        ("norn-canonical", "base64"),
    ] {
        let v = check_dependencies(&with_dep(krate, dep));
        assert_eq!(
            rules_of(&v),
            ["ring0-unlisted"],
            "{krate} -> {dep}: {}",
            render(&v)
        );
        let v = check_dependencies(&with_dep_as(krate, dep, Some("build"), None));
        assert_eq!(
            rules_of(&v),
            ["ring0-unlisted"],
            "build {krate} -> {dep}: {}",
            render(&v)
        );
    }
    // Listed crates pass; ring-1 third-party is governed by bans + cargo-deny.
    assert_eq!(check_dependencies(&with_dep("norn-ir", "schemars")), []);
    for ok in ["serde", "serde_json", "sha2", "unicode-normalization"] {
        let v = check_dependencies(&with_dep("norn-canonical", ok));
        assert_eq!(v, [], "norn-canonical -> {ok}: {}", render(&v));
    }
    for ok in ["serde", "thiserror"] {
        let v = check_dependencies(&with_dep("norn-kernel", ok));
        assert_eq!(v, [], "norn-kernel -> {ok}: {}", render(&v));
    }
    assert_eq!(check_dependencies(&with_dep("norn-cli", "itertools")), []);
}

#[test]
fn guard_detects_dev_dependency_violations() {
    let v = check_dependencies(&with_dep_as("norn-kernel", "norn-cell", Some("dev"), None));
    assert_eq!(rules_of(&v), ["norn-edge"], "{}", render(&v));
    assert!(v[0].message.contains("dev dependency"), "{}", render(&v));
    let v = check_dependencies(&with_dep_as("norn-kernel", "tokio", Some("dev"), None));
    assert_eq!(rules_of(&v), ["ring0-host"], "{}", render(&v));
    let v = check_dependencies(&with_dep_as("norn-expr", "rquickjs", Some("dev"), None));
    assert_eq!(rules_of(&v), ["ring0-host"], "{}", render(&v));
    let v = check_dependencies(&with_dep_as("norn-cli", "rusqlite", Some("dev"), None));
    assert_eq!(rules_of(&v), ["single-owner"], "{}", render(&v));
    // Plain dev tooling in ring 0 is not part of the shipped surface.
    assert_eq!(
        check_dependencies(&with_dep_as("norn-kernel", "proptest", Some("dev"), None)),
        []
    );
}

/// Replaces the last dependency of `from` (the injected one) via `edit`.
fn edit_injected(metadata: &Metadata, from: &str, edit: impl FnOnce(&mut Value)) -> Metadata {
    let mut value = serde_json::to_value(metadata).expect("serialize");
    let pkg = value["packages"]
        .as_array_mut()
        .expect("packages")
        .iter_mut()
        .find(|pkg| pkg["name"] == from)
        .expect("package present");
    edit(
        pkg["dependencies"]
            .as_array_mut()
            .and_then(|deps| deps.last_mut())
            .expect("injected dependency"),
    );
    serde_json::from_value(value).expect("deserialize")
}

fn edit_dependency(
    metadata: &Metadata,
    package_name: &str,
    dependency_name: &str,
    edit: impl FnOnce(&mut Value),
) -> Metadata {
    let mut value = serde_json::to_value(metadata).expect("serialize");
    let dependency = value["packages"]
        .as_array_mut()
        .expect("packages")
        .iter_mut()
        .find(|package| package["name"] == package_name)
        .expect("package present")["dependencies"]
        .as_array_mut()
        .expect("dependencies")
        .iter_mut()
        .find(|dependency| dependency["name"] == dependency_name)
        .expect("dependency present");
    edit(dependency);
    serde_json::from_value(value).expect("deserialize")
}

fn edit_package(
    metadata: &Metadata,
    package_name: &str,
    edit: impl FnOnce(&mut Value),
) -> Metadata {
    let mut value = serde_json::to_value(metadata).expect("serialize");
    let pkg = value["packages"]
        .as_array_mut()
        .expect("packages")
        .iter_mut()
        .find(|pkg| pkg["name"] == package_name)
        .expect("package present");
    edit(pkg);
    serde_json::from_value(value).expect("deserialize")
}

/// (c) Only the vendored path crate is admitted: the fork at its former tag
/// or any other ref, upstream, crates.io, a path dependency elsewhere, a
/// sibling crate's vendored directory, or a git source carrying the right
/// path is rejected.
#[test]
fn zen_pin_manifest_source_is_vendored_path() {
    let good = with_dep("norn-expr", "zen-expression");
    let v = check_dependencies(&good);
    assert_eq!(v, [], "{}", render(&v));
    let pin = zen_pin();
    let root = metadata().workspace_root.into_std_path_buf();
    let engine_dir = vendored_dir("zen-engine").expect("zen-engine is vendored");
    let elsewhere = root
        .join(format!("{}-copy", pin.vendor_path))
        .join(&pin.crates["zen-expression"])
        .display()
        .to_string();
    let nested = root
        .join(&pin.vendor_path)
        .join("vendor/zen/core/expression")
        .display()
        .to_string();
    let git_sources = [
        Some(CRATES_IO),
        Some(FORK_TAG_SOURCE),
        Some("git+https://example.invalid/zen-fork.git?tag=norn-v2.0.1-11"),
        Some("git+https://example.invalid/zen-fork"),
        Some("git+https://example.invalid/zen-fork?branch=norn/v2.0.1"),
        Some("git+https://example.invalid/zen-fork?rev=1f6f794aa1d5270cfa84e561b5b3315bc5aacab6"),
        Some("git+https://example.invalid/zen-fork?tag=norn-v2.0.1-12"),
        Some("git+https://github.com/gorules/zen?tag=zen-engine-v2.0.1"),
    ];
    for bad in git_sources {
        // A registry or git source, with the vendored path still set.
        let v = check_dependencies(&with_dep_as("norn-expr", "zen-expression", None, bad));
        assert_eq!(rules_of(&v), ["zen-source"], "{bad:?}: {}", render(&v));
        // The same source as a plain (pathless) dependency.
        let pathless = edit_injected(
            &with_dep_as("norn-expr", "zen-expression", None, bad),
            "norn-expr",
            |dep| dep["path"] = Value::Null,
        );
        let v = check_dependencies(&pathless);
        assert_eq!(rules_of(&v), ["zen-source"], "{bad:?}: {}", render(&v));
    }
    for bad_path in [
        Value::Null,
        json!("/tmp/zen/core/expression"),
        json!(elsewhere),
        json!(nested),
        json!(engine_dir),
    ] {
        let metadata = edit_injected(&good, "norn-expr", |dep| {
            dep["path"] = bad_path.clone();
        });
        let v = check_dependencies(&metadata);
        assert_eq!(rules_of(&v), ["zen-source"], "{bad_path}: {}", render(&v));
    }
}

/// (a) A direct zen dependency may not turn upstream defaults back on or
/// enable any feature outside the Norn profile (e.g. `regex-deprecated`),
/// even when every required profile feature is still present; a `zen-*`
/// package outside the profile is rejected outright.
#[test]
fn zen_pin_rejects_features_outside_profile() {
    let base = with_dep("norn-expr", "zen-expression");
    assert_eq!(check_dependencies(&base), []);
    for extra in [
        "regex-deprecated",
        "runtime-rng",
        "arbitrary_precision",
        "js",
    ] {
        let metadata = edit_injected(&base, "norn-expr", |dep| {
            dep["features"]
                .as_array_mut()
                .expect("features")
                .push(json!(extra));
        });
        let v = check_dependencies(&metadata);
        assert_eq!(rules_of(&v), ["zen-profile"], "{extra}: {}", render(&v));
        assert!(v[0].message.contains(extra), "{}", render(&v));
    }
    let defaults_on = edit_injected(&base, "norn-expr", |dep| {
        dep["uses_default_features"] = json!(true);
    });
    let v = check_dependencies(&defaults_on);
    assert_eq!(rules_of(&v), ["zen-profile"], "{}", render(&v));
    for folded in [
        "metering",
        "strict-errors",
        "deterministic-maps",
        "regex-lite",
    ] {
        let metadata = edit_injected(&base, "norn-expr", |dep| {
            dep["features"] = json!([folded]);
        });
        let v = check_dependencies(&metadata);
        assert_eq!(rules_of(&v), ["zen-profile"], "{folded}: {}", render(&v));
    }
    let v = check_dependencies(&with_dep("norn-decisions", "zen-schema-resolvers"));
    assert!(rules_of(&v).contains(&"zen-profile"), "{}", render(&v));
}

const LOCK_HEAD: &str = "version = 4\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";

fn lock_with(name: &str, source: Option<&str>) -> String {
    let source = source.map_or(String::new(), |src| format!("source = \"{src}\"\n"));
    format!("{LOCK_HEAD}\n[[package]]\nname = \"{name}\"\nversion = \"2.0.1\"\n{source}")
}

/// (b) + (c) on the lockfile: every `zen-*` package must be a path package
/// (vendored): the former fork tag at its commit, another commit or tag, a
/// branch, or crates.io is rejected.
#[test]
fn zen_pin_lock_requires_vendored_path_packages() {
    let pin = zen_pin();
    let v = check_zen_lock(&lock_with("zen-expression", None), &pin).expect("parse");
    assert_eq!(v, [], "{}", render(&v));
    let fork_commit = format!("{FORK_TAG_SOURCE}#{}", pin.commit);
    let other_commit = format!("{FORK_TAG_SOURCE}#{}", "0".repeat(40));
    let other_tag = format!(
        "git+{}?tag=norn-v2.0.1-5#1d1aca0e5f30538ef9111f64a9ccf5b8f897b7ad",
        pin.repository
    );
    let branch = format!("git+{}?branch=norn/v2.0.1#{}", pin.repository, pin.commit);
    let upstream = format!(
        "git+https://github.com/{}?tag={}#{}",
        pin.upstream_repository, pin.upstream_base_tag, pin.upstream_base_commit
    );
    for bad in [
        fork_commit.as_str(),
        FORK_TAG_SOURCE,
        other_commit.as_str(),
        other_tag.as_str(),
        branch.as_str(),
        upstream.as_str(),
        CRATES_IO,
    ] {
        let v = check_zen_lock(&lock_with("zen-types", Some(bad)), &pin).expect("parse");
        assert_eq!(rules_of(&v), ["zen-lock-source"], "{bad:?}: {}", render(&v));
    }
    let v = check_zen_lock(&lock_with("zen-schema-resolvers", None), &pin).expect("parse");
    assert_eq!(rules_of(&v), ["zen-profile"], "{}", render(&v));
    let twice = format!(
        "{}\n[[package]]\nname = \"zen-types\"\nversion = \"2.0.2\"\n",
        lock_with("zen-types", None)
    );
    let v = check_zen_lock(&twice, &pin).expect("parse");
    assert_eq!(rules_of(&v), ["zen-lock-duplicate"], "{}", render(&v));
    assert!(check_zen_lock("not = [toml", &pin).is_err());
}

/// The real workspace (not an injected fixture) consumes the vendored zen:
/// `norn-expr` → `zen-expression` is a normal path dependency on its
/// vendored directory with upstream default features off and exactly its
/// profile features, every `zen-*` package in `Cargo.lock` is a path
/// package, and the vendored tree keeps its licence and crate manifests.
#[test]
fn zen_pin_real_dependency_is_vendored() {
    let metadata = metadata();
    assert_eq!(
        check_dependencies(&metadata),
        [],
        "real workspace violates the skeleton"
    );
    let expr = metadata
        .workspace_packages()
        .into_iter()
        .find(|pkg| pkg.name.as_str() == "norn-expr")
        .expect("norn-expr");
    let dep = expr
        .dependencies
        .iter()
        .find(|dep| dep.name == "zen-expression")
        .expect("norn-expr depends on zen-expression");
    assert!(
        zen_pin().is_vendored_dependency(metadata.workspace_root.as_std_path(), dep),
        "{:?} {:?}",
        dep.source,
        dep.path
    );
    assert_eq!(dep.kind, cargo_metadata::DependencyKind::Normal);
    assert!(
        !dep.uses_default_features,
        "the Norn profile disables upstream default features"
    );
    let requested: std::collections::BTreeSet<String> = dep.features.iter().cloned().collect();
    assert_eq!(
        Some(&requested),
        zen_pin().profile.get("zen-expression"),
        "norn-expr must request exactly the zen-expression Norn profile"
    );

    let lock = std::fs::read_to_string(workspace_root().join("Cargo.lock")).expect("Cargo.lock");
    let v = check_zen_lock(&lock, &zen_pin()).expect("parse Cargo.lock");
    assert_eq!(v, [], "{}", render(&v));
    assert!(
        lock.contains("name = \"zen-expression\""),
        "zen is consumed"
    );
    let v = check_zen_vendor(metadata.workspace_root.as_std_path(), &zen_pin());
    assert_eq!(v, [], "{}", render(&v));
}

/// The vendored crates are workspace members classified as
/// `Ring::Vendored`: they may use each other (single-owner exempt), but a
/// `norn-*` dependency, a banned normal/build crate, a non-vendored zen
/// source, or a zen crate outside the vendored set is reported; a banned
/// crate as a dev-dependency (native test harness) is not.
#[test]
fn vendored_zen_crates_are_classified_and_bounded() {
    let metadata = metadata();
    let pin = zen_pin();
    for krate in pin.crates.keys() {
        assert_eq!(
            norn_skeleton_guard::crate_rule(krate).map(|rule| rule.ring),
            Some(Ring::Vendored),
            "{krate}"
        );
        assert!(
            metadata
                .workspace_packages()
                .iter()
                .any(|pkg| pkg.name.as_str() == krate),
            "{krate} must be a workspace member"
        );
    }
    assert_eq!(
        check_dependencies(&with_dep("zen-engine", "zen-expression")),
        []
    );
    let v = check_dependencies(&with_dep("zen-engine", "norn-ir"));
    assert_eq!(rules_of(&v), ["norn-edge"], "{}", render(&v));
    for banned in ["tokio", "rquickjs", "reqwest", "getrandom", "rhai"] {
        let v = check_dependencies(&with_dep("zen-expression", banned));
        assert_eq!(
            rules_of(&v),
            ["vendored-forbidden"],
            "{banned}: {}",
            render(&v)
        );
        assert_eq!(
            check_dependencies(&with_dep_as("zen-expression", banned, Some("dev"), None)),
            []
        );
    }
    let v = check_dependencies(&with_dep_as(
        "zen-engine",
        "zen-expression",
        None,
        Some(FORK_TAG_SOURCE),
    ));
    assert_eq!(rules_of(&v), ["zen-source"], "{}", render(&v));
    let v = check_dependencies(&with_dep("zen-engine", "zen-schema-resolvers"));
    assert!(rules_of(&v).contains(&"zen-profile"), "{}", render(&v));
    // Outside the vendored set the single-owner rule still bites.
    let v = check_dependencies(&with_dep("norn-kernel", "zen-expression"));
    assert!(rules_of(&v).contains(&"single-owner"), "{}", render(&v));
}

/// Vendored crates' boundary files are required at the vendor root.
#[test]
fn vendored_boundary_files_live_at_the_vendor_root() {
    let pin = zen_pin();
    let empty = std::env::temp_dir().join(format!("norn-zen-layout-{}", std::process::id()));
    std::fs::create_dir_all(&empty).expect("temp root");
    let v = check_layout(&empty, &metadata());
    for krate in pin.crates.keys() {
        for file in ["README.md", "boundary.json"] {
            assert!(
                v.iter().any(|v| v.rule == "boundary-file"
                    && v.message
                        .starts_with(&format!("vendored {krate} is missing {file}"))
                    && v.message.contains(&pin.vendor_path)),
                "{krate} {file}: {}",
                render(&v)
            );
        }
    }
    #[expect(
        clippy::let_underscore_must_use,
        reason = "Best-effort temporary fixture cleanup"
    )]
    let _ = std::fs::remove_dir_all(&empty);
}

/// Writes a minimal vendored tree (licence + one manifest per crate) under a
/// fresh temporary root, for provenance guard-bites tests.
fn fake_vendor(name: &str, pin: &ZenPin) -> PathBuf {
    let root = std::env::temp_dir().join(format!("norn-zen-vendor-{}-{name}", std::process::id()));
    #[expect(
        clippy::let_underscore_must_use,
        reason = "Best-effort removal of a stale fixture; a missing directory is already clean"
    )]
    let _ = std::fs::remove_dir_all(&root);
    let vendor = root.join(&pin.vendor_path);
    std::fs::create_dir_all(&vendor).expect("vendor dir");
    std::fs::copy(
        workspace_root()
            .join(&pin.vendor_path)
            .join(&pin.license_file),
        vendor.join(&pin.license_file),
    )
    .expect("copy licence");
    for (krate, dir) in &pin.crates {
        let dir = vendor.join(dir);
        std::fs::create_dir_all(&dir).expect("crate dir");
        std::fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname = \"{krate}\"\nlicense = \"{}\"\n",
                pin.license_spdx
            ),
        )
        .expect("manifest");
    }
    root
}

/// The provenance check bites: a missing or rewritten licence, a missing
/// crate manifest, a renamed crate, or a relicensed crate is reported.
#[test]
fn zen_vendor_provenance_detects_tampering() {
    let pin = zen_pin();
    let root = fake_vendor("tamper", &pin);
    assert_eq!(check_zen_vendor(&root, &pin), []);
    let vendor = root.join(&pin.vendor_path);
    let license = vendor.join(&pin.license_file);
    let expression = vendor
        .join(&pin.crates["zen-expression"])
        .join("Cargo.toml");
    let original_license = std::fs::read(&license).expect("licence");
    let original_manifest = std::fs::read(&expression).expect("manifest");

    std::fs::write(&license, "Copyright 2023 GoRules.io\n").expect("rewrite licence");
    assert_eq!(
        rules_of(&check_zen_vendor(&root, &pin)),
        ["zen-vendor-license"]
    );
    std::fs::remove_file(&license).expect("remove licence");
    assert_eq!(
        rules_of(&check_zen_vendor(&root, &pin)),
        ["zen-vendor-license"]
    );
    std::fs::write(&license, &original_license).expect("restore licence");

    for (manifest, rule) in [
        (
            "[package]\nname = \"zen-expr\"\nlicense = \"MIT\"\n",
            "zen-vendor-crate",
        ),
        (
            "[package]\nname = \"zen-expression\"\nlicense = \"GPL-3.0\"\n",
            "zen-vendor-license",
        ),
    ] {
        std::fs::write(&expression, manifest).expect("edit manifest");
        assert_eq!(
            rules_of(&check_zen_vendor(&root, &pin)),
            [rule],
            "{manifest}"
        );
    }
    std::fs::remove_file(&expression).expect("remove manifest");
    assert_eq!(
        rules_of(&check_zen_vendor(&root, &pin)),
        ["zen-vendor-crate"]
    );
    std::fs::write(&expression, &original_manifest).expect("restore manifest");
    assert_eq!(check_zen_vendor(&root, &pin), []);
    #[expect(
        clippy::let_underscore_must_use,
        reason = "Best-effort temporary fixture cleanup"
    )]
    let _ = std::fs::remove_dir_all(&root);
}

/// The provenance is recorded consistently: the root `Cargo.toml` takes each
/// workspace zen crate from its vendored path and names no zen git source,
/// `deny.toml` admits no git source, the fork ledger's "Vendored" row names
/// the vendor path, tag, commit, and import tree, and the tree gate's
/// consumer list covers every crate with a direct `zen-*` dependency (so a
/// new consumer is gated the moment it lands).
#[test]
fn zen_pin_is_recorded_consistently() {
    let pin = zen_pin();
    let root = std::fs::read_to_string(workspace_root().join("Cargo.toml")).expect("Cargo.toml");
    for krate in ["zen-expression", "zen-engine"] {
        let entry = format!(
            "{krate} = {{ path = \"{}/{}\", default-features = false }}",
            pin.vendor_path, pin.crates[krate]
        );
        assert!(
            root.contains(&entry),
            "root Cargo.toml must declare `{entry}`"
        );
    }
    assert!(
        !root.contains("example.invalid/zen-fork") && !root.contains("gorules/zen"),
        "root Cargo.toml must not take zen from git"
    );
    let deny: toml::Table = std::fs::read_to_string(workspace_root().join("deny.toml"))
        .expect("deny.toml")
        .parse()
        .expect("deny.toml parses");
    let allow_git = deny
        .get("sources")
        .and_then(|sources| sources.get("allow-git"))
        .and_then(toml::Value::as_array)
        .map_or(0, Vec::len);
    assert_eq!(allow_git, 0, "deny.toml must not admit a git source");
    let provenance: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(workspace_root().join("vendor/zen/provenance.json"))
            .expect("vendor provenance"),
    )
    .expect("vendor provenance JSON");
    assert_eq!(provenance["vendor"]["path"], pin.vendor_path);
    assert_eq!(provenance["vendor"]["import_tree"], pin.import_tree);
    assert_eq!(provenance["fork"]["tag"], pin.tag);
    assert_eq!(provenance["fork"]["commit"], pin.commit);

    let metadata = metadata();
    let members: std::collections::BTreeSet<&str> = metadata
        .workspace_packages()
        .iter()
        .map(|pkg| pkg.name.as_str())
        .collect();
    for consumer in &pin.consumers {
        assert!(
            members.contains(consumer.as_str()),
            "unknown consumer {consumer}"
        );
    }
    for pkg in metadata.workspace_packages() {
        if pkg
            .dependencies
            .iter()
            .any(|dep| dep.name.starts_with("zen-"))
            && !pin.crates.contains_key(pkg.name.as_str())
        {
            assert!(
                pin.consumers.iter().any(|c| c == pkg.name.as_str()),
                "`{}` depends on zen but is not a tree_gate consumer in zen-pin.json",
                pkg.name
            );
        }
    }
}

/// The tree-gate lists are required and non-empty, so a pin file that loses
/// its ban lists cannot make the gate pass vacuously.
#[test]
fn zen_pin_requires_tree_gate_lists() {
    let pin = zen_pin();
    assert!(!pin.forbidden.is_empty() && !pin.forbidden_wasm32.is_empty());
    assert!(pin.forbidden.iter().any(|c| c == "tokio"));
    assert!(pin.forbidden_wasm32.iter().any(|c| c == "getrandom"));
    let base: Value = serde_json::from_str(norn_skeleton_guard::ZEN_PIN_JSON).expect("pin json");
    for key in ["consumers", "forbidden", "forbidden_wasm32"] {
        for replacement in [None, Some(json!([])), Some(json!("tokio"))] {
            let mut doc = base.clone();
            let gate = doc["tree_gate"].as_object_mut().expect("tree_gate");
            match &replacement {
                None => {
                    gate.remove(key);
                }
                Some(value) => {
                    gate.insert(key.to_owned(), value.clone());
                }
            }
            assert!(
                ZenPin::parse(&doc.to_string()).is_err(),
                "{key} = {replacement:?} must be rejected"
            );
        }
    }
}

/// Provenance fields are required and well-formed, so a pin file cannot
/// drop or blur where the vendored tree came from.
#[test]
fn zen_pin_requires_provenance_fields() {
    let base: Value = serde_json::from_str(norn_skeleton_guard::ZEN_PIN_JSON).expect("pin json");
    let edits: [(&str, Value); 13] = [
        ("/tag", json!("norn-v2.0.1-11")),
        ("/vendor/import_tree", json!("e8beb49")),
        ("/vendor/path", json!("../zen")),
        ("/vendor/path", json!("/vendor/zen")),
        ("/vendor/license/copyright", json!("")),
        ("/vendor/license/file", json!("../LICENSE")),
        ("/vendor/crates/zen-types", json!("core/../../types")),
        ("/fork/tag", json!("v2.0.1")),
        (
            "/fork/commit",
            json!("1F6F794AA1D5270CFA84E561B5B3315BC5AACAB6"),
        ),
        ("/upstream/base_tag", json!("v2.0.1")),
        ("/upstream/base_commit", json!("6c0fbab")),
        ("/vendor/crates", json!({})),
        ("/profile/zen-schema-resolvers", json!([])),
    ];
    for (pointer, value) in edits {
        let mut doc = base.clone();
        let (parent, key) = pointer.rsplit_once('/').expect("pointer");
        doc.pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("parent object")
            .insert(key.to_owned(), value.clone());
        assert!(
            ZenPin::parse(&doc.to_string()).is_err(),
            "{pointer} = {value} must be rejected"
        );
    }
    for pointer in [
        "/tag",
        "/vendor/import_tree",
        "/fork/commit",
        "/upstream/base_tag",
    ] {
        let mut doc = base.clone();
        let (parent, key) = pointer.rsplit_once('/').expect("pointer");
        doc.pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("parent object")
            .remove(key);
        assert!(
            ZenPin::parse(&doc.to_string()).is_err(),
            "missing {pointer} must be rejected"
        );
    }
}

fn guard_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Runs `scripts/zen-dependency-tree.sh` against a fixture `cargo tree`
/// output (both targets) and an optional pin override; returns success and
/// combined output.
fn run_tree_gate(fixture: &str, pin_json: Option<&str>, name: &str) -> (bool, String) {
    let dir =
        std::env::temp_dir().join(format!("norn-zen-tree-gate-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let fixture_path = dir.join("tree.txt");
    std::fs::write(&fixture_path, fixture).expect("write fixture");
    let pin_path = match pin_json {
        Some(json) => {
            let path = dir.join("zen-pin.json");
            std::fs::write(&path, json).expect("write pin");
            path
        }
        None => guard_dir().join("zen-pin.json"),
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "test/CI-only guard exercising its own CI shell gate; not a runtime capability"
    )]
    let output = std::process::Command::new("bash")
        .arg(guard_dir().join("scripts/zen-dependency-tree.sh"))
        .arg(&pin_path)
        .env("ZEN_TREE_FIXTURE", &fixture_path)
        .output()
        .expect("run zen-dependency-tree.sh (needs bash + jq)");
    #[expect(
        clippy::let_underscore_must_use,
        reason = "Best-effort temporary fixture cleanup; a missing directory is already clean"
    )]
    let _ = std::fs::remove_dir_all(&dir);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    (output.status.success(), text)
}

/// A `cargo tree --prefix none -f '{p}|{f}'` fixture with zen-engine and
/// zen-expression both selected: zen-expression and zen-types appear more
/// than once (shared by norn-expr and zen-engine), once with cargo's `(*)`
/// dedupe marker. `overrides` replaces a zen package's feature list.
fn both_zen_fixture(overrides: &[(&str, &str)], extra: &[&str]) -> String {
    let pin = zen_pin();
    // The script derives the workspace root from its own location in
    // fixture mode, so vendored rows use the canonical root.
    let root = workspace_root();
    let src_of = |krate: &str| -> String {
        format!(
            "({})",
            pin.crate_dir(&root, krate)
                .expect("vendored crate")
                .display()
        )
    };
    let features = |krate: &str| -> String {
        overrides
            .iter()
            .find(|(name, _)| *name == krate)
            .map_or_else(
                || {
                    pin.profile[krate]
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(",")
                },
                |(_, f)| (*f).to_owned(),
            )
    };
    let (engine, expression, types, tmpl, macros) = (
        src_of("zen-engine"),
        src_of("zen-expression"),
        src_of("zen-types"),
        src_of("zen-tmpl"),
        src_of("zen-macros"),
    );
    let mut lines = vec![
        "norn-expr v0.1.0 (/w/crates/norn-expr)|".to_owned(),
        "norn-decisions v0.1.0 (/w/crates/norn-decisions)|".to_owned(),
        format!("zen-engine v2.0.1 {engine}|{}", features("zen-engine")),
        format!(
            "zen-expression v2.0.1 {expression}|{}",
            features("zen-expression")
        ),
        format!(
            "zen-expression v2.0.1 {expression}|{} (*)",
            features("zen-expression")
        ),
        format!("zen-types v2.0.1 {types}|{}", features("zen-types")),
        format!("zen-types v2.0.1 {types}|{}", features("zen-types")),
        format!("zen-types v2.0.1 {types}|{} (*)", features("zen-types")),
        format!("zen-tmpl v2.0.1 {tmpl}|{}", features("zen-tmpl")),
        format!("zen-macros v2.0.1 (proc-macro) {macros}|"),
        "serde v1.0.228|default,derive,std".to_owned(),
    ];
    lines.extend(extra.iter().map(|line| (*line).to_owned()));
    lines.join("\n") + "\n"
}

/// The gate passes on a tree where zen-engine and zen-expression share zen
/// packages (repeated rows, `(*)` markers), and fails on feature drift, a
/// banned crate, or a pin file whose ban list is gone.
#[test]
fn zen_pin_tree_gate_handles_shared_zen_packages() {
    let (ok, out) = run_tree_gate(&both_zen_fixture(&[], &[]), None, "good");
    assert!(ok, "{out}");
    assert!(out.contains("checking 7 banned crates"), "{out}");
    assert!(out.contains("checking 8 banned crates"), "{out}");
    assert!(out.contains("ok zen-engine ["), "{out}");

    let drift = both_zen_fixture(
        &[(
            "zen-expression",
            "deterministic-maps,metering,regex-deprecated,regex-lite",
        )],
        &[],
    );
    let (ok, out) = run_tree_gate(&drift, None, "drift");
    assert!(!ok && out.contains("regex-deprecated"), "{out}");

    let (ok, out) = run_tree_gate(
        &both_zen_fixture(&[], &["reqwest v0.12.24|default"]),
        None,
        "reqwest",
    );
    assert!(!ok && out.contains("forbidden crate `reqwest`"), "{out}");

    let (ok, out) = run_tree_gate(
        &both_zen_fixture(&[], &["getrandom v0.3.4|wasm_js"]),
        None,
        "getrandom",
    );
    assert!(
        !ok && out.contains("wasm32-unknown-unknown: forbidden crate `getrandom`"),
        "{out}"
    );
    assert!(
        !out.contains("native-fixture: forbidden crate `getrandom`"),
        "{out}"
    );

    // A zen package resolved from the former fork tag, or from a path
    // outside its vendored directory, fails even with profile features.
    let pin = zen_pin();
    let profiled_types = pin.profile["zen-types"]
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join(",");
    let fork_row = format!(
        "zen-types v2.0.1 (https://example.invalid/zen-fork?tag={}#{})|{profiled_types}",
        pin.tag,
        pin.commit.get(..8).expect("40-hex commit")
    );
    let elsewhere_row = format!("zen-types v2.0.1 (/tmp/zen/core/types)|{profiled_types}");
    for (name, row) in [("fork", fork_row), ("elsewhere", elsewhere_row)] {
        let (ok, out) = run_tree_gate(&both_zen_fixture(&[], &[row.as_str()]), None, name);
        assert!(
            !ok && out.contains("is not the vendored crate"),
            "{name}: {out}"
        );
    }

    let (ok, out) = run_tree_gate(
        &both_zen_fixture(&[], &["zen-schema-resolvers v2.0.1|"]),
        None,
        "unprofiled",
    );
    assert!(!ok && out.contains("zen-schema-resolvers"), "{out}");

    let mut no_bans: Value =
        serde_json::from_str(norn_skeleton_guard::ZEN_PIN_JSON).expect("pin json");
    no_bans["tree_gate"]
        .as_object_mut()
        .expect("tree_gate")
        .remove("forbidden");
    let (ok, out) = run_tree_gate(
        &both_zen_fixture(&[], &[]),
        Some(&no_bans.to_string()),
        "nobans",
    );
    assert!(!ok, "missing ban list must fail the gate: {out}");
    no_bans["tree_gate"]["forbidden"] = json!([]);
    let (ok, out) = run_tree_gate(
        &both_zen_fixture(&[], &[]),
        Some(&no_bans.to_string()),
        "emptybans",
    );
    assert!(!ok, "empty ban list must fail the gate: {out}");
}

#[test]
fn allowlists_match_frozen_baseline() {
    let baseline =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("baseline.json"))
            .expect("read baseline.json");
    let v = check_baseline(&baseline).expect("parse baseline");
    assert_eq!(v, [], "baseline drift:\n{}", render(&v));
}

#[test]
fn guard_detects_allowlist_growth_beyond_baseline() {
    let baseline =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("baseline.json"))
            .expect("read baseline.json");
    let mut value: Value = serde_json::from_str(&baseline).expect("json");
    assert_eq!(value["norn_edges"], json!([]));
    assert_eq!(value["third_party"], json!([]));
    assert_eq!(value["norn_ir_validators"], json!([]));
    value["norn_ir_validators"]
        .as_array_mut()
        .expect("validators")
        .push(json!("lib.rs::validate_extra"));
    // Against the empty real allowlists, a baseline entry is stale.
    let v = check_baseline(&value.to_string()).expect("parse");
    assert_eq!(rules_of(&v), ["stale-baseline"], "{}", render(&v));

    // Against a synthetic allowlist, an entry missing from baseline.json is
    // reported as `allowlist-grew` alongside any stale baseline entry.
    let v = check_baseline_against(
        &value.to_string(),
        &[],
        &[("norn-canonical", "base64", "synthetic growth")],
        &[],
    )
    .expect("parse");
    assert_eq!(
        rules_of(&v),
        ["allowlist-grew", "stale-baseline"],
        "{}",
        render(&v)
    );
}

#[test]
fn guard_detects_dependency_on_unscoped_or_tooling_crates() {
    let v = check_dependencies(&with_dep("norn-kernel", "norn-analytics-duckdb"));
    assert_eq!(rules_of(&v), ["ring0-unlisted"], "{}", render(&v));
    for kind in [None, Some("dev"), Some("build")] {
        let v = check_dependencies(&with_dep_as("norn-cli", "norn-skeleton-guard", kind, None));
        assert_eq!(rules_of(&v), ["guard-dependency"], "{}", render(&v));
    }
}

/// The guard's nextest config (its own workspace root) keeps the root's pinned `ci`
/// profile: same retries, timeouts and test report.
#[test]
fn the_guard_runs_the_root_ci_profile() {
    let profile = |path: PathBuf| -> toml::Value {
        let text = std::fs::read_to_string(&path).expect("nextest config");
        let config: toml::Table = toml::from_str(&text).expect("nextest toml");
        config["profile"]["ci"].clone()
    };
    assert_eq!(
        profile(Path::new(env!("CARGO_MANIFEST_DIR")).join(".config/nextest.toml")),
        profile(workspace_root().join(".config/nextest.toml")),
    );
}

/// The guard is its own workspace: the root workspace does not hold it, and its own
/// metadata resolves from its own manifest and lockfile, never the root's.
#[test]
fn the_guard_is_its_own_workspace() {
    let root = metadata();
    assert!(
        root.workspace_packages()
            .iter()
            .all(|pkg| pkg.name.as_str() != norn_skeleton_guard::GUARD_CRATE),
        "the root workspace must not list the guard"
    );
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let own = MetadataCommand::new()
        .manifest_path(&manifest)
        .no_deps()
        .exec()
        .expect("guard metadata");
    assert_eq!(
        own.workspace_root.as_std_path(),
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .canonicalize()
            .expect("guard dir"),
        "the guard's workspace root must be its own directory"
    );
    assert!(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("Cargo.lock")
            .is_file(),
        "the guard keeps its own lockfile"
    );
}

#[test]
fn test_support_crates_are_dev_dependencies_only() {
    for kind in [None, Some("build")] {
        let v = check_dependencies(&with_dep_as("norn-kernel", "norn-testkit", kind, None));
        assert_eq!(rules_of(&v), ["test-support-dev-only"], "{}", render(&v));
        let v = check_dependencies(&with_dep_as("norn-cli", "norn-testkit", kind, None));
        assert_eq!(rules_of(&v), ["test-support-dev-only"], "{}", render(&v));
    }
    assert_eq!(
        check_dependencies(&with_dep_as(
            "norn-decisions",
            "norn-testkit",
            Some("dev"),
            None
        )),
        []
    );
    // Its own third-party dependencies are an exhaustive list.
    for dep in ["reqwest", "tokio", "serde"] {
        let v = check_dependencies(&with_dep("norn-testkit", dep));
        assert!(
            rules_of(&v).contains(&"test-support-unlisted"),
            "{dep}: {}",
            render(&v)
        );
    }
    assert_eq!(
        check_dependencies(&with_dep_as(
            "norn-testkit",
            "serde_json",
            Some("dev"),
            None
        )),
        []
    );
    // The test-support crate's own `norn-*` edges still follow the table.
    // 2026-10-14: real-cell Quint replay may use cell only in test code.
    for kind in [None, Some("build")] {
        let v = check_dependencies(&with_dep_as("norn-testkit", "norn-cell", kind, None));
        assert_eq!(rules_of(&v), ["norn-dev-only-edge"], "{}", render(&v));
    }
    assert_eq!(
        check_dependencies(&with_dep_as("norn-testkit", "norn-cell", Some("dev"), None)),
        []
    );
}

#[test]
fn guard_detects_new_norn_ir_validator_and_stale_allowlist() {
    let mut found = pub_validate_fns(&workspace_root().join("crates/norn-ir/src")).expect("scan");
    assert_eq!(found.len(), 0, "norn-ir has no validate_* left: {found:?}");
    found.insert("lib.rs::validate_new_thing".to_owned());
    let v = check_norn_ir_validators(&found);
    assert_eq!(rules_of(&v), ["norn-ir-validate"], "{}", render(&v));

    // The stale-entry rule, against a synthetic allowlist.
    let removed = "sealing.rs::validate_seal_upgrade";
    let v = check_validators_against(&found, &["lib.rs::validate_new_thing", removed]);
    assert_eq!(rules_of(&v), ["stale-allowlist"], "{}", render(&v));
    assert!(v[0].message.contains(removed));
}

#[test]
#[ignore = "enforced in CI by the `public-api-boundary` job (cargo public-api needs nightly rustdoc JSON); plan issue #2502"]
fn no_zen_types_in_expr_or_decisions_public_api() {}

/// `cargo metadata` with the resolve graph (transitive dependencies).
fn resolved_metadata() -> Metadata {
    MetadataCommand::new()
        .manifest_path(workspace_root().join("Cargo.toml"))
        .exec()
        .expect("cargo metadata")
}

/// Every resolved `zen-*` package, transitive and dev included, is the
/// vendored crate; a source-less copy elsewhere or a git copy is reported.
#[test]
fn zen_pin_resolved_packages_are_the_vendored_crates() {
    let pin = zen_pin();
    let metadata = resolved_metadata();
    let v = check_zen_packages(&metadata, &pin);
    assert_eq!(v, [], "{}", render(&v));
    assert!(
        metadata
            .packages
            .iter()
            .any(|p| p.name.as_str() == "zen-types"),
        "zen-types resolves"
    );
    let mut value = serde_json::to_value(&metadata).expect("serialize metadata");
    let packages = value["packages"].as_array_mut().expect("packages");
    let original = packages
        .iter()
        .find(|p| p["name"] == "zen-types")
        .cloned()
        .expect("zen-types package");
    let mut elsewhere = original.clone();
    elsewhere["id"] = json!("path+file:///tmp/zen/core/types#zen-types@2.0.1");
    elsewhere["manifest_path"] = json!("/tmp/zen/core/types/Cargo.toml");
    let mut from_git = original;
    from_git["id"] =
        json!("git+https://example.invalid/zen-fork?tag=norn-v2.0.1-11#zen-types@2.0.1");
    from_git["source"] = json!(FORK_TAG_SOURCE);
    packages.push(elsewhere);
    packages.push(from_git);
    let tampered: Metadata = serde_json::from_value(value).expect("deserialize metadata");
    let v = check_zen_packages(&tampered, &pin);
    assert_eq!(
        rules_of(&v),
        ["zen-package-source", "zen-package-source"],
        "{}",
        render(&v)
    );
}

#[test]
fn ring0_stays_io_free_transitively() {
    let metadata = resolved_metadata();
    let violations = check_ring0_io_free(&metadata);
    assert_eq!(violations, [], "{}", render(&violations));
    // The native dev host does reach tokio, so the check has teeth.
    assert!(
        metadata
            .packages
            .iter()
            .any(|pkg| pkg.name.as_str() == "tokio"),
        "tokio is in the workspace graph (norn-api)"
    );
}

#[test]
fn guard_detects_ring0_reaching_io_transitively() {
    let mut value = serde_json::to_value(resolved_metadata()).expect("serialize metadata");
    let package_id = |name: &str| -> Value {
        value["packages"]
            .as_array()
            .expect("packages")
            .iter()
            .find(|pkg| pkg["name"] == name)
            .map(|pkg| pkg["id"].clone())
            .expect("package present")
    };
    let kernel = package_id("norn-kernel");
    let tokio = package_id("tokio");
    let nodes = value["resolve"]["nodes"].as_array_mut().expect("nodes");
    let node = nodes
        .iter_mut()
        .find(|node| node["id"] == kernel)
        .expect("kernel node");
    node["deps"].as_array_mut().expect("deps").push(
        json!({ "name": "tokio", "pkg": tokio, "dep_kinds": [{ "kind": null, "target": null }] }),
    );
    let metadata: Metadata = serde_json::from_value(value).expect("metadata");
    let violations = check_ring0_io_free(&metadata);
    assert!(
        violations
            .iter()
            .any(|v| v.rule == "ring0-io-transitive" && v.message.contains("norn-kernel")),
        "{}",
        render(&violations)
    );
}

#[test]
fn guard_detects_unresolved_metadata_for_io_check() {
    let violations = check_ring0_io_free(&metadata());
    assert_eq!(violations.len(), 1, "{}", render(&violations));
    assert_eq!(violations[0].rule, "ring0-io-unresolved");
}

#[test]
fn graph_library_edges_follow_the_pure_boundary() {
    for consumer in ["norn-checker", "norn-projections"] {
        let violations = check_dependencies(&with_dep(consumer, "norn-graph"));
        assert_eq!(violations, [], "{}", render(&violations));
    }
    let violations = check_dependencies(&with_dep("norn-api", "norn-graph"));
    assert!(rules_of(&violations).contains(&"norn-edge"));
    for host in ["norn-cell", "norn-api"] {
        let violations = check_dependencies(&with_dep("norn-graph", host));
        assert!(
            rules_of(&violations).contains(&"norn-edge"),
            "{}",
            render(&violations)
        );
    }
    let violations = check_dependencies(&with_dep("norn-graph", "tokio"));
    assert!(
        rules_of(&violations).contains(&"ring0-host"),
        "{}",
        render(&violations)
    );
}

/// Public boundary data must retain the executable dependency policy exactly.
#[test]
fn machine_boundaries_match_dependency_policy() {
    for rule in norn_skeleton_guard::CRATES {
        if rule.ring == norn_skeleton_guard::Ring::Vendored {
            continue;
        }
        let path = workspace_root()
            .join("crates")
            .join(rule.name)
            .join("boundary.json");
        let doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("boundary"))
                .expect("boundary JSON");
        assert_eq!(doc["name"], rule.name);
        assert_eq!(doc["ring"], format!("{:?}", rule.ring));
        assert_eq!(doc["allowed_norn"], serde_json::json!(rule.allowed_norn));
        assert_eq!(doc["dev_only_norn"], serde_json::json!(rule.dev_only_norn));
        assert_eq!(doc["third_party"], serde_json::json!(rule.third_party));
    }
}

#[test]
fn symcc_has_exactly_one_direct_owner() {
    assert_eq!(
        check_dependencies(&with_dep("norn-authz", "cedar-policy-symcc")),
        []
    );
    for owner in ["norn-kernel", "norn-checker", "norn-cli", "norn-cell"] {
        let violations = check_dependencies(&with_dep(owner, "cedar-policy-symcc"));
        assert!(
            rules_of(&violations).contains(&"single-owner"),
            "{}",
            render(&violations)
        );
    }
}

#[test]
fn datalog_contract_has_no_checker_or_host_dependency_permission() {
    for dependency in ["norn-checker", "norn-kernel", "norn-cell"] {
        let violations = check_dependencies(&with_dep("norn-datalog", dependency));
        assert!(
            rules_of(&violations).contains(&"norn-edge"),
            "{}",
            render(&violations)
        );
    }
    let violations = check_dependencies(&with_dep("norn-datalog", "tokio"));
    assert!(
        rules_of(&violations).contains(&"ring0-host"),
        "{}",
        render(&violations)
    );
}
