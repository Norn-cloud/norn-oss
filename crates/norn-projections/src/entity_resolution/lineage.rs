//! Deterministic Union-Find clustering, governed [`MergeDecision`] admission,
//! and reversible [`SplitDecision`] lineage preservation (`#27`).
//!
//! Ring 0 — pure, deterministic, zero IO, zero third-party dependencies.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::JsonValue;
use norn_ir::canonical::domain_hash_hex;

use super::EntityResolutionError;
use super::fellegi_sunter::{MatchProposal, ProposalStatus};

const MERGE_HASH_DOMAIN: &[u8] = b"norn.er-merge-decision.v1\0";
const SPLIT_HASH_DOMAIN: &[u8] = b"norn.er-split-decision.v1\0";

/// Union-Find cluster suggestion derived from [`MatchProposal`]s.
///
/// Always emitted with [`ProposalStatus::SuggestedNotAdmitted`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedCluster {
    /// Deterministic cluster ID anchored on the lexicographically smallest member ID.
    pub cluster_id: String,
    /// Sorted member record IDs in this proposed cluster.
    pub member_ids: Vec<String>,
    /// Sorted SHA-256 hashes of supporting [`MatchProposal`]s connecting this cluster.
    pub supporting_proposal_hashes: Vec<String>,
    /// Governance status (always [`ProposalStatus::SuggestedNotAdmitted`]).
    pub status: ProposalStatus,
}

/// Deterministically cluster `record_ids` via Union-Find over proposals whose
/// `match_probability >= min_probability`.
///
/// Emits only [`ProposalStatus::SuggestedNotAdmitted`] clusters ordered by
/// `cluster_id`.
#[must_use]
pub fn cluster_proposals(
    record_ids: &[String],
    proposals: &[MatchProposal],
    min_probability: f64,
) -> Vec<ProposedCluster> {
    let mut all_ids: BTreeSet<String> = record_ids.iter().cloned().collect();
    for proposal in proposals {
        all_ids.insert(proposal.left_id.clone());
        all_ids.insert(proposal.right_id.clone());
    }
    let ordered_ids: Vec<String> = all_ids.into_iter().collect();
    let id_to_idx: BTreeMap<String, usize> = ordered_ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.clone(), i))
        .collect();

    let mut dsu = UnionFind::new(ordered_ids.len());
    for proposal in proposals {
        if proposal.match_probability >= min_probability
            && let (Some(&a), Some(&b)) = (
                id_to_idx.get(&proposal.left_id),
                id_to_idx.get(&proposal.right_id),
            )
        {
            dsu.union(a, b);
        }
    }

    let mut members_by_root: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    for (idx, id) in ordered_ids.iter().enumerate() {
        let root = dsu.find(idx);
        members_by_root.entry(root).or_default().push(id.clone());
    }

    let mut hashes_by_root: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for proposal in proposals {
        if proposal.match_probability >= min_probability
            && let Some(&idx) = id_to_idx.get(&proposal.left_id)
        {
            let root = dsu.find(idx);
            hashes_by_root
                .entry(root)
                .or_default()
                .insert(proposal.proposal_sha256.clone());
        }
    }

    let mut clusters: Vec<ProposedCluster> = members_by_root
        .into_iter()
        .map(|(root, mut members)| {
            members.sort();
            let anchor = members.first().cloned().unwrap_or_default();
            let hashes = hashes_by_root
                .remove(&root)
                .map_or_default(|set| set.into_iter().collect());
            ProposedCluster {
                cluster_id: format!("cluster:{anchor}"),
                member_ids: members,
                supporting_proposal_hashes: hashes,
                status: ProposalStatus::SuggestedNotAdmitted,
            }
        })
        .collect();
    clusters.sort_by(|a, b| a.cluster_id.cmp(&b.cluster_id));
    clusters
}

/// Request to govern and commit an explicit entity merge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    /// Unique governance decision identifier.
    pub decision_id: String,
    /// Source record IDs to merge into one canonical cluster.
    pub record_ids: Vec<String>,
    /// Approved [`MatchProposal::proposal_sha256`] commitments authorizing the merge.
    pub approved_proposal_hashes: Vec<String>,
    /// Authorized approver principal identifier.
    pub approver: String,
    /// Auditable human or policy rationale.
    pub rationale: String,
}

