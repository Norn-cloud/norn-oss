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

    fn control(&mut self, old: &ControlCase, new: Option<&ControlCase>) -> Result<(), String> {
        let name = &old.name;
        if self.retired.unit(&old.module) {
            return Ok(());
        }
        let Some(new) = new else {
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
        } else if mutate(&source, &old.function, &old.before, &old.after).is_ok() {
            self.report(name, "has a new edit although the old one still applies");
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
                    spec,
                    current.faults.get(fault),
                )?;
            }
        }
        Ok(())
    }

    fn fault(
        &mut self,
        name: &str,
        (path, symbol): (&str, &str),
        old: &FaultSpec,
        new: Option<&FaultSpec>,
    ) -> Result<(), String> {
        let Some(new) = new else {
            self.report(name, "was removed");
            return Ok(());
        };
        if new.target != old.target {
            self.report(name, "now changes another function");
        } else if new != old && mutate_bridge(&(self.source)(path)?, symbol, old).is_ok() {
            self.report(name, "has a new edit although the old one still applies");
        }
        Ok(())
    }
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
    let current: BTreeMap<&str, &ControlCase> = new
        .controls
        .iter()
        .map(|case| (case.name.as_str(), case))
        .collect();
    for case in &old.controls {
        comparison.control(case, current.get(case.name.as_str()).copied())?;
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
    use super::{BridgeSpec, Manifest, compare, parse_manifest};
    use crate::retirements::{Retirement, Retirements};
    use std::collections::BTreeMap;
    use std::path::Path;

    const MANIFEST: &str = include_str!("../../../../verification/engine/formal-controls.json");

    fn source(path: &str) -> Result<String, String> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        crate::workspace_policy::read(&root.join(path))
    }

    fn found(old: &Manifest, new: &Manifest) -> Result<usize, String> {
        Ok(compare(old, new, &Retirements::default(), source)?.len())
    }

    fn groups(manifest: &mut Manifest) -> [&mut BTreeMap<String, BridgeSpec>; 2] {
        [&mut manifest.bridges, &mut manifest.local_compositions]
    }

    #[test]
    fn every_control_keeps_its_name_law_module_function_and_edit() -> Result<(), String> {
        let old = parse_manifest(MANIFEST)?;
        assert_eq!(found(&old, &old)?, 0);
        assert_ne!(old.controls, []);
        for index in 0..old.controls.len() {
            let mut new = old.clone();
            let removed = new.controls.remove(index);
            assert_eq!(found(&old, &new)?, 1, "{}", removed.name);
            let mut renamed = removed.clone();
            renamed.name.push_str("-renamed");
            new.controls.insert(index, renamed);
            assert_eq!(new.controls.len(), old.controls.len());
            assert_eq!(found(&old, &new)?, 1, "{}", removed.name);
            for field in 0..5_u8 {
                let mut changed = removed.clone();
                let text = match field {
                    0 => &mut changed.law,
                    1 => &mut changed.module,
                    2 => &mut changed.function,
                    3 => &mut changed.before,
                    _ => &mut changed.after,
                };
                text.push('x');
                let mut new = old.clone();
                *new.controls.get_mut(index).ok_or("control")? = changed;
                assert_eq!(found(&old, &new)?, 1, "{} field {field}", removed.name);
            }
        }
        Ok(())
    }

    #[test]
    fn every_bridge_query_and_fault_stays_as_strict() -> Result<(), String> {
        let old = parse_manifest(MANIFEST)?;
        for group in 0..2_usize {
            let mut names = old.clone();
            let specs = std::mem::take(*groups(&mut names).get_mut(group).ok_or("group")?);
            assert!(!specs.is_empty());
            for (name, spec) in &specs {
                let check = |edit: &dyn Fn(&mut BridgeSpec)| -> Result<usize, String> {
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
                assert_eq!(found(&old, &new)?, 1, "{name}");
                assert_eq!(check(&|spec| spec.path.push('x'))?, 1, "{name}");
                assert_eq!(check(&|spec| spec.link.push('x'))?, 1, "{name}");
                for (symbol, query) in &spec.queries {
                    let removed = check(&|spec| drop(spec.queries.remove(symbol)))?;
                    assert_eq!(removed, 1, "{symbol}");
                    let mode = check(&|spec| {
                        if let Some(query) = spec.queries.get_mut(symbol) {
                            query.mode.push('x');
                        }
                    })?;
                    assert_eq!(mode, 1, "{symbol}");
                    for fault in query.faults.keys() {
                        for change in 0..4_u8 {
                            let count = check(&|spec| {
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
                            assert_eq!(count, 1, "{name}/{symbol}/{fault} change {change}");
                        }
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn a_control_follows_its_source_and_leaves_only_with_a_retired_module() -> Result<(), String> {
        let old = parse_manifest(MANIFEST)?;
        let first = old.controls.first().ok_or("control")?;
        let (module, function) = (first.module.clone(), first.function.clone());
        let mut edited = old.clone();
        let control = edited.controls.first_mut().ok_or("control")?;
        control.before.push_str(" && true");
        let moved = |path: &str| {
            let text = source(path)?;
            assert!(text.contains(&first.before));
            Ok(text.replace(&first.before, "another_expression()"))
        };
        let none = Retirements::default();
        assert_eq!(compare(&old, &edited, &none, source)?.len(), 1);
        assert_eq!(compare(&old, &edited, &none, moved)?.len(), 0);
        let mut renamed = old.clone();
        let control = renamed.controls.first_mut().ok_or("control")?;
        control.function = "renamed_function".to_owned();
        let gone = |path: &str| {
            let text = source(path)?;
            Ok(text.replace(&format!("fn {function}"), "fn renamed_function"))
        };
        assert_eq!(compare(&old, &renamed, &none, source)?.len(), 1);
        assert_eq!(compare(&old, &renamed, &none, gone)?.len(), 0);
        let twice = |path: &str| Ok(format!("{}\nfn {function}() {{}}\n", source(path)?));
        assert_eq!(compare(&old, &renamed, &none, twice)?.len(), 1);

        let mut without = old.clone();
        without.controls.retain(|case| case.module != module);
        let count = old.controls.len().saturating_sub(without.controls.len());
        assert_eq!(compare(&old, &without, &none, source)?.len(), count);
        let record = Retirement {
            approval: "#1".to_owned(),
            reason: "Not used".to_owned(),
            paths: [module.clone()].into(),
            units: [module].into(),
            ..Retirement::default()
        };
        let retired = Retirements(BTreeMap::from([("test".to_owned(), record)]));
        assert_eq!(compare(&old, &without, &retired, source)?.len(), 0);
        Ok(())
    }

    #[test]
    fn a_repeated_name_or_an_empty_list_is_refused() -> Result<(), String> {
        let value: serde_json::Value =
            serde_json::from_str(MANIFEST).map_err(|error| error.to_string())?;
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
            ("\"queries\": {", "first query"),
            ("\"faults\": {", "first fault"),
        ] {
            let at = MANIFEST.find(marker).ok_or(entry)?;
            let (head, tail) = MANIFEST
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
