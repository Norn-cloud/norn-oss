#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn confirmed(command: Seq<char>, performed: Seq<char>, generation: u64, matches_result: bool) -> bool {
        command == performed && generation == 0 && matches_result
    }

    proof fn confirmation_is_unique(a: Seq<char>, b: Seq<char>, performed: Seq<char>, generation: u64, matches_result: bool)
        requires confirmed(a, performed, generation, matches_result),
            confirmed(b, performed, generation, matches_result),
        ensures a == b,
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (delegated && conditional && fields == 1 && names_file),
))]
pub(crate) const fn file_patch(
    delegated: bool,
    conditional: bool,
    fields: usize,
    names_file: bool,
) -> bool {
    delegated && conditional && fields == 1 && names_file
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (original@ == fresh@ && staged@ == expected@ && released),
))]
pub(crate) fn release_replay(
    original: &str,
    fresh: &str,
    staged: &str,
    expected: &str,
    released: bool,
) -> bool {
    original == fresh && staged == expected && released
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == (observed@ == approved@ && prior@ != replacement@ && generation == 0),
))]
pub(crate) fn dispatch_version(
    observed: &str,
    approved: &str,
    prior: &str,
    replacement: &str,
    generation: u64,
) -> bool {
    observed == approved && prior != replacement && generation == 0
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == confirmed(command@, performed@, generation, matches_result),
))]
pub(crate) fn consume_result(
    command: &str,
    performed: &str,
    generation: u64,
    matches_result: bool,
) -> bool {
    command == performed && generation == 0 && matches_result
}
