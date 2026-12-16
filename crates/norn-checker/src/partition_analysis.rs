#![doc = " Minimal partition topology types retained for `norn-cell` federation."]

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::cell_id::CellId;

#[doc = " Kind of real-world authority that can own a partition."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuthorityKind {
    #[doc = " Retail location."]
    Store,
    #[doc = " Operating branch."]
    Branch,
    #[doc = " Stock or fulfillment location."]
    Warehouse,
    #[doc = " Organization unit."]
    OrgUnit,
    #[doc = " Legal entity."]
    LegalEntity,
}

#[doc = " A named instance of an organizational authority."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AuthorityBoundary {
    #[doc = " The kind of organizational scope."]
    pub kind: AuthorityKind,
    #[doc = " Stable scope key, qualified by its organization where necessary."]
    pub scope: String,
}

impl AuthorityBoundary {
    fn digest_key(&self) -> (&'static str, &str) {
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

#[doc = " One placement and its hard constraints."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionPlacement {
    #[doc = " The cell hosting the entire authority boundary."]
    pub cell: CellId,
    #[doc = " The boundary must remain on this cell and support disconnected writes."]
    pub offline_pinned: Option<CellId>,
    #[doc = " The boundary cannot participate in cross-cell exchanges."]
    pub local_only: bool,
}

#[doc = " A complete candidate assignment of authority boundaries to cells."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionTopology {
    placements: BTreeMap<AuthorityBoundary, PartitionPlacement>,
    exchange_allowed: BTreeMap<CellId, bool>,
}

impl PartitionTopology {
    #[doc = " Declare an assignment. Return the first empty or wrongly pinned boundary."]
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

    #[doc = " The declared boundary assignment."]
    #[must_use]
    pub const fn placements(&self) -> &BTreeMap<AuthorityBoundary, PartitionPlacement> {
        &self.placements
    }

    #[doc = " Stable content digest used to bind a reviewed placement to its exact"]
    #[doc = " candidate."]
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

    #[doc = " Resolve a declared logical authority to its host-independent cell."]
    #[must_use]
    pub fn cell_for(&self, boundary: &AuthorityBoundary) -> Option<&CellId> {
        self.placements
            .get(boundary)
            .map(|placement| &placement.cell)
    }

    #[doc = " Logical cells present in the assignment."]
    #[must_use]
    pub fn cells(&self) -> BTreeSet<&CellId> {
        self.exchange_allowed.keys().collect()
    }

    fn permits_endpoint(&self, cell: &CellId) -> bool {
        self.exchange_allowed.get(cell) == Some(&true)
    }

    #[doc = " A cell-wide message requires both endpoints to be declared and free of"]
    #[doc = " local-only boundaries."]
    #[must_use]
    pub fn permits_exchange(&self, left: &CellId, right: &CellId) -> bool {
        left != right && self.permits_endpoint(left) && self.permits_endpoint(right)
    }
}
