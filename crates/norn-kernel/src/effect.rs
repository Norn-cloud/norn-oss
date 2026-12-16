#![doc = " The closed effect ADT and the command/timer data it carries."]
#![doc = ""]
#![doc = " A decision never performs anything. It returns [`Effect`] values that the"]
#![doc = " host enqueues in the same transaction as the decision's events (the"]
#![doc = " `commit` verb), then executes (`perform`) or delivers when due (`clock`)."]
#![doc = " Every effect is plain serializable data: no closures, no trait objects."]

use serde::{Deserialize, Serialize};

use crate::observations::LogicalTime;

#[doc = " Stable identity of one outbound command."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandId(pub String);

#[doc = " Stable identity of one timer; scheduling the same id again replaces it."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TimerId(pub String);

#[doc = " Idempotency key the `perform` boundary presents to the external system."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct IdempotencyKey(pub String);

#[doc = " Request generation of a command."]
#[doc = ""]
#[doc = " A result is accepted only for the generation it was dispatched under; a"]
#[doc = " re-issued or cancelled request bumps the generation and fences late"]
#[doc = " attempts."]
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Generation(pub u64);

impl Generation {
    #[doc = " The next generation, or `None` on overflow."]
    #[must_use]
    pub const fn checked_next(self) -> Option<Self> {
        match self.0.checked_add(1) {
            Some(value) => Some(Self(value)),
            None => None,
        }
    }
}

#[doc = " Relevant-state dependency token pinned at dispatch."]
#[doc = ""]
#[doc = " Opaque to this crate: a versioned slice/predicate token or a conservative"]
#[doc = " relevant-collection epoch that covers membership, order, and absence."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct DependencyToken(pub String);

#[doc = " Identity of a command's immutable inputs, pinned at dispatch."]
#[doc = ""]
#[doc = " Opaque to this crate: a canonical digest over the input values and"]
#[doc = " immutable input content digests. The result receipt reports the identity"]
#[doc = " it actually consumed."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct InputIdentity(pub String);

#[doc = " Owner version of the destination a result will be written to."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnerVersion(pub u64);

#[doc = " How the cell decides whether a command's result is still fresh when it"]
#[doc = " returns."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FreshnessPolicy {
    #[doc = " State-sensitive: the result is fresh only if the relevant state the"]
    #[doc = " token covers is unchanged."]
    RelevantState {
        #[doc = " Token pinned at dispatch."]
        token: DependencyToken,
    },
    #[doc = " Transform over immutable inputs: fresh only if **both** hold at"]
    #[doc = " acceptance —"]
    #[doc = ""]
    #[doc = " 1. the receipt's consumed input identity equals `inputs` (the result"]
    #[doc = "    was computed from exactly the inputs pinned at dispatch), and"]
    #[doc = " 2. the destination still has owner version `expected` (checked as a"]
    #[doc = "    CAS in the same commit that accepts the result)."]
    #[doc = ""]
    #[doc = " Either check alone is insufficient: an unchanged destination does not"]
    #[doc = " make a result computed from different inputs fresh. The reconciler"]
    #[doc = " must apply both."]
    DestinationCas {
        #[doc = " Immutable-input identity pinned at dispatch."]
        inputs: InputIdentity,
        #[doc = " Owner version expected at acceptance."]
        expected: OwnerVersion,
    },
    #[doc = " The result is an append-only observation that stays historically"]
    #[doc = " useful; it is never stale."]
    AppendOnly,
}

#[doc = " One outbound command, executed by the host's `perform` verb."]
#[doc = ""]
#[doc = " Its result returns to the cell as an input to a later decision; it is a"]
#[doc = " proposal, not a state transition."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command<C> {
    #[doc = " Stable identity of the command."]
    pub id: CommandId,
    #[doc = " Request generation the result must match."]
    pub generation: Generation,
    #[doc = " Key the external system deduplicates on."]
    pub idempotency_key: IdempotencyKey,
    #[doc = " Freshness policy applied when the result returns."]
    pub freshness: FreshnessPolicy,
    #[doc = " Deadline after which the result is no longer awaited."]
    pub deadline: Option<LogicalTime>,
    #[doc = " Typed command payload."]
    pub payload: C,
}

#[doc = " One timer, delivered back to the cell by the host's `clock` verb when due."]
#[doc = ""]
#[doc = " The payload is the decider's own input type: when the timer fires, the host"]
#[doc = " hands `payload` to the next `decide` unchanged, so no conversion step exists"]
#[doc = " at the boundary."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Timer<T> {
    #[doc = " Stable identity of the timer."]
    pub id: TimerId,
    #[doc = " When the timer is due."]
    pub due: LogicalTime,
    #[doc = " The input delivered to `decide` when the timer fires."]
    pub payload: T,
}

#[doc = " The closed set of effects a decision may request."]
#[doc = ""]
#[doc = " `C` is the outbound command payload; `T` is the timer payload, which is the"]
#[doc = " decider's input type (see [`Timer`])."]
#[doc = ""]
#[doc = " Compensation is a rule on a failure event. A human task is a fact."]
#[doc = " A retry is a new command or timer."]
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect<C, T> {
    #[doc = " Enqueue a command for `perform`. Only the main world may perform."]
    Perform(Command<C>),
    #[doc = " Enqueue (or replace) a timer for `clock`."]
    Schedule(Timer<T>),
    #[doc = " Cancel a pending timer. Cancelling an absent timer is a no-op."]
    CancelTimer(TimerId),
}

impl<C, T> Effect<C, T> {
    #[doc = " Whether this effect reaches the outside world."]
    #[must_use]
    pub const fn is_perform(&self) -> bool {
        matches!(self, Self::Perform(_))
    }

    #[doc = " Whether this effect touches the timer table."]
    #[must_use]
    pub const fn is_timer(&self) -> bool {
        matches!(self, Self::Schedule(_) | Self::CancelTimer(_))
    }
}
