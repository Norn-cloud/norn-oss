#![doc = " Pure verified core of Allen's thirteen interval relations over proper"]
#![doc = " half-open intervals `[start, end)` (`start < end`)."]
#![doc = ""]
#![doc = " Verus checks the executable contracts and unbounded integer interval laws"]
#![doc = " directly on this file (see `.github/workflows/nightly.yml`)."]
#![doc = " `allen.rs` wraps these operations for any `T: Ord` and provides trait impls."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " Pairwise order outcome between two interval endpoints."]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum EndpointOrder {
    Less,
    Equal,
    Greater,
}

#[doc = " One of Allen's thirteen relations between two proper half-open intervals."]
#[doc = ""]
#[doc = " Each variant reads \"the first interval *relation* the second\". The"]
#[doc = " endpoint conditions are those of [`AllenRelation::holds`]."]
#[derive(Clone, Copy)]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq, Hash))]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum AllenRelation {
    #[doc = " The first ends before the second starts, with a gap between them."]
    Before,
    #[doc = " The first ends exactly where the second starts."]
    Meets,
    #[doc = " The first starts first and ends inside the second."]
    Overlaps,
    #[doc = " Both start together and the first ends first."]
    Starts,
    #[doc = " The first starts after and ends before the second."]
    During,
    #[doc = " Both end together and the first starts later."]
    Finishes,
    #[doc = " Both start together and end together."]
    Equals,
    #[doc = " Both end together and the first starts earlier."]
    FinishedBy,
    #[doc = " The first starts before and ends after the second."]
    Contains,
    #[doc = " Both start together and the first ends later."]
    StartedBy,
    #[doc = " The first starts inside the second and ends after it."]
    OverlappedBy,
    #[doc = " The first starts exactly where the second ends."]
    MetBy,
    #[doc = " The first starts after the second ends, with a gap between them."]
    After,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn order_int(left: int, right: int) -> EndpointOrder {
        if left < right {
            EndpointOrder::Less
        } else if left == right {
            EndpointOrder::Equal
        } else {
            EndpointOrder::Greater
        }
    }

    spec fn spec_converse(relation: AllenRelation) -> AllenRelation {
        match relation {
            AllenRelation::Before => AllenRelation::After,
            AllenRelation::Meets => AllenRelation::MetBy,
            AllenRelation::Overlaps => AllenRelation::OverlappedBy,
            AllenRelation::Starts => AllenRelation::StartedBy,
            AllenRelation::During => AllenRelation::Contains,
            AllenRelation::Finishes => AllenRelation::FinishedBy,
            AllenRelation::Equals => AllenRelation::Equals,
            AllenRelation::FinishedBy => AllenRelation::Finishes,
            AllenRelation::Contains => AllenRelation::During,
            AllenRelation::StartedBy => AllenRelation::Starts,
            AllenRelation::OverlappedBy => AllenRelation::Overlaps,
            AllenRelation::MetBy => AllenRelation::Meets,
            AllenRelation::After => AllenRelation::Before,
        }
    }

    spec fn spec_shares_instant(relation: AllenRelation) -> bool {
        match relation {
            AllenRelation::Before
            | AllenRelation::Meets
            | AllenRelation::MetBy
            | AllenRelation::After => false,
            AllenRelation::Overlaps
            | AllenRelation::Starts
            | AllenRelation::During
            | AllenRelation::Finishes
            | AllenRelation::Equals
            | AllenRelation::FinishedBy
            | AllenRelation::Contains
            | AllenRelation::StartedBy
            | AllenRelation::OverlappedBy => true,
        }
    }

    spec fn spec_holds_orders(
        relation: AllenRelation,
        start_end: EndpointOrder,
        other_start_end: EndpointOrder,
        start_other_start: EndpointOrder,
        end_other_end: EndpointOrder,
        end_other_start: EndpointOrder,
        other_end_start: EndpointOrder,
    ) -> bool {
        if !(start_end == EndpointOrder::Less && other_start_end == EndpointOrder::Less) {
            false
        } else {
            match relation {
                AllenRelation::Before => end_other_start == EndpointOrder::Less,
                AllenRelation::Meets => end_other_start == EndpointOrder::Equal,
                AllenRelation::Overlaps => {
                    start_other_start == EndpointOrder::Less
                        && end_other_start == EndpointOrder::Greater
                        && end_other_end == EndpointOrder::Less
                }
                AllenRelation::Starts => {
                    start_other_start == EndpointOrder::Equal
                        && end_other_end == EndpointOrder::Less
                }
                AllenRelation::During => {
                    start_other_start == EndpointOrder::Greater
                        && end_other_end == EndpointOrder::Less
                }
                AllenRelation::Finishes => {
                    start_other_start == EndpointOrder::Greater
                        && end_other_end == EndpointOrder::Equal
                }
                AllenRelation::Equals => {
                    start_other_start == EndpointOrder::Equal
                        && end_other_end == EndpointOrder::Equal
                }
                AllenRelation::FinishedBy => {
                    start_other_start == EndpointOrder::Less
                        && end_other_end == EndpointOrder::Equal
                }
                AllenRelation::Contains => {
                    start_other_start == EndpointOrder::Less
                        && end_other_end == EndpointOrder::Greater
                }
                AllenRelation::StartedBy => {
                    start_other_start == EndpointOrder::Equal
                        && end_other_end == EndpointOrder::Greater
                }
                AllenRelation::OverlappedBy => {
                    start_other_start == EndpointOrder::Greater
                        && other_end_start == EndpointOrder::Greater
                        && end_other_end == EndpointOrder::Greater
                }
                AllenRelation::MetBy => other_end_start == EndpointOrder::Equal,
                AllenRelation::After => other_end_start == EndpointOrder::Less,
            }
        }
    }

    spec fn spec_classify_orders(
        start_end: EndpointOrder,
        other_start_end: EndpointOrder,
        start_other_start: EndpointOrder,
        end_other_end: EndpointOrder,
        end_other_start: EndpointOrder,
        other_end_start: EndpointOrder,
    ) -> Option<AllenRelation> {
        if !(start_end == EndpointOrder::Less && other_start_end == EndpointOrder::Less) {
            None
        } else {
            Some(match (start_other_start, end_other_end) {
                (EndpointOrder::Equal, EndpointOrder::Equal) => AllenRelation::Equals,
                (EndpointOrder::Equal, EndpointOrder::Less) => AllenRelation::Starts,
                (EndpointOrder::Equal, EndpointOrder::Greater) => AllenRelation::StartedBy,
                (EndpointOrder::Less, EndpointOrder::Equal) => AllenRelation::FinishedBy,
                (EndpointOrder::Greater, EndpointOrder::Equal) => AllenRelation::Finishes,
                (EndpointOrder::Less, EndpointOrder::Greater) => AllenRelation::Contains,
                (EndpointOrder::Greater, EndpointOrder::Less) => AllenRelation::During,
                (EndpointOrder::Less, EndpointOrder::Less) => match end_other_start {
                    EndpointOrder::Less => AllenRelation::Before,
                    EndpointOrder::Equal => AllenRelation::Meets,
                    EndpointOrder::Greater => AllenRelation::Overlaps,
                },
                (EndpointOrder::Greater, EndpointOrder::Greater) => match other_end_start {
                    EndpointOrder::Less => AllenRelation::After,
                    EndpointOrder::Equal => AllenRelation::MetBy,
                    EndpointOrder::Greater => AllenRelation::OverlappedBy,
                },
            })
        }
    }

    spec fn spec_holds_int(
        relation: AllenRelation,
        start: int,
        end: int,
        other_start: int,
        other_end: int,
    ) -> bool {
        spec_holds_orders(
            relation,
            order_int(start, end),
            order_int(other_start, other_end),
            order_int(start, other_start),
            order_int(end, other_end),
            order_int(end, other_start),
            order_int(other_end, start),
        )
    }

    spec fn spec_classify_int(
        start: int,
        end: int,
        other_start: int,
        other_end: int,
    ) -> Option<AllenRelation> {
        spec_classify_orders(
            order_int(start, end),
            order_int(other_start, other_end),
            order_int(start, other_start),
            order_int(end, other_end),
            order_int(end, other_start),
            order_int(other_end, start),
        )
    }

    spec fn in_interval(instant: int, start: int, end: int) -> bool {
        start <= instant && instant < end
    }

    spec fn later_start(a: int, b: int) -> int {
        if a >= b { a } else { b }
    }

    #[doc = " Jointly exhaustive and classifier-consistent: for every pair of proper"]
    #[doc = " intervals, `classify` returns `Some(r)` and `holds(s)` is true iff `s == r`."]
    proof fn exactly_one_relation_holds(
        relation: AllenRelation,
        start: int,
        end: int,
        other_start: int,
        other_end: int,
    )
        requires
            start < end,
            other_start < other_end,
        ensures
            spec_classify_int(start, end, other_start, other_end).is_some(),
            spec_holds_int(relation, start, end, other_start, other_end)
                == (spec_classify_int(start, end, other_start, other_end) == Some(relation)),
    {}

    #[doc = " Pairwise disjoint across all 13 relations: two holding relations are equal."]
    proof fn pairwise_disjoint(
        first: AllenRelation,
        second: AllenRelation,
        start: int,
        end: int,
        other_start: int,
        other_end: int,
    )
        requires
            start < end,
            other_start < other_end,
            spec_holds_int(first, start, end, other_start, other_end),
            spec_holds_int(second, start, end, other_start, other_end),
        ensures
            first == second,
    {
        exactly_one_relation_holds(first, start, end, other_start, other_end);
        exactly_one_relation_holds(second, start, end, other_start, other_end);
    }

    #[doc = " Converse involution and predicate symmetry on swapped intervals."]
    proof fn converse_holds_iff(
        relation: AllenRelation,
        start: int,
        end: int,
        other_start: int,
        other_end: int,
    )
        requires
            start < end,
            other_start < other_end,
        ensures
            spec_converse(spec_converse(relation)) == relation,
            spec_holds_int(relation, start, end, other_start, other_end)
                == spec_holds_int(spec_converse(relation), other_start, other_end, start, end),
    {}

    #[doc = " Converse symmetry and involution: swapping proper intervals maps the"]
    #[doc = " classification to its converse."]
    proof fn converse_symmetry_and_involution(
        relation: AllenRelation,
        start: int,
        end: int,
        other_start: int,
        other_end: int,
    )
        requires
            start < end,
            other_start < other_end,
        ensures
            spec_converse(spec_converse(relation)) == relation,
            spec_holds_int(relation, start, end, other_start, other_end)
                == spec_holds_int(spec_converse(relation), other_start, other_end, start, end),
            spec_classify_int(other_start, other_end, start, end)
                == Some(spec_converse(spec_classify_int(start, end, other_start, other_end).unwrap())),
    {
        converse_holds_iff(relation, start, end, other_start, other_end);
        let rel = spec_classify_int(start, end, other_start, other_end).unwrap();
        exactly_one_relation_holds(rel, start, end, other_start, other_end);
        converse_holds_iff(rel, start, end, other_start, other_end);
        exactly_one_relation_holds(spec_converse(rel), other_start, other_end, start, end);
    }

    #[doc = " Boundary law: `shares_instant` equals `start < other_end && other_start < end`,"]
    #[doc = " any shared instant implies it, the later start witnesses it iff true, and"]
    #[doc = " adjacent `[a, b)` and `[b, c)` meet without sharing an instant."]
    proof fn sharing_an_instant_is_half_open_overlap(
        start: int,
        end: int,
        other_start: int,
        other_end: int,
        instant: int,
    )
        requires
            start < end,
            other_start < other_end,
        ensures
            spec_classify_int(start, end, other_start, other_end).is_some(),
            spec_shares_instant(spec_classify_int(start, end, other_start, other_end).unwrap())
                == (start < other_end && other_start < end),
            (in_interval(instant, start, end) && in_interval(instant, other_start, other_end))
                ==> spec_shares_instant(spec_classify_int(start, end, other_start, other_end).unwrap()),
            (in_interval(later_start(start, other_start), start, end)
                && in_interval(later_start(start, other_start), other_start, other_end))
                == spec_shares_instant(spec_classify_int(start, end, other_start, other_end).unwrap()),
            end == other_start ==> (
                spec_classify_int(start, end, other_start, other_end) == Some(AllenRelation::Meets)
                && !spec_shares_instant(AllenRelation::Meets)
            ),
    {}

    #[doc = " Fail closed: an improper interval (`start >= end`) has no relation and satisfies none."]
    proof fn improper_intervals_have_no_relation(
        relation: AllenRelation,
        start: int,
        end: int,
        other_start: int,
        other_end: int,
    )
        requires
            start >= end || other_start >= other_end,
        ensures
            spec_classify_int(start, end, other_start, other_end).is_none(),
            !spec_holds_int(relation, start, end, other_start, other_end),
    {}

    #[doc = " All 9 scheduling compositions over three proper intervals."]
    proof fn scheduling_compositions(
        a_start: int,
        a_end: int,
        b_start: int,
        b_end: int,
        c_start: int,
        c_end: int,
    )
        requires
            a_start < a_end,
            b_start < b_end,
            c_start < c_end,
        ensures
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::Before)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::Before))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::Before),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::After)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::After))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::After),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::During)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::During))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::During),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::Contains)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::Contains))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::Contains),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::Equals)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::Equals))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::Equals),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::Meets)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::Meets))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::Before),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::Before)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::Meets))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::Before),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::Meets)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::Before))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::Before),
            (spec_classify_int(a_start, a_end, b_start, b_end) == Some(AllenRelation::During)
                && spec_classify_int(b_start, b_end, c_start, c_end) == Some(AllenRelation::Before))
                ==> spec_classify_int(a_start, a_end, c_start, c_end) == Some(AllenRelation::Before),
    {}

    #[doc = " Concrete reachability witnesses for all 9 scheduling compositions (non-vacuity)."]
    proof fn scheduling_compositions_reachable()
        ensures
            spec_classify_int(0, 1, 2, 3) == Some(AllenRelation::Before)
                && spec_classify_int(2, 3, 4, 5) == Some(AllenRelation::Before),
            spec_classify_int(4, 5, 2, 3) == Some(AllenRelation::After)
                && spec_classify_int(2, 3, 0, 1) == Some(AllenRelation::After),
            spec_classify_int(2, 3, 1, 4) == Some(AllenRelation::During)
                && spec_classify_int(1, 4, 0, 5) == Some(AllenRelation::During),
            spec_classify_int(0, 5, 1, 4) == Some(AllenRelation::Contains)
                && spec_classify_int(1, 4, 2, 3) == Some(AllenRelation::Contains),
            spec_classify_int(0, 1, 0, 1) == Some(AllenRelation::Equals)
                && spec_classify_int(0, 1, 0, 1) == Some(AllenRelation::Equals),
            spec_classify_int(0, 1, 1, 2) == Some(AllenRelation::Meets)
                && spec_classify_int(1, 2, 2, 3) == Some(AllenRelation::Meets),
            spec_classify_int(0, 1, 2, 3) == Some(AllenRelation::Before)
                && spec_classify_int(2, 3, 3, 4) == Some(AllenRelation::Meets),
            spec_classify_int(0, 1, 1, 2) == Some(AllenRelation::Meets)
                && spec_classify_int(1, 2, 3, 4) == Some(AllenRelation::Before),
            spec_classify_int(1, 2, 0, 3) == Some(AllenRelation::During)
                && spec_classify_int(0, 3, 4, 5) == Some(AllenRelation::Before),
    {}

    #[doc = " Ordering keys: `timestamp_ordering_key` (`temporal.rs`) returns"]
    #[doc = " `(seconds, nanos)` with `0 <= nanos < 10^9`, flooring the second before"]
    #[doc = " 1970. Under that range, comparing keys lexicographically (the tuple"]
    #[doc = " `Ord` the interval wrappers use) is comparing the instants counted in"]
    #[doc = " nanoseconds, so every relation proved above applies to intervals of keys."]
    proof fn key_lt_iff_instant_lt(seconds: int, nanos: int, other_seconds: int, other_nanos: int)
        requires
            0 <= nanos < 1_000_000_000,
            0 <= other_nanos < 1_000_000_000,
        ensures
            (seconds < other_seconds || (seconds == other_seconds && nanos < other_nanos))
                <==> seconds * 1_000_000_000 + nanos < other_seconds * 1_000_000_000 + other_nanos,
    {
        if seconds < other_seconds {
            assert(seconds * 1_000_000_000 + 1_000_000_000 <= other_seconds * 1_000_000_000);
        } else if other_seconds < seconds {
            assert(other_seconds * 1_000_000_000 + 1_000_000_000 <= seconds * 1_000_000_000);
        }
    }

    #[doc = " Two ordering keys in range are equal exactly when they name the same instant."]
    proof fn key_eq_iff_instant_eq(seconds: int, nanos: int, other_seconds: int, other_nanos: int)
        requires
            0 <= nanos < 1_000_000_000,
            0 <= other_nanos < 1_000_000_000,
        ensures
            (seconds == other_seconds && nanos == other_nanos)
                <==> seconds * 1_000_000_000 + nanos == other_seconds * 1_000_000_000 + other_nanos,
    {
        if seconds < other_seconds {
            assert(seconds * 1_000_000_000 + 1_000_000_000 <= other_seconds * 1_000_000_000);
        } else if other_seconds < seconds {
            assert(other_seconds * 1_000_000_000 + 1_000_000_000 <= seconds * 1_000_000_000);
        }
    }

    #[doc = " Concrete non-vacuity witness: invokes every named lemma without any"]
    #[doc = " precondition, so Verus refuses any lemma whose `requires` is unsatisfiable."]
    proof fn lemma_preconditions_non_vacuous()
        ensures
            spec_classify_int(0, 1, 2, 3) == Some(AllenRelation::Before),
            spec_classify_int(1, 1, 0, 2).is_none(),
    {
        key_lt_iff_instant_lt(-1, 900_000_000, 0, 0);
        key_eq_iff_instant_eq(-1, 999_999_999, -1, 999_999_999);
        exactly_one_relation_holds(AllenRelation::Before, 0, 1, 2, 3);
        pairwise_disjoint(AllenRelation::Before, AllenRelation::Before, 0, 1, 2, 3);
        converse_holds_iff(AllenRelation::Meets, 0, 1, 1, 2);
        converse_symmetry_and_involution(AllenRelation::Overlaps, 0, 2, 1, 3);
        sharing_an_instant_is_half_open_overlap(0, 2, 1, 3, 1);
        improper_intervals_have_no_relation(AllenRelation::Before, 1, 1, 0, 2);
        improper_intervals_have_no_relation(AllenRelation::Before, 0, 2, 3, 1);
        scheduling_compositions(0, 1, 2, 3, 4, 5);
        scheduling_compositions_reachable();
    }
}

