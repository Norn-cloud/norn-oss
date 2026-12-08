//! Non-trivial `STRUCT-FP-1` duplicate Object classification and auditable
//! `distinctFrom` waiver resolution (`#130`).
//!
//! Tiny lookup-shaped Objects (`<= 2` scalar properties, `0` links, `0`
//! lifecycles, `0` invariants) stay fingerprinted and inspectable in
//! [`super::StructuralReport`] while never triggering high-severity clone
//! refusal. Non-trivial exact (`10,000 bps`), high-similarity (`>= 9,000 bps`,
//! `>= 4` structural members), and `--base` duplicates are surfaced in
//! `nonTrivialDuplicates` with fail-closed `distinctFrom` waiver resolution.

use std::collections::BTreeSet;

use norn_ir::{ConceptRole, InterfaceName, ObjectTypeDef, Property, PropertyType};
use serde_json::{Map, Value as JsonValue, json};

use super::entity;
use super::{
    BaseMatch, IrSurface, NearDuplicateMatch, StructuralCluster, StructuralIndex, UnitKey,
};

/// Minimum Aroma Jaccard / base-coverage score (90.00% = `9_000 bps`) for a
/// non-trivial near-duplicate or `--base` duplicate finding.
pub const NON_TRIVIAL_NEAR_DUPLICATE_BPS: u32 = 9_000;

/// Minimum structural member count (`properties + links + lifecycles + invariants`)
/// required for non-exact near-duplicate and `--base` coverage clone findings.
pub const NON_TRIVIAL_MIN_MEMBERS: usize = 4;

const EXACT_SIMILARITY_BPS: u32 = 10_000;

/// Classification of a non-trivial `STRUCT-FP-1` duplicate Object finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NonTrivialDuplicateKind {
    /// Exact alpha-equivalent duplicate (`10_000 bps`) between two candidate Objects.
    CandidateExact,
    /// High-similarity near-duplicate (`>= 9_000 bps`, `>= 4` structural members each).
    CandidateNear,
    /// Non-trivial duplicate of an installed `--base` Object (`10_000 bps` exact
    /// or `>= 9_000 bps` directional coverage against a `>= 4`-member base Object).
    BaseDuplicate,
}

impl NonTrivialDuplicateKind {
    /// Stable wire identifier for JSON reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CandidateExact => "candidate_exact",
            Self::CandidateNear => "candidate_near",
            Self::BaseDuplicate => "base_duplicate",
        }
    }
}

/// One non-trivial `STRUCT-FP-1` duplicate Object finding with waiver resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NonTrivialDuplicate {
    /// Duplicate classification (`candidate_exact`, `candidate_near`, `base_duplicate`).
    pub kind: NonTrivialDuplicateKind,
    /// Left candidate Object type name (or candidate Object for `base_duplicate`).
    pub left_id: String,
    /// Right candidate Object type name (or `--base` Object for `base_duplicate`).
    pub right_id: String,
    /// Similarity or directional base-coverage score in basis points.
    pub similarity_bps: u32,
    /// Whether an explicit, non-empty `distinctFrom` waiver covers this pair.
    pub waived: bool,
    /// Trimmed audit rationale from the covering `distinctFrom` waiver, if any.
    pub waiver_reason: Option<String>,
    /// Actionable consolidation or waiver guidance.
    pub suggestion: String,
}

impl NonTrivialDuplicate {
    /// Canonical `camelCase` JSON representation.
    #[must_use]
    pub fn to_json(&self) -> JsonValue {
        let mut map = Map::new();
        map.insert("kind".to_owned(), json!(self.kind.as_str()));
        map.insert("leftId".to_owned(), json!(self.left_id));
        map.insert("rightId".to_owned(), json!(self.right_id));
        map.insert("similarityBps".to_owned(), json!(self.similarity_bps));
        map.insert("waived".to_owned(), json!(self.waived));
        if let Some(reason) = &self.waiver_reason {
            map.insert("waiverReason".to_owned(), json!(reason));
        }
        map.insert("suggestion".to_owned(), json!(self.suggestion));
        JsonValue::Object(map)
    }
}

