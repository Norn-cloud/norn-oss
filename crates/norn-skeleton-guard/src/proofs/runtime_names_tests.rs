use super::{Group, MANIFEST_PATH, Manifest, Move, compare, parse, read};
use crate::retirements::{Retirement, Retirements};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const NONE: [&str; 0] = [];
const REMOVED: &str = "was removed";
const STILL_APPLIES: &str = "has a new edit although the old one still applies";
const OTHER_TEST: &str = "now expects another test or failure";
const NOT_APPLIED: &str = "has an edit that does not apply";
const OTHER_CODE: &str = "changed its error code";
const OTHER_FILE: &str = "changed its file although the old one remains";
const OTHER_TEXT: &str = "changed its text";
const GAINED: &str = "gained an edit";
const OTHER_EXAMPLE: &str = "now names another example";

type Change<'a> = &'a dyn Fn(&mut Group);

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn source(path: &str) -> Result<Option<String>, String> {
    static FILES: Mutex<BTreeMap<String, Option<String>>> = Mutex::new(BTreeMap::new());
    let mut files = FILES.lock().map_err(|error| error.to_string())?;
    if let Some(text) = files.get(path) {
        return Ok(text.clone());
    }
    let text = read(&root(), path)?;
    files.insert(path.to_owned(), text.clone());
    Ok(text)
}

fn manifest() -> Result<(String, Manifest), String> {
    let text = source(MANIFEST_PATH)?.ok_or("manifest")?;
    let parsed = parse(&text)?;
    Ok((text, parsed))
}