/// Committed, auditable governance merge decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeDecision {
    /// Unique decision identifier.
    pub decision_id: String,
    /// Resulting canonical cluster identifier.
    pub cluster_id: String,
    /// Sorted source record IDs merged into `cluster_id`.
    pub merged_record_ids: Vec<String>,
    /// Sorted approved proposal SHA-256 commitments.
    pub approved_proposal_hashes: Vec<String>,
    /// Authorized approver principal identifier.
    pub approver: String,
    /// Auditable rationale.
    pub rationale: String,
    /// Deterministic SHA-256 commitment over this decision.
    pub decision_sha256: String,
}

/// Request to reverse a governed merge by splitting out specific source records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitRequest {
    /// Unique governance split decision identifier.
    pub decision_id: String,
    /// Existing cluster ID to split.
    pub original_cluster_id: String,
    /// Proper non-empty subset of source record IDs to split into a new cluster.
    pub split_out_record_ids: Vec<String>,
    /// Prior [`MergeDecision::decision_id`] being partially or fully reversed.
    pub parent_merge_decision_id: String,
    /// Authorized approver principal identifier.
    pub approver: String,
    /// Auditable rationale for reversing the merge.
    pub rationale: String,
}

/// Committed, reversible governance split decision preserving source lineage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitDecision {
    /// Unique split decision identifier.
    pub decision_id: String,
    /// Cluster identifier prior to the split.
    pub original_cluster_id: String,
    /// Cluster identifier retaining the remaining source records.
    pub remaining_cluster_id: String,
    /// Cluster identifier holding the split-out source records.
    pub new_cluster_id: String,
    /// Sorted source record IDs separated into `new_cluster_id`.
    pub split_out_record_ids: Vec<String>,
    /// Sorted original source record IDs preserved across both clusters.
    pub preserved_source_ids: Vec<String>,
    /// Referenced prior merge decision ID.
    pub parent_merge_decision_id: String,
    /// Authorized approver principal identifier.
    pub approver: String,
    /// Auditable rationale.
    pub rationale: String,
    /// Deterministic SHA-256 commitment over this decision.
    pub decision_sha256: String,
}

/// Active governed cluster preserving complete source-record lineage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCluster {
    /// Canonical cluster identifier (`"cluster:<min_member_id>"`).
    pub cluster_id: String,
    /// Sorted active member record IDs in this cluster.
    pub member_ids: BTreeSet<String>,
    /// Immutable lineage map (`member_record_id -> ordered decision IDs touching it`).
    pub lineage_history: BTreeMap<String, Vec<String>>,
}

/// Governed lineage registry tracking active resolved clusters, approved
/// [`MergeDecision`]s, and reversible [`SplitDecision`]s without ever
/// destroying original source record provenance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityLineageStore {
    clusters: BTreeMap<String, ResolvedCluster>,
    record_to_cluster: BTreeMap<String, String>,
    merge_decisions: BTreeMap<String, MergeDecision>,
    split_decisions: BTreeMap<String, SplitDecision>,
}

impl EntityLineageStore {
    /// Initialize a lineage store with every source record in its own
    /// unmerged singleton cluster.
    pub fn new(record_ids: &[String]) -> Result<Self, EntityResolutionError> {
        let mut clusters = BTreeMap::new();
        let mut record_to_cluster = BTreeMap::new();
        for id in record_ids {
            if id.trim().is_empty() {
                return Err(EntityResolutionError::EmptyIdentifier("record_id"));
            }
            if record_to_cluster.contains_key(id) {
                return Err(EntityResolutionError::DuplicateId(id.clone()));
            }
            let cluster_id = format!("cluster:{id}");
            let mut lineage_history = BTreeMap::new();
            lineage_history.insert(id.clone(), Vec::new());
            clusters.insert(
                cluster_id.clone(),
                ResolvedCluster {
                    cluster_id: cluster_id.clone(),
                    member_ids: BTreeSet::from([id.clone()]),
                    lineage_history,
                },
            );
            record_to_cluster.insert(id.clone(), cluster_id);
        }
        Ok(Self {
            clusters,
            record_to_cluster,
            merge_decisions: BTreeMap::new(),
            split_decisions: BTreeMap::new(),
        })
    }

