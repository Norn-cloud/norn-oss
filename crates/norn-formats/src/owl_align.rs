//! Alignment of an imported OWL vocabulary to the REA core and the canon: a
//! reviewed table of anchor classes lowered to an ontology pack and a link pack.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use norn_ir::business_pack::{
    CorrespondenceRelation, LinkResidual, LinkedPack, MappingRelation, OntologyLinkKind,
    OntologyLinkRoot, OntologyMapping, OntologyPackKind, OntologyPackRoot, OntologyShape,
    OntologyShapeField, OntologyTerm, OntologyTermKind, OntologyTermStatus, ResidualReason,
    SemanticAuthority, ShapeValueType, TermCorrespondence,
};
use norn_ir::{
    ArtifactEnvelope, ArtifactLifecycle, ArtifactPayload, InterfaceDef, IrVersion01, Multiplicity,
    OntologySource, PropertyType, ProvenanceSource, SUPPORTED_IR_VERSION, ScopeRef, WholeNumber,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// One row of an alignment table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwlAnchor {
    /// The anchor class IRI (an imported class).
    pub class: String,
    /// The core interface it is subsumed by (`core.Agent`).
    pub interface: String,
    /// The canon ontology term of that interface (`norn.core.agent`).
    pub term: String,
    /// Why the class is that REA concept.
    pub justification: String,
    /// Anchor class IRIs this row wins over when one lineage meets both.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
}

/// A class whose lineage is held out of the canon, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwlHeld {
    /// The held class IRI (an imported class).
    pub class: String,
    /// Why no REA concept covers the whole lineage, recorded on its residual.
    pub note: String,
}

/// An alignment table and the packs it is written to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwlAlignment {
    /// The imported vocabulary's ontology pack id (`norn.ontology-pack.fibo`).
    pub pack_id: String,
    /// The link pack id (`norn.link.fibo.canon`).
    pub link_id: String,
    /// The canon ontology pack id the link targets.
    pub canon_pack: String,
    /// The canon pack version.
    pub canon_version: String,
    /// Who reviewed the table, recorded on every correspondence.
    pub reviewed_by: String,
    /// When (RFC 3339, UTC).
    pub reviewed_at: String,
    /// The anchors.
    pub anchors: Vec<OwlAnchor>,
    /// Lineages reported as residuals whatever anchors they reach.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<OwlHeld>,
}

/// What became of one imported class.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(
    tag = "outcome",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum AlignmentFinding {
    /// Its lineage meets exactly one anchor after precedence.
    Aligned {
        /// The interface name.
        interface: String,
        /// The core interface.
        anchor: String,
        /// The anchor class its lineage reaches.
        via: String,
        /// Core interfaces set aside by precedence.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        superseded: Vec<String>,
    },
    /// Its lineage meets no anchor: the canon has no term for it.
    Gap {
        /// The interface name.
        interface: String,
    },
    /// Its lineage meets several anchors that no precedence orders.
    Conflict {
        /// The interface name.
        interface: String,
        /// The core interfaces it would be at once.
        anchors: Vec<String>,
    },
    /// Its lineage reaches a held class: reported, never aligned.
    Held {
        /// The interface name.
        interface: String,
        /// The held class it reaches.
        via: String,
        /// The core interfaces its lineage still reaches after precedence.
        #[serde(skip_serializing_if = "Vec::is_empty")]
        anchors: Vec<String>,
    },
}

/// The two packs and one finding per class.
#[derive(Debug, Clone, PartialEq)]
pub struct Aligned {
    /// The imported vocabulary's ontology pack, then the link pack.
    pub packs: Vec<ArtifactEnvelope>,
    /// One finding per interface, sorted.
    pub findings: Vec<AlignmentFinding>,
}

