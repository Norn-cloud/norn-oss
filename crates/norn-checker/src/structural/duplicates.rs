//! Non-trivial `STRUCT-FP-1` duplicate Object classification and auditable
//! `distinctFrom` waiver resolution (`#130`).

use std::collections::BTreeSet;

use norn_ir::{ConceptRole, InterfaceName, ObjectTypeDef, PropertyType};
use serde_json::{Value as JsonValue, json};

use super::entity;
use super::{
    BaseMatch, IrSurface, NearDuplicateMatch, StructuralCluster, StructuralIndex, UnitKey,
};

pub const NON_TRIVIAL_NEAR_DUPLICATE_BPS: u32 = 9_000;
pub const NON_TRIVIAL_MIN_MEMBERS: usize = 4;
const EXACT_SIMILARITY_BPS: u32 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NonTrivialDuplicateKind {
    CandidateExact,
    CandidateNear,
    BaseDuplicate,
}

impl NonTrivialDuplicateKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CandidateExact => "candidate_exact",
            Self::CandidateNear => "candidate_near",
            Self::BaseDuplicate => "base_duplicate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NonTrivialDuplicate {
    pub kind: NonTrivialDuplicateKind,
    pub left_id: String,
    pub right_id: String,
    pub similarity_bps: u32,
    pub waived: bool,
    pub waiver_reason: Option<String>,
    pub suggestion: String,
}

impl NonTrivialDuplicate {
    pub(super) fn new(
        kind: NonTrivialDuplicateKind,
        left_id: impl Into<String>,
        right_id: impl Into<String>,
        similarity_bps: u32,
        waiver_reason: Option<String>,
        suggestion: String,
    ) -> Self {
        Self {
            kind,
            left_id: left_id.into(),
            right_id: right_id.into(),
            similarity_bps,
            waived: waiver_reason.is_some(),
            waiver_reason,
            suggestion,
        }
    }

    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut val = json!({
            "kind": self.kind.as_str(),
            "leftId": self.left_id,
            "rightId": self.right_id,
            "similarityBps": self.similarity_bps,
            "waived": self.waived,
            "suggestion": self.suggestion,
        });
        if let (Some(reason), Some(map)) = (&self.waiver_reason, val.as_object_mut()) {
            map.insert("waiverReason".to_owned(), json!(reason));
        }
        val
    }
}

#[must_use]
pub(super) fn is_trivial_lookup(def: &ObjectTypeDef) -> bool {
    def.properties.len() <= 2
        && def.properties.iter().all(|p| {
            !matches!(
                p.property_type,
                PropertyType::Record { .. } | PropertyType::JsonExt { .. }
            )
        })
        && def.links.is_empty()
        && def.lifecycles.is_empty()
        && def.invariants.is_empty()
}

#[must_use]
pub(super) fn structural_member_count(def: &ObjectTypeDef) -> usize {
    def.properties
        .len()
        .saturating_add(def.links.len())
        .saturating_add(def.lifecycles.len())
        .saturating_add(def.invariants.len())
}

fn object_def<'a>(index: &'a StructuralIndex, id: &str) -> Option<&'a ObjectTypeDef> {
    index
        .units
        .get(&UnitKey {
            surface: IrSurface::Entity,
            id: id.to_owned(),
        })
        .and_then(entity::object_def)
}

fn waiver_for(owner: &ObjectTypeDef, target_id: &str) -> Option<String> {
    if owner.name.as_str() == target_id {
        return None;
    }
    owner.distinct_from.iter().find_map(|w| {
        (w.target.as_str() == target_id && w.target != owner.name)
            .then(|| w.reason.trim())
            .filter(|r| !r.is_empty())
            .map(str::to_owned)
    })
}

fn same_object_contract(c: &ObjectTypeDef, b: &ObjectTypeDef) -> bool {
    fn ifaces(d: &ObjectTypeDef) -> BTreeSet<&str> {
        d.implements.iter().map(InterfaceName::as_str).collect()
    }
    c.immutable == b.immutable
        && c.role.unwrap_or(ConceptRole::Thing) == b.role.unwrap_or(ConceptRole::Thing)
        && ifaces(c) == ifaces(b)
}

