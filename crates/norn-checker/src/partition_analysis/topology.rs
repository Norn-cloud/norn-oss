use std::collections::{BTreeMap, BTreeSet};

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
}

impl PartitionTopology {
    /// Declare an assignment. Return the first empty or wrongly pinned boundary.
    pub fn new(
        placements: BTreeMap<AuthorityBoundary, PartitionPlacement>,
    ) -> Result<Self, AuthorityBoundary> {
        for (boundary, placement) in &placements {
            if boundary.scope.trim().is_empty()
                || placement
                    .offline_pinned
                    .as_ref()
                    .is_some_and(|cell| *cell != placement.cell)
            {
                return Err(boundary.clone());
            }
        }
        Ok(Self { placements })
    }

    /// The declared boundary assignment.
    #[must_use]
    pub const fn placements(&self) -> &BTreeMap<AuthorityBoundary, PartitionPlacement> {
        &self.placements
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
        self.placements
            .values()
            .map(|placement| &placement.cell)
            .collect()
    }

    /// A cell-wide message requires both endpoints to be declared and free of
    /// local-only boundaries. It carries no more specific scope authority.
    #[must_use]
    pub fn permits_exchange(&self, left: &CellId, right: &CellId) -> bool {
        left != right
            && [left, right].into_iter().all(|cell| {
                let mut placements = self
                    .placements
                    .values()
                    .filter(|placement| placement.cell == *cell);
                placements.next().is_some_and(|first| !first.local_only)
                    && placements.all(|placement| !placement.local_only)
            })
    }
}
