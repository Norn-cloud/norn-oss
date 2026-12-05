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

mod common;

use common::render;

use std::path::{Path, PathBuf};

use cargo_metadata::{Metadata, MetadataCommand};
use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, check_tzdb_bundles_against};
use norn_skeleton_guard::{
    NON_CARGO_SURFACES, Violation, ZenPin, check_baseline, check_baseline_against,
    check_dependencies, check_layout, check_norn_ir_validators, check_ring0_io_free,
    check_validators_against, check_zen_lock, check_zen_packages, check_zen_vendor,
    pub_validate_fns, raw_json_byte_calls,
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
fn required_surface_boundary_files_are_enforced() {
    let dir = tempfile::tempdir().expect("layout fixture");
    let mut metadata = metadata();
    metadata.workspace_members.clear();
    let missing = NON_CARGO_SURFACES
        .len()
        .checked_mul(2)
        .expect("bounded surface count");
    assert_eq!(check_layout(dir.path(), &metadata).len(), missing);
    for surface in NON_CARGO_SURFACES {
        let path = dir.path().join(surface);
        std::fs::create_dir_all(&path).expect("surface");
        std::fs::write(path.join("README.md"), "").expect("README");
        std::fs::write(path.join("boundary.json"), "").expect("boundary");
    }
    assert_eq!(check_layout(dir.path(), &metadata), []);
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
}

fn assert_native_diagnostic(metadata: &Metadata, fragments: &[&str]) {
    let violations = check_dependencies(metadata);
    assert!(
        violations
            .iter()
            .any(|v| v.rule == "norn-cell-native-feature"
                && fragments.iter().all(|text| v.message.contains(text))),
        "{}",
        render(&violations)
    );
}

#[test]
fn guard_enforces_norn_cell_native_dependencies_are_optional_normal_dependencies() {
    let base = metadata();
    assert_eq!(check_dependencies(&base), []);
    for (field, value) in [("optional", json!(false)), ("kind", json!("build"))] {
        let edited = edit_dependency(&base, "norn-cell", "rusqlite", |sqlite| {
            sqlite[field] = value;
        });
        assert_native_diagnostic(&edited, &["rusqlite", "optional normal"]);
    }
}

#[test]
fn guard_enforces_norn_cell_native_is_default_and_only_native_exposure() {
    let base = metadata();
    let wrong_default = edit_package(&base, "norn-cell", |pkg| {
        pkg["features"]["default"] = json!([]);
    });
    assert_native_diagnostic(&wrong_default, &["default ="]);
    let missing_dependency = edit_package(&base, "norn-cell", |pkg| {
        pkg["features"]["native"]
            .as_array_mut()
            .expect("native feature")
            .retain(|feature| feature != "dep:object_store");
    });
    assert_native_diagnostic(&missing_dependency, &["object_store"]);
    let leak = edit_package(&base, "norn-cell", |pkg| {
        pkg["features"]["portable"] = json!(["dep:tempfile"]);
    });
    assert_native_diagnostic(&leak, &["portable", "tempfile"]);
}

#[test]
fn guard_refuses_temporal_clock_and_locale_features() {
    let base = metadata();
    assert_eq!(check_dependencies(&base), []);
    let cases: [(bool, &[&str]); 4] = [
        (true, &["std"]),
        (false, &["std", "tz-system"]),
        (false, &["std", "tzdb-zoneinfo"]),
        (false, &["std", "tzdb-bundle-always"]),
    ];
    for (defaults, features) in cases {
        let changed = edit_dependency(&base, "norn-expr", "jiff", |dependency| {
            dependency["uses_default_features"] = json!(defaults);
            dependency["features"] = json!(features);
        });
        let violations = check_dependencies(&changed);
        assert!(
            rules_of(&violations).contains(&"norn-expr-temporal-features"),
            "{features:?}: {}",
            render(&violations)
        );
    }
}

#[test]
fn guard_requires_pinned_std_only_timezone_reader() {
    let base = metadata();
    assert_eq!(check_dependencies(&base), []);
    for (field, value, rule) in [
        (
            "uses_default_features",
            json!(true),
            "norn-expr-temporal-features",
        ),
        (
            "features",
            json!(["std", "serde"]),
            "norn-expr-temporal-features",
        ),
        ("req", json!("^0.2.37"), "norn-expr-timezone-features"),
    ] {
        let edited = edit_dependency(&base, "norn-expr", "jiff", |dep| dep[field] = value);
        assert!(
            rules_of(&check_dependencies(&edited)).contains(&rule),
            "{field}"
        );
    }
    for consumer in ["norn-expr", "zen-expression"] {
        let violations = check_dependencies(&with_dep(consumer, "jiff-tzdb"));
        assert!(
            rules_of(&violations).contains(&"norn-expr-timezone-features"),
            "{consumer}: {}",
            render(&violations)
        );
    }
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

    let mut bad_magic = good_bytes.clone();
    *bad_magic.first_mut().ok_or("missing byte 0")? = b'X';
    for (bytes, release, count, reason) in [
        (bad_magic.as_slice(), pin.release, pin.zone_count, "magic"),
        (
            good_bytes.as_slice(),
            "2099z",
            pin.zone_count,
            "embedded release",
        ),
        (
            good_bytes.as_slice(),
            pin.release,
            598,
            "expected 598 zones",
        ),
    ] {
        assert!(
            validate_bundle_structure(bytes, release, count).is_err_and(|e| e.contains(reason)),
            "{reason}"
        );
    }

    let mut factory_bundle = b"NTZDB01\0".to_vec();
    factory_bundle.extend([5_u8, 0, 0, 0]);
    factory_bundle.extend([1_u32, 7, 44].into_iter().flat_map(u32::to_le_bytes));
    factory_bundle.extend_from_slice(b"2025b");
    factory_bundle.extend([0_u32, 7, 0, 44].into_iter().flat_map(u32::to_le_bytes));
    let mut tzif_44 = b"TZif2\0".to_vec();
    tzif_44.resize(44, 0);
    factory_bundle.extend_from_slice(b"Factory");
    factory_bundle.extend_from_slice(&tzif_44);
    assert!(
        validate_bundle_structure(&factory_bundle, "2025b", 1)
            .is_err_and(|e| e.contains("Factory"))
    );
    Ok(())
}

fn tzdb_rust_constants(sha: [&str; 2], paths: [&str; 2]) -> String {
    let [sha25, sha26] = sha;
    let [inc25, inc26] = paths;
    format!(
        r#"
        pub const TZDB_RELEASE_2025B: &str = "2025b";
        pub const TZDB_RELEASE_2026C: &str = "2026c";
        pub const TZDB_SHA256_2025B: &str = "{sha25}";
        pub const TZDB_SHA256_2026C: &str = "{sha26}";
        const BUILTIN_2025B_BYTES: &[u8] = include_bytes!("{inc25}");
        const BUILTIN_2026C_BYTES: &[u8] = include_bytes!("{inc26}");
        struct TzdbBundle;
    "#
    )
}

fn tzdb_rust_impl(target: &str, releases: [&str; 2], decoy: &str) -> String {
    let [first, second] = releases;
    let loader = |release: &str, data: &str, before_init: &str| {
        let data = data.to_ascii_uppercase();
        format!(
            r"
            pub fn v{release}() -> &'static Self {{
                {before_init}
                static BUNDLE: OnceLock<TzdbBundle> = OnceLock::new();
                BUNDLE.get_or_init(|| Self::from_bytes_verified(BUILTIN_{data}_BYTES, TZDB_SHA256_{data}).unwrap_or_else(|_| Self::fail_closed_empty()))
            }}
        "
        )
    };
    format!(
        "impl {target} {{ {} {} }}",
        loader("2025b", first, decoy),
        loader("2026c", second, "")
    )
}

type FixtureResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct TzdbFixture {
    dir: tempfile::TempDir,
    rust: PathBuf,
}

impl TzdbFixture {
    fn new() -> FixtureResult<Self> {
        let dir = tempfile::tempdir()?;
        let rust = dir.path().join("crates/norn-expr/src/tzdb.rs");
        std::fs::create_dir_all(rust.parent().ok_or("rust parent")?)?;
        Ok(Self { dir, rust })
    }

    fn write_and_check(&self, source: &str) -> FixtureResult<Vec<Violation>> {
        std::fs::write(&self.rust, source)?;
        Ok(check_tzdb_bundles_against(
            self.dir.path(),
            PINNED_TZDB_BUNDLES,
        ))
    }
}

#[test]
fn guard_detects_tzdb_digest_source_and_swapped_rust_pins() -> FixtureResult {
    let [pin, pin_26, ..] = PINNED_TZDB_BUNDLES else {
        return Err("expected both TZDB pins".into());
    };
    let mut tampered = std::fs::read(workspace_root().join(pin.path))?;
    if let Some(last) = tampered.last_mut() {
        *last ^= 0xff;
    }
    let fixture = TzdbFixture::new()?;
    let bundle_dest = fixture.dir.path().join(pin.path);
    std::fs::create_dir_all(bundle_dest.parent().ok_or("bundle parent")?)?;
    std::fs::write(&bundle_dest, &tampered)?;

    let source_dest = fixture.dir.path().join(pin.source_json);
    std::fs::create_dir_all(source_dest.parent().ok_or("source parent")?)?;
    std::fs::write(
        &source_dest,
        r#"{"releaseId":"2025b","crateVersion":"0.1.9","crateSha256":"bad","files":[]}"#,
    )?;
    std::fs::write(&fixture.rust, format!("// {}\n", pin.sha256))?;
    let violations = check_tzdb_bundles_against(fixture.dir.path(), &[*pin]);
    let rules = rules_of(&violations);
    for rule in ["tzdb-bundle-digest", "tzdb-source-pin", "tzdb-rust-pin"] {
        assert!(rules.contains(&rule), "{rule}: {}", render(&violations));
    }

    let good_impl = tzdb_rust_impl("TzdbBundle", ["2025b", "2026c"], "");
    for (name, sha, paths) in [
        (
            "SHA-256 constants",
            [pin_26.sha256, pin.sha256],
            [pin.include_rel_path, pin_26.include_rel_path],
        ),
        (
            "include paths",
            [pin.sha256, pin_26.sha256],
            [pin_26.include_rel_path, pin.include_rel_path],
        ),
    ] {
        let src = tzdb_rust_constants(sha, paths) + &good_impl;
        let violations = fixture.write_and_check(&src)?;
        assert!(
            rules_of(&violations).contains(&"tzdb-rust-pin"),
            "swapped {name}: {}",
            render(&violations)
        );
    }
    Ok(())
}

