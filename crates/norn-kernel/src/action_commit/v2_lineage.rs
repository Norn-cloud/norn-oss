#![doc = " The reads a v2 commit fences and the write lineage it proves."]
#![doc = ""]
#![doc = " Every row and complete link set the decision read becomes a version"]
#![doc = " expectation of the commit's own compare-and-swap, so no read can go stale"]
#![doc = " between the snapshot and the write. The cleared summary then names, per"]
#![doc = " written property, the snapshot rows its value reads and the rows every"]
#![doc = " write inherits through the program counter, governing law reads and claim"]
#![doc = " liveness included: the host stamps exactly those markings, so a"]
#![doc = " declassified write never inherits the secret it lowered. Links follow the"]
#![doc = " program counter alone; the host labels them from it and their endpoints,"]
#![doc = " and clears none of them on the kernel's word."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelExpr};

use crate::cell_host::{CellCommit, FactExpectation, FactKey, FactVersion, LinkReadExpectation};
use crate::decision_commit::TypeCatalog;

use super::super::receipt::{ActionReferenceReads, ActionWriteLineage};
use super::super::types::ACTION_CALL_TYPE;
use super::Bound;
use super::rules::{LinkLog, Snapshot};

#[doc = " Fence every bound row and snapshot row the commit does not write, and"]
#[doc = " every complete link target set read from the host."]
pub(super) fn fence<E, C, I>(
    commit: &mut CellCommit<E, C, I>,
    (rows, _): &Snapshot,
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

#[doc = " The exact row properties `expr` reads in `rows`, grouped by row version."]
#[doc = " An occurrence read names no property: every fenced row's occurrence"]
#[doc = " markings already label the whole commit."]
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

#[doc = " The lineage proof of `commit`: each `summary` write's own operands at"]
#[doc = " `targets` (one per write, in order) and the operands every write"]
#[doc = " inherits: `write_set_pc` and every implicit read. `None`, and so"]
#[doc = " whole-commit lineage, when they disagree."]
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
    let inherited = LabelExpr::Join {
        parts: std::iter::once(summary.write_set_pc.clone())
            .chain(summary.implicit_reads.iter().map(|read| read.label.clone()))
            .collect(),
    };
    let counter = operands(&inherited, rows);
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
    })
}
