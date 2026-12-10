use super::exact::at_least;
use super::profiler::{ColumnProfile, Kind, TableProfile};
use super::{singular, snake};
use serde::Serialize;
use std::collections::BTreeSet;

const REF_SUFFIXES: [&str; 7] = ["_id", "_code", "_key", "_ref", "_no", "_number", "_uuid"];
const MAX_ORPHAN_IDS: usize = 16;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinkDraft {
    pub dataset: String,
    pub column: String,
    pub target: String,
    pub target_column: String,
    pub member: String,
    pub confidence: &'static str,
    pub cardinality: &'static str,
    pub declared: bool,
    pub link_cardinality: &'static str,
    pub matched_rows: u32,
    pub orphan_rows: u32,
    pub sample_orphan_values: Vec<String>,
    #[serde(skip)]
    pub orphan_row_ids: Vec<String>,
    #[serde(skip)]
    pub source: (usize, usize),
    #[serde(skip)]
    pub target_index: usize,
}

pub(super) fn base_name(native: &str) -> &str {
    REF_SUFFIXES
        .iter()
        .find_map(|suffix| native.strip_suffix(suffix))
        .filter(|base| !base.is_empty())
        .unwrap_or(native)
}

fn name_matches(column: &ColumnProfile, target: &TableProfile, key: &ColumnProfile) -> bool {
    let native = snake(&column.name);
    let base = base_name(&native);
    let entity = target.snake_entity();
    let dataset = snake(&target.dataset);
    base == entity
        || base == dataset
        || singular(base) == entity
        || base.ends_with(&format!("_{entity}"))
        || (native != "id" && native == snake(&key.name))
}

fn reference_shaped(column: &ColumnProfile) -> bool {
    let native = snake(&column.name);
    native != base_name(&native)
        || (column.kind == Kind::Text
            && column
                .values
                .iter()
                .flatten()
                .any(|value| value.parse::<i128>().is_err()))
}

struct Candidate<'a> {
    table: usize,
    column: usize,
    values: BTreeSet<&'a str>,
}

fn key_sets(tables: &[TableProfile]) -> Vec<Candidate<'_>> {
    let mut keys = Vec::new();
    for (table_index, table) in tables.iter().enumerate() {
        for (column_index, column) in table.columns.iter().enumerate() {
            if column.kind.keyish() && (column.unique || table.key_index == Some(column_index)) {
                keys.push(Candidate {
                    table: table_index,
                    column: column_index,
                    values: column.values.iter().flatten().map(String::as_str).collect(),
                });
            }
        }
    }
    keys
}

fn declared_target(
    source: &TableProfile,
    column: &ColumnProfile,
    target: &TableProfile,
    key: usize,
) -> bool {
    source.declared_refs.iter().any(|reference| {
        reference.column == column.name
            && reference.target.eq_ignore_ascii_case(&target.dataset)
            && reference.target_column.as_ref().map_or_else(
                || target.key_index == Some(key),
                |name| {
                    target
                        .columns
                        .get(key)
                        .is_some_and(|key| key.name.eq_ignore_ascii_case(name))
                },
            )
    })
}

fn measure(
    tables: &[TableProfile],
    (source_index, column_index): (usize, usize),
    candidate: &Candidate<'_>,
) -> Option<((bool, bool, u32, bool), LinkDraft)> {
    let source = tables.get(source_index)?;
    let column = source.columns.get(column_index)?;
    let target = tables.get(candidate.table)?;
    let key = target.columns.get(candidate.column)?;
    let declared = declared_target(source, column, target, candidate.column);
    let named = name_matches(column, target, key);
    if !declared && !named && !reference_shaped(column) {
        return None;
    }
    let (mut matched, mut total) = (0_u32, 0_u32);
    let mut orphans = BTreeSet::new();
    let mut orphan_row_ids = Vec::new();
    for row in 0..source.row_count {
        let Some(value) = column.value(row) else {
            continue;
        };
        total = total.saturating_add(1);
        if BTreeSet::contains(&candidate.values, value) {
            matched = matched.saturating_add(1);
        } else {
            orphans.insert(value.to_owned());
            if orphan_row_ids.len() < MAX_ORPHAN_IDS {
                orphan_row_ids.push(source.row_id(row));
            }
        }
    }
    if !declared && (matched < 2 || !at_least(matched, total, 80)) {
        return None;
    }
    let confidence = if declared || matched == total {
        "high"
    } else if at_least(matched, total, 90) {
        "medium"
    } else {
        "low"
    };
    let link = LinkDraft {
        dataset: source.dataset.clone(),
        column: column.name.clone(),
        target: target.dataset.clone(),
        target_column: key.name.clone(),
        member: String::new(),
        confidence,
        cardinality: if column.distinct_values == column.present_rows {
            "one_to_one"
        } else {
            "many_to_one"
        },
        declared,
        link_cardinality: if column.nullable() { "optional" } else { "one" },
        matched_rows: matched,
        orphan_rows: total.saturating_sub(matched),
        sample_orphan_values: orphans.into_iter().take(5).collect(),
        orphan_row_ids,
        source: (source_index, column_index),
        target_index: candidate.table,
    };
    let primary = target.key_index == Some(candidate.column);
    Some(((declared, named, matched, primary), link))
}

pub(super) fn discover(tables: &[TableProfile]) -> Vec<LinkDraft> {
    let keys = key_sets(tables);
    let mut links = Vec::new();
    for (source_index, source) in tables.iter().enumerate() {
        let declared: BTreeSet<&str> = source
            .declared_refs
            .iter()
            .map(|r| r.column.as_str())
            .collect();
        for (column_index, column) in source.columns.iter().enumerate() {
            if source.key_index == Some(column_index)
                || source
                    .lifecycle
                    .as_ref()
                    .is_some_and(|l| l.column == column.name)
                || !column.kind.keyish()
                || (column.present_rows == 0
                    && !BTreeSet::contains(&declared, column.name.as_str()))
            {
                continue;
            }
            let mut best: Option<((bool, bool, u32, bool), LinkDraft)> = None;
            for candidate in &keys {
                if (candidate.table, candidate.column) == (source_index, column_index) {
                    continue;
                }
                if let Some(found) = measure(tables, (source_index, column_index), candidate)
                    && best.as_ref().is_none_or(|(rank, _)| found.0 > *rank)
                {
                    best = Some(found);
                }
            }
            links.extend(best.map(|(_, link)| link));
        }
    }
    links
}

pub(super) fn assign_members(tables: &[TableProfile], links: &mut [LinkDraft]) {
    for (table_index, table) in tables.iter().enumerate() {
        let linked: BTreeSet<usize> = links
            .iter()
            .filter(|link| link.source.0 == table_index && link.confidence == "high")
            .map(|link| link.source.1)
            .collect();
        let mut used: BTreeSet<String> = table
            .columns
            .iter()
            .enumerate()
            .filter(|(index, _)| !BTreeSet::contains(&linked, index))
            .map(|(_, column)| column.property.clone())
            .collect();
        for link in links.iter_mut().filter(|link| link.source.0 == table_index) {
            let property = table
                .columns
                .get(link.source.1)
                .map_or_else(String::new, |column| column.property.clone());
            let base = base_name(&property);
            let base = if base == property || super::profiler::is_reserved(base) {
                format!("{base}_ref")
            } else {
                base.to_owned()
            };
            link.member = super::draft::unique(&base, "_", &mut used);
        }
    }
}
