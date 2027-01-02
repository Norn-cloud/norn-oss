#![deny(clippy::default_numeric_fallback)]
#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(not(verus_keep_ghost), derive(Debug, PartialEq, Eq))]
#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum Access {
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
pub struct DocumentBinding {
    pub segment_idx: usize,
    pub doc_id: u32,
    pub version: u64,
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

    spec fn field_visible() -> spec_fn(Field) -> bool {
        |field: Field| !field.0
    }

    spec fn visible_field_value() -> spec_fn(Field) -> (bool, int) {
        |field: Field| (field.1, field.2)
    }

    spec fn visible_fields(fields: Seq<Field>) -> Seq<(bool, int)> {
        fields.filter(field_visible()).map_values(visible_field_value())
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
        reveal(project_visible);
        reveal(field_decision);
        if fields.len() == 0 {
            fields.lemma_filter_len(field_visible());
            assert(visible_fields(fields).len() == 0);
        } else {
            let tail = fields.drop_first();
            field_result_matches_visible_projection(tail);
            assert(fields =~= seq![fields[0]] + tail);
            Seq::lemma_filter_prepend(tail, fields[0], field_visible());
            if fields[0].0 {
                assert(field_decision(fields[0].0, fields[0].1) == FieldDecision::Exclude);
                assert(fields.filter(field_visible()) =~= tail.filter(field_visible()));
                assert(visible_fields(fields) == visible_fields(tail));
                assert(field_result(fields) == field_result(tail));
                assert(project_visible(visible_fields(fields)) == project_visible(visible_fields(tail)));
            } else if fields[0].1 {
                assert(field_decision(fields[0].0, fields[0].1) == FieldDecision::Accept);
                let filtered_tail = tail.filter(field_visible());
                let visible_tail = visible_fields(tail);
                let visible = seq![(fields[0].1, fields[0].2)] + visible_tail;
                assert(fields.filter(field_visible()) == seq![fields[0]] + filtered_tail);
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
                let filtered_tail = tail.filter(field_visible());
                let visible = seq![(fields[0].1, fields[0].2)] + visible_fields(tail);
                assert(fields.filter(field_visible()) == seq![fields[0]] + filtered_tail);
                assert(visible_fields(fields) =~= visible);
                assert(visible.len() > 0);
                assert(!visible[0].0);
                assert(field_result(fields) == None);
                assert(project_visible(visible) == None);
            }
        }
    }

