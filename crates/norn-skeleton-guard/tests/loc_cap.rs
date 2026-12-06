//! Per-file non-test LOC cap and shrink-only baseline canaries.
#![allow(
    clippy::expect_used,
    reason = "test helpers fail fast on unreadable fixtures"
)]

mod common;

use common::render;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use norn_skeleton_guard::Violation;
use norn_skeleton_guard::loc_cap::{
    MAX_NON_TEST_LOC, check_loc_cap, loc_baseline_json, loc_counts, non_test_loc,
};
use norn_skeleton_guard::markdown::{MARKDOWN_BASELINE, check_markdown_docs};
use norn_skeleton_guard::test_loc::TEST_LOC_BASELINE;
use serde_json::{Value, json};

fn rules_of(violations: &[Violation]) -> Vec<&'static str> {
    violations.iter().map(|v| v.rule).collect()
}

fn repeat_lines(count: usize) -> String {
    let mut out = String::new();
    for idx in 0..count {
        writeln!(out, "const LINE_{idx}: usize = {idx};").expect("write line");
    }
    out
}

fn write_file(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    std::fs::write(path, text).expect("write");
}

#[test]
fn new_file_over_cap_fails_and_at_cap_passes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let baseline = loc_baseline_json(&BTreeMap::new()).to_string();

    write_file(
        dir.path(),
        "crates/demo/src/at_cap.rs",
        &repeat_lines(MAX_NON_TEST_LOC),
    );
    let ok = check_loc_cap(&loc_counts(dir.path()).expect("scan"), &baseline).expect("check");
    assert!(ok.is_empty(), "{}", render(&ok));

    write_file(
        dir.path(),
        "crates/demo/src/over_cap.rs",
        &repeat_lines(MAX_NON_TEST_LOC.saturating_add(1)),
    );
    let bad = check_loc_cap(&loc_counts(dir.path()).expect("scan"), &baseline).expect("check");
    assert_eq!(rules_of(&bad), ["loc-cap-exceeded"], "{}", render(&bad));
    assert!(
        bad.first()
            .is_some_and(|v| v.message.contains("crates/demo/src/over_cap.rs")),
        "{}",
        render(&bad)
    );
}

#[test]
fn allowlisted_file_growing_by_one_line_fails_and_shrinking_passes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let ceiling = MAX_NON_TEST_LOC.saturating_add(25);
    let rel = "crates/demo/src/legacy.rs";
    write_file(dir.path(), rel, &repeat_lines(ceiling));

    let initial = loc_counts(dir.path()).expect("scan");
    assert_eq!(initial.get(rel), Some(&ceiling));
    let baseline = loc_baseline_json(&initial).to_string();
    assert_eq!(
        check_loc_cap(&initial, &baseline).expect("check"),
        Vec::<Violation>::new()
    );

    write_file(dir.path(), rel, &repeat_lines(ceiling.saturating_add(1)));
    let grew = check_loc_cap(&loc_counts(dir.path()).expect("scan"), &baseline).expect("check");
    assert_eq!(rules_of(&grew), ["loc-cap-exceeded"], "{}", render(&grew));
    assert!(
        grew.first()
            .is_some_and(|v| v.message.contains(&ceiling.to_string())),
        "{}",
        render(&grew)
    );

    write_file(dir.path(), rel, &repeat_lines(ceiling.saturating_sub(1)));
    let shrunk = check_loc_cap(&loc_counts(dir.path()).expect("scan"), &baseline).expect("check");
    assert!(shrunk.is_empty(), "{}", render(&shrunk));

    write_file(dir.path(), rel, &repeat_lines(10));
    let tiny = check_loc_cap(&loc_counts(dir.path()).expect("scan"), &baseline).expect("check");
    assert!(tiny.is_empty(), "{}", render(&tiny));
}

