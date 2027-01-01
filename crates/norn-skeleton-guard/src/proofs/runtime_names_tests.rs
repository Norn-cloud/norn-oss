use super::{Group, MANIFEST_PATH, Manifest, compare, parse, read};
use crate::retirements::{Retirement, Retirements};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const NONE: [&str; 0] = [];
const REMOVED: &str = "was removed";
const STILL_APPLIES: &str = "has a new edit although the old one still applies";
const OTHER_TEST: &str = "now expects another test or failure";
const NOT_APPLIED: &str = "has an edit that does not apply";
const OTHER_PROBE: &str = "changed its error code or files";
const OTHER_EXAMPLE: &str = "now names another example";

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn source(path: &str) -> Result<Option<String>, String> {
    read(&root(), path)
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

fn edited(old: &Manifest, group: &str, edit: &dyn Fn(&mut Group)) -> Result<Manifest, String> {
    let mut new = old.clone();
    edit(new.groups.get_mut(group).ok_or("group")?);
    Ok(new)
}

fn found(old: &Manifest, group: &str, edit: &dyn Fn(&mut Group)) -> Result<Vec<String>, String> {
    let new = edited(old, group, edit)?;
    problems(old, &new, &Retirements::default(), source)
}

#[test]
fn every_group_suite_probe_and_example_stays() -> Result<(), String> {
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
            assert_eq!(change(&|suite| suite.cargo.push("-q".to_owned()))?, NONE);
            let removed = found(&old, group, &|listed| drop(listed.suites.remove(key)))?;
            assert_eq!(removed, [format!("{group}/{key} {REMOVED}")]);
        }
        for (key, probe) in &listed.probes {
            let change = |edit: &dyn Fn(&mut super::Probe)| {
                found(&old, group, &|listed| {
                    listed.probes.get_mut(key).into_iter().for_each(edit);
                })
            };
            let other = [format!("{group}/{key} {OTHER_PROBE}")];
            assert_eq!(change(&|probe| probe.code.push('x'))?, other);
            assert_eq!(change(&|probe| probe.refused.path.push('x'))?, other);
            assert_eq!(change(&|probe| probe.refused.text.push('x'))?, NONE);
            if probe.accepted.is_some() {
                assert_eq!(change(&|probe| probe.accepted = None)?, other);
            }
            let removed = |listed: &mut Group| drop(listed.probes.remove(key));
            assert_eq!(
                found(&old, group, &removed)?,
                [format!("{group}/{key} {REMOVED}")]
            );
            let gone = retired([probe.refused.path.clone()]);
            let new = edited(&old, group, &removed)?;
            assert_eq!(problems(&old, &new, &gone, source)?, NONE);
        }
        for (key, example) in &listed.examples {
            let change = |edit: &dyn Fn(&mut super::Example)| {
                found(&old, group, &|listed| {
                    listed.examples.get_mut(key).into_iter().for_each(edit);
                })
            };
            let other = [format!("{group}/{key} {OTHER_EXAMPLE}")];
            assert_eq!(change(&|example| example.code.push('x'))?, other);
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
            let mut repeated = follows;
            let faults = &mut repeated.groups.get_mut(group).ok_or("group")?.faults;
            let again = faults.get(key).ok_or("fault")?.clone();
            faults.insert("again".to_owned(), again);
            assert_eq!(
                problems(&old, &repeated, &none, moved)?,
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