    #[verifier::verify]
    proof fn restricted_insert_preserves_visible_fields(
        before: Seq<Field>, row: Field, after: Seq<Field>,
    )
        requires row.0,
        ensures visible_fields(before + seq![row] + after) == visible_fields(before + after),
    {
        assert(before + seq![row] + after =~= before + (seq![row] + after));
        Seq::filter_distributes_over_add(before, seq![row] + after, field_visible());
        Seq::lemma_filter_prepend(after, row, field_visible());
        Seq::filter_distributes_over_add(before, after, field_visible());
        assert((before + seq![row] + after).filter(field_visible())
            =~= (before + after).filter(field_visible()));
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

    pub open spec fn permitted(access: Access, predicate_visible: bool, fieldwise: bool) -> bool {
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

    spec fn row_contributes() -> spec_fn(Candidate) -> bool {
        |row: Candidate| contributes(row)
    }

    spec fn candidate_id() -> spec_fn(Candidate) -> int {
        |row: Candidate| row.3
    }

    spec fn selected(rows: Seq<Candidate>) -> Seq<int> {
        rows.filter(row_contributes()).map_values(candidate_id())
    }

    #[verifier::verify]
    proof fn hidden_document_is_inert_at_every_position(
        before: Seq<Candidate>, row: Candidate, after: Seq<Candidate>,
    )
        requires row.0 == Access::Denied || !row.1 || (row.0 == Access::Limited && !row.2),
        ensures selected(before + seq![row] + after) == selected(before + after),
    {
        assert(!contributes(row));
        assert(before + seq![row] + after =~= before + (seq![row] + after));
        Seq::filter_distributes_over_add(before, seq![row] + after, row_contributes());
        Seq::lemma_filter_prepend(after, row, row_contributes());
        Seq::filter_distributes_over_add(before, after, row_contributes());
        assert((before + seq![row] + after).filter(row_contributes())
            =~= (before + after).filter(row_contributes()));
    }

    pub open spec fn exact_binding(
        expected: DocumentBinding,
        actual: DocumentBinding,
    ) -> bool {
        expected.segment_idx == actual.segment_idx
            && expected.doc_id == actual.doc_id
            && expected.version == actual.version
    }

    pub open spec fn binding_matches(
        expected: Option<DocumentBinding>,
        actual: DocumentBinding,
    ) -> bool {
        match expected {
            Some(bound) => exact_binding(bound, actual),
            None => false,
        }
    }

    pub open spec fn is_nan_bits(bits: u64) -> bool {
        if bits < 0x8000_0000_0000_0000 {
            bits > 0x7ff0_0000_0000_0000
        } else {
            bits > 0xfff0_0000_0000_0000
        }
    }

    pub open spec fn score_key(bits: u64) -> int {
        if bits == 0x8000_0000_0000_0000 {
            0
        } else if bits < 0x8000_0000_0000_0000 {
            bits as int
        } else {
            0x8000_0000_0000_0000 - (bits as int)
        }
    }

    pub open spec fn scan_settled(
        top_k: nat, kept: nat, bound: int, lowest: Option<int>,
    ) -> bool {
        top_k == 0 || (kept >= top_k && match lowest {
            Some(score) => bound < score,
            None => false,
        })
    }

    pub open spec fn scan_settled_bits(
        top_k: nat, kept: nat, bound: u64, lowest: Option<u64>,
    ) -> bool {
        top_k == 0 || (kept >= top_k && match lowest {
            Some(score) => !is_nan_bits(bound) && !is_nan_bits(score)
                && score_key(bound) < score_key(score),
            None => false,
        })
    }

    pub open spec fn better_spelling(
        found: (nat, nat), best: Option<(nat, nat)>, earlier: bool,
    ) -> bool {
        found.1 > 0 && match best {
            Some(best) => found.0 < best.0 || (found.0 == best.0
                && (found.1 > best.1 || (found.1 == best.1 && earlier))),
            None => true,
        }
    }

    pub open spec fn nearer_meaning(
        found: int, floor: int, best: Option<int>, earlier: bool,
    ) -> bool {
        found >= floor && match best {
            Some(best) => found > best || (found == best && earlier),
            None => true,
        }
    }

    pub open spec fn permitted_binding(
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

    #[verifier::verify]
    proof fn unbound_document_is_rejected(
        access: Access,
        predicate_visible: bool,
        fieldwise: bool,
        actual: DocumentBinding,
    )
        ensures
            !permitted_binding(access, predicate_visible, fieldwise, None, actual),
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
        None => false,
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
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == permitted_binding(access, predicate_visible, fieldwise, expected, actual),
    r == (predicate_visible && access != Access::Denied && (access != Access::Limited || fieldwise)
        && match expected {
            Some(bound) => bound.segment_idx == actual.segment_idx
                && bound.doc_id == actual.doc_id
                && bound.version == actual.version,
            None => false,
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
    expected is None ==> !r,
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

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    !is_nan_bits(left) && !is_nan_bits(right)
        && left < 0x8000_0000_0000_0000 && right < 0x8000_0000_0000_0000
        ==> result == (left < right),
    result == (!is_nan_bits(left) && !is_nan_bits(right) && score_key(left) < score_key(right)),
))]
const fn scores_below(left: u64, right: u64) -> bool {
    let left_nan = if left < 0x8000_0000_0000_0000_u64 {
        left > 0x7ff0_0000_0000_0000_u64
    } else {
        left > 0xfff0_0000_0000_0000_u64
    };
    let right_nan = if right < 0x8000_0000_0000_0000_u64 {
        right > 0x7ff0_0000_0000_0000_u64
    } else {
        right > 0xfff0_0000_0000_0000_u64
    };
    if left_nan || right_nan {
        return false;
    }
    let left_norm = if left == 0x8000_0000_0000_0000_u64 {
        0_u64
    } else {
        left
    };
    let right_norm = if right == 0x8000_0000_0000_0000_u64 {
        0_u64
    } else {
        right
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert(score_key(left_norm) == score_key(left));
        assert(score_key(right_norm) == score_key(right));
        assert((score_key(left_norm) < score_key(right_norm)) == if left_norm < 0x8000_0000_0000_0000 {
            right_norm < 0x8000_0000_0000_0000 && left_norm < right_norm
        } else {
            right_norm < 0x8000_0000_0000_0000 || left_norm > right_norm
        });
    }
    let left_negative = left_norm >= 0x8000_0000_0000_0000_u64;
    let right_negative = right_norm >= 0x8000_0000_0000_0000_u64;
    if left_negative != right_negative {
        return left_negative;
    }
    if left_negative {
        left_norm > right_norm
    } else {
        left_norm < right_norm
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == scan_settled_bits(top_k as nat, kept as nat, bound, lowest),
    !is_nan_bits(bound) && match lowest {
        Some(score) => !is_nan_bits(score),
        None => true,
    } ==> result == scan_settled(top_k as nat, kept as nat, score_key(bound), match lowest {
        Some(score) => Some(score_key(score)),
        None => None,
    }),
))]
pub(crate) const fn scan_complete(
    top_k: usize,
    kept: usize,
    bound: u64,
    lowest: Option<u64>,
) -> bool {
    #[cfg(verus_keep_ghost)]
    proof! {
        if let Some(score) = lowest {
            assert(scan_settled_bits(top_k as nat, kept as nat, bound, Some(score))
                == (top_k == 0 || (kept >= top_k && !is_nan_bits(bound) && !is_nan_bits(score)
                    && score_key(bound) < score_key(score))));
        }
    }
    if top_k == 0 {
        return true;
    }
    if kept < top_k {
        return false;
    }
    match lowest {
        Some(score) => scores_below(bound, score),
        None => false,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == better_spelling((found.0 as nat, found.1 as nat), match best {
        Some(best) => Some((best.0 as nat, best.1 as nat)),
        None => None,
    }, earlier),
    found.1 == 0 ==> !result,
))]
pub(crate) const fn prefers_spelling(
    found: (u64, u64),
    best: Option<(u64, u64)>,
    earlier: bool,
) -> bool {
    let (edits, readable) = found;
    if readable == 0 {
        return false;
    }
    match best {
        Some((fewest, most)) => {
            edits < fewest
                || (edits == fewest && (readable > most || (readable == most && earlier)))
        }
        None => true,
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(result => ensures
    result == nearer_meaning(found as int, floor as int, match best {
        Some(best) => Some(best as int),
        None => None,
    }, earlier),
    found < floor ==> !result,
))]
pub(crate) const fn closer_meaning(
    found: i64,
    floor: i64,
    best: Option<i64>,
    earlier: bool,
) -> bool {
    if found < floor {
        return false;
    }
    match best {
        Some(best) => found > best || (found == best && earlier),
        None => true,
    }
}
