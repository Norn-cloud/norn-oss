use std::cmp::Ordering;
use std::collections::BTreeMap;

use hegel::generators as gs;
use hegel::{Database, HealthCheck, Hegel, Settings, TestCase};
use norn_skeleton_guard::ratchet::{
    IGNORE_WITHOUT_ISSUE, INNER_ALLOW, RULES, RatchetCounts, TEST_SLEEP, TEST_WITHOUT_ASSERTION,
    TOO_MANY_LINES_ALLOW, check_ratchets, count_source, ratchet_counts, ratchets_json,
};
use serde_json::json;

const TESTS: &str = "crates/demo/src/tests.rs";
const TEST_ATTRS: [&str; 3] = ["#[test]", "#[tokio::test]", "#[wasm_bindgen_test]"];
const CHECKS: [(&str, bool); 12] = [
    ("let _ = f();", false),
    ("assert!(true);", false),
    ("f().await;", false),
    ("assert_eq!(f(), 1);", true),
    ("debug_assert!(f());", true),
    ("f().unwrap();", true),
    ("f().expect_err(\"refused\");", true),
    ("assert_round_trip(f());", true),
    ("let Some(x) = f() else { panic!(\"none\") };", true),
    ("for x in f() { if x { unreachable!() } }", true),
    ("tokio::select! { v = f() => assert!(v) }", true),
    ("cmd().assert().success();", true),
];
const ALLOWS: [(&str, usize); 8] = [
    ("", 0),
    ("#[allow(clippy::too_many_lines, reason = \"x\")]", 1),
    ("#[expect(clippy::too_many_lines, reason = \"x\")]", 1),
    (
        "#[cfg_attr(test, allow(clippy::too_many_lines, reason = \"x\"))]",
        1,
    ),
    ("#[allow(clippy::unwrap_used, reason = \"x\")]", 0),
    ("#[allow(clippy::pedantic, reason = \"x\")]", 1),
    ("#[expect(warnings, reason = \"x\")]", 1),
    (
        "#[cfg_attr(all(true, not(false)), expect(clippy::too_many_lines, clippy::all, reason = \"x\"))]",
        2,
    ),
];
const INNER: [(&str, usize, usize); 5] = [
    ("#![allow(clippy::unwrap_used, reason = \"x\")]", 1, 0),
    ("#![allow(clippy::too_many_lines, reason = \"x\")]", 1, 1),
    (
        "#![cfg_attr(true, allow(clippy::pedantic, reason = \"x\"))]",
        1,
        0,
    ),
    ("#![warn(clippy::pedantic)]", 0, 0),
    ("#![expect(warnings, reason = \"x\")]", 1, 0),
];
const SLEEPS: [&str; 7] = [
    "std::thread::sleep(D);",
    "tokio::time::sleep(D);",
    "nap(D);",
    "t::sleep(D);",
    "tm::sleep(D);",
    "wrap!(nap(D));",
    "tokio::select! { _ = time::sleep(D) => {} }",
];

fn settings(cases: u64) -> Settings {
    Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow])
}

fn num(tc: &TestCase, max: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(max))
}

fn flag(tc: &TestCase) -> bool {
    tc.draw(gs::booleans())
}

fn ignore_attr(kind: usize, issue: usize) -> (String, usize) {
    match kind {
        1 => ("#[ignore]".to_owned(), 1),
        2 => ("#[ignore = \"slow\"]".to_owned(), 1),
        3 => (format!("#[ignore = \"#{issue}: needs a cell\"]"), 0),
        4 => (
            format!("#[ignore = \"https://github.com/example/repo/issues/{issue}\"]"),
            0,
        ),
        5 => ("#[cfg_attr(miri, ignore)]".to_owned(), 1),
        6 => (format!("#[cfg_attr(miri, ignore = \"see #{issue}\")]"), 0),
        7 => (format!("#[ignore = \"# {issue} spaced\"]"), 1),
        8 => ("#[cfg_attr(all(true, test), ignore)]".to_owned(), 1),
        _ => (String::new(), 0),
    }
}

struct Source {
    text: String,
    test_file: bool,
    broken: bool,
    expected: BTreeMap<&'static str, usize>,
}

