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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptReference(Digest);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReferenceError {
    #[error("action.receipt_body_forbidden")]
    BodyForbidden,
    #[error("action.receipt_reference_invalid")]
    InvalidDigest,
}

impl ReceiptReference {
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

    #[must_use]
    pub const fn digest(&self) -> &Digest {
        &self.0
    }
}

pub enum ReceiptResolution<'a> {
    Unknown,
    Replayed,
    Accepted {
        acceptance: &'a Acceptance,
        receipt: &'a FunctionReceipt,
    },
}

pub trait AcceptedReceiptStore {
    type Error;
    fn resolve(&self, reference: &Digest) -> Result<ReceiptResolution<'_>, Self::Error>;
}

#[derive(Debug, thiserror::Error)]
pub enum ReceiptBindingError<E> {
    #[error("action.receipt_unknown")]
    Unknown,
    #[error("action.receipt_replayed")]
    Replayed,
    #[error("action.receipt_binding_mismatch")]
    Mismatch,
    #[error("action.receipt_not_accepted")]
    NotAccepted,
    #[error("action.receipt_result_type")]
    ResultType,
    #[error("receipt identity: {0}")]
    Canonical(#[from] norn_ir::canonical::CanonicalJsonError),
    #[error("receipt store: {0}")]
    Store(E),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReceiptRefusal {
    BodyForbidden,
    ReferenceInvalid,
    EffectUnsupported,
    Unknown,
    Replayed,
    BindingMismatch,
    NotAccepted,
    ResultType,
    RunMismatch,
    NotPending,
}

impl ReceiptRefusal {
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
    #[must_use]
    pub const fn run(&self) -> &RunRef {
        &self.run
    }

    #[must_use]
    pub const fn manifest(&self) -> &Digest {
        &self.manifest
    }

    #[must_use]
    pub fn with_receiving_action(mut self, action_id: String) -> Self {
        self.receiving_action = Some(action_id);
        self
    }

    #[must_use]
    pub fn receiving_action(&self) -> Option<&str> {
        self.receiving_action.as_deref()
    }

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

    #[must_use]
    pub fn into_parts(self) -> (Digest, T, Acceptance) {
        (self.digest, self.result, self.acceptance)
    }
}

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