#[test]
fn non_test_loc_excludes_cfg_test_items_and_test_files_accurately() {
    let mut with_tail_tests = repeat_lines(MAX_NON_TEST_LOC);
    with_tail_tests.push_str("#[cfg(test)]\nmod tests {\n");
    with_tail_tests.push_str(&repeat_lines(500));
    with_tail_tests.push_str("}\n");
    assert_eq!(non_test_loc(&with_tail_tests), MAX_NON_TEST_LOC);

    let top_decl = format!(
        "#[cfg(test)]\nmod sub_tests;\n{}",
        repeat_lines(MAX_NON_TEST_LOC.saturating_add(5))
    );
    assert_eq!(non_test_loc(&top_decl), MAX_NON_TEST_LOC.saturating_add(5));

    let commented = format!(
        "// #[cfg(test)]\nconst S: &str = \"#[cfg(test)]\\nmod fake {{}}\";\n{}",
        repeat_lines(10)
    );
    assert_eq!(non_test_loc(&commented), 12);

    let dir = tempfile::tempdir().expect("tempdir");
    write_file(
        dir.path(),
        "crates/demo/src/lib.rs",
        "#[cfg(test)]\nmod helper_tests;\npub fn ok() {}\n",
    );
    write_file(
        dir.path(),
        "crates/demo/src/helper_tests.rs",
        &repeat_lines(1_500),
    );
    write_file(
        dir.path(),
        "crates/demo/tests/integration.rs",
        &repeat_lines(2_000),
    );
    let counts = loc_counts(dir.path()).expect("scan");
    assert_eq!(counts.get("crates/demo/src/lib.rs"), Some(&1));
    assert!(!counts.contains_key("crates/demo/src/helper_tests.rs"));
    assert!(!counts.contains_key("crates/demo/tests/integration.rs"));
}

#[test]
fn malformed_loc_baselines_are_refused() {
    let found = BTreeMap::new();
    for bad in [
        json!({}),
        json!({ "max_non_test_loc": 1_500, "files": {} }),
        json!({ "max_non_test_loc": MAX_NON_TEST_LOC }),
        json!({ "max_non_test_loc": MAX_NON_TEST_LOC, "files": { "crates/a/src/lib.rs": 1_000 } }),
        json!({ "max_non_test_loc": MAX_NON_TEST_LOC, "files": { "crates/a/src/lib.rs": 0 } }),
    ] {
        assert!(
            check_loc_cap(&found, &bad.to_string()).is_err(),
            "{bad} must be refused"
        );
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "test-only guard exercising its own CI shrink-only shell gate in a temp git repo"
)]
fn run_shrink_gate(repo: &Path) -> (bool, String) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/baseline-shrink-only.sh");
    let output = std::process::Command::new("bash")
        .arg(script)
        .arg("HEAD")
        .current_dir(repo)
        .output()
        .expect("run baseline-shrink-only.sh");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    (output.status.success(), format!("{stdout}{stderr}"))
}

#[expect(
    clippy::disallowed_methods,
    reason = "initialize a disposable git repo to test baseline-shrink-only.sh"
)]
fn init_shrink_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for &(path, text) in files {
        write_file(dir.path(), path, text);
    }
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .current_dir(dir.path())
            .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
            .args(args)
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "--quiet"]);
    git(&["add", "."]);
    git(&["commit", "--quiet", "-m", "base"]);
    dir
}

const BASELINE: &str = "crates/norn-skeleton-guard/baseline.json";
const LOC: &str = "crates/norn-skeleton-guard/loc-baseline.json";
const QUALITY: &str = "crates/norn-skeleton-guard/quality-baseline.json";
const STRICT_DOC: &str = "docs/spec.md";
const EDITABLE_DOC: &str = "README.md";

