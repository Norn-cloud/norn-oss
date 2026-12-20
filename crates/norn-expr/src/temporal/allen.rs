use std::cmp::Ordering;

pub use super::allen_core::AllenRelation;
use super::allen_core::{self, EndpointOrder};

const fn endpoint_order(ordering: Ordering) -> EndpointOrder {
    match ordering {
        Ordering::Less => EndpointOrder::Less,
        Ordering::Equal => EndpointOrder::Equal,
        Ordering::Greater => EndpointOrder::Greater,
    }
}

impl AllenRelation {
    pub const ALL: [Self; 13] = [
        Self::Before,
        Self::Meets,
        Self::Overlaps,
        Self::Starts,
        Self::During,
        Self::Finishes,
        Self::Equals,
        Self::FinishedBy,
        Self::Contains,
        Self::StartedBy,
        Self::OverlappedBy,
        Self::MetBy,
        Self::After,
    ];

    #[must_use]
    pub const fn converse(self) -> Self {
        allen_core::converse(self)
    }

    #[must_use]
    pub const fn shares_instant(self) -> bool {
        allen_core::shares_instant(self)
    }

    #[must_use]
    pub fn holds<T: Ord>(self, start: &T, end: &T, other_start: &T, other_end: &T) -> bool {
        let start_end = endpoint_order(start.cmp(end));
        if !allen_core::is_less(start_end) {
            return false;
        }
        let other_start_end = endpoint_order(other_start.cmp(other_end));
        if !allen_core::is_less(other_start_end) {
            return false;
        }
        allen_core::holds(
            self,
            start_end,
            other_start_end,
            endpoint_order(start.cmp(other_start)),
            endpoint_order(end.cmp(other_end)),
            endpoint_order(end.cmp(other_start)),
            endpoint_order(other_end.cmp(start)),
        )
    }
}

#[must_use]
pub fn allen_relation<T: Ord>(
    start: &T,
    end: &T,
    other_start: &T,
    other_end: &T,
) -> Option<AllenRelation> {
    allen_relation_by(start, end, other_start, other_end, |left, right| {
        Some(left.cmp(right))
    })
}

#[must_use]
pub fn allen_relation_by<T>(
    start: &T,
    end: &T,
    other_start: &T,
    other_end: &T,
    mut compare: impl FnMut(&T, &T) -> Option<Ordering>,
) -> Option<AllenRelation> {
    let start_end = endpoint_order(compare(start, end)?);
    if !allen_core::is_less(start_end) {
        return None;
    }
    let other_start_end = endpoint_order(compare(other_start, other_end)?);
    if !allen_core::is_less(other_start_end) {
        return None;
    }
    allen_core::classify(
        start_end,
        other_start_end,
        endpoint_order(compare(start, other_start)?),
        endpoint_order(compare(end, other_end)?),
        endpoint_order(compare(end, other_start)?),
        endpoint_order(compare(other_end, start)?),
    )
}