#[doc = " Verified converse table."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("converse")]
    r == spec_converse(relation),
))]
pub(crate) const fn converse(relation: AllenRelation) -> AllenRelation {
    match relation {
        AllenRelation::Before => AllenRelation::After,
        AllenRelation::Meets => AllenRelation::MetBy,
        AllenRelation::Overlaps => AllenRelation::OverlappedBy,
        AllenRelation::Starts => AllenRelation::StartedBy,
        AllenRelation::During => AllenRelation::Contains,
        AllenRelation::Finishes => AllenRelation::FinishedBy,
        AllenRelation::Equals => AllenRelation::Equals,
        AllenRelation::FinishedBy => AllenRelation::Finishes,
        AllenRelation::Contains => AllenRelation::During,
        AllenRelation::StartedBy => AllenRelation::Starts,
        AllenRelation::OverlappedBy => AllenRelation::Overlaps,
        AllenRelation::MetBy => AllenRelation::Meets,
        AllenRelation::After => AllenRelation::Before,
    }
}

#[doc = " Verified half-open overlap predicate over Allen relations."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("shares_instant")]
    r == spec_shares_instant(relation),
))]
pub(crate) const fn shares_instant(relation: AllenRelation) -> bool {
    match relation {
        AllenRelation::Before
        | AllenRelation::Meets
        | AllenRelation::MetBy
        | AllenRelation::After => false,
        AllenRelation::Overlaps
        | AllenRelation::Starts
        | AllenRelation::During
        | AllenRelation::Finishes
        | AllenRelation::Equals
        | AllenRelation::FinishedBy
        | AllenRelation::Contains
        | AllenRelation::StartedBy
        | AllenRelation::OverlappedBy => true,
    }
}

