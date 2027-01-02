use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::row_projection::matches_filter;
use norn_checker::ifc::v2::row_projection_core::{RowField, project_row};
use norn_ir::v2::claims::ClaimRef;
use norn_ir::v2::label::LabelSet;
use norn_ir::{MarkingId, ObjectTypeName, RuntimeObject};
use norn_kernel::FactKey;
use serde::{Deserialize, Serialize};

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
    clearance: &[MarkingId],
    scope_key: &str,
    version: u64,
    query: &Query,
) -> Answer {
    let Ok(clearance_label) = defs.catalog.reading_label(clearance) else {
        return Answer {
            scope_key: scope_key.to_owned(),
            version,
            rows: Vec::new(),
        };
    };
    let limit = query.limit.unwrap_or(usize::MAX);
    let mut rows = Vec::new();
    let mut push = |row: &Row| {
        if rows.len() >= limit {
            return false;
        }
        if let Some(mut shown) = visible(defs, row, &clearance_label)
            && matches_filter(&query.filter, |name| shown.values.get(name))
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
            if let Some(row) = host.get(&lookup)
                && !push(row)
            {
                break;
            }
        }
    } else {
        host.for_each_of_type(&query.object_type, push);
    }
    Answer {
        scope_key: scope_key.to_owned(),
        version,
        rows,
    }
}

fn markings_flow<I>(catalog: &LabelCatalog, markings: I, clearance: &LabelSet) -> bool
where
    I: IntoIterator<Item = MarkingId>,
{
    let ids: Vec<MarkingId> = markings.into_iter().collect();
    catalog
        .reading_label(&ids)
        .is_ok_and(|required| catalog.flows_to(&required, clearance))
}

fn visible(defs: &Definitions, row: &Row, clearance: &LabelSet) -> Option<QueryRow> {
    let values = row
        .values
        .as_ref()
        .filter(|_| row_is_cleared(defs, row, clearance))?;
    let declared_by_field: Vec<Vec<MarkingId>> = values
        .keys()
        .map(|name| defs.field_markings(&row.object_type, name))
        .collect();
    let fields: Vec<_> = values
        .iter()
        .zip(&declared_by_field)
        .map(|((name, value), declared)| RowField {
            key: name,
            value,
            markings: row.markings.get(name).map(|marked| {
                let marked = marked.iter().map(String::as_str);
                marked
                    .chain(declared.iter().map(MarkingId::as_str))
                    .collect()
            }),
        })
        .collect();
    let permits = |id: &&str| {
        let marking = MarkingId((*id).to_owned());
        markings_flow(&defs.catalog, [marking], clearance)
    };
    let values = project_row(&fields, permits)
        .into_iter()
        .map(|(name, value)| {
            let shown = defs
                .field_type(&row.object_type, name)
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

fn row_is_cleared(defs: &Definitions, row: &Row, clearance: &LabelSet) -> bool {
    let declared = defs.object_markings(&row.object_type);
    markings_flow(&defs.catalog, declared, clearance)
        && row.markings.get("").is_some_and(|marked| {
            markings_flow(
                &defs.catalog,
                marked.iter().cloned().map(MarkingId),
                clearance,
            )
        })
}

pub(crate) fn apply_overlay(
    defs: &Definitions,
    clearance: &[MarkingId],
    host: &mut SnapshotHost,
    patches: Vec<Patch>,
) {
    let Ok(clearance_label) = defs.catalog.reading_label(clearance) else {
        return;
    };
    for patch in patches {
        let declared_object = defs.object_markings(&patch.object_type);
        if !markings_flow(&defs.catalog, declared_object.clone(), &clearance_label) {
            continue;
        }
        let fact_key = FactKey {
            object_type: patch.object_type.clone(),
            key: patch.key.clone(),
        };
        let patch_type = patch.object_type.clone();
        let patch_key = patch.key;
        let object_marks: BTreeSet<String> = declared_object
            .into_iter()
            .map(|marking| marking.0)
            .collect();
        let Some(row) = host.entry_mut_cow(
            fact_key,
            |existing| row_is_cleared(defs, existing, &clearance_label),
            || Row {
                object_type: patch_type.clone(),
                key: patch_key,
                version: 1,
                values: None,
                markings: BTreeMap::from([(String::new(), object_marks)]),
            },
        ) else {
            continue;
        };
        for (name, value) in patch.values {
            if name.is_empty() {
                continue;
            }
            let declared_ids = defs.field_markings(&patch.object_type, &name);
            if !markings_flow(
                &defs.catalog,
                declared_ids.iter().cloned(),
                &clearance_label,
            ) {
                continue;
            }
            let had_value = row.values.as_ref().is_some_and(|v| v.contains_key(&name));
            if let Some(existing_markings) = row.markings.get_mut(&name) {
                if !markings_flow(
                    &defs.catalog,
                    existing_markings.iter().cloned().map(MarkingId),
                    &clearance_label,
                ) {
                    continue;
                }
                existing_markings.extend(declared_ids.into_iter().map(|marking| marking.0));
            } else {
                if had_value || defs.field_type(&patch.object_type, &name).is_none() {
                    continue;
                }
                let declared: BTreeSet<String> =
                    declared_ids.into_iter().map(|marking| marking.0).collect();
                row.markings.insert(name.clone(), declared);
            }
            row.values
                .get_or_insert_with(BTreeMap::new)
                .insert(name, value);
        }
    }
}
