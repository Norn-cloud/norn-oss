#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Access {
    Denied,
    Limited,
    Full,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn permitted(access: Access, predicate_visible: bool, fieldwise: bool) -> bool {
        predicate_visible && match access {
            Access::Denied => false,
            Access::Limited => fieldwise,
            Access::Full => true,
        }
    }

    type Candidate = (Access, bool, bool, int);

    spec fn contributes(row: Candidate) -> bool {
        permitted(row.0, row.1, row.2)
    }

    spec fn selected(rows: Seq<Candidate>) -> Seq<int>
        decreases rows.len(),
    {
        if rows.len() == 0 {
            Seq::empty()
        } else if contributes(rows[0]) {
            seq![rows[0].3] + selected(rows.drop_first())
        } else {
            selected(rows.drop_first())
        }
    }

    #[verifier::verify]
    proof fn hidden_document_is_inert_at_every_position(
        before: Seq<Candidate>, row: Candidate, after: Seq<Candidate>,
    )
        requires row.0 == Access::Denied || !row.1 || (row.0 == Access::Limited && !row.2),
        ensures selected(before + seq![row] + after) == selected(before + after),
        decreases before.len(),
    {
        let with_row = before + seq![row] + after;
        let without_row = before + after;
        if before.len() == 0 {
            assert(with_row[0] == row);
            assert(!contributes(row));
            assert(with_row.drop_first() =~= without_row);
        } else {
            hidden_document_is_inert_at_every_position(before.drop_first(), row, after);
            assert(with_row[0] == without_row[0]);
            assert(with_row.drop_first() =~= before.drop_first() + seq![row] + after);
            assert(without_row.drop_first() =~= before.drop_first() + after);
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == permitted(access, predicate_visible, fieldwise),
    r ==> predicate_visible && access != Access::Denied,
    r && access == Access::Limited ==> fieldwise,
    predicate_visible && access == Access::Full ==> r,
    predicate_visible && fieldwise && access == Access::Limited ==> r,
))]
pub(crate) const fn include_document(
    access: Access,
    predicate_visible: bool,
    fieldwise: bool,
) -> bool {
    if !predicate_visible {
        return false;
    }
    match access {
        Access::Denied => false,
        Access::Limited => fieldwise,
        Access::Full => true,
    }
}
