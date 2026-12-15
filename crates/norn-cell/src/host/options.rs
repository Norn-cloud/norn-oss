//! Grouped per-commit admission options passed into `SqliteCell::commit_admitted`.

use std::collections::BTreeSet;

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
    pub(crate) quantity_auto_fence: bool,
    pub(crate) bookkeeping: Option<(norn_ir::RuntimeValue, Option<u64>)>,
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
    pub(crate) write_lineage: Option<&'a norn_kernel::action_commit::ActionWriteLineage>,
    pub(crate) cleared_link_markings: Option<&'a BTreeSet<String>>,
    pub(crate) action_call_markings: BTreeSet<String>,
    pub(crate) mapped: &'a [crate::mapping_bundle::MappingBundle],
    pub(crate) mode: crate::function_receipt::ReceiptCommitMode,
    pub(crate) source_fence: crate::source_cursor::SourceReportFence<'a>,
    pub(crate) dispute_resolve: Option<crate::mapping_dispute_resolve::DisputeResolveProof<'a>>,
    pub(crate) claim_fences: &'a [norn_kernel::action_commit::v2_claims::ClaimFence],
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
        self.attachments.bookkeeping = Some((event, None));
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

    pub(crate) fn for_action_proofs(
        stamp: Option<norn_kernel::CreatorStampProof>,
        quantity: Option<(
            &'a norn_ir::quantity_ledger::QuantityRequest,
            &'a str,
            norn_kernel::QuantityFenceMode,
        )>,
    ) -> Self {
        Self {
            proofs: CommitProofs {
                stamp,
                ..Default::default()
            },
            attachments: CommitAttachments {
                quantity: quantity.map(|(r, k, _)| (std::slice::from_ref(r), k)),
                quantity_auto_fence: matches!(
                    quantity,
                    Some((_, _, norn_kernel::QuantityFenceMode::AutoResolve))
                ),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub(crate) fn apply_reference_proof(
        &mut self,
        proof: Option<&'a norn_kernel::action_commit::ActionReferenceReads>,
        model: &crate::Model,
    ) {
        let Some(p) = proof else {
            return;
        };
        if p.matches_governing_laws_and_settings(model.law_artifacts(), model.setting_artifacts()) {
            (self.references, self.property_reads) = (p.reference_reads(), p.property_reads());
            self.write_lineage = p.write_lineage();
        }
        if !p.cleared_link_markings().is_empty() {
            self.cleared_link_markings = Some(p.cleared_link_markings());
        }
        if !p.action_call_markings().is_empty() {
            p.action_call_markings()
                .clone_into(&mut self.action_call_markings);
        }
    }

    pub(crate) fn for_owned_rows(
        proof: OwnedRowsCommitProof,
        quantity: Option<&'a (norn_ir::quantity_ledger::QuantityRequest, String)>,
    ) -> Self {
        let quantity_auto_fence =
            proof.quantity_fence_mode() == norn_kernel::QuantityFenceMode::AutoResolve;
        Self {
            proofs: CommitProofs {
                owned_rows: Some(proof),
                ..Default::default()
            },
            attachments: CommitAttachments {
                quantity: quantity.map(|(r, k)| (std::slice::from_ref(r), k.as_str())),
                quantity_auto_fence,
                ..Default::default()
            },
            ..Default::default()
        }
    }
}
