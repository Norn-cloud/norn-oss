use std::collections::{BTreeMap, BTreeSet};

use norn_ir::cell_id::CellId;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AuthorityKind {
    Store,
    Branch,
    Warehouse,
    OrgUnit,
    LegalEntity,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AuthorityBoundary {
    pub kind: AuthorityKind,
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionPlacement {
    pub cell: CellId,
    pub offline_pinned: Option<CellId>,
    pub local_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PartitionTopology {
    placements: BTreeMap<AuthorityBoundary, PartitionPlacement>,
    exchange_allowed: BTreeMap<CellId, bool>,
}

impl PartitionTopology {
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

    #[must_use]
    pub const fn placements(&self) -> &BTreeMap<AuthorityBoundary, PartitionPlacement> {
        &self.placements
    }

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

    #[must_use]
    pub fn cell_for(&self, boundary: &AuthorityBoundary) -> Option<&CellId> {
        self.placements
            .get(boundary)
            .map(|placement| &placement.cell)
    }

    #[must_use]
    pub fn cells(&self) -> BTreeSet<&CellId> {
        self.exchange_allowed.keys().collect()
    }

    fn permits_endpoint(&self, cell: &CellId) -> bool {
        self.exchange_allowed.get(cell) == Some(&true)
    }

    #[must_use]
    pub fn permits_exchange(&self, left: &CellId, right: &CellId) -> bool {
        left != right && self.permits_endpoint(left) && self.permits_endpoint(right)
    }
}
