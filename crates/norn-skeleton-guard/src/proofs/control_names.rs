use std::collections::BTreeMap;
use std::path::Path;

use crate::baseline_shrink::required_base_file;
use crate::retirements::Retirements;
use crate::{Violation, violation};

use super::controls::{
    BridgeSpec, ControlCase, FaultSpec, MANIFEST_PATH, Manifest, declares, mutate, mutate_bridge,
    parse_manifest,
};

const RULE: &str = "proof-control-regression";

struct Comparison<'a, R> {
    retired: &'a Retirements,
    source: R,
    out: Vec<Violation>,
}

impl<R: FnMut(&str) -> Result<String, String>> Comparison<'_, R> {
    fn report(&mut self, name: &str, problem: &str) {
        self.out.push(violation(
            RULE,
            format!("{MANIFEST_PATH}: {name} {problem}"),
        ));
    }

    fn replaced(
        &mut self,
        name: &str,
        edited: Result<String, String>,
        mut others: impl Iterator<Item = Result<String, String>>,
    ) {
        match edited {
            Err(_) => self.report(name, "has an edit that does not apply"),
            Ok(edited) => {
                if others.any(|other| other.is_ok_and(|other| other == edited)) {
                    self.report(name, "now repeats another control");
                }
            }
        }
    }

    fn control(&mut self, old: &ControlCase, head: &[ControlCase]) -> Result<(), String> {
        let name = &old.name;
        if self.retired.unit(&old.module) {
            return Ok(());
        }
        let Some(new) = head.iter().find(|case| case.name == *name) else {
            self.report(name, "was removed");
            return Ok(());
        };
        if new == old {
            return Ok(());
        }
        if (&new.law, &new.module) != (&old.law, &old.module) {
            self.report(name, "now tests another law or module");
            return Ok(());
        }
        let source = (self.source)(&old.module)?;
        if new.function != old.function && declares(&source, &old.function)? {
            self.report(name, "now tests another function");
        } else if edit(&source, old).is_ok() {
            self.report(name, "has a new edit although the old one still applies");
        } else {
            let others = head
                .iter()
                .filter(|case| case.module == new.module && case.name != new.name);
            self.replaced(
                name,
                edit(&source, new),
                others.map(|case| edit(&source, case)),
            );
        }
        Ok(())
    }

    fn bridge(
        &mut self,
        name: &str,
        old: &BridgeSpec,
        new: Option<&BridgeSpec>,
    ) -> Result<(), String> {
        if self.retired.path(&old.path) {
            return Ok(());
        }
        let Some(new) = new else {
            self.report(name, "was removed");
            return Ok(());
        };
        if (&new.path, &new.link, new.failure_kind) != (&old.path, &old.link, old.failure_kind) {
            self.report(name, "changed its path, link or accepted failure");
            return Ok(());
        }
        for (symbol, query) in &old.queries {
            let Some(current) = new.queries.get(symbol) else {
                self.report(&format!("{name}/{symbol}"), "was removed");
                continue;
            };
            if current.mode != query.mode {
                self.report(&format!("{name}/{symbol}"), "changed its mode");
            }
            for (fault, spec) in &query.faults {
                self.fault(
                    &format!("{name}/{symbol}/{fault}"),
                    (&old.path, symbol),
                    (fault, spec),
                    &current.faults,
                )?;
            }
        }
        Ok(())
    }

    fn fault(
        &mut self,
        name: &str,
        (path, symbol): (&str, &str),
        (fault, old): (&str, &FaultSpec),
        head: &BTreeMap<String, FaultSpec>,
    ) -> Result<(), String> {
        let Some(new) = head.get(fault) else {
            self.report(name, "was removed");
            return Ok(());
        };
        if new.target != old.target {
            self.report(name, "now changes another function");
        } else if new != old {
            let source = (self.source)(path)?;
            if mutate_bridge(&source, symbol, old).is_ok() {
                self.report(name, "has a new edit although the old one still applies");
            } else {
                let others = head.iter().filter(|(other, _)| *other != fault);
                self.replaced(
                    name,
                    mutate_bridge(&source, symbol, new),
                    others.map(|(_, other)| mutate_bridge(&source, symbol, other)),
                );
            }
        }
        Ok(())
    }
}

fn edit(source: &str, case: &ControlCase) -> Result<String, String> {
    mutate(source, &case.function, &case.before, &case.after).map(|(edited, _)| edited)
}

