use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hegel::generators as gs;
use hegel::{Database, HealthCheck, Hegel, Settings, TestCase};
use norn_skeleton_guard::config::Config;
use norn_skeleton_guard::loc_cap::{MAX_NON_TEST_LOC, check_loc_cap, loc_counts};
use norn_skeleton_guard::markdown::{MARKDOWN_BASELINE, check_markdown_docs};
use norn_skeleton_guard::test_loc::{TEST_LOC_BASELINE, rust_test_loc};
use norn_skeleton_guard::workspace::{GuardReport, Options, run};
use serde_json::{Value, json};

type Files = BTreeMap<String, String>;
type Counts = BTreeMap<String, usize>;

const LOC: &str = "crates/norn-skeleton-guard/loc-baseline.json";
const SKELETON: &str = "crates/norn-skeleton-guard/baseline.json";
const QUALITY: &str = "crates/norn-skeleton-guard/quality-baseline.json";
const SHELFWARE: &str = "crates/norn-skeleton-guard/shelfware-baseline.json";
const ALLOWLIST: &str = "crates/norn-skeleton-guard/src/workspace_files/non_toml.rs";
const LIB: &str = "src/lib.rs";
const LINE: &str = "const L: u8 = 0;\n";
const PROBE: &str = "\n[[test]]\nname = \"probe\"\npath = \"checks/main.rs\"\n";
const SEGMENTS: [(&str, usize, usize); 7] = [
    (
        "mod checks {\n#[test]\nfn c() {\nassert!(true);\n}\n}\n",
        6,
        4,
    ),
    (
        "// #[cfg(test)]\nconst S: &str = \"#[cfg(test)]\\nmod fake {}\";\n",
        2,
        0,
    ),
    (
        "const A: u8 = 1; #[cfg(test)] mod t {}\n#[cfg(test)] mod u {} const B: u8 = 2;\n",
        2,
        0,
    ),
    ("struct S {\n#[cfg(test)]\nx: (),\n}\n", 4, 0),
    ("enum E {\n#[cfg(test)]\nV,\n}\n", 4, 0),
    ("pub fn f(#[cfg(test)] x: ()) {\nlet _v = 0;\n}\n", 3, 0),
    (
        "pub fn g() {\nlet _f = |#[cfg(test)] x: ()| {\nlet _v = 0;\n};\n}\n",
        5,
        0,
    ),
];
const MODS: [(&str, &str); 5] = [
    ("pub mod huge;", "huge.rs"),
    (
        r#"#[path = "real"] pub mod a { pub mod huge; }"#,
        "real/huge.rs",
    ),
    (
        r#"#[cfg_attr(all(), path = "rc")] pub mod b { pub mod hc; }"#,
        "rc/hc.rs",
    ),
    (r#"#[cfg_attr(all(), path = "ha.rs")] pub mod pa;"#, "ha.rs"),
    (r#"#[cfg_attr(true, path = "ht.rs")] pub mod pt;"#, "ht.rs"),
];
type Section = (
    &'static str,
    &'static str,
    &'static str,
    [&'static str; 3],
    usize,
    u8,
);

const SECTIONS: [Section; 7] = [
    (LOC, "/files", "@.files.", ["crates/l"; 3], 1_001, 0),
    (
        SKELETON,
        "/ratchets/too-many-lines-allow",
        "@.ratchets.too-many-lines-allow.",
        ["r"; 3],
        1,
        1,
    ),
    (QUALITY, "", "", ["norn-q"; 3], 1, 1),
    (
        MARKDOWN_BASELINE,
        "/editable",
        "@.editable: ",
        ["docs/e"; 3],
        1,
        0,
    ),
    (
        MARKDOWN_BASELINE,
        "/shrink_only",
        "@.shrink_only: ",
        ["docs/s"; 3],
        1,
        0,
    ),
    (
        TEST_LOC_BASELINE,
        "/rust",
        "rust.",
        ["crates/old", "named", "crates/t"],
        1,
        2,
    ),
    (
        TEST_LOC_BASELINE,
        "/ts",
        "ts.",
        ["apps/olda", "@old/a", "apps/w"],
        1,
        2,
    ),
];
const SETS: [(&str, &str, &str); 3] = [
    (SKELETON, "/ring0_ui_modules", "ui"),
    (SHELFWARE, "", "norn-cell::m"),
    (ALLOWLIST, "", "legacy"),
];

fn num(tc: &TestCase, max: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(max))
}

fn flag(tc: &TestCase) -> bool {
    tc.draw(gs::booleans())
}

fn picks(tc: &TestCase, len: usize) -> Vec<usize> {
    tc.draw(gs::vecs(gs::integers::<usize>().max_value(len.saturating_sub(1))).max_size(3))
}

fn cfg(cases: u64) -> Settings {
    Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow])
}

