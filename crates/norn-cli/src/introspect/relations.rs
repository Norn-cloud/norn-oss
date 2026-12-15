use super::exact::{self, at_least};
use super::profiler::{ColumnProfile, Kind, TableProfile, count};
use super::{singular, snake};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

const REF_SUFFIXES: [&str; 7] = ["_id", "_code", "_key", "_ref", "_no", "_number", "_uuid"];
const MAX_ORPHAN_IDS: usize = 16;
const TWIN_PREFIXES: [(&str, &str); 13] = [
    ("old_", "old"),
    ("new_", "new"),
    ("legacy_", "legacy"),
    ("prev_", "prev"),
    ("previous_", "prev"),
    ("bak_", "backup"),
    ("backup_", "backup"),
    ("archive_", "archive"),
    ("archived_", "archive"),
    ("tmp_", "tmp"),
    ("temp_", "tmp"),
    ("stg_", "staging"),
    ("staging_", "staging"),
];
const TWIN_SUFFIXES: [(&str, &str); 13] = [
    ("_old", "old"),
    ("_new", "new"),
    ("_legacy", "legacy"),
    ("_prev", "prev"),
    ("_previous", "prev"),
    ("_bak", "backup"),
    ("_backup", "backup"),
    ("_archive", "archive"),
    ("_archived", "archive"),
    ("_tmp", "tmp"),
    ("_temp", "tmp"),
    ("_stg", "staging"),
    ("_staging", "staging"),
];
const JUNCTION_METADATA_TOKENS: [&str; 34] = [
    "created",
    "updated",
    "modified",
    "deleted",
    "assigned",
    "granted",
    "linked",
    "at",
    "on",
    "by",
    "timestamp",
    "ts",
    "date",
    "time",
    "seq",
    "sequence",
    "position",
    "pos",
    "order",
    "sort",
    "rank",
    "role",
    "type",
    "kind",
    "status",
    "active",
    "enabled",
    "primary",
    "default",
    "weight",
    "note",
    "notes",
    "metadata",
    "meta",
];

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FkEvidence {
    pub method: &'static str,
    pub containment_pct: f64,
    pub max_fanout: u32,
    pub p95_fanout: u32,
    pub coincidence_checked: bool,
    pub orphan_rows: u32,
    pub truncated_sample: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LinkDraft {
    pub dataset: String,
    pub column: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    pub target: String,
    pub target_column: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub target_columns: Vec<String>,
    pub member: String,
    pub confidence: &'static str,
    pub cardinality: &'static str,
    pub declared: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub composite: bool,
    pub link_cardinality: &'static str,
    pub matched_rows: u32,
    pub orphan_rows: u32,
    pub sample_orphan_values: Vec<String>,
    pub evidence: FkEvidence,
    #[serde(skip)]
    pub orphan_row_ids: Vec<String>,
    #[serde(skip)]
    pub source: (usize, usize),
    #[serde(skip)]
    pub source_columns: Vec<usize>,
    #[serde(skip)]
    pub target_index: usize,
}

impl LinkDraft {
    pub(super) fn is_composite(&self) -> bool {
        self.composite || self.source_columns.len() > 1
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct JunctionTableDraft {
    pub dataset: String,
    pub entity: String,
    pub foreign_key_columns: Vec<String>,
    pub targets: Vec<String>,
    pub metadata_columns: Vec<String>,
    pub max_fanout: u32,
    pub p95_fanout: u32,
}

pub(super) fn base_name(native: &str) -> &str {
    REF_SUFFIXES
        .iter()
        .find_map(|suffix| native.strip_suffix(suffix))
        .filter(|base| !base.is_empty())
        .unwrap_or(native)
}

fn is_version_tag(segment: &str) -> bool {
    segment
        .strip_prefix('v')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

fn table_family(dataset: &str) -> (String, Option<String>) {
    let raw = snake(dataset);
    for (prefix, tag) in TWIN_PREFIXES {
        if let Some(rest) = raw.strip_prefix(prefix)
            && !rest.is_empty()
        {
            return (rest.to_owned(), Some(tag.to_owned()));
        }
    }
    if let Some((head, rest)) = raw.split_once('_')
        && is_version_tag(head)
        && !rest.is_empty()
    {
        return (rest.to_owned(), Some(head.to_owned()));
    }
    for (suffix, tag) in TWIN_SUFFIXES {
        if let Some(rest) = raw.strip_suffix(suffix)
            && !rest.is_empty()
        {
            return (rest.to_owned(), Some(tag.to_owned()));
        }
    }
    if let Some((rest, tail)) = raw.rsplit_once('_')
        && is_version_tag(tail)
        && !rest.is_empty()
    {
        return (rest.to_owned(), Some(tail.to_owned()));
    }
    (raw, None)
}

fn is_non_live_twin_tag(tag: &str) -> bool {
    matches!(
        tag,
        "old" | "legacy" | "prev" | "backup" | "archive" | "tmp" | "staging"
    )
}

fn twins_isolated(source: &TableProfile, target: &TableProfile) -> bool {
    let (src_base, src_tag) = table_family(&source.dataset);
    let (tgt_base, tgt_tag) = table_family(&target.dataset);
    if singular(&src_base) == singular(&tgt_base) && src_tag != tgt_tag {
        return true;
    }
    match (src_tag.as_deref(), tgt_tag.as_deref()) {
        (Some(a), Some(b)) => a != b,
        (None, Some(b)) => is_non_live_twin_tag(b),
        (Some(_) | None, None) => false,
    }
}

fn same_generation(source: &TableProfile, target: &TableProfile) -> bool {
    table_family(&source.dataset).1 == table_family(&target.dataset).1
}

fn name_matches(column: &ColumnProfile, target: &TableProfile, key: &ColumnProfile) -> bool {
    let native = snake(&column.name);
    let base = base_name(&native);
    let entity = target.snake_entity();
    let dataset = snake(&target.dataset);
    let (family_base, _) = table_family(&target.dataset);
    let family_singular = singular(&family_base);
    base == entity
        || base == dataset
        || base == family_base
        || singular(base) == entity
        || singular(base) == family_singular
        || base.ends_with(&format!("_{entity}"))
        || base.ends_with(&format!("_{family_singular}"))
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

fn is_dense_sequential_ints(values: impl Iterator<Item = i128>) -> bool {
    let distinct: BTreeSet<i128> = values.collect();
    if distinct.len() < 2 {
        return false;
    }
    let (Some(&min), Some(&max)) = (distinct.first(), distinct.last()) else {
        return false;
    };
    if !(0..=10).contains(&min) || max < min {
        return false;
    }
    let Some(span) = max.checked_sub(min).and_then(|d| d.checked_add(1)) else {
        return false;
    };
    let Ok(distinct_count) = i128::try_from(distinct.len()) else {
        return false;
    };
    distinct_count
        .checked_mul(100)
        .zip(span.checked_mul(80))
        .is_some_and(|(lhs, rhs)| lhs >= rhs)
}

fn is_dense_sequential_int_key(column: &ColumnProfile) -> bool {
    let mut ints = Vec::new();
    for value in column.values.iter().flatten() {
        let Some(parsed) = exact::parse_int(value) else {
            return false;
        };
        ints.push(parsed);
    }
    is_dense_sequential_ints(ints.into_iter())
}

fn fanout_stats(counts: impl IntoIterator<Item = u32>) -> (u32, u32) {
    let mut fanouts: Vec<u32> = counts.into_iter().collect();
    if fanouts.is_empty() {
        return (0, 0);
    }
    fanouts.sort_unstable();
    let max_fanout = fanouts.last().copied().unwrap_or(0);
    let n = fanouts.len();
    let p95_idx = n
        .saturating_mul(95)
        .div_ceil(100)
        .saturating_sub(1)
        .min(n.saturating_sub(1));
    let p95_fanout = fanouts.get(p95_idx).copied().unwrap_or(0);
    (max_fanout, p95_fanout)
}

fn containment_pct(matched: u32, total: u32) -> f64 {
    if total == 0 {
        0.0
    } else {
        (f64::from(matched) * 100.0) / f64::from(total)
    }
}

struct Candidate<'a> {
    table: usize,
    column: usize,
    values: BTreeSet<&'a str>,
    dense_int: bool,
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
                    dense_int: is_dense_sequential_int_key(column),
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
        if reference.columns.len() != 1 {
            return false;
        }
        let Some(local_col) = reference.columns.first() else {
            return false;
        };
        let target_col = reference.target_columns.first().and_then(Option::as_deref);
        local_col == &column.name
            && reference.target.eq_ignore_ascii_case(&target.dataset)
            && target_col.map_or_else(
                || target.key_index == Some(key),
                |name| {
                    target
                        .columns
                        .get(key)
                        .is_some_and(|col| col.name.eq_ignore_ascii_case(name))
                },
            )
    })
}

fn fails_dense_coincidence_guard(
    candidate: &Candidate<'_>,
    matched_values: &BTreeMap<&str, u32>,
) -> bool {
    if !candidate.dense_int {
        return false;
    }
    let matched_ints: Vec<i128> = matched_values
        .keys()
        .filter_map(|v| exact::parse_int(v))
        .collect();
    if matched_ints.len() != matched_values.len() {
        return false;
    }
    let distinct_matched = count(matched_ints.len());
    let target_distinct = count(candidate.values.len());
    let max_matched = matched_ints.iter().copied().max().unwrap_or(0);
    let source_dense_prefix = is_dense_sequential_ints(matched_ints.into_iter());
    distinct_matched < 10
        || max_matched <= 20
        || !at_least(distinct_matched, target_distinct, 50)
        || source_dense_prefix
}

type CandidateRank = (bool, bool, bool, u32, bool);

struct SingleScan<'a> {
    matched: u32,
    total: u32,
    orphans: BTreeSet<String>,
    orphan_row_ids: Vec<String>,
    fanout_counts: BTreeMap<&'a str, u32>,
}

fn scan_single_column<'a>(
    source: &TableProfile,
    column: &'a ColumnProfile,
    target_values: &BTreeSet<&str>,
) -> SingleScan<'a> {
    let (mut matched, mut total) = (0_u32, 0_u32);
    let mut orphans = BTreeSet::new();
    let mut orphan_row_ids = Vec::new();
    let mut fanout_counts: BTreeMap<&'a str, u32> = BTreeMap::new();
    for row in 0..source.row_count {
        let Some(value) = column.value(row) else {
            continue;
        };
        total = total.saturating_add(1);
        if BTreeSet::contains(target_values, value) {
            matched = matched.saturating_add(1);
            let entry = fanout_counts.entry(value).or_insert(0);
            *entry = entry.saturating_add(1);
        } else {
            orphans.insert(value.to_owned());
            if orphan_row_ids.len() < MAX_ORPHAN_IDS {
                orphan_row_ids.push(source.row_id(row));
            }
        }
    }
    SingleScan {
        matched,
        total,
        orphans,
        orphan_row_ids,
        fanout_counts,
    }
}