    /// Look up the currently active cluster containing `record_id`.
    #[must_use]
    pub fn cluster_for_record(&self, record_id: &str) -> Option<&ResolvedCluster> {
        let cluster_id = self.record_to_cluster.get(record_id)?;
        self.clusters.get(cluster_id)
    }

    /// Look up an active cluster by its `cluster_id`.
    #[must_use]
    pub fn cluster(&self, cluster_id: &str) -> Option<&ResolvedCluster> {
        self.clusters.get(cluster_id)
    }

    /// Active governed clusters ordered deterministically by `cluster_id`.
    #[must_use]
    pub const fn clusters(&self) -> &BTreeMap<String, ResolvedCluster> {
        &self.clusters
    }

    /// All committed merge decisions indexed by `decision_id`.
    #[must_use]
    pub const fn merge_decisions(&self) -> &BTreeMap<String, MergeDecision> {
        &self.merge_decisions
    }

    /// All committed split decisions indexed by `decision_id`.
    #[must_use]
    pub const fn split_decisions(&self) -> &BTreeMap<String, SplitDecision> {
        &self.split_decisions
    }

    /// Apply an explicit governed [`MergeRequest`], preserving every source
    /// record's lineage history and returning a SHA-256 committed [`MergeDecision`].
    pub fn apply_merge(
        &mut self,
        request: &MergeRequest,
    ) -> Result<MergeDecision, EntityResolutionError> {
        self.validate_decision_meta(&request.decision_id, &request.approver, &request.rationale)?;
        if request.approved_proposal_hashes.is_empty() {
            return Err(EntityResolutionError::GovernanceViolation(
                "merge requires at least one approved proposal hash".to_owned(),
            ));
        }

        let source_cluster_ids = self.collect_merge_clusters(&request.record_ids)?;
        let (merged_members, merged_lineage) =
            self.extract_merged_lineage(&source_cluster_ids, &request.decision_id);

        let anchor = merged_members.first().cloned().unwrap_or_default();
        let new_cluster_id = format!("cluster:{anchor}");
        let merged_record_ids: Vec<String> = merged_members.iter().cloned().collect();
        self.insert_cluster(new_cluster_id.clone(), merged_members, merged_lineage);

        let hashes: Vec<String> = request
            .approved_proposal_hashes
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let payload = merge_decision_payload(
            &request.decision_id,
            &new_cluster_id,
            &merged_record_ids,
            &hashes,
            &request.approver,
            &request.rationale,
        );
        let decision_sha256 = domain_hash_hex(MERGE_HASH_DOMAIN, &payload)
            .map_err(|err| EntityResolutionError::Canonicalization(err.to_string()))?;
        let decision = MergeDecision {
            decision_id: request.decision_id.clone(),
            cluster_id: new_cluster_id,
            merged_record_ids,
            approved_proposal_hashes: hashes,
            approver: request.approver.clone(),
            rationale: request.rationale.clone(),
            decision_sha256,
        };
        self.merge_decisions
            .insert(decision.decision_id.clone(), decision.clone());
        Ok(decision)
    }

    /// Apply a reversible [`SplitRequest`] separating `split_out_record_ids`
    /// out of `original_cluster_id` while preserving full source-record lineage
    /// on both resulting clusters.
    pub fn apply_split(
        &mut self,
        request: &SplitRequest,
    ) -> Result<SplitDecision, EntityResolutionError> {
        self.validate_decision_meta(&request.decision_id, &request.approver, &request.rationale)?;
        if !self
            .merge_decisions
            .contains_key(&request.parent_merge_decision_id)
        {
            return Err(EntityResolutionError::UnknownEntity(
                request.parent_merge_decision_id.clone(),
            ));
        }

        let split_set = self
            .validate_split_subset(&request.original_cluster_id, &request.split_out_record_ids)?;
        let Some(removed) = self.clusters.remove(&request.original_cluster_id) else {
            return Err(EntityResolutionError::UnknownEntity(
                request.original_cluster_id.clone(),
            ));
        };
        let preserved_source_ids: Vec<String> = removed.member_ids.iter().cloned().collect();
        let (rem_members, rem_lineage, new_members, new_lineage) =
            partition_cluster(removed, &split_set, &request.decision_id);

        let remaining_id = format!(
            "cluster:{}",
            rem_members.first().cloned().unwrap_or_default()
        );
        let new_id = format!(
            "cluster:{}",
            new_members.first().cloned().unwrap_or_default()
        );
        self.insert_cluster(remaining_id.clone(), rem_members, rem_lineage);
        self.insert_cluster(new_id.clone(), new_members, new_lineage);

        let split_out_record_ids: Vec<String> = split_set.into_iter().collect();
        let payload = split_decision_payload(
            request,
            &remaining_id,
            &new_id,
            &split_out_record_ids,
            &preserved_source_ids,
        );
        let decision_sha256 = domain_hash_hex(SPLIT_HASH_DOMAIN, &payload)
            .map_err(|err| EntityResolutionError::Canonicalization(err.to_string()))?;
        let decision = SplitDecision {
            decision_id: request.decision_id.clone(),
            original_cluster_id: request.original_cluster_id.clone(),
            remaining_cluster_id: remaining_id,
            new_cluster_id: new_id,
            split_out_record_ids,
            preserved_source_ids,
            parent_merge_decision_id: request.parent_merge_decision_id.clone(),
            approver: request.approver.clone(),
            rationale: request.rationale.clone(),
            decision_sha256,
        };
        self.split_decisions
            .insert(decision.decision_id.clone(), decision.clone());
        Ok(decision)
    }

