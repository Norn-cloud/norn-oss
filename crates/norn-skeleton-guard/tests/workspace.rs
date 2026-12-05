//! Live workspace checks. Run this single target in release mode for every CI change.
//! The other integration targets exercise the guards with synthetic fixtures.
mod common;

use common::render;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use cargo_metadata::{Metadata, MetadataCommand};
use norn_skeleton_guard::ci::source::{SourceMetrics, source_metrics};
use norn_skeleton_guard::loc_cap::{MAX_NON_TEST_LOC, check_loc_cap, loc_baseline_json};
use norn_skeleton_guard::markdown::{MARKDOWN_BASELINE, check_markdown_docs};
use norn_skeleton_guard::ratchet::{check_ratchets, ratchets_json};
use norn_skeleton_guard::ring0_boundary::{
    check_ring0_dependencies, check_ring0_ui_modules, check_ring1_ui_feature_seam,
    check_ring1_ui_source_seam, ring0_ui_modules,
};
use norn_skeleton_guard::test_loc::{
    TEST_LOC_BASELINE, check_test_loc, test_loc_baseline_json, ts_test_loc,
};
use norn_skeleton_guard::{
    CRATES, Ring, Violation, ZenPin, check_baseline, check_dependencies, check_layout,
    check_norn_ir_validators, check_ring0_io_free, check_zen_lock, check_zen_packages,
    check_zen_vendor, pub_validate_fns,
};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn guard_dir() -> PathBuf {
    std::env::current_dir().expect("guard directory")
}

fn workspace_root() -> PathBuf {
    guard_dir()
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn metadata() -> &'static Metadata {
    static METADATA: OnceLock<Metadata> = OnceLock::new();
    METADATA.get_or_init(|| {
        MetadataCommand::new()
            .manifest_path(workspace_root().join("Cargo.toml"))
            .exec()
            .expect("resolved cargo metadata")
    })
}

fn metrics() -> &'static SourceMetrics {
    static METRICS: OnceLock<SourceMetrics> = OnceLock::new();
    METRICS.get_or_init(|| source_metrics(&workspace_root()).expect("scan crate sources"))
}

fn assert_no_violations(check: &str, violations: &[Violation]) {
    assert!(violations.is_empty(), "{check}:\n{}", render(violations));
}

fn zen_pin() -> ZenPin {
    ZenPin::checked_in().expect("zen-pin.json parses")
}

/// Workspace members kept out of `default-members` because they pull large
/// native builds; CI covers them via `--workspace` or a dedicated `-p` job.
const NON_DEFAULT_MEMBERS: &[&str] = &["norn-analytics-duckdb"];

/// The base's baseline when CI names the base (`NORN_CI_BASE`): an absent
/// file is an empty baseline, so every entry is new and must be exact.
#[expect(
    clippy::disallowed_methods,
    reason = "workspace guard reads the trusted base's baseline with git"
)]
fn base_baseline(root: &Path) -> TestResult<Option<String>> {
    let Ok(base) = std::env::var("NORN_CI_BASE") else {
        return Ok(None);
    };
    let output = std::process::Command::new("git")
        .current_dir(root)
        .args(["show", &format!("{base}:{TEST_LOC_BASELINE}")])
        .output()?;
    if output.status.success() {
        Ok(Some(String::from_utf8(output.stdout)?))
    } else {
        Ok(Some(json!({ "rust": {}, "ts": {} }).to_string()))
    }
}

#[test]
fn workspace_dependencies_match_skeleton() {
    let violations = check_dependencies(metadata());
    assert_no_violations("skeleton violations", &violations);
}

#[test]
fn every_crate_and_surface_has_boundary_files() {
    let violations = check_layout(&workspace_root(), metadata());
    assert_no_violations("missing boundary files", &violations);
}

#[test]
fn workspace_markdown_respects_byte_ceilings() -> TestResult {
    let root = workspace_root();
    let baseline = std::fs::read_to_string(root.join(MARKDOWN_BASELINE))?;
    let violations =
        check_markdown_docs(&root, &baseline, std::env::var_os("NORN_CI_BASE").is_some())?;
    assert_no_violations("Markdown budget violations", &violations);
    Ok(())
}

#[test]
fn workspace_rust_has_no_non_doc_comments() {
    assert_no_violations("non-doc Rust comments", &metrics().rust_comments);
}

#[test]
fn norn_ir_validate_fns_only_shrink() {
    let found =
        pub_validate_fns(&workspace_root().join("crates/norn-ir/src")).expect("scan norn-ir");
    let violations = check_norn_ir_validators(&found);
    assert_no_violations("norn-ir validate_* drift", &violations);
}

/// hashed bytes must be canonical JSON; no production code outside
/// `norn-canonical` may encode raw `serde_json` bytes.
#[test]
fn raw_json_bytes_only_in_norn_canonical() {
    let found = &metrics().raw_json_calls;
    assert_eq!(
        found.len(),
        0,
        "raw serde_json byte encoding outside norn-canonical; hash via \
         norn_canonical::canonical_json_of / domain_hash_hex instead:\n{}",
        found.join("\n")
    );
}

