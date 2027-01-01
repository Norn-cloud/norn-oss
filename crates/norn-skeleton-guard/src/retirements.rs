use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Component, Path};

use serde::de::Error;
use serde::{Deserialize, Deserializer, Serialize};

use crate::route_authz::{Dispatch, template_matches};
use crate::{Violation, violation};

const RULE: &str = "retired-surface";
const HTTP: &[&str] = &["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];
type Names = BTreeSet<String>;

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Retirement {
    pub(crate) approval: String,
    pub(crate) reason: String,
    pub(crate) paths: Names,
    #[serde(
        default,
        deserialize_with = "listed",
        skip_serializing_if = "BTreeSet::is_empty"
    )]
    pub(crate) features: Names,
    #[serde(
        default,
        deserialize_with = "listed",
        skip_serializing_if = "BTreeSet::is_empty"
    )]
    pub(crate) entries: Names,
    #[serde(
        default,
        deserialize_with = "listed",
        skip_serializing_if = "BTreeSet::is_empty"
    )]
    pub(crate) units: Names,
}

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Retirements(pub(crate) BTreeMap<String, Retirement>);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Item<'a> {
    Feature(&'a str),
    Entry(&'a str),
    Unit(&'a str),
    Path(&'a str),
}

#[derive(Default)]
pub(crate) struct Surface {
    features: Names,
    entries: Names,
    keys: Names,
    units: Names,
}

fn listed<'de, D: Deserializer<'de>>(source: D) -> Result<Names, D::Error> {
    let names = Names::deserialize(source)?;
    if names.is_empty() {
        return Err(D::Error::custom("leave out an empty list"));
    }
    Ok(names)
}

fn route(entry: &str) -> Option<String> {
    let mut words = entry.split(' ');
    let (Some(method), Some(path)) = (words.next(), words.next()) else {
        return None;
    };
    if !HTTP.contains(&method) || !path.starts_with('/') {
        return None;
    }
    let mut key = format!("{method} ");
    let mut named = false;
    for c in path.chars() {
        named = (named || c == '{') && c != '}';
        if !named || c == '{' {
            key.push(c);
        }
    }
    Some(key)
}

fn target(entry: &str) -> Option<(&str, &str)> {
    let mut words = entry.split(' ');
    words
        .next()
        .zip(words.next())
        .filter(|(_, path)| path.starts_with('/'))
}

fn key(entry: &str) -> String {
    route(entry).unwrap_or_else(|| entry.to_owned())
}

fn covers(folder: &str, path: &str) -> bool {
    path.strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(crate) fn relative(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && path.split('/').all(|part| !part.is_empty() && part != ".")
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(crate) fn reference(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|number| {
        !number.is_empty()
            && !number.starts_with('0')
            && number.bytes().all(|digit| digit.is_ascii_digit())
    })
}

fn removable(entry: &str) -> bool {
    match entry.split_once(' ') {
        Some(("cli" | "sdk" | "actor", name)) => !name.trim().is_empty() && name == name.trim(),
        Some(_) => route(entry).is_some() && entry.split(' ').count() == 4,
        None => false,
    }
}

pub(crate) fn present(root: &Path, path: &str) -> Result<bool, String> {
    match root.join(path).symlink_metadata() {
        Ok(_) => Ok(true),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(false)
        }
        Err(error) => Err(format!("{path}: {error}")),
    }
}

impl Surface {
    pub(crate) fn new<'a>(
        features: impl Iterator<Item = &'a String>,
        entries: impl Iterator<Item = &'a String>,
        units: impl Iterator<Item = &'a String>,
    ) -> Self {
        let entries: Names = entries.cloned().collect();
        Self {
            features: features.cloned().collect(),
            keys: entries.iter().map(|entry| key(entry)).collect(),
            entries,
            units: units.cloned().collect(),
        }
    }

    fn widened(&self, base: &Self, entry: &str) -> bool {
        target(entry).is_some_and(|(method, path)| {
            self.entries
                .difference(&base.entries)
                .filter_map(|new| target(new))
                .any(|(name, template)| name == method && template_matches(template, path))
        })
    }

    fn has(
        &self,
        item: Item<'_>,
        path: &mut impl FnMut(&str) -> Result<bool, String>,
    ) -> Result<bool, String> {
        Ok(match item {
            Item::Feature(id) => self.features.contains(id),
            Item::Entry(entry) => self.keys.contains(&key(entry)),
            Item::Unit(unit) => self.units.contains(unit),
            Item::Path(name) => path(name)?,
        })
    }
}

impl Retirement {
    fn items(&self) -> impl Iterator<Item = Item<'_>> {
        let features = self.features.iter().map(|id| Item::Feature(id));
        let entries = self.entries.iter().map(|entry| Item::Entry(entry));
        let units = self.units.iter().map(|unit| Item::Unit(unit));
        let paths = self.paths.iter().map(|path| Item::Path(path));
        features.chain(entries).chain(units).chain(paths)
    }

    fn problem(&self) -> Option<String> {
        if !reference(&self.approval) {
            return Some(format!(
                "approval {:?} is not an issue or pull request number such as #12",
                self.approval
            ));
        }
        if self.reason.trim().is_empty() || self.reason != self.reason.trim() {
            return Some("no reason".to_owned());
        }
        if self.paths.is_empty() {
            return Some("no deleted path".to_owned());
        }
        if self.features.is_empty() && self.entries.is_empty() && self.units.is_empty() {
            return Some("nothing retired".to_owned());
        }
        if let Some(path) = self.paths.iter().find(|path| !relative(path)) {
            return Some(format!("invalid path {path:?}"));
        }
        if let Some(entry) = self.entries.iter().find(|entry| !removable(entry)) {
            return Some(format!("entry {entry:?} cannot be retired this way"));
        }
        self.units
            .iter()
            .find(|unit| {
                Path::new(unit).extension().is_none_or(|end| end != "rs")
                    || !self.paths.iter().any(|path| covers(path, unit))
            })
            .map(|unit| format!("unit {unit:?} is not a deleted Rust file"))
    }
}

pub(crate) fn recorded<'de, D: Deserializer<'de>>(source: D) -> Result<Retirements, D::Error> {
    let records = Retirements::deserialize(source)?;
    if records.is_empty() {
        return Err(D::Error::custom("leave out an empty table"));
    }
    Ok(records)
}

impl Retirements {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for (id, record) in &self.0 {
            if let Some(problem) = record.problem() {
                return Err(format!("retired {id}: {problem}"));
            }
            for item in record.items() {
                if !matches!(item, Item::Path(_)) && !seen.insert(item) {
                    return Err(format!("retired {id}: {item:?} is retired more than once"));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn feature(&self, id: &str, entries: &Names) -> bool {
        self.0
            .values()
            .any(|record| record.features.contains(id) && entries.is_subset(&record.entries))
    }

    pub(crate) fn entry(&self, entry: &str) -> bool {
        self.0.values().any(|record| record.entries.contains(entry))
    }

    pub(crate) fn command(&self, names: &Names) -> bool {
        self.0
            .values()
            .any(|record| names.is_subset(&record.entries))
    }

    pub(crate) fn operation(&self, route: &str, id: &str) -> bool {
        self.0.values().any(|record| {
            record.entries.contains(&format!("sdk {id}"))
                && record.entries.iter().any(|entry| {
                    entry
                        .strip_prefix(route)
                        .is_some_and(|rest| rest.starts_with(' '))
                })
        })
    }

    pub(crate) fn dispatched(
        &self,
        sites: &[Dispatch],
        current: &BTreeMap<String, String>,
        out: &mut Vec<Violation>,
    ) {
        let answers = |site: &Dispatch, method: &str| {
            site.method.as_deref().is_none_or(|name| name == method)
        };
        for (id, record) in &self.0 {
            for (method, template) in record.entries.iter().filter_map(|entry| target(entry)) {
                for site in sites.iter().filter(|site| {
                    answers(site, method)
                        && template_matches(template, &site.path)
                        && !current
                            .keys()
                            .filter_map(|entry| target(entry))
                            .any(|(method, path)| answers(site, method) && path == site.path)
                }) {
                    out.push(violation(
                        RULE,
                        format!("{id}: the code still answers {method} {}", site.path),
                    ));
                }
            }
        }
    }

    pub(crate) fn unit(&self, unit: &str) -> bool {
        self.0.values().any(|record| record.units.contains(unit))
    }

    pub(crate) fn path(&self, path: &str) -> bool {
        self.0
            .values()
            .flat_map(|record| &record.paths)
            .any(|deleted| covers(deleted, path))
    }

    pub(crate) fn remaining(
        &self,
        now: &Surface,
        mut on_disk: impl FnMut(&str) -> Result<bool, String>,
        out: &mut Vec<Violation>,
    ) -> Result<(), String> {
        for (id, record) in &self.0 {
            for item in record.items() {
                if now.has(item, &mut on_disk)? {
                    out.push(violation(RULE, format!("{id}: {item:?} is still there")));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn compare(
        &self,
        old: &Self,
        base: &Surface,
        now: &Surface,
        mut in_base: impl FnMut(&str) -> Result<bool, String>,
        mut on_disk: impl FnMut(&str) -> Result<bool, String>,
        out: &mut Vec<Violation>,
    ) -> Result<(), String> {
        for (id, record) in &self.0 {
            let known: Option<BTreeSet<_>> = old.0.get(id).map(|record| record.items().collect());
            for item in record.items() {
                let widened = matches!(item, Item::Entry(entry) if now.widened(base, entry));
                let problem = match &known {
                    _ if widened => "is answered by a new broader route",
                    Some(known) if known.contains(&item) => continue,
                    Some(_) => "was added to an approved record",
                    None if match item {
                        Item::Entry(entry) => base.entries.contains(entry),
                        Item::Feature(_) | Item::Unit(_) | Item::Path(_) => {
                            base.has(item, &mut in_base)?
                        }
                    } =>
                    {
                        continue;
                    }
                    None => "is not in the comparison base",
                };
                out.push(violation(RULE, format!("{id}: {item:?} {problem}")));
            }
        }
        for (id, record) in &old.0 {
            let kept = self.0.get(id);
            if kept
                .is_some_and(|new| new.approval != record.approval || new.reason != record.reason)
            {
                out.push(violation(
                    RULE,
                    format!("{id}: the recorded approval or reason changed"),
                ));
            }
            let items: BTreeSet<_> = kept.into_iter().flat_map(Retirement::items).collect();
            for item in record.items().filter(|item| !items.contains(item)) {
                if kept.is_none() && matches!(item, Item::Path(_)) {
                    continue;
                }
                if !now.has(item, &mut on_disk)? {
                    out.push(violation(
                        RULE,
                        format!("{id}: the record of {item:?} was removed"),
                    ));
                }
            }
        }
        Ok(())
    }
}