fn problems(
    old: &Manifest,
    new: &Manifest,
    retired: &Retirements,
    source: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<Vec<String>, String> {
    Ok(compare(old, new, retired, source)?
        .into_iter()
        .map(|item| item.message.replace(&format!("{MANIFEST_PATH}: "), ""))
        .collect())
}

fn retired(paths: impl IntoIterator<Item = String>) -> Retirements {
    let record = Retirement {
        approval: "#1".to_owned(),
        reason: "Not used".to_owned(),
        paths: paths.into_iter().collect(),
        ..Retirement::default()
    };
    Retirements(BTreeMap::from([("test".to_owned(), record)]))
}

fn edited(old: &Manifest, group: &str, edit: Change<'_>) -> Result<Manifest, String> {
    let mut new = old.clone();
    edit(new.groups.get_mut(group).ok_or("group")?);
    Ok(new)
}

fn found(old: &Manifest, group: &str, edit: Change<'_>) -> Result<Vec<String>, String> {
    let new = edited(old, group, edit)?;
    problems(old, &new, &Retirements::default(), source)
}

fn with_move(mut manifest: Manifest, name: &str, control: String) -> Manifest {
    manifest.moves.insert(
        name.to_owned(),
        Move {
            approval: "#1".to_owned(),
            reason: "Moved".to_owned(),
            controls: vec![control],
        },
    );
    manifest
}

#[test]
fn every_group_suite_and_example_stays() -> Result<(), String> {
    let (_, old) = manifest()?;
    let none = Retirements::default();
    assert_eq!(problems(&old, &old, &none, source)?, NONE);
    for (group, listed) in &old.groups {
        let mut new = old.clone();
        new.groups.remove(group);
        assert_eq!(
            problems(&old, &new, &none, source)?,
            [format!("{group} {REMOVED}")]
        );
        for key in listed.suites.keys() {
            let change = |edit: &dyn Fn(&mut super::Suite)| {
                found(&old, group, &|listed| {
                    listed.suites.get_mut(key).into_iter().for_each(edit);
                })
            };
            let other = [format!(
                "{group}/{key} now runs other tests although its source remains"
            )];
            assert_eq!(change(&|suite| suite.tests.push('x'))?, other);
            assert_eq!(change(&|suite| suite.source.push('x'))?, other);
            assert_eq!(change(&|suite| suite.cargo.push("-q".to_owned()))?, other);
            assert_eq!(
                change(&|suite| {
                    if let Some(arg) = suite.cargo.get_mut(1) {
                        arg.push_str("-other");
                    }
                })?,
                other
            );
            assert_eq!(
                change(&|suite| suite.cargo.push("--no-default-features".to_owned()))?,
                other
            );
            let moved_cargo = edited(&old, group, &|listed| {
                if let Some(suite) = listed.suites.get_mut(key) {
                    if let Some(pos) = suite.cargo.iter().position(|arg| arg == "--features") {
                        if let Some(val) = suite.cargo.get_mut(pos.saturating_add(1)) {
                            val.push_str(",extra");
                        }
                    } else {
                        suite.cargo.push("--features".to_owned());
                        suite.cargo.push("extra".to_owned());
                    }
                }
            })?;
            assert_eq!(problems(&old, &moved_cargo, &none, source)?, other);
            let moved_cargo = with_move(moved_cargo, "cargo", format!("{group}/{key}"));
            assert_eq!(problems(&old, &moved_cargo, &none, source)?, NONE);
            let removed = found(&old, group, &|listed| drop(listed.suites.remove(key)))?;
            assert_eq!(removed, [format!("{group}/{key} {REMOVED}")]);
        }
        for (key, example) in &listed.examples {
            let change = |edit: &dyn Fn(&mut super::Example)| {
                found(&old, group, &|listed| {
                    listed.examples.get_mut(key).into_iter().for_each(edit);
                })
            };
            let other = [format!("{group}/{key} {OTHER_EXAMPLE}")];
            assert_eq!(
                change(&|example| example.code.push('x'))?,
                [format!("{group}/{key} {OTHER_CODE}")]
            );
            assert_eq!(change(&|example| example.path.push('x'))?, other);
            assert_eq!(change(&|example| example.contains.push('x'))?, other);
            let reworded = edited(&old, group, &|listed| {
                listed
                    .examples
                    .get_mut(key)
                    .into_iter()
                    .for_each(|example| example.contains.push('x'));
            })?;
            let moved = |path: &str| {
                Ok(source(path)?.map(|text| text.replace(&example.contains, "another example")))
            };
            assert_eq!(problems(&old, &reworded, &none, moved)?, NONE);
            let removed = |listed: &mut Group| drop(listed.examples.remove(key));
            assert_eq!(
                found(&old, group, &removed)?,
                [format!("{group}/{key} {REMOVED}")]
            );
            let gone = retired([example.path.clone()]);
            let new = edited(&old, group, &removed)?;
            assert_eq!(problems(&old, &new, &gone, source)?, NONE);
        }
    }
    Ok(())
}

#[test]
fn every_probe_stays() -> Result<(), String> {
    let (_, old) = manifest()?;
    let none = Retirements::default();
    for (group, listed) in &old.groups {
        for (key, probe) in &listed.probes {
            let change = |edit: &dyn Fn(&mut super::Probe)| {
                found(&old, group, &|listed| {
                    listed.probes.get_mut(key).into_iter().for_each(edit);
                })
            };
            let other = |problem: &str| [format!("{group}/{key} {problem}")];
            assert_eq!(change(&|probe| probe.code.push('x'))?, other(OTHER_CODE));
            let renamed: &dyn Fn(&mut super::Probe) = &|probe| probe.refused.path.push('x');
            assert_eq!(change(renamed)?, other(OTHER_FILE));
            let rewrite_refused: &dyn Fn(&mut super::Probe) = &|probe| probe.refused.text.push('x');
            assert_eq!(change(rewrite_refused)?, other(OTHER_TEXT));
            let moved_refused = with_move(
                edited(&old, group, &|listed| {
                    listed
                        .probes
                        .get_mut(key)
                        .into_iter()
                        .for_each(rewrite_refused);
                })?,
                "refused-text",
                format!("{group}/{key}"),
            );
            assert_eq!(problems(&old, &moved_refused, &none, source)?, NONE);
            let twin = change(&|probe| probe.accepted = None)?;
            if probe.accepted.is_some() {
                assert_eq!(twin, other("lost its compiling twin"));
                let rewrite_accepted: &dyn Fn(&mut super::Probe) = &|probe| {
                    if let Some(accepted) = probe.accepted.as_mut() {
                        accepted.text.push('x');
                    }
                };
                assert_eq!(change(rewrite_accepted)?, other(OTHER_TEXT));
                assert_eq!(
                    change(&|probe| {
                        rewrite_refused(probe);
                        rewrite_accepted(probe);
                    })?,
                    other(OTHER_TEXT)
                );
                let moved_accepted = with_move(
                    edited(&old, group, &|listed| {
                        listed
                            .probes
                            .get_mut(key)
                            .into_iter()
                            .for_each(rewrite_accepted);
                    })?,
                    "accepted-text",
                    format!("{group}/{key}"),
                );
                assert_eq!(problems(&old, &moved_accepted, &none, source)?, NONE);
            } else {
                assert_eq!(twin, NONE);
                let added = change(&|probe| probe.accepted = Some(probe.refused.clone()))?;
                assert_eq!(added, NONE);
            }
            let new = edited(&old, group, &|listed| {
                listed.probes.get_mut(key).into_iter().for_each(renamed);
            })?;
            let without = |path: &str| {
                if path == probe.refused.path {
                    Ok(None)
                } else {
                    source(path)
                }
            };
            assert!(
                !problems(&old, &new, &none, without)?
                    .iter()
                    .any(|problem| problem.starts_with(&format!("{group}/{key} ")))
            );
            let moved_and_rewritten = edited(&old, group, &|listed| {
                if let Some(probe) = listed.probes.get_mut(key) {
                    renamed(probe);
                    rewrite_refused(probe);
                }
            })?;
            assert_eq!(
                problems(&old, &moved_and_rewritten, &none, without)?,
                other(OTHER_TEXT)
            );
            let removed = |listed: &mut Group| drop(listed.probes.remove(key));
            assert_eq!(
                found(&old, group, &removed)?,
                [format!("{group}/{key} {REMOVED}")]
            );
            let gone = retired([probe.refused.path.clone()]);
            let new = edited(&old, group, &removed)?;
            assert_eq!(problems(&old, &new, &gone, source)?, NONE);
        }
    }
    Ok(())
}

#[test]
fn every_fault_keeps_its_name_test_failure_and_edits() -> Result<(), String> {
    let (_, old) = manifest()?;
    for (group, listed) in &old.groups {
        for (key, fault) in &listed.faults {
            let change = |edit: &dyn Fn(&mut super::Fault)| {
                found(&old, group, &|listed| {
                    listed.faults.get_mut(key).into_iter().for_each(edit);
                })
            };
            let name = format!("{group}/{key}");
            let other = [format!("{name} {OTHER_TEST}")];
            assert_eq!(change(&|fault| fault.failure.push('x'))?, other);
            assert_eq!(change(&|fault| fault.suite = Some("x".to_owned()))?, other);
            assert_eq!(change(&|fault| fault.test = Some("x".to_owned()))?, other);
            let kept = [format!("{name} {STILL_APPLIES}")];
            for index in 0..fault.edits.len() {
                let edit = |change: &dyn Fn(&mut super::Edit)| {
                    self::found(&old, group, &|listed| {
                        listed
                            .faults
                            .get_mut(key)
                            .and_then(|fault| fault.edits.get_mut(index))
                            .into_iter()
                            .for_each(change);
                    })
                };
                assert_eq!(edit(&|edit| edit.before.push('x'))?, kept);
                assert_eq!(edit(&|edit| edit.after.push('x'))?, kept);
                assert_eq!(edit(&|edit| edit.path.push('x'))?, kept);
                assert_eq!(change(&|fault| drop(fault.edits.remove(index)))?, kept);
            }
            let failing = super::Edit {
                path: "crates/norn-core/src/check.rs".to_owned(),
                function: None,
                before: "fn direct_predicates_keep_unused_input_observations() {".to_owned(),
                after: "fn direct_predicates_keep_unused_input_observations() { assert_eq!(1, 2);"
                    .to_owned(),
            };
            assert_eq!(
                change(&|fault| fault.edits.push(failing.clone()))?,
                [format!("{name} {GAINED}")]
            );
            let removed = |listed: &mut Group| drop(listed.faults.remove(key));
            let refused = [format!("{name} {REMOVED}")];
            assert_eq!(found(&old, group, &removed)?, refused);
            let new = edited(&old, group, &|listed| {
                if let Some(fault) = listed.faults.remove(key) {
                    listed.faults.insert(format!("{key}-renamed"), fault);
                }
            })?;
            assert_eq!(
                problems(&old, &new, &Retirements::default(), source)?,
                refused
            );
            let new = edited(&old, group, &removed)?;
            let paths: BTreeSet<String> =
                fault.edits.iter().map(|edit| edit.path.clone()).collect();
            let partly = retired(paths.iter().skip(1).cloned());
            assert_eq!(problems(&old, &new, &partly, source)?, refused);
            assert_eq!(problems(&old, &new, &retired(paths), source)?, NONE);
        }
    }
    Ok(())
}

#[test]
fn a_fault_follows_its_source() -> Result<(), String> {
    let (_, old) = manifest()?;
    let none = Retirements::default();
    for (group, listed) in &old.groups {
        for (key, fault) in &listed.faults {
            let name = format!("{group}/{key}");
            let first = fault.edits.first().ok_or("edit")?;
            let moved = |path: &str| {
                Ok(source(path)?.map(|text| {
                    if path == first.path {
                        text.replace(&first.before, "another_expression()")
                    } else {
                        text
                    }
                }))
            };
            let with = |before: &str| {
                edited(&old, group, &|listed| {
                    listed
                        .faults
                        .get_mut(key)
                        .and_then(|fault| fault.edits.first_mut())
                        .into_iter()
                        .for_each(|edit| before.clone_into(&mut edit.before));
                })
            };
            let follows = with("another_expression()")?;
            assert_eq!(problems(&old, &follows, &none, moved)?, NONE, "{name}");
            assert_eq!(
                problems(&old, &with("absent_expression()")?, &none, moved)?,
                [format!("{name} {NOT_APPLIED}")]
            );
            let mut repeated = follows.clone();
            let faults = &mut repeated.groups.get_mut(group).ok_or("group")?.faults;
            let again = faults.get(key).ok_or("fault")?.clone();
            faults.insert("again".to_owned(), again.clone());
            assert_eq!(
                problems(&old, &repeated, &none, moved)?,
                [format!("{name} now repeats another fault")]
            );
            let other_group = old
                .groups
                .keys()
                .find(|candidate| candidate.as_str() != group.as_str())
                .ok_or("other group")?;
            let mut cross_group = follows;
            cross_group
                .groups
                .get_mut(other_group)
                .ok_or("other group")?
                .faults
                .insert(key.clone(), again);
            assert_eq!(
                problems(&old, &cross_group, &none, moved)?,
                [format!("{name} now repeats another fault")]
            );
        }
    }
    Ok(())
}

#[test]
fn a_suite_and_its_expectations_move_only_with_their_source() -> Result<(), String> {
    let (_, old) = manifest()?;
    let none = Retirements::default();
    for (group, listed) in &old.groups {
        for (key, suite) in &listed.suites {
            let new = edited(&old, group, &|listed| {
                if let Some(suite) = listed.suites.get_mut(key) {
                    suite.cargo.push("--no-default-features".to_owned());
                    suite.source.push('x');
                    suite.tests.push('x');
                }
                for fault in listed.faults.values_mut() {
                    if fault.suite.as_ref() == Some(key) {
                        fault.failure.push('x');
                    }
                }
            })?;
            let gone = |path: &str| {
                if path == suite.source {
                    Ok(None)
                } else {
                    source(path)
                }
            };
            assert_eq!(problems(&old, &new, &none, gone)?, NONE);
            assert_ne!(problems(&old, &new, &none, source)?, NONE);
        }
    }
    Ok(())
}

#[test]
fn a_move_record_works_once_for_the_controls_it_names() -> Result<(), String> {
    let (_, old) = manifest()?;
    let none = Retirements::default();
    let record = |controls: &[&str]| Move {
        approval: "#1".to_owned(),
        reason: "Moved".to_owned(),
        controls: controls.iter().map(|name| (*name).to_owned()).collect(),
    };
    let fault = "runtime/accept-optional-input";
    let retarget = |listed: &mut Group| {
        if let Some(fault) = listed.faults.get_mut("accept-optional-input") {
            fault.failure.push('x');
            for edit in &mut fault.edits {
                edit.after.push(' ');
            }
        }
    };
    let mut moved = edited(&old, "runtime", &retarget)?;
    assert_eq!(
        problems(&old, &moved, &none, source)?,
        [
            format!("{fault} {OTHER_TEST}"),
            format!("{fault} {STILL_APPLIES}")
        ]
    );
    moved.moves.insert("first".to_owned(), record(&[fault]));
    assert_eq!(problems(&old, &moved, &none, source)?, NONE);
    let mut again = edited(&moved, "runtime", &retarget)?;
    assert_eq!(
        problems(&moved, &again, &none, source)?,
        [
            format!("{fault} {OTHER_TEST}"),
            format!("{fault} {STILL_APPLIES}")
        ]
    );
    again.moves.insert("second".to_owned(), record(&[fault]));
    assert_eq!(problems(&moved, &again, &none, source)?, NONE);
    let mut changed = moved.clone();
    changed
        .moves
        .insert("first".to_owned(), record(&[fault, "runtime/direct"]));
    assert_eq!(
        problems(&moved, &changed, &none, source)?,
        ["first is a recorded move and cannot change"]
    );
    let mut unused = old.clone();
    unused.moves.insert("first".to_owned(), record(&[fault]));
    assert_eq!(
        problems(&old, &unused, &none, source)?,
        [format!("{fault} is in a move record without needing one")]
    );
    let weakened: [(&str, Change<'_>); 3] = [
        (NOT_APPLIED, &|listed| {
            if let Some(fault) = listed.faults.get_mut("accept-optional-input") {
                fault.edits[0].before = "absent_expression()".to_owned();
            }
        }),
        (GAINED, &|listed| {
            if let Some(fault) = listed.faults.get_mut("accept-optional-input") {
                fault.edits.extend(fault.edits.clone());
            }
        }),
        (REMOVED, &|listed| {
            listed.faults.remove("accept-optional-input");
        }),
    ];
    for (problem, weaken) in weakened {
        let new = edited(&moved, "runtime", weaken)?;
        let found = problems(&old, &new, &none, source)?;
        assert!(found.contains(&format!("{fault} {problem}")), "{found:?}");
    }
    Ok(())
}

#[test]
fn a_repeated_empty_or_unknown_entry_is_refused() -> Result<(), String> {
    let (text, _) = manifest()?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let with = |pointer: &str, entry: serde_json::Value| -> Result<bool, String> {
        let mut value = value.clone();
        *value.pointer_mut(pointer).ok_or("pointer")? = entry;
        Ok(parse(&value.to_string()).is_err())
    };
    let empty = serde_json::json!({});
    assert!(with("/schema", serde_json::json!(2))?);
    assert!(with("/groups", empty.clone())?);
    assert!(with("/groups/runtime/faults", empty)?);
    let fault = value
        .pointer("/groups/runtime/faults/accept-optional-input")
        .ok_or("fault")?;
    let edit = fault.pointer("/edits/0").ok_or("edit")?;
    let path = "/groups/runtime/faults/accept-optional-input";
    for (field, entry) in [
        ("edits", serde_json::json!([])),
        ("edits", serde_json::json!([edit, edit])),
        ("failure", serde_json::json!("")),
    ] {
        assert!(with(&format!("{path}/{field}"), entry)?, "{field}");
    }
    let site = edit
        .pointer("/path")
        .and_then(serde_json::Value::as_str)
        .ok_or("path")?;
    for alias in [
        site.replacen("src/", "src/./", 1),
        format!("../{site}"),
        format!("/{site}"),
    ] {
        assert!(with(
            &format!("{path}/edits/0/path"),
            serde_json::json!(alias)
        )?);
    }
    for (approval, reason, controls) in [
        ("soon", "Moved", vec!["runtime/direct"]),
        ("#1", " ", vec!["runtime/direct"]),
        ("#1", "Moved", vec![]),
    ] {
        let mut value = value.clone();
        value.as_object_mut().ok_or("manifest")?.insert(
            "moves".to_owned(),
            serde_json::json!({"first": {"approval": approval, "reason": reason, "controls": controls}}),
        );
        assert!(parse(&value.to_string()).is_err());
    }
    let mut unknown = fault.clone();
    unknown
        .as_object_mut()
        .ok_or("fault")?
        .insert("note".to_owned(), serde_json::json!("x"));
    assert!(with(path, unknown)?);
    for kind in ["suites", "faults", "probes", "examples"] {
        let marker = format!("\"{kind}\":{{");
        let compact = value.to_string();
        let (head, tail) = compact.split_once(&marker).ok_or("marker")?;
        let (key, rest) = tail.split_once(':').ok_or("key")?;
        let item = serde_json::Deserializer::from_str(rest)
            .into_iter::<serde_json::Value>()
            .next()
            .ok_or("item")?
            .map_err(|error| error.to_string())?;
        let error = parse(&format!("{head}{marker}{key}:{item},{tail}"))
            .err()
            .ok_or(kind)?;
        assert!(error.contains("duplicate"), "{kind}: {error}");
    }
    Ok(())
}

#[test]
fn cross_group_duplicates_are_refused_and_real_manifest_has_none() -> Result<(), String> {
    let (_, old) = manifest()?;
    let none = Retirements::default();
    assert_eq!(problems(&old, &old, &none, source)?, NONE);

    let comparison = super::Comparison {
        retired: &none,
        groups: &old.groups,
        source,
        moving: BTreeSet::new(),
        used: BTreeSet::new(),
        out: Vec::new(),
    };
    let mut seen: BTreeMap<super::Changed, String> = BTreeMap::new();
    for (group, listed) in &old.groups {
        for (key, fault) in &listed.faults {
            let name = format!("{group}/{key}");
            let changed = comparison
                .changed(fault)?
                .ok_or_else(|| format!("{name} did not apply"))?;
            let previous = seen.insert(changed, name.clone());
            assert_eq!(previous, None, "{name} duplicates {previous:?}");
        }
    }

    let source_fault = old
        .groups
        .get("runtime")
        .and_then(|group| group.faults.get("loop-confuse-left-binding"))
        .ok_or("runtime fault")?
        .clone();
    let moved_dup = with_move(
        edited(&old, "match_runtime", &|listed| {
            if let Some(target) = listed.faults.get_mut("drop-default") {
                target.edits = source_fault.edits.clone();
            }
        })?,
        "retarget",
        "match_runtime/drop-default".to_owned(),
    );
    assert_eq!(
        problems(&old, &moved_dup, &none, source)?,
        ["match_runtime/drop-default now repeats another fault"]
    );
    Ok(())
}
