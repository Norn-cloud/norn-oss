#![doc = " Open-world assumption (OWA) claim & evidence graph IR and the unified"]
#![doc = " [`EpistemicEnvelope`] separating certified closed-world Ring-0 truth from"]
#![doc = " open-world frontier signals."]
#![doc = ""]
#![doc = " Claims carry bitemporal stamps (phenomenon time `occurred_on` and result"]
#![doc = " time `recorded_at`), verbatim evidence digests, source provenance, and exact"]
#![doc = " basis-point confidence (`0..=10_000`, never floats). Closed semantic edges"]
#![doc = " ([`OwaEdgeKind`]) relate claims so unresolved contradictions can be"]
#![doc = " deterministically surfaced to LCWA closure checks and pre-flight"]
#![doc = " answerability grading."]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

use crate::canonical::{CanonicalJsonError, canonical_json_of, domain_hash_hex};
use crate::provenance::{FactRef, SourceRecordRef, UtcTimestamp};
use crate::v2::closure::{ClosureMode, CoverageGap, Watermark};
use crate::{PropertyId, RuntimeValue};

#[doc = " Maximum basis-point confidence (`100.00%`)."]
pub const MAX_CONFIDENCE_BPS: u16 = 10_000;

const OWA_CLAIM_DIGEST_DOMAIN: &[u8] = b"norn.owa.claim.v1\0";
const OWA_CLAIM_GRAPH_DIGEST_DOMAIN: &[u8] = b"norn.owa.claim_graph.v1\0";

#[doc = " One evidence-backed open-world assertion about a subject's property or fact."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwaClaim {
    #[doc = " Stable claim identifier within the graph."]
    pub claim_id: String,
    #[doc = " Object type name the claim refers to (e.g. `commerce.SalesOrder`)."]
    pub subject_type: String,
    #[doc = " Subject identity key within `subject_type`."]
    pub subject_id: String,
    #[doc = " Property or relation predicate asserted for the subject."]
    pub predicate: String,
    #[doc = " Exact typed value asserted by this claim."]
    pub value: RuntimeValue,
    #[doc = " Phenomenon time: when the asserted fact occurred in the world."]
    pub occurred_on: UtcTimestamp,
    #[doc = " Result time: when the system recorded this observation."]
    pub recorded_at: UtcTimestamp,
    #[doc = " Verbatim digest of the supporting evidence excerpt or payload."]
    pub evidence_digest: String,
    #[doc = " External source record that produced the observation."]
    pub source_ref: SourceRecordRef,
    #[doc = " Exact confidence in basis points (`0..=10_000`)."]
    #[serde(deserialize_with = "deserialize_confidence_bps")]
    #[schemars(range(max = 10_000))]
    pub confidence_bps: u16,
}

fn deserialize_confidence_bps<'de, D>(deserializer: D) -> Result<u16, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = u16::deserialize(deserializer)?;
    if value > MAX_CONFIDENCE_BPS {
        return Err(serde::de::Error::custom(format!(
            "confidenceBps {value} exceeds maximum {MAX_CONFIDENCE_BPS}"
        )));
    }
    Ok(value)
}

impl OwaClaim {
    #[doc = " Validate that this claim satisfies closed basis-point bounds."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns an error string when `confidence_bps` exceeds [`MAX_CONFIDENCE_BPS`]."]
    pub fn validate(&self) -> Result<(), String> {
        if self.confidence_bps > MAX_CONFIDENCE_BPS {
            return Err(format!(
                "confidenceBps {} exceeds maximum {MAX_CONFIDENCE_BPS}",
                self.confidence_bps
            ));
        }
        Ok(())
    }

    #[doc = " Canonical domain-separated SHA-256 hex digest of this claim."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`CanonicalJsonError`] if the claim cannot be canonically encoded."]
    pub fn canonical_digest(&self) -> Result<String, CanonicalJsonError> {
        domain_hash_hex(OWA_CLAIM_DIGEST_DOMAIN, self)
    }
}

#[doc = " Closed vocabulary of directed semantic relations between [`OwaClaim`]s."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum OwaEdgeKind {
    #[doc = " `from_claim_id` replaces or resolves `to_claim_id` (e.g. steward resolution)."]
    Supersedes,
    #[doc = " `from_claim_id` asserts a fact incompatible with `to_claim_id`."]
    Contradicts,
    #[doc = " `from_claim_id` narrows or adds precision to `to_claim_id`."]
    Refines,
    #[doc = " `from_claim_id` corroborates `to_claim_id` with additional evidence."]
    Supports,
}

#[doc = " A directed semantic edge connecting two claims in an [`OwaClaimGraph`]."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwaEdge {
    #[doc = " Originating claim identifier."]
    pub from_claim_id: String,
    #[doc = " Target claim identifier."]
    pub to_claim_id: String,
    #[doc = " Closed semantic edge kind."]
    pub kind: OwaEdgeKind,
    #[doc = " Optional human/steward rationale for the edge."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
    #[doc = " Optional result time when the edge was recorded."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_at: Option<UtcTimestamp>,
}

