use serde::{Deserialize, Serialize};

use crate::observations::LogicalTime;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TimerId(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IdempotencyKey(pub String);

#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Generation(pub u64);

impl Generation {
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DependencyToken(pub String);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InputIdentity(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnerVersion(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FreshnessPolicy {
    RelevantState {
        token: DependencyToken,
    },
    DestinationCas {
        inputs: InputIdentity,
        expected: OwnerVersion,
    },
    AppendOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command<C> {
    pub id: CommandId,
    pub generation: Generation,
    pub idempotency_key: IdempotencyKey,
    pub freshness: FreshnessPolicy,
    pub deadline: Option<LogicalTime>,
    pub payload: C,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timer<T> {
    pub id: TimerId,
    pub due: LogicalTime,
    pub payload: T,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect<C, T> {
    Perform(Command<C>),
    Schedule(Timer<T>),
    CancelTimer(TimerId),
}

impl<C, T> Effect<C, T> {
    #[must_use]
    pub const fn is_perform(&self) -> bool {
        matches!(self, Self::Perform(_))
    }

    #[must_use]
    pub const fn is_timer(&self) -> bool {
        matches!(self, Self::Schedule(_) | Self::CancelTimer(_))
    }
}
