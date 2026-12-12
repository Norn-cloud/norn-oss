//! OUTPUT-ATOMIC: finite selection kernel, separate from SQL durability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Building,
    Ready,
    Approved,
    Active,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Selection {
    Previous,
    Candidate,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotPresence {
    Absent,
    Present,
}

impl SlotPresence {
    pub(super) const fn from_populated(populated: bool) -> Self {
        if populated {
            Self::Present
        } else {
            Self::Absent
        }
    }
}

/// Access mode for a question snapshot read on [`crate::HostStore`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SnapshotAccess {
    Main,
    MainRecomputed,
    Fork,
}

impl SnapshotAccess {
    pub(super) const fn for_main(answered: bool) -> Self {
        if answered {
            Self::MainRecomputed
        } else {
            Self::Main
        }
    }
}

/// Approval never selects a candidate; only activation can expose it.
pub(super) const fn select(
    phase: Phase,
    previous: SlotPresence,
    candidate: SlotPresence,
) -> Option<Selection> {
    match (phase, previous, candidate) {
        (Phase::Active, SlotPresence::Absent | SlotPresence::Present, SlotPresence::Present) => {
            Some(Selection::Candidate)
        }
        (
            Phase::Building | Phase::Ready | Phase::Approved,
            SlotPresence::Present,
            SlotPresence::Absent | SlotPresence::Present,
        ) => Some(Selection::Previous),
        (
            Phase::Building | Phase::Ready | Phase::Approved,
            SlotPresence::Absent,
            SlotPresence::Absent | SlotPresence::Present,
        )
        | (Phase::Active, SlotPresence::Absent | SlotPresence::Present, SlotPresence::Absent) => {
            None
        }
    }
}
