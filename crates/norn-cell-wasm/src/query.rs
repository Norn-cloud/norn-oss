use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::claims::ClaimRef;
use norn_ir::{ObjectTypeName, RuntimeObject, RuntimeValue};
use serde::{Deserialize, Serialize};

use crate::defs::Definitions;
use crate::snapshot::{Row, Snapshot};
use crate::values::{to_core, to_wire};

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
pub(crate) fn answer(defs: &Definitions, snapshot: &Snapshot, query: &Query) -> Answer {
    let clearance: BTreeSet<String> = snapshot
        .principal
        .clearance
        .iter()
        .map(|marking| marking.0.clone())
        .collect();
    let wanted = |key: &String| query.keys.as_ref().is_none_or(|keys| keys.contains(key));
    let mut rows: Vec<QueryRow> = snapshot
        .rows
        .iter()
        .filter(|row| row.object_type == query.object_type)
        .filter(|row| wanted(&row.key))
        .filter_map(|row| visible(defs, row, &clearance))
        .filter(|row| matches(row, &query.filter))
        .map(|row| narrowed(row, query.select.as_ref()))
        .collect();
    rows.sort_by(|a, b| a.key.as_str().cmp(b.key.as_str()));
    rows.truncate(query.limit.unwrap_or(usize::MAX));
    Answer {
        scope_key: snapshot.scope_key.clone(),
        version: snapshot.version,
        rows,
    }
}

fn narrowed(mut row: QueryRow, select: Option<&BTreeSet<String>>) -> QueryRow {
    if let Some(select) = select {
        row.values.retain(|name, _| select.contains(name));
    }
    row
}

fn matches(row: &QueryRow, filter: &RuntimeObject) -> bool {
    filter
        .iter()
        .all(|(name, want)| row.values.get(name).unwrap_or(&RuntimeValue::Null) == want)
}

fn visible(defs: &Definitions, row: &Row, clearance: &BTreeSet<String>) -> Option<QueryRow> {
    let cleared = |property: &str| {
        row.markings
            .get(property)
            .is_some_and(|marked| marked.is_subset(clearance))
    };
    let values = row.values.as_ref().filter(|_| cleared(""))?;
    let values = values
        .iter()
        .filter(|(name, _)| cleared(name.as_str()))
        .map(|(name, value)| {
            let shown = defs
                .types
                .get(&(row.object_type.clone(), name.clone()))
                .and_then(|ty| to_core(ty, value))
                .and_then(|core| to_wire(&core))
                .unwrap_or_else(|| value.clone());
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

#[must_use]
pub(crate) fn overlaid(defs: &Definitions, snapshot: &Snapshot, overlay: Overlay) -> Snapshot {
    let mut fork = snapshot.clone();
    let mut at: BTreeMap<(ObjectTypeName, String), usize> = fork
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| ((row.object_type.clone(), row.key.clone()), index))
        .collect();
    for patch in overlay.rows {
        let declared = |property: &str| -> BTreeSet<String> {
            defs.properties
                .get(&(patch.object_type.clone(), property.to_owned()))
                .map(|ids| ids.iter().map(|marking| marking.0.clone()).collect())
                .unwrap_or_default()
        };
        let id = (patch.object_type.clone(), patch.key.clone());
        let index = *at.entry(id).or_insert_with(|| {
            fork.rows.push(Row {
                object_type: patch.object_type.clone(),
                key: patch.key.clone(),
                version: 1,
                values: None,
                markings: BTreeMap::from([(String::new(), BTreeSet::new())]),
            });
            fork.rows.len().saturating_sub(1)
        });
        let Some(row) = fork.rows.get_mut(index) else {
            continue;
        };
        for (name, value) in patch.values {
            row.markings
                .entry(name.clone())
                .or_insert_with(|| declared(&name));
            row.values
                .get_or_insert_with(BTreeMap::new)
                .insert(name, value);
        }
    }
    fork.merge(Vec::new(), overlay.consumed, overlay.now_ms);
    fork
}