impl Aligned {
    /// Counts by outcome and, for aligned classes, by core interface.
    #[must_use]
    pub fn summary(&self) -> Value {
        let mut by_anchor = BTreeMap::<&str, u64>::new();
        let (mut aligned, mut gaps, mut conflicts, mut held, mut held_conflicts) =
            (0_u64, 0_u64, 0_u64, 0_u64, 0_u64);
        for finding in &self.findings {
            match finding {
                AlignmentFinding::Aligned { anchor, .. } => {
                    aligned = aligned.saturating_add(1);
                    let count = by_anchor.entry(anchor).or_default();
                    *count = count.saturating_add(1);
                }
                AlignmentFinding::Gap { .. } => gaps = gaps.saturating_add(1),
                AlignmentFinding::Conflict { .. } => conflicts = conflicts.saturating_add(1),
                AlignmentFinding::Held { anchors, .. } => {
                    held = held.saturating_add(1);
                    if anchors.len() > 1 {
                        held_conflicts = held_conflicts.saturating_add(1);
                    }
                }
            }
        }
        let total = aligned
            .saturating_add(gaps)
            .saturating_add(conflicts)
            .saturating_add(held);
        let basis_points = aligned
            .saturating_mul(10_000)
            .checked_div(total)
            .unwrap_or(0);
        json!({
            "classes": total,
            "aligned": aligned,
            "alignedBasisPoints": basis_points,
            "canonGaps": gaps,
            "nonConforming": conflicts.saturating_add(held),
            "held": held,
            "heldConflicts": held_conflicts,
            "alignedByAnchor": by_anchor,
        })
    }
}

/// The term id of an interface name: `fibo.be.le.lp.LegalEntity` →
/// `norn.fibo.be.le.lp.legal-entity`.
#[must_use]
pub fn term_of(interface: &str) -> String {
    let kebab = |name: &str| crate::owl_lower::snake(name).replace('_', "-");
    match interface.rsplit_once('.') {
        Some((namespace, local)) => format!("norn.{namespace}.{}", kebab(local)),
        None => format!("norn.{}", kebab(interface)),
    }
}

fn envelope<T: Serialize>(id: &str, name: &str, payload: &T) -> Result<ArtifactEnvelope, String> {
    let value = serde_json::to_value(payload).map_err(|error| format!("{id}: {error}"))?;
    let json = norn_ir::json_tree_from_value(value).map_err(|error| format!("{id}: {error}"))?;
    let payload = ArtifactPayload::from_kind_json(&norn_ir::ArtifactKind::BusinessPack, json)
        .map_err(|error| format!("{id}: {error}"))?;
    Ok(ArtifactEnvelope {
        ir_version: SUPPORTED_IR_VERSION.to_owned(),
        artifact_id: id.to_owned(),
        namespace: "norn.ontology".to_owned(),
        name: name.to_owned(),
        version: "0.1.0".to_owned(),
        lifecycle: ArtifactLifecycle::Draft,
        scope: ScopeRef::default(),
        dependencies: Vec::new(),
        provenance: norn_ir::ArtifactProvenance {
            source: ProvenanceSource::Import,
            source_path: Some(id.to_owned()),
            actor_id: None,
            created_at: None,
        },
        payload,
    })
}

struct Class {
    iri: String,
    extends: Vec<String>,
    description: Option<String>,
    members: Vec<Member>,
}

struct Member {
    id: String,
    value_type: ShapeValueType,
    target: Option<String>,
    required: bool,
    multiplicity: Multiplicity,
}

fn shape_value_type(ty: &PropertyType) -> ShapeValueType {
    match ty {
        PropertyType::Boolean {} => ShapeValueType::Boolean,
        PropertyType::Date {} | PropertyType::Timestamp { .. } => ShapeValueType::DateTime,
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Duration {}
        | PropertyType::Enum { .. }
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => ShapeValueType::String,
    }
}