#[doc = " Whether an endpoint comparison outcome is strictly less."]
#[must_use]
#[allow(
    clippy::match_like_matches_macro,
    reason = "explicit exhaustive enum match satisfies wildcard_enum_match_arm and Verus VIR/THIR agreement"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (order == EndpointOrder::Less),
))]
pub(crate) const fn is_less(order: EndpointOrder) -> bool {
    match order {
        EndpointOrder::Less => true,
        EndpointOrder::Equal | EndpointOrder::Greater => false,
    }
}

#[must_use]
#[allow(
    clippy::match_like_matches_macro,
    reason = "explicit exhaustive enum match satisfies wildcard_enum_match_arm and Verus VIR/THIR agreement"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (order == EndpointOrder::Equal),
))]
const fn is_equal(order: EndpointOrder) -> bool {
    match order {
        EndpointOrder::Equal => true,
        EndpointOrder::Less | EndpointOrder::Greater => false,
    }
}

#[must_use]
#[allow(
    clippy::match_like_matches_macro,
    reason = "explicit exhaustive enum match satisfies wildcard_enum_match_arm and Verus VIR/THIR agreement"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (order == EndpointOrder::Greater),
))]
const fn is_greater(order: EndpointOrder) -> bool {
    match order {
        EndpointOrder::Greater => true,
        EndpointOrder::Less | EndpointOrder::Equal => false,
    }
}

