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
    #[must_use]
    pub const fn shares_instant(self) -> bool {
        allen_core::shares_instant(self)
    }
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