fn loc_fixtures() -> [(&'static str, String); 2] {
    [
        (
            BASELINE,
            json!({
                "norn_edges": [], "third_party": [], "norn_ir_validators": [],
                "ring0_ui_modules": ["crates/norn-checker/src/ui_view.rs"],
                "ratchets": {
                    "ignore-without-issue": {}, "test-sleep": {}, "test-without-assertion": {},
                    "too-many-lines-allow": { "crates/a/src/lib.rs": 2 }, "inner-allow": {}
                }
            })
            .to_string(),
        ),
        (LOC, loc_fixture(&json!({ "crates/a/src/lib.rs": 1_200 }))),
    ]
}

fn loc_fixture(files: &Value) -> String {
    json!({ "max_non_test_loc": MAX_NON_TEST_LOC, "files": files }).to_string()
}

#[test]
fn shrink_only_script_rejects_loc_ratchet_and_ui_growth() {
    let [(base, base_json), (loc, loc_json)] = loc_fixtures();
    let dir = init_shrink_repo(&[(base, &base_json), (loc, &loc_json)]);
    let root = dir.path();
    let (ok, out) = run_shrink_gate(root);
    assert!(ok, "{out}");

    let mut skeleton: Value = serde_json::from_str(&base_json).expect("fixture");
    skeleton["ring0_ui_modules"] = json!([]);
    skeleton["ratchets"]["too-many-lines-allow"]["crates/a/src/lib.rs"] = json!(1);
    write_file(root, base, &skeleton.to_string());
    write_file(
        root,
        loc,
        &loc_fixture(&json!({ "crates/a/src/lib.rs": 1_150 })),
    );
    let (ok, out) = run_shrink_gate(root);
    assert!(ok, "{out}");

    for (files, message) in [
        (json!({ "crates/a/src/lib.rs": 1_201 }), "ceiling rose"),
        (
            json!({ "crates/a/src/lib.rs": 1_200, "crates/b/src/lib.rs": 1_050 }),
            "new entry",
        ),
    ] {
        write_file(root, loc, &loc_fixture(&files));
        let (ok, out) = run_shrink_gate(root);
        assert!(!ok && out.contains(message), "{out}");
    }

    write_file(root, loc, &loc_json);
    skeleton["ring0_ui_modules"] = json!([
        "crates/norn-checker/src/ui_view.rs",
        "crates/norn-checker/src/ui_new.rs"
    ]);
    write_file(root, base, &skeleton.to_string());
    let (ok, out) = run_shrink_gate(root);
    assert!(!ok && out.contains("ring0_ui_modules"), "{out}");
}

#[test]
fn shrink_only_script_freezes_quality_ceilings() {
    let dir = init_shrink_repo(&[(QUALITY, r#"{"norn-a":{"option-soup":2}}"#)]);
    let root = dir.path();
    write_file(root, QUALITY, r#"{"norn-a":{"option-soup":1}}"#);
    let (ok, out) = run_shrink_gate(root);
    assert!(ok, "{out}");
    write_file(
        root,
        QUALITY,
        r#"{"norn-a":{"option-soup":3,"fn-bool-params":1},"norn-b":{"option-soup":1}}"#,
    );
    let (ok, out) = run_shrink_gate(root);
    for needle in [
        "norn-a.option-soup: ceiling rose from 2 to 3",
        "norn-a.fn-bool-params: ceiling rose from 0 to 1",
        "norn-b.option-soup: ceiling rose from 0 to 1",
    ] {
        assert!(!ok && out.contains(needle), "{out}");
    }
}

#[test]
fn shrink_only_script_rejects_raised_test_loc_ceilings_and_old_unit_entries() {
    let base = json!({ "rust": { "crates/a": 100 }, "ts": { "apps/web": 40 } });
    let dir = init_shrink_repo(&[
        (TEST_LOC_BASELINE, &base.to_string()),
        ("crates/old/src/lib.rs", ""),
        ("apps/old/package.json", "{}"),
        (
            "crates/named/Cargo.toml",
            "[package]\nname = \"named-pkg\"\n\n[[test]]\nname = \"suites\"\n",
        ),
        ("packages/ui/package.json", r#"{"name": "@demo/ui"}"#),
    ]);
    let root = dir.path();
    write_file(root, "crates/new/src/lib.rs", "");

    let updated = |section: &str, unit: &str, value| {
        let mut payload = base.clone();
        payload[section][unit] = value;
        payload
    };
    let raised = Some("ceiling rose");
    let existing = Some("exists on");
    let malformed = Some("malformed");
    let cases = [
        (base.clone(), None),
        (json!({ "rust": { "crates/a": 99 }, "ts": {} }), None),
        (updated("rust", "crates/new", json!(7)), None),
        (updated("rust", "crates/a", json!(101)), raised),
        (updated("ts", "apps/web", json!(41)), raised),
        (updated("rust", "crates/old", json!(1)), existing),
        (updated("ts", "apps/old", json!(1)), existing),
        (updated("rust", "named-pkg", json!(1)), existing),
        (updated("ts", "@demo/ui", json!(1)), existing),
        (updated("rust", "suites", json!(3)), None),
        (updated("rust", "fresh-pkg", json!(3)), None),
        (json!({ "rust": { "crates/a": 100 } }), malformed),
        (json!({ "rust": { "crates/a": 1.5 }, "ts": {} }), malformed),
    ];
    for (payload, refusal) in cases {
        write_file(root, TEST_LOC_BASELINE, &payload.to_string());
        let (ok, out) = run_shrink_gate(root);
        assert!(
            refusal.map_or(ok, |needle| !ok && out.contains(needle)),
            "{payload} expected {refusal:?}:\n{out}"
        );
    }
}

#[test]
fn shrink_only_script_rejects_empty_and_malformed_json() {
    let [(base, base_json), (loc, loc_json)] = loc_fixtures();
    let dir = init_shrink_repo(&[(base, &base_json), (loc, &loc_json)]);
    let root = dir.path();
    for (rel, original, extra) in [
        (loc, loc_json, [r#"{"max_non_test_loc": 1000, "files": null}"#, r#"{"max_non_test_loc": "1000", "files": {}}"#].as_slice()),
        (base, base_json, [r#"{"norn_edges":[],"third_party":[],"norn_ir_validators":[],"ring0_ui_modules":null,"ratchets":{}}"#].as_slice()),
    ] {
        for bad in ["", "null", "{}"].into_iter().chain(extra.iter().copied()) {
            write_file(root, rel, bad);
            let (ok, out) = run_shrink_gate(root);
            assert!(!ok, "{rel} with `{bad}` must fail closed; got:\n{out}");
        }
        write_file(root, rel, &original);
    }
}

fn markdown_fixture(bytes: u64) -> String {
    json!({ "editable": { EDITABLE_DOC: 4 }, "shrink_only": { STRICT_DOC: bytes } }).to_string()
}

#[test]
fn markdown_guard_checks_paths_bytes_and_both_budget_modes() {
    let baseline = markdown_fixture(2);
    let dir = init_shrink_repo(&[(STRICT_DOC, "é"), (EDITABLE_DOC, "a")]);
    let root = dir.path();
    let rules = |baseline: &str, ratchet| {
        rules_of(&check_markdown_docs(root, baseline, ratchet).expect("Markdown check"))
    };

    write_file(root, EDITABLE_DOC, "abcd");
    assert_eq!(rules(&baseline, true), Vec::<&str>::new());
    write_file(root, EDITABLE_DOC, "abcde");
    assert_eq!(rules(&baseline, true), ["markdown-ceiling"]);
    write_file(root, EDITABLE_DOC, "abcd");

    write_file(root, STRICT_DOC, "é!");
    assert_eq!(rules(&baseline, false), ["markdown-ceiling"]);
    write_file(root, STRICT_DOC, "a");
    assert_eq!(rules(&baseline, false), Vec::<&str>::new());
    assert_eq!(rules(&baseline, true), ["markdown-ratchet"]);
    let shrunk = markdown_fixture(1);
    assert_eq!(rules(&shrunk, true), Vec::<&str>::new());

    write_file(root, "docs/new.MD", "");
    assert_eq!(rules(&shrunk, true), ["markdown-unlisted"]);
}

#[test]
fn shrink_only_script_freezes_markdown_paths_and_ceilings() {
    let baseline = markdown_fixture(2);
    let dir = init_shrink_repo(&[(MARKDOWN_BASELINE, &baseline)]);
    let root = dir.path();
    for (next, message) in [
        (markdown_fixture(1), None),
        (markdown_fixture(3), Some("ceiling rose")),
        (
            json!({ "editable": { EDITABLE_DOC: 5 }, "shrink_only": {} }).to_string(),
            Some("ceiling rose"),
        ),
        (
            json!({ "editable": { STRICT_DOC: 2 }, "shrink_only": {} }).to_string(),
            Some("new entry"),
        ),
    ] {
        write_file(root, MARKDOWN_BASELINE, &next);
        let (ok, out) = run_shrink_gate(root);
        assert!(
            message.map_or(ok, |text| !ok && out.contains(text)),
            "{out}"
        );
    }
    std::fs::remove_file(root.join(MARKDOWN_BASELINE)).expect("remove baseline");
    let (ok, out) = run_shrink_gate(root);
    assert!(!ok && out.contains("missing or malformed"), "{out}");
}

#[test]
fn non_item_cfg_test_attributes_cannot_swallow_production_lines() {
    let over = MAX_NON_TEST_LOC.saturating_add(5);
    let body = repeat_lines(over);

    let struct_field = format!("struct S {{\n    #[cfg(test)]\n    _x: (),\n}}\n{body}");
    assert!(
        non_test_loc(&struct_field) > MAX_NON_TEST_LOC,
        "struct field #[cfg(test)] leaked: counted {}",
        non_test_loc(&struct_field)
    );

    let enum_variant = format!("enum E {{\n    #[cfg(test)]\n    Variant,\n}}\n{body}");
    assert!(
        non_test_loc(&enum_variant) > MAX_NON_TEST_LOC,
        "enum variant #[cfg(test)] leaked: counted {}",
        non_test_loc(&enum_variant)
    );

    let mut fn_body = String::new();
    for idx in 0..over {
        writeln!(fn_body, "    let _v_{idx} = {idx};").expect("write stmt");
    }
    let fn_param = format!("pub fn huge(#[cfg(test)] _x: ()) {{\n{fn_body}}}\n");
    assert!(
        non_test_loc(&fn_param) > MAX_NON_TEST_LOC,
        "fn parameter #[cfg(test)] leaked: counted {}",
        non_test_loc(&fn_param)
    );

    let closure_param =
        format!("pub fn wrap() {{\n    let _f = |#[cfg(test)] _x: ()| {{\n{fn_body}    }};\n}}\n");
    assert!(
        non_test_loc(&closure_param) > MAX_NON_TEST_LOC,
        "closure parameter #[cfg(test)] leaked: counted {}",
        non_test_loc(&closure_param)
    );

    let same_line =
        "const A: usize = 1; #[cfg(test)] mod t {}\n#[cfg(test)] mod u {} const B: usize = 2;\n";
    assert_eq!(non_test_loc(same_line), 2);
}

#[test]
fn dual_included_and_src_tests_production_files_are_not_exempted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let baseline = loc_baseline_json(&BTreeMap::new()).to_string();
    let over_body = repeat_lines(MAX_NON_TEST_LOC.saturating_add(5));

    write_file(
        dir.path(),
        "crates/foo/src/lib.rs",
        "pub mod huge;\n#[cfg(test)]\n#[path = \"huge.rs\"]\nmod _alias;\npub mod tests;\n",
    );
    write_file(dir.path(), "crates/foo/src/huge.rs", &over_body);

    write_file(dir.path(), "crates/foo/src/tests/mod.rs", "pub mod big;\n");
    write_file(dir.path(), "crates/foo/src/tests/big.rs", &over_body);

    let counts = loc_counts(dir.path()).expect("scan");
    assert!(
        counts
            .get("crates/foo/src/huge.rs")
            .is_some_and(|loc| *loc > MAX_NON_TEST_LOC),
        "dual-included file was wrongly exempted: {counts:?}"
    );
    assert!(
        counts
            .get("crates/foo/src/tests/big.rs")
            .is_some_and(|loc| *loc > MAX_NON_TEST_LOC),
        "src/tests/big.rs production file was wrongly exempted: {counts:?}"
    );

    let violations = check_loc_cap(&counts, &baseline).expect("check");
    assert_eq!(
        rules_of(&violations),
        ["loc-cap-exceeded", "loc-cap-exceeded"],
        "{}",
        render(&violations)
    );
    assert!(
        violations
            .iter()
            .any(|v| v.message.contains("crates/foo/src/huge.rs")),
        "{}",
        render(&violations)
    );
    assert!(
        violations
            .iter()
            .any(|v| v.message.contains("crates/foo/src/tests/big.rs")),
        "{}",
        render(&violations)
    );
}

#[test]
fn inline_path_and_cfg_attr_path_mods_cannot_be_exempted_by_test_decoy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let baseline = loc_baseline_json(&BTreeMap::new()).to_string();
    let over_body = repeat_lines(MAX_NON_TEST_LOC.saturating_add(5));

    write_file(
        dir.path(),
        "crates/foo/src/lib.rs",
        concat!(
            "#[path = \"real\"]\n",
            "pub mod a {\n",
            "    pub mod huge;\n",
            "}\n",
            "#[cfg(test)]\n",
            "#[path = \"real/huge.rs\"]\n",
            "mod _decoy_inline;\n",
            "#[cfg_attr(all(), path = \"real_cfg\")]\n",
            "pub mod b {\n",
            "    pub mod huge_cfg;\n",
            "}\n",
            "#[cfg(test)]\n",
            "#[path = \"real_cfg/huge_cfg.rs\"]\n",
            "mod _decoy_inline_cfg;\n",
            "#[cfg_attr(all(), path = \"huge_all.rs\")]\n",
            "pub mod prod_alias;\n",
            "#[cfg(test)]\n",
            "#[path = \"huge_all.rs\"]\n",
            "mod _decoy_all;\n",
            "#[cfg_attr(true, path = \"huge_true.rs\")]\n",
            "pub mod prod_alias_true;\n",
            "#[cfg(test)]\n",
            "#[path = \"huge_true.rs\"]\n",
            "mod _decoy_true;\n",
        ),
    );
    write_file(dir.path(), "crates/foo/src/real/huge.rs", &over_body);
    write_file(
        dir.path(),
        "crates/foo/src/real_cfg/huge_cfg.rs",
        &over_body,
    );
    write_file(dir.path(), "crates/foo/src/huge_all.rs", &over_body);
    write_file(dir.path(), "crates/foo/src/huge_true.rs", &over_body);

    let counts = loc_counts(dir.path()).expect("scan");
    let expected_files = [
        "crates/foo/src/real/huge.rs",
        "crates/foo/src/real_cfg/huge_cfg.rs",
        "crates/foo/src/huge_all.rs",
        "crates/foo/src/huge_true.rs",
    ];
    for rel in expected_files {
        assert!(
            counts.get(rel).is_some_and(|loc| *loc > MAX_NON_TEST_LOC),
            "{rel} was wrongly exempted: {counts:?}"
        );
    }

    let violations = check_loc_cap(&counts, &baseline).expect("check");
    assert_eq!(
        rules_of(&violations),
        [
            "loc-cap-exceeded",
            "loc-cap-exceeded",
            "loc-cap-exceeded",
            "loc-cap-exceeded",
        ],
        "{}",
        render(&violations)
    );
    for rel in expected_files {
        assert!(
            violations.iter().any(|v| v.message.contains(rel)),
            "missing violation for {rel}:\n{}",
            render(&violations)
        );
    }

    let bad_dir = tempfile::tempdir().expect("tempdir");
    write_file(
        bad_dir.path(),
        "crates/foo/src/lib.rs",
        "#[cfg_attr(true)]\npub mod broken;\n",
    );
    assert!(loc_counts(bad_dir.path()).is_err());
}