fn draw_source(tc: &TestCase) -> Source {
    let mut expected: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut bump = |rule: &'static str, by: usize| {
        if by > 0 {
            let slot = expected.entry(rule).or_insert(0);
            *slot = slot.saturating_add(by);
        }
    };
    let mut parts: Vec<String> = Vec::new();
    for _ in 0..num(tc, 2) {
        let (attr, inner, too_many) = INNER.get(num(tc, 4)).copied().unwrap_or_default();
        parts.push(format!("{attr}\n"));
        bump(INNER_ALLOW, inner);
        bump(TOO_MANY_LINES_ALLOW, too_many);
    }
    parts.push(
        "use std::thread::sleep as nap;\nuse std::thread as t;\nuse tokio::time::{self as tm};\n"
            .to_owned(),
    );
    let mut unscoped = 0_usize;
    for name in 0..num(tc, 3) {
        let (ignore, unlinked) = ignore_attr(num(tc, 9), num(tc, 99));
        let (allow, allows) = ALLOWS.get(num(tc, 7)).copied().unwrap_or_default();
        let test = flag(tc).then(|| TEST_ATTRS.get(num(tc, 2)).copied().unwrap_or_default());
        let (should_panic, cfg_test, fallible) = (flag(tc), flag(tc), flag(tc));
        let (check, checks) = CHECKS.get(num(tc, 11)).copied().unwrap_or_default();
        let sleeps: Vec<&str> = (0..num(tc, 3))
            .filter_map(|_| SLEEPS.get(num(tc, 6)).copied())
            .collect();
        let attrs = [
            ignore.as_str(),
            allow,
            test.unwrap_or_default(),
            if should_panic { "#[should_panic]" } else { "" },
            if cfg_test { "#[cfg(test)]" } else { "" },
        ];
        let (ret, tail) = if fallible {
            ("-> Result<(), E>", "f()?; Ok(())")
        } else {
            ("", "")
        };
        parts.push(format!(
            "{}\nfn a{name}() {ret} {{ {check} {} {tail} }}\n",
            attrs.join("\n"),
            sleeps.join(" ")
        ));
        bump(IGNORE_WITHOUT_ISSUE, unlinked);
        bump(TOO_MANY_LINES_ALLOW, allows);
        if test.is_some() && !(should_panic || fallible || checks) {
            bump(TEST_WITHOUT_ASSERTION, 1);
        }
        if test.is_some() || cfg_test {
            bump(TEST_SLEEP, sleeps.len());
        } else {
            unscoped = unscoped.saturating_add(sleeps.len());
        }
    }
    for _ in 0..num(tc, 2) {
        parts.push(
            "proptest! { #[test] #[ignore] fn h(x in 0..1u8) { prop_assert!(x < 1); } }\n"
                .to_owned(),
        );
        bump(IGNORE_WITHOUT_ISSUE, 1);
    }
    let test_file = flag(tc);
    if test_file {
        bump(TEST_SLEEP, unscoped);
    }
    let broken = flag(tc) && flag(tc);
    if broken {
        parts.push("#[cfg_attr(true)]\nfn broken() {}\n".to_owned());
    }
    Source {
        text: parts.concat(),
        test_file,
        broken,
        expected,
    }
}

#[test]
fn rule_counts_match_model() {
    Hegel::new(|tc| {
        let source = draw_source(&tc);
        let counted = count_source(&source.text, source.test_file);
        if source.broken {
            assert!(counted.is_err(), "{}", source.text);
        } else {
            assert_eq!(counted.unwrap(), source.expected, "{}", source.text);
        }
    })
    .settings(settings(64))
    .run();
}

fn seed(test_sleeps: usize, prod_sleeps: usize) -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("crates/demo/src");
    std::fs::create_dir_all(&src)?;
    std::fs::write(src.join("lib.rs"), "#[cfg(test)]\nmod tests;\nmod util;\n")?;
    let sleep = |name: &str, count: usize| {
        format!("fn {name}() {{ std::thread::sleep(D); }}\n").repeat(count)
    };
    std::fs::write(src.join("util.rs"), sleep("wait", prod_sleeps))?;
    std::fs::write(src.join("tests.rs"), sleep("a", test_sleeps))?;
    Ok(dir)
}

fn verdict_model(sleeps: usize, allowed: usize, corrupt: usize) -> Option<Vec<String>> {
    let fix = RULES
        .iter()
        .find(|(rule, _)| *rule == TEST_SLEEP)
        .map(|(_, fix)| *fix)?;
    let key = format!("`ratchets.{TEST_SLEEP}.\"{TESTS}\"`");
    let stale = |set: String| {
        vec![format!(
            "[ratchet-stale] {TESTS} is down to {sleeps} × {TEST_SLEEP} from {allowed}: {set} in crates/norn-skeleton-guard/baseline.json in this PR."
        )]
    };
    (corrupt == 0).then(|| match (sleeps.cmp(&allowed), sleeps) {
        (Ordering::Equal, _) => Vec::new(),
        (Ordering::Greater, _) => vec![format!(
            "[ratchet-exceeded] {TESTS} has {sleeps} × {TEST_SLEEP}, baseline.json allows {allowed}. Counted: {fix} The baseline only goes down; never raise it."
        )],
        (Ordering::Less, 0) => stale(format!("delete {key}")),
        (Ordering::Less, _) => stale(format!("set {key} to {sleeps}")),
    })
}

#[test]
fn ratchet_baseline_verdict_matches_model() {
    Hegel::new(|tc| {
        let (sleeps, prod, allowed, corrupt) = (num(&tc, 3), num(&tc, 2), num(&tc, 3), num(&tc, 4));
        let dir = seed(sleeps, prod).unwrap();
        let found = ratchet_counts(dir.path()).unwrap();
        let mut ratchets = ratchets_json(&RatchetCounts::new());
        if allowed > 0 {
            ratchets[TEST_SLEEP][TESTS] = json!(allowed);
        }
        match corrupt {
            1 => ratchets["made-up"] = json!({}),
            2 => ratchets[TEST_SLEEP]["a.rs"] = json!(0),
            3 => {
                if let Some(rules) = ratchets.as_object_mut() {
                    rules.remove(INNER_ALLOW);
                }
            }
            _ => {}
        }
        let baseline = if corrupt == 4 {
            json!({})
        } else {
            json!({ "ratchets": ratchets })
        };
        let verdict = check_ratchets(&found, &baseline.to_string())
            .map(|found| found.iter().map(ToString::to_string).collect::<Vec<_>>());
        assert_eq!(verdict.ok(), verdict_model(sleeps, allowed, corrupt));
    })
    .settings(settings(24))
    .run();
}