fn pinned_tzdb_constants() -> FixtureResult<String> {
    let [pin, pin_26, ..] = PINNED_TZDB_BUNDLES else {
        return Err("expected both TZDB pins".into());
    };
    Ok(tzdb_rust_constants(
        [pin.sha256, pin_26.sha256],
        [pin.include_rel_path, pin_26.include_rel_path],
    ))
}

#[test]
fn guard_rejects_decoy_and_non_inherent_tzdb_loaders() -> FixtureResult {
    let fixture = TzdbFixture::new()?;
    let constants = pinned_tzdb_constants()?;
    let decoy = "let _ = Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B);";
    for (name, implementation) in [
        (
            "decoy statement",
            tzdb_rust_impl("TzdbBundle", ["2026c", "2026c"], decoy),
        ),
        (
            "non-TzdbBundle impl",
            tzdb_rust_impl("DecoyBundle", ["2025b", "2026c"], ""),
        ),
    ] {
        let violations = fixture.write_and_check(&format!("{constants}{implementation}"))?;
        assert!(
            rules_of(&violations).contains(&"tzdb-rust-pin"),
            "{name}: {}",
            render(&violations)
        );
    }
    Ok(())
}

#[test]
fn guard_rejects_cfg_gated_and_qualified_wrong_tzdb_loaders() -> FixtureResult {
    let fixture = TzdbFixture::new()?;
    let constants = pinned_tzdb_constants()?;
    let inherent = tzdb_rust_impl("TzdbBundle", ["2025b", "2026c"], "");
    let correct = tzdb_rust_impl("crate::tzdb::TzdbBundle", ["2025b", "2026c"], "");
    let wrong = tzdb_rust_impl("crate::tzdb::TzdbBundle", ["2025b", "2025b"], "");
    let gated_constant = constants.replace(
        "pub const TZDB_SHA256_2025B",
        "#[cfg(any())] pub const TZDB_SHA256_2025B",
    );
    for (name, source) in [
        (
            "cfg-gated impl and live qualified wrong impl",
            format!("{constants} #[cfg(any())] {inherent} {wrong}"),
        ),
        ("cfg-gated const", format!("{gated_constant}{correct}")),
    ] {
        let violations = fixture.write_and_check(&source)?;
        assert!(
            rules_of(&violations).contains(&"tzdb-rust-pin"),
            "{name}: {}",
            render(&violations)
        );
    }
    Ok(())
}

