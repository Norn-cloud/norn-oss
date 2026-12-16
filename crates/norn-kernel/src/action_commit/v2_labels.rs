#![doc = " Ring-0 instantiation of symbolic v2 information-flow labels."]
#![doc = ""]
#![doc = " [`instantiate`] resolves a [`LabelExpr`] against the markings the pinned"]
#![doc = " snapshot carries: per-row, per-property `fact_property_markings` and the"]
#![doc = " markings of every traversed link. Lineage the host cannot supply refuses"]
#![doc = " the commit; nothing falls back to a weaker label. [`clear`] then checks the"]
#![doc = " three summary levels: `commit_pc` and `write_set_pc` against the caller's"]
#![doc = " clearance, each write against its property's sink, and each"]
#![doc = " declassification against residency and the caller's clearance. A marked"]
#![doc = " read flowing only into a sink marked as high needs no clearance; a"]
#![doc = " declassification granted via `norn.declassify` clears against"]
#![doc = " `declassify_clearance` in [`clear_with_declassify`] without granting read"]
#![doc = " clearance on `commit_pc` or `write_set_pc`. Integrity is checked on the"]
#![doc = " same levels: an untrusted label reaching a trusted bound refuses"]
#![doc = " [`LabelRefusal::Unendorsed`], and every endorsement site must name a"]
#![doc = " canonical `<boundary>/<justification>` rule."]
#![doc = ""]
#![doc = " Inert for v1: no v1 commit path calls this module."]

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

#[doc = " The markings of one pinned snapshot, by read path. `Ok(None)` means the"]
#[doc = " host cannot supply that lineage."]
pub trait SnapshotMarkings {
    #[doc = " The host's read failure."]
    type Error;
    #[doc = " Occurrence and property markings of the row `path` reads; an empty"]
    #[doc = " property names the row's occurrence markings alone."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A host read failure."]
    fn row_markings(&self, path: &ReadPath) -> Result<Option<BTreeSet<String>>, Self::Error>;
    #[doc = " Markings of every link `path` traverses."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A host read failure."]
    fn link_markings(&self, path: &ReadPath) -> Result<Option<BTreeSet<String>>, Self::Error>;
}

#[doc = " The path naming the occurrence of the row `path` visits before its hop"]
#[doc = " `hop`: its source row when `hop` is 0."]
#[must_use]
pub fn visited(path: &ReadPath, hop: usize) -> ReadPath {
    ReadPath {
        alias: path.alias.clone(),
        hops: path.hops.get(..hop).unwrap_or_default().to_vec(),
        property: PropertyId(String::new()),
    }
}

#[doc = " `parts` joined with the occurrence markings of every row `path` visits"]
#[doc = " and of the links it traverses, as `rows` and `links` record them."]
#[must_use]
pub fn occurrences(
    path: &ReadPath,
    mut parts: Vec<LabelExpr>,
    rows: &BTreeMap<ReadPath, (FactKey, FactVersion)>,
    links: &BTreeMap<ReadPath, Vec<LinkKey>>,
) -> LabelExpr {
    parts.extend(
        (0..path.hops.len())
            .map(|hop| visited(path, hop))
            .filter(|row| rows.contains_key(row))
            .map(|path| LabelExpr::RowMarkings { path }),
    );
    if rows.contains_key(path) {
        parts.push(LabelExpr::RowMarkings { path: path.clone() });
    }
    if links.contains_key(path) {
        parts.push(LabelExpr::LinkMarkings { path: path.clone() });
    }
    LabelExpr::Join { parts }
}

#[doc = " Join several per-program IFC summaries and extra implicit reads into one."]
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

#[doc = " A [`CellHost`] read at the rows and links one commit's slice resolved."]
#[doc = " The row of a path that hops is labelled with the occurrence markings of"]
#[doc = " every row it passes through, as `rows` records them under [`visited`]."]
#[derive(Debug, Clone, Copy)]
pub struct HostSnapshot<'a, H: ?Sized> {
    pub host: &'a H,
    pub rows: &'a BTreeMap<ReadPath, (FactKey, FactVersion)>,
    pub links: &'a BTreeMap<ReadPath, Vec<LinkKey>>,
}

