#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(super) struct MappingFacts {
    pub id: usize,
    pub term: usize,
    pub source: usize,
    pub confidence: u32,
    pub reviewed: bool,
    pub successor: Option<usize>,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn provenance(mapping: MappingFacts) -> bool {
        mapping.confidence <= 10_000 && mapping.reviewed
    }

    spec fn direct(prior: MappingFacts, next: MappingFacts) -> bool {
        provenance(prior) && provenance(next)
            && prior.id != next.id && prior.successor == Some(next.id)
            && prior.term == next.term && prior.source == next.source
            && next.successor == None
    }

    #[verifier::verify]
    proof fn provenance_bounds_confidence_and_requires_review(mapping: MappingFacts)
        requires provenance(mapping),
        ensures mapping.confidence <= 10_000, mapping.reviewed,
    {}

    #[verifier::verify]
    proof fn direct_replacement_preserves_identity_and_leaves_one_active(prior: MappingFacts, next: MappingFacts)
        requires direct(prior, next),
        ensures
            prior.id != next.id,
            prior.term == next.term,
            prior.source == next.source,
            prior.successor == Some(next.id),
            prior.successor != None && next.successor == None,
            !direct(next, prior),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("provenance")]
    r <==> provenance(mapping),
))]
pub(super) const fn valid(mapping: MappingFacts) -> bool {
    mapping.reviewed && mapping.confidence <= 10_000
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    #![verifier::proof_note("direct")]
    r <==> direct(prior, next),
))]
pub(super) const fn valid_replacement(prior: MappingFacts, next: MappingFacts) -> bool {
    match (prior.successor, next.successor) {
        (Some(id), None) => {
            id == next.id
                && prior.id != next.id
                && prior.term == next.term
                && prior.source == next.source
                && valid(prior)
                && valid(next)
        }
        (None, _) | (Some(_), Some(_)) => false,
    }
}