#[doc = " Verified endpoint-condition predicate for one Allen relation."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("holds")]
    r == spec_holds_orders(
        relation,
        start_end,
        other_start_end,
        start_other_start,
        end_other_end,
        end_other_start,
        other_end_start,
    ),
))]
pub(crate) const fn holds(
    relation: AllenRelation,
    start_end: EndpointOrder,
    other_start_end: EndpointOrder,
    start_other_start: EndpointOrder,
    end_other_end: EndpointOrder,
    end_other_start: EndpointOrder,
    other_end_start: EndpointOrder,
) -> bool {
    match (start_end, other_start_end) {
        (EndpointOrder::Less, EndpointOrder::Less) => match relation {
            AllenRelation::Before => is_less(end_other_start),
            AllenRelation::Meets => is_equal(end_other_start),
            AllenRelation::Overlaps => {
                is_less(start_other_start) && is_greater(end_other_start) && is_less(end_other_end)
            }
            AllenRelation::Starts => is_equal(start_other_start) && is_less(end_other_end),
            AllenRelation::During => is_greater(start_other_start) && is_less(end_other_end),
            AllenRelation::Finishes => is_greater(start_other_start) && is_equal(end_other_end),
            AllenRelation::Equals => is_equal(start_other_start) && is_equal(end_other_end),
            AllenRelation::FinishedBy => is_less(start_other_start) && is_equal(end_other_end),
            AllenRelation::Contains => is_less(start_other_start) && is_greater(end_other_end),
            AllenRelation::StartedBy => is_equal(start_other_start) && is_greater(end_other_end),
            AllenRelation::OverlappedBy => {
                is_greater(start_other_start)
                    && is_greater(other_end_start)
                    && is_greater(end_other_end)
            }
            AllenRelation::MetBy => is_equal(other_end_start),
            AllenRelation::After => is_less(other_end_start),
        },
        (EndpointOrder::Less, EndpointOrder::Equal | EndpointOrder::Greater)
        | (
            EndpointOrder::Equal | EndpointOrder::Greater,
            EndpointOrder::Less | EndpointOrder::Equal | EndpointOrder::Greater,
        ) => false,
    }
}

