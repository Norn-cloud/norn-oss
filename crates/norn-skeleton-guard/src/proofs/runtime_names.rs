use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use crate::baseline_shrink::required_base_file;
use crate::retirements::{Retirements, reference, relative};
use crate::{Violation, violation};

use super::contracts::unique_keys;
use super::controls::mutate_body;

pub(crate) const MANIFEST_PATH: &str = "verification/engine/runtime-faults.json";
const RULE: &str = "runtime-control-regression";

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    #[serde(deserialize_with = "unique_keys")]
    groups: BTreeMap<String, Group>,
    #[serde(default, deserialize_with = "unique_keys")]
    moves: BTreeMap<String, Move>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Move {
    approval: String,
    reason: String,
    controls: Vec<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    #[serde(default, deserialize_with = "unique_keys")]
    suites: BTreeMap<String, Suite>,
    #[serde(deserialize_with = "unique_keys")]
    faults: BTreeMap<String, Fault>,
    #[serde(default, deserialize_with = "unique_keys")]
    probes: BTreeMap<String, Probe>,
    #[serde(default, deserialize_with = "unique_keys")]
    examples: BTreeMap<String, Example>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Suite {
    cargo: Vec<String>,
    tests: String,
    source: String,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fault {
    suite: Option<String>,
    test: Option<String>,
    failure: String,
    edits: Vec<Edit>,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    path: String,
    function: Option<String>,
    before: String,
    after: String,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    code: String,
    refused: Snippet,
    accepted: Option<Snippet>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snippet {
    path: String,
    text: String,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Example {
    path: String,
    code: String,
    contains: String,
}

fn parse(text: &str) -> Result<Manifest, String> {
    let manifest: Manifest =
        serde_json::from_str(text).map_err(|error| format!("{MANIFEST_PATH}: {error}"))?;
    if manifest.schema != 1 || manifest.groups.is_empty() {
        return Err(format!("{MANIFEST_PATH}: unsupported schema or no group"));
    }
    for (group, listed) in &manifest.groups {
        let mut names = BTreeSet::new();
        let all = listed
            .faults
            .keys()
            .chain(listed.suites.keys())
            .chain(listed.probes.keys())
            .chain(listed.examples.keys());
        if listed.faults.is_empty() || !all.into_iter().all(|name| names.insert(name)) {
            return Err(format!(
                "{MANIFEST_PATH}: {group} is empty or repeats a name"
            ));
        }
        for (name, suite) in &listed.suites {
            if suite.cargo.is_empty() || suite.tests.is_empty() {
                return Err(format!(
                    "{MANIFEST_PATH}: {group}/{name} runs no named test"
                ));
            }
        }
        for (name, fault) in &listed.faults {
            let paths: BTreeSet<&str> = fault.edits.iter().map(|edit| edit.path.as_str()).collect();
            if fault.failure.is_empty() || paths.is_empty() || paths.len() != fault.edits.len() {
                return Err(format!(
                    "{MANIFEST_PATH}: {group}/{name} needs a failure and one edit per file"
                ));
            }
        }
        for (name, probe) in &listed.probes {
            let snippets = probe.accepted.iter().chain([&probe.refused]);
            if snippets.into_iter().any(|snippet| snippet.text.is_empty()) {
                return Err(format!(
                    "{MANIFEST_PATH}: {group}/{name} has an empty probe"
                ));
            }
        }
    }
    for (name, record) in &manifest.moves {
        let reason = record.reason.trim();
        if !reference(&record.approval) || reason.is_empty() || record.controls.is_empty() {
            return Err(format!(
                "{MANIFEST_PATH}: move {name} needs an approval such as #12, a reason and controls"
            ));
        }
    }
    if let Some(path) = manifest.paths().find(|path| !relative(path)) {
        return Err(format!("{MANIFEST_PATH}: invalid path {path:?}"));
    }
    Ok(manifest)
}

impl Manifest {
    fn paths(&self) -> impl Iterator<Item = &String> {
        self.groups.values().flat_map(|group| {
            let suites = group.suites.values().map(|suite| &suite.source);
            let edits = group.faults.values().flat_map(|fault| &fault.edits);
            let probes = group
                .probes
                .values()
                .flat_map(|probe| probe.accepted.iter().chain([&probe.refused]));
            suites
                .chain(edits.map(|edit| &edit.path))
                .chain(probes.map(|snippet| &snippet.path))
                .chain(group.examples.values().map(|example| &example.path))
        })
    }
}

type Changed = BTreeMap<String, String>;

struct Comparison<'a, R> {
    retired: &'a Retirements,
    groups: &'a BTreeMap<String, Group>,
    source: R,
    moving: BTreeSet<&'a str>,
    used: BTreeSet<String>,
    out: Vec<Violation>,
}

impl<R: Fn(&str) -> Result<Option<String>, String>> Comparison<'_, R> {
    fn report(&mut self, name: &str, problem: &str) {
        self.out.push(violation(
            RULE,
            format!("{MANIFEST_PATH}: {name} {problem}"),
        ));
    }

    fn apply(&self, edit: &Edit) -> Result<Option<String>, String> {
        let Some(source) = (self.source)(&edit.path)? else {
            return Ok(None);
        };
        if let Some(function) = &edit.function {
            return Ok(mutate_body(&source, function, &edit.before, &edit.after)
                .ok()
                .map(|(changed, _)| changed));
        }
        let once = !edit.before.is_empty()
            && edit.before != edit.after
            && source.matches(&edit.before).count() == 1;
        Ok(once.then(|| source.replacen(&edit.before, &edit.after, 1)))
    }

    fn changed(&self, fault: &Fault) -> Result<Option<Changed>, String> {
        let mut files = Changed::new();
        for edit in &fault.edits {
            let Some(changed) = self.apply(edit)? else {
                return Ok(None);
            };
            files.insert(edit.path.clone(), changed);
        }
        Ok(Some(files))
    }

    fn gone(&self, path: &str) -> Result<bool, String> {
        Ok((self.source)(path)?.is_none())
    }

    fn moves(&mut self, name: &str) -> bool {
        let listed = self.moving.contains(name);
        if listed {
            self.used.insert(name.to_owned());
        }
        listed
    }

    fn group(&mut self, group: &str, old: &Group, new: &Group) -> Result<(), String> {
        for (key, suite) in &old.suites {
            if self.gone(&suite.source)? {
                continue;
            }
            let name = format!("{group}/{key}");
            match new.suites.get(key) {
                None => self.report(&name, "was removed"),
                Some(now) if now != suite && !self.moves(&name) => {
                    self.report(&name, "now runs other tests although its source remains");
                }
                Some(_) => {}
            }
        }
        for (key, fault) in &old.faults {
            self.fault(group, (key, fault), old, new)?;
        }
        for (key, probe) in &old.probes {
            self.probe(&format!("{group}/{key}"), probe, new.probes.get(key))?;
        }
        for (key, example) in &old.examples {
            self.example(&format!("{group}/{key}"), example, new.examples.get(key))?;
        }
        Ok(())
    }

    fn probe(&mut self, name: &str, old: &Probe, new: Option<&Probe>) -> Result<(), String> {
        let Some(new) = new else {
            if !self.retired.path(&old.refused.path) {
                self.report(name, "was removed");
            }
            return Ok(());
        };
        if new.code != old.code {
            self.report(name, "changed its error code");
        }
        let mut pairs = vec![(&old.refused, Some(&new.refused))];
        pairs.extend(
            old.accepted
                .iter()
                .map(|twin| (twin, new.accepted.as_ref())),
        );
        let mut changed_file = false;
        let mut changed_text = false;
        for (before, after) in pairs {
            match after {
                None => self.report(name, "lost its compiling twin"),
                Some(after) => {
                    if after.path != before.path && !self.gone(&before.path)? {
                        changed_file = true;
                    }
                    if after.text != before.text {
                        changed_text = true;
                    }
                }
            }
        }
        if changed_file && !self.moves(name) {
            self.report(name, "changed its file although the old one remains");
        }
        if changed_text && !self.moves(name) {
            self.report(name, "changed its text");
        }
        Ok(())
    }

    fn example(&mut self, name: &str, old: &Example, new: Option<&Example>) -> Result<(), String> {
        let Some(new) = new else {
            if !self.retired.path(&old.path) {
                self.report(name, "was removed");
            }
            return Ok(());
        };
        if new.code != old.code {
            self.report(name, "changed its error code");
        }
        if (&new.path, &new.contains) == (&old.path, &old.contains) {
            return Ok(());
        }
        let source = (self.source)(&old.path)?;
        let kept = source
            .as_ref()
            .is_some_and(|text| text.contains(&old.contains));
        if (kept || (source.is_some() && new.path != old.path)) && !self.moves(name) {
            self.report(name, "now names another example");
        }
        Ok(())
    }

    fn repeats(&self, current: (&str, &str), changed: &Changed) -> Result<bool, String> {
        for (group, listed) in self.groups {
            for (key, fault) in &listed.faults {
                if (group.as_str(), key.as_str()) == current {
                    continue;
                }
                let same_files = fault
                    .edits
                    .iter()
                    .all(|edit| changed.contains_key(&edit.path))
                    && changed
                        .keys()
                        .all(|path| fault.edits.iter().any(|edit| &edit.path == path));
                if same_files && self.changed(fault)?.as_ref() == Some(changed) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    fn fault(
        &mut self,
        group: &str,
        (key, old): (&str, &Fault),
        before: &Group,
        head: &Group,
    ) -> Result<(), String> {
        let name = format!("{group}/{key}");
        let Some(new) = head.faults.get(key) else {
            if !old.edits.iter().all(|edit| self.retired.path(&edit.path)) {
                self.report(&name, "was removed");
            }
            return Ok(());
        };
        if (&new.suite, &new.test, &new.failure) != (&old.suite, &old.test, &old.failure) {
            let suite = old
                .suite
                .as_ref()
                .and_then(|suite| before.suites.get(suite));
            let gone = match suite {
                Some(suite) => self.gone(&suite.source)?,
                None => false,
            };
            if !gone && !self.moves(&name) {
                self.report(&name, "now expects another test or failure");
            }
        }
        if new.edits == old.edits {
            return Ok(());
        }
        if new.edits.len() > old.edits.len() {
            self.report(&name, "gained an edit");
            return Ok(());
        }
        for edit in &old.edits {
            if !new.edits.contains(edit) && self.apply(edit)?.is_some() && !self.moves(&name) {
                self.report(&name, "has a new edit although the old one still applies");
                return Ok(());
            }
        }
        let Some(changed) = self.changed(new)? else {
            self.report(&name, "has an edit that does not apply");
            return Ok(());
        };
        if self.repeats((group, key), &changed)? {
            self.report(&name, "now repeats another fault");
        }
        Ok(())
    }
}

fn compare<'a>(
    old: &Manifest,
    new: &'a Manifest,
    retired: &'a Retirements,
    source: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<Vec<Violation>, String> {
    let mut comparison = Comparison {
        retired,
        groups: &new.groups,
        source,
        moving: new
            .moves
            .iter()
            .filter(|(name, _)| !old.moves.contains_key(*name))
            .flat_map(|(_, record)| record.controls.iter().map(String::as_str))
            .collect(),
        used: BTreeSet::new(),
        out: Vec::new(),
    };
    for (name, group) in &old.groups {
        match new.groups.get(name) {
            Some(now) => comparison.group(name, group, now)?,
            None => comparison.report(name, "was removed"),
        }
    }
    for (name, record) in &old.moves {
        if new.moves.get(name).is_some_and(|now| now != record) {
            comparison.report(name, "is a recorded move and cannot change");
        }
    }
    for name in comparison.moving.clone() {
        if !comparison.used.contains(name) {
            comparison.report(name, "is in a move record without needing one");
        }
    }
    Ok(comparison.out)
}

fn read(root: &Path, path: &str) -> Result<Option<String>, String> {
    if crate::retirements::present(root, path)? {
        crate::workspace_policy::read(&root.join(path)).map(Some)
    } else {
        Ok(None)
    }
}

pub(crate) fn ratchet(
    root: &Path,
    commit: &str,
    retired: &Retirements,
) -> Result<Vec<Violation>, String> {
    let old = parse(&required_base_file(root, commit, MANIFEST_PATH)?)
        .map_err(|error| format!("{commit}: {error}"))?;
    let new = parse(&crate::workspace_policy::read(&root.join(MANIFEST_PATH))?)?;
    compare(&old, &new, retired, |path| read(root, path))
}

#[cfg(test)]
#[path = "runtime_names_tests.rs"]
mod tests;
