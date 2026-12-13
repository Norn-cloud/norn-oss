//! Per-file non-test LOC cap and shrink-only baseline canaries.
#![allow(
    clippy::expect_used,
    reason = "test helpers fail fast on unreadable fixtures"
)]

mod common;

use common::{render, rules_of};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use norn_skeleton_guard::{
    config::Config,
    loc_cap::{MAX_NON_TEST_LOC, check_loc_cap, loc_baseline_json, loc_counts, non_test_loc},
    markdown::{MARKDOWN_BASELINE, check_markdown_docs},
    test_loc::TEST_LOC_BASELINE,
    workspace::{Options, run},
};
use serde_json::{Value, json};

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
fn loc_cap_checks_new_and_allowlisted_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let empty = loc_baseline_json(&BTreeMap::new()).to_string();
    let ceiling = MAX_NON_TEST_LOC.saturating_add(25);
    let rel = "crates/demo/src/lib.rs";
    let counts = |lines| {
        write_file(dir.path(), rel, &repeat_lines(lines));
        loc_counts(dir.path()).expect("scan")
    };
    let initial = counts(ceiling);
    assert_eq!(initial.get(rel), Some(&ceiling));
    let recorded = loc_baseline_json(&initial).to_string();
    for (baseline, lines, limit) in [
        (&empty, MAX_NON_TEST_LOC, MAX_NON_TEST_LOC),
        (&empty, MAX_NON_TEST_LOC.saturating_add(1), MAX_NON_TEST_LOC),
        (&recorded, ceiling, ceiling),
        (&recorded, ceiling.saturating_sub(1), ceiling),
        (&recorded, ceiling.saturating_add(1), ceiling),
        (&recorded, 10, ceiling),
    ] {
        let findings = check_loc_cap(&counts(lines), baseline).expect("check");
        if lines > limit {
            assert_eq!(rules_of(&findings), ["loc-cap-exceeded"]);
            let message = render(&findings);
            assert!(message.contains(rel), "{message}");
            assert!(message.contains(&limit.to_string()), "{message}");
        } else {
            assert!(findings.is_empty(), "{}", render(&findings));
        }
    }
}

#[test]
fn non_test_loc_excludes_cfg_test_items_and_test_files_accurately() {
    let (body, suite) = (repeat_lines(MAX_NON_TEST_LOC), repeat_lines(500));
    let (over, extra) = (MAX_NON_TEST_LOC.saturating_add(5), repeat_lines(5));
    let comment = "// #[cfg(test)]\nconst S: &str = \"#[cfg(test)]\\nmod fake {{}}\";\n".to_owned();
    for (source, expected) in [
        (
            format!("{body}#[cfg(test)]\nmod tests {{\n{suite}}}\n"),
            MAX_NON_TEST_LOC,
        ),
        (format!("#[cfg(test)]\nmod sub_tests;\n{body}{extra}"), over),
        (comment, 2),
    ] {
        assert_eq!(non_test_loc(&source), expected);
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let lib = "#[cfg(test)]\nmod helper_tests;\npub fn ok() {}\n".to_owned();
    for (file, source) in [
        ("src/lib.rs", lib),
        ("src/helper_tests.rs", repeat_lines(1_500)),
        ("tests/integration.rs", repeat_lines(2_000)),
    ] {
        write_file(dir.path(), &format!("crates/demo/{file}"), &source);
    }
    let expected = BTreeMap::from([("crates/demo/src/lib.rs".into(), 1)]);
    assert_eq!(loc_counts(dir.path()).expect("scan"), expected);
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
        assert!(check_loc_cap(&found, &bad.to_string()).is_err(), "{bad}");
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "test-only guard exercising its own CI shrink-only guard in a temp git repo"
)]
fn run_shrink_gate(repo: &Path) -> (bool, String) {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_norn-gate"))
        .args(["check", "--only", "baseline-shrink-only"])
        .args(["--base", "HEAD", "--top", "0"])
        .current_dir(repo)
        .output()
        .expect("run baseline-shrink-only");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    (output.status.success(), format!("{stdout}{stderr}"))
}

#[expect(
    clippy::disallowed_methods,
    reason = "initialize a disposable git repo to test baseline-shrink-only"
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
const SHELFWARE: &str = "crates/norn-skeleton-guard/shelfware-baseline.json";
const QUALITY: &str = "crates/norn-skeleton-guard/quality-baseline.json";
const STRICT_DOC: &str = "docs/spec.md";
const EDITABLE_DOC: &str = "README.md";