fn compare(
    old: &Manifest,
    new: &Manifest,
    retired: &Retirements,
    source: impl FnMut(&str) -> Result<String, String>,
) -> Result<Vec<Violation>, String> {
    let mut comparison = Comparison {
        retired,
        source,
        out: Vec::new(),
    };
    for case in &old.controls {
        comparison.control(case, &new.controls)?;
    }
    for (before, after) in [
        (&old.bridges, &new.bridges),
        (&old.local_compositions, &new.local_compositions),
    ] {
        for (name, spec) in before {
            comparison.bridge(name, spec, after.get(name))?;
        }
    }
    Ok(comparison.out)
}

pub(crate) fn ratchet(
    root: &Path,
    commit: &str,
    retired: &Retirements,
) -> Result<Vec<Violation>, String> {
    let read = |path: &str| crate::workspace_policy::read(&root.join(path));
    let old = parse_manifest(&required_base_file(root, commit, MANIFEST_PATH)?)
        .map_err(|error| format!("{commit}: {error}"))?;
    compare(&old, &parse_manifest(&read(MANIFEST_PATH)?)?, retired, read)
}

#[cfg(test)]
mod tests {
    use super::{BridgeSpec, MANIFEST_PATH, Manifest, compare, parse_manifest};
    use crate::proofs::controls::FailureKind;
    use crate::retirements::{Retirement, Retirements};
    use std::collections::BTreeMap;
    use std::path::Path;

