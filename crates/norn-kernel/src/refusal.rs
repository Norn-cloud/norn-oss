use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use norn_ir::Keyed as _;
use norn_ir::RuntimeValue;
use serde::{Deserialize, Serialize};

use crate::action_commit::ActionRefusal;
use crate::action_commit::v2_exec::seen::{SEEN_CHANGED, SEEN_CHANGED_MESSAGE};
use crate::cell_host::{CommitError, FactKey};
use crate::decider::StepError;
use crate::decision_commit::DecisionRefusal;
use crate::limits::IngressLimitExceeded;
use crate::receipt_binding::ReceiptRefusal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCategory {
    Visibility,
    Permission,
    Precondition,
    Conflict,
    Invalid,
    Limit,
    Internal,
}

impl RefusalCategory {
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

pub const NOT_FOUND_MESSAGE: &str = "not found";
pub const INTERNAL_MESSAGE: &str = "the cell could not complete the request; nothing was committed";

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub code: String,
    pub category: RefusalCategory,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authored_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<RefusalReason>,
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
            authored_message: None,
            reason: None,
            retryable: false,
        }
    }

    #[must_use]
    pub fn with_authored_message(mut self, message: Option<&str>) -> Self {
        match self.category {
            RefusalCategory::Visibility | RefusalCategory::Internal => {
                self.authored_message = None;
            }
            RefusalCategory::Permission
            | RefusalCategory::Precondition
            | RefusalCategory::Conflict
            | RefusalCategory::Invalid
            | RefusalCategory::Limit => {
                self.authored_message = message
                    .filter(|text| norn_ir::v2::refusal::is_valid_refusal_message(text))
                    .map(str::to_owned);
            }
        }
        self
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.code, self.category, self.message)
    }
}

pub const IMMUTABLE_OBJECT: &str = "commit.immutable_object";
pub const CREATE_ONLY_FIELD: &str = "commit.create_only_field";

pub trait Refusable {
    fn refusal(&self) -> Refusal;
}

impl<X> CommitError<X> {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::ClassifiedLinkMutation => "commit.classified_link_mutation",
            Self::IdentityReuse => norn_checker::IDENTITY_REUSE,
            Self::IdentityCollision { .. } => norn_checker::IDENTITY_COLLISION,
            Self::ImmutableObject { .. } => IMMUTABLE_OBJECT,
            Self::ImmutableStateWrite { .. } => norn_ir::lifecycle_codes::IMMUTABLE_STATE_WRITE,
            Self::CreateOnlyField { .. } => CREATE_ONLY_FIELD,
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
            Self::DerivedAggregateViolation { .. } => "commit.derived_aggregate_violation",
            Self::ReversalViolation { .. } => "commit.reversal_violation",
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

    #[must_use]
    pub const fn category(&self) -> RefusalCategory {
        match self {
            Self::ClassifiedLinkMutation | Self::ObservationAuthorization => {
                RefusalCategory::Permission
            }
            Self::IdentityReuse
            | Self::ImmutableObject { .. }
            | Self::ImmutableStateWrite { .. }
            | Self::CreateOnlyField { .. }
            | Self::DanglingLink { .. }
            | Self::LinkCardinality { .. }
            | Self::LinkRequired { .. }
            | Self::AccountingPosting { .. }
            | Self::DerivedAggregateViolation { .. }
            | Self::ReversalViolation { .. }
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
    #[must_use]
    pub const fn category(&self) -> RefusalCategory {
        match self {
            Self::ClassifiedLinkMutation => RefusalCategory::Permission,
            Self::ObjectMissing { .. } => RefusalCategory::Visibility,
            Self::IdentityReuse
            | Self::ObjectExists { .. }
            | Self::LifecyclePropertySet { .. }
            | Self::ImmutableObject { .. }
            | Self::ImmutableStateWrite { .. }
            | Self::CreateOnlyField { .. }
            | Self::AccountingPosting { .. }
            | Self::InvariantViolation { .. } => RefusalCategory::Precondition,
            Self::IdentityCollision { .. }
            | Self::Stale { .. }
            | Self::Conflict { .. }
            | Self::NotPending { .. } => RefusalCategory::Conflict,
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
        refusal.retryable = matches!(self, Self::Stale { .. } | Self::Conflict { .. });
        refusal
    }
}

impl<X> ActionRefusal<X> {
    #[must_use]
    pub const fn category(&self) -> RefusalCategory {
        match self {
            Self::Decision(refusal) => refusal.category(),
            Self::TargetNotFound | Self::SliceObjectMissing { .. } => RefusalCategory::Visibility,
            Self::PermissionDenied { .. } => RefusalCategory::Permission,
            Self::IdempotencyConflict { .. }
            | Self::ApprovedIntentChanged
            | Self::StalePreconditionRead { .. }
            | Self::SeenChanged { .. }
            | Self::V2Refused { .. } => RefusalCategory::Conflict,
            Self::ReceiptRefused { reason } => reason.category(),
            Self::V2Domain { category, .. } => *category,
            Self::MissingScope { .. }
            | Self::UnsupportedEffect { .. }
            | Self::InvalidInput { .. } => RefusalCategory::Invalid,
        }
    }
}

fn seen_changed_reason(changed: &BTreeMap<String, BTreeSet<String>>) -> RefusalReason {
    RefusalReason {
        law: SEEN_CHANGED.to_owned(),
        subject: "seen".to_owned(),
        values: changed
            .iter()
            .map(|(binding, fields)| {
                let fields = fields.iter().cloned().map(RuntimeValue::String).collect();
                (binding.clone(), RuntimeValue::Array(fields))
            })
            .keyed(),
        pin: None,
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
        if let Self::SeenChanged { changed } = self {
            refusal.reason = Some(seen_changed_reason(changed));
            return refusal.with_authored_message(Some(SEEN_CHANGED_MESSAGE));
        }
        refusal
    }
}

impl<R: Refusable> StepError<R> {
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::Rejected(rejection) => rejection.refusal().code,
            Self::ReadOnlyWorld => "decision.read_only_world".to_owned(),
            Self::PerformOutsideMain { .. } => "decision.perform_outside_main".to_owned(),
            Self::EnvelopeExceeded { .. } => "decision.envelope_exceeded".to_owned(),
        }
    }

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

#[cfg(test)]
mod tests {
    use super::{INTERNAL_MESSAGE, NOT_FOUND_MESSAGE, Refusal, RefusalCategory};

    #[test]
    fn authored_message_respects_protected_categories_and_omits_when_absent() {
        let plain = Refusal::new(
            "desk.closed",
            RefusalCategory::Conflict,
            "This ticket is already closed.",
        )
        .with_authored_message(Some("This ticket is already closed."));
        assert_eq!(
            plain.authored_message.as_deref(),
            Some("This ticket is already closed.")
        );
        let invalid = Refusal::new("desk.closed", RefusalCategory::Conflict, "fallback")
            .with_authored_message(Some("bad {interp}"));
        assert_eq!(invalid.authored_message, None);
        let hidden = Refusal::new("desk.secret", RefusalCategory::Visibility, "secret")
            .with_authored_message(Some("Secret record exists."));
        assert_eq!(hidden.message, NOT_FOUND_MESSAGE);
        assert_eq!(hidden.authored_message, None);
        let internal = Refusal::new("desk.crash", RefusalCategory::Internal, "secret")
            .with_authored_message(Some("Internal failure detail."));
        assert_eq!(internal.message, INTERNAL_MESSAGE);
        assert_eq!(internal.authored_message, None);
    }
}
