use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveProperty;
use norn_checker::v2_ext::law_flow;
use norn_core::{Dec, Value};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IfcSummary, LabelExpr};
use norn_ir::v2::ty::CoreType;

use crate::cell_host::{CellCommit, FactExpectation, FactKey, FactVersion, LinkReadExpectation};
use crate::commit::{CanonicalKey, CommitModel};
use crate::decision_commit::TypeCatalog;

use super::super::receipt::{ActionReferenceReads, ActionWriteLineage};
use super::super::types::ACTION_CALL_TYPE;
use super::super::v2_labels::{Traced, WHOLE_ROW};
use super::Bound;
use super::rules::{LinkLog, Rule, Snapshot, V2Policy};

pub(super) fn fence<E, C, I>(
    commit: &mut CellCommit<E, C, I>,
    model: CommitModel<'_, '_>,
    (rows, ..): &Snapshot,
    bound: &[Bound],
    log: &LinkLog,
) {
    let written = commit.writes.iter();
    let written: BTreeSet<CanonicalKey> = written
        .map(|write| model.canonical_key(&write.key))
        .collect();
    let bound = bound.iter().filter(|row| row.state.exists());
    let bound = bound.map(|row| (&row.key, row.state.version));
    let read = rows.values().map(|(key, version)| (key, *version));
    let mut exact = BTreeMap::<CanonicalKey, (&FactKey, FactVersion)>::new();
    for (key, version) in bound.chain(read) {
        let canonical = model.canonical_key(key);
        if written.contains(&canonical) {
            continue;
        }
        let held = exact.entry(canonical).or_insert((key, version));
        let (named, known) = (&key.object_type, &held.0.object_type);
        if named != known && model.is_a(named, known) {
            *held = (key, version);
        }
    }
    let reads: BTreeMap<&FactKey, FactVersion> = exact.into_values().collect();
    let reads = reads
        .into_iter()
        .map(|(key, expected)| FactExpectation {
            key: key.clone(),
            expected,
        })
        .collect();
    commit.reads = reads;
    commit.link_reads = log
        .borrow()
        .iter()
        .map(|((source, link), targets)| LinkReadExpectation {
            source: source.clone(),
            link: link.clone(),
            held_by: None,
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
        .filter(|path| !matches!(path.property.as_str(), "" | WHOLE_ROW))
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

type Fields = BTreeMap<(FactKey, FactVersion), BTreeSet<String>>;
type Rows = BTreeMap<ReadPath, (FactKey, FactVersion)>;

#[derive(Default)]
pub(super) struct Deciding<'a> {
    pub(super) bound: &'a [Bound],
    pub(super) owned: Vec<&'a Bound>,
    pub(super) judged: &'a [(FactExpectation, Option<BTreeSet<String>>)],
    pub(super) open: Vec<(FactExpectation, Vec<String>)>,
}

fn every_field(
    catalog: &TypeCatalog<'_>,
    object_type: &norn_ir::ObjectTypeName,
) -> Option<BTreeSet<String>> {
    let object = catalog.effective_type(object_type)?;
    let named = object.properties.iter();
    Some(named.map(|field| field.id.as_str().to_owned()).collect())
}

fn only_narrower(
    catalog: &TypeCatalog<'_>,
    object_type: &norn_ir::ObjectTypeName,
    own: &BTreeSet<String>,
    named: Option<&BTreeSet<String>>,
) -> bool {
    if named.is_some_and(|named| named.is_subset(own)) {
        return false;
    }
    let family = catalog.storage_family(object_type);
    let mut narrower = family
        .iter()
        .filter(|kind| *kind != object_type && catalog.lineage(kind).contains(object_type));
    narrower.any(|kind| {
        every_field(catalog, kind).is_none_or(|fields| {
            let mut added = fields.difference(own);
            added.any(|field| named.is_none_or(|named| named.contains(field)))
        })
    })
}

struct Counted {
    fields: Vec<(FactExpectation, Vec<String>)>,
    whole: Vec<FactExpectation>,
}

fn deciding(
    catalog: &TypeCatalog<'_>,
    (rows, summary): (&Rows, &IfcSummary),
    (targets, compared): (&[FactKey], Vec<FactExpectation>),
    decided: &Deciding<'_>,
) -> Option<Counted> {
    let mut fields = Fields::new();
    let mut add = |found: Vec<(FactExpectation, Vec<String>)>| {
        for (read, properties) in found {
            let held = fields.entry((read.key, read.expected)).or_default();
            held.extend(properties);
        }
    };
    add(operands(&inherited(summary), rows));
    add(decided.open.clone());
    let rows_of = || decided.bound.iter().chain(decided.owned.iter().copied());
    let mut whole = compared;
    whole.retain(|read| rows_of().all(|row| row.key != read.key));
    for (read, named) in decided.judged {
        let mut found = every_field(catalog, &read.key.object_type)?;
        if only_narrower(catalog, &read.key.object_type, &found, named.as_ref()) {
            whole.push(read.clone());
        }
        found.retain(|field| named.as_ref().is_none_or(|named| named.contains(field)));
        if !found.is_empty() {
            add(vec![(read.clone(), found.into_iter().collect())]);
        }
    }
    for row in rows_of() {
        let mut found = row.state.decided();
        let every = every_field(catalog, &row.key.object_type)?;
        let named: BTreeSet<_> = found.stored.union(&found.settled).cloned().collect();
        let named = (!found.every).then_some(&named);
        if row.state.exists() && only_narrower(catalog, &row.key.object_type, &every, named) {
            whole.push(FactExpectation {
                key: row.key.clone(),
                expected: row.state.version,
            });
        }
        if found.every {
            found.settled.extend(every.iter().cloned());
            found.stored.extend(every.iter().cloned());
        }
        for property in found.settled {
            let mut written = false;
            for (write, target) in summary.writes.iter().zip(targets) {
                if *target == row.key && write.property.as_str() == property {
                    written = true;
                    add(operands(&write.label, rows));
                }
            }
            if !written {
                found.stored.insert(property);
            }
        }
        found.stored.retain(|property| every.contains(property));
        if row.state.exists() && !found.stored.is_empty() {
            let read = FactExpectation {
                key: row.key.clone(),
                expected: row.state.version,
            };
            add(vec![(read, found.stored.into_iter().collect())]);
        }
    }
    let reads = fields.into_iter().map(|((key, expected), properties)| {
        let read = FactExpectation { key, expected };
        (read, properties.into_iter().collect())
    });
    Some(Counted {
        fields: reads.collect(),
        whole,
    })
}

fn at_most(one: &str, other: &str) -> bool {
    let (Some(one), Some(other)) = (Dec::parse(one), Dec::parse(other)) else {
        return false;
    };
    let order = Value::Dec(one).compare(&Value::Dec(other));
    matches!(order, Some(Ordering::Less | Ordering::Equal))
}

fn keeps_form(field: &EffectiveProperty, form: &CoreType) -> bool {
    let present = if let CoreType::Option { inner } = form {
        &**inner
    } else {
        form
    };
    let limits = if let CoreType::Int(range) = present {
        Some((range.lo.to_string(), range.hi.to_string()))
    } else if let CoreType::Decimal(range) = present {
        Some((range.lo.0.clone(), range.hi.0.clone()))
    } else {
        None
    };
    field.named_type.is_none()
        && field.constraints.iter().all(|stated| {
            let (min, max) = (stated.min.as_ref(), stated.max.as_ref());
            let ranged = min.is_none() && max.is_none()
                || limits.as_ref().is_some_and(|(lo, hi)| {
                    min.is_none_or(|min| at_most(min.as_str(), lo))
                        && max.is_none_or(|max| at_most(hi, max.as_str()))
                });
            ranged
                && stated.min_length.is_none()
                && stated.max_length.is_none()
                && stated.pattern.is_none()
        })
}

pub(super) fn open_forms<'w>(
    (catalog, policy): (&TypeCatalog<'_>, &V2Policy),
    rows: &Rows,
    named: &BTreeMap<&str, &Bound>,
    writes: impl Iterator<Item = (&'w str, &'w str, &'w Rule)>,
) -> Vec<(FactExpectation, Vec<String>)> {
    let mut read = Vec::new();
    for (binding, property, rule) in writes {
        let Some(row) = named.get(binding) else {
            continue;
        };
        let object_type = &row.key.object_type;
        let field = catalog
            .effective_type(object_type)
            .and_then(|object| object.property(property));
        let form = policy.field_type(object_type, property);
        let kept = form.is_some_and(|form| law_flow::ty_covers(form, &rule.output))
            && field.is_some_and(|field| keeps_form(field, &rule.output));
        if !kept {
            row.state.settles(property);
        }
        for (path, form) in &rule.reads {
            let (Some(form), Some((key, version))) = (form, rows.get(path)) else {
                continue;
            };
            let property = path.property.as_str();
            let held = policy.field_type(&key.object_type, property);
            if held.is_none_or(|held| !law_flow::ty_covers(form, held)) {
                let source = FactExpectation {
                    key: key.clone(),
                    expected: *version,
                };
                read.push((source, vec![property.to_owned()]));
            }
        }
    }
    read
}

pub(super) fn note_computed(
    catalog: &TypeCatalog<'_>,
    policy: &V2Policy,
    row: &Bound,
    written: &BTreeSet<&str>,
) {
    for law in policy.laws_of(&row.key.object_type) {
        let paths = law.program.read_paths();
        let read = paths
            .into_iter()
            .filter(|path| path.hops.is_empty())
            .map(|path| path.property);
        let read: BTreeSet<_> = read.collect();
        let inputs = catalog.stored_inputs(&row.key.object_type, read.iter().cloned());
        let changed = inputs
            .iter()
            .any(|property| written.contains(property.as_str()));
        if changed && inputs != read {
            for property in &inputs {
                row.state.decides(property.as_str());
                row.state.settles(property.as_str());
            }
        }
    }
}

pub(super) fn proof<E, C, I>(
    catalog: &TypeCatalog<'_>,
    commit: &CellCommit<E, C, I>,
    (rows, summary): (&Rows, &IfcSummary),
    targets: &[FactKey],
    decided: &Deciding<'_>,
) -> Option<ActionReferenceReads> {
    if summary.writes.len() != targets.len() {
        return None;
    }
    let compared: Vec<_> = commit
        .predicate_reads
        .iter()
        .flat_map(|read| &read.members)
        .map(|member| FactExpectation {
            key: member.key.clone(),
            expected: member.version,
        })
        .filter(|member| commit.reads.contains(member))
        .collect();
    let counted = deciding(catalog, (rows, summary), (targets, compared), decided)?;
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
    let explained = decided
        .bound
        .iter()
        .filter(|row| {
            row.state.exists()
                && targets.contains(&row.key)
                && !decided.owned.iter().any(|owned| owned.key == row.key)
        })
        .map(|row| FactExpectation {
            key: row.key.clone(),
            expected: row.state.version,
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
    let mut references: Vec<_> = commit.reads.iter().cloned().chain(written).collect();
    if !counted.whole.iter().all(|read| references.contains(read)) {
        return None;
    }
    references.retain(|read| !counted.whole.contains(read));
    let counter = counted.fields;
    let lineage = ActionWriteLineage { counter, values };
    Some(ActionReferenceReads {
        reads: commit.reads.clone(),
        references,
        property_reads: lineage.counter.clone(),
        lineage: Some(lineage),
        explained,
        writes: commit.writes.clone(),
        links: commit.links.clone(),
        link_reads: commit.link_reads.clone(),
        predicate_reads: commit.predicate_reads.clone(),
        event_count: commit.events.len(),
        effect_count: commit.effects.len(),
        laws_digest,
        action_call_markings: BTreeSet::new(),
        result_sources: None,
    })
}