#[doc = " Deterministic open-world claim and evidence graph."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwaClaimGraph {
    #[doc = " Open-world claims in this graph."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claims: Vec<OwaClaim>,
    #[doc = " Directed semantic edges relating claims in this graph."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<OwaEdge>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CanonicalClaimGraph<'a> {
    claims: Vec<&'a OwaClaim>,
    edges: Vec<&'a OwaEdge>,
}

fn cyclic_supersession_nodes<'a>(
    nodes: &BTreeSet<&'a str>,
    outgoing: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    incoming: &BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> BTreeSet<&'a str> {
    let mut visited: BTreeSet<&'a str> = BTreeSet::new();
    let mut order: Vec<&'a str> = Vec::with_capacity(nodes.len());
    for &start in nodes {
        if visited.contains(start) {
            continue;
        }
        let mut stack: Vec<(&'a str, bool)> = vec![(start, false)];
        while let Some((node, expanded)) = stack.pop() {
            if expanded {
                order.push(node);
                continue;
            }
            if !visited.insert(node) {
                continue;
            }
            stack.push((node, true));
            if let Some(neighbors) = outgoing.get(node) {
                for &next in neighbors {
                    if !visited.contains(next) {
                        stack.push((next, false));
                    }
                }
            }
        }
    }

    let mut assigned: BTreeSet<&'a str> = BTreeSet::new();
    let mut cyclic: BTreeSet<&'a str> = BTreeSet::new();
    while let Some(root) = order.pop() {
        if !assigned.insert(root) {
            continue;
        }
        let mut component: Vec<&'a str> = Vec::new();
        let mut queue: VecDeque<&'a str> = VecDeque::from([root]);
        while let Some(node) = queue.pop_front() {
            component.push(node);
            if let Some(preds) = incoming.get(node) {
                for &prev in preds {
                    if assigned.insert(prev) {
                        queue.push_back(prev);
                    }
                }
            }
        }
        let has_self_loop = outgoing
            .get(root)
            .is_some_and(|targets| targets.contains(root));
        if component.len() > 1 || has_self_loop {
            cyclic.extend(component);
        }
    }
    cyclic
}

fn canonical_sorted_dedup<T: Serialize>(items: &[T]) -> Result<Vec<&T>, CanonicalJsonError> {
    let mut keyed: Vec<(Vec<u8>, &T)> = items
        .iter()
        .map(|item| Ok((canonical_json_of(item)?, item)))
        .collect::<Result<_, CanonicalJsonError>>()?;
    keyed.sort_by(|left, right| left.0.cmp(&right.0));
    keyed.dedup_by(|left, right| left.0 == right.0);
    Ok(keyed.into_iter().map(|(_, item)| item).collect())
}

impl OwaClaimGraph {
    #[doc = " Look up a claim by its `claim_id`."]
    #[must_use]
    pub fn claim(&self, claim_id: &str) -> Option<&OwaClaim> {
        self.claims.iter().find(|claim| claim.claim_id == claim_id)
    }

    #[doc = " Return the set of claim ids that have been cleanly superseded by an"]
    #[doc = " active (unsuperseded) resolution claim present in this graph."]
    #[doc = ""]
    #[doc = " Dangling `Supersedes` edges (whose `from_claim_id` or `to_claim_id` is"]
    #[doc = " absent from `claims`), self-loops (`Supersedes(c, c)`), and mutual"]
    #[doc = " supersession cycles fail closed and do **not** allow cyclic or missing"]
    #[doc = " claims to resolve contradictions—even when reachable from an acyclic"]
    #[doc = " head."]
    #[must_use]
    pub fn superseded_claim_ids(&self) -> BTreeSet<&str> {
        let known: BTreeSet<&str> = self
            .claims
            .iter()
            .map(|claim| claim.claim_id.as_str())
            .collect();
        let mut nodes: BTreeSet<&str> = BTreeSet::new();
        let mut outgoing: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        let mut incoming: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();

        for edge in &self.edges {
            if edge.kind != OwaEdgeKind::Supersedes {
                continue;
            }
            let from = edge.from_claim_id.as_str();
            let to = edge.to_claim_id.as_str();
            if !known.contains(from) || !known.contains(to) {
                continue;
            }
            nodes.insert(from);
            nodes.insert(to);
            outgoing.entry(from).or_default().insert(to);
            incoming.entry(to).or_default().insert(from);
        }

        let cyclic = cyclic_supersession_nodes(&nodes, &outgoing, &incoming);

        let mut queue: VecDeque<&str> = outgoing
            .keys()
            .copied()
            .filter(|from| {
                !cyclic.contains(from) && incoming.get(from).is_none_or(BTreeSet::is_empty)
            })
            .collect();
        let mut superseded: BTreeSet<&str> = BTreeSet::new();

        while let Some(node) = queue.pop_front() {
            if cyclic.contains(node) {
                continue;
            }
            if let Some(targets) = outgoing.get(node) {
                for &target in targets {
                    if cyclic.contains(target) {
                        continue;
                    }
                    if superseded.insert(target) {
                        queue.push_back(target);
                    }
                }
            }
        }

        superseded
    }

