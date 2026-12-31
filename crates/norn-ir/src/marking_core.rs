#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum MaskPolicyCore {
    LastN(u32),
    Pseudonym(u32),
    Redacted,
    Null,
    Refuse,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn mask_at_least_as_strong(
        stronger: MaskPolicyCore,
        weaker: MaskPolicyCore,
    ) -> bool {
        match (stronger, weaker) {
            (MaskPolicyCore::Refuse, _) => true,
            (MaskPolicyCore::Null, MaskPolicyCore::Refuse) => false,
            (MaskPolicyCore::Null, _) => true,
            (MaskPolicyCore::Redacted, MaskPolicyCore::Refuse | MaskPolicyCore::Null) => false,
            (MaskPolicyCore::Redacted, _) => true,
            (MaskPolicyCore::Pseudonym(_), MaskPolicyCore::Pseudonym(_) | MaskPolicyCore::LastN(_)) => true,
            (MaskPolicyCore::Pseudonym(_), _) => false,
            (MaskPolicyCore::LastN(a), MaskPolicyCore::LastN(b)) => a <= b,
            (MaskPolicyCore::LastN(_), _) => false,
        }
    }

    pub(crate) closed spec fn mask_strictly_stronger(
        stronger: MaskPolicyCore,
        weaker: MaskPolicyCore,
    ) -> bool {
        mask_at_least_as_strong(stronger, weaker) && !mask_at_least_as_strong(weaker, stronger)
    }

    pub(crate) closed spec fn mask_strength_equiv(a: MaskPolicyCore, b: MaskPolicyCore) -> bool {
        mask_at_least_as_strong(a, b) && mask_at_least_as_strong(b, a)
    }

    pub(crate) proof fn lemma_mask_order_reflexive(a: MaskPolicyCore)
        ensures mask_at_least_as_strong(a, a),
    {
    }

    pub(crate) proof fn lemma_mask_order_transitive(
        a: MaskPolicyCore,
        b: MaskPolicyCore,
        c: MaskPolicyCore,
    )
        requires
            mask_at_least_as_strong(b, a),
            mask_at_least_as_strong(c, b),
        ensures
            mask_at_least_as_strong(c, a),
    {
    }

    pub(crate) proof fn lemma_mask_order_total(a: MaskPolicyCore, b: MaskPolicyCore)
        ensures
            mask_at_least_as_strong(a, b) || mask_at_least_as_strong(b, a),
    {
    }

    pub(crate) proof fn lemma_weakened_by_strict_partial_order(
        a: MaskPolicyCore,
        b: MaskPolicyCore,
        c: MaskPolicyCore,
    )
        ensures
            !mask_strictly_stronger(a, a),
            mask_strictly_stronger(a, b) ==> !mask_strictly_stronger(b, a),
            (mask_strictly_stronger(a, b) && mask_strictly_stronger(b, c))
                ==> mask_strictly_stronger(a, c),
            mask_strictly_stronger(MaskPolicyCore::Null, MaskPolicyCore::Redacted),
            !mask_strictly_stronger(MaskPolicyCore::Redacted, MaskPolicyCore::Null),
    {
    }

    pub(crate) proof fn lemma_join_semilattice_laws(
        a: MaskPolicyCore,
        b: MaskPolicyCore,
        c: MaskPolicyCore,
        jab: MaskPolicyCore,
        jba: MaskPolicyCore,
        jbc: MaskPolicyCore,
        j_ab_c: MaskPolicyCore,
        j_a_bc: MaskPolicyCore,
    )
        requires
            mask_at_least_as_strong(jab, a),
            mask_at_least_as_strong(jab, b),
            forall |u: MaskPolicyCore|
                mask_at_least_as_strong(u, a) && mask_at_least_as_strong(u, b)
                    ==> mask_at_least_as_strong(u, jab),
            mask_at_least_as_strong(jba, b),
            mask_at_least_as_strong(jba, a),
            forall |u: MaskPolicyCore|
                mask_at_least_as_strong(u, b) && mask_at_least_as_strong(u, a)
                    ==> mask_at_least_as_strong(u, jba),
            mask_at_least_as_strong(jbc, b),
            mask_at_least_as_strong(jbc, c),
            forall |u: MaskPolicyCore|
                mask_at_least_as_strong(u, b) && mask_at_least_as_strong(u, c)
                    ==> mask_at_least_as_strong(u, jbc),
            mask_at_least_as_strong(j_ab_c, jab),
            mask_at_least_as_strong(j_ab_c, c),
            forall |u: MaskPolicyCore|
                mask_at_least_as_strong(u, jab) && mask_at_least_as_strong(u, c)
                    ==> mask_at_least_as_strong(u, j_ab_c),
            mask_at_least_as_strong(j_a_bc, a),
            mask_at_least_as_strong(j_a_bc, jbc),
            forall |u: MaskPolicyCore|
                mask_at_least_as_strong(u, a) && mask_at_least_as_strong(u, jbc)
                    ==> mask_at_least_as_strong(u, j_a_bc),
        ensures
            mask_strength_equiv(jab, jba),
            mask_strength_equiv(j_ab_c, j_a_bc),
    {
        lemma_mask_order_transitive(a, jab, j_ab_c);
        lemma_mask_order_transitive(b, jab, j_ab_c);
        lemma_mask_order_transitive(b, jbc, j_a_bc);
        lemma_mask_order_transitive(c, jbc, j_a_bc);
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    match policy {
        MaskPolicyCore::LastN(_) => result == 1u8,
        MaskPolicyCore::Pseudonym(_) => result == 2u8,
        MaskPolicyCore::Redacted => result == 3u8,
        MaskPolicyCore::Null => result == 4u8,
        MaskPolicyCore::Refuse => result == 5u8,
    },
))]
#[must_use]
pub(crate) const fn mask_strength(policy: MaskPolicyCore) -> u8 {
    match policy {
        MaskPolicyCore::LastN(_) => 1,
        MaskPolicyCore::Pseudonym(_) => 2,
        MaskPolicyCore::Redacted => 3,
        MaskPolicyCore::Null => 4,
        MaskPolicyCore::Refuse => 5,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == mask_strictly_stronger(old, candidate),
))]
#[must_use]
pub(crate) const fn mask_weakened_by(old: MaskPolicyCore, candidate: MaskPolicyCore) -> bool {
    match (old, candidate) {
        (MaskPolicyCore::LastN(old_count), MaskPolicyCore::LastN(new_count)) => {
            new_count > old_count
        }
        _ => mask_strength(candidate) < mask_strength(old),
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    mask_at_least_as_strong(result, first),
    mask_at_least_as_strong(result, second),
    !mask_strictly_stronger(first, result),
    !mask_strictly_stronger(second, result),
    forall |c: MaskPolicyCore|
        mask_at_least_as_strong(c, first) && mask_at_least_as_strong(c, second)
            ==> mask_at_least_as_strong(c, result),
    mask_strength_equiv(first, second) ==> result == first,
    first == second ==> result == first,
))]
#[must_use]
pub(crate) const fn join_strongest(
    first: MaskPolicyCore,
    second: MaskPolicyCore,
) -> MaskPolicyCore {
    if mask_weakened_by(second, first) {
        second
    } else {
        first
    }
}
