use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
use norn_ir::v2::core::ReadPath;
pub(crate) use norn_ir::v2::refusal::SEEN_CHANGED;

use super::{ActionRefusal, BindingMode, Bound, JsonObject, Refused};

pub(crate) const SEEN_CHANGED_MESSAGE: &str =
    "What you see here has changed since you opened it. Reload and try again.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeenRecord {
    Gone,
    Unusable,
    Compared {
        changed: BTreeSet<String>,
        unshown: BTreeSet<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum SeenRecords {
    #[default]
    NotGiven,
    Given(BTreeMap<String, SeenRecord>),
    Unread(String),
}

pub(super) struct Counted(BTreeMap<String, BTreeSet<String>>);

impl Counted {
    pub(super) fn new<'a>(
        fields: impl Iterator<Item = (&'a str, &'a str)>,
        reads: impl Iterator<Item = &'a ReadPath>,
    ) -> Self {
        let own = reads
            .filter(|path| path.hops.is_empty())
            .map(|path| (path.alias.as_str(), path.property.as_str()));
        let mut counted = BTreeMap::<String, BTreeSet<String>>::new();
        for (binding, field) in fields.chain(own) {
            counted
                .entry(binding.to_owned())
                .or_default()
                .insert(field.to_owned());
        }
        Self(counted)
    }

    fn of(&self, binding: &str, changed: &BTreeSet<String>) -> BTreeSet<String> {
        self.0
            .get(binding)
            .map_or_default(|counted| counted.intersection(changed).cloned().collect())
    }

    fn decide(&self, row: &Bound, unshown: &BTreeSet<String>) {
        let counted = self.0.get(&row.name).into_iter().flatten();
        for property in counted.filter(|property| !unshown.contains(*property)) {
            row.state.decides(property);
        }
    }

    pub(super) fn values(&self, bound: &[Bound]) -> BTreeMap<String, JsonObject> {
        bound
            .iter()
            .map(|row| {
                let values = self.0.get(&row.name).map_or_default(|counted| {
                    counted
                        .iter()
                        .filter_map(|property| {
                            let value = row.state.decides(property)?;
                            Some((property.clone(), value.clone()))
                        })
                        .keyed()
                });
                (row.name.clone(), values)
            })
            .keyed()
    }
}

pub(super) fn unchanged<X>(
    seen: &SeenRecords,
    ids: &BTreeMap<String, String>,
    bound: &[Bound],
    counted: &Counted,
) -> Result<(), Refused<X>> {
    let records = match seen {
        SeenRecords::NotGiven => return Ok(()),
        SeenRecords::Given(records) => records,
        SeenRecords::Unread(code) => {
            return Err(ActionRefusal::V2Refused {
                reason: format!("the shown record can't be compared: {code}"),
            });
        }
    };
    if records.values().any(|record| *record == SeenRecord::Gone) {
        return Err(ActionRefusal::TargetNotFound);
    }
    let named = bound
        .iter()
        .filter(|row| row.mode != BindingMode::Produce && ids.contains_key(&row.name));
    let mut unusable = records
        .values()
        .any(|record| *record == SeenRecord::Unusable);
    let mut changed = BTreeMap::new();
    for row in named {
        match records.get(&row.name) {
            Some(SeenRecord::Compared {
                changed: fields,
                unshown,
            }) => {
                counted.decide(row, unshown);
                let fields = counted.of(&row.name, fields);
                if !fields.is_empty() {
                    changed.insert(row.name.clone(), fields);
                }
            }
            Some(SeenRecord::Gone | SeenRecord::Unusable) | None => unusable = true,
        }
    }
    if unusable {
        return Err(ActionRefusal::SeenChanged {
            changed: BTreeMap::new(),
        });
    }
    if changed.is_empty() {
        Ok(())
    } else {
        Err(ActionRefusal::SeenChanged { changed })
    }
}
