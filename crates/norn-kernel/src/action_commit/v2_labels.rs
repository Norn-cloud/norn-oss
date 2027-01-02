use std::collections::{BTreeMap, BTreeSet};

use norn_checker::ifc::v2::lattice::LabelCatalog;
use norn_checker::ifc::v2::summary::canonical_endorse_rule;
use norn_ir::MarkingId;
use norn_ir::entity_v2::object::{ObjectTypeName, PropertyId};
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::integrity::integrity_flows_to;
use norn_ir::v2::label::{
    DeclassifySite, EndorseSite, IfcSummary, IntegrityLevel, LabelExpr, LabelSet, grants_endorse,
};

use super::v2_exec::V2Policy;
use crate::cell_host::{CellHost, FactKey, FactVersion, LinkKey, LinkMarkingsLookup};

pub trait SnapshotMarkings {
    type Error;
    fn row_markings(&self, path: &ReadPath) -> Result<Option<BTreeSet<String>>, Self::Error>;
    fn link_markings(&self, path: &ReadPath) -> Result<Option<BTreeSet<String>>, Self::Error>;
}

#[must_use]
pub fn visited(path: &ReadPath, hop: usize) -> ReadPath {
    ReadPath {
        alias: path.alias.clone(),
        hops: path.hops.get(..hop).unwrap_or_default().to_vec(),
        property: PropertyId(String::new()),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Beyond {
    pub record: BTreeSet<String>,
    pub field: BTreeSet<String>,
    pub every: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Traced {
    pub declared: BTreeSet<String>,
    pub empty: Option<usize>,
    pub beyond: Beyond,
}

pub(crate) const WHOLE_ROW: &str = "*";

#[must_use]
pub fn occurrences(
    path: &ReadPath,
    mut parts: Vec<LabelExpr>,
    rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>,
    links: &BTreeMap<ReadPath, Vec<LinkKey>>,
    traced: &BTreeMap<ReadPath, Traced>,
) -> LabelExpr {
    parts.extend(
        (0..path.hops.len())
            .map(|hop| visited(path, hop))
            .filter(|row| rows.contains_key(row))
            .map(|path| LabelExpr::RowMarkings { path }),
    );
    if rows.contains_key(path) || traced.get(path).is_some_and(|read| read.empty.is_some()) {
        parts.push(LabelExpr::RowMarkings { path: path.clone() });
    }
    if links.contains_key(path) {
        parts.push(LabelExpr::LinkMarkings { path: path.clone() });
    }
    LabelExpr::Join { parts }
}

pub(crate) fn joined(
    parts: Vec<IfcSummary>,
    implicit_reads: Vec<norn_ir::v2::label::ImplicitRead>,
) -> IfcSummary {
    let (mut commit, mut write_set, mut writes, mut implicit, mut declassify) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        implicit_reads,
        Vec::new(),
    );
    let mut endorse = Vec::new();
    for part in parts {
        commit.push(part.commit_pc);
        write_set.push(part.write_set_pc);
        writes.extend(part.writes);
        implicit.extend(part.implicit_reads);
        declassify.extend(part.declassify);
        endorse.extend(part.endorse);
    }
    IfcSummary {
        commit_pc: LabelExpr::Join { parts: commit },
        write_set_pc: LabelExpr::Join { parts: write_set },
        writes,
        implicit_reads: implicit,
        declassify,
        endorse,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct HostSnapshot<'a, H: ?Sized> {
    pub host: &'a H,
    pub rows: &'a BTreeMap<ReadPath, (FactKey, FactVersion)>,
    pub links: &'a BTreeMap<ReadPath, Vec<LinkKey>>,
    pub traced: &'a BTreeMap<ReadPath, Traced>,
}

impl<H: CellHost + ?Sized> HostSnapshot<'_, H> {
    fn visited_markings(
        &self,
        path: &ReadPath,
        hops: usize,
    ) -> Result<Option<BTreeSet<String>>, H::Error> {
        let mut markings = BTreeSet::new();
        for hop in 0..hops {
            let Some((key, version)) = self.rows.get(&visited(path, hop)) else {
                continue;
            };
            let Some(found) = self
                .host
                .fact_property_markings(key, *version, Some(&[][..]))?
            else {
                return Ok(None);
            };
            markings.extend(found);
        }
        Ok(Some(markings))
    }

    fn end_markings(
        &self,
        path: &ReadPath,
        (key, version): &(FactKey, FactVersion),
    ) -> Result<Option<BTreeSet<String>>, H::Error> {
        let property = [path.property.as_str()];
        let properties: Option<&[&str]> = match path.property.as_str() {
            "" => Some(&[]),
            WHOLE_ROW => None,
            _ => Some(&property),
        };
        let Some(mut markings) = self
            .host
            .fact_property_markings(key, *version, properties)?
        else {
            return Ok(None);
        };
        let Some(on_the_way) = self.visited_markings(path, path.hops.len())? else {
            return Ok(None);
        };
        markings.extend(on_the_way);
        Ok(Some(markings))
    }
}

impl<H: CellHost + ?Sized> SnapshotMarkings for HostSnapshot<'_, H> {
    type Error = H::Error;

    fn row_markings(&self, path: &ReadPath) -> Result<Option<BTreeSet<String>>, H::Error> {
        let traced = self.traced.get(path);
        let held = match (self.rows.get(path), traced.and_then(|read| read.empty)) {
            (Some(end), _) => self.end_markings(path, end)?,
            (None, Some(hops))
                if (0..hops).all(|hop| self.rows.contains_key(&visited(path, hop))) =>
            {
                self.visited_markings(path, hops)?
            }
            (None, _) => None,
        };
        Ok(held.map(|mut markings| {
            markings.extend(
                traced
                    .into_iter()
                    .flat_map(|read| read.declared.iter().cloned()),
            );
            markings
        }))
    }

    fn link_markings(&self, path: &ReadPath) -> Result<Option<BTreeSet<String>>, H::Error> {
        let Some(keys) = self.links.get(path) else {
            return Ok(None);
        };
        let mut markings = BTreeSet::new();
        for key in keys {
            match self.host.link_markings(key)? {
                LinkMarkingsLookup::Known(found) => markings.extend(found),
                LinkMarkingsLookup::Unavailable => return Ok(None),
            }
        }
        Ok(Some(markings))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClearanceStage {
    CommitPc,
    WriteSetPc,
    Write,
    Declassify,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelRefusal<E> {
    Host(E),
    LineageUnavailable {
        path: ReadPath,
    },
    UnknownMarking {
        marking: MarkingId,
    },
    Uncleared {
        stage: ClearanceStage,
        label: LabelSet,
        bound: LabelSet,
    },
    Unendorsed {
        stage: ClearanceStage,
        label: LabelSet,
        bound: LabelSet,
    },
    MissingSink {
        object_type: ObjectTypeName,
        property: PropertyId,
    },
    LocalOnlyStripped {
        rule: String,
    },
    DeclassifyUncovered {
        rule: String,
    },
    EndorseUnbound {
        rule: String,
    },
}

impl<E> LabelRefusal<E> {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::Host(_) => "ifc.v2.host",
            Self::LineageUnavailable { .. } => "ifc.v2.lineage_unavailable",
            Self::UnknownMarking { .. } => "ifc.v2.unknown_marking",
            Self::Uncleared { .. } => "ifc.v2.uncleared",
            Self::Unendorsed { .. } => "ifc.v2.unendorsed",
            Self::MissingSink { .. } => "ifc.v2.missing_sink",
            Self::LocalOnlyStripped { .. } => "ifc.v2.local_only_stripped",
            Self::DeclassifyUncovered { .. } => "ifc.v2.declassify_uncovered",
            Self::EndorseUnbound { .. } => "ifc.v2.endorse_unbound",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClearedLabels {
    pub commit_pc: LabelSet,
    pub write_set_pc: LabelSet,
    pub writes: Vec<LabelSet>,
}

fn known<E>(
    catalog: &LabelCatalog,
    path: &ReadPath,
    found: Result<Option<BTreeSet<String>>, E>,
) -> Result<LabelSet, LabelRefusal<E>> {
    let markings = found
        .map_err(LabelRefusal::Host)?
        .ok_or_else(|| LabelRefusal::LineageUnavailable { path: path.clone() })?;
    let ids: Vec<MarkingId> = markings.into_iter().map(MarkingId).collect();
    catalog
        .reading_label(&ids)
        .map_err(|unknown| LabelRefusal::UnknownMarking { marking: unknown.0 })
}

pub fn instantiate<S: SnapshotMarkings + ?Sized>(
    expr: &LabelExpr,
    snapshot: &S,
    catalog: &LabelCatalog,
) -> Result<LabelSet, LabelRefusal<S::Error>> {
    match expr {
        LabelExpr::Static { label } => Ok(catalog.normalize(label)),
        LabelExpr::RowMarkings { path } => known(catalog, path, snapshot.row_markings(path)),
        LabelExpr::LinkMarkings { path } => known(catalog, path, snapshot.link_markings(path)),
        LabelExpr::Join { parts } => parts.iter().try_fold(LabelSet::default(), |acc, part| {
            Ok(catalog.join(&acc, &instantiate(part, snapshot, catalog)?))
        }),
        LabelExpr::Endorsed { label } => Ok(LabelCatalog::endorse(&instantiate(
            label, snapshot, catalog,
        )?)),
    }
}

fn bounded_refusal<E>(stage: ClearanceStage, label: LabelSet, bound: &LabelSet) -> LabelRefusal<E> {
    if integrity_flows_to(label.integrity, bound.integrity) {
        LabelRefusal::Uncleared {
            stage,
            label,
            bound: bound.clone(),
        }
    } else {
        LabelRefusal::Unendorsed {
            stage,
            label,
            bound: bound.clone(),
        }
    }
}

fn bounded<E>(
    catalog: &LabelCatalog,
    stage: ClearanceStage,
    label: LabelSet,
    bound: &LabelSet,
) -> Result<LabelSet, LabelRefusal<E>> {
    if catalog.flows_to(&label, bound) {
        Ok(label)
    } else {
        Err(bounded_refusal(stage, label, bound))
    }
}

pub(crate) fn check_link_edge_visible<H: CellHost + ?Sized>(
    host: &H,
    catalog: &LabelCatalog,
    clearance: &LabelSet,
    endpoint_label: &LabelSet,
    (edge, path): (&LinkKey, &ReadPath),
    declared_markings: bool,
) -> Result<(), LabelRefusal<H::Error>> {
    let endpoints_visible = catalog.flows_to(endpoint_label, clearance);
    let (edge_mask, actor_bits, overflow_visible, edge_label) =
        match host.link_markings(edge).map_err(LabelRefusal::Host)? {
            LinkMarkingsLookup::Known(found) => {
                let mut edge_bits = 0_u64;
                let mut actor_bits = 0_u64;
                let mut overflow_visible = true;
                let mut edge_label = endpoint_label.clone();
                for (idx, marking) in found.into_iter().enumerate() {
                    let mark_label = catalog
                        .reading_label([&MarkingId(marking)])
                        .map_err(|unknown| LabelRefusal::UnknownMarking { marking: unknown.0 })?;
                    let cleared = catalog.flows_to(&mark_label, clearance);
                    edge_label = catalog.join(&edge_label, &mark_label);
                    if let Some(bit) = u32::try_from(idx)
                        .ok()
                        .and_then(|shift| 1_u64.checked_shl(shift))
                    {
                        edge_bits |= bit;
                        if cleared {
                            actor_bits |= bit;
                        }
                    } else if !cleared {
                        overflow_visible = false;
                    }
                }
                (
                    super::ifc_core::EdgeMarkingsMask::Known(edge_bits),
                    actor_bits,
                    overflow_visible,
                    edge_label,
                )
            }
            LinkMarkingsLookup::Unavailable => {
                let mask = if declared_markings {
                    super::ifc_core::EdgeMarkingsMask::Unavailable
                } else {
                    super::ifc_core::EdgeMarkingsMask::Known(0_u64)
                };
                (mask, 0_u64, true, endpoint_label.clone())
            }
        };
    if super::ifc_core::link_edge_visible(
        actor_bits,
        edge_mask,
        endpoints_visible && overflow_visible,
    ) {
        return Ok(());
    }
    if !endpoints_visible {
        return Err(bounded_refusal(
            ClearanceStage::CommitPc,
            endpoint_label.clone(),
            clearance,
        ));
    }
    if matches!(edge_mask, super::ifc_core::EdgeMarkingsMask::Unavailable) {
        return Err(LabelRefusal::LineageUnavailable { path: path.clone() });
    }
    Err(bounded_refusal(
        ClearanceStage::CommitPc,
        edge_label,
        clearance,
    ))
}

pub fn clear<S: SnapshotMarkings + ?Sized>(
    summary: &IfcSummary,
    snapshot: &S,
    catalog: &LabelCatalog,
    clearance: &LabelSet,
    sinks: &BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
) -> Result<ClearedLabels, LabelRefusal<S::Error>> {
    clear_with_declassify(
        summary,
        snapshot,
        catalog,
        clearance,
        &LabelSet::default(),
        sinks,
    )
}

pub fn clear_with_declassify<S: SnapshotMarkings + ?Sized>(
    summary: &IfcSummary,
    snapshot: &S,
    catalog: &LabelCatalog,
    clearance: &LabelSet,
    declassify_clearance: &LabelSet,
    sinks: &BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
) -> Result<ClearedLabels, LabelRefusal<S::Error>> {
    clear_with_outcome(
        summary,
        snapshot,
        catalog,
        clearance,
        declassify_clearance,
        None,
        sinks,
    )
}

fn static_label(expr: &LabelExpr, catalog: &LabelCatalog) -> LabelSet {
    match expr {
        LabelExpr::Static { label } => catalog.normalize(label),
        LabelExpr::RowMarkings { .. } | LabelExpr::LinkMarkings { .. } => LabelSet::default(),
        LabelExpr::Join { parts } => parts.iter().fold(LabelSet::default(), |acc, part| {
            catalog.join(&acc, &static_label(part, catalog))
        }),
        LabelExpr::Endorsed { label } => LabelCatalog::endorse(&static_label(label, catalog)),
    }
}

pub fn clear_with_outcome<S: SnapshotMarkings + ?Sized>(
    summary: &IfcSummary,
    snapshot: &S,
    catalog: &LabelCatalog,
    clearance: &LabelSet,
    declassify_clearance: &LabelSet,
    outcome: Option<&LabelSet>,
    sinks: &BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
) -> Result<ClearedLabels, LabelRefusal<S::Error>> {
    let commit_bound = match outcome {
        Some(l_out) => LabelSet {
            integrity: IntegrityLevel::Trusted,
            ..catalog.join(clearance, l_out)
        },
        None => clearance.clone(),
    };
    let compared = |label: &LabelSet| match outcome {
        Some(_) => catalog.writing_label(label),
        None => label.clone(),
    };
    let mut static_commit = static_label(&summary.commit_pc, catalog);
    for read in &summary.implicit_reads {
        static_commit = catalog.join(&static_commit, &static_label(&read.label, catalog));
    }
    bounded(
        catalog,
        ClearanceStage::CommitPc,
        compared(&static_commit),
        &commit_bound,
    )?;
    let static_write_set = catalog.join(
        &static_label(&summary.write_set_pc, catalog),
        &static_commit,
    );
    bounded(
        catalog,
        ClearanceStage::WriteSetPc,
        compared(&static_write_set),
        &commit_bound,
    )?;
    let mut commit_pc = instantiate(&summary.commit_pc, snapshot, catalog)?;
    for read in &summary.implicit_reads {
        commit_pc = catalog.join(&commit_pc, &instantiate(&read.label, snapshot, catalog)?);
    }
    bounded(
        catalog,
        ClearanceStage::CommitPc,
        compared(&commit_pc),
        &commit_bound,
    )?;
    let write_set = instantiate(&summary.write_set_pc, snapshot, catalog)?;
    let write_set_pc = catalog.join(&write_set, &commit_pc);
    bounded(
        catalog,
        ClearanceStage::WriteSetPc,
        compared(&write_set_pc),
        &commit_bound,
    )?;
    for site in &summary.declassify {
        let from = released(site, snapshot, catalog)?;
        bounded(
            catalog,
            ClearanceStage::Declassify,
            from,
            declassify_clearance,
        )?;
    }
    for site in &summary.endorse {
        bound_endorsement(site)?;
    }
    let mut writes = Vec::with_capacity(summary.writes.len());
    for write in &summary.writes {
        let key = (write.object_type.clone(), write.property.clone());
        let sink = sinks.get(&key).ok_or_else(|| LabelRefusal::MissingSink {
            object_type: key.0.clone(),
            property: key.1.clone(),
        })?;
        if let Some(l_out) = outcome {
            bounded(catalog, ClearanceStage::Write, l_out.clone(), sink)?;
        }
        let label = instantiate(&write.label, snapshot, catalog)?;
        let label = catalog.writing_label(&catalog.join(&label, &write_set_pc));
        writes.push(bounded(catalog, ClearanceStage::Write, label, sink)?);
    }
    Ok(ClearedLabels {
        commit_pc,
        write_set_pc,
        writes,
    })
}

impl V2Policy {
    pub(super) fn endorse_granted(&self, access: Option<&str>) -> bool {
        access
            .and_then(|id| self.reveals.get(id))
            .is_some_and(|granted| granted.iter().any(|marking| grants_endorse(marking)))
    }
}

fn bound_endorsement<E>(site: &EndorseSite) -> Result<(), LabelRefusal<E>> {
    if canonical_endorse_rule(&site.rule) == Some(site.boundary) {
        Ok(())
    } else {
        Err(LabelRefusal::EndorseUnbound {
            rule: site.rule.clone(),
        })
    }
}

fn released<S: SnapshotMarkings + ?Sized>(
    site: &DeclassifySite,
    snapshot: &S,
    catalog: &LabelCatalog,
) -> Result<LabelSet, LabelRefusal<S::Error>> {
    let from = instantiate(&site.from, snapshot, catalog)?;
    if from.local_only && !site.to.local_only {
        return Err(LabelRefusal::LocalOnlyStripped {
            rule: site.rule.clone(),
        });
    }
    let Some((marking, _)) = norn_checker::v2_ext::law_flow::canonical_declassify_rule(&site.rule)
    else {
        return Err(LabelRefusal::DeclassifyUncovered {
            rule: site.rule.clone(),
        });
    };
    let covered = catalog
        .reading_label([&MarkingId(marking.to_owned())])
        .is_ok_and(|allowed| catalog.flows_to(&from, &catalog.join(&allowed, &site.to)));
    if !covered {
        return Err(LabelRefusal::DeclassifyUncovered {
            rule: site.rule.clone(),
        });
    }
    Ok(from)
}

#[cfg(test)]
mod tests {
    use super::super::{stub::Stub, v2_exec::V2Policy};
    use super::{
        ClearanceStage as S, HostSnapshot, LabelRefusal, SnapshotMarkings, clear,
        clear_with_declassify, clear_with_outcome, instantiate, visited,
    };
    use crate::cell_host::{FactKey, FactVersion};
    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_checker::ifc::v2::summary::{DeclassifyGuard, SummaryInput, WriteTarget, summarize};
    use norn_ir::entity_v2::{
        link::LinkId,
        object::{ObjectTypeName, PropertyId},
    };
    use norn_ir::v2::label::{
        DeclassifySite, EndorseSite, EndorsementBoundary, IfcSummary, ImplicitRead, LabelExpr,
        LabelSet, WriteSite,
    };
    use norn_ir::v2::{
        core::{CoreProgram, ReadPath, TotalityReport},
        idx::{Idx, ValueId},
    };
    use norn_testkit::hegel::{Hegel, generators as gs};
    use serde_json::{from_value, json};
    use std::collections::{BTreeMap, BTreeSet};
    struct Snap(Option<BTreeSet<String>>);
    impl SnapshotMarkings for Snap {
        type Error = ();
        fn row_markings(&self, _: &ReadPath) -> Result<Option<BTreeSet<String>>, ()> {
            Ok(self.0.clone())
        }
        fn link_markings(&self, _: &ReadPath) -> Result<Option<BTreeSet<String>>, ()> {
            Ok(self.0.clone())
        }
    }
    fn secret() -> Snap {
        Snap(Some(BTreeSet::from(["pii.salary".to_owned()])))
    }
    fn fixture() -> (
        LabelCatalog,
        LabelSet,
        BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
    ) {
        let m = json!({"id":"pii.salary","label":"S","severity":"high","category":"pii","mask":{"kind":"null"}});
        let cat = LabelCatalog::new([&from_value(m).expect("m")]);
        let sec = cat
            .label([&norn_ir::MarkingId("pii.salary".into())])
            .expect("s");
        let k = |n: &str| (ObjectTypeName("hr.E".into()), PropertyId(n.into()));
        let sinks = [(k("band"), sec.clone()), (k("state"), LabelSet::default())].into();
        (cat, sec, sinks)
    }
    fn shift(fallible: bool) -> IfcSummary {
        let (cat, _, sinks) = fixture();
        let ops = [
            json!({"kind": "read", "path": {"alias": "emp", "property": "salary"}}),
            json!({"kind": "const", "value": {"kind": "int", "value": 1}}),
            json!({"kind": "bin", "fun": if fallible { "add" } else { "max" }, "lhs": 0, "rhs": 1}),
            json!({"kind": "const", "value": {"kind": "int", "value": 7}}),
        ];
        let lets: Vec<_> = (0..)
            .zip(ops)
            .map(|(id, op)| json!({"id": id, "ty": {"kind": "int", "lo": 0, "hi": 9}, "op": op}))
            .collect();
        let p: CoreProgram =
            from_value(json!({"params": [], "body": {"lets": lets, "result": 3}})).expect("p");
        let traps = if fallible {
            json!([{"at": 2, "kind": "overflow"}])
        } else {
            json!([])
        };
        let tot: TotalityReport = from_value(json!({"traps": traps, "costBound": 4})).expect("t");
        let writes: Vec<_> = sinks
            .into_iter()
            .zip([2, 3])
            .map(|(((object_type, property), sink), v)| WriteTarget {
                object_type,
                property,
                value: from_value(json!(v)).expect("id"),
                sink,
            })
            .collect();
        summarize(&cat, &SummaryInput::new(&p, &tot, &writes)).summary
    }
    fn run(fallible: bool, secret: i64, lineage: bool) -> Result<Vec<Option<i64>>, &'static str> {
        let (cat, _, sinks) = fixture();
        let snap = Snap(lineage.then(|| BTreeSet::from(["pii.salary".to_owned()])));
        let cleared = clear(&shift(fallible), &snap, &cat, &LabelSet::default(), &sinks)
            .map_err(|r| r.code())?;
        let band = if fallible {
            secret.checked_add(1)
        } else {
            Some(secret.max(1))
        };
        Ok(cleared
            .writes
            .iter()
            .zip([band.ok_or("trap")?, 7])
            .map(|(l, v)| (*l == LabelSet::default()).then_some(v))
            .collect())
    }
    fn stage<M: SnapshotMarkings>(
        summary: &IfcSummary,
        snapshot: &M,
        clearance: &LabelSet,
    ) -> Result<(), Option<S>> {
        let (cat, _, sinks) = fixture();
        clear(summary, snapshot, &cat, clearance, &sinks)
            .map(drop)
            .map_err(|r| {
                if let LabelRefusal::Uncleared { stage, .. } = r {
                    Some(stage)
                } else {
                    None
                }
            })
    }
    #[test]
    fn noninterference_and_multi_shift_precision_over_secret_derives() {
        let (cat, sec, _) = fixture();
        norn_testkit::finite::check_property([false, true], |fallible| {
            let views =
                BTreeSet::from([i64::MIN, -1, 0, 1, i64::MAX].map(|s| run(fallible, s, true)));
            assert_eq!(
                views.len(),
                1,
                "low view depends on secret (fallible={fallible})"
            );
            assert_eq!(run(fallible, 0, false), Err("ifc.v2.lineage_unavailable"));
        });
        assert_eq!(
            (run(false, i64::MAX, true), run(true, 0, true)),
            (Ok(vec![None, Some(7)]), Err("ifc.v2.uncleared"))
        );
        assert_eq!(
            instantiate(&shift(true).commit_pc, &secret(), &cat),
            Ok(sec.clone())
        );
        let path = |hops: &[&str]| ReadPath {
            alias: "tag".into(),
            hops: hops.iter().map(|&h| LinkId(h.into())).collect(),
            property: PropertyId("cap".into()),
        };
        let (public, deep) = (
            LabelExpr::Static {
                label: LabelSet::default(),
            },
            path(&["crate", "shelf"]),
        );
        let write = WriteSite {
            object_type: ObjectTypeName("hr.E".into()),
            property: PropertyId("state".into()),
            value: ValueId::from_raw(0),
            label: public.clone(),
        };
        let governed = IfcSummary {
            commit_pc: public.clone(),
            write_set_pc: public,
            writes: vec![write],
            implicit_reads: vec![ImplicitRead {
                guard: ValueId::from_raw(0),
                label: LabelExpr::RowMarkings {
                    path: path(&["crate"]),
                },
            }],
            declassify: vec![],
            endorse: vec![],
        };
        let read = IfcSummary {
            commit_pc: LabelExpr::RowMarkings { path: deep.clone() },
            writes: vec![],
            implicit_reads: vec![],
            ..governed.clone()
        };
        let key = |id: &str| (FactKey::new("hr.E", id), FactVersion(1));
        let (rows, links, host) = (
            BTreeMap::from([
                (deep.clone(), key("end")),
                (visited(&deep, 0), key("src")),
                (visited(&deep, 1), key("mid")),
            ]),
            BTreeMap::new(),
            Stub {
                v2: true,
                marked: "mid",
                recorded: None,
            },
        );
        let hops = HostSnapshot {
            host: &host,
            rows: &rows,
            links: &links,
            traced: &BTreeMap::new(),
        };
        assert_eq!(
            instantiate(&LabelExpr::RowMarkings { path: deep }, &hops, &cat),
            Ok(sec.clone())
        );
        for (clearance, want) in [
            (
                LabelSet::default(),
                [Err(Some(S::CommitPc)), Err(Some(S::CommitPc))],
            ),
            (sec, [Err(Some(S::Write)), Ok(())]),
        ] {
            assert_eq!(
                [
                    stage(&governed, &secret(), &clearance),
                    stage(&read, &hops, &clearance)
                ],
                want
            );
        }
    }
    const MARKS: [(&str, &str, &str, u8, bool); 4] = [
        ("untrusted.a", "desk", "low", 1, true),
        ("yard", "yard", "moderate", 2, false),
        ("yard.b", "untrusted", "high", 3, true),
        ("yard.c", "yard", "critical", 4, false),
    ];

    fn marks() -> LabelCatalog {
        let marks = MARKS.map(|(id, category, severity, _, _)| {
            from_value::<norn_ir::MarkingIr>(json!({"id": id, "label": id, "severity": severity, "category": category, "mask": {"kind": "null"}})).expect("marking")
        });
        LabelCatalog::new(&marks)
    }

    fn chosen(picked: u8) -> impl Iterator<Item = (&'static str, u8, bool)> {
        MARKS
            .into_iter()
            .enumerate()
            .filter(move |(index, _)| picked & (1_u8 << index) != 0)
            .map(|(_, (id, _, _, level, untrusted))| (id, level, untrusted))
    }

    fn ids(picked: u8) -> Vec<norn_ir::MarkingId> {
        chosen(picked)
            .map(|(id, ..)| norn_ir::MarkingId(id.into()))
            .collect()
    }

    fn named(needed: u8, held: u8, skips_untrusted: bool) -> bool {
        chosen(needed).all(|(id, level, untrusted)| {
            let covered = chosen(held).any(|(grant, _, other)| {
                (untrusted || !other)
                    && id
                        .strip_prefix(grant)
                        .is_some_and(|tail| tail.is_empty() || tail.starts_with('.'))
            });
            chosen(held).any(|(_, most, _)| most >= level)
                && ((skips_untrusted && untrusted) || covered)
        })
    }

    fn trusts(needed: u8, held: u8) -> bool {
        chosen(held).any(|(.., untrusted)| untrusted) || chosen(needed).all(|(.., other)| !other)
    }

    fn deciding(commit_pc: LabelExpr) -> IfcSummary {
        IfcSummary {
            commit_pc,
            write_set_pc: LabelExpr::Static {
                label: LabelSet::default(),
            },
            writes: vec![],
            implicit_reads: vec![],
            declassify: vec![],
            endorse: vec![],
        }
    }

    #[test]
    fn a_decision_and_a_release_need_each_marking_by_name() {
        let cat = marks();
        let (none, declared) = (LabelSet::default(), 0b0010_u8);
        let public = || LabelExpr::Static {
            label: LabelSet::default(),
        };
        let read = || LabelExpr::RowMarkings {
            path: ReadPath {
                alias: "page".into(),
                hops: vec![],
                property: PropertyId("body".into()),
            },
        };
        let endorsed = || LabelExpr::Endorsed {
            label: Box::new(read()),
        };
        let target = (ObjectTypeName("hr.E".into()), PropertyId("note".into()));
        let writes = IfcSummary {
            writes: vec![WriteSite {
                object_type: target.0.clone(),
                property: target.1.clone(),
                value: ValueId::from_raw(0),
                label: read(),
            }],
            ..deciding(public())
        };
        let outcome = cat.label(&ids(declared)).expect("outcome");
        let pairs = (0_u8..16).flat_map(|needed| (0_u8..16).map(move |held| (needed, held)));
        norn_testkit::finite::check_property(pairs, |(needed, held)| {
            let row = Snap(Some(ids(needed).into_iter().map(|id| id.0).collect()));
            let rights = cat.clearance_label(&ids(held)).expect("rights");
            let sinks = BTreeMap::from([(target.clone(), cat.closed_label(&ids(held)))]);
            let accepted = |summary: &IfcSummary, opens: &LabelSet, releases: &LabelSet| {
                clear_with_declassify(summary, &row, &cat, opens, releases, &sinks).is_ok()
            };
            let field = cat.reading_label(&ids(needed)).expect("field");
            let vouched = LabelCatalog::endorse(&field);
            for (read, label, trusted) in [
                (read(), field, trusts(needed, 0)),
                (endorsed(), vouched, true),
            ] {
                let decides = deciding(read);
                assert_eq!(
                    accepted(&decides, &rights, &none),
                    named(needed, held, false),
                    "decides {needed:04b} {held:04b} {trusted}"
                );
                let kept = clear_with_outcome(
                    &decides,
                    &row,
                    &cat,
                    &rights,
                    &none,
                    Some(&outcome),
                    &sinks,
                );
                assert_eq!(
                    kept.ok().map(|kept| (kept.commit_pc, kept.write_set_pc)),
                    (trusted && named(needed, held | declared, true))
                        .then(|| (label.clone(), label)),
                    "decides with an outcome {needed:04b} {held:04b} {trusted}"
                );
            }
            assert_eq!(
                accepted(&writes, &none, &none),
                named(needed, held, true) && trusts(needed, held),
                "writes {needed:04b} {held:04b}"
            );
            for (index, (rule, ..)) in MARKS.iter().enumerate() {
                let releases = IfcSummary {
                    declassify: vec![DeclassifySite {
                        at: ValueId::from_raw(0),
                        rule: format!("{rule}/review"),
                        from: read(),
                        to: LabelSet::default(),
                    }],
                    ..deciding(public())
                };
                let ruled = 1_u8 << index;
                assert_eq!(
                    accepted(&releases, &none, &rights),
                    named(needed, held, false)
                        && named(needed, ruled, false)
                        && trusts(needed, ruled),
                    "releases {needed:04b} {held:04b} {rule}"
                );
            }
        });
    }

    #[test]
    fn a_summary_releases_by_name_and_writes_by_trust() {
        let cat = marks();
        let path = json!({"alias": "page", "property": "body"});
        let program = |rule: &str, result: u32| -> CoreProgram {
            let ty = json!({"kind": "int", "lo": 0, "hi": 9});
            let mut lets = vec![json!({"id": 0, "ty": ty, "op": {"kind": "read", "path": path}})];
            if result > 0 {
                let op = json!({"kind": "declassify", "rule": rule, "value": 0});
                lets.push(json!({"id": 1, "ty": ty, "op": op}));
            }
            from_value(json!({"params": [], "body": {"result": result, "lets": lets}}))
                .expect("program")
        };
        let total: TotalityReport =
            from_value(json!({"traps": [], "costBound": 2})).expect("total");
        let dims = ["org".to_owned()];
        let pairs = (0_u8..16).flat_map(|needed| (0_u8..16).map(move |held| (needed, held)));
        norn_testkit::finite::check_property(pairs, |(needed, held)| {
            let field = cat.reading_label(&ids(needed)).expect("field");
            let schema = BTreeMap::from([(from_value(path.clone()).expect("path"), field)]);
            let fits = |rule: &str, value: u32, sink: LabelSet| {
                let rules = BTreeMap::from([(rule.to_owned(), LabelSet::default())]);
                let program = program(rule, value);
                let target = WriteTarget {
                    object_type: ObjectTypeName("hr.E".into()),
                    property: PropertyId("note".into()),
                    value: ValueId::from_raw(value),
                    sink,
                };
                let input = SummaryInput {
                    schema: &schema,
                    declassify: DeclassifyGuard {
                        ledger_category: Some("audit"),
                        access_policy: Some("desk"),
                        scope_required: &dims,
                        rules: &rules,
                        endorse_granted: false,
                    },
                    ..SummaryInput::new(&program, &total, std::slice::from_ref(&target))
                };
                summarize(&cat, &input).findings.is_empty()
            };
            for (index, (rule, ..)) in MARKS.iter().enumerate() {
                let ruled = 1_u8 << index;
                assert_eq!(
                    fits(&format!("{rule}/review"), 1, LabelSet::default()),
                    named(needed, ruled, false) && trusts(needed, ruled),
                    "{rule} {needed:04b}"
                );
            }
            assert_eq!(
                fits("", 0, cat.closed_label(&ids(held))),
                named(needed, held, true) && trusts(needed, held),
                "{needed:04b} {held:04b}"
            );
        });
    }

    #[test]
    fn declassify_respects_severity_and_role_less_reveals_grant_nothing() {
        Hegel::new(|tc| {
            let field = tc.draw(gs::from_regex("[a-z][a-z_]{0,8}"));
            let mark = |id: &str, severity: &str| {
                from_value::<norn_ir::MarkingIr>(json!({"id": id, "label": id, "severity": severity, "category": "pii", "mask": {"kind": "null"}})).expect("marking")
            };
            let cat = LabelCatalog::new([
                &mark("pii", "low"),
                &mark("pii.salary", "high"),
                &mark("untrusted.web", "low"),
            ]);
            let label = |id: &str| cat.label([&norn_ir::MarkingId(id.into())]).expect("label");
            let site = |from: &str| IfcSummary {
                commit_pc: LabelExpr::Static {
                    label: LabelSet::default(),
                },
                write_set_pc: LabelExpr::Static {
                    label: LabelSet::default(),
                },
                writes: vec![],
                implicit_reads: vec![],
                declassify: vec![DeclassifySite {
                    at: ValueId::from_raw(0),
                    rule: "pii/review".into(),
                    from: LabelExpr::Static { label: label(from) },
                    to: LabelSet::default(),
                }],
                endorse: vec![],
            };
            let code = |from: &str| {
                clear_with_declassify(
                    &site(from),
                    &Snap(Some(BTreeSet::new())),
                    &cat,
                    &label("pii"),
                    &label("pii"),
                    &BTreeMap::new(),
                )
                .err()
                .map(|r| r.code())
            };
            assert_eq!(
                [code("pii.salary"), code("pii")],
                [Some("ifc.v2.declassify_uncovered"), None]
            );
            assert_eq!(
                clear(&site("pii"), &Snap(Some(BTreeSet::new())), &cat, &label("pii"), &BTreeMap::new())
                    .err().map(|r| r.code()),
                Some("ifc.v2.uncleared")
            );
            let blind = |from: &str, grant: Option<&str>| {
                clear_with_declassify(
                    &site(from),
                    &Snap(Some(BTreeSet::new())),
                    &cat,
                    &LabelSet::default(),
                    &grant.map_or_else(LabelSet::default, label),
                    &BTreeMap::new(),
                )
                .map(drop)
                .map_err(|r| r.code())
            };
            assert_eq!(
                [
                    blind("pii", Some("pii")),
                    blind("pii", None),
                    blind("pii.salary", Some("pii"))
                ],
                [
                    Ok(()),
                    Err("ifc.v2.uncleared"),
                    Err("ifc.v2.declassify_uncovered")
                ]
            );
            check_endorsements(field, &cat, &site, &label);
            check_reveal_policies();
        })
        .run();
    }
    fn check_endorsements(
        field: String,
        cat: &LabelCatalog,
        site: &dyn Fn(&str) -> IfcSummary,
        label: &dyn Fn(&str) -> LabelSet,
    ) {
        let (web, body) = (
            Snap(Some(BTreeSet::from(["untrusted.web".to_owned()]))),
            LabelExpr::RowMarkings {
                path: ReadPath {
                    alias: "page".into(),
                    hops: vec![],
                    property: PropertyId("body".into()),
                },
            },
        );
        let (note, endorsed) = (
            (ObjectTypeName("hr.E".into()), PropertyId(field)),
            LabelExpr::Endorsed {
                label: Box::new(body.clone()),
            },
        );
        let at = |label: LabelExpr, rule: &str| IfcSummary {
            declassify: vec![],
            writes: vec![WriteSite {
                object_type: note.0.clone(),
                property: note.1.clone(),
                value: ValueId::from_raw(0),
                label,
            }],
            endorse: vec![EndorseSite {
                at: ValueId::from_raw(0),
                rule: rule.into(),
                boundary: EndorsementBoundary::Schema,
                from: body.clone(),
            }],
            ..site("pii")
        };
        let run = |summary: IfcSummary| {
            clear(
                &summary,
                &web,
                cat,
                &label("pii"),
                &BTreeMap::from([(note.clone(), label("pii"))]),
            )
            .map(drop)
            .map_err(|r| r.code())
        };
        assert_eq!(
            [
                run(at(body.clone(), "schema/iban")),
                run(at(endorsed.clone(), "schema/iban")),
                run(at(endorsed, "approval/iban"))
            ],
            [
                Err("ifc.v2.unendorsed"),
                Ok(()),
                Err("ifc.v2.endorse_unbound")
            ]
        );
    }
    fn check_reveal_policies() {
        let policy = |action: &str, all_of: serde_json::Value| {
            from_value::<norn_ir::ArtifactEnvelope>(json!({"artifactId": "t.p.policy", "dependencies": [], "irVersion": "0.1", "kind": "policy", "lifecycle": "draft", "name": "p", "namespace": "t", "version": "1.0.0", "provenance": {"source": "authoring_sdk"}, "scope": {"orgId": "o", "environmentId": "dev"}, "payload": {"accessVersion": "0.1", "policyId": "t.p", "rules": [{"ruleId": "r", "actions": [action], "resourceType": "norn.Marking", "scope": {"dimensions": ["org", "environment"]}, "allOf": all_of}]}})).expect("policy")
        };
        let marking = json!({"marking": {"anyOf": ["pii"]}});
        for (all_of, revealed) in [
            (json!([{"role": {"anyOf": []}}, marking]), false),
            (json!([marking]), false),
            (json!([{"role": {"anyOf": ["auditor"]}}, marking]), true),
        ] {
            for action in ["norn.reveal", "norn.declassify"] {
                let compiled =
                    V2Policy::from_artifacts(&[policy(action, all_of.clone())]).expect("decoded");
                let grants = |map: &BTreeMap<String, BTreeSet<String>>| {
                    map.get("t.p").is_some_and(|ids| ids.contains("pii"))
                };
                assert_eq!(
                    grants(&compiled.reveals),
                    revealed && action == "norn.reveal"
                );
                assert_eq!(
                    grants(&compiled.declassifies),
                    revealed && action == "norn.declassify"
                );
            }
        }
        assert_eq!(
            ["untrusted.web", "untrusted", "pii", "untrustedish"].map(|id| {
                V2Policy::from_artifacts(&[policy(
                    "norn.reveal",
                    json!([{"role": {"anyOf": ["clerk"]}}, {"marking": {"anyOf": [id]}}]),
                )])
                .expect("decoded")
                .endorse_granted(Some("t.p"))
            }),
            [true, true, false, false]
        );
    }
    #[test]
    fn subtypes_inherit_supertype_laws_and_no_overlap_through_cycle_safe_extends() {
        Hegel::new(|tc| {
                let descendant: &str = &format!("stock.Gen{}", tc.draw(gs::from_regex("[A-Z][a-z]{0,6}")));
                let mut docs: Vec<serde_json::Value> = serde_json::from_str(include_str!(
                    "../../../norn-checker/tests/fixtures/v2/stock.json"
                ))
                .expect("fixture");
                let ext = &mut docs[0]["payload"]["extensions"]["norn.v2/1.0.0"];
                (ext["noOverlap"], ext["object"]["timezone"]) = (
                    json!([{"id": "stock.slot", "start": "from", "end": "to"}]),
                    json!("Africa/Cairo"),
                );
                let subs = [("stock.SubBin", "stock.Bin", Some(json!([{"id": "stock.slot", "start": "s2", "end": "e2"}]))), (descendant, "stock.SubBin", None), ("stock.LoopA", "stock.LoopB", None), ("stock.LoopB", "stock.LoopA", None)].map(|(name, parent, ov)| { let mut doc = docs[0].clone(); let mut payload = json!({"entityVersion": doc["payload"]["entityVersion"], "objectType": {"name": name, "extends": parent, "properties": []}}); if let Some(ov) = ov { payload["extensions"] = json!({"norn.v2/1.0.0": {"noOverlap": ov}}); } (doc["artifactId"], doc["payload"]) = (json!(format!("{name}.entity")), payload); doc });
                let policy = V2Policy::from_artifacts(
                    &subs
                        .into_iter()
                        .chain(docs)
                        .map(|doc| from_value::<norn_ir::ArtifactEnvelope>(doc).expect("artifact"))
                        .collect::<Vec<_>>(),
                )
                .expect("decoded");
                for (name, want_laws, want_start, want_tz) in [
                    (
                        "stock.Bin",
                        &[
                            "stock.on_hand.non_negative",
                            "stock.bin.reserved_within_on_hand",
                        ][..],
                        Some("from"),
                        Some("Africa/Cairo"),
                    ),
                    (
                        "stock.SubBin",
                        &[
                            "stock.on_hand.non_negative",
                            "stock.bin.reserved_within_on_hand",
                        ][..],
                        Some("s2"),
                        Some("Africa/Cairo"),
                    ),
                    (
                        descendant,
                        &[
                            "stock.on_hand.non_negative",
                            "stock.bin.reserved_within_on_hand",
                        ][..],
                        Some("s2"),
                        Some("Africa/Cairo"),
                    ),
                    ("stock.LoopA", &[][..], None, None),
                ] {
                    let ty = ObjectTypeName(name.into());
                    let laws: Vec<_> = policy
                        .laws
                        .get(&ty)
                        .into_iter()
                        .flatten()
                        .map(|law| law.rule_id.as_str())
                        .collect();
                    assert_eq!(
                        (
                            laws.as_slice(),
                            policy
                                .no_overlap
                                .get(&ty)
                                .and_then(|o| o.first())
                                .map(|o| o.start.as_str()),
                            policy.timezones.get(&ty).map(String::as_str)
                        ),
                        (want_laws, want_start, want_tz),
                        "{name}"
                    );
                }
        })
        .run();
    }
}
