use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Deserialize;

use crate::baseline_shrink::required_base_file;
use crate::retirements::Retirements;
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

#[derive(Clone, Deserialize)]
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
    Ok(manifest)
}

type Changed = BTreeMap<String, String>;

struct Comparison<'a, R> {
    retired: &'a Retirements,
    source: R,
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

    fn group(&mut self, group: &str, old: &Group, new: &Group) -> Result<(), String> {
        for (key, suite) in &old.suites {
            if (self.source)(&suite.source)?.is_none() {
                continue;
            }
            let name = format!("{group}/{key}");
            match new.suites.get(key) {
                None => self.report(&name, "was removed"),
                Some(now) if (&now.tests, &now.source) != (&suite.tests, &suite.source) => {
                    self.report(&name, "now runs other tests although its source remains");
                }
                Some(_) => {}
            }
        }
        for key in old.faults.keys() {
            self.fault(group, key, old, new)?;
        }
        for (key, probe) in &old.probes {
            let name = format!("{group}/{key}");
            let Some(now) = new.probes.get(key) else {
                if !self.retired.path(&probe.refused.path) {
                    self.report(&name, "was removed");
                }
                continue;
            };
            let accepted = |probe: &Probe| probe.accepted.as_ref().map(|used| used.path.clone());
            if (&now.code, &now.refused.path) != (&probe.code, &probe.refused.path)
                || accepted(now) != accepted(probe)
            {
                self.report(&name, "changed its error code or files");
            }
        }
        for (key, example) in &old.examples {
            let name = format!("{group}/{key}");
            if self.retired.path(&example.path) || new.examples.get(key) == Some(example) {
                continue;
            }
            let Some(now) = new.examples.get(key) else {
                self.report(&name, "was removed");
                continue;
            };
            let kept = (self.source)(&example.path)?
                .is_some_and(|source| source.contains(&example.contains));
            if (&now.path, &now.code) != (&example.path, &example.code) || kept {
                self.report(&name, "now names another example");
            }
        }
        Ok(())
    }

    fn fault(
        &mut self,
        group: &str,
        key: &str,
        before: &Group,
        head: &Group,
    ) -> Result<(), String> {
        let Some(old) = before.faults.get(key) else {
            return Ok(());
        };
        let name = format!("{group}/{key}");
        let Some(new) = head.faults.get(key) else {
            if !old.edits.iter().all(|edit| self.retired.path(&edit.path)) {
                self.report(&name, "was removed");
            }
            return Ok(());
        };
        if new == old {
            return Ok(());
        }
        let suite = old
            .suite
            .as_ref()
            .and_then(|suite| before.suites.get(suite));
        let moved = match suite {
            Some(suite) => (self.source)(&suite.source)?.is_none(),
            None => false,
        };
        if (&new.suite, &new.test, &new.failure) != (&old.suite, &old.test, &old.failure) && !moved
        {
            self.report(&name, "now expects another test or failure");
        }
        if new.edits == old.edits {
            return Ok(());
        }
        for edit in &old.edits {
            if !new.edits.contains(edit) && self.apply(edit)?.is_some() {
                self.report(&name, "has a new edit although the old one still applies");
                return Ok(());
            }
        }
        let Some(changed) = self.changed(new)? else {
            self.report(&name, "has an edit that does not apply");
            return Ok(());
        };
        for (other, fault) in &head.faults {
            if other != key && self.changed(fault)?.as_ref() == Some(&changed) {
                self.report(&name, "now repeats another fault");
                break;
            }
        }
        Ok(())
    }
}

fn compare(
    old: &Manifest,
    new: &Manifest,
    retired: &Retirements,
    source: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<Vec<Violation>, String> {
    let mut comparison = Comparison {
        retired,
        source,
        out: Vec::new(),
    };
    for (name, group) in &old.groups {
        match new.groups.get(name) {
            Some(now) => comparison.group(name, group, now)?,
            None => comparison.report(name, "was removed"),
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