fn measure(
    tables: &[TableProfile],
    (source_index, column_index): (usize, usize),
    candidate: &Candidate<'_>,
) -> Option<(CandidateRank, LinkDraft)> {
    let source = tables.get(source_index)?;
    let column = source.columns.get(column_index)?;
    let target = tables.get(candidate.table)?;
    let key = target.columns.get(candidate.column)?;
    let declared = declared_target(source, column, target, candidate.column);
    if !declared && twins_isolated(source, target) {
        return None;
    }
    let named = name_matches(column, target, key);
    if !declared && !named && !reference_shaped(column) {
        return None;
    }
    let scan = scan_single_column(source, column, &candidate.values);
    if !declared && (scan.matched < 2 || !at_least(scan.matched, scan.total, 80)) {
        return None;
    }
    if !declared && !named && fails_dense_coincidence_guard(candidate, &scan.fanout_counts) {
        return None;
    }
    let (max_fanout, p95_fanout) = fanout_stats(scan.fanout_counts.values().copied());
    let orphan_rows = scan.total.saturating_sub(scan.matched);
    let confidence = if declared || scan.matched == scan.total {
        "high"
    } else if at_least(scan.matched, scan.total, 90) {
        "medium"
    } else {
        "low"
    };
    let method = if declared {
        "declared"
    } else if named {
        "name_and_value"
    } else {
        "value_containment"
    };
    let link = LinkDraft {
        dataset: source.dataset.clone(),
        column: column.name.clone(),
        columns: vec![column.name.clone()],
        target: target.dataset.clone(),
        target_column: key.name.clone(),
        target_columns: vec![key.name.clone()],
        member: String::new(),
        confidence,
        cardinality: if column.distinct_values == column.present_rows {
            "one_to_one"
        } else {
            "many_to_one"
        },
        declared,
        composite: false,
        link_cardinality: if column.nullable() { "optional" } else { "one" },
        matched_rows: scan.matched,
        orphan_rows,
        sample_orphan_values: scan.orphans.into_iter().take(5).collect(),
        evidence: FkEvidence {
            method,
            containment_pct: containment_pct(scan.matched, scan.total),
            max_fanout,
            p95_fanout,
            coincidence_checked: !declared,
            orphan_rows,
            truncated_sample: source.truncated || target.truncated,
        },
        orphan_row_ids: scan.orphan_row_ids,
        source: (source_index, column_index),
        source_columns: vec![column_index],
        target_index: candidate.table,
    };
    let primary = target.key_index == Some(candidate.column);
    let rank: CandidateRank = (
        declared,
        named,
        same_generation(source, target),
        scan.matched,
        primary,
    );
    Some((rank, link))
}

