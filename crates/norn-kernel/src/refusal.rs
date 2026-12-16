#![doc = " The runtime refusal taxonomy."]

use std::{collections::BTreeMap, fmt};

use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};

use crate::action_commit::ActionRefusal;
use crate::cell_host::{CommitError, FactKey};
use crate::decider::StepError;
use crate::decision_commit::DecisionRefusal;
use crate::limits::IngressLimitExceeded;
use crate::receipt_binding::ReceiptRefusal;

#[doc = " The category of a refusal: what the caller can do about it."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCategory {
    #[doc = " The target does not exist for this actor (absent or invisible)."]
    Visibility,
    #[doc = " The actor may see the target but may not do this."]
    Permission,
    #[doc = " The request is well-formed, but the current state does not allow it."]
    Precondition,
    #[doc = " State changed concurrently, or a retry does not match the original."]
    Conflict,
    #[doc = " The request or decision output is malformed or undeclared."]
    Invalid,
    #[doc = " A resource limit of the limit profile was exceeded."]
    Limit,
    #[doc = " The host failed; nothing was committed. Never carries details."]
    Internal,
}

impl RefusalCategory {
    #[doc = " The wire name of the category."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Visibility => "visibility",
            Self::Permission => "permission",
            Self::Precondition => "precondition",
            Self::Conflict => "conflict",
            Self::Invalid => "invalid",
            Self::Limit => "limit",
            Self::Internal => "internal",
        }
    }
}

impl fmt::Display for RefusalCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[doc = " The fixed message of every visibility refusal."]
pub const NOT_FOUND_MESSAGE: &str = "not found";
#[doc = " The fixed message of every internal refusal."]
pub const INTERNAL_MESSAGE: &str = "the cell could not complete the request; nothing was committed";

#[doc = " The safe, stable form of one refusal: `{code, category, message}`."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    #[doc = " Stable machine-readable code."]
    pub code: String,
    #[doc = " What the caller can do about it."]
    pub category: RefusalCategory,
    #[doc = " A message safe to show the caller."]
    pub message: String,
    #[doc = " Definition-derived law and operands, when the refusal identifies them."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RefusalReason>,
    #[doc = " Only engine-defined stale preparation/concurrency paths permit retry."]
    #[serde(default, skip_serializing_if = "is_false")]
    pub retryable: bool,
}

pub use norn_ir::RefusalReason;

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a field reference"
)]
fn is_false(value: &bool) -> bool {
    !value
}

impl Refusal {
    #[doc = " A refusal with `message`; visibility and internal refusals always get"]
    #[doc = " their fixed message instead."]
    #[must_use]
    pub fn new(code: &str, category: RefusalCategory, message: impl fmt::Display) -> Self {
        let message = match category {
            RefusalCategory::Visibility => NOT_FOUND_MESSAGE.to_owned(),
            RefusalCategory::Internal => INTERNAL_MESSAGE.to_owned(),
            RefusalCategory::Permission
            | RefusalCategory::Precondition
            | RefusalCategory::Conflict
            | RefusalCategory::Invalid
            | RefusalCategory::Limit => message.to_string(),
        };
        Self {
            code: code.to_owned(),
            category,
            message,
            reason: None,
            retryable: false,
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.code, self.category, self.message)
    }
}

#[doc = " A kernel refusal type that maps into the taxonomy."]
pub trait Refusable {
    #[doc = " The refusal's safe, stable form."]
    fn refusal(&self) -> Refusal;
}