fn write(root: &Path, files: &Files) -> std::io::Result<()> {
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap_or(root))?;
        std::fs::write(path, text)?;
    }
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "initialize a disposable git repo for guards that compare against a base commit"
)]
fn repo(files: &Files, git: bool) -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    write(dir.path(), files)?;
    let steps = [
        &["init", "--quiet"][..],
        &["add", "."],
        &["commit", "--quiet", "--allow-empty", "-m", "base"],
    ];
    for args in steps.into_iter().filter(|_| git) {
        let status = std::process::Command::new("git")
            .current_dir(dir.path())
            .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
            .args(args)
            .status()?;
        if !status.success() {
            return Err(std::io::Error::other(format!("git {args:?}")));
        }
    }
    Ok(dir)
}

fn guard(
    root: &Path,
    only: &[&str],
    base: Option<&str>,
    cache: Option<&Path>,
) -> Result<GuardReport, String> {
    let options = Options {
        only,
        base,
        cache,
        ..Options::default()
    };
    run(root, &Config::default(), &options)
}

fn messages(report: &GuardReport) -> Vec<String> {
    let checks = report.checks.iter();
    let mut out: Vec<String> = checks
        .flat_map(|check| check.violations.iter().map(ToString::to_string))
        .collect();
    out.sort();
    out
}

#[derive(Default)]
struct Tree {
    files: Files,
    loc: Counts,
    tests: Counts,
    broken: bool,
}

fn draw_crate_extras(
    tc: &TestCase,
    idx: usize,
    name: Option<&str>,
    parts: &mut Vec<(String, String, Option<usize>, usize)>,
) -> bool {
    let mut add = |rel: &str, text: String, loc: Option<usize>, test: usize| {
        parts.push((format!("crates/c{idx}/{rel}"), text, loc, test));
    };
    if let Some((decl, file)) = MODS.get(num(tc, MODS.len())) {
        let lines = num(tc, 3);
        add(LIB, format!("{decl}\n"), Some(1), 0);
        if flag(tc) {
            add(
                LIB,
                format!("#[cfg(test)]\n#[path = \"{file}\"]\nmod decoy;\n"),
                Some(0),
                3,
            );
        }
        add(&format!("src/{file}"), LINE.repeat(lines), Some(lines), 0);
    }
    if flag(tc) {
        let lines = num(tc, 3);
        add(LIB, "pub mod tests;\n".into(), Some(1), 0);
        add("src/tests/mod.rs", "pub mod big;\n".into(), Some(1), 0);
        add("src/tests/big.rs", LINE.repeat(lines), Some(lines), 0);
    }
    if flag(tc) {
        let lines = num(tc, 3);
        add("tests/suite.rs", LINE.repeat(lines), None, lines);
    }
    let probe = name.is_some() && flag(tc);
    if probe {
        let (main, part) = (num(tc, 3), num(tc, 3).saturating_add(1));
        add("checks/part.rs", LINE.repeat(main), Some(main), main);
        add(
            "checks/main.rs",
            format!("mod part;\n{}", LINE.repeat(part.saturating_sub(1))),
            Some(part),
            part,
        );
    }
    probe
}

