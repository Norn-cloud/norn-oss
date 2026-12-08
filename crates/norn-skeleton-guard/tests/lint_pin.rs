//! The lint set can only get stricter: the workspace matches `lint-pin.json`,
//! and every way of weakening it is caught on a throwaway tree.
#![allow(
    clippy::expect_used,
    reason = "test helpers fail fast on unreadable fixtures"
)]

mod common;

use common::render;

use std::path::Path;

use norn_skeleton_guard::Violation;
use norn_skeleton_guard::lint_pin::{check_lint_pin, current_pin};
use norn_skeleton_guard::ratchet::{
    INNER_ALLOW, check_ratchets, count_source, ratchet_counts, ratchets_json,
};

fn rules_of(violations: &[Violation]) -> Vec<&'static str> {
    violations.iter().map(|v| v.rule).collect()
}

const WORKSPACE: &str = "[workspace]\nmembers = []\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\nunreachable_pub = \"warn\"\n[workspace.lints.clippy]\npedantic = { level = \"warn\", priority = -1 }\nunwrap_used = \"deny\"\n";
const GUARD: &str = "[package]\nname = \"guard\"\n[lints.rust]\nunsafe_code = \"forbid\"\nunreachable_pub = \"warn\"\n[lints.clippy]\npedantic = { level = \"warn\", priority = -1 }\nunwrap_used = \"deny\"\n";
const CLIPPY: &str = "allow-unwrap-in-tests = true\nallow-dbg-in-tests = false\ntoo-many-arguments-threshold = 7\ndisallowed-methods = [\n  { path = \"std::process::exit\", reason = \"x\" },\n]\n";
const MEMBER: &str = "[package]\nname = \"a\"\n\n[lints]\nworkspace = true\n";
const SRC: &str = "crates/a/src/lib.rs";
const LIB: &str = "#![deny(clippy::disallowed_types)]\n";

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, text).expect("write");
}

fn seed(root: &Path) {
    for (rel, text) in [
        ("Cargo.toml", WORKSPACE),
        ("crates/norn-skeleton-guard/Cargo.toml", GUARD),
        ("clippy.toml", CLIPPY),
        ("crates/a/Cargo.toml", MEMBER),
        (SRC, LIB),
    ] {
        write(root, rel, text);
    }
}

/// Applies `edit` to `rel` (relative to a freshly seeded tree pinned before
/// the edit) and returns the violations.
fn after(rel: &str, edit: impl FnOnce(&str) -> String) -> Vec<Violation> {
    let dir = tempfile::tempdir().expect("tempdir");
    seed(dir.path());
    let pin = current_pin(dir.path()).expect("pin").to_string();
    assert_eq!(check_lint_pin(dir.path(), &pin).expect("ok"), []);
    let text = std::fs::read_to_string(dir.path().join(rel)).expect("read");
    write(dir.path(), rel, &edit(&text));
    check_lint_pin(dir.path(), &pin).expect("ok")
}

#[test]
#[rustfmt::skip]
fn lint_pin_and_clippy_toml_rules_are_enforced() {
    let lower = &["lint-lowered"][..];
    let weak = &["clippy-toml-weakened"][..];
    for (rel, from, to, want) in [
        ("Cargo.toml", "unwrap_used = \"deny\"", "unwrap_used = \"warn\"", lower),
        ("Cargo.toml", "unsafe_code = \"forbid\"", "unsafe_code = \"allow\"", lower),
        ("Cargo.toml", "unwrap_used = \"deny\"\n", "", &["lint-removed"]),
        ("Cargo.toml", "priority = -1", "priority = 1", &["lint-changed"]),
        ("Cargo.toml", "unreachable_pub = \"warn\"", "unreachable_pub = \"deny\"", &[]),
        ("Cargo.toml", "unwrap_used = \"deny\"", "unwrap_used = \"deny\"\nexpect_used = \"warn\"", &[]),
        ("crates/norn-skeleton-guard/Cargo.toml", "unwrap_used = \"deny\"", "unwrap_used = \"allow\"", lower),
        ("clippy.toml", "allow-dbg-in-tests = false", "allow-dbg-in-tests = true", weak),
        ("clippy.toml", "allow-dbg-in-tests = false", "allow-dbg-in-tests = false\nallow-print-in-tests = true", weak),
        ("clippy.toml", "allow-unwrap-in-tests = true", "allow-unwrap-in-tests = false", &[]),
        ("clippy.toml", "  { path = \"std::process::exit\", reason = \"x\" },\n", "", weak),
        ("clippy.toml", "]\n", "  { path = \"std::env::var\", reason = \"y\" },\n]\n", &[]),
        ("clippy.toml", "too-many-arguments-threshold = 7", "too-many-arguments-threshold = 12", &["clippy-toml-changed"]),
    ] {
        let v = after(rel, |text| text.replace(from, to));
        assert_eq!(rules_of(&v), want, "{rel}: {from} -> {to}\n{}", render(&v));
    }
}

