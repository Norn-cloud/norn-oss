use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::ClaimRef;
use norn_ir::{ObjectTypeName, RuntimeObject, RuntimeValue};
use norn_kernel::FactKey;
use serde::{Deserialize, Serialize};

use crate::decide::Principal;
use crate::defs::Definitions;
use crate::snapshot::{Row, SnapshotHost};
use crate::values::wire_typed;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    pub object_type: ObjectTypeName,
    #[serde(default)]
    pub keys: Option<BTreeSet<String>>,
    #[serde(default, rename = "where")]
    pub filter: RuntimeObject,
    #[serde(default)]
    pub select: Option<BTreeSet<String>>,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QueryRow {
    pub object_type: ObjectTypeName,
    pub key: String,
    pub version: u64,
    pub values: RuntimeObject,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Answer {
    pub scope_key: String,
    pub version: u64,
    pub rows: Vec<QueryRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Overlay {
    #[serde(default)]
    pub rows: Vec<Patch>,
    #[serde(default)]
    pub consumed: Vec<ClaimRef>,
    #[serde(default)]
    pub now_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Patch {
    pub object_type: ObjectTypeName,
    pub key: String,
    pub values: RuntimeObject,
}

#[must_use]
pub(crate) fn answer(
    defs: &Definitions,
    host: &SnapshotHost,
    principal: &Principal,
    scope_key: &str,
    version: u64,
    query: &Query,
) -> Answer {
    let clearance: BTreeSet<&str> = principal.clearance.iter().map(|m| m.0.as_str()).collect();
    let limit = query.limit.unwrap_or(usize::MAX);
    let mut rows = Vec::new();
    let mut push = |row: &Row| {
        if rows.len() >= limit {
            return false;
        }
        if let Some(mut shown) = visible(defs, row, &clearance)
            && matches(&shown, &query.filter)
        {
            if let Some(select) = &query.select {
                shown.values.retain(|name, _| select.contains(name));
            }
            rows.push(shown);
        }
        rows.len() < limit
    };
    if let Some(keys) = &query.keys {
        for key in keys {
            let lookup = FactKey {
                object_type: query.object_type.clone(),
                key: key.clone(),
            };
            if let Some(row) = host.rows().get(&lookup)
                && !push(row)
            {
                break;
            }
        }
    } else {
        let start = FactKey {
            object_type: query.object_type.clone(),
            key: String::new(),
        };
        for (key, row) in host.rows().range(start..) {
            if key.object_type != query.object_type || !push(row) {
                break;
            }
        }
    }
    Answer {
        scope_key: scope_key.to_owned(),
        version,
        rows,
    }
}

fn matches(row: &QueryRow, filter: &RuntimeObject) -> bool {
    filter
        .iter()
        .all(|(name, want)| row.values.get(name).unwrap_or(&RuntimeValue::Null) == want)
}

fn visible(defs: &Definitions, row: &Row, clearance: &BTreeSet<&str>) -> Option<QueryRow> {
    let cleared = |marked: &BTreeSet<String>| marked.iter().all(|m| clearance.contains(m.as_str()));
    let runtime_cleared = |property: &str| row.markings.get(property).is_some_and(cleared);
    let static_cleared = |property: &str| {
        defs.properties
            .get(&(row.object_type.clone(), property.to_owned()))
            .is_none_or(|ids| ids.iter().all(|id| clearance.contains(id.0.as_str())))
    };
    let values = row.values.as_ref().filter(|_| runtime_cleared(""))?;
    let values = values
        .iter()
        .filter(|(name, _)| runtime_cleared(name.as_str()) && static_cleared(name.as_str()))
        .map(|(name, value)| {
            let shown = defs
                .types
                .get(&(row.object_type.clone(), name.clone()))
                .map_or_else(|| value.clone(), |ty| wire_typed(ty, value));
            (name.clone(), shown)
        })
        .collect();
    Some(QueryRow {
        object_type: row.object_type.clone(),
        key: row.key.clone(),
        version: row.version,
        values,
    })
}

fn row_is_cleared(row: &Row, clearance: &BTreeSet<&str>) -> bool {
    row.markings
        .get("")
        .is_some_and(|marked| marked.iter().all(|m| clearance.contains(m.as_str())))
}

pub(crate) fn apply_overlay(
    defs: &Definitions,
    principal: &Principal,
    host: &mut SnapshotHost,
    patches: Vec<Patch>,
) {
    let clearance: BTreeSet<&str> = principal.clearance.iter().map(|m| m.0.as_str()).collect();
    let rows = host.rows_mut();
    for patch in patches {
        let fact_key = FactKey {
            object_type: patch.object_type.clone(),
            key: patch.key.clone(),
        };
        let row = match rows.entry(fact_key) {
            std::collections::btree_map::Entry::Occupied(entry) => {
                let row = entry.into_mut();
                if !row_is_cleared(row, &clearance) {
                    continue;
                }
                row
            }
            std::collections::btree_map::Entry::Vacant(entry) => entry.insert(Row {
                object_type: patch.object_type.clone(),
                key: patch.key,
                version: 1,
                values: None,
                markings: BTreeMap::from([(String::new(), BTreeSet::new())]),
            }),
        };
        for (name, value) in patch.values {
            if name.is_empty() {
                continue;
            }
            let had_value = row.values.as_ref().is_some_and(|v| v.contains_key(&name));
            if !row.markings.contains_key(&name) {
                let key = (patch.object_type.clone(), name.clone());
                if had_value || !defs.types.contains_key(&key) {
                    continue;
                }
                let declared = defs.properties.get(&key).map_or_else(BTreeSet::new, |ids| {
                    ids.iter().map(|marking| marking.0.clone()).collect()
                });
                row.markings.insert(name.clone(), declared);
            }
            row.values
                .get_or_insert_with(BTreeMap::new)
                .insert(name, value);
        }
    }
}
