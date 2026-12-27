use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelExpr};

use crate::cell_host::{CellCommit, FactExpectation, FactKey, FactVersion, LinkReadExpectation};
use crate::decision_commit::TypeCatalog;

use super::super::receipt::{ActionReferenceReads, ActionWriteLineage};
use super::super::types::ACTION_CALL_TYPE;
use super::super::v2_labels::Traced;
use super::Bound;
use super::rules::{LinkLog, Snapshot};

pub(super) fn fence<E, C, I>(
    commit: &mut CellCommit<E, C, I>,
    (rows, ..): &Snapshot,
    bound: &[Bound],
    log: &LinkLog,
) {
    let mut reads: BTreeMap<FactKey, FactVersion> = BTreeMap::new();
    for row in bound.iter().filter(|row| row.state.exists()) {
        reads.entry(row.key.clone()).or_insert(row.state.version);
    }
    for (key, version) in rows.values() {
        reads.entry(key.clone()).or_insert(*version);
    }
    for write in &commit.writes {
        reads.remove(&write.key);
    }
    let reads = reads
        .into_iter()
        .map(|(key, expected)| FactExpectation { key, expected })
        .collect();
    commit.reads = reads;
    commit.link_reads = log
        .borrow()
        .iter()
        .map(|((source, link), targets)| LinkReadExpectation {
            source: source.clone(),
            link: link.clone(),
            targets: targets.clone(),
        })
        .collect();
}

fn paths<'e>(expr: &'e LabelExpr, out: &mut Vec<&'e ReadPath>) {
    match expr {
        LabelExpr::RowMarkings { path } => out.push(path),
        LabelExpr::Join { parts } => parts.iter().for_each(|part| paths(part, out)),
        LabelExpr::Endorsed { label } => paths(label, out),
        LabelExpr::Static { .. } | LabelExpr::LinkMarkings { .. } => {}
    }
}

fn operands(
    expr: &LabelExpr,
    rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>,
) -> Vec<(FactExpectation, Vec<String>)> {
    let mut found = Vec::new();
    paths(expr, &mut found);
    let mut by_row: BTreeMap<(FactKey, FactVersion), BTreeSet<String>> = BTreeMap::new();
    for path in found
        .into_iter()
        .filter(|path| !path.property.as_str().is_empty())
    {
        if let Some((key, version)) = rows.get(path) {
            by_row
                .entry((key.clone(), *version))
                .or_default()
                .insert(path.property.as_str().to_owned());
        }
    }
    by_row
        .into_iter()
        .map(|((key, expected), properties)| {
            (
                FactExpectation { key, expected },
                properties.into_iter().collect(),
            )
        })
        .collect()
}

fn inherited(summary: &IfcSummary) -> LabelExpr {
    LabelExpr::Join {
        parts: std::iter::once(summary.write_set_pc.clone())
            .chain(summary.implicit_reads.iter().map(|read| read.label.clone()))
            .collect(),
    }
}

pub(super) fn beyond_empty(
    traced: &BTreeMap<ReadPath, Traced>,
    summary: &IfcSummary,
    every_field: bool,
) -> BTreeSet<String> {
    let inherited = inherited(summary);
    let mut deciding = Vec::new();
    paths(&inherited, &mut deciding);
    traced
        .iter()
        .filter(|(_, read)| read.empty.is_some())
        .flat_map(|(path, read)| {
            let field = deciding.contains(&path).then_some(&read.beyond.field);
            let every = every_field.then_some(&read.beyond.every);
            [Some(&read.beyond.record), field, every]
        })
        .flatten()
        .flatten()
        .cloned()
        .collect()
}

fn deciding(
    rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>,
    summary: &IfcSummary,
) -> Vec<(FactExpectation, Vec<String>)> {
    operands(&inherited(summary), rows)
}

pub(super) fn proof<E, C, I>(
    catalog: &TypeCatalog<'_>,
    commit: &CellCommit<E, C, I>,
    rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>,
    summary: &IfcSummary,
    targets: &[FactKey],
) -> Option<ActionReferenceReads> {
    if summary.writes.len() != targets.len() {
        return None;
    }
    let counter = deciding(rows, summary);
    let values = summary
        .writes
        .iter()
        .zip(targets)
        .map(|(write, target)| {
            (
                target.clone(),
                write.property.as_str().to_owned(),
                operands(&write.label, rows),
            )
        })
        .collect();
    let written = commit
        .writes
        .iter()
        .filter(|write| write.expected.0 != 0 && write.key.object_type.as_str() != ACTION_CALL_TYPE)
        .map(|write| FactExpectation {
            key: write.key.clone(),
            expected: write.expected,
        });
    let laws_digest = ActionReferenceReads::governing_laws_digest(
        catalog
            .law_artifacts
            .iter()
            .chain(catalog.setting_artifacts.iter()),
    )?;
    let lineage = ActionWriteLineage { counter, values };
    Some(ActionReferenceReads {
        reads: commit.reads.clone(),
        references: commit.reads.iter().cloned().chain(written).collect(),
        property_reads: lineage.counter.clone(),
        lineage: Some(lineage),
        writes: commit.writes.clone(),
        links: commit.links.clone(),
        link_reads: commit.link_reads.clone(),
        predicate_reads: commit.predicate_reads.clone(),
        event_count: commit.events.len(),
        effect_count: commit.effects.len(),
        laws_digest,
        cleared_link_markings: BTreeSet::new(),
        action_call_markings: BTreeSet::new(),
        result_sources: None,
    })
}
