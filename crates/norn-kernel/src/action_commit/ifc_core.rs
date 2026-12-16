#![doc = " Bitmask-based information-flow marking lattice decisions for link visibility"]
#![doc = " and `CreateOnly` action link-marking clearance."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " Whether a link edge's classification markings were resolved by the host."]
#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum EdgeMarkingsMask {
    #[doc = " Host returned the exact bitmask of classification markings on the edge."]
    Known(u64),
    #[doc = " Host did not supply per-link markings (must fail closed)."]
    Unavailable,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn mask_subset(sub: u64, sup: u64) -> bool {
        (sub & !sup) == 0u64
    }

    spec fn expected_link_edge_visible(
        actor_clearance: u64,
        edge_markings: EdgeMarkingsMask,
        endpoints_visible: bool,
    ) -> bool {
        match edge_markings {
            EdgeMarkingsMask::Known(bits) => {
                endpoints_visible && mask_subset(bits, actor_clearance)
            }
            EdgeMarkingsMask::Unavailable => false,
        }
    }

    spec fn expected_create_only_cleared(
        candidate_markings: u64,
        created_schema_markings: u64,
        actor_clearance: u64,
    ) -> u64 {
        candidate_markings & created_schema_markings & actor_clearance
    }

    #[verifier::verify]
    proof fn unavailable_markings_never_visible(
        actor_clearance: u64,
        endpoints_visible: bool,
    )
        ensures
            !expected_link_edge_visible(
                actor_clearance,
                EdgeMarkingsMask::Unavailable,
                endpoints_visible,
            ),
    {}

    #[verifier::verify]
    proof fn edge_visibility_monotonic_in_clearance(
        clearance_lo: u64,
        clearance_hi: u64,
        edge_markings: EdgeMarkingsMask,
        endpoints_visible: bool,
    )
        requires
            mask_subset(clearance_lo, clearance_hi),
        ensures
            expected_link_edge_visible(clearance_lo, edge_markings, endpoints_visible)
                ==> expected_link_edge_visible(clearance_hi, edge_markings, endpoints_visible),
            match edge_markings {
                EdgeMarkingsMask::Known(bits) => ((bits & !clearance_lo) != 0u64)
                    ==> !expected_link_edge_visible(clearance_lo, edge_markings, endpoints_visible),
                EdgeMarkingsMask::Unavailable => {
                    !expected_link_edge_visible(clearance_lo, edge_markings, endpoints_visible)
                }
            },
    {
        if let EdgeMarkingsMask::Known(bits) = edge_markings {
            assert(
                ((clearance_lo & !clearance_hi) == 0u64 && (bits & !clearance_lo) == 0u64)
                    ==> (bits & !clearance_hi) == 0u64
            ) by (bit_vector);
        }
    }

    #[verifier::verify]
    proof fn create_only_never_discloses_unmarked_row(
        candidate_markings: u64,
        created_schema_markings: u64,
        actor_clearance: u64,
    )
        ensures
            (expected_create_only_cleared(
                candidate_markings,
                created_schema_markings,
                actor_clearance,
            ) & !created_schema_markings) == 0u64,
            mask_subset(
                expected_create_only_cleared(
                    candidate_markings,
                    created_schema_markings,
                    actor_clearance,
                ),
                actor_clearance,
            ),
    {
        let cleared = expected_create_only_cleared(
            candidate_markings,
            created_schema_markings,
            actor_clearance,
        );
        assert(
            ((candidate_markings & created_schema_markings & actor_clearance)
                & !created_schema_markings) == 0u64
        ) by (bit_vector);
        assert(
            ((candidate_markings & created_schema_markings & actor_clearance)
                & !actor_clearance) == 0u64
        ) by (bit_vector);
        assert((cleared & !created_schema_markings) == 0u64);
        assert((cleared & !actor_clearance) == 0u64);
    }
}

#[doc = " Decide whether a link edge is visible to an actor with clearance bitmask"]
#[doc = " `actor_clearance`. Fails closed whenever `edge_markings` is"]
#[doc = " [`EdgeMarkingsMask::Unavailable`] or `endpoints_visible` is `false`, or when"]
#[doc = " any marking bit is absent from `actor_clearance`."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_link_edge_visible(actor_clearance, edge_markings, endpoints_visible),
    matches!(edge_markings, EdgeMarkingsMask::Unavailable) ==> !r,
    !endpoints_visible ==> !r,
))]
pub(crate) const fn link_edge_visible(
    actor_clearance: u64,
    edge_markings: EdgeMarkingsMask,
    endpoints_visible: bool,
) -> bool {
    match edge_markings {
        EdgeMarkingsMask::Known(bits) => endpoints_visible && (bits & !actor_clearance) == 0_u64,
        EdgeMarkingsMask::Unavailable => false,
    }
}

#[doc = " Compute the bitmask of markings cleared for a `CreateOnly` action:"]
#[doc = " restricted to candidate markings that are both declared on the created row's"]
#[doc = " schema and held in `actor_clearance`."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_create_only_cleared(
        candidate_markings,
        created_schema_markings,
        actor_clearance,
    ),
    (r & !created_schema_markings) == 0u64,
    (r & !actor_clearance) == 0u64,
))]
pub(crate) const fn create_only_cleared_markings(
    candidate_markings: u64,
    created_schema_markings: u64,
    actor_clearance: u64,
) -> u64 {
    #[cfg(verus_keep_ghost)]
    proof! {
        create_only_never_discloses_unmarked_row(
            candidate_markings,
            created_schema_markings,
            actor_clearance,
        );
    }
    candidate_markings & created_schema_markings & actor_clearance
}