struct CompositeScan {
    matched: u32,
    total: u32,
    has_null: bool,
    max_fanout: u32,
    p95_fanout: u32,
    sample_orphan_values: Vec<String>,
    orphan_row_ids: Vec<String>,
}

fn scan_composite_rows(
    source: &TableProfile,
    source_cols: &[usize],
    target: &TableProfile,
    target_cols: &[usize],
) -> CompositeScan {
    let target_tuples: BTreeSet<Vec<&str>> = (0..target.row_count)
        .filter_map(|row| {
            target_cols
                .iter()
                .map(|&idx| target.columns.get(idx)?.value(row))
                .collect::<Option<Vec<&str>>>()
        })
        .collect();
    let (mut matched, mut total) = (0_u32, 0_u32);
    let mut has_null = false;
    let mut orphans = BTreeSet::new();
    let mut orphan_row_ids = Vec::new();
    let mut fanout_counts: BTreeMap<Vec<&str>, u32> = BTreeMap::new();
    for row in 0..source.row_count {
        let maybe_tuple: Option<Vec<&str>> = source_cols
            .iter()
            .map(|&idx| source.columns.get(idx)?.value(row))
            .collect();
        let Some(tuple) = maybe_tuple else {
            has_null = true;
            continue;
        };
        total = total.saturating_add(1);
        if target_tuples.contains(&tuple) {
            matched = matched.saturating_add(1);
            let entry = fanout_counts.entry(tuple).or_insert(0);
            *entry = entry.saturating_add(1);
        } else {
            orphans.insert(tuple.join("|"));
            if orphan_row_ids.len() < MAX_ORPHAN_IDS {
                orphan_row_ids.push(source.row_id(row));
            }
        }
    }
    let (max_fanout, p95_fanout) = fanout_stats(fanout_counts.values().copied());
    CompositeScan {
        matched,
        total,
        has_null,
        max_fanout,
        p95_fanout,
        sample_orphan_values: orphans.into_iter().take(5).collect(),
        orphan_row_ids,
    }
}

