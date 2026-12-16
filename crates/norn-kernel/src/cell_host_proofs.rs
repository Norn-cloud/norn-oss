#![doc = " Kernel-issued quantity fence modes and atomic owned-row commit proofs."]

use crate::cell_host::{
    CellCommit, Consumed, FactExpectation, FactWrite, LinkReadExpectation, LinkWrite,
    PredicateReadExpectation,
};

#[doc = " Opaque proof that creator-stamp fields were verified for a commit."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatorStampProof {
    _private: (),
}

#[doc = " How a quantity commit obtains its optimistic balance fences."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum QuantityFenceMode {
    #[doc = " Caller-supplied fences (including explicit empty lists, which fail closed)."]
    #[default]
    Explicit,
    #[doc = " Host resolves current balance versions inside the single-writer commit"]
    #[doc = " transaction and substitutes recorded fences on matching idempotent retries."]
    AutoResolve,
}

#[doc = " One-use in-process authority for the kernel's atomic owned-row commit."]
#[doc = ""]
#[doc = " The proof has no wire representation and no public constructor. It is"]
#[doc = " created only after the kernel has prepared and authorized the complete"]
#[doc = " parent/child mutation, then consumed by the host admission check."]
#[allow(
    dead_code,
    reason = "proof fields retained for host owned-row commit verification"
)]
pub struct OwnedRowsCommitProof {
    quantity: Option<(
        norn_ir::quantity_ledger::QuantityRequest,
        String,
        QuantityFenceMode,
    )>,
    max_events: u32,
    consumes: Option<Consumed>,
    reads: Vec<FactExpectation>,
    writes: Vec<FactWrite>,
    links: Vec<LinkWrite>,
    link_reads: Vec<LinkReadExpectation>,
    predicate_reads: Vec<PredicateReadExpectation>,
}

#[allow(
    dead_code,
    reason = "proof accessors retained for host owned-row commit verification"
)]
impl OwnedRowsCommitProof {
    pub(crate) fn new<E, C, T>(
        commit: &CellCommit<E, C, T>,
        max_events: u32,
        quantity: Option<(
            norn_ir::quantity_ledger::QuantityRequest,
            String,
            QuantityFenceMode,
        )>,
    ) -> Self {
        Self {
            quantity,
            max_events,
            consumes: commit.consumes.clone(),
            reads: commit.reads.clone(),
            writes: commit.writes.clone(),
            links: commit.links.clone(),
            link_reads: commit.link_reads.clone(),
            predicate_reads: commit.predicate_reads.clone(),
        }
    }

    #[doc = " Kernel-prepared quantity intent and action identity, if this transaction"]
    #[doc = " has one. Hosts must commit it atomically with the owned-row writes."]
    #[must_use]
    pub fn quantity(&self) -> Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)> {
        self.quantity
            .as_ref()
            .map(|(request, key, _)| (request, key.as_str()))
    }

    #[doc = " Whether the host should auto-resolve balance fences for this transaction."]
    #[must_use]
    pub fn quantity_fence_mode(&self) -> QuantityFenceMode {
        self.quantity
            .as_ref()
            .map_or(QuantityFenceMode::Explicit, |(_, _, mode)| *mode)
    }

    pub(crate) const fn max_events(&self) -> u32 {
        self.max_events
    }

    pub(crate) const fn consumes(&self) -> Option<&Consumed> {
        self.consumes.as_ref()
    }

    pub(crate) fn reads(&self) -> &[FactExpectation] {
        &self.reads
    }

    pub(crate) fn writes(&self) -> &[FactWrite] {
        &self.writes
    }

    pub(crate) fn links(&self) -> &[LinkWrite] {
        &self.links
    }

    pub(crate) fn link_reads(&self) -> &[LinkReadExpectation] {
        &self.link_reads
    }

    pub(crate) fn predicate_reads(&self) -> &[PredicateReadExpectation] {
        &self.predicate_reads
    }
}