    fn validate_decision_meta(
        &self,
        decision_id: &str,
        approver: &str,
        rationale: &str,
    ) -> Result<(), EntityResolutionError> {
        if decision_id.trim().is_empty() {
            return Err(EntityResolutionError::EmptyIdentifier("decision_id"));
        }
        if self.merge_decisions.contains_key(decision_id)
            || self.split_decisions.contains_key(decision_id)
        {
            return Err(EntityResolutionError::DuplicateId(decision_id.to_owned()));
        }
        if approver.trim().is_empty() {
            return Err(EntityResolutionError::EmptyIdentifier("approver"));
        }
        if rationale.trim().is_empty() {
            return Err(EntityResolutionError::EmptyIdentifier("rationale"));
        }
        Ok(())
    }

    fn collect_merge_clusters(
        &self,
        record_ids: &[String],
    ) -> Result<BTreeSet<String>, EntityResolutionError> {
        let unique: BTreeSet<String> = record_ids.iter().cloned().collect();
        if unique.len() < 2 {
            return Err(EntityResolutionError::GovernanceViolation(
                "merge requires at least two distinct source records".to_owned(),
            ));
        }
        let mut cluster_ids = BTreeSet::new();
        for rec_id in &unique {
            let Some(cid) = self.record_to_cluster.get(rec_id) else {
                return Err(EntityResolutionError::UnknownEntity(rec_id.clone()));
            };
            cluster_ids.insert(cid.clone());
        }
        Ok(cluster_ids)
    }

    fn extract_merged_lineage(
        &mut self,
        cluster_ids: &BTreeSet<String>,
        decision_id: &str,
    ) -> (BTreeSet<String>, BTreeMap<String, Vec<String>>) {
        let mut members = BTreeSet::new();
        let mut lineage = BTreeMap::new();
        for cid in cluster_ids {
            if let Some(cluster) = self.clusters.remove(cid) {
                for member in cluster.member_ids {
                    members.insert(member);
                }
                for (rec_id, mut history) in cluster.lineage_history {
                    history.push(decision_id.to_owned());
                    lineage.insert(rec_id, history);
                }
            }
        }
        (members, lineage)
    }

    fn validate_split_subset(
        &self,
        original_cluster_id: &str,
        split_out: &[String],
    ) -> Result<BTreeSet<String>, EntityResolutionError> {
        let Some(existing) = self.clusters.get(original_cluster_id) else {
            return Err(EntityResolutionError::UnknownEntity(
                original_cluster_id.to_owned(),
            ));
        };
        let split_set: BTreeSet<String> = split_out.iter().cloned().collect();
        if split_set.is_empty() || split_set.len() >= existing.member_ids.len() {
            return Err(EntityResolutionError::GovernanceViolation(
                "split_out_record_ids must be a non-empty proper subset of the cluster".to_owned(),
            ));
        }
        for rec_id in &split_set {
            if !existing.member_ids.contains(rec_id) {
                return Err(EntityResolutionError::GovernanceViolation(format!(
                    "record `{rec_id}` does not belong to `{original_cluster_id}`"
                )));
            }
        }
        Ok(split_set)
    }

