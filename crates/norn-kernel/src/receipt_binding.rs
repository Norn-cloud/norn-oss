#![doc = " RECEIPT-AUTH-BIND-1: action input names evidence; only the host resolves it."]
#![doc = " Binding does not consume a receipt. The action commit must fence its acceptance"]
#![doc = " reads and record consumption atomically; this is not publication authority."]

use crate::receipt_decision::{
    AcceptedPins, BindingPins, CommitPinRefusal, CommitPins, ConsumedResult, commit_pins_bind,
    pins_bind,
};
use crate::result_reconciliation::Acceptance;
use norn_ir::{
    RuntimeValue,
    function::{Digest, FunctionOutcome, FunctionReceipt, RunRef},
};
use serde::de::DeserializeOwned;

#[doc = " A receipt reference admitted from action JSON; no receipt body is accepted."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptReference(Digest);

#[doc = " Invalid action-side receipt argument."]
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReferenceError {
    #[doc = " Receipt bodies and other structured values are never authority."]
    #[error("action.receipt_body_forbidden")]
    BodyForbidden,
    #[doc = " A reference must be a content digest, never a mutable identifier."]
    #[error("action.receipt_reference_invalid")]
    InvalidDigest,
}

impl ReceiptReference {
    #[doc = " Admit only a digest string, refusing a supplied body even if it is valid."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " A structured body, non-string value, or malformed content digest."]
    pub fn parse(value: &RuntimeValue) -> Result<Self, ReferenceError> {
        let RuntimeValue::String(text) = value else {
            return Err(ReferenceError::BodyForbidden);
        };
        if text.len() != 71 {
            return Err(ReferenceError::InvalidDigest);
        }
        let digest = Digest(text.clone());
        if !digest.is_well_formed() {
            return Err(ReferenceError::InvalidDigest);
        }
        Ok(Self(digest))
    }

    #[doc = " Immutable receipt identity the host must resolve."]
    #[must_use]
    pub const fn digest(&self) -> &Digest {
        &self.0
    }
}

#[doc = " A host-scoped lookup of already authenticated, reconciled receipt evidence."]
pub enum ReceiptResolution<'a> {
    #[doc = " No accepted receipt in the current tenant/world/authority context."]
    Unknown,
    #[doc = " A prior action already consumed this receipt; exact action retries are"]
    #[doc = " handled by normal commit idempotency before this binding is evaluated."]
    Replayed,
    #[doc = " Authentic receipt and its persisted reconciliation acceptance."]
    Accepted {
        #[doc = " Acceptance produced by the existing result reconciliation path."]
        acceptance: &'a Acceptance,
        #[doc = " Receipt authenticated and retained by the host, never action JSON."]
        receipt: &'a FunctionReceipt,
    },
}

#[doc = " The existing host receipt store supplies authentication and scope checks."]
#[doc = " Implementations must resolve persisted acceptance and consumption state;"]
#[doc = " they must never manufacture acceptance from the action's input payload."]
pub trait AcceptedReceiptStore {
    #[doc = " Host storage failure."]
    type Error;
    #[doc = " Resolve within current tenant, world and authority; inaccessible evidence"]
    #[doc = " is `Unknown`. The accepting action must fence this read at commit."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " Host storage or authentication failure."]
    fn resolve(&self, reference: &Digest) -> Result<ReceiptResolution<'_>, Self::Error>;
}

#[doc = " A refused binding cannot supply a typed result or acceptance to an action."]
#[derive(Debug, thiserror::Error)]
pub enum ReceiptBindingError<E> {
    #[doc = " Reference is absent or inaccessible."]
    #[error("action.receipt_unknown")]
    Unknown,
    #[doc = " Receipt was consumed by an earlier action."]
    #[error("action.receipt_replayed")]
    Replayed,
    #[doc = " Stored acceptance and requested/actual receipt identities disagree."]
    #[error("action.receipt_binding_mismatch")]
    Mismatch,
    #[doc = " Only accepted successful results can become checked action inputs."]
    #[error("action.receipt_not_accepted")]
    NotAccepted,
    #[doc = " The accepted summary does not decode to the action's declared result type."]
    #[error("action.receipt_result_type")]
    ResultType,
    #[doc = " Canonical identity cannot be computed."]
    #[error("receipt identity: {0}")]
    Canonical(#[from] norn_ir::canonical::CanonicalJsonError),
    #[doc = " Host refused the lookup."]
    #[error("receipt store: {0}")]
    Store(E),
}

#[doc = " RECEIPT-EFFECT-1: why an action call cannot consume its receipt."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReceiptRefusal {
    #[doc = " The input supplied a body, not a reference."]
    BodyForbidden,
    #[doc = " The reference is not a content digest."]
    ReferenceInvalid,
    #[doc = " The host does not support receipt effects, or the acceptance needs"]
    #[doc = " fences this path has not qualified."]
    EffectUnsupported,
    #[doc = " No accepted receipt is visible under this reference."]
    Unknown,
    #[doc = " An earlier action consumed the receipt."]
    Replayed,
    #[doc = " The receipt's pins disagree with its acceptance or declaration."]
    BindingMismatch,
    #[doc = " The receipt is not an accepted success."]
    NotAccepted,
    #[doc = " The accepted summary does not fit the declared bindings."]
    ResultType,
    #[doc = " The receipt belongs to another run or generation."]
    RunMismatch,
    #[doc = " The receipt's delivery is no longer pending at commit."]
    NotPending,
}