fn draw_crate(tc: &TestCase, idx: usize, tree: &mut Tree) {
    let name = flag(tc).then(|| {
        if idx == 0 && flag(tc) {
            "norn-testkit".to_owned()
        } else {
            format!("pkg-{idx}")
        }
    });
    let mut parts: Vec<(String, String, Option<usize>, usize)> = Vec::new();
    let mut add = |rel: &str, text: String, loc: Option<usize>, test: usize| {
        parts.push((format!("crates/c{idx}/{rel}"), text, loc, test));
    };
    let broken = idx == 0 && flag(tc) && flag(tc);
    if broken {
        add(
            LIB,
            "#[cfg_attr(true)]\npub mod broken;\n".into(),
            Some(0),
            0,
        );
    }
    let prod = num(tc, 3);
    add(LIB, LINE.repeat(prod), Some(prod), 0);
    if flag(tc) {
        let unit = num(tc, 3);
        add(
            LIB,
            format!("#[cfg(test)]\nmod unit {{\n{}}}\n", LINE.repeat(unit)),
            Some(0),
            unit.saturating_add(3),
        );
    }
    for (text, loc, test) in picks(tc, SEGMENTS.len())
        .into_iter()
        .filter_map(|i| SEGMENTS.get(i))
    {
        add(LIB, (*text).to_owned(), Some(*loc), *test);
    }
    if flag(tc) {
        let lines = num(tc, 3);
        add(LIB, "#[cfg(test)]\nmod helper;\n".into(), Some(0), 2);
        add("src/helper.rs", LINE.repeat(lines), None, lines);
    }
    let probe = draw_crate_extras(tc, idx, name.as_deref(), &mut parts);
    let support = name.as_deref() == Some("norn-testkit");
    let mut tests = 0_usize;
    for (path, text, loc, test) in parts {
        tests = tests.saturating_add(if support { text.lines().count() } else { test });
        if let Some(loc) = loc {
            let slot = tree.loc.entry(path.clone()).or_insert(0);
            *slot = slot.saturating_add(loc);
        }
        tree.files.entry(path).or_default().push_str(&text);
    }
    if let Some(name) = &name {
        let manifest = format!(
            "[package]\nname = \"{name}\"\n{}",
            if probe { PROBE } else { "" }
        );
        tree.files
            .insert(format!("crates/c{idx}/Cargo.toml"), manifest);
    }
    if tests > 0 {
        tree.tests
            .insert(name.unwrap_or_else(|| format!("crates/c{idx}")), tests);
    }
    tree.broken |= broken;
}

fn draw_tree(tc: &TestCase) -> Tree {
    let mut tree = Tree::default();
    for idx in 0..=num(tc, 2) {
        draw_crate(tc, idx, &mut tree);
    }
    tree
}

#[test]
fn crate_tree_loc_matches_model() {
    Hegel::new(|tc| {
        let tree = draw_tree(&tc);
        let dir = repo(&tree.files, false).unwrap();
        let counted = loc_counts(dir.path());
        if tree.broken {
            assert!(counted.is_err(), "{:?}", tree.files);
        } else {
            assert_eq!(counted.unwrap(), tree.loc, "{:?}", tree.files);
            assert_eq!(rust_test_loc(dir.path()).unwrap(), tree.tests);
        }
    })
    .settings(cfg(48))
    .run();
}

#[test]
fn loc_cap_verdict_matches_model() {
    Hegel::new(|tc| {
        let path = |idx: usize| format!("crates/f{idx}/src/lib.rs");
        let near = || {
            MAX_NON_TEST_LOC
                .saturating_sub(1)
                .saturating_add(num(&tc, 3))
        };
        let found: Counts = (0..num(&tc, 4)).map(|idx| (path(idx), near())).collect();
        let ceilings: Counts = (0..4)
            .filter(|_| flag(&tc))
            .map(|idx| (path(idx), near()))
            .collect();
        let (shift, shape) = (num(&tc, 1), num(&tc, 2));
        let cap = MAX_NON_TEST_LOC.saturating_add(shift);
        let mut baseline = json!({ "max_non_test_loc": cap, "files": ceilings });
        if let Some(object) = baseline.as_object_mut() {
            object.remove(["", "files", "max_non_test_loc"][shape]);
        }
        let low = ceilings.values().any(|c| *c <= MAX_NON_TEST_LOC);
        let expected = (shift == 0 && shape == 0 && !low).then(|| {
            let over = |(path, loc): &(&String, &usize)| {
                **loc > *ceilings.get(*path).unwrap_or(&MAX_NON_TEST_LOC)
            };
            found
                .iter()
                .filter(over)
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>()
        });
        let verdict = check_loc_cap(&found, &baseline.to_string()).map(|found| {
            let paths = found
                .iter()
                .filter_map(|v| v.message.split_whitespace().next());
            paths.map(str::to_owned).collect::<Vec<_>>()
        });
        assert_eq!(verdict.ok(), expected, "{baseline}");
    })
    .settings(cfg(48))
    .run();
}

