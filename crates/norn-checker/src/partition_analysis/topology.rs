use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ScopeRef;
use norn_ir::cell_id::CellId;

/// Kind of real-world authority that can own a partition.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuthorityKind {
    /// Retail location.
    Store,
    /// Operating branch.
    Branch,
    /// Stock or fulfillment location.
    Warehouse,
    /// Organization unit.
    OrgUnit,
    /// Legal entity.
    LegalEntity,
}

/// A named instance of an organizational authority.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AuthorityBoundary {
    /// The kind of organizational scope.
    pub kind: AuthorityKind,
    /// Stable scope key, qualified by its organization where necessary.
    pub scope: String,
}

impl AuthorityBoundary {
    pub(super) fn digest_key(&self) -> (&'static str, &str) {
        let kind = match self.kind {
            AuthorityKind::Store => "store",
            AuthorityKind::Branch => "branch",
            AuthorityKind::Warehouse => "warehouse",
            AuthorityKind::OrgUnit => "org_unit",
            AuthorityKind::LegalEntity => "legal_entity",
        };
        (kind, &self.scope)
    }
}

/// One placement and its hard constraints.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionPlacement {
    /// The cell hosting the entire authority boundary.
    pub cell: CellId,
    /// The boundary must remain on this cell and support disconnected writes.
    pub offline_pinned: Option<CellId>,
    /// The boundary cannot participate in cross-cell exchanges.
    pub local_only: bool,
}

/// A complete candidate assignment of authority boundaries to cells.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionTopology {
    placements: BTreeMap<AuthorityBoundary, PartitionPlacement>,
    exchange_allowed: BTreeMap<CellId, bool>,
}

impl PartitionTopology {
    /// Declare an assignment. Return the first empty or wrongly pinned boundary.
    pub fn new(
        placements: BTreeMap<AuthorityBoundary, PartitionPlacement>,
    ) -> Result<Self, AuthorityBoundary> {
        let mut exchange_allowed = BTreeMap::new();
        for (boundary, placement) in &placements {
            if boundary.scope.trim().is_empty()
                || placement
                    .offline_pinned
                    .as_ref()
                    .is_some_and(|cell| *cell != placement.cell)
            {
                return Err(boundary.clone());
            }
            let allowed = exchange_allowed
                .entry(placement.cell.clone())
                .or_insert(true);
            *allowed &= !placement.local_only;
        }
        Ok(Self {
            placements,
            exchange_allowed,
        })
    }

    /// The declared boundary assignment.
    #[must_use]
    pub const fn placements(&self) -> &BTreeMap<AuthorityBoundary, PartitionPlacement> {
        &self.placements
    }

    /// Stable content digest used to bind a reviewed placement to its exact
    /// candidate. The digest includes every authority boundary and cell id.
    pub fn digest(&self) -> Result<String, String> {
        let placements: Vec<_> = self
            .placements
            .iter()
            .map(|(boundary, placement)| {
                (
                    boundary.digest_key(),
                    &placement.cell,
                    &placement.offline_pinned,
                    placement.local_only,
                )
            })
            .collect();
        norn_ir::canonical::domain_hash_hex(b"norn.cell.partition-topology.v1\0", &placements)
            .map_err(|error| error.to_string())
    }

    /// Resolve a declared logical authority to its host-independent cell.
    #[must_use]
    pub fn cell_for(&self, boundary: &AuthorityBoundary) -> Option<&CellId> {
        self.placements
            .get(boundary)
            .map(|placement| &placement.cell)
    }

    /// Logical cells present in the assignment.
    #[must_use]
    pub fn cells(&self) -> BTreeSet<&CellId> {
        self.exchange_allowed.keys().collect()
    }

    pub(super) fn permits_endpoint(&self, cell: &CellId) -> bool {
        self.exchange_allowed.get(cell) == Some(&true)
    }

    /// A cell-wide message requires both endpoints to be declared and free of
    /// local-only boundaries. It carries no more specific scope authority.
    #[must_use]
    pub fn permits_exchange(&self, left: &CellId, right: &CellId) -> bool {
        left != right && self.permits_endpoint(left) && self.permits_endpoint(right)
    }
}

/// A durable review record for one exact topology transition in one cell scope.
///
/// The caller must load this record from its authenticated approval store. This
/// type checks freshness and scope binding, but it does not authenticate a signer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyApproval {
    /// Organization, tenant, environment and optional narrower scope of review.
    pub scope: ScopeRef,
    /// Exact graph revision whose admitted dependencies were reviewed.
    pub graph_digest: String,
    /// Exact policy, flow, escrow and workload assumptions used by the review.
    pub constraints_digest: String,
    /// Exact currently installed topology digest.
    pub from_topology_digest: String,
    /// Exact proposed topology digest.
    pub proposed_topology_digest: String,
    /// Stable record identity from the approval store.
    pub approval_id: String,
}

/// Why an approval record cannot authorize this proposed topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopologyApprovalError {
    /// The proposed placement violates a graph, law, flow or offline constraint.
    UnsafeProposal(Vec<super::PlacementViolation>),
    /// No approval record was supplied for a material placement change.
    Missing,
    /// A valid cell organization and environment scope are required.
    IncompleteScope,
    /// The approval belongs to another organization, tenant or environment.
    ScopeMismatch,
    /// The graph's admitted dependency closure changed after review.
    StaleGraph,
    /// Placement constraints or evidence changed after review.
    StaleConstraints,
    /// The installed topology changed after review.
    StaleSourceTopology,
    /// The candidate topology differs from the reviewed proposal.
    StaleProposal,
    /// Approval record identity is empty.
    InvalidApprovalId,
    /// Canonical digest calculation failed.
    Digest(String),
}
