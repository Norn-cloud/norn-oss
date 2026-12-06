//! Replay compatibility flags for already-committed legacy export records.

/// Whether outbox writes replay pre-v11 legacy semantics or current semantics.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum OutboxReplayMode {
    #[default]
    Current,
    LegacyPreV11,
}

/// Whether dispute-resolution consumption replays pre-v13 legacy semantics or current semantics.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum DisputeReplayMode {
    #[default]
    Current,
    LegacyPreV13,
}

/// Replay compatibility posture carried by `Writer` during historical replay.
#[derive(Clone, Copy, Default)]
pub(super) struct ReplayCompat {
    outbox: OutboxReplayMode,
    dispute_resolution: DisputeReplayMode,
}

impl ReplayCompat {
    pub(super) const fn set_legacy_outbox(&mut self, legacy: bool) {
        self.outbox = if legacy {
            OutboxReplayMode::LegacyPreV11
        } else {
            OutboxReplayMode::Current
        };
    }

    pub(super) const fn set_legacy_dispute_resolution(&mut self, legacy: bool) {
        self.dispute_resolution = if legacy {
            DisputeReplayMode::LegacyPreV13
        } else {
            DisputeReplayMode::Current
        };
    }

    pub(super) const fn is_legacy_outbox(self) -> bool {
        matches!(self.outbox, OutboxReplayMode::LegacyPreV11)
    }

    pub(super) const fn is_legacy_dispute_resolution(self) -> bool {
        matches!(self.dispute_resolution, DisputeReplayMode::LegacyPreV13)
    }
}
