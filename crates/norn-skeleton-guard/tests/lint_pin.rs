mod common;

use common::{render, rules_of};

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use hegel::generators as gs;
use hegel::{Database, HealthCheck, Hegel, Settings, TestCase};
use norn_skeleton_guard::lint_pin::{check_lint_pin, current_pin};

const LEVELS: [&str; 5] = ["expect", "allow", "warn", "deny", "forbid"];
const TOOLS: [&str; 2] = ["rust", "clippy"];
const SRC: &str = "crates/a/src/lib.rs";
const MEMBERS: [&str; 3] = [
    "[package]\nname = \"a\"\n[lints]\nworkspace = true\n",
    "[package]\nname = \"a\"\n",
    "[package]\nname = \"a\"\n[lints]\nworkspace = true\n[lints.rust]\nunsafe_code = \"allow\"\n",
];

type Lints = BTreeMap<String, (usize, Option<i64>)>;

struct Clippy {
    allow: BTreeMap<String, bool>,
    banned: BTreeSet<String>,
    other: BTreeMap<String, i64>,
}

fn write(root: &Path, rel: &str, text: &str) -> std::io::Result<()> {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

fn level(tc: &TestCase) -> usize {
    tc.draw(gs::integers::<usize>().min_value(1).max_value(4))
}

fn priority(tc: &TestCase) -> Option<i64> {
    tc.draw(gs::optional(
        gs::integers::<i64>().min_value(-1).max_value(1),
    ))
}

fn draw_lints(tc: &TestCase) -> [Lints; 2] {
    std::array::from_fn(|_| {
        tc.draw(gs::btree_sets(gs::text().alphabet("ab").min_size(1).max_size(2)).max_size(3))
            .into_iter()
            .map(|name| (name, (level(tc), priority(tc))))
            .collect()
    })
}

fn edit_lints(tc: &TestCase, pinned: &[Lints; 2]) -> [Lints; 2] {
    pinned.each_ref().map(|lints| {
        let mut edited: Lints = lints
            .iter()
            .filter_map(|(name, &(lvl, prio))| {
                let entry = match tc.draw(gs::integers::<u8>().max_value(3)) {
                    0 => return None,
                    1 => (level(tc), prio),
                    2 => (lvl, priority(tc)),
                    _ => (lvl, prio),
                };
                Some((name.clone(), entry))
            })
            .collect();
        edited.insert("zz".to_owned(), (level(tc), priority(tc)));
        edited
    })
}

fn model_lints(pinned: &[Lints; 2], found: &[Lints; 2], out: &mut Vec<&'static str>) {
    for (pin, now) in pinned.iter().zip(found) {
        for (name, (lvl, prio)) in pin {
            let Some((now_lvl, now_prio)) = now.get(name) else {
                out.push("lint-removed");
                continue;
            };
            if now_lvl < lvl {
                out.push("lint-lowered");
            }
            if now_prio != prio {
                out.push("lint-changed");
            }
        }
    }
}

fn lints_toml(header: &str, lints: &[Lints; 2]) -> String {
    TOOLS
        .iter()
        .zip(lints)
        .map(|(tool, table)| {
            let entries: Vec<String> = table
                .iter()
                .map(|(name, (lvl, prio))| {
                    let lvl = LEVELS.get(*lvl).copied().unwrap_or("warn");
                    prio.map_or_else(
                        || format!("{name} = \"{lvl}\""),
                        |prio| format!("{name} = {{ level = \"{lvl}\", priority = {prio} }}"),
                    )
                })
                .collect();
            format!("[{header}.{tool}]\n{}\n", entries.join("\n"))
        })
        .collect::<Vec<_>>()
        .concat()
}

fn draw_clippy(tc: &TestCase) -> Clippy {
    let keys = || gs::text().alphabet("ab").min_size(1).max_size(2);
    Clippy {
        allow: tc.draw(gs::btree_maps(keys(), gs::booleans()).max_size(3)),
        banned: tc.draw(gs::btree_sets(keys()).max_size(3)),
        other: tc.draw(
            gs::btree_maps(keys(), gs::integers::<i64>().min_value(0).max_value(9)).max_size(2),
        ),
    }
}

fn edit_clippy(tc: &TestCase, pinned: &Clippy, out: &mut Vec<&'static str>) -> Clippy {
    let mut allow: BTreeMap<String, bool> = pinned
        .allow
        .keys()
        .map(|k| (k.clone(), tc.draw(gs::booleans())))
        .collect();
    if let Some(on) = tc.draw(gs::optional(gs::booleans())) {
        allow.insert("zz".to_owned(), on);
    }
    out.extend(
        allow
            .iter()
            .filter(|(k, on)| **on && pinned.allow.get(*k) != Some(&true))
            .map(|_| "clippy-toml-weakened"),
    );
    let banned: BTreeSet<String> = pinned
        .banned
        .iter()
        .filter(|_| tc.draw(gs::booleans()))
        .cloned()
        .chain(tc.draw(gs::booleans()).then(|| "zz".to_owned()))
        .collect();
    out.extend(
        pinned
            .banned
            .difference(&banned)
            .map(|_| "clippy-toml-weakened"),
    );
    let mut other = BTreeMap::new();
    for (k, v) in &pinned.other {
        match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => {
                other.insert(k.clone(), *v);
            }
            1 => {
                other.insert(k.clone(), v.saturating_add(1));
                out.push("clippy-toml-changed");
            }
            _ => out.push("clippy-toml-changed"),
        }
    }
    if let Some(v) = tc.draw(gs::optional(
        gs::integers::<i64>().min_value(0).max_value(9),
    )) {
        other.insert("zz".to_owned(), v);
        out.push("clippy-toml-changed");
    }
    Clippy {
        allow,
        banned,
        other,
    }
}