fn raised(key: &str, was: usize, now: usize) -> String {
    format!("[baseline-raised-count] {key}: ceiling rose from {was} to {now}")
}

fn put(docs: &mut BTreeMap<&str, Value>, doc: &str, pointer: &str, key: &str, value: Value) {
    if let Some(slot) = docs.get_mut(doc).and_then(|doc| doc.pointer_mut(pointer)) {
        if let Some(object) = slot.as_object_mut() {
            object.insert(key.to_owned(), value);
        } else if let Some(list) = slot.as_array_mut() {
            list.push(value);
        }
    }
}

struct Shrink {
    base: Files,
    head: Files,
    malformed: bool,
    expected: Vec<String>,
}

fn draw_shrink_sections(
    tc: &TestCase,
    base: &mut BTreeMap<&'static str, Value>,
    head: &mut BTreeMap<&'static str, Value>,
    expected: &mut Vec<String>,
) {
    for (doc, pointer, label, stems, floor, rule) in SECTIONS {
        for idx in 0..3 {
            let stem = num(tc, 2);
            let unit = format!("{}{idx}", stems.get(stem).copied().unwrap_or_default());
            let suffix = if doc == QUALITY { ".option-soup" } else { "" };
            let key = format!("{}{unit}{suffix}", label.replace('@', doc));
            let [was, now] =
                [flag(tc), flag(tc)].map(|on| on.then(|| floor.saturating_add(num(tc, 2))));
            let val = |c: usize| {
                if doc == QUALITY {
                    json!({ "option-soup": c })
                } else {
                    json!(c)
                }
            };
            for (docs, count) in [(&mut *base, was), (&mut *head, now)] {
                if let Some(count) = count {
                    put(docs, doc, pointer, &unit, val(count));
                }
            }
            let entry = |rest: &str| format!("[baseline-added-entry] {key}: {rest}");
            match (was, now) {
                (Some(w), Some(n)) if n > w => expected.push(raised(&key, w, n)),
                (None, Some(_)) if rule == 0 => expected.push(entry("new entry is forbidden")),
                (None, Some(n)) if rule == 1 => expected.push(raised(&key, 0, n)),
                (None, Some(_)) if idx < 2 && stem < 2 && rule == 2 => {
                    expected.push(entry("package exists on base and has no new test budget"));
                }
                _ => {}
            }
        }
    }
}