#[test]
fn guard_accepts_valid_qualified_tzdb_impl_and_flags_mismatched_loader() -> FixtureResult {
    let fixture = TzdbFixture::new()?;
    let constants = pinned_tzdb_constants()?;
    for (release, expected) in [("2026c", 0), ("2025b", 1)] {
        let implementation = tzdb_rust_impl("crate::tzdb::TzdbBundle", ["2025b", release], "");
        let pins: Vec<_> = fixture
            .write_and_check(&format!("{constants}{implementation}"))?
            .into_iter()
            .filter(|v| v.rule == "tzdb-rust-pin")
            .collect();
        assert_eq!(pins.len(), expected, "{}", render(&pins));
        if let Some(only) = pins.first() {
            for name in [
                "TzdbBundle::v2026c",
                "BUILTIN_2026C_BYTES",
                "TZDB_SHA256_2026C",
            ] {
                assert!(
                    only.message.contains(name),
                    "expected {name}, got: {}",
                    only.message
                );
            }
        }
    }
    Ok(())
}

#[test]
fn guard_enforces_expr_and_decisions_only_lists() {
    assert_eq!(
        check_dependencies(&with_dep("norn-expr", "zen-expression")),
        []
    );
    for krate in ["norn-expr", "norn-decisions"] {
        let dep = if krate == "norn-expr" {
            "serde"
        } else {
            "serde_json"
        };
        let v = check_dependencies(&with_dep(krate, dep));
        assert_eq!(rules_of(&v), ["ring0-unlisted"], "{krate}: {}", render(&v));
    }
    for dep in ["zen-engine", "serde", "thiserror", "norn-expr"] {
        let v = check_dependencies(&with_dep("norn-decisions", dep));
        assert_eq!(v, [], "{dep}: {}", render(&v));
    }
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
        for kind in [None, Some("build")] {
            let v = check_dependencies(&with_dep_as(krate, dep, kind, None));
            assert_eq!(
                rules_of(&v),
                ["ring0-unlisted"],
                "{kind:?} {krate} -> {dep}: {}",
                render(&v)
            );
        }
    }
    let allowed: [(&str, &[&str]); 4] = [
        ("norn-ir", &["schemars"]),
        (
            "norn-canonical",
            &["serde", "serde_json", "sha2", "unicode-normalization"],
        ),
        ("norn-kernel", &["serde", "thiserror"]),
        ("norn-cli", &["itertools"]),
    ];
    for (krate, deps) in allowed {
        for dep in deps {
            let v = check_dependencies(&with_dep(krate, dep));
            assert_eq!(v, [], "{krate} -> {dep}: {}", render(&v));
        }
    }
}