#[test]
fn crate_root_levels_and_member_lint_tables_are_held() {
    let lowered = &["inner-level-lowered"][..];
    let cases = [
        (String::new(), lowered),
        (LIB.replace("deny", "warn"), lowered),
        (LIB.replace("deny", "forbid"), &[]),
    ];
    for (source, want) in cases {
        let v = after(SRC, |_| source.clone());
        assert_eq!(rules_of(&v), want, "{source}\n{}", render(&v));
    }
    for condition in ["any()", "feature = \"never\"", "true"] {
        let source = format!("#![cfg_attr({condition}, deny(clippy::disallowed_types))]");
        let v = after(SRC, |_| source.clone());
        assert_eq!(rules_of(&v), lowered, "{source}\n{}", render(&v));
    }
    let own = after("crates/a/Cargo.toml", |text| {
        format!("{text}\n[lints.rust]\nunsafe_code = \"allow\"\n")
    });
    assert_eq!(rules_of(&own), ["crate-lints"], "{}", render(&own));
}

#[test]
fn inner_level_sequential_overrides_and_sticky_forbid() {
    for weakened in [
        "#![deny(clippy::disallowed_types)]\n#![warn(clippy::disallowed_types)]\n",
        "#![deny(clippy::disallowed_types)]\n#![allow(clippy::disallowed_types)]\n",
        "#![deny(clippy::disallowed_types)]\n#![expect(clippy::disallowed_types)]\n",
        "#![deny(clippy::disallowed_types)]\n#![cfg_attr(true, warn(clippy::disallowed_types))]\n",
        "#![deny(clippy::disallowed_types)]\n#![cfg_attr(all(), allow(clippy::disallowed_types))]\n",
        "#![warn(clippy::disallowed_types)]\n#![cfg_attr(true, deny(clippy::disallowed_types))]\n",
    ] {
        let v = after(SRC, |_| weakened.to_owned());
        assert_eq!(rules_of(&v), ["inner-level-lowered"], "{}", render(&v));
    }

    let dir = tempfile::tempdir().expect("tempdir");
    seed(dir.path());
    write(dir.path(), SRC, "#![forbid(unsafe_code)]\n");
    let pin = current_pin(dir.path()).expect("pin").to_string();
    write(
        dir.path(),
        SRC,
        "#![forbid(unsafe_code)]\n#![warn(unsafe_code)]\n#![cfg_attr(true, allow(unsafe_code))]\n",
    );
    let sticky = check_lint_pin(dir.path(), &pin).expect("ok");
    assert!(sticky.is_empty(), "{}", render(&sticky));

    seed(dir.path());
    let pin = current_pin(dir.path()).expect("pin").to_string();
    write(dir.path(), SRC, &format!("{LIB}#![cfg_attr(true)]\n"));
    assert!(check_lint_pin(dir.path(), &pin).is_err());
}

#[test]
fn shadow_clippy_toml_files_are_rejected() {
    for shadow in [
        ".clippy.toml",
        "crates/a/clippy.toml",
        "crates/a/.clippy.toml",
    ] {
        let dir = tempfile::tempdir().expect("tempdir");
        seed(dir.path());
        let pin = current_pin(dir.path()).expect("pin").to_string();
        write(dir.path(), shadow, "allow-unwrap-in-tests = true\n");
        let v = check_lint_pin(dir.path(), &pin).expect("ok");
        assert_eq!(rules_of(&v), ["shadow-clippy-toml"], "{}", render(&v));
    }
}

#[test]
#[rustfmt::skip]
fn rivet_workspace_and_inner_allow_ratchets_are_enforced() {
    let dir = tempfile::tempdir().expect("tempdir");
    seed(dir.path());
    let rel = "crates/norn-cell-rivet/Cargo.toml";
    write(dir.path(), rel, &format!("{MEMBER}\n{WORKSPACE}"));
    let pin = current_pin(dir.path()).expect("pin").to_string();
    assert_eq!(check_lint_pin(dir.path(), &pin).expect("ok"), []);
    write(dir.path(), rel, &format!("{MEMBER}\n{}", WORKSPACE.replace("unwrap_used = \"deny\"", "unwrap_used = \"warn\"")));
    assert_eq!(rules_of(&check_lint_pin(dir.path(), &pin).expect("ok")), ["lint-lowered"]);

    let source = "#![allow(clippy::unwrap_used, clippy::expect_used, reason = \"x\")]\n#![cfg_attr(test, expect(dead_code, reason = \"x\"))]\n#![deny(clippy::panic)]\n#[allow(clippy::indexing_slicing, reason = \"x\")]\nfn f() {}\nmod m { #![allow(unreachable_pub, reason = \"x\")] }\n";
    assert_eq!(count_source(source, false).expect("parses").get(INNER_ALLOW), Some(&4));

    let root = dir.path();
    write(root, SRC, "#![allow(unreachable_pub, reason = \"x\")]\n");
    let baseline = serde_json::json!({ "ratchets": ratchets_json(&ratchet_counts(root).expect("scan")) }).to_string();
    assert!(baseline.contains("crates/a/src/lib.rs: unreachable_pub"), "{baseline}");
    write(root, SRC, "#![allow(clippy::pedantic, reason = \"x\")]\n");
    let v = check_ratchets(&ratchet_counts(root).expect("scan"), &baseline).expect("ok");
    assert_eq!(rules_of(&v), ["ratchet-exceeded", "ratchet-stale"], "{}", render(&v));
}