#[doc = " Verified comparison classifier for two intervals."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("classify")]
    r == spec_classify_orders(
        start_end,
        other_start_end,
        start_other_start,
        end_other_end,
        end_other_start,
        other_end_start,
    ),
))]
pub(crate) const fn classify(
    start_end: EndpointOrder,
    other_start_end: EndpointOrder,
    start_other_start: EndpointOrder,
    end_other_end: EndpointOrder,
    end_other_start: EndpointOrder,
    other_end_start: EndpointOrder,
) -> Option<AllenRelation> {
    match (start_end, other_start_end) {
        (EndpointOrder::Less, EndpointOrder::Less) => {
            Some(match (start_other_start, end_other_end) {
                (EndpointOrder::Equal, EndpointOrder::Equal) => AllenRelation::Equals,
                (EndpointOrder::Equal, EndpointOrder::Less) => AllenRelation::Starts,
                (EndpointOrder::Equal, EndpointOrder::Greater) => AllenRelation::StartedBy,
                (EndpointOrder::Less, EndpointOrder::Equal) => AllenRelation::FinishedBy,
                (EndpointOrder::Greater, EndpointOrder::Equal) => AllenRelation::Finishes,
                (EndpointOrder::Less, EndpointOrder::Greater) => AllenRelation::Contains,
                (EndpointOrder::Greater, EndpointOrder::Less) => AllenRelation::During,
                (EndpointOrder::Less, EndpointOrder::Less) => match end_other_start {
                    EndpointOrder::Less => AllenRelation::Before,
                    EndpointOrder::Equal => AllenRelation::Meets,
                    EndpointOrder::Greater => AllenRelation::Overlaps,
                },
                (EndpointOrder::Greater, EndpointOrder::Greater) => match other_end_start {
                    EndpointOrder::Less => AllenRelation::After,
                    EndpointOrder::Equal => AllenRelation::MetBy,
                    EndpointOrder::Greater => AllenRelation::OverlappedBy,
                },
            })
        }
        (EndpointOrder::Less, EndpointOrder::Equal | EndpointOrder::Greater)
        | (
            EndpointOrder::Equal | EndpointOrder::Greater,
            EndpointOrder::Less | EndpointOrder::Equal | EndpointOrder::Greater,
        ) => None,
    }
}
