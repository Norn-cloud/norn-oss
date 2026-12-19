#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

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

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum FieldDecision {
    Exclude,
    Accept,
    RejectDocument,
}

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct DocumentBinding {
    pub(crate) segment_idx: usize,
    pub(crate) doc_id: u32,
    pub(crate) version: u64,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn field_decision(restricted: bool, matches_current: bool) -> FieldDecision {
        if restricted {
            FieldDecision::Exclude
        } else if matches_current {
            FieldDecision::Accept
        } else {
            FieldDecision::RejectDocument
        }
    }

    type Field = (bool, bool, int);
    pub(crate) type SearchField = (bool, bool, bool);

    pub(crate) closed spec fn search_fields_valid(fields: Seq<SearchField>) -> bool {
        (forall|i: int| 0 <= i < fields.len() ==> fields[i].0 || fields[i].1)
            && (exists|i: int| 0 <= i < fields.len() && !fields[i].0 && fields[i].2)
    }

    #[verifier::verify]
    proof fn hidden_search_field_does_not_change_eligibility(
        before: Seq<SearchField>, hidden: SearchField, after: Seq<SearchField>,
    )
        requires hidden.0,
        ensures search_fields_valid(before + seq![hidden] + after)
            == search_fields_valid(before + after),
    {
        let with_field = before + seq![hidden] + after;
        let without_field = before + after;
        assert(with_field.len() == without_field.len() + 1);
        if search_fields_valid(without_field) {
            assert forall|i: int| 0 <= i < with_field.len() implies
                with_field[i].0 || with_field[i].1 by {
                if i < before.len() {
                    assert(with_field[i] == without_field[i]);
                } else if i == before.len() {
                    assert(with_field[i] == hidden);
                } else {
                    assert(with_field[i] == without_field[i - 1]);
                }
            }
            let i = choose|i: int| 0 <= i < without_field.len() && !without_field[i].0 && without_field[i].2;
            if i < before.len() {
                assert(with_field[i] == without_field[i]);
            } else {
                assert(with_field[i + 1] == without_field[i]);
            }
            assert(search_fields_valid(with_field));
        }
        if search_fields_valid(with_field) {
            assert forall|i: int| 0 <= i < without_field.len() implies
                without_field[i].0 || without_field[i].1 by {
                if i < before.len() {
                    assert(without_field[i] == with_field[i]);
                } else {
                    assert(without_field[i] == with_field[i + 1]);
                }
            }
            let i = choose|i: int| 0 <= i < with_field.len() && !with_field[i].0 && with_field[i].2;
            if i < before.len() {
                assert(with_field[i] == without_field[i]);
            } else if i == before.len() {
                assert(with_field[i] == hidden);
                assert(false);
            } else {
                assert(with_field[i] == without_field[i - 1]);
            }
            assert(search_fields_valid(without_field));
        }
    }

    spec fn visible_fields(fields: Seq<Field>) -> Seq<(bool, int)>
        decreases fields.len(),
    {
        if fields.len() == 0 {
            Seq::empty()
        } else if fields[0].0 {
            visible_fields(fields.drop_first())
        } else {
            seq![(fields[0].1, fields[0].2)] + visible_fields(fields.drop_first())
        }
    }

    spec fn project_visible(fields: Seq<(bool, int)>) -> Option<Seq<int>>
        decreases fields.len(),
    {
        if fields.len() == 0 {
            Some(Seq::empty())
        } else if !fields[0].0 {
            None
        } else {
            match project_visible(fields.drop_first()) {
                Some(rest) => Some(seq![fields[0].1] + rest),
                None => None,
            }
        }
    }

    spec fn field_result(fields: Seq<Field>) -> Option<Seq<int>>
        decreases fields.len(),
    {
        if fields.len() == 0 {
            Some(Seq::empty())
        } else {
            match field_decision(fields[0].0, fields[0].1) {
                FieldDecision::Exclude => field_result(fields.drop_first()),
                FieldDecision::RejectDocument => None,
                FieldDecision::Accept => match field_result(fields.drop_first()) {
                    Some(rest) => Some(seq![fields[0].2] + rest),
                    None => None,
                },
            }
        }
    }

    #[verifier::verify]
    proof fn field_result_matches_visible_projection(fields: Seq<Field>)
        ensures field_result(fields) == project_visible(visible_fields(fields)),
        decreases fields.len(),
    {
        reveal(field_result);
        reveal(visible_fields);
        reveal(project_visible);
        reveal(field_decision);
        if fields.len() > 0 {
            let tail = fields.drop_first();
            field_result_matches_visible_projection(tail);
            if fields[0].0 {
                assert(field_decision(fields[0].0, fields[0].1) == FieldDecision::Exclude);
                assert(visible_fields(fields) == visible_fields(tail));
                assert(field_result(fields) == field_result(tail));
                assert(project_visible(visible_fields(fields)) == project_visible(visible_fields(tail)));
            } else if fields[0].1 {
                assert(field_decision(fields[0].0, fields[0].1) == FieldDecision::Accept);
                let visible_tail = visible_fields(tail);
                let visible = seq![(fields[0].1, fields[0].2)] + visible_tail;
                assert(visible_fields(fields) =~= visible);
                assert(visible.len() == visible_tail.len() + 1);
                assert(visible[0] == (true, fields[0].2));
                assert(visible.drop_first() =~= visible_tail);
                assert(field_result(fields) == match field_result(tail) {
                    Some(rest) => Some(seq![fields[0].2] + rest),
                    None => None,
                });
                assert(project_visible(visible) == match project_visible(visible_tail) {
                    Some(rest) => Some(seq![fields[0].2] + rest),
                    None => None,
                });
                assert(field_result(tail) == project_visible(visible_tail));
            } else {
                assert(field_decision(fields[0].0, fields[0].1) == FieldDecision::RejectDocument);
                assert(visible_fields(fields) == seq![(fields[0].1, fields[0].2)] + visible_fields(tail));
                assert(field_result(fields) == None);
                assert(project_visible(visible_fields(fields)) == None);
            }
        }
    }

    #[verifier::verify]
    proof fn restricted_insert_preserves_visible_fields(
        before: Seq<Field>, row: Field, after: Seq<Field>,
    )
        requires row.0,
        ensures visible_fields(before + seq![row] + after) == visible_fields(before + after),
        decreases before.len(),
    {
        let with_row = before + seq![row] + after;
        let without_row = before + after;
        if before.len() == 0 {
            assert(with_row[0] == row);
            assert(with_row.drop_first() =~= without_row);
        } else {
            restricted_insert_preserves_visible_fields(before.drop_first(), row, after);
            assert(with_row[0] == without_row[0]);
            assert(with_row.drop_first() =~= before.drop_first() + seq![row] + after);
            assert(without_row.drop_first() =~= before.drop_first() + after);
        }
    }

    #[verifier::verify]
    proof fn hidden_fields_do_not_change_results(
        before: Seq<Field>, hidden: Field, after: Seq<Field>,
    )
        requires hidden.0,
        ensures field_result(before + seq![hidden] + after) == field_result(before + after),
    {
        restricted_insert_preserves_visible_fields(before, hidden, after);
        same_visible_fields_have_same_ordered_result(
            before + seq![hidden] + after,
            before + after,
        );
    }

    #[verifier::verify]
    proof fn same_visible_fields_have_same_ordered_result(
        left: Seq<Field>, right: Seq<Field>,
    )
        requires visible_fields(left) == visible_fields(right),
        ensures field_result(left) == field_result(right),
    {
        field_result_matches_visible_projection(left);
        field_result_matches_visible_projection(right);
    }

    pub(crate) closed spec fn permitted(access: Access, predicate_visible: bool, fieldwise: bool) -> bool {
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

    pub(crate) closed spec fn exact_binding(
        expected: DocumentBinding,
        actual: DocumentBinding,
    ) -> bool {
        expected.segment_idx == actual.segment_idx
            && expected.doc_id == actual.doc_id
            && expected.version == actual.version
    }

    pub(crate) closed spec fn binding_matches(
        expected: Option<DocumentBinding>,
        actual: DocumentBinding,
    ) -> bool {
        match expected {
            Some(bound) => exact_binding(bound, actual),
            None => true,
        }
    }

    pub(crate) closed spec fn permitted_binding(
        access: Access,
        predicate_visible: bool,
        fieldwise: bool,
        expected: Option<DocumentBinding>,
        actual: DocumentBinding,
    ) -> bool {
        permitted(access, predicate_visible, fieldwise) && binding_matches(expected, actual)
    }

    #[verifier::verify]
    proof fn mismatched_binding_is_rejected(
        access: Access,
        predicate_visible: bool,
        fieldwise: bool,
        bound: DocumentBinding,
        actual: DocumentBinding,
    )
        requires
            bound.segment_idx != actual.segment_idx
                || bound.doc_id != actual.doc_id
                || bound.version != actual.version,
        ensures
            !permitted_binding(access, predicate_visible, fieldwise, Some(bound), actual),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(
    result => ensures result == search_fields_valid(fields@),
))]
pub(crate) fn projected_fields_valid(fields: &[(bool, bool, bool)]) -> bool {
    let mut index: usize = 0;
    let mut has_visible_text = false;
    #[cfg_attr(verus_keep_ghost, verus_spec(
        invariant
            index <= fields.len(),
            forall |i: int| 0 <= i && i < index as int ==> fields@[i].0 || fields@[i].1,
            has_visible_text <==> exists |i: int| 0 <= i && i < index as int
                && !fields@[i].0 && fields@[i].2,
        decreases fields.len() - index,
    ))]
    while index < fields.len() {
        let Some(evidence) = fields.get(index) else {
            return false;
        };
        match decide_field(evidence.0, evidence.1) {
            FieldDecision::Exclude => {}
            FieldDecision::Accept => {
                has_visible_text = has_visible_text || evidence.2;
            }
            FieldDecision::RejectDocument => return false,
        }
        index = index.saturating_add(1);
    }
    has_visible_text
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == field_decision(restricted, matches_current),
    restricted ==> result == FieldDecision::Exclude,
    !restricted && matches_current ==> result == FieldDecision::Accept,
    !restricted && !matches_current ==> result == FieldDecision::RejectDocument,
))]
pub(crate) const fn decide_field(restricted: bool, matches_current: bool) -> FieldDecision {
    if restricted {
        FieldDecision::Exclude
    } else if matches_current {
        FieldDecision::Accept
    } else {
        FieldDecision::RejectDocument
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

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == binding_matches(expected, actual),
    r == match expected {
        Some(bound) => bound.segment_idx == actual.segment_idx
            && bound.doc_id == actual.doc_id
            && bound.version == actual.version,
        None => true,
    },
))]
pub(crate) const fn matches_document_binding(
    expected: Option<DocumentBinding>,
    actual: DocumentBinding,
) -> bool {
    match expected {
        Some(bound) => {
            bound.segment_idx == actual.segment_idx
                && bound.doc_id == actual.doc_id
                && bound.version == actual.version
        }
        None => true,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == permitted_binding(access, predicate_visible, fieldwise, expected, actual),
    r == (predicate_visible && access != Access::Denied && (access != Access::Limited || fieldwise)
        && match expected {
            Some(bound) => bound.segment_idx == actual.segment_idx
                && bound.doc_id == actual.doc_id
                && bound.version == actual.version,
            None => true,
        }),
    r ==> predicate_visible && access != Access::Denied,
    r && access == Access::Limited ==> fieldwise,
    expected matches Some(bound) ==> (
        r ==> (
            bound.segment_idx == actual.segment_idx
                && bound.doc_id == actual.doc_id
                && bound.version == actual.version
        )
    ),
    expected is None ==> (r == permitted(access, predicate_visible, fieldwise)),
))]
pub(crate) const fn include_bound_document(
    access: Access,
    predicate_visible: bool,
    fieldwise: bool,
    expected: Option<DocumentBinding>,
    actual: DocumentBinding,
) -> bool {
    include_document(access, predicate_visible, fieldwise)
        && matches_document_binding(expected, actual)
}