impl<X> CommitError<X> {
    #[doc = " Stable machine-readable code of the refusal."]
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::ClassifiedLinkMutation => "commit.classified_link_mutation",
            Self::IdentityReuse => norn_checker::IDENTITY_REUSE,
            Self::IdentityCollision { .. } => norn_checker::IDENTITY_COLLISION,
            Self::ImmutableObject { .. } => "commit.immutable_object",
            Self::AtomicBoundary { .. } | Self::AtomicDeliveryBoundary { .. } => {
                norn_checker::execution_profile::ATOMIC_BOUNDARY_CODE
            }
            Self::DuplicateKey { .. } => "commit.duplicate_key",
            Self::NotPending { .. } => "commit.not_pending",
            Self::ReceiptNotAccepted { .. } => ReceiptRefusal::NotAccepted.code(),
            Self::Conflict { .. } => "commit.conflict",
            Self::DuplicateLink { .. } => "commit.duplicate_link",
            Self::IdentifierTooLong { .. } => "commit.identifier_too_long",
            Self::LinkConflict { .. } => "commit.link_conflict",
            Self::LinkReadConflict { .. } => "commit.link_read_conflict",
            Self::UnsupportedLinkRead { .. } => "commit.unsupported_link_read",
            Self::DuplicateLinkRead { .. } => "commit.duplicate_link_read",
            Self::LinkReadTooLarge { .. } => "commit.link_read_too_large",
            Self::InvalidLinkRead { .. } => "commit.invalid_link_read",
            Self::PredicateReadConflict { .. } => "commit.predicate_read_conflict",
            Self::UnsupportedPredicateRead { .. } => "commit.unsupported_predicate_read",
            Self::InvalidPredicateRead { .. } => "commit.invalid_predicate_read",
            Self::DanglingLink { .. } => "commit.dangling_link",
            Self::LinkTarget { .. } => "commit.link_target",
            Self::LinkCardinality { .. } => "commit.link_cardinality",
            Self::LinkRequired { .. } => "commit.link_required",
            Self::OwnedRowsProtected { .. } => "commit.owned_rows_protected",
            Self::TypeMismatch { .. } => "commit.type_mismatch",
            Self::EffectiveValues { .. } => "commit.effective_values",
            Self::TraversalLimitExceeded { .. } => "commit.traversal_limit_exceeded",
            Self::AccountingPosting { reason, .. } => reason.code(),
            Self::InvariantViolation { .. } => "commit.invariant_violation",
            Self::InvariantBudgetExceeded { .. } => "commit.invariant_budget_exceeded",
            Self::InvariantModel { .. } => "commit.invariant_model",
            Self::ObservationAuthorization => "commit.observation_authorization",
            Self::EventLimitExceeded { .. } => "commit.event_limit_exceeded",
            Self::Overflow => "commit.overflow",
            Self::Host(_) => "commit.host",
        }
    }

    #[doc = " The refusal's category."]
    #[must_use]
    pub const fn category(&self) -> RefusalCategory {
        match self {
            Self::ClassifiedLinkMutation | Self::ObservationAuthorization => {
                RefusalCategory::Permission
            }
            Self::IdentityReuse
            | Self::ImmutableObject { .. }
            | Self::DanglingLink { .. }
            | Self::LinkCardinality { .. }
            | Self::LinkRequired { .. }
            | Self::AccountingPosting { .. }
            | Self::InvariantViolation { .. } => RefusalCategory::Precondition,
            Self::IdentityCollision { .. }
            | Self::NotPending { .. }
            | Self::ReceiptNotAccepted { .. }
            | Self::Conflict { .. }
            | Self::LinkConflict { .. }
            | Self::LinkReadConflict { .. }
            | Self::PredicateReadConflict { .. } => RefusalCategory::Conflict,
            Self::IdentifierTooLong { .. }
            | Self::LinkReadTooLarge { .. }
            | Self::TraversalLimitExceeded { .. }
            | Self::InvariantBudgetExceeded { .. }
            | Self::EventLimitExceeded { .. }
            | Self::Overflow => RefusalCategory::Limit,
            Self::AtomicBoundary { .. }
            | Self::AtomicDeliveryBoundary { .. }
            | Self::DuplicateKey { .. }
            | Self::DuplicateLink { .. }
            | Self::UnsupportedLinkRead { .. }
            | Self::DuplicateLinkRead { .. }
            | Self::InvalidLinkRead { .. }
            | Self::UnsupportedPredicateRead { .. }
            | Self::InvalidPredicateRead { .. }
            | Self::LinkTarget { .. }
            | Self::OwnedRowsProtected { .. }
            | Self::TypeMismatch { .. }
            | Self::EffectiveValues { .. }
            | Self::InvariantModel { .. } => RefusalCategory::Invalid,
            Self::Host(_) => RefusalCategory::Internal,
        }
    }
}

fn invariant_reason(
    key: &FactKey,
    owner: &norn_ir::InvariantOwner,
    version: &str,
    id: &norn_ir::InvariantId,
    outcome: &norn_ir::DataQualityOutcome,
) -> RefusalReason {
    let mut values = BTreeMap::new();
    values.insert(
        "outcome".to_owned(),
        RuntimeValue::String(format!("{outcome:?}")),
    );
    RefusalReason {
        law: id.as_str().to_owned(),
        subject: format!("{}:{}", key.object_type.as_str(), key.key),
        values,
        pin: Some(norn_ir::DataQualityRuleRef::Invariant {
            owner: owner.clone(),
            invariant_id: id.clone(),
            version: version.to_owned(),
        }),
    }
}

impl<X> Refusable for CommitError<X> {
    fn refusal(&self) -> Refusal {
        let mut refusal = Refusal::new(self.code(), self.category(), self);
        if let Self::InvariantViolation {
            key,
            owner,
            version,
            id,
            outcome,
            ..
        } = self
        {
            refusal.reason = Some(invariant_reason(key, owner, version, id, outcome));
        }
        refusal.retryable = matches!(
            self,
            Self::Conflict { .. }
                | Self::LinkConflict { .. }
                | Self::LinkReadConflict { .. }
                | Self::PredicateReadConflict { .. }
        );
        refusal
    }
}

