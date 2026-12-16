use crate::decider::EnvelopeKind;
use crate::decider::decider_fold::{Counts, EnvelopeCap, exceeded_cap, exceeded_turn_cap};
use crate::limits::EnvelopeLimits;

pub(crate) fn wide(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

pub(crate) fn decision_caps(limits: &EnvelopeLimits) -> Counts {
    Counts {
        events: u64::from(limits.max_events),
        commands: u64::from(limits.max_commands),
        timers: u64::from(limits.max_timers),
    }
}

pub(crate) const fn decision_cap(limits: &EnvelopeLimits, cap: EnvelopeCap) -> u32 {
    match cap {
        EnvelopeCap::Events => limits.max_events,
        EnvelopeCap::Commands => limits.max_commands,
        EnvelopeCap::Timers => limits.max_timers,
    }
}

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

    fn wide(self) -> Counts {
        Counts {
            events: wide(self.events),
            commands: wide(self.commands),
            timers: wide(self.timers),
        }
    }

    const fn of(self, cap: EnvelopeCap) -> usize {
        match cap {
            EnvelopeCap::Events => self.events,
            EnvelopeCap::Commands => self.commands,
            EnvelopeCap::Timers => self.timers,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnvelopeExceeded {
    pub(crate) kind: EnvelopeKind,
    pub(crate) limit: u32,
    pub(crate) actual: usize,
}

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnEnvelopeLimits {
    pub max_events: u64,
    pub max_commands: u64,
    pub max_timers: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TurnEnvelopeUsage {
    pub events: u64,
    pub commands: u64,
    pub timers: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnvelopeMeter {
    decision_limits: EnvelopeLimits,
    limits: TurnEnvelopeLimits,
    used: TurnEnvelopeUsage,
}

impl TurnEnvelopeMeter {
    #[must_use]
    pub const fn new(limits: TurnEnvelopeLimits) -> Self {
        Self::with_limits(EnvelopeLimits::V1, limits)
    }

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

    #[must_use]
    pub const fn decision_limits(&self) -> EnvelopeLimits {
        self.decision_limits
    }

    #[must_use]
    pub const fn limits(&self) -> TurnEnvelopeLimits {
        self.limits
    }

    #[must_use]
    pub const fn used(&self) -> TurnEnvelopeUsage {
        self.used
    }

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TurnEnvelopeExceeded {
    pub(crate) kind: EnvelopeKind,
    pub(crate) limit: u64,
    pub(crate) actual: u64,
}
