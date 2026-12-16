#![doc = " Reviewed, effective-dated settings an evaluation reads through"]
#![doc = " [`Op::ReadSetting`](norn_ir::v2::core::Op::ReadSetting)."]
#![doc = ""]
#![doc = " Each key holds versions active on half-open `[from, to)` date ranges. The"]
#![doc = " ranges of one key never overlap, so at most one version is active on any"]
#![doc = " date and every read is deterministic."]

use std::collections::BTreeMap;

use crate::value::{Date, Value};

#[doc = " One version of a setting, active from `from` until the day before `to`."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingVersion {
    pub from: Date,
    #[doc = " The first date it is no longer active; `None` when open-ended."]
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

#[doc = " The settings one evaluation reads and the date an `as_of`-less read uses."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub today: Date,
    pub versions: BTreeMap<String, Vec<SettingVersion>>,
}

impl Settings {
    #[doc = " No setting, read on `today`: every non-optional read traps."]
    #[must_use]
    pub const fn none(today: Date) -> Self {
        Self {
            today,
            versions: BTreeMap::new(),
        }
    }

    #[doc = " The first key with an empty range or two overlapping versions."]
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

    #[doc = " The version of `key` active on `on` (or on `today`)."]
    pub(crate) fn active(&self, key: &str, on: Option<Date>) -> Option<&Value> {
        let on = on.unwrap_or(self.today);
        self.versions
            .get(key)?
            .iter()
            .find(|version| version.active(on))
            .map(|version| &version.value)
    }
}
