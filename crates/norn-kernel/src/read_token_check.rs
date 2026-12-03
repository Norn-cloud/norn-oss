//! READ-LOCAL-1: context equality is necessary even when stale reads are allowed.

#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReadSemanticsKind {
    Exact,
    Stale,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum CompletenessKind {
    Complete,
    Partial,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum ReadRequirementKind {
    Any,
    Exact,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn expected_read_token(
        context_matches: bool,
        semantics: ReadSemanticsKind,
        completeness: CompletenessKind,
        requirement: ReadRequirementKind,
    ) -> bool {
        context_matches && match requirement {
            ReadRequirementKind::Any => true,
            ReadRequirementKind::Exact => semantics == ReadSemanticsKind::Exact
                && completeness == CompletenessKind::Complete,
        }
    }

    #[verifier::verify]
    proof fn read_token_truth_table(
        context_matches: bool,
        semantics: ReadSemanticsKind,
        completeness: CompletenessKind,
        requirement: ReadRequirementKind,
        result: bool,
    )
        requires result == expected_read_token(context_matches, semantics, completeness, requirement),
        ensures
            !context_matches ==> !result,
            requirement == ReadRequirementKind::Exact ==> (result <==> (context_matches
                && semantics == ReadSemanticsKind::Exact && completeness == CompletenessKind::Complete)),
            requirement == ReadRequirementKind::Any ==> (result <==> context_matches),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (context_matches && (!requires_exact || exact_complete)),
))]
pub(crate) const fn accepts(
    context_matches: bool,
    exact_complete: bool,
    requires_exact: bool,
) -> bool {
    context_matches && (!requires_exact || exact_complete)
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == expected_read_token(context_matches, semantics, completeness, requirement),
))]
pub(crate) const fn validate_read_token(
    context_matches: bool,
    semantics: ReadSemanticsKind,
    completeness: CompletenessKind,
    requirement: ReadRequirementKind,
) -> bool {
    let exact_complete = matches!(semantics, ReadSemanticsKind::Exact)
        && matches!(completeness, CompletenessKind::Complete);
    let requires_exact = matches!(requirement, ReadRequirementKind::Exact);
    accepts(context_matches, exact_complete, requires_exact)
}