#[test]
fn guard_detects_dev_dependency_violations() {
    for (from, to, expected) in [
        ("norn-kernel", "norn-cell", Some("norn-edge")),
        ("norn-kernel", "tokio", Some("ring0-host")),
        ("norn-expr", "rquickjs", Some("ring0-host")),
        ("norn-cli", "rusqlite", Some("single-owner")),
        ("norn-kernel", "proptest", None),
    ] {
        let v = check_dependencies(&with_dep_as(from, to, Some("dev"), None));
        assert_eq!(
            rules_of(&v),
            expected.as_slice(),
            "{from} -> {to}: {}",
            render(&v)
        );
        if expected == Some("norn-edge") {
            assert!(v[0].message.contains("dev dependency"), "{}", render(&v));
        }
    }
}

/// Replaces the last dependency of `from` (the injected one) via `edit`.
fn edit_injected(metadata: &Metadata, from: &str, edit: impl FnOnce(&mut Value)) -> Metadata {
    edit_package(metadata, from, |pkg| {
        edit(
            pkg["dependencies"]
                .as_array_mut()
                .and_then(|deps| deps.last_mut())
                .expect("injected dependency"),
        );
    })
}

fn edit_dependency(
    metadata: &Metadata,
    package: &str,
    name: &str,
    edit: impl FnOnce(&mut Value),
) -> Metadata {
    edit_package(metadata, package, |pkg| {
        let dependency = pkg["dependencies"]
            .as_array_mut()
            .expect("dependencies")
            .iter_mut()
            .find(|dependency| dependency["name"] == name && dependency["kind"] == "normal")
            .expect("normal dependency present");
        edit(dependency);
    })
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
        let v = check_dependencies(&with_dep_as("norn-expr", "zen-expression", None, bad));
        assert_eq!(rules_of(&v), ["zen-source"], "{bad:?}: {}", render(&v));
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

/// The vendored crates are workspace members classified as
/// `Ring::Vendored`: they may use each other (single-owner exempt), but a
/// `norn-*` dependency, a banned normal/build crate, a non-vendored zen
/// source, or a zen crate outside the vendored set is reported; a banned
/// crate as a dev-dependency (native test harness) is not.
#[test]
fn vendored_zen_crates_are_classified_and_bounded() {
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
    let v = check_dependencies(&with_dep("norn-kernel", "zen-expression"));
    assert!(rules_of(&v).contains(&"single-owner"), "{}", render(&v));
}

/// Vendored crates' boundary files are required at the vendor root.
#[test]
fn vendored_boundary_files_live_at_the_vendor_root() {
    let pin = zen_pin();
    let empty = tempfile::tempdir().expect("temp root");
    let v = check_layout(empty.path(), &metadata());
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
}

/// Writes a minimal vendored tree (licence + one manifest per crate) under a
/// fresh temporary root, for provenance guard-bites tests.
fn fake_vendor(pin: &ZenPin) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("vendor root");
    let vendor = root.path().join(&pin.vendor_path);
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
    let fixture = fake_vendor(&pin);
    let root = fixture.path();
    assert_eq!(check_zen_vendor(root, &pin), []);
    let vendor = root.join(&pin.vendor_path);
    let license = vendor.join(&pin.license_file);
    let expression = vendor
        .join(&pin.crates["zen-expression"])
        .join("Cargo.toml");
    let original_license = std::fs::read(&license).expect("licence");
    let original_manifest = std::fs::read(&expression).expect("manifest");

    for (path, text, rule) in [
        (
            &license,
            Some("Copyright 2023 GoRules.io\n"),
            "zen-vendor-license",
        ),
        (&license, None, "zen-vendor-license"),
        (
            &expression,
            Some("[package]\nname = \"zen-expr\"\nlicense = \"MIT\"\n"),
            "zen-vendor-crate",
        ),
        (
            &expression,
            Some("[package]\nname = \"zen-expression\"\nlicense = \"GPL-3.0\"\n"),
            "zen-vendor-license",
        ),
        (&expression, None, "zen-vendor-crate"),
    ] {
        if let Some(text) = text {
            std::fs::write(path, text).expect("replace fixture");
        } else {
            std::fs::remove_file(path).expect("remove fixture");
        }
        assert_eq!(
            rules_of(&check_zen_vendor(root, &pin)),
            [rule],
            "{} {text:?}",
            path.display()
        );
        if path == &license {
            std::fs::write(&license, &original_license).expect("restore licence");
        }
    }
    std::fs::write(&expression, &original_manifest).expect("restore manifest");
    assert_eq!(check_zen_vendor(root, &pin), []);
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
    let removed = [
        "/tag",
        "/vendor/import_tree",
        "/fork/commit",
        "/upstream/base_tag",
    ];
    for (pointer, replacement) in edits
        .into_iter()
        .map(|(key, value)| (key, Some(value)))
        .chain(removed.into_iter().map(|key| (key, None)))
    {
        let mut doc = base.clone();
        let (parent, key) = pointer.rsplit_once('/').expect("pointer");
        let object = doc
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("parent object");
        if let Some(value) = &replacement {
            object.insert(key.to_owned(), value.clone());
        } else {
            object.remove(key);
        }
        assert!(
            ZenPin::parse(&doc.to_string()).is_err(),
            "{pointer} = {replacement:?} must be rejected"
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
    let dir = tempfile::Builder::new()
        .prefix(name)
        .tempdir()
        .expect("temp dir");
    let fixture_path = dir.path().join("tree.txt");
    std::fs::write(&fixture_path, fixture).expect("write fixture");
    let pin_path = match pin_json {
        Some(json) => {
            let path = dir.path().join("zen-pin.json");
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
    let root = workspace_root();
    let mut lines = vec![
        "norn-expr v0.1.0 (/w/crates/norn-expr)|".to_owned(),
        "norn-decisions v0.1.0 (/w/crates/norn-decisions)|".to_owned(),
    ];
    for (krate, suffix) in [
        ("zen-engine", ""),
        ("zen-expression", ""),
        ("zen-expression", " (*)"),
        ("zen-types", ""),
        ("zen-types", ""),
        ("zen-types", " (*)"),
        ("zen-tmpl", ""),
        ("zen-macros", ""),
    ] {
        let path = pin.crate_dir(&root, krate).expect("vendored crate");
        let features = overrides
            .iter()
            .find(|(name, _)| *name == krate)
            .map_or_else(
                || {
                    pin.profile.get(krate).map_or_else(String::new, |set| {
                        set.iter().cloned().collect::<Vec<_>>().join(",")
                    })
                },
                |(_, features)| (*features).to_owned(),
            );
        let proc_macro = if krate == "zen-macros" {
            "(proc-macro) "
        } else {
            ""
        };
        lines.push(format!(
            "{krate} v2.0.1 {proc_macro}({})|{features}{suffix}",
            path.display()
        ));
    }
    lines.push("serde v1.0.228|default,derive,std".to_owned());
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

    let overrides = [(
        "zen-expression",
        "deterministic-maps,metering,regex-deprecated,regex-lite",
    )];
    let (ok, out) = run_tree_gate(&both_zen_fixture(&overrides, &[]), None, "drift");
    assert!(!ok && out.contains("regex-deprecated"), "{out}");
    for (name, row, expected) in [
        (
            "reqwest",
            "reqwest v0.12.24|default",
            "forbidden crate `reqwest`",
        ),
        (
            "getrandom",
            "getrandom v0.3.4|wasm_js",
            "wasm32-unknown-unknown: forbidden crate `getrandom`",
        ),
        (
            "unprofiled",
            "zen-schema-resolvers v2.0.1|",
            "zen-schema-resolvers",
        ),
    ] {
        let (ok, out) = run_tree_gate(&both_zen_fixture(&[], &[row]), None, name);
        assert!(!ok && out.contains(expected), "{out}");
        assert!(
            !out.contains("native-fixture: forbidden crate `getrandom`"),
            "{out}"
        );
    }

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

    let mut no_bans: Value =
        serde_json::from_str(norn_skeleton_guard::ZEN_PIN_JSON).expect("pin json");
    no_bans["tree_gate"]
        .as_object_mut()
        .expect("tree_gate")
        .remove("forbidden");
    let tree = both_zen_fixture(&[], &[]);
    for case in ["missing", "empty"] {
        let (ok, out) = run_tree_gate(&tree, Some(&no_bans.to_string()), case);
        assert!(!ok, "{case} ban list must fail the gate: {out}");
        no_bans["tree_gate"]["forbidden"] = json!([]);
    }
}

#[test]
fn guard_detects_allowlist_growth_beyond_baseline() {
    let baseline =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("baseline.json"))
            .expect("read baseline.json");
    let mut value: Value = serde_json::from_str(&baseline).expect("json");
    value["norn_ir_validators"]
        .as_array_mut()
        .expect("validators")
        .push(json!("lib.rs::validate_extra"));
    let v = check_baseline(&value.to_string()).expect("parse");
    assert_eq!(rules_of(&v), ["stale-baseline"], "{}", render(&v));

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

#[test]
fn test_support_crates_are_dev_dependencies_only() {
    for (from, to, rule) in [
        ("norn-kernel", "norn-testkit", "test-support-dev-only"),
        ("norn-cli", "norn-testkit", "test-support-dev-only"),
        ("norn-testkit", "norn-cell", "norn-dev-only-edge"),
    ] {
        for kind in [None, Some("build")] {
            let v = check_dependencies(&with_dep_as(from, to, kind, None));
            assert_eq!(rules_of(&v), [rule], "{from} -> {to}: {}", render(&v));
        }
    }
    for (from, to) in [
        ("norn-decisions", "norn-testkit"),
        ("norn-testkit", "serde_json"),
        ("norn-testkit", "norn-cell"),
    ] {
        let v = check_dependencies(&with_dep_as(from, to, Some("dev"), None));
        assert_eq!(v, [], "{from} -> {to}: {}", render(&v));
    }
    for dep in ["reqwest", "tokio", "serde"] {
        let v = check_dependencies(&with_dep("norn-testkit", dep));
        assert!(
            rules_of(&v).contains(&"test-support-unlisted"),
            "{dep}: {}",
            render(&v)
        );
    }
}

#[test]
fn guard_detects_new_norn_ir_validator_and_stale_allowlist() {
    let mut found = pub_validate_fns(&workspace_root().join("crates/norn-ir/src")).expect("scan");
    assert_eq!(found.len(), 0, "norn-ir has no validate_* left: {found:?}");
    found.insert("lib.rs::validate_new_thing".to_owned());
    let v = check_norn_ir_validators(&found);
    assert_eq!(rules_of(&v), ["norn-ir-validate"], "{}", render(&v));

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
fn datalog_graph_edges_follow_the_pure_boundary() {
    let violations = check_dependencies(&with_dep("norn-checker", "norn-datalog"));
    assert_eq!(violations, [], "{}", render(&violations));
    let violations = check_dependencies(&with_dep("norn-api", "norn-datalog"));
    assert!(rules_of(&violations).contains(&"norn-edge"));
    for host in ["norn-cell", "norn-api"] {
        let violations = check_dependencies(&with_dep("norn-datalog", host));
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
