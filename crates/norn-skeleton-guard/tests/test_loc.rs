use std::path::Path;

use hegel::generators as gs;
use hegel::{Database, HealthCheck, Hegel, Settings, TestCase};
use norn_skeleton_guard::test_loc::{
    TS_PACKAGE_PARENTS, TestLoc, check_test_loc, is_ts_test_file, test_loc_baseline_json,
    ts_test_loc,
};
use serde_json::json;

const DIRS: [&str; 9] = [
    "src",
    "test",
    "tests",
    "__tests__",
    "e2e",
    "node_modules",
    ".cache",
    "dist",
    "fixtures",
];
const INFIXES: [&str; 4] = ["", ".test", ".spec", ".e2e"];
const EXTENSIONS: [&str; 6] = ["ts", "tsx", "mjs", "js", "json", "md"];

fn settings(cases: u64) -> Settings {
    Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow])
}

fn num(tc: &TestCase, max: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(max))
}

fn units(tc: &TestCase, prefix: &str, floor: usize) -> TestLoc {
    (0..4)
        .filter(|_| tc.draw(gs::booleans()))
        .map(|idx| (format!("{prefix}{idx}"), floor.saturating_add(num(tc, 3))))
        .collect()
}

fn verdict_model(
    found: [&TestLoc; 2],
    ceilings: [&TestLoc; 2],
    base: Option<[&TestLoc; 2]>,
) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for (idx, key) in ["rust", "ts"].into_iter().enumerate() {
        let (Some(found), Some(ceilings)) = (found.get(idx).copied(), ceilings.get(idx).copied())
        else {
            continue;
        };
        for (unit, lines) in found {
            match ceilings.get(unit) {
                Some(ceiling) if lines > ceiling => out.push(("test-loc-exceeded", unit.clone())),
                Some(_) => {}
                None => out.push(("test-loc-unrecorded", unit.clone())),
            }
        }
        let Some(base) = base.and_then(|base| base.get(idx).copied()) else {
            continue;
        };
        for (unit, ceiling) in ceilings {
            if !base.contains_key(unit) && found.get(unit).unwrap_or(&0) != ceiling {
                out.push(("test-loc-new-entry-inexact", format!("`{key}.\"{unit}\"`")));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn ts_test_loc_matches_model() {
    Hegel::new(|tc| {
        let dir = tempfile::tempdir().unwrap();
        let mut expected = TestLoc::new();
        for package in 0..tc.draw(gs::integers::<usize>().max_value(3)) {
            let parent = TS_PACKAGE_PARENTS
                .get(num(&tc, 2))
                .copied()
                .unwrap_or("apps");
            let root = dir.path().join(parent).join(format!("p{package}"));
            std::fs::create_dir_all(&root).unwrap();
            let name = tc.draw(gs::booleans()).then(|| format!("@demo/p{package}"));
            if let Some(name) = &name {
                std::fs::write(
                    root.join("package.json"),
                    json!({ "name": name }).to_string(),
                )
                .unwrap();
            }
            let mut total = 0_usize;
            for idx in 0..num(&tc, 3) {
                let dirs: Vec<&str> = (0..num(&tc, 2))
                    .filter_map(|_| DIRS.get(num(&tc, 8)).copied())
                    .collect();
                let infix = INFIXES.get(num(&tc, 3)).copied().unwrap_or_default();
                let ext = EXTENSIONS.get(num(&tc, 5)).copied().unwrap_or_default();
                let test = ["ts", "tsx", "mjs", "js"].contains(&ext)
                    && (!infix.is_empty()
                        || dirs
                            .iter()
                            .any(|d| ["test", "tests", "__tests__", "e2e"].contains(d)));
                let skipped = dirs
                    .iter()
                    .any(|d| d.starts_with('.') || ["node_modules", "dist"].contains(d));
                let file = format!("f{idx}{infix}.{ext}");
                let rel = dirs
                    .iter()
                    .copied()
                    .chain([file.as_str()])
                    .collect::<Vec<_>>()
                    .join("/");
                let lines = num(&tc, 3);
                let path = root.join(&rel);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "a\n".repeat(lines)).unwrap();
                assert_eq!(is_ts_test_file(Path::new(&rel)), test, "{rel}");
                if test && !skipped {
                    total = total.saturating_add(lines);
                }
            }
            if total > 0 {
                expected.insert(
                    name.unwrap_or_else(|| format!("{parent}/p{package}")),
                    total,
                );
            }
        }
        assert_eq!(ts_test_loc(dir.path()).unwrap(), expected);
    })
    .settings(settings(32))
    .run();
}

#[test]
fn test_loc_verdict_matches_model() {
    Hegel::new(|tc| {
        let found = [units(&tc, "crates/u", 0), units(&tc, "apps/u", 0)];
        let ceilings = [units(&tc, "crates/u", 1), units(&tc, "apps/u", 1)];
        let base = tc
            .draw(gs::booleans())
            .then(|| [units(&tc, "crates/u", 1), units(&tc, "apps/u", 1)]);
        let mut baseline = test_loc_baseline_json(&ceilings[0], &ceilings[1]);
        let bad = [
            json!(0),
            json!(-1),
            json!("1"),
            json!(1.5),
            json!([]),
            json!(null),
        ];
        let corrupt = num(&tc, bad.len())
            .checked_sub(1)
            .and_then(|idx| bad.get(idx));
        if let Some(value) = corrupt {
            let section = ["rust", "ts"][num(&tc, 1)];
            if tc.draw(gs::booleans()) {
                baseline[section] = value.clone();
            } else {
                baseline[section]["x9"] = value.clone();
            }
        }
        let base_json = base
            .as_ref()
            .map(|b| test_loc_baseline_json(&b[0], &b[1]).to_string());
        let verdict = check_test_loc(
            &found[0],
            &found[1],
            &baseline.to_string(),
            base_json.as_deref(),
        )
        .map(|hits| {
            let mut pairs: Vec<_> = hits
                .iter()
                .map(|v| {
                    let first = v.message.split_whitespace().next().unwrap_or_default();
                    (v.rule, first.to_owned())
                })
                .collect();
            pairs.sort();
            pairs
        });
        let model = verdict_model(
            [&found[0], &found[1]],
            [&ceilings[0], &ceilings[1]],
            base.as_ref().map(|b| [&b[0], &b[1]]),
        );
        assert_eq!(
            verdict.ok(),
            corrupt.is_none().then_some(model),
            "{baseline}"
        );
    })
    .settings(settings(48))
    .run();
}