#[test]
fn first_toml_allowlist_only_grandfathers_paths_from_the_base() {
    let allowlist = "crates/norn-skeleton-guard/non-toml-allowlist.toml";
    let dir = init_shrink_repo(&[("legacy.yml", "{}")]);
    for (paths, expected) in [(r#"["legacy.yml"]"#, true), (r#"["new.json"]"#, false)] {
        write_file(dir.path(), allowlist, &format!("paths = {paths}"));
        let (ok, out) = run_shrink_gate(dir.path());
        assert_eq!(ok, expected, "{out}");
    }
}

fn loc_fixtures() -> [(&'static str, String); 2] {
    let skeleton = json!({
        "norn_edges": [], "third_party": [], "norn_ir_validators": [],
        "ring0_ui_modules": ["crates/norn-checker/src/ui_view.rs"],
        "ratchets": {
            "ignore-without-issue": {}, "test-sleep": {}, "test-without-assertion": {},
            "too-many-lines-allow": { "crates/a/src/lib.rs": 2 }, "inner-allow": {}
        }
    });
    [
        (BASELINE, skeleton.to_string()),
        (LOC, loc_fixture(&json!({ "crates/a/src/lib.rs": 1_200 }))),
    ]
}

fn loc_fixture(files: &Value) -> String {
    json!({ "max_non_test_loc": MAX_NON_TEST_LOC, "files": files }).to_string()
}

fn assert_shrink(repo: &Path, expected: &[&str]) {
    let (ok, out) = run_shrink_gate(repo);
    assert_eq!(ok, expected.is_empty(), "{out}");
    for &needle in expected {
        assert!(out.contains(needle), "missing {needle:?} in:\n{out}");
    }
}

#[test]
fn shrink_only_guard_rejects_loc_ratchet_and_ui_growth() {
    let [(base, base_json), (loc, loc_json)] = loc_fixtures();
    let dir = init_shrink_repo(&[(base, &base_json), (loc, &loc_json)]);
    let root = dir.path();
    assert_shrink(root, &[]);
    let mut skeleton: Value = serde_json::from_str(&base_json).expect("fixture");
    skeleton["ring0_ui_modules"] = json!([]);
    skeleton["ratchets"]["too-many-lines-allow"]["crates/a/src/lib.rs"] = json!(1);
    write_file(root, base, &skeleton.to_string());
    write_file(
        root,
        loc,
        &loc_fixture(&json!({ "crates/a/src/lib.rs": 1_150 })),
    );
    assert_shrink(root, &[]);
    for (files, message) in [
        (json!({ "crates/a/src/lib.rs": 1_201 }), "ceiling rose"),
        (
            json!({ "crates/a/src/lib.rs": 1_200, "crates/b/src/lib.rs": 1_050 }),
            "new entry",
        ),
    ] {
        write_file(root, loc, &loc_fixture(&files));
        assert_shrink(root, &[message]);
    }
    write_file(root, loc, &loc_json);
    skeleton["ring0_ui_modules"] = json!([
        "crates/norn-checker/src/ui_view.rs",
        "crates/norn-checker/src/ui_new.rs"
    ]);
    write_file(root, base, &skeleton.to_string());
    assert_shrink(root, &["ring0_ui_modules"]);
}

#[test]
fn runtime_reachability_checks_callers_and_shelfware_baseline() -> Result<(), String> {
    let dir = init_shrink_repo(&[(SHELFWARE, r#"["norn-cell::direct","norn-cell::removed"]"#)]);
    let root = dir.path();
    let cell = "pub mod direct {} pub mod named { pub struct Named; } pub mod glob { pub struct ViaGlob; } pub mod unused {} pub mod test_only { pub fn run() {} } #[cfg(test)] pub mod ignored {} pub use self::named::{Named as Alias}; pub use glob::*; pub use norn_projections::cross as handoff;";
    let runtime = "use norn_cell::{direct as alias, Alias, ViaGlob}; fn entry() { norn_cell::handoff::run(); } #[cfg(kani)] mod test_only; fn check() { #[cfg(kani)] { norn_cell::test_only::run(); } } #[test] fn helper() { norn_cell::test_only::run(); }";
    let test_only = "use norn_cell::test_only;";
    for (file, source) in [
        ("norn-cell/src/lib.rs", cell),
        (
            "norn-projections/src/lib.rs",
            "pub mod cross { pub fn run() {} }",
        ),
        ("norn-api/src/lib.rs", runtime),
        ("norn-api/src/test_only.rs", test_only),
        ("norn-api/src/tests/mod.rs", test_only),
    ] {
        write_file(root, &format!("crates/{file}"), source);
    }
    let opts = Options {
        only: &["runtime-reachability"],
        ..Options::default()
    };
    let report = run(root, &Config::default(), &opts)?;
    assert!(report.cargo_fallback.is_none());
    let check = report.checks.first().ok_or("expected one check")?;
    let findings: Vec<_> = check
        .violations
        .iter()
        .map(|v| (v.rule, v.message.split_whitespace().next()))
        .collect();
    assert_eq!(
        findings,
        [
            ("shelfware-stale", Some("norn-cell::direct")),
            ("shelfware-stale", Some("norn-cell::removed")),
            ("shelfware-unwired", Some("norn-cell::test_only")),
            ("shelfware-unwired", Some("norn-cell::unused")),
        ]
    );
    write_file(root, SHELFWARE, "[]");
    assert_shrink(root, &[]);
    write_file(root, SHELFWARE, r#"["norn-cell::unused"]"#);
    assert_shrink(root, &["baseline is shrink-only", "norn-cell::unused"]);
    Ok(())
}

#[test]
fn workspace_file_checks_see_violations_on_cache_hits() -> Result<(), String> {
    let suite = r#"#[path="../../b/tests/support/rest.rs"] mod rest; mod present;"#;
    let shared = "fn demo() { crate::absent::scope(); crate::present::scope(); }";
    let verus = "verus! { proof fn sample() { assume(false); } }";
    let lean = "-- axiom ignored\n/- /- sorry -/ admit -/\naxiom missing : True";
    let contract = "verification/ordered-fold-v1/contract.toml";
    let reads = "verification/ordered-fold-v1/partition-reads.toml";
    let stale = "crates/norn-testkit/tests/decision/evaluate.rs";
    let bad_c = format!("[[rule]]\nevidence = [\"crates/a/src/lib.rs\", \"{stale}\"]\n");
    let bad_r = "[[invariant]]\nevidence = [\"crates/a/src/lib.rs\", \"crates/missing.rs\"]\n";
    let allow = "crates/norn-skeleton-guard/non-toml-allowlist.toml";
    let dir = init_shrink_repo(&[
        ("crates/a/src/lib.rs", verus),
        ("crates/a/tests/suites.rs", suite),
        ("crates/b/tests/support/rest.rs", shared),
        ("verification/Main.lean", lean),
        (
            "verification/archive/Old.lean",
            "theorem retired : True := sorry",
        ),
        ("app/wrangler.jsonc", "{}"),
        (
            "package.json",
            r#"{"scripts":{"deploy":"wrangler pages deploy dist"}}"#,
        ),
        (allow, "paths = []"),
        ("fixtures/allowed.yaml", "{}"),
        ("registry/standards/coverage.toml", ""),
        ("registry/packs/projection.toml", ""),
        ("docs/repo-settings.toml", ""),
        ("LAWS.toml", ""),
        (contract, bad_c.as_str()),
        (reads, bad_r),
    ]);
    let root = dir.path();
    let cache = root.join(".git/scan");
    let (proof, iac, links) = ("proof-hygiene", "alchemy-only-iac", "spec-links");
    let opts = Options {
        only: &[proof, iac, links, "toml-first", "shared-fixture-root"],
        cache: Some(&cache),
        ..Options::default()
    };
    write_file(root, "new.json", "{}");
    for hits in [0, 3] {
        let report = run(root, &Config::default(), &opts)?;
        for check in &report.checks {
            let expected = if [proof, iac, links].contains(&check.name) {
                2
            } else {
                1
            };
            assert_eq!(check.violations.len(), expected, "{}", check.name);
            if check.name == links {
                let text = render(&check.violations);
                for needle in [contract, stale, reads, "crates/missing.rs"] {
                    assert!(text.contains(needle), "{text}");
                }
            }
        }
        assert_eq!(report.scan.cache_hits, hits);
    }
    let valid = "[[rule]]\nevidence = [\"crates/a/src/lib.rs\"]\n";
    for manifest in [contract, reads] {
        write_file(root, manifest, valid);
    }
    let clean = Options {
        only: &[links],
        ..Options::default()
    };
    assert!(run(root, &Config::default(), &clean)?.ok);
    Ok(())
}

#[test]
fn shrink_only_guard_freezes_quality_ceilings() {
    let dir = init_shrink_repo(&[(QUALITY, r#"{"norn-a":{"option-soup":2}}"#)]);
    let root = dir.path();
    write_file(root, QUALITY, r#"{"norn-a":{"option-soup":1}}"#);
    assert_shrink(root, &[]);
    let raised = r#"{"norn-a":{"option-soup":3,"fn-bool-params":1},"norn-b":{"option-soup":1}}"#;
    write_file(root, QUALITY, raised);
    assert_shrink(
        root,
        &[
            "norn-a.option-soup: ceiling rose from 2 to 3",
            "norn-a.fn-bool-params: ceiling rose from 0 to 1",
            "norn-b.option-soup: ceiling rose from 0 to 1",
        ],
    );
}

#[test]
fn shrink_only_guard_rejects_raised_test_loc_ceilings_and_old_unit_entries() {
    let base = json!({ "rust": { "crates/a": 100 }, "ts": { "apps/web": 40 } });
    let named = "[package]\nname = \"named-pkg\"\n\n[[test]]\nname = \"suites\"\n";
    let dir = init_shrink_repo(&[
        (TEST_LOC_BASELINE, &base.to_string()),
        ("crates/old/src/lib.rs", ""),
        ("apps/old/package.json", "{}"),
        ("crates/named/Cargo.toml", named),
        ("packages/ui/package.json", r#"{"name": "@demo/ui"}"#),
    ]);
    let root = dir.path();
    write_file(root, "crates/new/src/lib.rs", "");
    let updated = |section: &str, unit: &str, value| {
        let mut payload = base.clone();
        payload[section][unit] = value;
        payload
    };
    let (raised, existing, malformed) =
        (Some("ceiling rose"), Some("exists on"), Some("malformed"));
    for (payload, refusal) in [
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
    ] {
        write_file(root, TEST_LOC_BASELINE, &payload.to_string());
        assert_shrink(root, refusal.as_slice());
    }
}

#[test]
fn shrink_only_guard_rejects_empty_and_malformed_json() {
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
    let (base, shrunk) = (markdown_fixture(2), markdown_fixture(1));
    let dir = init_shrink_repo(&[(STRICT_DOC, "é"), (EDITABLE_DOC, "a")]);
    let root = dir.path();
    let check = |doc: &str, ratchet| {
        rules_of(&check_markdown_docs(root, doc, ratchet).expect("Markdown check"))
    };
    for (path, body, doc, ratchet, expected) in [
        (EDITABLE_DOC, "abcd", &base, true, None),
        (EDITABLE_DOC, "abcde", &base, true, Some("markdown-ceiling")),
        (EDITABLE_DOC, "abcd", &base, true, None),
        (STRICT_DOC, "é!", &base, false, Some("markdown-ceiling")),
        (STRICT_DOC, "a", &base, false, None),
        (STRICT_DOC, "a", &base, true, Some("markdown-ratchet")),
        (STRICT_DOC, "a", &shrunk, true, None),
        ("docs/new.MD", "", &shrunk, true, Some("markdown-unlisted")),
    ] {
        write_file(root, path, body);
        assert_eq!(check(doc, ratchet), expected.as_slice());
    }
}

#[test]
fn shrink_only_guard_freezes_markdown_paths_and_ceilings() {
    let dir = init_shrink_repo(&[(MARKDOWN_BASELINE, &markdown_fixture(2))]);
    let root = dir.path();
    let raised = json!({ "editable": { EDITABLE_DOC: 5 }, "shrink_only": {} }).to_string();
    let moved = json!({ "editable": { STRICT_DOC: 2 }, "shrink_only": {} }).to_string();
    for (next, message) in [
        (markdown_fixture(1), None),
        (markdown_fixture(3), Some("ceiling rose")),
        (raised, Some("ceiling rose")),
        (moved, Some("new entry")),
    ] {
        write_file(root, MARKDOWN_BASELINE, &next);
        assert_shrink(root, message.as_slice());
    }
    std::fs::remove_file(root.join(MARKDOWN_BASELINE)).expect("remove baseline");
    assert_shrink(root, &["missing or malformed"]);
}

#[test]
fn non_item_cfg_test_attributes_cannot_swallow_production_lines() {
    let over = MAX_NON_TEST_LOC.saturating_add(5);
    let body = repeat_lines(over);
    let mut stmts = String::new();
    for idx in 0..over {
        writeln!(stmts, "    let _v_{idx} = {idx};").expect("write stmt");
    }
    for source in [
        format!("struct S {{\n    #[cfg(test)]\n    _x: (),\n}}\n{body}"),
        format!("enum E {{\n    #[cfg(test)]\n    Variant,\n}}\n{body}"),
        format!("pub fn huge(#[cfg(test)] _x: ()) {{\n{stmts}}}\n"),
        format!("pub fn wrap() {{\n    let _f = |#[cfg(test)] _x: ()| {{\n{stmts}    }};\n}}\n"),
    ] {
        assert!(
            non_test_loc(&source) > MAX_NON_TEST_LOC,
            "test marker hid production LOC"
        );
    }
    let same =
        "const A: usize = 1; #[cfg(test)] mod t {}\n#[cfg(test)] mod u {} const B: usize = 2;\n";
    assert_eq!(non_test_loc(same), 2);
}

#[test]
fn dual_included_and_src_tests_production_files_are_not_exempted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let over = repeat_lines(MAX_NON_TEST_LOC.saturating_add(5));
    let lib = "pub mod huge;\n#[cfg(test)]\n#[path = \"huge.rs\"]\nmod _alias;\npub mod tests;\n";
    let (huge, big) = ("crates/foo/src/huge.rs", "crates/foo/src/tests/big.rs");
    for (rel, body) in [
        ("crates/foo/src/lib.rs", lib),
        (huge, over.as_str()),
        ("crates/foo/src/tests/mod.rs", "pub mod big;\n"),
        (big, over.as_str()),
    ] {
        write_file(dir.path(), rel, body);
    }
    assert_production_over_cap(dir.path(), &[huge, big]);
}

#[test]
fn inline_path_and_cfg_attr_path_mods_cannot_be_exempted_by_test_decoy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let over = repeat_lines(MAX_NON_TEST_LOC.saturating_add(5));
    let (mut source, mut paths) = (String::new(), Vec::new());
    for (idx, (file, decl)) in [
        (
            "real/huge.rs",
            r#"#[path = "real"] pub mod a { pub mod huge; }"#,
        ),
        (
            "real_cfg/huge_cfg.rs",
            r#"#[cfg_attr(all(), path = "real_cfg")] pub mod b { pub mod huge_cfg; }"#,
        ),
        (
            "huge_all.rs",
            r#"#[cfg_attr(all(), path = "huge_all.rs")] pub mod prod_alias;"#,
        ),
        (
            "huge_true.rs",
            r#"#[cfg_attr(true, path = "huge_true.rs")] pub mod prod_alias_true;"#,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        writeln!(
            source,
            "{decl}\n#[cfg(test)]\n#[path = {file:?}]\nmod _decoy_{idx};"
        )
        .expect("write source");
        let path = format!("crates/foo/src/{file}");
        write_file(dir.path(), &path, &over);
        paths.push(path);
    }
    write_file(dir.path(), "crates/foo/src/lib.rs", &source);
    assert_production_over_cap(dir.path(), &paths);
    let bad = tempfile::tempdir().expect("tempdir");
    let broken = "#[cfg_attr(true)]\npub mod broken;\n";
    write_file(bad.path(), "crates/foo/src/lib.rs", broken);
    assert!(loc_counts(bad.path()).is_err());
}

fn assert_production_over_cap(root: &Path, paths: &[impl AsRef<str>]) {
    let counts = loc_counts(root).expect("scan");
    let baseline = loc_baseline_json(&BTreeMap::new()).to_string();
    let violations = check_loc_cap(&counts, &baseline).expect("check");
    let msg = render(&violations);
    assert_eq!(
        rules_of(&violations),
        vec!["loc-cap-exceeded"; paths.len()],
        "{msg}"
    );
    for path in paths {
        let p = path.as_ref();
        let ok = counts.get(p).is_some_and(|loc| *loc > MAX_NON_TEST_LOC)
            && violations.iter().any(|v| v.message.contains(p));
        assert!(ok, "{p}: {counts:?}\n{msg}");
    }
}