fn draw_shrink(tc: &TestCase) -> Shrink {
    let ratchets = json!({ "ignore-without-issue": {}, "test-sleep": {}, "test-without-assertion": {}, "too-many-lines-allow": {}, "inner-allow": {} });
    let skeleton = json!({ "norn_edges": [], "third_party": [], "norn_ir_validators": [], "ring0_ui_modules": [], "ratchets": ratchets });
    let blank = BTreeMap::from([
        (
            LOC,
            json!({ "max_non_test_loc": MAX_NON_TEST_LOC, "files": {} }),
        ),
        (SKELETON, skeleton),
        (QUALITY, json!({})),
        (
            MARKDOWN_BASELINE,
            json!({ "editable": {}, "shrink_only": {} }),
        ),
        (TEST_LOC_BASELINE, json!({ "rust": {}, "ts": {} })),
        (SHELFWARE, json!([])),
    ]);
    let (mut base, mut head, mut expected) = (blank.clone(), blank, Vec::new());
    let mut tree = Files::new();
    for idx in 0..2 {
        tree.insert(
            format!("crates/old{idx}/Cargo.toml"),
            format!("[package]\nname = \"named{idx}\"\n"),
        );
        tree.insert(
            format!("apps/olda{idx}/package.json"),
            json!({ "name": format!("@old/a{idx}") }).to_string(),
        );
    }
    draw_shrink_sections(tc, &mut base, &mut head, &mut expected);
    let mut allowed = Vec::new();
    for (doc, pointer, stem) in SETS {
        for idx in 0..3 {
            let name = format!("{stem}{idx}{}", if doc == ALLOWLIST { ".yml" } else { "" });
            let (was, now) = (flag(tc), flag(tc));
            if doc == ALLOWLIST {
                tree.extend(was.then(|| (name.clone(), "{}".to_owned())));
                allowed.extend(now.then(|| name.clone()));
            }
            for (docs, on) in [(&mut base, was), (&mut head, now)] {
                if on && doc != ALLOWLIST {
                    put(docs, doc, pointer, "", json!(name));
                }
            }
            if now && !was && doc == SKELETON {
                expected.push(format!("[baseline-added-entry] {SKELETON}.ring0_ui_modules.{name}: new entry is forbidden"));
            } else if now && !was {
                expected.push(format!("[baseline-added-entry] {doc}: {name:?} was added relative to HEAD (baseline is shrink-only)"));
            }
        }
    }
    let max = MAX_NON_TEST_LOC.saturating_add(num(tc, 1));
    if let Some(slot) = head
        .get_mut(LOC)
        .and_then(|l| l.pointer_mut("/max_non_test_loc"))
    {
        *slot = json!(max);
    }
    if max > MAX_NON_TEST_LOC {
        expected.push(raised(
            &format!("{LOC}.max_non_test_loc"),
            MAX_NON_TEST_LOC,
            max,
        ));
    }
    expected.sort();
    let render = |docs: &BTreeMap<&str, Value>| -> Files {
        docs.iter()
            .map(|(doc, value)| ((*doc).to_owned(), value.to_string()))
            .collect()
    };
    let mut head_files = render(&head);
    head_files.insert(
        ALLOWLIST.to_owned(),
        format!("const PATHS: &[&str] = &{allowed:?};"),
    );
    let malformed = flag(tc) && flag(tc);
    let doc = base.keys().nth(num(tc, 5)).copied().unwrap_or(LOC);
    if let Some(text) = head_files.get_mut(doc).filter(|_| malformed) {
        text.truncate(num(tc, text.len().saturating_sub(1)));
    }
    tree.extend(render(&base));
    Shrink {
        base: tree,
        head: head_files,
        malformed,
        expected,
    }
}

#[test]
fn shrink_only_baselines_match_model() {
    Hegel::new(|tc| {
        let case = draw_shrink(&tc);
        let dir = repo(&case.base, true).unwrap();
        write(dir.path(), &case.head).unwrap();
        let report = guard(dir.path(), &["baseline-shrink-only"], Some("HEAD"), None);
        if case.malformed {
            assert!(report.is_err(), "{:?}", case.head);
        } else {
            assert_eq!(messages(&report.unwrap()), case.expected, "{:?}", case.head);
        }
    })
    .settings(cfg(12))
    .run();
}

