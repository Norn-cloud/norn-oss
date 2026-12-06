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
/// Approval never selects a candidate; only activation can expose it.
pub(super) const fn select(phase: Phase, previous: bool, candidate: bool) -> Option<Selection> {
    match phase {
        Phase::Active if candidate => Some(Selection::Candidate),
        Phase::Building | Phase::Ready | Phase::Approved if previous => Some(Selection::Previous),
        Phase::Building | Phase::Ready | Phase::Approved | Phase::Active => None,
    }
}