impl<H: CellHost + ?Sized> SnapshotMarkings for HostSnapshot<'_, H> {
    type Error = H::Error;

    fn row_markings(&self, path: &ReadPath) -> Result<Option<BTreeSet<String>>, H::Error> {
        let Some((key, version)) = self.rows.get(path) else {
            return Ok(None);
        };
        let property = [path.property.as_str()];
        let properties: &[&str] = if path.property.as_str().is_empty() {
            &[]
        } else {
            &property
        };
        let Some(mut markings) =
            self.host
                .fact_property_markings(key, *version, Some(properties))?
        else {
            return Ok(None);
        };
        for hop in 0..path.hops.len() {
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

#[doc = " Which check a label failed."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClearanceStage {
    CommitPc,
    WriteSetPc,
    Write,
    Declassify,
}

#[doc = " Why a v2 commit's labels refuse it."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelRefusal<E> {
    #[doc = " The host failed to read markings."]
    Host(E),
    #[doc = " The host cannot supply the lineage of `path`."]
    LineageUnavailable { path: ReadPath },
    #[doc = " The snapshot carries a marking the catalog does not declare."]
    UnknownMarking { marking: MarkingId },
    #[doc = " `label` does not flow to `bound` at `stage`."]
    Uncleared {
        stage: ClearanceStage,
        label: LabelSet,
        bound: LabelSet,
    },
    #[doc = " The untrusted `label` reaches the trusted `bound` at `stage` without"]
    #[doc = " an approved endorsement."]
    Unendorsed {
        stage: ClearanceStage,
        label: LabelSet,
        bound: LabelSet,
    },
    #[doc = " A written property has no declared sink label."]
    MissingSink {
        object_type: ObjectTypeName,
        property: PropertyId,
    },
    #[doc = " A declassification would drop `local_only` residency."]
    LocalOnlyStripped { rule: String },
    #[doc = " A declassification lowers a marking its `<marking>/<purpose>` rule"]
    #[doc = " does not cover."]
    DeclassifyUncovered { rule: String },
    #[doc = " An endorsement names no canonical `<boundary>/<justification>` rule"]
    #[doc = " for its recorded boundary."]
    EndorseUnbound { rule: String },
}

impl<E> LabelRefusal<E> {
    #[doc = " Stable refusal code."]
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

#[doc = " The concrete labels of one cleared summary."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClearedLabels {
    pub commit_pc: LabelSet,
    pub write_set_pc: LabelSet,
    #[doc = " One per [`IfcSummary::writes`], in order."]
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
        .label(&ids)
        .map_err(|unknown| LabelRefusal::UnknownMarking { marking: unknown.0 })
}

#[doc = " The concrete label `expr` names in `snapshot`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " [`LabelRefusal`] when the host fails, cannot supply a lineage, or returns"]
#[doc = " a marking `catalog` does not declare."]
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

fn bounded<E>(
    catalog: &LabelCatalog,
    stage: ClearanceStage,
    label: LabelSet,
    bound: &LabelSet,
) -> Result<LabelSet, LabelRefusal<E>> {
    if catalog.flows_to(&label, bound) {
        Ok(label)
    } else if integrity_flows_to(label.integrity, bound.integrity) {
        Err(LabelRefusal::Uncleared {
            stage,
            label,
            bound: bound.clone(),
        })
    } else {
        Err(LabelRefusal::Unendorsed {
            stage,
            label,
            bound: bound.clone(),
        })
    }
}

#[doc = " Instantiate and clear every label of `summary` for a caller holding"]
#[doc = " `clearance`, writing into properties labelled by `sinks`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The first [`LabelRefusal`], in summary order: `commit_pc` (joined with"]
#[doc = " every implicit read), `write_set_pc`, declassifications, then writes."]
#[doc = " Implicit reads decide whether the commit happens at all, so the write"]
#[doc = " set inherits them with `commit_pc`. A declassification may lower only"]
#[doc = " what its `<marking>/<purpose>` rule's marking, and its descendants, cover"]
#[doc = " at no higher severity than that marking."]
pub fn clear<S: SnapshotMarkings + ?Sized>(
    summary: &IfcSummary,
    snapshot: &S,
    catalog: &LabelCatalog,
    clearance: &LabelSet,
    sinks: &BTreeMap<(ObjectTypeName, PropertyId), LabelSet>,
) -> Result<ClearedLabels, LabelRefusal<S::Error>> {
    clear_with_declassify(summary, snapshot, catalog, clearance, clearance, sinks)
}

#[doc = " As [`clear`], checking each declassification site against"]
#[doc = " `declassify_clearance` (which includes both `norn.reveal` and explicit"]
#[doc = " `norn.declassify` grants) while keeping `commit_pc` and `write_set_pc`"]
#[doc = " bounded strictly by read `clearance`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The first [`LabelRefusal`], in summary order: `commit_pc`, `write_set_pc`,"]
#[doc = " declassifications, endorsements, then writes."]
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

