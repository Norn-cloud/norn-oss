#![doc = " Decision-output envelope limits and an aggregate meter for a synchronous turn."]
#![doc = ""]
#![doc = " The per-decision limits are the versioned profile values in"]
#![doc = " [`EnvelopeLimits`]. Aggregate count limits are host supplied until the"]
#![doc = " qualification work in publishes calibrated values."]

use crate::decider::EnvelopeKind;
use crate::decider::decider_fold::{Counts, EnvelopeCap, exceeded_cap, exceeded_turn_cap};
use crate::limits::EnvelopeLimits;

#[doc = " A `usize` count as `u64`. Lossless on every supported target; a count that"]
#[doc = " did not fit would saturate and so exceed every cap."]
pub(crate) fn wide(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

#[doc = " The per-decision caps as the decision core compares them."]
pub(crate) fn decision_caps(limits: &EnvelopeLimits) -> Counts {
    Counts {
        events: u64::from(limits.max_events),
        commands: u64::from(limits.max_commands),
        timers: u64::from(limits.max_timers),
    }
}

#[doc = " The per-decision cap of one kind."]
pub(crate) const fn decision_cap(limits: &EnvelopeLimits, cap: EnvelopeCap) -> u32 {
    match cap {
        EnvelopeCap::Events => limits.max_events,
        EnvelopeCap::Commands => limits.max_commands,
        EnvelopeCap::Timers => limits.max_timers,
    }
}

#[doc = " Counts in one decision output, or in the effects of one `step`."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnvelopeCounts {
    pub(crate) events: usize,
    pub(crate) commands: usize,
    pub(crate) timers: usize,
}

impl EnvelopeCounts {
    pub(crate) const fn new(events: usize, commands: usize, timers: usize) -> Self {
        Self {
            events,
            commands,
            timers,
        }
    }

    #[doc = " The counts as the decision core compares them."]
    fn wide(self) -> Counts {
        Counts {
            events: wide(self.events),
            commands: wide(self.commands),
            timers: wide(self.timers),
        }
    }

    #[doc = " The count of one kind."]
    const fn of(self, cap: EnvelopeCap) -> usize {
        match cap {
            EnvelopeCap::Events => self.events,
            EnvelopeCap::Commands => self.commands,
            EnvelopeCap::Timers => self.timers,
        }
    }
}

#[doc = " A per-decision limit violation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnvelopeExceeded {
    pub(crate) kind: EnvelopeKind,
    pub(crate) limit: u32,
    pub(crate) actual: usize,
}

#[doc = " Checks one decision's event, command, and timer counts: the first kind, in"]
#[doc = " that order, above its cap (`decider_fold::exceeded_cap`)."]
pub(crate) fn check_decision_envelope(
    limits: &EnvelopeLimits,
    counts: EnvelopeCounts,
) -> Result<(), EnvelopeExceeded> {
    match exceeded_cap(decision_caps(limits), counts.wide()) {
        None => Ok(()),
        Some(cap) => Err(EnvelopeExceeded {
            kind: EnvelopeKind::from(cap),
            limit: decision_cap(limits, cap),
            actual: counts.of(cap),
        }),
    }
}

#[doc = " Explicit aggregate event, command, and timer limits for one cell turn."]
#[doc = ""]
#[doc = " The values are supplied by the host because `norn.limits/1` does not yet"]
#[doc = " define calibrated aggregate count caps. They are not part of, or hashed"]
#[doc = " into, that resource profile."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnEnvelopeLimits {
    #[doc = " Maximum events across all commits admitted to this turn."]
    pub max_events: u64,
    #[doc = " Maximum commands across all commits admitted to this turn."]
    pub max_commands: u64,
    #[doc = " Maximum timers across all commits admitted to this turn."]
    pub max_timers: u64,
}

#[doc = " Envelope counts committed so far in one turn."]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnEnvelopeUsage {
    #[doc = " Events committed so far."]
    pub events: u64,
    #[doc = " Commands committed so far."]
    pub commands: u64,
    #[doc = " Timers committed so far."]
    pub timers: u64,
}

