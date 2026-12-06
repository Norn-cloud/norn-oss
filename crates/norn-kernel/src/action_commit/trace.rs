//! Ephemeral decision evidence. These records never enter a commit or receipt.

use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionDecisionTrace {
    pub preconditions: Vec<PreconditionTrace>,
    pub lifecycle: Vec<LifecycleTrace>,
    pub laws: Vec<LawTrace>,
    pub written_types: std::collections::BTreeSet<String>,
    pub laws_absent_for_written_types: std::collections::BTreeSet<String>,
    pub approval: ApprovalTrace,
    pub immutable_refusals: Vec<ImmutableRefusalTrace>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreconditionTrace {
    pub index: usize,
    pub satisfied: bool,
}

/// Outcome of evaluating a lifecycle transition after immutability checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleTransitionVerdict {
    /// Immutability was checked and the transition guards permitted the change.
    Permitted,
    /// Immutability was checked and the transition or its guards refused it.
    Denied,
}

impl LifecycleTransitionVerdict {
    /// Construct a verdict from whether the transition guards succeeded.
    #[must_use]
    pub const fn from_permitted(permitted: bool) -> Self {
        if permitted {
            Self::Permitted
        } else {
            Self::Denied
        }
    }

    /// Whether the transition was permitted.
    #[must_use]
    pub const fn is_permitted(self) -> bool {
        matches!(self, Self::Permitted)
    }

    /// Immutability is checked on every traced lifecycle transition.
    #[must_use]
    pub const fn immutable_checked(self) -> bool {
        true
    }
}

impl Serialize for LifecycleTransitionVerdict {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("LifecycleTransitionVerdict", 2)?;
        state.serialize_field("immutableChecked", &self.immutable_checked())?;
        state.serialize_field("permitted", &self.is_permitted())?;
        state.end()
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LifecycleTrace {
    pub object_type: String,
    pub key: String,
    pub lifecycle: String,
    pub from_state: Option<String>,
    pub to_state: Option<String>,
    pub transition_id: String,
    #[serde(flatten)]
    pub verdict: LifecycleTransitionVerdict,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImmutableRefusalTrace {
    pub object_type: String,
    pub lifecycle: Option<String>,
    pub state: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LawTrace {
    pub law_id: String,
    pub on_type: String,
    pub outcome: LawOutcome,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LawOutcome {
    Held,
    Violated,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTrace {
    #[default]
    None,
    AutoApproved,
    Parked,
    Decided,
}

/// Observer callbacks are only invoked for the traced entry point.
pub trait DecisionObserver: std::fmt::Debug + Sync {
    fn enabled(&self) -> bool {
        true
    }

    fn precondition(&self, _index: usize, _satisfied: bool) {}
    fn lifecycle(&self, _transition: LifecycleTrace) {}
    fn law(&self, _law: LawTrace) {}
    fn written_type(&self, _object_type: &str, _without_laws: bool) {}
    fn approval(&self, _approval: ApprovalTrace) {}
    fn immutable_refusal(&self, _object_type: &str, _state: Option<(&str, &str)>) {}
}

#[derive(Debug)]
pub struct NoopObserver;

impl DecisionObserver for NoopObserver {
    fn enabled(&self) -> bool {
        false
    }
}

use super::{
    ActionAuthorizer, ActionCall, ActionOutcome, ActionRefusal, CellHost, FactEvent, JsonObject,
    TypeCatalog, commit_action,
};

/// Execute the normal action pipeline while collecting ephemeral evidence.
pub fn commit_action_with_observer<H, O>(
    host: &mut H,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    authorizer: &dyn ActionAuthorizer,
    observer: &O,
) -> Result<ActionOutcome, ActionRefusal<H::Error>>
where
    H: CellHost + ?Sized,
    H::Event: From<FactEvent>,
    H::Command: From<JsonObject>,
    H::Input: From<JsonObject>,
    O: DecisionObserver,
{
    if !observer.enabled() {
        return commit_action(host, catalog, call, authorizer);
    }
    let catalog = catalog.clone().with_decision_observer(observer);
    commit_action(host, &catalog, call, authorizer)
}

pub(crate) fn observe_written_types(catalog: &TypeCatalog<'_>, writes: &[crate::FactWrite]) {
    if let Some(observer) = catalog.observer {
        for write in writes {
            let kind = &write.key.object_type;
            observer.written_type(
                kind.as_str(),
                catalog
                    .governing_laws(kind)
                    .is_ok_and(|laws| laws.is_empty()),
            );
        }
    }
}

pub(crate) fn observe_row_precondition(
    catalog: &TypeCatalog<'_>,
    index: usize,
    value: &norn_expr::Value,
) {
    if let (Some(observer), norn_expr::Value::Bool(satisfied)) = (catalog.observer, value) {
        observer.precondition(index, *satisfied);
    }
}