#[doc = " As [`clear_with_declassify`], additionally allowing `commit_pc` and"]
#[doc = " `write_set_pc` to flow into a declared trusted `outcome` label"]
#[doc = " (`confidentialOutcome`) provided every write sink covers `outcome` and"]
#[doc = " integrity remains [`IntegrityLevel::Trusted`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " The first [`LabelRefusal`], in summary order: `commit_pc`, `write_set_pc`,"]
#[doc = " declassifications, endorsements, then writes."]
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
    let mut commit = instantiate(&summary.commit_pc, snapshot, catalog)?;
    for read in &summary.implicit_reads {
        commit = catalog.join(&commit, &instantiate(&read.label, snapshot, catalog)?);
    }
    let commit_pc = bounded(catalog, ClearanceStage::CommitPc, commit, &commit_bound)?;
    let write_set = instantiate(&summary.write_set_pc, snapshot, catalog)?;
    let write_set = catalog.join(&write_set, &commit_pc);
    let write_set_pc = bounded(
        catalog,
        ClearanceStage::WriteSetPc,
        write_set,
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
        let label = catalog.join(&label, &write_set_pc);
        writes.push(bounded(catalog, ClearanceStage::Write, label, sink)?);
    }
    Ok(ClearedLabels {
        commit_pc,
        write_set_pc,
        writes,
    })
}

impl V2Policy {
    #[doc = " Whether `access` grants some role a reveal or declassification of a"]
    #[doc = " reserved untrusted marking, which authorizes `Norn.endorse`."]
    pub(super) fn endorse_granted(&self, access: Option<&str>) -> bool {
        access
            .and_then(|id| self.reveals.get(id))
            .is_some_and(|granted| granted.iter().any(|marking| grants_endorse(marking)))
    }
}

#[doc = " `site` names a canonical `<boundary>/<justification>` rule for the"]
#[doc = " boundary it records."]
fn bound_endorsement<E>(site: &EndorseSite) -> Result<(), LabelRefusal<E>> {
    if canonical_endorse_rule(&site.rule) == Some(site.boundary) {
        Ok(())
    } else {
        Err(LabelRefusal::EndorseUnbound {
            rule: site.rule.clone(),
        })
    }
}

#[doc = " The label `site` lowers, once it keeps `local_only` residency and lowers"]
#[doc = " only what its canonical `<marking>/<purpose>` rule's marking covers."]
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
        .label([&MarkingId(marking.to_owned())])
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
        clear_with_declassify, instantiate, visited,
    };
    use crate::cell_host::{FactKey, FactVersion};
    use norn_checker::ifc::v2::lattice::LabelCatalog;
    use norn_checker::ifc::v2::summary::{SummaryInput, WriteTarget, summarize};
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
            },
        );
        let hops = HostSnapshot {
            host: &host,
            rows: &rows,
            links: &links,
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
                clear(
                    &site(from),
                    &Snap(Some(BTreeSet::new())),
                    &cat,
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
        let policy = |all_of: serde_json::Value| {
            from_value::<norn_ir::ArtifactEnvelope>(json!({"artifactId": "t.p.policy", "dependencies": [], "irVersion": "0.1", "kind": "policy", "lifecycle": "draft", "name": "p", "namespace": "t", "version": "1.0.0", "provenance": {"source": "authoring_sdk"}, "scope": {"orgId": "o", "environmentId": "dev"}, "payload": {"accessVersion": "0.1", "policyId": "t.p", "rules": [{"ruleId": "r", "actions": ["norn.reveal"], "resourceType": "norn.Marking", "scope": {"dimensions": ["org", "environment"]}, "allOf": all_of}]}})).expect("policy")
        };
        let marking = json!({"marking": {"anyOf": ["pii"]}});
        for (all_of, revealed) in [
            (json!([{"role": {"anyOf": []}}, marking]), false),
            (json!([marking]), false),
            (json!([{"role": {"anyOf": ["auditor"]}}, marking]), true),
        ] {
            let reveals = V2Policy::from_artifacts(&[policy(all_of)])
                .expect("decoded")
                .reveals;
            assert_eq!(
                reveals
                    .get("t.p")
                    .is_some_and(|granted| granted.contains("pii")),
                revealed
            );
        }
        assert_eq!(
            ["untrusted.web", "untrusted", "pii", "untrustedish"].map(|id| {
                V2Policy::from_artifacts(&[policy(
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
                        &["stock.on_hand.non_negative"][..],
                        Some("s2"),
                        Some("Africa/Cairo"),
                    ),
                    (
                        descendant,
                        &["stock.on_hand.non_negative"][..],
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