#[doc = " Shared, synchronous aggregate envelope meter for a multi-commit turn."]
#[doc = ""]
#[doc = " A host creates one meter at the start of a turn and passes it to each"]
#[doc = " `commit_decision_with_meter` or `commit_action_with_meter` call. Successful"]
#[doc = " commits charge the meter; a replay or refusal leaves it unchanged. The"]
#[doc = " default per-decision limits are `EnvelopeLimits::V1`; use [`Self::with_limits`]"]
#[doc = " when the host has an explicitly selected per-decision profile."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnvelopeMeter {
    decision_limits: EnvelopeLimits,
    limits: TurnEnvelopeLimits,
    used: TurnEnvelopeUsage,
}

impl TurnEnvelopeMeter {
    #[doc = " Starts a turn meter with the default v1 per-decision limits and"]
    #[doc = " host-supplied aggregate limits."]
    #[must_use]
    pub const fn new(limits: TurnEnvelopeLimits) -> Self {
        Self::with_limits(EnvelopeLimits::V1, limits)
    }

    #[doc = " Starts a turn meter with explicit per-decision and aggregate limits."]
    #[must_use]
    pub const fn with_limits(decision_limits: EnvelopeLimits, limits: TurnEnvelopeLimits) -> Self {
        Self {
            decision_limits,
            limits,
            used: TurnEnvelopeUsage {
                events: 0,
                commands: 0,
                timers: 0,
            },
        }
    }

    #[doc = " The per-decision limits checked by commits using this meter."]
    #[must_use]
    pub const fn decision_limits(&self) -> EnvelopeLimits {
        self.decision_limits
    }

    #[doc = " The aggregate limits for this turn."]
    #[must_use]
    pub const fn limits(&self) -> TurnEnvelopeLimits {
        self.limits
    }

    #[doc = " The successfully committed envelope counts so far."]
    #[must_use]
    pub const fn used(&self) -> TurnEnvelopeUsage {
        self.used
    }

    #[doc = " Checks a commit's counts against what is left of the turn: the first"]
    #[doc = " kind, in the order events, commands, timers, whose total would be above"]
    #[doc = " its cap or overflow (`decider_fold::exceeded_turn_cap`)."]
    pub(crate) fn check(&self, counts: EnvelopeCounts) -> Result<(), TurnEnvelopeExceeded> {
        let used = Counts {
            events: self.used.events,
            commands: self.used.commands,
            timers: self.used.timers,
        };
        let caps = Counts {
            events: self.limits.max_events,
            commands: self.limits.max_commands,
            timers: self.limits.max_timers,
        };
        match exceeded_turn_cap(used, caps, counts.wide()) {
            None => Ok(()),
            Some(exceeded) => Err(TurnEnvelopeExceeded {
                kind: EnvelopeKind::from(exceeded.cap),
                limit: match exceeded.cap {
                    EnvelopeCap::Events => self.limits.max_events,
                    EnvelopeCap::Commands => self.limits.max_commands,
                    EnvelopeCap::Timers => self.limits.max_timers,
                },
                actual: exceeded.actual,
            }),
        }
    }

    pub(crate) fn charge(&mut self, counts: EnvelopeCounts) {
        self.used.events = self
            .used
            .events
            .saturating_add(u64::try_from(counts.events).unwrap_or(u64::MAX));
        self.used.commands = self
            .used
            .commands
            .saturating_add(u64::try_from(counts.commands).unwrap_or(u64::MAX));
        self.used.timers = self
            .used
            .timers
            .saturating_add(u64::try_from(counts.timers).unwrap_or(u64::MAX));
    }
}

#[doc = " An aggregate turn envelope limit violation."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TurnEnvelopeExceeded {
    pub(crate) kind: EnvelopeKind,
    pub(crate) limit: u64,
    pub(crate) actual: u64,
}