fn is_scalar_property(property: &Property) -> bool {
    !matches!(
        property.property_type,
        PropertyType::Record { .. } | PropertyType::JsonExt { .. }
    )
}

/// Returns `true` when `def` is a tiny lookup-shaped Object (`<= 2` scalar
/// properties, `0` links, `0` lifecycles, `0` invariants).
#[must_use]
pub(super) fn is_trivial_lookup(def: &ObjectTypeDef) -> bool {
    def.properties.len() <= 2
        && def.properties.iter().all(is_scalar_property)
        && def.links.is_empty()
        && def.lifecycles.is_empty()
        && def.invariants.is_empty()
}

/// Total count of structural members (`properties + links + lifecycles + invariants`).
#[must_use]
pub(super) fn structural_member_count(def: &ObjectTypeDef) -> usize {
    def.properties
        .len()
        .saturating_add(def.links.len())
        .saturating_add(def.lifecycles.len())
        .saturating_add(def.invariants.len())
}

fn object_def_by_id<'a>(index: &'a StructuralIndex, id: &str) -> Option<&'a ObjectTypeDef> {
    let key = UnitKey {
        surface: IrSurface::Entity,
        id: id.to_owned(),
    };
    index.units.get(&key).and_then(entity::object_def)
}

/// Fail-closed waiver check: blank reasons and self-waivers NEVER waive a clone.
fn waiver_for(owner: &ObjectTypeDef, target_id: &str) -> Option<String> {
    if owner.name.as_str() == target_id {
        return None;
    }
    owner.distinct_from.iter().find_map(|waiver| {
        if waiver.target.as_str() != target_id || waiver.target == owner.name {
            return None;
        }
        let reason = waiver.reason.trim();
        (!reason.is_empty()).then(|| reason.to_owned())
    })
}

fn candidate_waiver(left: &ObjectTypeDef, right: &ObjectTypeDef) -> Option<String> {
    waiver_for(left, right.name.as_str()).or_else(|| waiver_for(right, left.name.as_str()))
}

/// Classify non-trivial exact, near-duplicate, and `--base` Object clones and
/// resolve any explicit `distinctFrom` waivers.
#[must_use]
pub(super) fn classify_non_trivial_duplicates(
    candidate: &StructuralIndex,
    base: &StructuralIndex,
    exact_clusters: &[StructuralCluster],
    near_duplicates: &[NearDuplicateMatch],
    base_matches: &[BaseMatch],
) -> Vec<NonTrivialDuplicate> {
    let mut findings = Vec::new();
    collect_exact_duplicates(candidate, exact_clusters, &mut findings);
    collect_near_duplicates(candidate, near_duplicates, &mut findings);
    collect_base_duplicates(candidate, base, base_matches, &mut findings);
    findings.sort_by(|left, right| {
        (left.kind, left.left_id.as_str(), left.right_id.as_str()).cmp(&(
            right.kind,
            right.left_id.as_str(),
            right.right_id.as_str(),
        ))
    });
    findings
}

fn collect_exact_duplicates(
    candidate: &StructuralIndex,
    exact_clusters: &[StructuralCluster],
    findings: &mut Vec<NonTrivialDuplicate>,
) {
    for cluster in exact_clusters {
        if cluster.surface != IrSurface::Entity {
            continue;
        }
        for (idx, left_id) in cluster.members.iter().enumerate() {
            let Some(left_def) = object_def_by_id(candidate, left_id) else {
                continue;
            };
            if is_trivial_lookup(left_def) {
                continue;
            }
            for right_id in cluster.members.iter().skip(idx.saturating_add(1)) {
                let Some(right_def) = object_def_by_id(candidate, right_id) else {
                    continue;
                };
                if is_trivial_lookup(right_def) {
                    continue;
                }
                let waiver_reason = candidate_waiver(left_def, right_def);
                findings.push(NonTrivialDuplicate {
                    kind: NonTrivialDuplicateKind::CandidateExact,
                    left_id: left_id.clone(),
                    right_id: right_id.clone(),
                    similarity_bps: EXACT_SIMILARITY_BPS,
                    waived: waiver_reason.is_some(),
                    waiver_reason,
                    suggestion: format!(
                        "Consolidate `{left_id}` and `{right_id}` into one shared Object, or add `distinctFrom: [{{ target: \"{right_id}\", reason: \"...\" }}]`"
                    ),
                });
            }
        }
    }
}

