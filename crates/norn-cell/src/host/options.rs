//! Grouped per-commit admission options passed into `SqliteCell::commit_admitted`.

use norn_kernel::{FactKey, ObservationAuthorization, OwnedRowsCommitProof};

/// Provenance and authorization proofs attached to an admitted commit.
#[derive(Default)]
pub(crate) struct CommitProofs<'a> {
    pub(crate) authorization: Option<&'a ObservationAuthorization>,
    pub(crate) owned_rows: Option<OwnedRowsCommitProof>,
    pub(crate) stamp: Option<norn_kernel::CreatorStampProof>,
}

/// Optional execution attachments carried by an admitted commit.
#[derive(Default)]
pub(crate) struct CommitAttachments<'a> {
    pub(crate) quantity: Option<(&'a [norn_ir::quantity_ledger::QuantityRequest], &'a str)>,
    pub(crate) bookkeeping: Option<norn_ir::RuntimeValue>,
    pub(crate) settling: Option<crate::store::ParkedSettlement>,
}

/// Explicit per-commit admission options beyond the kernel `CellCommit`.
#[derive(Default)]
pub(crate) struct CommitOptions<'a> {
    pub(crate) proofs: CommitProofs<'a>,
    pub(crate) attachments: CommitAttachments<'a>,
    pub(crate) derived: &'a [(FactKey, Vec<String>)],
    pub(crate) references: &'a [norn_kernel::FactExpectation],
    pub(crate) property_reads: &'a [(norn_kernel::FactExpectation, Vec<String>)],
    pub(crate) mapped: &'a [crate::mapping_bundle::MappingBundle],
    pub(crate) mode: crate::function_receipt::ReceiptCommitMode,
    pub(crate) source_fence: crate::source_cursor::SourceReportFence<'a>,
    pub(crate) dispute_resolve: Option<crate::mapping_dispute_resolve::DisputeResolveProof<'a>>,
}

impl<'a> CommitOptions<'a> {
    pub(crate) fn with_quantity(
        mut self,
        requests: &'a [norn_ir::quantity_ledger::QuantityRequest],
        key: &'a str,
    ) -> Self {
        self.attachments.quantity = Some((requests, key));
        self
    }

    pub(crate) fn with_bookkeeping(mut self, event: norn_ir::RuntimeValue) -> Self {
        self.attachments.bookkeeping = Some(event);
        self
    }

    pub(crate) fn with_settling(
        mut self,
        settling: Option<crate::store::ParkedSettlement>,
    ) -> Self {
        self.attachments.settling = settling;
        self
    }

    pub(crate) fn with_authorization(mut self, auth: &'a ObservationAuthorization) -> Self {
        self.proofs.authorization = Some(auth);
        self
    }
}