impl ReceiptRefusal {
    #[doc = " Stable `action.receipt_*` code."]
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::BodyForbidden => "action.receipt_body_forbidden",
            Self::ReferenceInvalid => "action.receipt_reference_invalid",
            Self::EffectUnsupported => "action.receipt_effect_unsupported",
            Self::Unknown => "action.receipt_unknown",
            Self::Replayed => "action.receipt_replayed",
            Self::BindingMismatch => "action.receipt_binding_mismatch",
            Self::NotAccepted => "action.receipt_not_accepted",
            Self::ResultType => "action.receipt_result_type",
            Self::RunMismatch => "action.receipt_run_mismatch",
            Self::NotPending => "action.receipt_not_pending",
        }
    }

    #[doc = " The refusal's category: an unknown receipt is indistinguishable from"]
    #[doc = " an invisible one; consumption races are conflicts."]
    #[must_use]
    pub const fn category(self) -> crate::refusal::RefusalCategory {
        use crate::refusal::RefusalCategory;
        match self {
            Self::Unknown => RefusalCategory::Visibility,
            Self::Replayed | Self::NotPending => RefusalCategory::Conflict,
            Self::BodyForbidden
            | Self::ReferenceInvalid
            | Self::EffectUnsupported
            | Self::BindingMismatch
            | Self::NotAccepted
            | Self::ResultType
            | Self::RunMismatch => RefusalCategory::Invalid,
        }
    }
}

impl<E> ReceiptBindingError<E> {
    #[doc = " The receipt refusal, or the host failure, which is never a refusal."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " The host's own failure ([`ReceiptBindingError::Store`])."]
    pub fn into_refusal(self) -> Result<ReceiptRefusal, E> {
        match self {
            Self::Unknown => Ok(ReceiptRefusal::Unknown),
            Self::Replayed => Ok(ReceiptRefusal::Replayed),
            Self::Mismatch | Self::Canonical(_) => Ok(ReceiptRefusal::BindingMismatch),
            Self::NotAccepted => Ok(ReceiptRefusal::NotAccepted),
            Self::ResultType => Ok(ReceiptRefusal::ResultType),
            Self::Store(error) => Err(error),
        }
    }
}

impl From<ReferenceError> for ReceiptRefusal {
    fn from(error: ReferenceError) -> Self {
        match error {
            ReferenceError::BodyForbidden => Self::BodyForbidden,
            ReferenceError::InvalidDigest => Self::ReferenceInvalid,
        }
    }
}

#[doc = " A checked digest/result pair, retaining reconciliation reads for the commit."]
#[derive(Debug)]
pub struct ReceiptBinding<T> {
    digest: Digest,
    result: T,
    acceptance: Acceptance,
    run: RunRef,
    manifest: Digest,
    receiving_action: Option<String>,
}

impl<T> ReceiptBinding<T> {
    #[doc = " The authenticated receipt's `Run` and generation."]
    #[must_use]
    pub const fn run(&self) -> &RunRef {
        &self.run
    }

    #[doc = " The Function manifest the authenticated receipt executed."]
    #[must_use]
    pub const fn manifest(&self) -> &Digest {
        &self.manifest
    }

    #[doc = " Pin the exact receiving action id bound at connector dispatch time."]
    #[must_use]
    pub fn with_receiving_action(mut self, action_id: String) -> Self {
        self.receiving_action = Some(action_id);
        self
    }

    #[doc = " The bound receiving action id, if this receipt came from a bound"]
    #[doc = " connector command."]
    #[must_use]
    pub fn receiving_action(&self) -> Option<&str> {
        self.receiving_action.as_deref()
    }

    #[doc = " RUN-BIND-1 plus connector receiver binding: verify manifest, target run,"]
    #[doc = " generation, and (when bound at dispatch) the receiving action id."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " [`ReceiptRefusal::BindingMismatch`] for another manifest or receiving"]
    #[doc = " action, then [`ReceiptRefusal::RunMismatch`] for another run or"]
    #[doc = " generation."]
    pub(crate) fn check_commit_for_action(
        &self,
        declared_manifest: &Digest,
        target_run: &str,
        action_id: &str,
    ) -> Result<(), ReceiptRefusal> {
        self.check_commit(declared_manifest, target_run)?;
        if let Some(bound_action) = &self.receiving_action
            && bound_action != action_id
        {
            return Err(ReceiptRefusal::BindingMismatch);
        }
        Ok(())
    }