    fn source(path: &str) -> Result<String, String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        crate::workspace_policy::read(&root.join(path))
    }

    const NONE: [&str; 0] = [];
    const STILL_APPLIES: &str = "has a new edit although the old one still applies";

    fn problems(
        old: &Manifest,
        new: &Manifest,
        retired: &Retirements,
        source: impl FnMut(&str) -> Result<String, String>,
    ) -> Result<Vec<String>, String> {
        let found = compare(old, new, retired, source)?;
        Ok(found
            .into_iter()
            .map(|item| item.message.replace(&format!("{MANIFEST_PATH}: "), ""))
            .collect())
    }

    fn found(old: &Manifest, new: &Manifest) -> Result<Vec<String>, String> {
        problems(old, new, &Retirements::default(), source)
    }

    fn groups(manifest: &mut Manifest) -> [&mut BTreeMap<String, BridgeSpec>; 2] {
        [&mut manifest.bridges, &mut manifest.local_compositions]
    }

    #[test]
    fn every_control_keeps_its_name_law_module_function_and_edit() -> Result<(), String> {
        let old = parse_manifest(&source(MANIFEST_PATH)?)?;
        assert_eq!(found(&old, &old)?, NONE);
        assert_ne!(old.controls, []);
        for index in 0..old.controls.len() {
            let mut new = old.clone();
            let removed = new.controls.remove(index);
            assert_eq!(
                found(&old, &new)?,
                [format!("{} was removed", removed.name)]
            );
            let mut renamed = removed.clone();
            renamed.name.push_str("-renamed");
            new.controls.insert(index, renamed);
            assert_eq!(new.controls.len(), old.controls.len());
            assert_eq!(
                found(&old, &new)?,
                [format!("{} was removed", removed.name)]
            );
            for field in 0..5_u8 {
                let mut changed = removed.clone();
                let (text, problem) = match field {
                    0 => (&mut changed.law, "now tests another law or module"),
                    1 => (&mut changed.module, "now tests another law or module"),
                    2 => (&mut changed.function, "now tests another function"),
                    3 => (&mut changed.before, STILL_APPLIES),
                    _ => (&mut changed.after, STILL_APPLIES),
                };
                text.push('x');
                let mut new = old.clone();
                *new.controls.get_mut(index).ok_or("control")? = changed;
                assert_eq!(found(&old, &new)?, [format!("{} {problem}", removed.name)]);
            }
        }
        Ok(())
    }

    #[test]
    fn every_bridge_query_and_fault_stays_as_strict() -> Result<(), String> {
        let old = parse_manifest(&source(MANIFEST_PATH)?)?;
        for group in 0..2_usize {
            let mut names = old.clone();
            let specs = std::mem::take(*groups(&mut names).get_mut(group).ok_or("group")?);
            assert!(!specs.is_empty());
            for (name, spec) in &specs {
                let check = |edit: &dyn Fn(&mut BridgeSpec)| -> Result<Vec<String>, String> {
                    let mut new = old.clone();
                    let mut groups = groups(&mut new);
                    edit(
                        groups
                            .get_mut(group)
                            .and_then(|specs| specs.get_mut(name))
                            .ok_or("bridge")?,
                    );
                    found(&old, &new)
                };
                let mut new = old.clone();
                groups(&mut new).get_mut(group).ok_or("group")?.remove(name);
                assert_eq!(found(&old, &new)?, [format!("{name} was removed")]);
                let changed = [format!("{name} changed its path, link or accepted failure")];
                assert_eq!(check(&|spec| spec.path.push('x'))?, changed);
                assert_eq!(check(&|spec| spec.link.push('x'))?, changed);
                let failure = check(&|spec| {
                    spec.failure_kind = match spec.failure_kind {
                        FailureKind::Postcondition => FailureKind::AssertionOrPostcondition,
                        FailureKind::AssertionOrPostcondition => FailureKind::Postcondition,
                    };
                })?;
                assert_eq!(failure, changed);
                for (symbol, query) in &spec.queries {
                    let removed = check(&|spec| drop(spec.queries.remove(symbol)))?;
                    assert_eq!(removed, [format!("{name}/{symbol} was removed")]);
                    let mode = check(&|spec| {
                        if let Some(query) = spec.queries.get_mut(symbol) {
                            query.mode.push('x');
                        }
                    })?;
                    assert_eq!(mode, [format!("{name}/{symbol} changed its mode")]);
                    for fault in query.faults.keys() {
                        for (change, problem) in [
                            (0_u8, "was removed"),
                            (1, "now changes another function"),
                            (2, STILL_APPLIES),
                            (3, STILL_APPLIES),
                        ] {
                            let found = check(&|spec| {
                                let Some(query) = spec.queries.get_mut(symbol) else {
                                    return;
                                };
                                if change == 0 {
                                    query.faults.remove(fault);
                                } else if let Some(fault) = query.faults.get_mut(fault) {
                                    match change {
                                        1 => fault.target = Some("another".to_owned()),
                                        2 => fault.before.push('x'),
                                        _ => fault.after.push('x'),
                                    }
                                }
                            })?;
                            assert_eq!(found, [format!("{name}/{symbol}/{fault} {problem}")]);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_control_follows_its_source_and_leaves_only_with_a_retired_module() -> Result<(), String> {
        let old = parse_manifest(&source(MANIFEST_PATH)?)?;
        let first = old.controls.first().ok_or("control")?;
        let (module, function) = (first.module.clone(), first.function.clone());
        let mut edited = old.clone();
        let control = edited.controls.first_mut().ok_or("control")?;
        control.before = "another_expression()".to_owned();
        let moved = |path: &str| {
            let text = source(path)?;
            assert!(text.contains(&first.before));
            Ok(text.replace(&first.before, "another_expression()"))
        };
        let none = Retirements::default();
        let name = &first.name;
        assert_eq!(
            problems(&old, &edited, &none, source)?,
            [format!("{name} {STILL_APPLIES}")]
        );
        assert_eq!(problems(&old, &edited, &none, moved)?, NONE);
        let mut absent = edited.clone();
        let control = absent.controls.first_mut().ok_or("control")?;
        control.before.push_str(" && true");
        assert_eq!(
            problems(&old, &absent, &none, moved)?,
            [format!("{name} has an edit that does not apply")]
        );
        let mut repeated = edited.clone();
        let mut other = repeated.controls.first().ok_or("control")?.clone();
        other.name.push_str("-again");
        repeated.controls.push(other);
        assert_eq!(
            problems(&old, &repeated, &none, moved)?,
            [format!("{name} now repeats another control")]
        );
        let mut renamed = old.clone();
        let control = renamed.controls.first_mut().ok_or("control")?;
        control.function = "renamed_function".to_owned();
        let gone = |path: &str| {
            let text = source(path)?;
            Ok(text.replace(&format!("fn {function}"), "fn renamed_function"))
        };
        let another = [format!("{name} now tests another function")];
        assert_eq!(problems(&old, &renamed, &none, source)?, another);
        assert_eq!(problems(&old, &renamed, &none, gone)?, NONE);
        for spelling in [
            format!("fn {function}() {{}}\n fn {function}"),
            format!("fn r#{function}"),
            format!("fn  {function}"),
            format!("fn\n{function}"),
        ] {
            let kept = |path: &str| Ok(source(path)?.replace(&format!("fn {function}"), &spelling));
            assert_eq!(
                problems(&old, &renamed, &none, kept)?,
                another,
                "{spelling}"
            );
        }

        let unreadable = |path: &str| Ok(format!("{}\n}}\n", source(path)?));
        assert!(compare(&old, &renamed, &none, unreadable).is_err());

        let mut without = old.clone();
        without.controls.retain(|case| case.module != module);
        let count = old.controls.len().saturating_sub(without.controls.len());
        assert_eq!(problems(&old, &without, &none, source)?.len(), count);
        let record = Retirement {
            approval: "#1".to_owned(),
            reason: "Not used".to_owned(),
            paths: [module.clone()].into(),
            units: [module].into(),
            ..Retirement::default()
        };
        let retired = Retirements(BTreeMap::from([("test".to_owned(), record)]));
        assert_eq!(problems(&old, &without, &retired, source)?, NONE);
        Ok(())
    }

    #[test]
    fn a_fault_follows_its_source_and_leaves_only_with_a_retired_bridge() -> Result<(), String> {
        let old = parse_manifest(&source(MANIFEST_PATH)?)?;
        let (bridge, spec) = old.bridges.first_key_value().ok_or("bridge")?;
        let (symbol, fault, before) = spec
            .queries
            .iter()
            .find_map(|(symbol, query)| {
                let (fault, edit) = query.faults.first_key_value()?;
                Some((symbol, fault, edit.before.clone()))
            })
            .ok_or("fault")?;
        let moved = |path: &str| Ok(source(path)?.replace(&before, "another_expression()"));
        let changed = |text: &str| -> Result<Manifest, String> {
            let mut new = old.clone();
            new.bridges
                .get_mut(bridge)
                .and_then(|spec| spec.queries.get_mut(symbol))
                .and_then(|query| query.faults.get_mut(fault))
                .ok_or("fault")?
                .before = text.to_owned();
            Ok(new)
        };
        let none = Retirements::default();
        let follows = changed("another_expression()")?;
        let name = format!("{bridge}/{symbol}/{fault}");
        assert_eq!(
            problems(&old, &follows, &none, source)?,
            [format!("{name} {STILL_APPLIES}")]
        );
        assert_eq!(problems(&old, &follows, &none, moved)?, NONE);
        let absent = changed("absent_expression()")?;
        assert_eq!(
            problems(&old, &absent, &none, moved)?,
            [format!("{name} has an edit that does not apply")]
        );
        let mut repeated = follows;
        let faults = &mut repeated
            .bridges
            .get_mut(bridge)
            .and_then(|spec| spec.queries.get_mut(symbol))
            .ok_or("query")?
            .faults;
        let again = faults.get(fault).ok_or("fault")?.clone();
        faults.insert("again".to_owned(), again);
        assert_eq!(
            problems(&old, &repeated, &none, moved)?,
            [format!("{name} now repeats another control")]
        );

        let mut without = old.clone();
        without.bridges.remove(bridge);
        assert_eq!(
            problems(&old, &without, &none, source)?,
            [format!("{bridge} was removed")]
        );
        let record = Retirement {
            approval: "#1".to_owned(),
            reason: "Not used".to_owned(),
            paths: [spec.path.clone()].into(),
            ..Retirement::default()
        };
        let retired = Retirements(BTreeMap::from([("test".to_owned(), record)]));
        assert_eq!(problems(&old, &without, &retired, source)?, NONE);
        Ok(())
    }

    #[test]
    fn a_repeated_name_or_an_empty_list_is_refused() -> Result<(), String> {
        let manifest = source(MANIFEST_PATH)?;
        let value: serde_json::Value =
            serde_json::from_str(&manifest).map_err(|error| error.to_string())?;
        let empty = |key: &str| {
            let mut value = value.clone();
            if let Some(entry) = value.get_mut(key) {
                *entry = if entry.is_array() {
                    serde_json::json!([])
                } else {
                    serde_json::json!({})
                };
            }
            parse_manifest(&value.to_string())
        };
        for key in ["controls", "bridges", "local_compositions"] {
            assert!(empty(key).is_err(), "{key}");
        }
        for (marker, entry) in [
            ("\"controls\": [", "first control"),
            ("\"bridges\": {", "first bridge"),
            ("\"local_compositions\": {", "first composition"),
            ("\"queries\": {", "first query"),
            ("\"faults\": {", "first fault"),
        ] {
            let at = manifest.find(marker).ok_or(entry)?;
            let (head, tail) = manifest
                .split_at_checked(at.saturating_add(marker.len()))
                .ok_or(entry)?;
            let item = if marker.ends_with('[') {
                let mut items =
                    serde_json::Deserializer::from_str(tail).into_iter::<serde_json::Value>();
                items
                    .next()
                    .ok_or(entry)?
                    .map_err(|error| error.to_string())?
                    .to_string()
            } else {
                let (key, rest) = tail.split_once(':').ok_or(entry)?;
                let mut items =
                    serde_json::Deserializer::from_str(rest).into_iter::<serde_json::Value>();
                let item = items
                    .next()
                    .ok_or(entry)?
                    .map_err(|error| error.to_string())?;
                format!("{key}: {item}")
            };
            let repeated = format!("{head}{item},{tail}");
            let error = parse_manifest(&repeated).err().ok_or(entry)?;
            assert!(error.contains("duplicate"), "{entry}: {error}");
        }
        Ok(())
    }
}