#[test]
fn ring0_crates_are_the_wasm32_set() {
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
fn pinned_offline_tzdb_bundles_match_headers_digests_and_sources() {
    let violations = norn_skeleton_guard::tzdb_pin::check_tzdb_bundles(&workspace_root());
    assert_no_violations("tzdb bundle pin violations", &violations);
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
        check_dependencies(metadata),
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

#[test]
fn allowlists_match_frozen_baseline() {
    let baseline =
        std::fs::read_to_string(guard_dir().join("baseline.json")).expect("read baseline.json");
    let value: serde_json::Value = serde_json::from_str(&baseline).expect("baseline JSON");
    assert_eq!(value["norn_edges"], json!([]));
    assert_eq!(value["third_party"], json!([]));
    assert_eq!(value["norn_ir_validators"], json!([]));
    let v = check_baseline(&baseline).expect("parse baseline");
    assert_eq!(v, [], "baseline drift:\n{}", render(&v));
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
        profile(guard_dir().join(".config/nextest.toml")),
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
    let manifest = guard_dir().join("Cargo.toml");
    let own = MetadataCommand::new()
        .manifest_path(&manifest)
        .no_deps()
        .exec()
        .expect("guard metadata");
    assert_eq!(
        own.workspace_root.as_std_path(),
        guard_dir().canonicalize().expect("guard dir"),
        "the guard's workspace root must be its own directory"
    );
    assert!(
        guard_dir().join("Cargo.lock").is_file(),
        "the guard keeps its own lockfile"
    );
}

#[test]
fn ring0_stays_io_free_transitively() {
    let metadata = metadata();
    let violations = check_zen_packages(metadata, &zen_pin());
    assert_eq!(violations, [], "{}", render(&violations));
    assert!(
        metadata
            .packages
            .iter()
            .any(|pkg| pkg.name.as_str() == "zen-types"),
        "zen-types resolves"
    );
    let violations = check_ring0_io_free(metadata);
    assert_eq!(violations, [], "{}", render(&violations));
    assert!(
        metadata
            .packages
            .iter()
            .any(|pkg| pkg.name.as_str() == "tokio"),
        "tokio is in the workspace graph (norn-api)"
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
fn ring0_dependencies_and_ui_modules_match_boundary() {
    let metadata = metadata();
    let dep_violations = check_ring0_dependencies(metadata);
    assert_no_violations("Ring-0 dependency violations", &dep_violations);

    let baseline =
        std::fs::read_to_string(guard_dir().join("baseline.json")).expect("read baseline.json");
    let found = ring0_ui_modules(&workspace_root()).expect("scan Ring-0 UI modules");
    let ui_violations = check_ring0_ui_modules(&found, &baseline).expect("check UI modules");
    assert!(
        ui_violations.is_empty(),
        "Ring-0 UI/widget module drift:\n{}\n\nfound now:\n{}",
        render(&ui_violations),
        serde_json::to_string_pretty(&found).expect("json")
    );

    let feature_seam_violations = check_ring1_ui_feature_seam(metadata);
    assert_no_violations(
        "Ring-1 UI internal feature seam leak",
        &feature_seam_violations,
    );

    let source_seam_violations =
        check_ring1_ui_source_seam(metadata).expect("scan Ring-1 UI source seam");
    assert_no_violations(
        "Ring-1 UI internal source seam leak",
        &source_seam_violations,
    );
}

#[test]
fn workspace_ratchets_match_baseline() {
    let baseline =
        std::fs::read_to_string(guard_dir().join("baseline.json")).expect("read baseline.json");
    let found = &metrics().ratchets;
    let v = check_ratchets(found, &baseline).expect("parse baseline");
    assert!(
        v.is_empty(),
        "ratchet drift:\n{}\n\ncounts found now (lower baseline.json `ratchets` to these; never raise them):\n{}",
        render(&v),
        serde_json::to_string_pretty(&ratchets_json(found)).expect("json")
    );
}

#[test]
fn workspace_non_test_loc_matches_cap_and_baseline() {
    let baseline = std::fs::read_to_string(guard_dir().join("loc-baseline.json"))
        .expect("read loc-baseline.json");
    let found = &metrics().non_test;
    let v = check_loc_cap(found, &baseline).expect("parse loc-baseline.json");
    assert!(
        v.is_empty(),
        "LOC cap violations:\n{}\n\ncurrent files over {MAX_NON_TEST_LOC} non-test LOC:\n{}",
        render(&v),
        serde_json::to_string_pretty(&loc_baseline_json(found)).expect("json")
    );
}

#[test]
fn workspace_test_loc_stays_within_baseline() -> TestResult {
    let root = workspace_root();
    let baseline = std::fs::read_to_string(root.join(TEST_LOC_BASELINE))?;
    let rust = &metrics().rust_test;
    let ts = ts_test_loc(&root)?;
    let base = base_baseline(&root)?;
    let v = check_test_loc(rust, &ts, &baseline, base.as_deref())?;
    let measured = serde_json::to_string_pretty(&test_loc_baseline_json(rust, &ts))?;
    assert!(
        v.is_empty(),
        "test LOC violations:\n{}\n\nmeasured test LOC (record only units new in this change; \
         never raise a ceiling):\n{measured}",
        render(&v),
    );
    Ok(())
}

#[test]
fn workspace_lint_set_matches_pin() {
    let pin =
        std::fs::read_to_string(guard_dir().join("lint-pin.json")).expect("read lint-pin.json");
    let root = workspace_root();
    let (v, current) = metrics().check_lint_pin(&root, &pin).expect("pin readable");
    assert!(
        v.is_empty(),
        "lint set weakened:\n{}\n\ncurrent lint set (raise the pin to it only in a gated PR):\n{}",
        render(&v),
        serde_json::to_string_pretty(&current).expect("json")
    );
}