type CompositeDeclaredLink = (LinkDraft, Vec<(usize, usize, usize)>);

fn measure_composite_declared(
    tables: &[TableProfile],
    source_index: usize,
    reference: &super::sample::DeclaredRef,
) -> Option<CompositeDeclaredLink> {
    let source = tables.get(source_index)?;
    let (target_index, target) = tables
        .iter()
        .enumerate()
        .find(|(_, table)| reference.target.eq_ignore_ascii_case(&table.dataset))?;
    let source_cols: Vec<usize> = reference
        .columns
        .iter()
        .map(|name| source.column(name))
        .collect::<Option<Vec<_>>>()?;
    let target_cols: Vec<usize> = reference
        .target_columns
        .iter()
        .enumerate()
        .map(|(pos, maybe_name)| {
            let resolved_name = maybe_name
                .as_deref()
                .or_else(|| target.primary_key.get(pos).map(String::as_str))?;
            target
                .columns
                .iter()
                .position(|col| col.name.eq_ignore_ascii_case(resolved_name))
        })
        .collect::<Option<Vec<_>>>()?;
    if source_cols.len() != target_cols.len() {
        return None;
    }
    let scan = scan_composite_rows(source, &source_cols, target, &target_cols);
    let orphan_rows = scan.total.saturating_sub(scan.matched);
    let col_names: Vec<String> = source_cols
        .iter()
        .filter_map(|&idx| source.columns.get(idx).map(|c| c.name.clone()))
        .collect();
    let target_col_names: Vec<String> = target_cols
        .iter()
        .filter_map(|&idx| target.columns.get(idx).map(|c| c.name.clone()))
        .collect();
    let first_col = source_cols.first().copied().unwrap_or(0);
    let marks = source_cols
        .iter()
        .map(|&col_idx| (source_index, col_idx, target_index))
        .collect();
    let link = LinkDraft {
        dataset: source.dataset.clone(),
        column: col_names.join(","),
        columns: col_names,
        target: target.dataset.clone(),
        target_column: target_col_names.join(","),
        target_columns: target_col_names,
        member: String::new(),
        confidence: "high",
        cardinality: if scan.matched > 0 && scan.max_fanout <= 1 {
            "one_to_one"
        } else {
            "many_to_one"
        },
        declared: true,
        composite: true,
        link_cardinality: if scan.has_null { "optional" } else { "one" },
        matched_rows: scan.matched,
        orphan_rows,
        sample_orphan_values: scan.sample_orphan_values,
        evidence: FkEvidence {
            method: "declared_composite",
            containment_pct: containment_pct(scan.matched, scan.total),
            max_fanout: scan.max_fanout,
            p95_fanout: scan.p95_fanout,
            coincidence_checked: false,
            orphan_rows,
            truncated_sample: source.truncated || target.truncated,
        },
        orphan_row_ids: scan.orphan_row_ids,
        source: (source_index, first_col),
        source_columns: source_cols,
        target_index,
    };
    Some((link, marks))
}

