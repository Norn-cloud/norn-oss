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

const WORKSPACE: &str = r#"[workspace]
members = []

[workspace.lints.rust]
unsafe_code = "forbid"
unreachable_pub = "warn"

[workspace.lints.clippy]
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"
"#;

const GUARD: &str = r#"[package]
name = "guard"

[lints.rust]
unsafe_code = "forbid"
unreachable_pub = "warn"

[lints.clippy]
pedantic = { level = "warn", priority = -1 }
unwrap_used = "deny"
"#;

const CLIPPY: &str = r#"allow-unwrap-in-tests = true
allow-dbg-in-tests = false
too-many-arguments-threshold = 7
disallowed-methods = [
  { path = "std::process::exit", reason = "x" },
]
"#;

const MEMBER: &str = "[package]\nname = \"a\"\n\n[lints]\nworkspace = true\n";
const SRC: &str = "crates/a/src/lib.rs";
const LIB: &str = "#![deny(clippy::disallowed_types)]\n";

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, text).expect("write");
}

fn seed(root: &Path) {
    write(root, "Cargo.toml", WORKSPACE);
    write(root, "crates/norn-skeleton-guard/Cargo.toml", GUARD);
    write(root, "clippy.toml", CLIPPY);
    write(root, "crates/a/Cargo.toml", MEMBER);
    write(root, SRC, LIB);
}

/// Applies `edit` to `rel` (relative to a freshly seeded tree pinned before
/// the edit) and returns the violations.
fn after(rel: &str, edit: impl FnOnce(&str) -> String) -> Vec<Violation> {
    let dir = tempfile::tempdir().expect("tempdir");
    seed(dir.path());
    let pin = current_pin(dir.path()).expect("pin").to_string();
    let unmodified = check_lint_pin(dir.path(), &pin).expect("ok");
    assert_eq!(unmodified, Vec::<Violation>::new());
    let text = std::fs::read_to_string(dir.path().join(rel)).expect("read");
    write(dir.path(), rel, &edit(&text));
    check_lint_pin(dir.path(), &pin).expect("ok")
}

#[test]
fn weakening_the_workspace_lints_fails_and_raising_passes() {
    let unwrap = "unwrap_used = \"deny\"";
    let guard = "crates/norn-skeleton-guard/Cargo.toml";
    let root = "Cargo.toml";
    let lower = &["lint-lowered"][..];
    let cases = [
        (root, unwrap, "unwrap_used = \"warn\"", lower),
        (
            root,
            "unsafe_code = \"forbid\"",
            "unsafe_code = \"allow\"",
            lower,
        ),
        (root, "unwrap_used = \"deny\"\n", "", &["lint-removed"]),
        (root, "priority = -1", "priority = 1", &["lint-changed"]),
        (
            root,
            "unreachable_pub = \"warn\"",
            "unreachable_pub = \"deny\"",
            &[],
        ),
        (
            root,
            unwrap,
            "unwrap_used = \"deny\"\nexpect_used = \"warn\"",
            &[],
        ),
        (guard, unwrap, "unwrap_used = \"allow\"", lower),
    ];
    for (rel, from, to, want) in cases {
        let v = after(rel, |text| text.replace(from, to));
        assert_eq!(rules_of(&v), want, "{rel}: {from} -> {to}\n{}", render(&v));
    }
}

#[test]
fn weakening_clippy_toml_fails_and_tightening_passes() {
    let dbg = "allow-dbg-in-tests = false";
    let weakened = &["clippy-toml-weakened"][..];
    let cases = [
        (dbg, "allow-dbg-in-tests = true", weakened),
        (
            dbg,
            "allow-dbg-in-tests = false\nallow-print-in-tests = true",
            weakened,
        ),
        (
            "allow-unwrap-in-tests = true",
            "allow-unwrap-in-tests = false",
            &[],
        ),
        (
            "  { path = \"std::process::exit\", reason = \"x\" },\n",
            "",
            weakened,
        ),
        (
            "]\n",
            "  { path = \"std::env::var\", reason = \"y\" },\n]\n",
            &[],
        ),
        (
            "too-many-arguments-threshold = 7",
            "too-many-arguments-threshold = 12",
            &["clippy-toml-changed"],
        ),
    ];
    for (from, to, want) in cases {
        let v = after("clippy.toml", |text| text.replace(from, to));
        assert_eq!(rules_of(&v), want, "{from} -> {to}\n{}", render(&v));
    }
}

#[test]
fn crate_root_levels_and_member_lint_tables_are_held() {
    let lowered = &["inner-level-lowered"][..];
    let cases = [
        (String::new(), lowered),
        (LIB.replace("deny", "warn"), lowered),
        (LIB.replace("deny", "forbid"), &[]),
        (
            "#![cfg_attr(any(), deny(clippy::disallowed_types))]".into(),
            lowered,
        ),
        (
            "#![cfg_attr(feature = \"never\", deny(clippy::disallowed_types))]".into(),
            lowered,
        ),
        (
            "#![cfg_attr(true, deny(clippy::disallowed_types))]".into(),
            lowered,
        ),
    ];
    for (source, want) in cases {
        let v = after(SRC, |_| source.clone());
        assert_eq!(rules_of(&v), want, "{source}\n{}", render(&v));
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
fn weakening_rivet_workspace_lints_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    seed(dir.path());
    let rel = "crates/norn-cell-rivet/Cargo.toml";
    write(dir.path(), rel, &format!("{MEMBER}\n{WORKSPACE}"));
    let pin = current_pin(dir.path()).expect("pin").to_string();
    let unmodified = check_lint_pin(dir.path(), &pin).expect("ok");
    assert_eq!(unmodified, Vec::<Violation>::new());
    let weakened = format!(
        "{MEMBER}\n{}",
        WORKSPACE.replace("unwrap_used = \"deny\"", "unwrap_used = \"warn\"")
    );
    write(dir.path(), rel, &weakened);
    let v = check_lint_pin(dir.path(), &pin).expect("ok");
    assert_eq!(rules_of(&v), ["lint-lowered"], "{}", render(&v));
}

#[test]
fn inner_allows_are_counted_per_lint() {
    let source = r#"
        #![allow(clippy::unwrap_used, clippy::expect_used, reason = "x")]
        #![cfg_attr(test, expect(dead_code, reason = "x"))]
        #![deny(clippy::panic)]
        #[allow(clippy::indexing_slicing, reason = "an item allow is not crate-level")]
        fn f() {}
        mod m { #![allow(unreachable_pub, reason = "module-level counts too")] }
    "#;
    let counts = count_source(source, false).expect("parses");
    assert_eq!(counts.get(INNER_ALLOW), Some(&4), "{counts:?}");
}

#[test]
fn a_new_crate_level_allow_fails_the_ratchet() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    write(root, SRC, "#![allow(unreachable_pub, reason = \"x\")]\n");
    let found = ratchet_counts(dir.path()).expect("scan");
    let baseline = serde_json::json!({ "ratchets": ratchets_json(&found) }).to_string();
    assert!(
        baseline.contains("crates/a/src/lib.rs: unreachable_pub"),
        "{baseline}"
    );
    write(root, SRC, "#![allow(clippy::pedantic, reason = \"x\")]\n");
    let v = check_ratchets(&ratchet_counts(dir.path()).expect("scan"), &baseline).expect("ok");
    assert_eq!(
        rules_of(&v),
        ["ratchet-exceeded", "ratchet-stale"],
        "{}",
        render(&v)
    );
}
