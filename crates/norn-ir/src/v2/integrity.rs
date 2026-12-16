#![doc = " The integrity axis of v2 information-flow labels."]
#![doc = ""]
#![doc = " A value is `Trusted` unless it derives from external content (a fetched"]
#![doc = " page, an inbound message, a third-party payload), which is `Untrusted`."]
#![doc = " Untrusted taint joins through every computation and reaches a trusted sink"]
#![doc = " only through an explicit, audited endorsement."]
#![doc = ""]
#![doc = " Verus verifies the two-point lattice directly on this file in the PR"]
#![doc = " `verus` job and `nightly (verus-proofs)`: the join is the least upper"]
#![doc = " bound of the order [`integrity_flows_to`] decides, it is monotone in each"]
#![doc = " operand, and no join with an untrusted operand flows to a trusted sink."]
#![deny(clippy::default_numeric_fallback)]

#[cfg(not(verus_keep_ghost))]
use schemars::JsonSchema;
#[cfg(not(verus_keep_ghost))]
use serde::{Deserialize, Serialize};
#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[doc = " Whether a value may drive authority-bearing state without endorsement."]
#[cfg_attr(
    not(verus_keep_ghost),
    derive(
        Debug,
        Default,
        PartialEq,
        Eq,
        PartialOrd,
        Ord,
        Hash,
        Serialize,
        Deserialize,
        JsonSchema,
    )
)]
#[cfg_attr(not(verus_keep_ghost), serde(rename_all = "kebab-case"))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum IntegrityLevel {
    #[doc = " Computed from governed state, the caller's input and reviewed settings."]
    #[cfg_attr(not(verus_keep_ghost), default)]
    Trusted,
    #[doc = " Derived from external content: refused at trusted sinks until endorsed."]
    Untrusted,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn untrusted(level: IntegrityLevel) -> bool {
        match level {
            IntegrityLevel::Trusted => false,
            IntegrityLevel::Untrusted => true,
        }
    }

    pub open spec fn expected_join(left: IntegrityLevel, right: IntegrityLevel) -> IntegrityLevel {
        if untrusted(left) || untrusted(right) {
            IntegrityLevel::Untrusted
        } else {
            IntegrityLevel::Trusted
        }
    }

    pub open spec fn expected_flows_to(from: IntegrityLevel, to: IntegrityLevel) -> bool {
        !untrusted(from) || untrusted(to)
    }

    #[verifier::verify]
    proof fn join_is_the_least_upper_bound(a: IntegrityLevel, b: IntegrityLevel, c: IntegrityLevel)
        ensures
            expected_join(a, b) == expected_join(b, a),
            expected_join(a, expected_join(b, c)) == expected_join(expected_join(a, b), c),
            expected_join(a, a) == a,
            expected_flows_to(a, expected_join(a, b)),
            expected_flows_to(b, expected_join(a, b)),
            expected_flows_to(a, c) && expected_flows_to(b, c)
                ==> expected_flows_to(expected_join(a, b), c),
    {
        match a {
            IntegrityLevel::Trusted => {}
            IntegrityLevel::Untrusted => {}
        }
    }

    #[verifier::verify]
    proof fn join_is_monotone(a: IntegrityLevel, a2: IntegrityLevel, b: IntegrityLevel)
        requires
            expected_flows_to(a, a2),
        ensures
            expected_flows_to(expected_join(a, b), expected_join(a2, b)),
            expected_flows_to(expected_join(b, a), expected_join(b, a2)),
    {}

    #[verifier::verify]
    proof fn untrusted_taint_never_reaches_a_trusted_sink(a: IntegrityLevel)
        ensures
            expected_join(IntegrityLevel::Untrusted, a) == IntegrityLevel::Untrusted,
            expected_join(a, IntegrityLevel::Untrusted) == IntegrityLevel::Untrusted,
            !expected_flows_to(expected_join(a, IntegrityLevel::Untrusted), IntegrityLevel::Trusted),
            expected_flows_to(IntegrityLevel::Trusted, a),
    {}
}

#[doc = " The least upper bound of two integrity levels: untrusted when either is."]
#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_join(left, right),
))]
pub const fn integrity_join(left: IntegrityLevel, right: IntegrityLevel) -> IntegrityLevel {
    match left {
        IntegrityLevel::Trusted => right,
        IntegrityLevel::Untrusted => IntegrityLevel::Untrusted,
    }
}

#[doc = " Whether a value of integrity `from` may reach a sink of integrity `to`"]
#[doc = " without endorsement: only a sink declared untrusted accepts untrusted data."]
#[must_use]
#[allow(
    clippy::match_like_matches_macro,
    reason = "explicit exhaustive match for Verus verification and compiler exhaustiveness on new variants"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_flows_to(from, to),
))]
pub const fn integrity_flows_to(from: IntegrityLevel, to: IntegrityLevel) -> bool {
    match from {
        IntegrityLevel::Trusted => true,
        IntegrityLevel::Untrusted => match to {
            IntegrityLevel::Trusted => false,
            IntegrityLevel::Untrusted => true,
        },
    }
}