    fn insert_cluster(
        &mut self,
        cluster_id: String,
        member_ids: BTreeSet<String>,
        lineage_history: BTreeMap<String, Vec<String>>,
    ) {
        for member in &member_ids {
            self.record_to_cluster
                .insert(member.clone(), cluster_id.clone());
        }
        self.clusters.insert(
            cluster_id.clone(),
            ResolvedCluster {
                cluster_id,
                member_ids,
                lineage_history,
            },
        );
    }
}

type PartitionedCluster = (
    BTreeSet<String>,
    BTreeMap<String, Vec<String>>,
    BTreeSet<String>,
    BTreeMap<String, Vec<String>>,
);

fn partition_cluster(
    removed: ResolvedCluster,
    split_set: &BTreeSet<String>,
    decision_id: &str,
) -> PartitionedCluster {
    let mut rem_members = BTreeSet::new();
    let mut rem_lineage = BTreeMap::new();
    let mut new_members = BTreeSet::new();
    let mut new_lineage = BTreeMap::new();
    for (rec_id, mut history) in removed.lineage_history {
        history.push(decision_id.to_owned());
        if split_set.contains(&rec_id) {
            new_members.insert(rec_id.clone());
            new_lineage.insert(rec_id, history);
        } else {
            rem_members.insert(rec_id.clone());
            rem_lineage.insert(rec_id, history);
        }
    }
    (rem_members, rem_lineage, new_members, new_lineage)
}

struct UnionFind {
    parent: Vec<usize>,
}

impl UnionFind {
    fn new(len: usize) -> Self {
        Self {
            parent: (0..len).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        let mut root = x;
        while let Some(&p) = self.parent.get(root) {
            if p == root {
                break;
            }
            root = p;
        }
        while let Some(&p) = self.parent.get(x) {
            if p == root {
                break;
            }
            if let Some(slot) = self.parent.get_mut(x) {
                *slot = root;
            }
            x = p;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra == rb {
            return;
        }
        let (keep, child) = if ra < rb { (ra, rb) } else { (rb, ra) };
        if let Some(slot) = self.parent.get_mut(child) {
            *slot = keep;
        }
    }
}

fn str_array(items: &[String]) -> JsonValue {
    JsonValue::Array(items.iter().cloned().map(JsonValue::String).collect())
}

fn merge_decision_payload(
    decision_id: &str,
    cluster_id: &str,
    merged_record_ids: &[String],
    approved_proposal_hashes: &[String],
    approver: &str,
    rationale: &str,
) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        (
            "decisionId".to_owned(),
            JsonValue::String(decision_id.to_owned()),
        ),
        (
            "clusterId".to_owned(),
            JsonValue::String(cluster_id.to_owned()),
        ),
        ("mergedRecordIds".to_owned(), str_array(merged_record_ids)),
        (
            "approvedProposalHashes".to_owned(),
            str_array(approved_proposal_hashes),
        ),
        (
            "approver".to_owned(),
            JsonValue::String(approver.to_owned()),
        ),
        (
            "rationale".to_owned(),
            JsonValue::String(rationale.to_owned()),
        ),
    ]))
}

fn split_decision_payload(
    request: &SplitRequest,
    remaining_cluster_id: &str,
    new_cluster_id: &str,
    split_out_record_ids: &[String],
    preserved_source_ids: &[String],
) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        (
            "decisionId".to_owned(),
            JsonValue::String(request.decision_id.clone()),
        ),
        (
            "originalClusterId".to_owned(),
            JsonValue::String(request.original_cluster_id.clone()),
        ),
        (
            "remainingClusterId".to_owned(),
            JsonValue::String(remaining_cluster_id.to_owned()),
        ),
        (
            "newClusterId".to_owned(),
            JsonValue::String(new_cluster_id.to_owned()),
        ),
        (
            "splitOutRecordIds".to_owned(),
            str_array(split_out_record_ids),
        ),
        (
            "preservedSourceIds".to_owned(),
            str_array(preserved_source_ids),
        ),
        (
            "parentMergeDecisionId".to_owned(),
            JsonValue::String(request.parent_merge_decision_id.clone()),
        ),
        (
            "approver".to_owned(),
            JsonValue::String(request.approver.clone()),
        ),
        (
            "rationale".to_owned(),
            JsonValue::String(request.rationale.clone()),
        ),
    ]))
}
