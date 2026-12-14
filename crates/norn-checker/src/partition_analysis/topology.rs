use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ScopeRef, cell_id::CellId};

/// Kind of real-world authority that can own a partition.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuthorityKind {
    Store,
    Branch,
    Warehouse,
    OrgUnit,
    LegalEntity,
}

/// A named instance of an organizational authority.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AuthorityBoundary {
    pub kind: AuthorityKind,
    pub scope: String,
}

impl AuthorityBoundary {
    pub(super) fn digest_key(&self) -> (&'static str, &str) {
        let k = match self.kind {
            AuthorityKind::Store => "store",
            AuthorityKind::Branch => "branch",
            AuthorityKind::Warehouse => "warehouse",
            AuthorityKind::OrgUnit => "org_unit",
            AuthorityKind::LegalEntity => "legal_entity",
        };
        (k, &self.scope)
    }
}

/// One placement and its hard constraints.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionPlacement {
    pub cell: CellId,
    pub offline_pinned: Option<CellId>,
    pub local_only: bool,
}

/// Complete candidate assignment of authority boundaries to cells.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionTopology {
    placements: BTreeMap<AuthorityBoundary, PartitionPlacement>,
    exchange_allowed: BTreeMap<CellId, bool>,
}

impl PartitionTopology {
    /// Declare an assignment, returning the first empty or wrongly pinned boundary.
    pub fn new(
        placements: BTreeMap<AuthorityBoundary, PartitionPlacement>,
    ) -> Result<Self, AuthorityBoundary> {
        let mut exchange_allowed = BTreeMap::new();
        for (b, p) in &placements {
            if b.scope.trim().is_empty() || p.offline_pinned.as_ref().is_some_and(|c| *c != p.cell)
            {
                return Err(b.clone());
            }
            *exchange_allowed.entry(p.cell.clone()).or_insert(true) &= !p.local_only;
        }
        Ok(Self {
            placements,
            exchange_allowed,
        })
    }

    #[must_use]
    pub const fn placements(&self) -> &BTreeMap<AuthorityBoundary, PartitionPlacement> {
        &self.placements
    }

    /// Stable content digest binding a reviewed placement to its exact candidate.
    pub fn digest(&self) -> Result<String, String> {
        let entries: Vec<_> = self
            .placements
            .iter()
            .map(|(b, p)| (b.digest_key(), &p.cell, &p.offline_pinned, p.local_only))
            .collect();
        norn_ir::canonical::domain_hash_hex(b"norn.cell.partition-topology.v1\0", &entries)
            .map_err(|e| e.to_string())
    }

    #[must_use]
    pub fn cell_for(&self, boundary: &AuthorityBoundary) -> Option<&CellId> {
        self.placements.get(boundary).map(|p| &p.cell)
    }

    #[must_use]
    pub fn cells(&self) -> BTreeSet<&CellId> {
        self.exchange_allowed.keys().collect()
    }

    pub(super) fn permits_endpoint(&self, cell: &CellId) -> bool {
        self.exchange_allowed.get(cell) == Some(&true)
    }

    #[must_use]
    pub fn permits_exchange(&self, left: &CellId, right: &CellId) -> bool {
        left != right && self.permits_endpoint(left) && self.permits_endpoint(right)
    }
}

/// Durable review record for one exact topology transition in one cell scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopologyApproval {
    pub scope: ScopeRef,
    pub graph_digest: String,
    pub constraints_digest: String,
    pub from_topology_digest: String,
    pub proposed_topology_digest: String,
    pub approval_id: String,
}

/// Why an approval record cannot authorize a proposed topology.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TopologyApprovalError {
    UnsafeProposal(Vec<super::PlacementViolation>),
    Missing,
    IncompleteScope,
    ScopeMismatch,
    StaleGraph,
    StaleConstraints,
    StaleSourceTopology,
    StaleProposal,
    InvalidApprovalId,
    Digest(String),
}