    #[doc = " RUN-BIND-1: the receipt binds exactly the action's commit: it executed"]
    #[doc = " `declared_manifest`, under `target_run`, at the generation its result"]
    #[doc = " record and command state carry."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " [`ReceiptRefusal::BindingMismatch`] for another manifest, then"]
    #[doc = " [`ReceiptRefusal::RunMismatch`] for another run or generation."]
    pub(crate) fn check_commit(
        &self,
        declared_manifest: &Digest,
        target_run: &str,
    ) -> Result<(), ReceiptRefusal> {
        commit_pins_bind(&CommitPins {
            manifest: &self.manifest,
            declared_manifest,
            run: self.run.id.as_str(),
            target: target_run,
            run_generation: self.run.generation,
            record_generation: self.acceptance.record.generation.0,
            state_generation: self.acceptance.state.generation.0,
        })
        .map_err(|refusal| match refusal {
            CommitPinRefusal::ManifestMismatch => ReceiptRefusal::BindingMismatch,
            CommitPinRefusal::RunMismatch => ReceiptRefusal::RunMismatch,
        })
    }

    #[doc = " Move the typed result and its exact receipt/acceptance pins into preparation."]
    #[must_use]
    pub fn into_parts(self) -> (Digest, T, Acceptance) {
        (self.digest, self.result, self.acceptance)
    }
}

#[doc = " Resolve a reference through the host and bind only its authenticated result."]
#[doc = " RECEIPT-AUTH-BIND-1 includes the full receipt digest, successful reconciliation,"]
#[doc = " command/generation/attempt and deterministic result identity. Ordinary action"]
#[doc = " JSON never supplies receipt evidence. Consumption still belongs to the commit."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Unknown/replayed evidence, mismatched acceptance/digests, failure outcomes,"]
#[doc = " wrong result type, canonicalization or host storage failure."]
pub fn bind_receipt<T: DeserializeOwned, S: AcceptedReceiptStore>(
    store: &S,
    reference: &ReceiptReference,
) -> Result<ReceiptBinding<T>, ReceiptBindingError<S::Error>> {
    let (acceptance, receipt) = match store
        .resolve(reference.digest())
        .map_err(ReceiptBindingError::Store)?
    {
        ReceiptResolution::Unknown => return Err(ReceiptBindingError::Unknown),
        ReceiptResolution::Replayed => return Err(ReceiptBindingError::Replayed),
        ReceiptResolution::Accepted {
            acceptance,
            receipt,
        } => (acceptance, receipt),
    };
    let record = &acceptance.record;
    if record.classification.is_some() || record.reason.is_some() {
        return Err(ReceiptBindingError::NotAccepted);
    }
    let digest = receipt.content_digest()?;
    let result_identity = receipt.result_identity()?;
    let consumed = match &acceptance.consumed {
        crate::cell_host::Consumed::Result {
            command,
            generation,
        } => Some(ConsumedResult {
            command: &command.0,
            generation: generation.0,
        }),
        crate::cell_host::Consumed::Timer { .. }
        | crate::cell_host::Consumed::Observation { .. } => None,
    };
    let accepted = acceptance
        .state
        .accepted
        .as_ref()
        .map(|accepted| AcceptedPins {
            receipt: &accepted.receipt,
            result_identity: &accepted.result_identity,
            generation: accepted.generation.0,
        });
    let pins = BindingPins {
        requested: &reference.0,
        receipt_digest: &digest,
        receipt_result_identity: &result_identity,
        receipt_command: &receipt.command_id,
        receipt_generation: receipt.run.generation,
        receipt_attempt: receipt.attempt,
        record_receipt: &record.receipt,
        record_result_identity: &record.result_identity,
        record_command: &record.command.0,
        record_generation: record.generation.0,
        record_attempt: record.attempt,
        state_generation: acceptance.state.generation.0,
        state_cancelled: acceptance.state.cancelled,
        consumed,
        accepted,
    };
    if !pins_bind(&pins) {
        return Err(ReceiptBindingError::Mismatch);
    }
    let FunctionOutcome::Success(success) = &receipt.outcome else {
        return Err(ReceiptBindingError::NotAccepted);
    };
    let result = norn_ir::runtime::decode(&RuntimeValue::Object(success.summary.clone()))
        .map_err(|_invalid_summary| ReceiptBindingError::ResultType)?;
    Ok(ReceiptBinding {
        digest,
        result,
        acceptance: acceptance.clone(),
        run: receipt.run.clone(),
        manifest: receipt.manifest.clone(),
        receiving_action: None,
    })
}