fn classes(interfaces: &[ArtifactEnvelope]) -> Result<BTreeMap<String, Class>, String> {
    let mut by_name = BTreeMap::new();
    for artifact in interfaces {
        let ArtifactPayload::Entity(entity) = &artifact.payload else {
            return Err(format!("{}: not an interface", artifact.artifact_id));
        };
        let Some(raw) = entity.interface.as_value() else {
            return Err(format!("{}: not an interface", artifact.artifact_id));
        };
        let def: InterfaceDef = raw
            .decode()
            .map_err(|_error| format!("{}: not an interface", artifact.artifact_id))?;
        let name = def.name.0;
        let iri = artifact
            .provenance
            .source_path
            .clone()
            .ok_or_else(|| format!("{name}: no class IRI in provenance.sourcePath"))?;
        let members = def
            .properties
            .into_iter()
            .map(|p| Member {
                id: p.id.0,
                value_type: shape_value_type(&p.property_type),
                target: None,
                required: !p.constraints.nullable,
                multiplicity: Multiplicity::One,
            })
            .chain(def.links.into_iter().map(|l| Member {
                id: l.id.0,
                value_type: ShapeValueType::TermRef,
                target: Some(l.target.0),
                required: l.cardinality.required,
                multiplicity: l.cardinality.to,
            }))
            .collect();
        let class = Class {
            iri,
            extends: def.extends.into_iter().map(|e| e.0).collect(),
            description: def.description.filter(|t| !t.trim().is_empty()),
            members,
        };
        if by_name.insert(name.clone(), class).is_some() {
            return Err(format!("{name} is imported twice"));
        }
    }
    Ok(by_name)
}

fn shape_of(name: &str, by_name: &BTreeMap<String, Class>) -> OntologyShape {
    struct Merged<'a> {
        value_type: ShapeValueType,
        target: Option<&'a str>,
        required: bool,
        multiplicity: Multiplicity,
    }
    let mut fields = vec![OntologyShapeField {
        field_id: "source_iri".to_owned(),
        value_type: ShapeValueType::Iri,
        target_term_id: None,
        min_count: WholeNumber(1),
        max_count: WholeNumber(1),
    }];
    let mut order: Vec<&str> = Vec::new();
    let mut merged: BTreeMap<&str, Merged<'_>> = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::from([name]);
    while let Some(node) = queue.pop_front() {
        if !visited.insert(node) {
            continue;
        }
        let Some(class) = by_name.get(node) else {
            continue;
        };
        for member in &class.members {
            if member.id == "source_iri" {
                continue;
            }
            if let Some(existing) = merged.get_mut(member.id.as_str()) {
                existing.required |= member.required;
                if existing.multiplicity == Multiplicity::Many
                    && member.multiplicity == Multiplicity::One
                {
                    existing.multiplicity = Multiplicity::One;
                    existing.value_type = member.value_type;
                    if member.target.is_some() {
                        existing.target = member.target.as_deref();
                    }
                }
            } else {
                order.push(member.id.as_str());
                merged.insert(
                    member.id.as_str(),
                    Merged {
                        value_type: member.value_type,
                        target: member.target.as_deref(),
                        required: member.required,
                        multiplicity: member.multiplicity,
                    },
                );
            }
        }
        queue.extend(class.extends.iter().map(String::as_str));
    }
    for id in order {
        let Some(member) = merged.get(id) else {
            continue;
        };
        if member.multiplicity != Multiplicity::One {
            continue;
        }
        fields.push(OntologyShapeField {
            field_id: id.to_owned(),
            value_type: member.value_type,
            target_term_id: member.target.map(term_of),
            min_count: WholeNumber(u64::from(member.required)),
            max_count: WholeNumber(1),
        });
    }
    let term = term_of(name);
    OntologyShape {
        shape_id: format!("shape.{}", term.trim_start_matches("norn.")),
        term_id: term,
        closed: true,
        fields,
    }
}

type LineageMap<'a> = BTreeMap<&'a str, BTreeSet<&'a str>>;

fn lineages<'a, A, H>(
    by_name: &'a BTreeMap<String, Class>,
    anchored: &BTreeMap<&'a str, A>,
    held: &BTreeMap<&'a str, H>,
) -> (LineageMap<'a>, LineageMap<'a>) {
    let mut reached = BTreeMap::new();
    let mut held_by = BTreeMap::new();
    for name in by_name.keys() {
        let mut seen = BTreeSet::new();
        let mut stack = vec![name.as_str()];
        let (mut found_anchors, mut found_held) = (BTreeSet::new(), BTreeSet::new());
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            if anchored.contains_key(node) {
                found_anchors.insert(node);
            }
            if held.contains_key(node) {
                found_held.insert(node);
            }
            if let Some(class) = by_name.get(node) {
                stack.extend(class.extends.iter().map(String::as_str));
            }
        }
        reached.insert(name.as_str(), found_anchors);
        held_by.insert(name.as_str(), found_held);
    }
    (reached, held_by)
}