    #[doc = " Return every `Contradicts` edge whose endpoints have not been"]
    #[doc = " superseded by a later active resolution claim, sorted and deduplicated"]
    #[doc = " deterministically."]
    #[must_use]
    pub fn unresolved_contradictions(&self) -> Vec<&OwaEdge> {
        let superseded = self.superseded_claim_ids();
        let mut unresolved: Vec<&OwaEdge> = self
            .edges
            .iter()
            .filter(|edge| {
                edge.kind == OwaEdgeKind::Contradicts
                    && !superseded.contains(edge.from_claim_id.as_str())
                    && !superseded.contains(edge.to_claim_id.as_str())
            })
            .collect();
        unresolved.sort();
        unresolved.dedup();
        unresolved
    }

    #[doc = " Whether any unresolved `Contradicts` edge references a claim id that is"]
    #[doc = " absent from `claims`."]
    #[must_use]
    pub fn has_dangling_unresolved_contradictions(&self) -> bool {
        let known: BTreeSet<&str> = self
            .claims
            .iter()
            .map(|claim| claim.claim_id.as_str())
            .collect();
        self.unresolved_contradictions().into_iter().any(|edge| {
            !known.contains(edge.from_claim_id.as_str())
                || !known.contains(edge.to_claim_id.as_str())
        })
    }

    #[doc = " Return every unresolved `Contradicts` edge touching `subject_type`,"]
    #[doc = " sorted and deduplicated deterministically."]
    #[doc = ""]
    #[doc = " Duplicate `claim_id`s retain every affected `subject_type`. Any"]
    #[doc = " unresolved `Contradicts` edge whose endpoints are both absent from"]
    #[doc = " `claims` cannot be narrowed to a specific `subject_type` and therefore"]
    #[doc = " fails closed for every `subject_type`."]
    #[must_use]
    pub fn unresolved_contradictions_for_subject_type(&self, subject_type: &str) -> Vec<&OwaEdge> {
        let mut claims_by_id: BTreeMap<&str, Vec<&OwaClaim>> = BTreeMap::new();
        for claim in &self.claims {
            claims_by_id
                .entry(claim.claim_id.as_str())
                .or_default()
                .push(claim);
        }
        self.unresolved_contradictions()
            .into_iter()
            .filter(|edge| {
                let from_claims = claims_by_id
                    .get(edge.from_claim_id.as_str())
                    .map(Vec::as_slice);
                let to_claims = claims_by_id
                    .get(edge.to_claim_id.as_str())
                    .map(Vec::as_slice);
                if from_claims.is_none() && to_claims.is_none() {
                    return true;
                }
                let touches = |claims: Option<&[&OwaClaim]>| {
                    claims.is_some_and(|list| {
                        list.iter().any(|claim| claim.subject_type == subject_type)
                    })
                };
                touches(from_claims) || touches(to_claims)
            })
            .collect()
    }

    #[doc = " Whether any unresolved `Contradicts` edge touches `subject_type` (or"]
    #[doc = " fails closed due to an unscoped dangling contradiction with unknown"]
    #[doc = " claims on both endpoints)."]
    #[must_use]
    pub fn has_unresolved_contradiction_for(&self, subject_type: &str) -> bool {
        !self
            .unresolved_contradictions_for_subject_type(subject_type)
            .is_empty()
    }

    #[doc = " Order-independent canonical SHA-256 hex digest of this claim graph."]
    #[doc = ""]
    #[doc = " Claims and edges are canonically sorted (including canonical `value`"]
    #[doc = " encoding) and deduplicated before hashing so insertion order and"]
    #[doc = " duplicate entries never change the digest."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Returns [`CanonicalJsonError`] if the graph cannot be canonically encoded."]
    pub fn graph_digest(&self) -> Result<String, CanonicalJsonError> {
        let claims = canonical_sorted_dedup(&self.claims)?;
        let edges = canonical_sorted_dedup(&self.edges)?;
        let canonical = CanonicalClaimGraph { claims, edges };
        domain_hash_hex(OWA_CLAIM_GRAPH_DIGEST_DOMAIN, &canonical)
    }
}

