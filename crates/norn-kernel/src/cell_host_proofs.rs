use crate::cell_host::{FactWrite, LinkWrite};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatorStampProof {
    _private: (),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QuantityFenceMode {
    #[default]
    Explicit,
    AutoResolve,
}

#[doc = r"```compile_fail,E0451
use norn_kernel::OwnedRowsCommitProof;
fn forge() -> OwnedRowsCommitProof {
    OwnedRowsCommitProof {
        quantity: None,
        staged_writes: Vec::new(),
        staged_links: Vec::new(),
    }
}
```"]
#[doc = r"```compile_fail,E0624
use norn_kernel::OwnedRowsCommitProof;
let _proof = OwnedRowsCommitProof::new(&[], &[], None);
```"]
pub struct OwnedRowsCommitProof {
    quantity: Option<(
        norn_ir::quantity_ledger::QuantityRequest,
        String,
        QuantityFenceMode,
    )>,
    staged_writes: Vec<FactWrite>,
    staged_links: Vec<LinkWrite>,
}

impl OwnedRowsCommitProof {
    pub(crate) fn new(
        staged_writes: &[FactWrite],
        staged_links: &[LinkWrite],
        quantity: Option<(
            norn_ir::quantity_ledger::QuantityRequest,
            String,
            QuantityFenceMode,
        )>,
    ) -> Self {
        Self {
            quantity,
            staged_writes: staged_writes.to_vec(),
            staged_links: staged_links.to_vec(),
        }
    }

    #[must_use]
    pub fn quantity(&self) -> Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)> {
        self.quantity
            .as_ref()
            .map(|(request, key, _)| (request, key.as_str()))
    }

    #[must_use]
    pub fn quantity_fence_mode(&self) -> QuantityFenceMode {
        self.quantity
            .as_ref()
            .map_or(QuantityFenceMode::Explicit, |(_, _, mode)| *mode)
    }

    pub(crate) fn staged_writes(&self) -> &[FactWrite] {
        &self.staged_writes
    }

    pub(crate) fn staged_links(&self) -> &[LinkWrite] {
        &self.staged_links
    }
}