fn validate_supersedes(anchors: &[OwlAnchor]) -> Result<(), String> {
    let by_class: BTreeMap<&str, &[String]> = anchors
        .iter()
        .map(|row| (row.class.as_str(), row.supersedes.as_slice()))
        .collect();
    for anchor in anchors {
        for superseded in &anchor.supersedes {
            if superseded == &anchor.class {
                return Err(format!("anchor <{}> cannot supersede itself", anchor.class));
            }
            if !by_class.contains_key(superseded.as_str()) {
                return Err(format!(
                    "anchor <{}> supersedes <{superseded}>, which is not an anchor",
                    anchor.class
                ));
            }
        }
    }
    let mut state: BTreeMap<&str, u8> = BTreeMap::new();
    for start in by_class.keys().copied() {
        if state.get(start).copied().unwrap_or(0) != 0 {
            continue;
        }
        let mut stack = vec![(start, 0_usize)];
        state.insert(start, 1);
        while let Some((node, next_idx)) = stack.last_mut() {
            let edges = by_class.get(*node).copied().unwrap_or(&[]);
            if let Some(target) = edges.get(*next_idx) {
                *next_idx = next_idx.saturating_add(1);
                match state.get(target.as_str()).copied().unwrap_or(0) {
                    1 => {
                        return Err(format!(
                            "anchor supersedes cycle involving <{node}> and <{target}>"
                        ));
                    }
                    0 => {
                        state.insert(target.as_str(), 1);
                        stack.push((target.as_str(), 0));
                    }
                    _ => {}
                }
            } else {
                state.insert(*node, 2);
                stack.pop();
            }
        }
    }
    Ok(())
}

