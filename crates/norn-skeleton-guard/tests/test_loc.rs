//! Per-unit test LOC ceilings: the workspace stays within its baseline, the
//! counter measures exactly the lines the non-test LOC cap subtracts, and the
//! shrink-only gate refuses raised ceilings and new entries for old units.
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use norn_skeleton_guard::Violation;
use norn_skeleton_guard::loc_cap::loc_counts;
use norn_skeleton_guard::test_loc::{
    TEST_LOC_BASELINE, TestLoc, check_test_loc, is_ts_test_file, parse_test_loc_baseline,
    rust_test_loc, test_loc_baseline_json, ts_test_loc,
};
use serde_json::json;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn workspace_root() -> TestResult<PathBuf> {
    Ok(Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?)
}

fn render(violations: &[Violation]) -> String {
    violations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n")
}

fn rules_of(violations: &[Violation]) -> Vec<&'static str> {
    violations.iter().map(|v| v.rule).collect()
}

fn lines(count: usize) -> TestResult<String> {
    let mut out = String::new();
    for idx in 0..count {
        writeln!(out, "const LINE_{idx}: usize = {idx};")?;
    }
    Ok(out)
}

fn write_file(root: &Path, rel: &str, text: &str) -> TestResult {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().ok_or("no parent")?)?;
    std::fs::write(path, text)?;
    Ok(())
}

fn units(pairs: &[(&str, usize)]) -> TestLoc {
    pairs
        .iter()
        .map(|(unit, count)| ((*unit).to_owned(), *count))
        .collect()
}

/// The base's baseline when CI names the base (`NORN_CI_BASE`): an absent
/// file is an empty baseline, so every entry is new and must be exact.
#[expect(
    clippy::disallowed_methods,
    reason = "test-only guard reads the trusted base's baseline with git"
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
fn workspace_test_loc_stays_within_baseline() -> TestResult {
    let root = workspace_root()?;
    let baseline = std::fs::read_to_string(root.join(TEST_LOC_BASELINE))?;
    let rust = rust_test_loc(&root)?;
    let ts = ts_test_loc(&root)?;
    let base = base_baseline(&root)?;
    let v = check_test_loc(&rust, &ts, &baseline, base.as_deref())?;
    let measured = serde_json::to_string_pretty(&test_loc_baseline_json(&rust, &ts))?;
    assert!(
        v.is_empty(),
        "test LOC violations:\n{}\n\nmeasured test LOC (record only units new in this change; \
         never raise a ceiling):\n{measured}",
        render(&v),
    );
    Ok(())
}

#[test]
fn rust_test_loc_counts_test_sources_by_package_name() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    write_file(
        root,
        "crates/demo/Cargo.toml",
        "[package]\nname = \"demo-pkg\"\n",
    )?;
    // lib.rs: 3 production lines, a 4-line `#[cfg(test)] mod tests`, and a
    // `#[cfg(test)] mod helper;` declaration (2 lines) whose file is test-only.
    let lib = format!(
        "{}#[cfg(test)]\nmod helper;\n#[cfg(test)]\nmod tests {{\n    const X: u8 = 1;\n}}\n",
        lines(3)?
    );
    write_file(root, "crates/demo/src/lib.rs", &lib)?;
    write_file(root, "crates/demo/src/helper.rs", &lines(7)?)?;
    write_file(root, "crates/demo/tests/suite.rs", &lines(11)?)?;
    write_file(root, "crates/demo/tests/support/mod.rs", &lines(5)?)?;
    write_file(root, "crates/prod/src/lib.rs", &lines(9)?)?;

    let rust = rust_test_loc(root)?;
    // 2 + 4 (lib.rs cfg(test) items) + 7 + 11 + 5, keyed by the package name;
    // `crates/prod` has no tests.
    assert_eq!(rust, units(&[("demo-pkg", 29)]));

    // Test and non-test lines partition every physical line.
    let non_test: usize = loc_counts(root)?.values().sum();
    let physical: usize = [lib.lines().count(), 7, 11, 5, 9].iter().sum();
    assert_eq!(non_test.saturating_add(29), physical);

    // Ungated `#[test]` functions, Cargo `[[test]]` targets outside `tests/`
    // (with the modules they declare) and every line of a test-support crate
    // count as tests; the non-test LOC of the other files does not move.
    let before = loc_counts(root)?;
    write_file(
        root,
        "crates/prod/src/lib.rs",
        &format!(
            "{}mod tests {{\n    #[test]\n    fn checks() {{\n        assert!(true);\n    }}\n}}\n",
            lines(9)?
        ),
    )?;
    write_file(
        root,
        "crates/prod/Cargo.toml",
        "[package]\nname = \"prod\"\n\n[[test]]\nname = \"probe\"\npath = \"checks/main.rs\"\n",
    )?;
    write_file(
        root,
        "crates/prod/checks/main.rs",
        &format!("mod part;\n{}", lines(3)?),
    )?;
    write_file(root, "crates/prod/checks/part.rs", &lines(2)?)?;
    write_file(
        root,
        "crates/norn-testkit/Cargo.toml",
        "[package]\nname = \"norn-testkit\"\n",
    )?;
    write_file(root, "crates/norn-testkit/src/lib.rs", &lines(6)?)?;
    let rust = rust_test_loc(root)?;
    // prod: the 4 lines of `#[test] fn checks` plus 4 + 2 target lines.
    assert_eq!(
        rust,
        units(&[("demo-pkg", 29), ("norn-testkit", 6), ("prod", 10)])
    );
    let after = loc_counts(root)?;
    for (path, count) in &before {
        if path != "crates/prod/src/lib.rs" {
            assert_eq!(after.get(path), Some(count), "{path}");
        }
    }
    assert_eq!(after.get("crates/prod/src/lib.rs"), Some(&15));
    Ok(())
}