#[must_use]
pub(super) fn classify_non_trivial_duplicates(
    candidate: &StructuralIndex,
    base: &StructuralIndex,
    exact_clusters: &[StructuralCluster],
    near_duplicates: &[NearDuplicateMatch],
    base_matches: &[BaseMatch],
) -> Vec<NonTrivialDuplicate> {
    let mut findings = Vec::new();
    let cand_waiver = |l: &ObjectTypeDef, r: &ObjectTypeDef| {
        waiver_for(l, r.name.as_str()).or_else(|| waiver_for(r, l.name.as_str()))
    };
    for cluster in exact_clusters
        .iter()
        .filter(|c| c.surface == IrSurface::Entity)
    {
        for (idx, left_id) in cluster.members.iter().enumerate() {
            let Some(ld) = object_def(candidate, left_id).filter(|d| !is_trivial_lookup(d)) else {
                continue;
            };
            for right_id in cluster.members.iter().skip(idx.saturating_add(1)) {
                let Some(rd) = object_def(candidate, right_id).filter(|d| !is_trivial_lookup(d))
                else {
                    continue;
                };
                findings.push(NonTrivialDuplicate::new(
                    NonTrivialDuplicateKind::CandidateExact,
                    left_id,
                    right_id,
                    EXACT_SIMILARITY_BPS,
                    cand_waiver(ld, rd),
                    format!("Consolidate `{left_id}` and `{right_id}` into one shared Object, or add `distinctFrom: [{{ target: \"{right_id}\", reason: \"...\" }}]`"),
                ));
            }
        }
    }
    for m in near_duplicates.iter().filter(|m| {
        m.surface == IrSurface::Entity && m.similarity_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
    }) {
        let (Some(l), Some(r)) = (
            object_def(candidate, &m.left_id),
            object_def(candidate, &m.right_id),
        ) else {
            continue;
        };
        if is_trivial_lookup(l)
            || is_trivial_lookup(r)
            || structural_member_count(l) < NON_TRIVIAL_MIN_MEMBERS
            || structural_member_count(r) < NON_TRIVIAL_MIN_MEMBERS
        {
            continue;
        }
        findings.push(NonTrivialDuplicate::new(
            NonTrivialDuplicateKind::CandidateNear,
            &m.left_id,
            &m.right_id,
            m.similarity_bps,
            cand_waiver(l, r),
            format!("Consolidate `{}` and `{}` (or extract a shared supertype/interface), or add `distinctFrom: [{{ target: \"{}\", reason: \"...\" }}]`", m.left_id, m.right_id, m.right_id),
        ));
    }
    collect_base_duplicates(candidate, base, base_matches, &mut findings);
    findings.sort_by(|l, r| {
        (l.kind, l.left_id.as_str(), l.right_id.as_str()).cmp(&(
            r.kind,
            r.left_id.as_str(),
            r.right_id.as_str(),
        ))
    });
    findings
}

fn collect_base_duplicates(
    candidate: &StructuralIndex,
    base: &StructuralIndex,
    base_matches: &[BaseMatch],
    findings: &mut Vec<NonTrivialDuplicate>,
) {
    for m in base_matches
        .iter()
        .filter(|m| m.surface == IrSurface::Entity)
    {
        let (Some(cd), Some(bd)) = (
            object_def(candidate, &m.candidate_id),
            object_def(base, &m.base_id),
        ) else {
            continue;
        };
        if is_trivial_lookup(cd) || is_trivial_lookup(bd) || cd.extends.as_ref() == Some(&bd.name) {
            continue;
        }
        let high = m.similarity_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
            && m.base_coverage_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
            && structural_member_count(cd) >= NON_TRIVIAL_MIN_MEMBERS
            && structural_member_count(bd) >= NON_TRIVIAL_MIN_MEMBERS
            && same_object_contract(cd, bd);
        if m.similarity_bps == EXACT_SIMILARITY_BPS || high {
            findings.push(NonTrivialDuplicate::new(
                NonTrivialDuplicateKind::BaseDuplicate,
                &m.candidate_id,
                &m.base_id,
                m.similarity_bps,
                waiver_for(cd, bd.name.as_str()),
                format!(
                    "{}, or add `distinctFrom: [{{ target: \"{}\", reason: \"...\" }}]`",
                    m.suggestion, m.base_id
                ),
            ));
        }
    }
}
