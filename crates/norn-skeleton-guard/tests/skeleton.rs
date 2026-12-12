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

use common::{render, rules_of};

use std::path::{Path, PathBuf};

use cargo_metadata::{Metadata, MetadataCommand};
use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, check_tzdb_bundles_against};
use norn_skeleton_guard::{
    NON_CARGO_SURFACES, Violation, ZenPin, check_baseline, check_baseline_against,
    check_declared_dependencies, check_dependencies, check_layout, check_norn_ir_validators,
    check_ring0_io_free, check_validators_against, check_zen_lock, check_zen_packages,
    check_zen_vendor, pub_validate_fns, raw_json_byte_calls,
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
        let file = if *surface == "tools/norn-ts" {
            "boundary.toml"
        } else {
            "boundary.json"
        };
        std::fs::write(path.join(file), "").expect("boundary");
    }
    assert_eq!(check_layout(dir.path(), &metadata), []);
}

#[test]
fn guard_detects_raw_json_bytes() {
    for (src, exp) in [
        (
            "use serde_json::{to_writer, Value}; fn a(v: &Value) -> Vec<u8> { serde_json::to_vec(v).unwrap() } fn b(v: &Value) -> String { serde_json::to_string(v).unwrap() }",
            &["serde_json::to_writer", "serde_json::to_vec"][..],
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
    ] {
        assert_eq!(raw_json_byte_calls(src).expect("parses"), exp, "{src}");
    }
}

fn assert_dep_rule(from: &str, to: &str, rule: &str) {
    let v = check_dependencies(&with_dep(from, to));
    assert!(
        rules_of(&v).contains(&rule),
        "{from} -> {to}: {}",
        render(&v)
    );
}

fn assert_dep_ok(from: &str, to: &str) {
    let v = check_dependencies(&with_dep(from, to));
    assert_eq!(v, [], "{from} -> {to}: {}", render(&v));
}

#[test]
fn guard_enforces_dependency_graph_edges() {
    for (from, to) in [
        ("norn-expr", "zen-expression"),
        ("norn-expr", "thiserror"),
        ("norn-kernel", "norn-expr"),
        ("norn-authz", "cedar-policy"),
        ("norn-checker", "norn-datalog"),
        ("norn-ir", "schemars"),
        ("norn-canonical", "serde"),
        ("norn-canonical", "serde_json"),
        ("norn-canonical", "sha2"),
        ("norn-canonical", "unicode-normalization"),
        ("norn-kernel", "serde"),
        ("norn-kernel", "thiserror"),
        ("norn-cli", "itertools"),
        ("zen-tmpl", "zen-expression"),
    ] {
        assert_dep_ok(from, to);
    }
    for (from, to, rule) in [
        ("norn-kernel", "norn-cell", "norn-edge"),
        ("norn-kernel", "tokio", "ring0-host"),
        ("norn-kernel", "rquickjs", "ring0-host"),
        ("norn-kernel", "reqwest", "ring0-host"),
        ("norn-kernel", "wasmtime-wasi", "ring0-host"),
        ("norn-cli", "rusqlite", "single-owner"),
        ("norn-api", "worker", "single-owner"),
        ("norn-kernel", "worker", "single-owner"),
        ("norn-kernel", "worker", "ring0-unlisted"),
        ("norn-expr", "serde", "ring0-unlisted"),
        ("norn-kernel", "zen-engine", "ring0-evaluator"),
        ("norn-expr", "zen-engine", "ring0-evaluator"),
        ("norn-checker", "rhai", "ring0-evaluator"),
        ("norn-kernel", "cedar-policy", "single-owner"),
        ("norn-api", "norn-datalog", "norn-edge"),
        ("norn-datalog", "norn-checker", "norn-edge"),
        ("norn-datalog", "norn-kernel", "norn-edge"),
        ("norn-datalog", "norn-cell", "norn-edge"),
        ("norn-datalog", "norn-api", "norn-edge"),
        ("norn-datalog", "tokio", "ring0-host"),
        ("zen-expression", "norn-ir", "norn-edge"),
        ("zen-expression", "zen-schema-resolvers", "zen-profile"),
        ("norn-kernel", "zen-expression", "single-owner"),
    ] {
        assert_dep_rule(from, to, rule);
    }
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
fn guard_enforces_norn_cell_native_feature() {
    let base = metadata();
    assert_eq!(check_dependencies(&base), []);
    for (field, value) in [("optional", json!(false)), ("kind", json!("build"))] {
        let edited = edit_dependency(&base, "norn-cell", "rusqlite", |s| s[field] = value);
        assert_native_diagnostic(&edited, &["rusqlite", "optional normal"]);
    }
    assert_native_diagnostic(
        &edit_package(&base, "norn-cell", |p| p["features"]["default"] = json!([])),
        &["default ="],
    );
    assert_native_diagnostic(
        &edit_package(&base, "norn-cell", |p| {
            p["features"]["native"]
                .as_array_mut()
                .expect("native")
                .retain(|f| f != "dep:object_store");
        }),
        &["object_store"],
    );
    assert_native_diagnostic(
        &edit_package(&base, "norn-cell", |p| {
            p["features"]["portable"] = json!(["dep:tempfile"]);
        }),
        &["portable", "tempfile"],
    );
}

#[test]
fn guard_enforces_temporal_and_timezone_features() {
    let base = metadata();
    assert_eq!(check_dependencies(&base), []);
    for (defaults, features) in [
        (true, &["std"][..]),
        (false, &["std", "tz-system"]),
        (false, &["std", "tzdb-zoneinfo"]),
        (false, &["std", "tzdb-bundle-always"]),
        (false, &["std", "serde"]),
    ] {
        let changed = edit_dependency(&base, "norn-expr", "jiff", |d| {
            d["uses_default_features"] = json!(defaults);
            d["features"] = json!(features);
        });
        assert!(rules_of(&check_dependencies(&changed)).contains(&"norn-expr-temporal-features"));
    }
    let edited = edit_dependency(&base, "norn-expr", "jiff", |d| d["req"] = json!("^0.2.37"));
    assert!(rules_of(&check_dependencies(&edited)).contains(&"norn-expr-timezone-features"));
    for consumer in ["norn-expr", "zen-expression"] {
        assert_dep_rule(consumer, "jiff-tzdb", "norn-expr-timezone-features");
    }
}

#[test]
fn guard_detects_corrupted_tzdb_bundle_structure() -> FixtureResult {
    use norn_skeleton_guard::tzdb_pin::{PINNED_TZDB_BUNDLES, validate_bundle_structure};

    let pin = *PINNED_TZDB_BUNDLES.first().ok_or("missing 2025b pin")?;
    let good = std::fs::read(workspace_root().join(pin.path))?;
    assert_eq!(
        validate_bundle_structure(&good, pin.release, pin.zone_count),
        Ok(())
    );
    let mut bad_magic = good.clone();
    *bad_magic.first_mut().ok_or("byte 0")? = b'X';
    for (bytes, release, count, reason) in [
        (bad_magic.as_slice(), pin.release, pin.zone_count, "magic"),
        (good.as_slice(), "2099z", pin.zone_count, "embedded release"),
        (good.as_slice(), pin.release, 598, "expected 598 zones"),
    ] {
        assert!(
            validate_bundle_structure(bytes, release, count).is_err_and(|e| e.contains(reason))
        );
    }
    let mut factory = b"NTZDB01\0\x05\0\0\0".to_vec();
    factory.extend([1_u32, 7, 44].into_iter().flat_map(u32::to_le_bytes));
    factory.extend_from_slice(b"2025b");
    factory.extend([0_u32, 7, 0, 44].into_iter().flat_map(u32::to_le_bytes));
    factory.extend_from_slice(b"FactoryTZif2\0");
    factory.resize(factory.len() + 38, 0);
    assert!(validate_bundle_structure(&factory, "2025b", 1).is_err_and(|e| e.contains("Factory")));
    Ok(())
}

fn tzdb_rust_constants(sha: [&str; 2], paths: [&str; 2]) -> String {
    let ([s25, s26], [i25, i26]) = (sha, paths);
    format!(
        "pub const TZDB_RELEASE_2025B: &str = \"2025b\"; pub const TZDB_RELEASE_2026C: &str = \"2026c\";\n\
         pub const TZDB_SHA256_2025B: &str = \"{s25}\"; pub const TZDB_SHA256_2026C: &str = \"{s26}\";\n\
         const BUILTIN_2025B_BYTES: &[u8] = include_bytes!(\"{i25}\"); const BUILTIN_2026C_BYTES: &[u8] = include_bytes!(\"{i26}\");\n\
         struct TzdbBundle;"
    )
}

fn tzdb_rust_impl(target: &str, [first, second]: [&str; 2], decoy: &str) -> String {
    let loader = |rel: &str, data: &str, pre: &str| {
        let d = data.to_ascii_uppercase();
        format!(
            "pub fn v{rel}() -> &'static Self {{ {pre} static B: OnceLock<TzdbBundle> = OnceLock::new(); B.get_or_init(|| Self::from_bytes_verified(BUILTIN_{d}_BYTES, TZDB_SHA256_{d}).unwrap_or_else(|_| Self::fail_closed_empty())) }}"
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
    fn write_and_check(&self, src: &str) -> FixtureResult<Vec<Violation>> {
        std::fs::write(&self.rust, src)?;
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
    let bdest = fixture.dir.path().join(pin.path);
    std::fs::create_dir_all(bdest.parent().ok_or("bundle parent")?)?;
    std::fs::write(&bdest, &tampered)?;
    let sdest = fixture.dir.path().join(pin.source_json);
    std::fs::create_dir_all(sdest.parent().ok_or("source parent")?)?;
    std::fs::write(
        &sdest,
        r#"{"releaseId":"2025b","crateVersion":"0.1.9","crateSha256":"bad","files":[]}"#,
    )?;
    std::fs::write(&fixture.rust, format!("// {}\n", pin.sha256))?;
    let rules = rules_of(&check_tzdb_bundles_against(fixture.dir.path(), &[*pin]));
    for rule in ["tzdb-bundle-digest", "tzdb-source-pin", "tzdb-rust-pin"] {
        assert!(rules.contains(&rule));
    }
    let good_impl = tzdb_rust_impl("TzdbBundle", ["2025b", "2026c"], "");
    for (sha, paths) in [
        (
            [pin_26.sha256, pin.sha256],
            [pin.include_rel_path, pin_26.include_rel_path],
        ),
        (
            [pin.sha256, pin_26.sha256],
            [pin_26.include_rel_path, pin.include_rel_path],
        ),
    ] {
        assert!(
            rules_of(&fixture.write_and_check(&(tzdb_rust_constants(sha, paths) + &good_impl))?)
                .contains(&"tzdb-rust-pin")
        );
    }
    Ok(())
}

#[test]
fn guard_checks_tzdb_loader_binding_and_constants() -> FixtureResult {
    let fixture = TzdbFixture::new()?;
    let [pin, pin_26, ..] = PINNED_TZDB_BUNDLES else {
        return Err("expected both TZDB pins".into());
    };
    let constants = tzdb_rust_constants(
        [pin.sha256, pin_26.sha256],
        [pin.include_rel_path, pin_26.include_rel_path],
    );
    let decoy = "let _ = Self::from_bytes_verified(BUILTIN_2025B_BYTES, TZDB_SHA256_2025B);";
    let inherent = tzdb_rust_impl("TzdbBundle", ["2025b", "2026c"], "");
    let correct = tzdb_rust_impl("crate::tzdb::TzdbBundle", ["2025b", "2026c"], "");
    let wrong = tzdb_rust_impl("crate::tzdb::TzdbBundle", ["2025b", "2025b"], "");
    let gated = constants.replace(
        "pub const TZDB_SHA256_2025B",
        "#[cfg(any())] pub const TZDB_SHA256_2025B",
    );
    for source in [
        format!(
            "{constants}{}",
            tzdb_rust_impl("TzdbBundle", ["2026c", "2026c"], decoy)
        ),
        format!(
            "{constants}{}",
            tzdb_rust_impl("DecoyBundle", ["2025b", "2026c"], "")
        ),
        format!("{constants} #[cfg(any())] {inherent} {wrong}"),
        format!("{gated}{correct}"),
    ] {
        assert!(rules_of(&fixture.write_and_check(&source)?).contains(&"tzdb-rust-pin"));
    }
    assert!(
        !rules_of(&fixture.write_and_check(&format!("{constants}{correct}"))?)
            .contains(&"tzdb-rust-pin")
    );
    let invalid = fixture.write_and_check(&format!("{constants}{wrong}"))?;
    let pins: Vec<_> = invalid
        .iter()
        .filter(|v| v.rule == "tzdb-rust-pin")
        .collect();
    let [only] = pins.as_slice() else {
        return Err(render(&invalid).into());
    };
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
    Ok(())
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
            assert_eq!(rules_of(&v), ["ring0-unlisted"]);
        }
    }
}

#[test]
fn manifest_fast_path_checks_direct_and_dev_edges() {
    let dir = tempfile::tempdir().expect("fixture");
    let member = dir.path().join("crates/norn-checker");
    std::fs::create_dir_all(&member).expect("member");
    std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers=[\"crates/norn-checker\"]\n[workspace.dependencies]\nrenamed-serde={package=\"serde\",version=\"1\"}").expect("root");
    std::fs::write(member.join("Cargo.toml"), "[package]\nname=\"norn-checker\"\nversion=\"0.1.0\"\n[dependencies]\nrenamed-serde={workspace=true}\n[dev-dependencies]\nserde_json=\"1\"").expect("member");
    let findings = check_declared_dependencies(dir.path()).expect("manifests");
    assert!(
        matches!(findings.as_slice(), [f] if f.rule == "ring0-unlisted" && f.message.contains("serde") && f.message.contains("normal"))
    );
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
        assert_eq!(rules_of(&v), expected.as_slice());
        assert!(expected != Some("norn-edge") || v[0].message.contains("dev dependency"));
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

#[test]
fn zen_pin_manifest_source_and_profile_are_enforced() {
    let good = with_dep("norn-expr", "zen-expression");
    assert_eq!(check_dependencies(&good), []);
    let pin = zen_pin();
    let root = metadata().workspace_root.into_std_path_buf();
    let engine_dir = root
        .join(&pin.vendor_path)
        .join("core/engine")
        .display()
        .to_string();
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
    for bad in [
        CRATES_IO,
        FORK_TAG_SOURCE,
        "git+https://example.invalid/zen-fork.git?tag=norn-v2.0.1-11",
        "git+https://example.invalid/zen-fork",
        "git+https://example.invalid/zen-fork?branch=norn/v2.0.1",
        "git+https://example.invalid/zen-fork?rev=1f6f794aa1d5270cfa84e561b5b3315bc5aacab6",
        "git+https://example.invalid/zen-fork?tag=norn-v2.0.1-12",
        "git+https://github.com/gorules/zen?tag=zen-engine-v2.0.1",
    ] {
        let with_src = with_dep_as("norn-expr", "zen-expression", None, Some(bad));
        assert_eq!(rules_of(&check_dependencies(&with_src)), ["zen-source"]);
        let pathless = edit_injected(&with_src, "norn-expr", |d| d["path"] = Value::Null);
        assert_eq!(rules_of(&check_dependencies(&pathless)), ["zen-source"]);
    }
    for bad_path in [
        Value::Null,
        json!("/tmp/zen/core/expression"),
        json!(elsewhere),
        json!(nested),
        json!(engine_dir),
    ] {
        let m = edit_injected(&good, "norn-expr", |d| d["path"] = bad_path.clone());
        assert_eq!(rules_of(&check_dependencies(&m)), ["zen-source"]);
    }
    for extra in [
        "regex-deprecated",
        "runtime-rng",
        "arbitrary_precision",
        "js",
    ] {
        let m = edit_injected(&good, "norn-expr", |d| {
            d["features"]
                .as_array_mut()
                .expect("features")
                .push(json!(extra));
        });
        let v = check_dependencies(&m);
        assert_eq!(rules_of(&v), ["zen-profile"]);
        assert!(v[0].message.contains(extra));
    }
    let defaults_on = edit_injected(&good, "norn-expr", |d| {
        d["uses_default_features"] = json!(true);
    });
    assert_eq!(rules_of(&check_dependencies(&defaults_on)), ["zen-profile"]);
    for folded in [
        "metering",
        "strict-errors",
        "deterministic-maps",
        "regex-lite",
    ] {
        let m = edit_injected(&good, "norn-expr", |d| d["features"] = json!([folded]));
        assert_eq!(rules_of(&check_dependencies(&m)), ["zen-profile"]);
    }
    assert_dep_rule("norn-kernel", "zen-schema-resolvers", "zen-profile");
}

const LOCK_HEAD: &str = "version = 4\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n";

fn lock_with(name: &str, source: Option<&str>) -> String {
    let source = source.map_or(String::new(), |src| format!("source = \"{src}\"\n"));
    format!("{LOCK_HEAD}\n[[package]]\nname = \"{name}\"\nversion = \"2.0.1\"\n{source}")
}

#[test]
fn zen_pin_lock_requires_vendored_path_packages() {
    let pin = zen_pin();
    assert_eq!(
        check_zen_lock(&lock_with("zen-expression", None), &pin).expect("parse"),
        []
    );
    let bads = [
        format!("{FORK_TAG_SOURCE}#{}", pin.commit),
        FORK_TAG_SOURCE.to_owned(),
        format!("{FORK_TAG_SOURCE}#{}", "0".repeat(40)),
        format!(
            "git+{}?tag=norn-v2.0.1-5#1d1aca0e5f30538ef9111f64a9ccf5b8f897b7ad",
            pin.repository
        ),
        format!("git+{}?branch=norn/v2.0.1#{}", pin.repository, pin.commit),
        format!(
            "git+https://github.com/{}?tag={}#{}",
            pin.upstream_repository, pin.upstream_base_tag, pin.upstream_base_commit
        ),
        CRATES_IO.to_owned(),
    ];
    for bad in &bads {
        assert_eq!(
            rules_of(&check_zen_lock(&lock_with("zen-types", Some(bad)), &pin).expect("parse")),
            ["zen-lock-source"]
        );
    }
    assert_eq!(
        rules_of(&check_zen_lock(&lock_with("zen-schema-resolvers", None), &pin).expect("parse")),
        ["zen-profile"]
    );
    for retired in ["zen-engine", "zen_engine"] {
        assert_eq!(
            rules_of(&check_zen_lock(&lock_with(retired, None), &pin).expect("parse")),
            ["zen-profile", "zen-retired"]
        );
    }
    let twice = format!(
        "{}\n[[package]]\nname = \"zen-types\"\nversion = \"2.0.2\"\n",
        lock_with("zen-types", None)
    );
    assert_eq!(
        rules_of(&check_zen_lock(&twice, &pin).expect("parse")),
        ["zen-lock-duplicate"]
    );
    assert!(check_zen_lock("not = [toml", &pin).is_err());
}

#[test]
fn vendored_zen_crates_are_classified_and_bounded() {
    for banned in ["tokio", "rquickjs", "reqwest", "getrandom", "rhai"] {
        assert_dep_rule("zen-expression", banned, "vendored-forbidden");
        assert_eq!(
            check_dependencies(&with_dep_as("zen-expression", banned, Some("dev"), None)),
            []
        );
    }
    let v = check_dependencies(&with_dep_as(
        "zen-tmpl",
        "zen-expression",
        None,
        Some(FORK_TAG_SOURCE),
    ));
    assert_eq!(rules_of(&v), ["zen-source"], "{}", render(&v));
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

#[test]
fn zen_vendor_provenance_detects_tampering() {
    let pin = zen_pin();
    let fixture = fake_vendor(&pin);
    let root = fixture.path();
    assert_eq!(check_zen_vendor(root, &pin), []);
    let vendor = root.join(&pin.vendor_path);
    let license = vendor.join(&pin.license_file);
    let expr = vendor
        .join(&pin.crates["zen-expression"])
        .join("Cargo.toml");
    let (orig_lic, orig_man) = (
        std::fs::read(&license).expect("licence"),
        std::fs::read(&expr).expect("manifest"),
    );
    for (path, text, rule) in [
        (
            &license,
            Some("Copyright 2023 GoRules.io\n"),
            "zen-vendor-license",
        ),
        (&license, None, "zen-vendor-license"),
        (
            &expr,
            Some("[package]\nname = \"zen-expr\"\nlicense = \"MIT\"\n"),
            "zen-vendor-crate",
        ),
        (
            &expr,
            Some("[package]\nname = \"zen-expression\"\nlicense = \"GPL-3.0\"\n"),
            "zen-vendor-license",
        ),
        (&expr, None, "zen-vendor-crate"),
    ] {
        match text {
            Some(t) => std::fs::write(path, t).expect("replace"),
            None => std::fs::remove_file(path).expect("remove"),
        }
        assert_eq!(
            rules_of(&check_zen_vendor(root, &pin)),
            [rule],
            "{} {text:?}",
            path.display()
        );
        if path == &license {
            std::fs::write(&license, &orig_lic).expect("restore");
        }
    }
    std::fs::write(&expr, &orig_man).expect("restore");
    assert_eq!(check_zen_vendor(root, &pin), []);
}

#[test]
fn zen_pin_requires_tree_gate_and_provenance_fields() {
    let pin = zen_pin();
    assert!(!pin.forbidden.is_empty() && !pin.forbidden_wasm32.is_empty());
    assert!(
        pin.forbidden.iter().any(|c| c == "tokio")
            && pin.forbidden_wasm32.iter().any(|c| c == "getrandom")
    );
    let base: Value = serde_json::from_str(norn_skeleton_guard::ZEN_PIN_JSON).expect("pin json");
    let edits: Vec<(&str, Option<Value>)> = vec![
        ("/tree_gate/consumers", None),
        ("/tree_gate/consumers", Some(json!([]))),
        ("/tree_gate/consumers", Some(json!("tokio"))),
        ("/tree_gate/forbidden", None),
        ("/tree_gate/forbidden", Some(json!([]))),
        ("/tree_gate/forbidden", Some(json!("tokio"))),
        ("/tree_gate/forbidden_wasm32", None),
        ("/tree_gate/forbidden_wasm32", Some(json!([]))),
        ("/tree_gate/forbidden_wasm32", Some(json!("tokio"))),
        ("/tag", Some(json!("norn-v2.0.1-11"))),
        ("/tag", None),
        ("/vendor/import_tree", Some(json!("e8beb49"))),
        ("/vendor/import_tree", None),
        ("/vendor/path", Some(json!("../zen"))),
        ("/vendor/path", Some(json!("/vendor/zen"))),
        ("/vendor/license/copyright", Some(json!(""))),
        ("/vendor/license/file", Some(json!("../LICENSE"))),
        ("/vendor/crates/zen-types", Some(json!("core/../../types"))),
        ("/vendor/crates", Some(json!({}))),
        ("/fork/tag", Some(json!("v2.0.1"))),
        (
            "/fork/commit",
            Some(json!("1F6F794AA1D5270CFA84E561B5B3315BC5AACAB6")),
        ),
        ("/fork/commit", None),
        ("/upstream/base_tag", Some(json!("v2.0.1"))),
        ("/upstream/base_tag", None),
        ("/upstream/base_commit", Some(json!("6c0fbab"))),
        ("/profile/zen-schema-resolvers", Some(json!([]))),
    ];
    let mut retired = base.clone();
    retired["vendor"]["crates"]["zen-engine"] = json!("core/engine");
    retired["profile"]["zen-engine"] = json!([]);
    let err = ZenPin::parse(&retired.to_string()).expect_err("retired crate pinned");
    assert!(err.0.contains("retired"), "{err:?}");
    for (pointer, replacement) in edits {
        let mut doc = base.clone();
        let (parent, key) = pointer.rsplit_once('/').expect("pointer");
        let object = doc
            .pointer_mut(parent)
            .and_then(Value::as_object_mut)
            .expect("parent object");
        match replacement {
            Some(ref value) => {
                object.insert(key.to_owned(), value.clone());
            }
            None => {
                object.remove(key);
            }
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

/// Runs the zen dependency-tree gate against a fixture `cargo tree`
/// output (both targets) and an optional pin override; returns success and
/// combined output.
fn run_tree_gate(fixture: &str, pin_json: Option<&str>, name: &str) -> (bool, String) {
    let dir = tempfile::Builder::new()
        .prefix(name)
        .tempdir()
        .expect("temp dir");
    let pin_path = match pin_json {
        Some(json) => {
            let path = dir.path().join("zen-pin.json");
            std::fs::write(&path, json).expect("write pin");
            path
        }
        None => guard_dir().join("zen-pin.json"),
    };
    norn_skeleton_guard::ci::zen_tree::check_fixture(&workspace_root(), &pin_path, fixture)
}

/// A `cargo tree --prefix none -f '{p}|{f}'` fixture with zen-expression
/// selected by two consumers: zen-expression and zen-types appear more
/// than once (shared by norn-expr and norn-kernel), once with cargo's `(*)`
/// dedupe marker. `overrides` replaces a zen package's feature list.
fn both_zen_fixture(overrides: &[(&str, &str)], extra: &[&str]) -> String {
    let pin = zen_pin();
    let root = workspace_root();
    let mut lines = vec![
        "norn-expr v0.1.0 (/w/crates/norn-expr)|".to_owned(),
        "norn-kernel v0.1.0 (/w/crates/norn-kernel)|".to_owned(),
    ];
    for (krate, suffix) in [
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

#[test]
fn zen_pin_tree_gate_handles_shared_zen_packages() {
    let (ok, out) = run_tree_gate(&both_zen_fixture(&[], &[]), None, "good");
    assert!(
        ok && out.contains("checking 7 banned crates")
            && out.contains("checking 8 banned crates")
            && out.contains("ok zen-expression ["),
        "{out}"
    );
    let overrides = [(
        "zen-expression",
        "deterministic-maps,metering,regex-deprecated,regex-lite",
    )];
    let (ok, out) = run_tree_gate(&both_zen_fixture(&overrides, &[]), None, "drift");
    assert!(!ok && out.contains("regex-deprecated"), "{out}");
    let pin = zen_pin();
    let prof = pin.profile["zen-types"]
        .iter()
        .cloned()
        .collect::<Vec<_>>()
        .join(",");
    let fork_row = format!(
        "zen-types v2.0.1 (https://example.invalid/zen-fork?tag={}#{})|{prof}",
        pin.tag,
        pin.commit.get(..8).expect("40-hex")
    );
    let elsewhere_row = format!("zen-types v2.0.1 (/tmp/zen/core/types)|{prof}");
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
        ("retired", "zen-engine v2.0.1|", "zen-engine"),
        ("fork", fork_row.as_str(), "is not the vendored crate"),
        (
            "elsewhere",
            elsewhere_row.as_str(),
            "is not the vendored crate",
        ),
    ] {
        let (ok, out) = run_tree_gate(&both_zen_fixture(&[], &[row]), None, name);
        assert!(
            !ok && out.contains(expected)
                && !out.contains("native-fixture: forbidden crate `getrandom`"),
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
fn guard_detects_allowlist_and_validator_drift() {
    let baseline =
        std::fs::read_to_string(guard_dir().join("baseline.json")).expect("baseline.json");
    let mut value: Value = serde_json::from_str(&baseline).expect("json");
    value["norn_ir_validators"]
        .as_array_mut()
        .expect("validators")
        .push(json!("lib.rs::validate_extra"));
    assert_eq!(
        rules_of(&check_baseline(&value.to_string()).expect("parse")),
        ["stale-baseline"]
    );
    let v = check_baseline_against(
        &value.to_string(),
        &[],
        &[("norn-canonical", "base64", "synthetic growth")],
        &[],
    )
    .expect("parse");
    assert_eq!(rules_of(&v), ["allowlist-grew", "stale-baseline"]);

    let mut found = pub_validate_fns(&workspace_root().join("crates/norn-ir/src")).expect("scan");
    assert_eq!(found.len(), 0);
    found.insert("lib.rs::validate_new_thing".to_owned());
    assert_eq!(
        rules_of(&check_norn_ir_validators(&found)),
        ["norn-ir-validate"]
    );
    let removed = "sealing.rs::validate_seal_upgrade";
    let v = check_validators_against(&found, &["lib.rs::validate_new_thing", removed]);
    assert_eq!(rules_of(&v), ["stale-allowlist"]);
    assert!(v[0].message.contains(removed));
}

#[test]
fn guard_detects_dependency_on_unscoped_or_tooling_crates() {
    assert_dep_rule("norn-kernel", "norn-analytics-duckdb", "ring0-unlisted");
    for kind in [None, Some("dev"), Some("build")] {
        assert_eq!(
            rules_of(&check_dependencies(&with_dep_as(
                "norn-cli",
                "norn-skeleton-guard",
                kind,
                None
            ))),
            ["guard-dependency"]
        );
    }
    for (from, to, rule) in [
        ("norn-kernel", "norn-testkit", "test-support-dev-only"),
        ("norn-cli", "norn-testkit", "test-support-dev-only"),
        ("norn-testkit", "norn-cell", "norn-dev-only-edge"),
    ] {
        for kind in [None, Some("build")] {
            assert_eq!(
                rules_of(&check_dependencies(&with_dep_as(from, to, kind, None))),
                [rule]
            );
        }
    }
    for (from, to) in [
        ("norn-expr", "norn-testkit"),
        ("norn-testkit", "serde_json"),
        ("norn-testkit", "norn-cell"),
    ] {
        assert_eq!(
            check_dependencies(&with_dep_as(from, to, Some("dev"), None)),
            []
        );
    }
    for dep in ["reqwest", "tokio", "serde"] {
        assert_dep_rule("norn-testkit", dep, "test-support-unlisted");
    }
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

#[test]
fn zen_pin_resolved_and_ring0_transitive_io() {
    let pin = zen_pin();
    let res = resolved_metadata();
    assert_eq!(check_zen_packages(&res, &pin), []);
    assert!(res.packages.iter().any(|p| p.name.as_str() == "zen-types"));
    let mut val = serde_json::to_value(&res).expect("serialize");
    let pkgs = val["packages"].as_array_mut().expect("packages");
    let orig = pkgs
        .iter()
        .find(|p| p["name"] == "zen-types")
        .cloned()
        .expect("zen-types");
    let mut elsewhere = orig.clone();
    elsewhere["id"] = json!("path+file:///tmp/zen/core/types#zen-types@2.0.1");
    elsewhere["manifest_path"] = json!("/tmp/zen/core/types/Cargo.toml");
    let mut from_git = orig;
    from_git["id"] =
        json!("git+https://example.invalid/zen-fork?tag=norn-v2.0.1-11#zen-types@2.0.1");
    from_git["source"] = json!(FORK_TAG_SOURCE);
    pkgs.extend([elsewhere, from_git]);
    let tampered: Metadata = serde_json::from_value(val).expect("deserialize");
    assert_eq!(
        rules_of(&check_zen_packages(&tampered, &pin)),
        ["zen-package-source", "zen-package-source"]
    );

    assert_eq!(
        rules_of(&check_ring0_io_free(&metadata())),
        ["ring0-io-unresolved"]
    );
    let mut val = serde_json::to_value(res).expect("serialize");
    let pkg_id = |name: &str| {
        val["packages"]
            .as_array()
            .expect("pkgs")
            .iter()
            .find(|p| p["name"] == name)
            .expect("pkg")["id"]
            .clone()
    };
    let (kernel, tokio) = (pkg_id("norn-kernel"), pkg_id("tokio"));
    let node = val["resolve"]["nodes"]
        .as_array_mut()
        .expect("nodes")
        .iter_mut()
        .find(|n| n["id"] == kernel)
        .expect("kernel");
    node["deps"].as_array_mut().expect("deps").push(
        json!({ "name": "tokio", "pkg": tokio, "dep_kinds": [{ "kind": null, "target": null }] }),
    );
    let v = check_ring0_io_free(&serde_json::from_value(val).expect("metadata"));
    assert!(
        v.iter()
            .any(|v| v.rule == "ring0-io-transitive" && v.message.contains("norn-kernel"))
    );
}