#[test]
fn units_above_ceiling_or_unrecorded_fail_and_shrinking_passes() -> TestResult {
    let baseline =
        test_loc_baseline_json(&units(&[("crates/a", 100)]), &units(&[("apps/web", 40)]))
            .to_string();
    let cases: [(&str, TestLoc, TestLoc, &[&str]); 6] = [
        (
            "at ceiling",
            units(&[("crates/a", 100)]),
            units(&[("apps/web", 40)]),
            &[],
        ),
        (
            "below ceiling",
            units(&[("crates/a", 1)]),
            TestLoc::new(),
            &[],
        ),
        (
            "rust +1",
            units(&[("crates/a", 101)]),
            TestLoc::new(),
            &["test-loc-exceeded"],
        ),
        (
            "ts +1",
            TestLoc::new(),
            units(&[("apps/web", 41)]),
            &["test-loc-exceeded"],
        ),
        (
            "rust unit without ceiling",
            units(&[("crates/b", 1)]),
            TestLoc::new(),
            &["test-loc-unrecorded"],
        ),
        (
            "ts ceiling does not cover a rust unit of the same name",
            units(&[("apps/web", 1)]),
            TestLoc::new(),
            &["test-loc-unrecorded"],
        ),
    ];
    for (label, rust, ts, expected) in cases {
        let v = check_test_loc(&rust, &ts, &baseline, None)?;
        assert_eq!(rules_of(&v), expected, "{label}: {}", render(&v));
    }

    // Against the base's baseline, an entry the base lacks must be exact.
    let base = test_loc_baseline_json(&units(&[("crates/a", 100)]), &TestLoc::new()).to_string();
    for (label, measured, expected) in [
        ("new entry exact", 40, &[][..]),
        (
            "new entry with slack",
            39,
            &["test-loc-new-entry-inexact"][..],
        ),
    ] {
        let v = check_test_loc(
            &units(&[("crates/a", 90)]),
            &units(&[("apps/web", measured)]),
            &baseline,
            Some(base.as_str()),
        )?;
        assert_eq!(rules_of(&v), expected, "{label}: {}", render(&v));
    }
    Ok(())
}

#[test]
fn malformed_test_loc_baselines_are_refused() {
    for bad in [
        json!({}),
        json!({ "rust": {} }),
        json!({ "ts": {} }),
        json!({ "rust": { "crates/a": 0 }, "ts": {} }),
        json!({ "rust": { "crates/a": -1 }, "ts": {} }),
        json!({ "rust": { "crates/a": "1" }, "ts": {} }),
        json!({ "rust": [], "ts": {} }),
    ] {
        assert!(
            parse_test_loc_baseline(&bad.to_string()).is_err(),
            "{bad} must be refused"
        );
    }
}

#[test]
fn ts_test_files_are_classified_by_name_or_directory() -> TestResult {
    for (rel, expected) in [
        ("src/app.test.ts", true),
        ("src/app.spec.tsx", true),
        ("src/flow.e2e.ts", true),
        ("test/helpers.ts", true),
        ("e2e/matrix/main.tsx", true),
        ("src/__tests__/x.mjs", true),
        ("worker/tests/run.js", true),
        ("src/app.ts", false),
        ("src/testing.ts", false),
        ("test/fixtures/data.json", false),
        ("src/latest.tsx", false),
    ] {
        assert_eq!(is_ts_test_file(Path::new(rel)), expected, "{rel}");
    }

    let dir = tempfile::tempdir()?;
    let root = dir.path();
    write_file(root, "apps/web/src/app.ts", "a\nb\n")?;
    write_file(root, "apps/web/src/app.test.ts", "a\nb\nc\n")?;
    write_file(root, "apps/web/e2e/flow.ts", "a\n")?;
    write_file(root, "apps/web/node_modules/dep/index.test.js", "a\nb\n")?;
    write_file(root, "apps/web/.cache/x.test.ts", "a\n")?;
    write_file(root, "apps/empty/src/main.ts", "a\n")?;
    write_file(
        root,
        "packages/sdk/package.json",
        r#"{"name": "@demo/sdk"}"#,
    )?;
    write_file(root, "packages/sdk/test/sdk.test.ts", "a\nb\n")?;
    write_file(root, "tools/norn-ts/test/cli.test.ts", "a\nb\nc\nd\n")?;
    write_file(root, "tools/proofs/check.test.ts", "a\n")?;
    assert_eq!(
        ts_test_loc(root)?,
        units(&[
            ("@demo/sdk", 2),
            ("apps/web", 4),
            ("tools/norn-ts", 4),
            ("tools/proofs", 1)
        ])
    );
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "test-only guard exercising its own CI shrink-only shell gate in a temp git repo"
)]
fn git(root: &Path, args: &[&str]) -> TestResult {
    let status = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .status()?;
    assert!(status.success(), "git {args:?}");
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "test-only guard exercising its own CI shrink-only shell gate in a temp git repo"
)]
fn run_shrink_gate(repo: &Path) -> TestResult<(bool, String)> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/baseline-shrink-only.sh");
    let output = std::process::Command::new("bash")
        .arg(script)
        .arg("HEAD")
        .current_dir(repo)
        .output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((output.status.success(), text))
}