impl<X> DecisionRefusal<X> {
    #[doc = " The refusal's category."]
    #[must_use]
    pub const fn category(&self) -> RefusalCategory {
        match self {
            Self::ClassifiedLinkMutation => RefusalCategory::Permission,
            Self::ObjectMissing { .. } => RefusalCategory::Visibility,
            Self::IdentityReuse
            | Self::ObjectExists { .. }
            | Self::LifecyclePropertySet { .. }
            | Self::ImmutableStateWrite { .. }
            | Self::AccountingPosting { .. }
            | Self::InvariantViolation { .. } => RefusalCategory::Precondition,
            Self::IdentityCollision { .. } | Self::Stale { .. } | Self::NotPending { .. } => {
                RefusalCategory::Conflict
            }
            Self::EnvelopeExceeded { .. }
            | Self::IdentifierTooLong { .. }
            | Self::TurnEnvelopeExceeded { .. }
            | Self::InvariantBudgetExceeded { .. }
            | Self::TraversalLimitExceeded { .. }
            | Self::Overflow => RefusalCategory::Limit,
            Self::AtomicBoundary { .. }
            | Self::AtomicDeliveryBoundary { .. }
            | Self::ReadOnlyWorld
            | Self::PerformOutsideMain { .. }
            | Self::UnknownType { .. }
            | Self::InvalidOutput { .. } => RefusalCategory::Invalid,
            Self::Host(_) => RefusalCategory::Internal,
        }
    }
}

impl<X> Refusable for DecisionRefusal<X> {
    fn refusal(&self) -> Refusal {
        let mut refusal = Refusal::new(self.code(), self.category(), self);
        if let Self::InvariantViolation {
            key,
            owner,
            version,
            id,
            outcome,
            ..
        } = self
        {
            refusal.reason = Some(invariant_reason(key, owner, version, id, outcome));
        }
        refusal.retryable = matches!(self, Self::Stale { .. });
        refusal
    }
}

impl<X> ActionRefusal<X> {
    #[doc = " The refusal's category."]
    #[must_use]
    pub const fn category(&self) -> RefusalCategory {
        match self {
            Self::Decision(refusal) => refusal.category(),
            Self::TargetNotFound | Self::SliceObjectMissing { .. } => RefusalCategory::Visibility,
            Self::PermissionDenied { .. } => RefusalCategory::Permission,
            Self::IdempotencyConflict { .. }
            | Self::ApprovedIntentChanged
            | Self::StalePreconditionRead { .. }
            | Self::V2Refused { .. } => RefusalCategory::Conflict,
            Self::ReceiptRefused { reason } => reason.category(),
            Self::V2Domain { category, .. } => *category,
            Self::MissingScope { .. }
            | Self::UnsupportedEffect { .. }
            | Self::InvalidInput { .. } => RefusalCategory::Invalid,
        }
    }
}

impl<X> Refusable for ActionRefusal<X> {
    fn refusal(&self) -> Refusal {
        if let Self::Decision(refusal) = self {
            return refusal.refusal();
        }
        if let Self::V2Domain { refusal, .. } = self {
            return (**refusal).clone();
        }
        let mut refusal = Refusal::new(self.code(), self.category(), self);
        refusal.retryable = matches!(self, Self::StalePreconditionRead { .. });
        refusal
    }
}

impl<R: Refusable> StepError<R> {
    #[doc = " Stable machine-readable code, preserving a rejected domain's code."]
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Rejected(rejection) => rejection.refusal().code,
            Self::ReadOnlyWorld => "decision.read_only_world".to_owned(),
            Self::PerformOutsideMain { .. } => "decision.perform_outside_main".to_owned(),
            Self::EnvelopeExceeded { .. } => "decision.envelope_exceeded".to_owned(),
        }
    }

    #[doc = " The refusal's category."]
    #[must_use]
    pub fn category(&self) -> RefusalCategory {
        match self {
            Self::Rejected(rejection) => rejection.refusal().category,
            Self::ReadOnlyWorld | Self::PerformOutsideMain { .. } => RefusalCategory::Invalid,
            Self::EnvelopeExceeded { .. } => RefusalCategory::Limit,
        }
    }
}

impl<R: Refusable + fmt::Display> Refusable for StepError<R> {
    fn refusal(&self) -> Refusal {
        match self {
            Self::Rejected(rejection) => rejection.refusal(),
            Self::ReadOnlyWorld
            | Self::PerformOutsideMain { .. }
            | Self::EnvelopeExceeded { .. } => Refusal::new(&self.code(), self.category(), self),
        }
    }
}

impl Refusable for IngressLimitExceeded {
    fn refusal(&self) -> Refusal {
        Refusal::new("ingress.limit_exceeded", RefusalCategory::Limit, self)
    }
}