fn discover_composite_declared(
    tables: &[TableProfile],
) -> (Vec<LinkDraft>, BTreeSet<(usize, usize, usize)>) {
    let mut links = Vec::new();
    let mut covered = BTreeSet::new();
    for (source_index, source) in tables.iter().enumerate() {
        for reference in source
            .declared_refs
            .iter()
            .filter(|reference| reference.columns.len() > 1)
        {
            if let Some((link, marks)) = measure_composite_declared(tables, source_index, reference)
            {
                covered.extend(marks);
                links.push(link);
            }
        }
    }
    (links, covered)
}

pub(super) fn discover(tables: &[TableProfile]) -> Vec<LinkDraft> {
    let keys = key_sets(tables);
    let (mut links, composite_covered) = discover_composite_declared(tables);
    for (source_index, source) in tables.iter().enumerate() {
        let declared_single: BTreeSet<&str> = source
            .declared_refs
            .iter()
            .filter(|r| r.columns.len() == 1)
            .filter_map(|r| r.columns.first().map(String::as_str))
            .collect();
        for (column_index, column) in source.columns.iter().enumerate() {
            if source.key_index == Some(column_index)
                || source
                    .lifecycle
                    .as_ref()
                    .is_some_and(|l| l.column == column.name)
                || !column.kind.keyish()
                || (column.present_rows == 0
                    && !BTreeSet::contains(&declared_single, column.name.as_str()))
            {
                continue;
            }
            let mut best: Option<(CandidateRank, LinkDraft)> = None;
            for candidate in &keys {
                if (candidate.table, candidate.column) == (source_index, column_index) {
                    continue;
                }
                if !BTreeSet::contains(&declared_single, column.name.as_str())
                    && composite_covered.contains(&(source_index, column_index, candidate.table))
                {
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

fn is_junction_metadata(column: &ColumnProfile) -> bool {
    matches!(column.kind, Kind::Date | Kind::Instant | Kind::Bool)
        || column.has_token(|token| JUNCTION_METADATA_TOKENS.contains(&token))
}

pub(super) fn detect_junctions(
    tables: &[TableProfile],
    links: &[LinkDraft],
) -> Vec<JunctionTableDraft> {
    let mut junctions = Vec::new();
    for (table_index, table) in tables.iter().enumerate() {
        let outgoing: Vec<&LinkDraft> = links
            .iter()
            .filter(|link| {
                link.source.0 == table_index && (link.declared || link.confidence == "high")
            })
            .collect();
        if outgoing.len() < 2 {
            continue;
        }
        let fk_indices: BTreeSet<usize> = outgoing
            .iter()
            .flat_map(|link| link.source_columns.iter().copied())
            .collect();
        if fk_indices.len() < 2 {
            continue;
        }
        let mut metadata_columns = Vec::new();
        let mut has_non_metadata_payload = false;
        for (col_idx, column) in table.columns.iter().enumerate() {
            if fk_indices.contains(&col_idx) || table.key_index == Some(col_idx) {
                continue;
            }
            if is_junction_metadata(column) {
                metadata_columns.push(column.name.clone());
            } else {
                has_non_metadata_payload = true;
                break;
            }
        }
        if has_non_metadata_payload {
            continue;
        }
        let foreign_key_columns: Vec<String> = fk_indices
            .iter()
            .filter_map(|&idx| table.columns.get(idx).map(|c| c.name.clone()))
            .collect();
        let targets: Vec<String> = outgoing
            .iter()
            .map(|link| link.target.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let max_fanout = outgoing
            .iter()
            .map(|link| link.evidence.max_fanout)
            .max()
            .unwrap_or(0);
        let p95_fanout = outgoing
            .iter()
            .map(|link| link.evidence.p95_fanout)
            .max()
            .unwrap_or(0);
        junctions.push(JunctionTableDraft {
            dataset: table.dataset.clone(),
            entity: table.entity.clone(),
            foreign_key_columns,
            targets,
            metadata_columns,
            max_fanout,
            p95_fanout,
        });
    }
    junctions
}

pub(super) fn assign_members(tables: &[TableProfile], links: &mut [LinkDraft]) {
    assign_members_with(tables, links, |link| link.confidence == "high");
}

pub(super) fn assign_members_with(
    tables: &[TableProfile],
    links: &mut [LinkDraft],
    is_active: impl Fn(&LinkDraft) -> bool,
) {
    for (table_index, table) in tables.iter().enumerate() {
        let linked: BTreeSet<usize> = links
            .iter()
            .filter(|link| link.source.0 == table_index && is_active(link) && !link.is_composite())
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
            let base = if link.is_composite() {
                let target_base = tables
                    .get(link.target_index)
                    .map_or_else(|| snake(&link.target), TableProfile::snake_entity);
                if super::profiler::is_reserved(&target_base) {
                    format!("{target_base}_ref")
                } else {
                    target_base
                }
            } else {
                let property = table
                    .columns
                    .get(link.source.1)
                    .map_or_else(String::new, |column| column.property.clone());
                let stripped = base_name(&property);
                if stripped == property || super::profiler::is_reserved(stripped) {
                    format!("{stripped}_ref")
                } else {
                    stripped.to_owned()
                }
            };
            link.member = super::unique(&base, "_", &mut used);
        }
    }
}