fn clippy_toml(clippy: &Clippy) -> String {
    let mut lines: Vec<String> = clippy
        .allow
        .iter()
        .map(|(k, on)| format!("allow-{k} = {on}"))
        .collect();
    lines.extend(clippy.other.iter().map(|(k, v)| format!("n-{k} = {v}")));
    let banned: Vec<String> = clippy
        .banned
        .iter()
        .map(|p| format!("{{ path = \"{p}\", reason = \"x\" }}"))
        .collect();
    lines.push(format!("disallowed-methods = [{}]", banned.join(", ")));
    lines.join("\n")
}

fn draw_attrs(tc: &TestCase) -> Vec<(u8, usize, bool)> {
    tc.draw(
        gs::vecs(hegel::tuples!(
            gs::integers::<u8>().max_value(2),
            gs::integers::<usize>().max_value(4),
            gs::booleans()
        ))
        .max_size(4),
    )
}

fn attrs_source(attrs: &[(u8, usize, bool)]) -> String {
    attrs
        .iter()
        .map(|(lint, lvl, cond)| {
            let lvl = LEVELS.get(*lvl).copied().unwrap_or("warn");
            if *cond {
                format!("#![cfg_attr(test, {lvl}(clippy::l{lint}))]\n")
            } else {
                format!("#![{lvl}(clippy::l{lint})]\n")
            }
        })
        .collect::<Vec<_>>()
        .concat()
}

fn model_levels(attrs: &[(u8, usize, bool)]) -> BTreeMap<u8, usize> {
    let mut levels = BTreeMap::new();
    for &(lint, lvl, cond) in attrs {
        let rank = lvl.max(1);
        let next = match levels.get(&lint).copied() {
            Some(4) => Some(4),
            Some(now) if cond => Some(rank.min(now)),
            None if cond => None,
            _ => Some(rank),
        };
        if let Some(next) = next {
            levels.insert(lint, next);
        }
    }
    levels.retain(|_, rank| *rank > 1);
    levels
}

