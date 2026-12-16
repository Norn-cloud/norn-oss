use std::collections::BTreeMap;

use crate::value::{Date, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingVersion {
    pub from: Date,
    pub to: Option<Date>,
    pub value: Value,
}

impl SettingVersion {
    fn active(&self, on: Date) -> bool {
        self.from <= on && self.to.is_none_or(|to| on < to)
    }

    fn overlaps(&self, other: &Self) -> bool {
        let before = |a: &Self, b: &Self| a.to.is_some_and(|to| to <= b.from);
        !before(self, other) && !before(other, self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub today: Date,
    pub versions: BTreeMap<String, Vec<SettingVersion>>,
}

impl Settings {
    #[must_use]
    pub const fn none(today: Date) -> Self {
        Self {
            today,
            versions: BTreeMap::new(),
        }
    }

    pub(crate) fn ambiguous(&self) -> Option<&str> {
        self.versions.iter().find_map(|(key, versions)| {
            let empty = versions
                .iter()
                .any(|version| version.to.is_some_and(|to| to <= version.from));
            if empty {
                return Some(key.as_str());
            }
            let overlap = if versions.len() <= 8 {
                versions.iter().enumerate().any(|(index, version)| {
                    versions
                        .iter()
                        .skip(index.saturating_add(1))
                        .any(|other| version.overlaps(other))
                })
            } else {
                let mut intervals: Vec<(Date, Option<Date>)> =
                    versions.iter().map(|v| (v.from, v.to)).collect();
                intervals.sort_unstable_by_key(|&(from, _)| from);
                intervals
                    .windows(2)
                    .any(|pair| matches!(pair, [prev, next] if prev.1.is_none_or(|to| to > next.0)))
            };
            overlap.then_some(key.as_str())
        })
    }

    pub(crate) fn active(&self, key: &str, on: Option<Date>) -> Option<&Value> {
        let on = on.unwrap_or(self.today);
        self.versions
            .get(key)?
            .iter()
            .find(|version| version.active(on))
            .map(|version| &version.value)
    }
}