#[test]
fn runtime_reachability_matches_model() {
    Hegel::new(|tc| {
        let modules = num(&tc, 4);
        let links: Vec<Option<usize>> = (0..modules)
            .map(|_| flag(&tc).then(|| num(&tc, modules.saturating_sub(1))))
            .collect();
        let uses: Vec<usize> = (0..modules).map(|_| num(&tc, 4)).collect();
        let listed: BTreeSet<String> = (0..modules.saturating_add(2))
            .filter(|_| flag(&tc))
            .map(|idx| format!("norn-cell::m{idx}"))
            .collect();
        let mut wired: BTreeSet<usize> = (0..modules)
            .filter(|idx| matches!(uses[*idx], 1 | 2))
            .collect();
        while let Some(next) = wired
            .iter()
            .filter_map(|idx| links[*idx])
            .find(|to| !wired.contains(to))
        {
            wired.insert(next);
        }
        let unwired: BTreeSet<String> = (0..modules)
            .filter(|idx| !wired.contains(idx))
            .map(|idx| format!("norn-cell::m{idx}"))
            .collect();
        let stale = listed.difference(&unwired).map(|name| {
            format!("[shelfware-stale] {name} is reachable or absent; delete it from {SHELFWARE}")
        });
        let fresh = unwired
            .difference(&listed)
            .map(|name| format!("[shelfware-unwired] {name} has no runtime caller"));
        let mut expected: Vec<String> = stale.chain(fresh).collect();
        expected.sort();
        let cell = links.iter().enumerate().map(|(idx, link)| {
            let call = link.map_or_default(|to| format!("crate::m{to}::f();"));
            format!("pub mod m{idx} {{ pub fn f() {{ {call} }} }}\n")
        });
        let api = uses.iter().enumerate().map(|(idx, kind)| {
            let invoke = format!("norn_cell::m{idx}::f();");
            match kind {
                1 => format!("use norn_cell::m{idx};\n"),
                2 => format!("pub fn e{idx}() {{ {invoke} }}\n"),
                3 => format!("#[test]\nfn t{idx}() {{ {invoke} }}\n"),
                4 => format!("fn k{idx}() {{ #[cfg(kani)] {{ {invoke} }} }}\n"),
                _ => String::new(),
            }
        });
        let files = Files::from([
            (
                "crates/norn-cell/src/lib.rs".to_owned(),
                cell.collect::<Vec<_>>().concat(),
            ),
            (
                "crates/norn-api/src/lib.rs".to_owned(),
                api.collect::<Vec<_>>().concat(),
            ),
            (SHELFWARE.to_owned(), json!(listed).to_string()),
        ]);
        let dir = repo(&files, true).unwrap();
        let report = guard(dir.path(), &["runtime-reachability"], None, None).unwrap();
        assert_eq!(messages(&report), expected, "{files:?}");
    })
    .settings(cfg(12))
    .run();
}

#[test]
fn markdown_budget_matches_model() {
    Hegel::new(|tc| {
        let (docs, gone, ratchet) = (num(&tc, 3), num(&tc, 1), flag(&tc));
        let (mut sections, mut files, mut expected): ([Counts; 2], Files, Vec<String>) =
            Default::default();
        for idx in 0..docs {
            let (path, body) = (
                format!("docs/d{idx}.md"),
                tc.draw(gs::text().alphabet("aé").max_size(3)),
            );
            let (section, ceiling, bytes) = (num(&tc, 2), num(&tc, 4), body.len());
            files.insert(path.clone(), body);
            if section == 0 {
                expected.push(format!("[markdown-unlisted] {path}: new Markdown path"));
                continue;
            }
            sections[section.saturating_sub(1)].insert(path.clone(), ceiling);
            if bytes > ceiling {
                expected.push(format!(
                    "[markdown-ceiling] {path}: {bytes} bytes exceeds the {ceiling}-byte ceiling"
                ));
            } else if ratchet && section == 2 && bytes < ceiling {
                expected.push(format!(
                    "[markdown-ratchet] {path}: lower the ceiling from {ceiling} to {bytes} bytes"
                ));
            }
        }
        for idx in 0..gone {
            let path = format!("docs/gone{idx}.md");
            if ratchet {
                expected.push(format!(
                    "[markdown-ratchet] {path}: remove the baseline entry"
                ));
            }
            sections[0].insert(path, 1);
        }
        expected.sort();
        let baseline = json!({ "editable": sections[0], "shrink_only": sections[1] }).to_string();
        let dir = repo(&files, true).unwrap();
        let found = check_markdown_docs(dir.path(), &baseline, ratchet).unwrap();
        let mut found: Vec<String> = found.iter().map(ToString::to_string).collect();
        found.sort();
        assert_eq!(found, expected, "{baseline}");
    })
    .settings(cfg(16))
    .run();
}