fn collect_near_duplicates(
    candidate: &StructuralIndex,
    near_duplicates: &[NearDuplicateMatch],
    findings: &mut Vec<NonTrivialDuplicate>,
) {
    for matched in near_duplicates {
        if matched.surface != IrSurface::Entity
            || matched.similarity_bps < NON_TRIVIAL_NEAR_DUPLICATE_BPS
        {
            continue;
        }
        let (Some(left_def), Some(right_def)) = (
            object_def_by_id(candidate, &matched.left_id),
            object_def_by_id(candidate, &matched.right_id),
        ) else {
            continue;
        };
        if is_trivial_lookup(left_def)
            || is_trivial_lookup(right_def)
            || structural_member_count(left_def) < NON_TRIVIAL_MIN_MEMBERS
            || structural_member_count(right_def) < NON_TRIVIAL_MIN_MEMBERS
        {
            continue;
        }
        let waiver_reason = candidate_waiver(left_def, right_def);
        findings.push(NonTrivialDuplicate {
            kind: NonTrivialDuplicateKind::CandidateNear,
            left_id: matched.left_id.clone(),
            right_id: matched.right_id.clone(),
            similarity_bps: matched.similarity_bps,
            waived: waiver_reason.is_some(),
            waiver_reason,
            suggestion: format!(
                "Consolidate `{}` and `{}` (or extract a shared supertype/interface), or add `distinctFrom: [{{ target: \"{}\", reason: \"...\" }}]`",
                matched.left_id, matched.right_id, matched.right_id
            ),
        });
    }
}

fn same_object_contract(candidate: &ObjectTypeDef, base: &ObjectTypeDef) -> bool {
    let candidate_role = candidate.role.unwrap_or(ConceptRole::Thing);
    let base_role = base.role.unwrap_or(ConceptRole::Thing);
    let candidate_ifaces: BTreeSet<&str> = candidate
        .implements
        .iter()
        .map(InterfaceName::as_str)
        .collect();
    let base_ifaces: BTreeSet<&str> = base.implements.iter().map(InterfaceName::as_str).collect();
    candidate.immutable == base.immutable
        && candidate_role == base_role
        && candidate_ifaces == base_ifaces
}

fn collect_base_duplicates(
    candidate: &StructuralIndex,
    base: &StructuralIndex,
    base_matches: &[BaseMatch],
    findings: &mut Vec<NonTrivialDuplicate>,
) {
    for matched in base_matches {
        if matched.surface != IrSurface::Entity {
            continue;
        }
        let (Some(candidate_def), Some(base_def)) = (
            object_def_by_id(candidate, &matched.candidate_id),
            object_def_by_id(base, &matched.base_id),
        ) else {
            continue;
        };
        if is_trivial_lookup(candidate_def)
            || is_trivial_lookup(base_def)
            || candidate_def.extends.as_ref() == Some(&base_def.name)
        {
            continue;
        }
        let is_exact = matched.similarity_bps == EXACT_SIMILARITY_BPS;
        let is_high_similarity = matched.similarity_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
            && matched.base_coverage_bps >= NON_TRIVIAL_NEAR_DUPLICATE_BPS
            && structural_member_count(candidate_def) >= NON_TRIVIAL_MIN_MEMBERS
            && structural_member_count(base_def) >= NON_TRIVIAL_MIN_MEMBERS
            && same_object_contract(candidate_def, base_def);
        if !is_exact && !is_high_similarity {
            continue;
        }
        let waiver_reason = waiver_for(candidate_def, base_def.name.as_str());
        findings.push(NonTrivialDuplicate {
            kind: NonTrivialDuplicateKind::BaseDuplicate,
            left_id: matched.candidate_id.clone(),
            right_id: matched.base_id.clone(),
            similarity_bps: matched.similarity_bps,
            waived: waiver_reason.is_some(),
            waiver_reason,
            suggestion: format!(
                "{}, or add `distinctFrom: [{{ target: \"{}\", reason: \"...\" }}]`",
                matched.suggestion, matched.base_id
            ),
        });
    }
}