#[test]
fn shrink_only_script_rejects_raised_test_loc_ceilings_and_old_unit_entries() -> TestResult {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let base = json!({ "rust": { "crates/a": 100 }, "ts": { "apps/web": 40 } });
    write_file(root, TEST_LOC_BASELINE, &base.to_string())?;
    write_file(root, "crates/old/src/lib.rs", "")?;
    write_file(root, "apps/old/package.json", "{}")?;
    write_file(
        root,
        "crates/named/Cargo.toml",
        "[package]\nname = \"named-pkg\"\n\n[[test]]\nname = \"suites\"\n",
    )?;
    write_file(root, "packages/ui/package.json", r#"{"name": "@demo/ui"}"#)?;
    for args in [
        &["init", "--quiet"][..],
        &["config", "user.email", "test@example.com"][..],
        &["config", "user.name", "Test"][..],
        &["add", "."][..],
        &["commit", "--quiet", "-m", "base"][..],
    ] {
        git(root, args)?;
    }
    // A unit created by this change: its directory is absent on the base.
    write_file(root, "crates/new/src/lib.rs", "")?;

    let cases = [
        ("unchanged", base, None),
        (
            "lowered and removed",
            json!({ "rust": { "crates/a": 99 }, "ts": {} }),
            None,
        ),
        (
            "new unit",
            json!({ "rust": { "crates/a": 100, "crates/new": 7 }, "ts": { "apps/web": 40 } }),
            None,
        ),
        (
            "rust ceiling raised",
            json!({ "rust": { "crates/a": 101 }, "ts": { "apps/web": 40 } }),
            Some("ceiling rose"),
        ),
        (
            "ts ceiling raised",
            json!({ "rust": { "crates/a": 100 }, "ts": { "apps/web": 41 } }),
            Some("ceiling rose"),
        ),
        (
            "entry for a unit that exists on the base",
            json!({ "rust": { "crates/a": 100, "crates/old": 1 }, "ts": { "apps/web": 40 } }),
            Some("exists on"),
        ),
        (
            "ts entry for a unit that exists on the base",
            json!({ "rust": { "crates/a": 100 }, "ts": { "apps/web": 40, "apps/old": 1 } }),
            Some("exists on"),
        ),
        (
            "entry for a crate that exists on the base under its package name",
            json!({ "rust": { "crates/a": 100, "named-pkg": 1 }, "ts": { "apps/web": 40 } }),
            Some("exists on"),
        ),
        (
            "entry for a TS package that exists on the base under its name",
            json!({ "rust": { "crates/a": 100 }, "ts": { "apps/web": 40, "@demo/ui": 1 } }),
            Some("exists on"),
        ),
        (
            "a [[test]] target name is not a package name",
            json!({ "rust": { "crates/a": 100, "suites": 3 }, "ts": { "apps/web": 40 } }),
            None,
        ),
        (
            "new package name",
            json!({ "rust": { "crates/a": 100, "fresh-pkg": 3 }, "ts": { "apps/web": 40 } }),
            None,
        ),
        (
            "malformed",
            json!({ "rust": { "crates/a": 100 } }),
            Some("malformed"),
        ),
        (
            "non-integer",
            json!({ "rust": { "crates/a": 1.5 }, "ts": {} }),
            Some("malformed"),
        ),
    ];
    for (label, payload, refusal) in cases {
        write_file(root, TEST_LOC_BASELINE, &payload.to_string())?;
        let (ok, out) = run_shrink_gate(root)?;
        match refusal {
            None => assert!(ok, "{label} must pass:\n{out}"),
            Some(needle) => assert!(
                !ok && out.contains(needle),
                "{label} must fail with `{needle}`:\n{out}"
            ),
        }
    }
    Ok(())
}