fn write_shadows(tc: &TestCase, root: &Path, model: &mut Vec<&'static str>) -> std::io::Result<()> {
    let shadows: BTreeSet<String> = tc
        .draw(
            gs::vecs(hegel::tuples!(
                gs::text().alphabet("ab").max_size(2),
                gs::booleans()
            ))
            .max_size(2),
        )
        .into_iter()
        .map(|(dir, dot)| match (dir.is_empty(), dot) {
            (true, _) => ".clippy.toml".to_owned(),
            (false, true) => format!("{dir}/.clippy.toml"),
            (false, false) => format!("{dir}/clippy.toml"),
        })
        .collect();
    for shadow in &shadows {
        write(root, shadow, "allow-unwrap-in-tests = true\n")?;
        model.push("shadow-clippy-toml");
    }
    Ok(())
}

#[test]
fn every_drawn_weakening_is_reported_and_nothing_else() {
    Hegel::new(|tc| {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (pinned, clippy, attrs) = (draw_lints(&tc), draw_clippy(&tc), draw_attrs(&tc));
        let workspace = |lints: &[Lints; 2]| {
            format!(
                "[workspace]\nmembers = []\n{}",
                lints_toml("workspace.lints", lints)
            )
        };
        write(root, "Cargo.toml", &workspace(&pinned)).unwrap();
        write(root, "clippy.toml", &clippy_toml(&clippy)).unwrap();
        write(root, SRC, &attrs_source(&attrs)).unwrap();
        write(root, "crates/a/Cargo.toml", MEMBERS[0]).unwrap();
        let pin = current_pin(root).unwrap().to_string();

        let mut model = Vec::new();
        let tables = [edit_lints(&tc, &pinned), edit_lints(&tc, &pinned)];
        let rivet = tc.draw(gs::booleans()).then(|| edit_lints(&tc, &pinned));
        for table in tables.iter().chain(&rivet) {
            model_lints(&pinned, table, &mut model);
        }
        write(root, "Cargo.toml", &workspace(&tables[0])).unwrap();
        write(
            root,
            "crates/norn-skeleton-guard/Cargo.toml",
            &format!(
                "[package]\nname = \"guard\"\n{}",
                lints_toml("lints", &tables[1])
            ),
        )
        .unwrap();
        if let Some(rivet) = &rivet {
            write(
                root,
                "crates/norn-cell-rivet/Cargo.toml",
                &format!("{}{}", MEMBERS[0], workspace(rivet)),
            )
            .unwrap();
        }
        let next_clippy = edit_clippy(&tc, &clippy, &mut model);
        write(root, "clippy.toml", &clippy_toml(&next_clippy)).unwrap();

        let head = draw_attrs(&tc);
        let (old, new) = (model_levels(&attrs), model_levels(&head));
        model.extend(
            old.iter()
                .filter(|(lint, rank)| new.get(*lint).is_none_or(|now| now < *rank))
                .map(|_| "inner-level-lowered"),
        );
        let malformed = tc.draw(gs::booleans());
        let tail = if malformed {
            "#![cfg_attr(true)]\n"
        } else {
            ""
        };
        write(root, SRC, &format!("{}{tail}", attrs_source(&head))).unwrap();
        let member = tc.draw(gs::integers::<usize>().max_value(2));
        write(root, "crates/a/Cargo.toml", MEMBERS[member]).unwrap();
        model.extend((member != 0).then_some("crate-lints"));
        write_shadows(&tc, root, &mut model).unwrap();
        model.sort_unstable();

        let result = check_lint_pin(root, &pin);
        assert_eq!(result.is_err(), malformed);
        if let Ok(v) = result {
            let mut rules = rules_of(&v);
            rules.sort_unstable();
            assert_eq!(rules, model, "{}", render(&v));
        }
    })
    .settings(
        Settings::new()
            .test_cases(24)
            .database(Database::Disabled)
            .suppress_health_check([HealthCheck::TooSlow]),
    )
    .run();
}