#[doc = " Ring-0 certified closed-world payload, stamped with completeness, closure"]
#[doc = " mode, definition pin, and optional source watermark."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>")
)]
pub struct ClosedWorldCore<T> {
    #[doc = " Certified Ring-0 value or projection payload."]
    pub payload: T,
    #[doc = " Whether every contributing slice was closed and complete."]
    pub complete: bool,
    #[doc = " Declared closure mode of the core slice."]
    #[serde(default)]
    pub closure_mode: ClosureMode,
    #[doc = " Optional artifact-set or definition digest pinning this core result."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition_pin: Option<String>,
    #[doc = " Optional freshness watermark of federated sources backing the core."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark: Option<Watermark>,
}

#[doc = " One row quarantined out of the certified closed-world core."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuarantinedRow {
    #[doc = " Object type the quarantined row targeted."]
    pub object_type: String,
    #[doc = " Identity key or locator of the quarantined row."]
    pub row_key: String,
    #[doc = " Stable reason code explaining quarantine isolation."]
    pub reason_code: String,
    #[doc = " Optional external source record that produced the row."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_ref: Option<SourceRecordRef>,
    #[doc = " Optional digest of the quarantined raw evidence."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_digest: Option<String>,
}

crate::members::ir_types! {
    #[doc = " SOURCE-AGREE-1: what one source reported for a partition source, and the"]
    #[doc = " version that recorded it."]
    #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct SourceClaim {
        #[doc = " The reporting source system (`SourceRecordRef::system`)."]
        pub system: String,
        #[doc = " The reported code, or `None` for null."]
        opt pub value: String,
        #[doc = " The version that recorded it (its commit)."]
        pub fact: FactRef,
    }
}

#[doc = " A cross-source disagreement recorded on a subject's property (such as"]
#[doc = " currency, unit, or basis)."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceDisagreementRecord {
    #[doc = " Affected object type."]
    pub object_type: String,
    #[doc = " Subject identity key."]
    pub subject_id: String,
    #[doc = " Disagreed property (such as currency, unit, or basis)."]
    pub property: PropertyId,
    #[doc = " Earlier version's source claim."]
    pub earlier: SourceClaim,
    #[doc = " Later conflicting source claim."]
    pub later: SourceClaim,
}

#[doc = " Uncertified open-world frontier signals kept strictly separate from"]
#[doc = " [`ClosedWorldCore`]."]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenWorldFrontier {
    #[doc = " Unresolved `Contradicts` edges from the OWA claim graph."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresolved_contradictions: Vec<OwaEdge>,
    #[doc = " Count of `NeedsReview` proposals awaiting human or steward review."]
    #[serde(default)]
    pub needs_review_count: u64,
    #[doc = " Rows quarantined out of the certified closed-world core."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quarantined_rows: Vec<QuarantinedRow>,
    #[doc = " Recorded cross-source disagreements."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub source_disagreements: Vec<SourceDisagreementRecord>,
    #[doc = " Explicit semantic coverage gaps from declared-fact projections."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gaps: Vec<CoverageGap>,
}

impl OpenWorldFrontier {
    #[doc = " Build an open-world frontier seeded with the unresolved contradictions"]
    #[doc = " of `graph`."]
    #[must_use]
    pub fn from_claim_graph(graph: &OwaClaimGraph) -> Self {
        Self {
            unresolved_contradictions: graph
                .unresolved_contradictions()
                .into_iter()
                .cloned()
                .collect(),
            needs_review_count: 0,
            quarantined_rows: Vec::new(),
            source_disagreements: Vec::new(),
            gaps: Vec::new(),
        }
    }

    #[doc = " Whether the open-world frontier has zero contradictions, review items,"]
    #[doc = " quarantined rows, source disagreements, and coverage gaps."]
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.unresolved_contradictions.is_empty()
            && self.needs_review_count == 0
            && self.quarantined_rows.is_empty()
            && self.source_disagreements.is_empty()
            && self.gaps.is_empty()
    }
}

#[doc = " Unified epistemic envelope partitioning certified Ring-0 closed-world"]
#[doc = " truth (`closedWorldCore`) from uncertified open-world frontier signals"]
#[doc = " (`openWorldFrontier`)."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    rename_all = "camelCase",
    deny_unknown_fields,
    bound(serialize = "T: Serialize", deserialize = "T: Deserialize<'de>")
)]
pub struct EpistemicEnvelope<T> {
    #[doc = " Certified closed-world core payload and completeness metadata."]
    pub closed_world_core: ClosedWorldCore<T>,
    #[doc = " Uncertified open-world frontier signals."]
    pub open_world_frontier: OpenWorldFrontier,
}

impl<T> EpistemicEnvelope<T> {
    #[doc = " Construct an epistemic envelope from a closed-world core and an"]
    #[doc = " open-world frontier."]
    #[must_use]
    pub const fn new(
        closed_world_core: ClosedWorldCore<T>,
        open_world_frontier: OpenWorldFrontier,
    ) -> Self {
        Self {
            closed_world_core,
            open_world_frontier,
        }
    }