/// Align `interfaces` (the OWL reader's vocabulary layer) with `alignment`.
///
/// # Errors
///
/// When an anchor names a class that was not imported or supersedes one
/// that is not an anchor, an interface is malformed, or two classes would
/// share a term id.
#[allow(
    clippy::too_many_lines,
    reason = "one pass builds findings, ontology pack and link pack"
)]
pub fn align(
    interfaces: &[ArtifactEnvelope],
    admission: &OntologySource,
    alignment: &OwlAlignment,
) -> Result<Aligned, String> {
    let by_name = classes(interfaces)?;
    let by_iri: BTreeMap<&str, &str> = by_name
        .iter()
        .map(|(name, class)| (class.iri.as_str(), name.as_str()))
        .collect();
    let mut anchored: BTreeMap<&str, &OwlAnchor> = BTreeMap::new();
    for anchor in &alignment.anchors {
        let name = by_iri
            .get(anchor.class.as_str())
            .ok_or_else(|| format!("anchor <{}> is not an imported class", anchor.class))?;
        if anchored.insert(name, anchor).is_some() {
            return Err(format!("anchor <{}> is listed twice", anchor.class));
        }
    }
    validate_supersedes(&alignment.anchors)?;
    let mut held: BTreeMap<&str, &OwlHeld> = BTreeMap::new();
    for row in &alignment.held {
        let name = by_iri
            .get(row.class.as_str())
            .ok_or_else(|| format!("held <{}> is not an imported class", row.class))?;
        if anchored.contains_key(name) || held.insert(name, row).is_some() {
            return Err(format!(
                "held <{}> is also an anchor or is listed twice",
                row.class
            ));
        }
    }
    let (reached, held_by) = lineages(&by_name, &anchored, &held);
    for (name, anchor) in &anchored {
        if let Some(via) = held_by.get(name).and_then(|set| set.first()) {
            return Err(format!(
                "anchor <{}> is held: its lineage reaches held {via}; anchor the part that conforms as its own class or drop the hold",
                anchor.class
            ));
        }
    }

    let mut findings = Vec::new();
    let mut outcome: BTreeMap<&str, (Vec<&OwlAnchor>, Vec<String>)> = BTreeMap::new();
    let mut held_out: BTreeMap<&str, (&OwlHeld, Vec<String>)> = BTreeMap::new();
    for (name, found) in &reached {
        let rows: Vec<&OwlAnchor> = found
            .iter()
            .filter_map(|n| anchored.get(n).copied())
            .collect();
        let (kept, set_aside): (Vec<&OwlAnchor>, Vec<&OwlAnchor>) = rows.iter().partition(|row| {
            !rows
                .iter()
                .any(|other| other.supersedes.iter().any(|c| c == &row.class))
        });
        let mut by_interface: BTreeMap<&str, &OwlAnchor> = BTreeMap::new();
        for row in &kept {
            by_interface.entry(row.interface.as_str()).or_insert(row);
        }
        let superseded: Vec<String> = set_aside
            .iter()
            .map(|row| row.interface.clone())
            .filter(|i| !by_interface.contains_key(i.as_str()))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if let Some(row) = held_by
            .get(name)
            .and_then(|set| set.first())
            .and_then(|via| held.get(via).copied())
        {
            let anchors: Vec<String> = by_interface.keys().map(|k| (*k).to_owned()).collect();
            held_out.insert(name, (row, anchors.clone()));
            findings.push(AlignmentFinding::Held {
                interface: (*name).to_owned(),
                via: row.class.clone(),
                anchors,
            });
            continue;
        }
        let finding = match by_interface.values().collect::<Vec<_>>().as_slice() {
            [] => AlignmentFinding::Gap {
                interface: (*name).to_owned(),
            },
            [row] => AlignmentFinding::Aligned {
                interface: (*name).to_owned(),
                anchor: row.interface.clone(),
                via: row.class.clone(),
                superseded: superseded.clone(),
            },
            several => AlignmentFinding::Conflict {
                interface: (*name).to_owned(),
                anchors: several.iter().map(|row| row.interface.clone()).collect(),
            },
        };
        outcome.insert(name, (by_interface.into_values().collect(), superseded));
        findings.push(finding);
    }
    findings.sort();

    let source = admission.source_id.as_str();
    let (mut terms, mut mappings, mut shapes) = (Vec::new(), Vec::new(), Vec::new());
    let mut term_ids = BTreeSet::new();
    for (name, class) in &by_name {
        let term = term_of(name);
        if !term_ids.insert(term.clone()) {
            return Err(format!("two classes share term id {term}"));
        }
        let local = name.rsplit_once('.').map_or(name.as_str(), |(_, l)| l);
        let definition = class.description.clone().unwrap_or_else(|| {
            format!(
                "The class <{}> of {source}, which gives it no definition.",
                class.iri
            )
        });
        terms.push(OntologyTerm {
            term_id: term.clone(),
            label: local.to_owned(),
            definition,
            term_kind: OntologyTermKind::Class,
            status: OntologyTermStatus::Active,
            semantic_authority: SemanticAuthority::SemanticOnly,
            parent_term_id: class.extends.first().map(|p| term_of(p)),
            superseded_by: None,
            domain_term_id: None,
        });
        shapes.push(shape_of(name, &by_name));
        mappings.push(OntologyMapping {
            mapping_id: format!("map.{}", term.trim_start_matches("norn.")),
            term_id: term,
            source_id: source.to_owned(),
            external_iri: class.iri.clone(),
            relation: MappingRelation::ExactMatch,
            justification:
                "The term is this class of the pinned release, imported by the OWL reader."
                    .to_owned(),
            evidence_refs: vec![source.to_owned()],
            confidence_basis_points: WholeNumber(10_000),
            reviewed_by: alignment.reviewed_by.clone(),
            reviewed_at: alignment.reviewed_at.clone(),
            superseded_by_mapping_id: None,
            ratified_by: Some(format!(
                "{} (generated term: the class itself)",
                crate::owl::OWL_READER_ADAPTER
            )),
            ratified_at: Some(alignment.reviewed_at.clone()),
        });
    }
    let pack = envelope(
        &alignment.pack_id,
        &format!("{source} classes imported by the OWL reader"),
        &OntologyPackRoot {
            pack_id: alignment.pack_id.clone(),
            pack_version: IrVersion01::V0_1,
            pack_kind: OntologyPackKind::Ontology,
            sources: vec![admission.clone()],
            terms,
            mappings,
            shapes,
            extensions: None,
        },
    )?;

    let (mut correspondences, mut residuals) = (Vec::new(), Vec::new());
    for (name, (row, anchors)) in &held_out {
        let via = by_iri.get(row.class.as_str()).copied().unwrap_or_default();
        let held_note = if via == *name {
            format!("Held out of the canon: {}", row.note)
        } else {
            format!("It specialises {via}, held out of the canon: {}", row.note)
        };
        let also = match anchors.as_slice() {
            [] => String::new(),
            [one] => format!(" Its lineage also reaches {one}."),
            several => format!(
                " Its lineage also reaches {}, which REA keeps disjoint and no precedence orders: a conflict beside the hold.",
                several.join(" and ")
            ),
        };
        residuals.push(LinkResidual {
            term_id: term_of(name),
            reason: ResidualReason::NonConforming,
            note: format!("{held_note}{also}"),
        });
    }
    for (name, (rows, superseded)) in &outcome {
        let term = term_of(name);
        match rows.as_slice() {
            [] => residuals.push(LinkResidual {
                term_id: term,
                reason: ResidualReason::CanonGap,
                note: "No anchor in its lineage: the alignment names it no agent, resource, economic event, commitment or claim.".to_owned(),
            }),
            [row] => {
                let set_aside = if superseded.is_empty() {
                    String::new()
                } else {
                    format!(" (precedence sets aside {})", superseded.join(", "))
                };
                let via = by_iri.get(row.class.as_str()).copied().unwrap_or_default();
                let reason = if via == *name {
                    row.justification.clone()
                } else {
                    format!("it specialises {via}. {}", row.justification)
                };
                correspondences.push(TermCorrespondence {
                    correspondence_id: format!("corr.{}", term.trim_start_matches("norn.")),
                    from_term_id: term,
                    relation: CorrespondenceRelation::SubsumedBy,
                    to_term_ids: vec![row.term.clone()],
                    justification: format!(
                        "Its lineage reaches {}{set_aside}: {reason}",
                        row.interface
                    ),
                    evidence_refs: vec![source.to_owned()],
                    confidence_basis_points: WholeNumber(7_000),
                    reviewed_by: alignment.reviewed_by.clone(),
                    reviewed_at: alignment.reviewed_at.clone(),
                    transform_ref: None,
                    ruling_ref: None,
                });
            }
            several => residuals.push(LinkResidual {
                term_id: term,
                reason: ResidualReason::NonConforming,
                note: format!(
                    "Its lineage reaches {}, which REA keeps disjoint and no precedence orders; never mapped to one of them.",
                    several
                        .iter()
                        .map(|r| r.interface.as_str())
                        .collect::<Vec<_>>()
                        .join(" and ")
                ),
            }),
        }
    }
    residuals.sort_by(|a, b| a.term_id.cmp(&b.term_id));
    let link = envelope(
        &alignment.link_id,
        &format!("{} to the Norn canon", alignment.pack_id),
        &OntologyLinkRoot {
            pack_id: alignment.link_id.clone(),
            pack_version: IrVersion01::V0_1,
            pack_kind: OntologyLinkKind::Link,
            from_pack: LinkedPack {
                pack_id: alignment.pack_id.clone(),
                version: "0.1.0".to_owned(),
            },
            to_pack: LinkedPack {
                pack_id: alignment.canon_pack.clone(),
                version: alignment.canon_version.clone(),
            },
            correspondences,
            residuals,
            extensions: None,
        },
    )?;
    Ok(Aligned {
        packs: vec![pack, link],
        findings,
    })
}