    #[doc = " Whether this envelope is strictly closed: complete core, `Closed` mode,"]
    #[doc = " and a completely clean open-world frontier."]
    #[must_use]
    pub fn is_strictly_closed(&self) -> bool {
        self.closed_world_core.complete
            && self.closed_world_core.closure_mode == ClosureMode::Closed
            && self.open_world_frontier.is_clean()
    }

    #[doc = " Effective closure mode after accounting for incomplete core flags and"]
    #[doc = " open-world frontier signals (unresolved contradictions, pending reviews,"]
    #[doc = " quarantined rows, source disagreements, and declared coverage gaps)."]
    #[must_use]
    pub fn effective_closure_mode(&self) -> ClosureMode {
        match self.closed_world_core.closure_mode {
            ClosureMode::Closed
                if !self.closed_world_core.complete || !self.open_world_frontier.is_clean() =>
            {
                ClosureMode::Partial
            }
            ClosureMode::Closed => ClosureMode::Closed,
            ClosureMode::Partial => ClosureMode::Partial,
            ClosureMode::Open => ClosureMode::Open,
        }
    }
}

#[doc = " Emit the JSON Schema for [`OwaClaimGraph`]."]
#[must_use]
pub fn owa_claim_graph_schema() -> Schema {
    schema_for!(OwaClaimGraph)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_claim(
        claim_id: &str,
        subject_type: &str,
        subject_id: &str,
        predicate: &str,
        value: &str,
        recorded_at: &str,
    ) -> OwaClaim {
        OwaClaim {
            claim_id: claim_id.to_owned(),
            subject_type: subject_type.to_owned(),
            subject_id: subject_id.to_owned(),
            predicate: predicate.to_owned(),
            value: RuntimeValue::String(value.to_owned()),
            occurred_on: UtcTimestamp("2026-10-01T08:00:00Z".to_owned()),
            recorded_at: UtcTimestamp(recorded_at.to_owned()),
            evidence_digest: format!("sha256:evidence-{claim_id}"),
            source_ref: SourceRecordRef::new("erp", format!("Order/{subject_id}")),
            confidence_bps: 9_500,
        }
    }

    fn edge(from: &str, to: &str, kind: OwaEdgeKind) -> OwaEdge {
        OwaEdge {
            from_claim_id: from.to_owned(),
            to_claim_id: to.to_owned(),
            kind,
            rationale: None,
            recorded_at: Some(UtcTimestamp("2026-10-01T10:00:00Z".to_owned())),
        }
    }

    #[test]
    fn unresolved_contradictions_clear_after_steward_supersession() {
        let mut graph = OwaClaimGraph {
            claims: vec![
                sample_claim(
                    "c1",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "shipped",
                    "2026-10-01T09:00:00Z",
                ),
                sample_claim(
                    "c2",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "cancelled",
                    "2026-10-01T09:05:00Z",
                ),
            ],
            edges: vec![edge("c1", "c2", OwaEdgeKind::Contradicts)],
        };

        assert_eq!(graph.unresolved_contradictions().len(), 1);
        assert!(graph.has_unresolved_contradiction_for("commerce.Order"));
        assert!(!graph.has_unresolved_contradiction_for("commerce.Invoice"));

        graph.claims.push(sample_claim(
            "c3",
            "commerce.Order",
            "ORD-1",
            "status",
            "shipped",
            "2026-10-01T11:00:00Z",
        ));
        graph.edges.push(edge("c3", "c2", OwaEdgeKind::Supersedes));
        graph.edges.push(edge("c3", "c1", OwaEdgeKind::Supports));

        assert!(graph.superseded_claim_ids().contains("c2"));
        assert_eq!(graph.unresolved_contradictions(), Vec::<&OwaEdge>::new());
        assert!(!graph.has_unresolved_contradiction_for("commerce.Order"));
    }

    #[test]
    fn dangling_and_cyclic_supersession_fail_closed() {
        let dangling = OwaClaimGraph {
            claims: vec![
                sample_claim(
                    "c1",
                    "commerce.Order",
                    "ORD-1",
                    "amount",
                    "100",
                    "2026-10-01T09:00:00Z",
                ),
                sample_claim(
                    "c2",
                    "commerce.Order",
                    "ORD-1",
                    "amount",
                    "120",
                    "2026-10-01T09:05:00Z",
                ),
            ],
            edges: vec![
                edge("c1", "c2", OwaEdgeKind::Contradicts),
                edge("ghost", "c2", OwaEdgeKind::Supersedes),
            ],
        };
        assert_eq!(dangling.unresolved_contradictions().len(), 1);

        let cyclic = OwaClaimGraph {
            claims: dangling.claims,
            edges: vec![
                edge("c1", "c2", OwaEdgeKind::Contradicts),
                edge("c1", "c2", OwaEdgeKind::Supersedes),
                edge("c2", "c1", OwaEdgeKind::Supersedes),
            ],
        };
        assert_eq!(cyclic.superseded_claim_ids(), BTreeSet::new());
        assert_eq!(cyclic.unresolved_contradictions().len(), 1);
    }

    #[test]
    fn graph_digest_is_order_independent_and_schema_emits() {
        let c1 = sample_claim(
            "c1",
            "commerce.Order",
            "ORD-1",
            "status",
            "open",
            "2026-10-01T09:00:00Z",
        );
        let c2 = sample_claim(
            "c2",
            "commerce.Order",
            "ORD-1",
            "status",
            "closed",
            "2026-10-01T09:10:00Z",
        );
        let e1 = edge("c1", "c2", OwaEdgeKind::Contradicts);
        let e2 = edge("c2", "c1", OwaEdgeKind::Refines);

        let g_a = OwaClaimGraph {
            claims: vec![c1.clone(), c2.clone()],
            edges: vec![e1.clone(), e2.clone()],
        };
        let g_b = OwaClaimGraph {
            claims: vec![c2, c1],
            edges: vec![e2, e1],
        };

        let digest_a = g_a.graph_digest().expect("canonical graph digest");
        let digest_b = g_b.graph_digest().expect("canonical graph digest");
        assert_eq!(digest_a, digest_b);
        assert_eq!(digest_a.len(), 64);
        assert!(owa_claim_graph_schema().as_object().is_some());
    }

    #[test]
    fn epistemic_envelope_partitions_core_and_frontier_and_roundtrips() {
        let core = ClosedWorldCore {
            payload: vec!["ORD-1".to_owned()],
            complete: true,
            closure_mode: ClosureMode::Closed,
            definition_pin: Some("sha256:def-pin-1".to_owned()),
            watermark: Some(Watermark {
                as_of: 1_760_000_000_000,
                max_lag_ms: 5_000,
            }),
        };
        let clean = EpistemicEnvelope::new(core.clone(), OpenWorldFrontier::default());
        assert!(clean.is_strictly_closed());
        assert_eq!(clean.effective_closure_mode(), ClosureMode::Closed);

        let frontier = OpenWorldFrontier {
            unresolved_contradictions: vec![edge("c1", "c2", OwaEdgeKind::Contradicts)],
            needs_review_count: 2,
            quarantined_rows: vec![QuarantinedRow {
                object_type: "commerce.Order".to_owned(),
                row_key: "ORD-9".to_owned(),
                reason_code: "identity.collision".to_owned(),
                source_ref: Some(SourceRecordRef::new("erp", "Order/ORD-9")),
                evidence_digest: Some("sha256:raw-row-9".to_owned()),
            }],
            source_disagreements: vec![SourceDisagreementRecord {
                object_type: "commerce.Order".to_owned(),
                subject_id: "ORD-2".to_owned(),
                property: PropertyId("currency".to_owned()),
                earlier: SourceClaim {
                    system: "erp".to_owned(),
                    value: Some("USD".to_owned()),
                    fact: FactRef::new("commerce.Order", "ORD-2", 1),
                },
                later: SourceClaim {
                    system: "billing".to_owned(),
                    value: Some("EUR".to_owned()),
                    fact: FactRef::new("commerce.Order", "ORD-2", 2),
                },
            }],
            gaps: vec![CoverageGap::Expressions, CoverageGap::RecordCardinality],
        };

        let env = EpistemicEnvelope::new(core, frontier);
        assert!(!env.is_strictly_closed());
        assert_eq!(env.effective_closure_mode(), ClosureMode::Partial);

        let wire = serde_json::to_value(&env).expect("serialize envelope");
        assert!(wire.get("closedWorldCore").is_some());
        assert!(wire.get("openWorldFrontier").is_some());
        let decoded: EpistemicEnvelope<Vec<String>> =
            serde_json::from_value(wire).expect("deserialize envelope");
        assert_eq!(decoded, env);
        assert!(
            schema_for!(EpistemicEnvelope<Vec<String>>)
                .as_object()
                .is_some()
        );
    }

    #[test]
    fn confidence_bps_above_max_fails_closed_on_deserialize_and_validate() {
        let mut claim = sample_claim(
            "c1",
            "commerce.Order",
            "ORD-1",
            "status",
            "open",
            "2026-10-01T09:00:00Z",
        );
        claim.confidence_bps = MAX_CONFIDENCE_BPS;
        assert!(claim.validate().is_ok());

        let mut wire = serde_json::to_value(&claim).expect("serialize claim");
        if let Some(obj) = wire.as_object_mut() {
            obj.insert("confidenceBps".to_owned(), serde_json::json!(10_001));
        }
        let err = serde_json::from_value::<OwaClaim>(wire).expect_err("reject confidence > 10000");
        assert!(err.to_string().contains("10000"));

        claim.confidence_bps = 10_001;
        assert!(claim.validate().is_err());
    }

    #[test]
    fn graph_digest_is_order_independent_for_claims_differing_only_in_value() {
        let c_a = sample_claim(
            "dup",
            "commerce.Order",
            "ORD-1",
            "status",
            "alpha",
            "2026-10-01T09:00:00Z",
        );
        let c_b = sample_claim(
            "dup",
            "commerce.Order",
            "ORD-1",
            "status",
            "beta",
            "2026-10-01T09:00:00Z",
        );
        let g1 = OwaClaimGraph {
            claims: vec![c_a.clone(), c_b.clone(), c_a.clone()],
            edges: Vec::new(),
        };
        let g2 = OwaClaimGraph {
            claims: vec![c_b, c_a],
            edges: Vec::new(),
        };
        assert_eq!(
            g1.graph_digest().expect("digest g1"),
            g2.graph_digest().expect("digest g2")
        );
    }

    #[test]
    fn self_loop_and_dangling_target_supersession_fail_closed() {
        let self_loop = OwaClaimGraph {
            claims: vec![
                sample_claim(
                    "c1",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "shipped",
                    "2026-10-01T09:00:00Z",
                ),
                sample_claim(
                    "c2",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "cancelled",
                    "2026-10-01T09:05:00Z",
                ),
            ],
            edges: vec![
                edge("c1", "c2", OwaEdgeKind::Contradicts),
                edge("c1", "c1", OwaEdgeKind::Supersedes),
                edge("c1", "c2", OwaEdgeKind::Supersedes),
            ],
        };
        assert_eq!(self_loop.superseded_claim_ids(), BTreeSet::new());
        assert_eq!(self_loop.unresolved_contradictions().len(), 1);

        let dangling_target = OwaClaimGraph {
            claims: vec![sample_claim(
                "c1",
                "commerce.Order",
                "ORD-1",
                "status",
                "shipped",
                "2026-10-01T09:00:00Z",
            )],
            edges: vec![
                edge("c1", "ghost", OwaEdgeKind::Contradicts),
                edge("c1", "ghost", OwaEdgeKind::Supersedes),
            ],
        };
        assert_eq!(dangling_target.superseded_claim_ids(), BTreeSet::new());
        assert_eq!(dangling_target.unresolved_contradictions().len(), 1);
        assert!(dangling_target.has_dangling_unresolved_contradictions());
    }

    #[test]
    fn duplicate_claim_ids_and_dangling_contradictions_fail_closed() {
        let duplicate = OwaClaimGraph {
            claims: vec![
                sample_claim(
                    "shared",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "open",
                    "2026-10-01T09:00:00Z",
                ),
                sample_claim(
                    "shared",
                    "commerce.Customer",
                    "CUST-1",
                    "tier",
                    "gold",
                    "2026-10-01T09:00:00Z",
                ),
                sample_claim(
                    "c2",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "closed",
                    "2026-10-01T09:05:00Z",
                ),
            ],
            edges: vec![edge("shared", "c2", OwaEdgeKind::Contradicts)],
        };
        assert!(duplicate.has_unresolved_contradiction_for("commerce.Order"));
        assert!(duplicate.has_unresolved_contradiction_for("commerce.Customer"));
        assert!(!duplicate.has_unresolved_contradiction_for("commerce.Invoice"));

        let dangling_both = OwaClaimGraph {
            claims: Vec::new(),
            edges: vec![edge("ghost_a", "ghost_b", OwaEdgeKind::Contradicts)],
        };
        assert!(dangling_both.has_dangling_unresolved_contradictions());
        assert!(dangling_both.has_unresolved_contradiction_for("commerce.Order"));
        assert_eq!(
            dangling_both
                .unresolved_contradictions_for_subject_type("commerce.Order")
                .len(),
            1
        );
    }

    #[test]
    fn epistemic_envelope_downgrades_closed_for_every_non_clean_frontier_signal() {
        let core = ClosedWorldCore {
            payload: vec!["ORD-1".to_owned()],
            complete: true,
            closure_mode: ClosureMode::Closed,
            definition_pin: None,
            watermark: None,
        };

        let with_review = EpistemicEnvelope::new(
            core.clone(),
            OpenWorldFrontier {
                needs_review_count: 1,
                ..OpenWorldFrontier::default()
            },
        );
        assert_eq!(with_review.effective_closure_mode(), ClosureMode::Partial);
        assert!(!with_review.is_strictly_closed());

        let with_quarantine = EpistemicEnvelope::new(
            core.clone(),
            OpenWorldFrontier {
                quarantined_rows: vec![QuarantinedRow {
                    object_type: "commerce.Order".to_owned(),
                    row_key: "ORD-9".to_owned(),
                    reason_code: "identity.collision".to_owned(),
                    source_ref: None,
                    evidence_digest: None,
                }],
                ..OpenWorldFrontier::default()
            },
        );
        assert_eq!(
            with_quarantine.effective_closure_mode(),
            ClosureMode::Partial
        );

        let with_disagreement = EpistemicEnvelope::new(
            core.clone(),
            OpenWorldFrontier {
                source_disagreements: vec![SourceDisagreementRecord {
                    object_type: "commerce.Order".to_owned(),
                    subject_id: "ORD-2".to_owned(),
                    property: PropertyId("currency".to_owned()),
                    earlier: SourceClaim {
                        system: "erp".to_owned(),
                        value: Some("USD".to_owned()),
                        fact: FactRef::new("commerce.Order", "ORD-2", 1),
                    },
                    later: SourceClaim {
                        system: "billing".to_owned(),
                        value: Some("EUR".to_owned()),
                        fact: FactRef::new("commerce.Order", "ORD-2", 2),
                    },
                }],
                ..OpenWorldFrontier::default()
            },
        );
        assert_eq!(
            with_disagreement.effective_closure_mode(),
            ClosureMode::Partial
        );

        let with_gaps = EpistemicEnvelope::new(
            core,
            OpenWorldFrontier {
                gaps: vec![CoverageGap::Expressions],
                ..OpenWorldFrontier::default()
            },
        );
        assert_eq!(with_gaps.effective_closure_mode(), ClosureMode::Partial);
    }

    #[test]
    fn acyclic_head_reaching_supersession_cycle_does_not_supersede_cyclic_claims() {
        let graph = OwaClaimGraph {
            claims: vec![
                sample_claim(
                    "head",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "resolved",
                    "2026-10-01T11:00:00Z",
                ),
                sample_claim(
                    "c1",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "shipped",
                    "2026-10-01T09:00:00Z",
                ),
                sample_claim(
                    "c2",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "cancelled",
                    "2026-10-01T09:05:00Z",
                ),
                sample_claim(
                    "tail",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "draft",
                    "2026-10-01T08:00:00Z",
                ),
                sample_claim(
                    "old_mid",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "pending",
                    "2026-10-01T08:30:00Z",
                ),
                sample_claim(
                    "old_leaf",
                    "commerce.Order",
                    "ORD-1",
                    "status",
                    "new",
                    "2026-10-01T08:15:00Z",
                ),
            ],
            edges: vec![
                edge("head", "c1", OwaEdgeKind::Supersedes),
                edge("c1", "c2", OwaEdgeKind::Supersedes),
                edge("c2", "c1", OwaEdgeKind::Supersedes),
                edge("c2", "tail", OwaEdgeKind::Supersedes),
                edge("c1", "c2", OwaEdgeKind::Contradicts),
                edge("head", "old_mid", OwaEdgeKind::Supersedes),
                edge("old_mid", "old_leaf", OwaEdgeKind::Supersedes),
                edge("old_mid", "old_leaf", OwaEdgeKind::Contradicts),
            ],
        };

        let superseded = graph.superseded_claim_ids();
        assert!(!superseded.contains("c1"));
        assert!(!superseded.contains("c2"));
        assert!(!superseded.contains("tail"));
        assert!(superseded.contains("old_mid"));
        assert!(superseded.contains("old_leaf"));
        assert_eq!(graph.unresolved_contradictions().len(), 1);
        assert!(graph.has_unresolved_contradiction_for("commerce.Order"));
    }

    #[test]
    fn graph_digest_deduplicates_nfc_and_nfd_claims_canonically() {
        let composed = sample_claim(
            "c1",
            "commerce.Order",
            "ORD-1",
            "note",
            "caf\u{00e9}",
            "2026-10-01T09:00:00Z",
        );
        let decomposed = sample_claim(
            "c1",
            "commerce.Order",
            "ORD-1",
            "note",
            "cafe\u{0301}",
            "2026-10-01T09:00:00Z",
        );
        let distinct = sample_claim(
            "c2",
            "commerce.Order",
            "ORD-1",
            "note",
            "tea",
            "2026-10-01T09:05:00Z",
        );
        assert_ne!(composed, decomposed);

        let interleaved = OwaClaimGraph {
            claims: vec![composed.clone(), distinct.clone(), decomposed.clone()],
            edges: Vec::new(),
        };
        let adjacent = OwaClaimGraph {
            claims: vec![composed.clone(), decomposed, distinct.clone()],
            edges: Vec::new(),
        };
        let minimal = OwaClaimGraph {
            claims: vec![distinct, composed],
            edges: Vec::new(),
        };

        let interleaved_digest = interleaved.graph_digest().expect("digest [A, B, A]");
        let adjacent_digest = adjacent.graph_digest().expect("digest [A, A, B]");
        let minimal_digest = minimal.graph_digest().expect("digest [B, A]");
        assert_eq!(interleaved_digest, adjacent_digest);
        assert_eq!(interleaved_digest, minimal_digest);
    }
}
