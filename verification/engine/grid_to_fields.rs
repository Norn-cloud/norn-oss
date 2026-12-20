#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "marking_to_grid.rs"]
pub(crate) mod grid;
#[path = "../../crates/norn-api/src/privacy/projection_core.rs"]
pub(crate) mod projection_core;

use grid::read_binding::ReadCapability;
use grid::row_visibility::Disclosure;
use grid::{
    PublicIdentity, RowBinding, current, exact_grid_observations, held_by_review,
    occurrence_permitted_spec, request_bound_spec,
};
use projection_core::{
    PendingField, ProjectedField, changing_concealed_values_preserves_projected_fields,
    only_concealed_value_differs, project_fields, projected_fields,
};
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct FieldRow<'a, K, V> {
    pub(crate) binding: RowBinding<'a>,
    pub(crate) slot_count: usize,
    pub(crate) slots: Vec<(i64, bool)>,
    pub(crate) row_population: bool,
    pub(crate) row_values: bool,
    pub(crate) source_population: bool,
    pub(crate) source_values: bool,
    pub(crate) fields: Vec<PendingField<K, V>>,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum RowFieldsRelease<I, F> {
    Quarantined,
    Withheld(I),
    Projected(I, F),
}

verus! {
    pub(crate) closed spec fn population_permitted<'a, K, V>(row: FieldRow<'a, K, V>) -> bool {
        row.row_population && row.source_population && request_bound_spec(row.binding, row.binding.population_binding, ReadCapability::Population)
    }

    pub(crate) closed spec fn values_permitted<'a, K, V>(row: FieldRow<'a, K, V>) -> bool {
        row.row_values && row.source_values && request_bound_spec(row.binding, row.binding.values_binding, ReadCapability::Values)
    }

    pub(crate) closed spec fn row_identity<'a, K, V>(row: FieldRow<'a, K, V>) -> PublicIdentity<'a> {
        (row.binding.requested.object_type, row.binding.requested.id, row.binding.scope)
    }

    pub(crate) closed spec fn row_omitted<'a, K, V>(row: FieldRow<'a, K, V>) -> bool {
        !current(row.binding, row.slot_count, row.slots@) || !occurrence_permitted_spec(row.binding)
            || !population_permitted(row) || (!values_permitted(row) && held_by_review(row.binding))
    }

    pub(crate) closed spec fn releases_fields<I, F>(release: Option<RowFieldsRelease<I, F>>) -> bool {
        match release { Some(RowFieldsRelease::Projected(_, _)) => true, _ => false }
    }

    pub(crate) closed spec fn release_view<I, K, V>(
        release: Option<RowFieldsRelease<I, Vec<ProjectedField<K, V>>>>,
    ) -> Option<RowFieldsRelease<I, Seq<ProjectedField<K, V>>>> {
        match release {
            None => None,
            Some(RowFieldsRelease::Quarantined) => Some(RowFieldsRelease::Quarantined),
            Some(RowFieldsRelease::Withheld(id)) => Some(RowFieldsRelease::Withheld(id)),
            Some(RowFieldsRelease::Projected(id, fields)) => Some(RowFieldsRelease::Projected(id, fields@)),
        }
    }

    pub(crate) closed spec fn row_release_view<I, K, V>(
        release: RowFieldsRelease<I, Vec<ProjectedField<K, V>>>,
    ) -> RowFieldsRelease<I, Seq<ProjectedField<K, V>>> {
        match release {
            RowFieldsRelease::Quarantined => RowFieldsRelease::Quarantined,
            RowFieldsRelease::Withheld(id) => RowFieldsRelease::Withheld(id),
            RowFieldsRelease::Projected(id, fields) => RowFieldsRelease::Projected(id, fields@),
        }
    }

    pub(crate) closed spec fn releases_view<I, K, V>(
        releases: Seq<RowFieldsRelease<I, Vec<ProjectedField<K, V>>>>,
    ) -> Seq<RowFieldsRelease<I, Seq<ProjectedField<K, V>>>> {
        Seq::new(releases.len(), |i: int| row_release_view(releases[i]))
    }

    pub(crate) closed spec fn expected_row_release<'a, K, V>(
        row: FieldRow<'a, K, V>, has_pseudonym_key: bool,
    ) -> Option<RowFieldsRelease<PublicIdentity<'a>, Seq<ProjectedField<K, V>>>> {
        if row_omitted(row) { None }
        else if held_by_review(row.binding) { Some(RowFieldsRelease::Quarantined) }
        else if !values_permitted(row) { Some(RowFieldsRelease::Withheld(row_identity(row))) }
        else { Some(RowFieldsRelease::Projected(row_identity(row), projected_fields(row.fields@, has_pseudonym_key))) }
    }

    pub(crate) closed spec fn expected_rows_release<'a, K, V>(
        rows: Seq<FieldRow<'a, K, V>>, has_pseudonym_key: bool,
    ) -> Seq<RowFieldsRelease<PublicIdentity<'a>, Seq<ProjectedField<K, V>>>>
        decreases rows.len(),
    {
        if rows.len() == 0 { Seq::empty() } else {
            let tail = expected_rows_release(rows.drop_first(), has_pseudonym_key);
            match expected_row_release(rows[0], has_pseudonym_key) { None => tail, Some(item) => seq![item] + tail }
        }
    }

    pub(crate) closed spec fn same_visible_row_release<'a, K, V>(
        left: FieldRow<'a, K, V>, right: FieldRow<'a, K, V>, has_pseudonym_key: bool,
    ) -> bool {
        if held_by_review(left.binding) || held_by_review(right.binding) {
            held_by_review(left.binding) == held_by_review(right.binding)
        } else {
            values_permitted(left) == values_permitted(right) && row_identity(left) == row_identity(right)
                && (values_permitted(left) ==> left.fields@.len() == right.fields@.len()
                    && (forall |i: int| 0 <= i < left.fields@.len()
                        ==> #[trigger] only_concealed_value_differs(
                            left.fields@[i], right.fields@[i], has_pseudonym_key,
                        )))
        }
    }

    pub(crate) closed spec fn same_field_history<'a, K, V>(
        left: Seq<FieldRow<'a, K, V>>, right: Seq<FieldRow<'a, K, V>>, has_pseudonym_key: bool,
    ) -> bool
        decreases left.len() + right.len(),
    {
        if left.len() > 0 && row_omitted(left[0]) { same_field_history(left.drop_first(), right, has_pseudonym_key) }
        else if right.len() > 0 && row_omitted(right[0]) { same_field_history(left, right.drop_first(), has_pseudonym_key) }
        else if left.len() == 0 || right.len() == 0 { left.len() == right.len() }
        else { same_visible_row_release(left[0], right[0], has_pseudonym_key) && same_field_history(left.drop_first(), right.drop_first(), has_pseudonym_key) }
    }

    #[verifier::verify]
    proof fn expected_rows_head<'a, K, V>(rows: Seq<FieldRow<'a, K, V>>, has_pseudonym_key: bool)
        requires rows.len() > 0,
        ensures
            row_omitted(rows[0]) ==> expected_rows_release(rows, has_pseudonym_key) == expected_rows_release(rows.drop_first(), has_pseudonym_key),
            !row_omitted(rows[0]) ==> expected_row_release(rows[0], has_pseudonym_key).is_some()
                && expected_rows_release(rows, has_pseudonym_key).len() > 0
                && expected_rows_release(rows, has_pseudonym_key)[0] == expected_row_release(rows[0], has_pseudonym_key).unwrap()
                && expected_rows_release(rows, has_pseudonym_key).drop_first() == expected_rows_release(rows.drop_first(), has_pseudonym_key)
                && expected_rows_release(rows, has_pseudonym_key) == seq![expected_row_release(rows[0], has_pseudonym_key).unwrap()] + expected_rows_release(rows.drop_first(), has_pseudonym_key),
    {
        let tail = expected_rows_release(rows.drop_first(), has_pseudonym_key);
        assert(expected_row_release(rows[0], has_pseudonym_key).is_none() == row_omitted(rows[0]));
        if let Some(head) = expected_row_release(rows[0], has_pseudonym_key) {
            assert(expected_rows_release(rows, has_pseudonym_key) == seq![head] + tail);
            assert(expected_rows_release(rows, has_pseudonym_key).drop_first() =~= tail);
        }
    }

    #[verifier::verify]
    proof fn permitted_row_unchanged<'a, K, V>(
        left: FieldRow<'a, K, V>, right: FieldRow<'a, K, V>, has_pseudonym_key: bool,
    )
        requires
            !row_omitted(left), !row_omitted(right),
            same_visible_row_release(left, right, has_pseudonym_key),
        ensures expected_row_release(left, has_pseudonym_key) == expected_row_release(right, has_pseudonym_key),
    {
        if !held_by_review(left.binding) && values_permitted(left) {
            changing_concealed_values_preserves_projected_fields(
                left.fields@, right.fields@, has_pseudonym_key,
            );
        }
    }

    #[verifier::verify]
    proof fn releases_view_push<I, K, V>(
        releases: Seq<RowFieldsRelease<I, Vec<ProjectedField<K, V>>>>,
        item: RowFieldsRelease<I, Vec<ProjectedField<K, V>>>,
    )
        ensures
            releases_view(releases.push(item))
                == releases_view(releases) + seq![row_release_view(item)],
    {
        let next = releases.push(item);
        let lhs = releases_view(next);
        let rhs = releases_view(releases) + seq![row_release_view(item)];
        assert(lhs =~= rhs) by {
            assert(lhs.len() == rhs.len());
            assert forall |i: int| 0 <= i < lhs.len() implies #[trigger] lhs[i] == rhs[i] by {
                if i < releases.len() {
                    assert(next[i] == releases[i]);
                    assert(lhs[i] == row_release_view(releases[i]));
                    assert(rhs[i] == releases_view(releases)[i]);
                } else {
                    assert(i == releases.len());
                    assert(next[i] == item);
                    assert(lhs[i] == row_release_view(item));
                    assert(rhs[i] == seq![row_release_view(item)][0]);
                }
            }
        }
    }

    #[verifier::verify]
    pub(crate) fn exact_grid_field_release<'a, K, V>(
        row: FieldRow<'a, K, V>, has_pseudonym_key: bool,
    ) -> (result: Option<RowFieldsRelease<PublicIdentity<'a>, Vec<ProjectedField<K, V>>>>)
        ensures release_view(result) == expected_row_release(row, has_pseudonym_key),
    {
        let FieldRow { binding, slot_count, slots, row_population, row_values, source_population, source_values, fields } = row;
        let disclosed = exact_grid_observations(
            &binding, slot_count, &slots, row_population, row_values, source_population, source_values, fields, (),
        );
        match disclosed {
            None => None,
            Some(Disclosure::Quarantined) => Some(RowFieldsRelease::Quarantined),
            Some(Disclosure::Withheld(identity)) => Some(RowFieldsRelease::Withheld(identity)),
            Some(Disclosure::Projected(identity, raw_fields, ())) => {
                let projected = project_fields(raw_fields, has_pseudonym_key);
                Some(RowFieldsRelease::Projected(identity, projected))
            }
        }
    }

    #[verifier::verify]
    pub(crate) fn exact_grid_fields_release_reversed<'a, K, V>(
        rows: Vec<FieldRow<'a, K, V>>,
        has_pseudonym_key: bool,
    ) -> (result: Vec<RowFieldsRelease<PublicIdentity<'a>, Vec<ProjectedField<K, V>>>>)
        ensures
            releases_view(result@) == expected_rows_release(rows@.reverse(), has_pseudonym_key),
    {
        let ghost original = rows@;
        let mut remaining = rows;
        let mut result: Vec<RowFieldsRelease<PublicIdentity<'a>, Vec<ProjectedField<K, V>>>> =
            Vec::with_capacity(remaining.len());
        proof {
            assert(
                releases_view(result@)
                    + expected_rows_release(remaining@.reverse(), has_pseudonym_key)
                    =~= expected_rows_release(original.reverse(), has_pseudonym_key)
            );
        }
        while !remaining.is_empty()
            invariant
                releases_view(result@)
                    + expected_rows_release(remaining@.reverse(), has_pseudonym_key)
                    == expected_rows_release(original.reverse(), has_pseudonym_key),
            decreases remaining.len(),
        {
            let ghost old_remaining = remaining@;
            let ghost old_result = result@;
            let row = match remaining.pop() {
                Some(row) => row,
                None => return result,
            };
            let ghost popped = row;
            let release = exact_grid_field_release(row, has_pseudonym_key);
            let ghost released = release;
            match release {
                None => {
                    proof {
                        let head = old_remaining.reverse()[0];
                        assert(head == popped);
                        assert(old_remaining.reverse().drop_first() =~= remaining@.reverse());
                        expected_rows_head(old_remaining.reverse(), has_pseudonym_key);
                        assert(released.is_none());
                        assert(
                            release_view(released) == expected_row_release(head, has_pseudonym_key)
                        );
                        assert(expected_row_release(head, has_pseudonym_key).is_none());
                        assert(row_omitted(head));
                        assert(
                            expected_rows_release(old_remaining.reverse(), has_pseudonym_key)
                                == expected_rows_release(remaining@.reverse(), has_pseudonym_key)
                        );
                        assert(
                            releases_view(result@)
                                + expected_rows_release(remaining@.reverse(), has_pseudonym_key)
                                =~= releases_view(old_result)
                                    + expected_rows_release(
                                        old_remaining.reverse(),
                                        has_pseudonym_key,
                                    )
                        );
                    }
                }
                Some(item) => {
                    let ghost released_item = item;
                    result.push(item);
                    proof {
                        let head = old_remaining.reverse()[0];
                        assert(head == popped);
                        assert(old_remaining.reverse().drop_first() =~= remaining@.reverse());
                        expected_rows_head(old_remaining.reverse(), has_pseudonym_key);
                        assert(released == Some(released_item));
                        assert(
                            release_view(released) == expected_row_release(head, has_pseudonym_key)
                        );
                        assert(
                            release_view(Some(released_item))
                                == Some(row_release_view(released_item))
                        );
                        assert(!row_omitted(head));
                        assert(
                            expected_row_release(head, has_pseudonym_key)
                                == Some(row_release_view(released_item))
                        );
                        assert(
                            expected_rows_release(old_remaining.reverse(), has_pseudonym_key)
                                == seq![row_release_view(released_item)]
                                    + expected_rows_release(remaining@.reverse(), has_pseudonym_key)
                        );
                        releases_view_push(old_result, released_item);
                        assert(result@ == old_result.push(released_item));
                        assert(
                            releases_view(result@)
                                + expected_rows_release(remaining@.reverse(), has_pseudonym_key)
                                =~= releases_view(old_result)
                                    + expected_rows_release(
                                        old_remaining.reverse(),
                                        has_pseudonym_key,
                                    )
                        );
                    }
                }
            }
        }
        proof {
            assert(remaining@.reverse().len() == 0);
            assert(expected_rows_release(remaining@.reverse(), has_pseudonym_key).len() == 0);
            assert(
                releases_view(result@)
                    =~= expected_rows_release(original.reverse(), has_pseudonym_key)
            );
        }
        result
    }

    #[verifier::verify]
    pub(crate) fn exact_grid_fields_release<'a, K, V>(
        rows: Vec<FieldRow<'a, K, V>>,
        has_pseudonym_key: bool,
    ) -> (result: Vec<RowFieldsRelease<PublicIdentity<'a>, Vec<ProjectedField<K, V>>>>)
        ensures
            releases_view(result@) == expected_rows_release(rows@, has_pseudonym_key),
    {
        let ghost original = rows@;
        let mut remaining = rows;
        let mut reversed: Vec<FieldRow<'a, K, V>> = Vec::with_capacity(remaining.len());
        proof {
            assert(remaining@ + reversed@.reverse() =~= original);
        }
        while !remaining.is_empty()
            invariant
                remaining@ + reversed@.reverse() == original,
            decreases remaining.len(),
        {
            let ghost prev_remaining = remaining@;
            let ghost prev_reversed = reversed@;
            let row = match remaining.pop() {
                Some(row) => row,
                None => return Vec::new(),
            };
            let ghost popped = row;
            reversed.push(row);
            proof {
                assert(prev_remaining =~= remaining@ + seq![popped]);
                assert(reversed@ =~= prev_reversed + seq![popped]);
                assert(reversed@.reverse() =~= seq![popped] + prev_reversed.reverse());
                assert(
                    remaining@ + reversed@.reverse() =~= prev_remaining + prev_reversed.reverse()
                );
            }
        }
        proof {
            assert(remaining@.len() == 0);
            assert(reversed@.reverse() =~= original);
        }
        exact_grid_fields_release_reversed(reversed, has_pseudonym_key)
    }

    #[verifier::verify]
    pub(crate) proof fn permission_collapse_noninterference<'a, K, V>(
        left: FieldRow<'a, K, V>, right: FieldRow<'a, K, V>, left_key: bool, right_key: bool,
    )
        ensures
            (row_omitted(left) && row_omitted(right))
                ==> expected_row_release(left, left_key) == None && expected_row_release(left, left_key) == expected_row_release(right, right_key) && !releases_fields(expected_row_release(left, left_key)),
            (!row_omitted(left) && held_by_review(left.binding) && !row_omitted(right) && held_by_review(right.binding))
                ==> expected_row_release(left, left_key) == Some(RowFieldsRelease::Quarantined) && expected_row_release(left, left_key) == expected_row_release(right, right_key) && !releases_fields(expected_row_release(left, left_key)),
            (!row_omitted(left) && !held_by_review(left.binding) && !values_permitted(left)
                && !row_omitted(right) && !held_by_review(right.binding) && !values_permitted(right) && row_identity(left) == row_identity(right))
                ==> expected_row_release(left, left_key) == Some(RowFieldsRelease::Withheld(row_identity(left))) && expected_row_release(left, left_key) == expected_row_release(right, right_key) && !releases_fields(expected_row_release(left, left_key)),
            (!values_permitted(left) || row_omitted(left)) ==> !releases_fields(expected_row_release(left, left_key)),
    {
    }

    #[verifier::verify]
    pub(crate) proof fn hidden_row_is_inert_at_every_position<'a, K, V>(
        before: Seq<FieldRow<'a, K, V>>, hidden: FieldRow<'a, K, V>, after: Seq<FieldRow<'a, K, V>>, has_pseudonym_key: bool,
    )
        requires row_omitted(hidden),
        ensures expected_rows_release(before + seq![hidden] + after, has_pseudonym_key)
            == expected_rows_release(before + after, has_pseudonym_key),
        decreases before.len(),
    {
        let with_row = before + seq![hidden] + after;
        let without_row = before + after;
        if before.len() == 0 {
            assert(with_row[0] == hidden);
            assert(with_row.drop_first() =~= without_row);
            expected_rows_head(with_row, has_pseudonym_key);
        } else {
            hidden_row_is_inert_at_every_position(before.drop_first(), hidden, after, has_pseudonym_key);
            assert(with_row[0] == without_row[0]);
            assert(with_row.drop_first() =~= before.drop_first() + seq![hidden] + after);
            assert(without_row.drop_first() =~= before.drop_first() + after);
            expected_rows_head(with_row, has_pseudonym_key);
            expected_rows_head(without_row, has_pseudonym_key);
        }
    }

    #[verifier::verify]
    pub(crate) proof fn concealed_changes_preserve_grid_release<'a, K, V>(
        left: Seq<FieldRow<'a, K, V>>, right: Seq<FieldRow<'a, K, V>>, has_pseudonym_key: bool,
    )
        requires same_field_history(left, right, has_pseudonym_key),
        ensures expected_rows_release(left, has_pseudonym_key) == expected_rows_release(right, has_pseudonym_key),
        decreases left.len() + right.len(),
    {
        if left.len() > 0 { expected_rows_head(left, has_pseudonym_key); }
        if right.len() > 0 { expected_rows_head(right, has_pseudonym_key); }
        if left.len() > 0 && row_omitted(left[0]) {
            concealed_changes_preserve_grid_release(left.drop_first(), right, has_pseudonym_key);
        } else if right.len() > 0 && row_omitted(right[0]) {
            concealed_changes_preserve_grid_release(left, right.drop_first(), has_pseudonym_key);
        } else if left.len() > 0 && right.len() > 0 {
            permitted_row_unchanged(left[0], right[0], has_pseudonym_key);
            concealed_changes_preserve_grid_release(left.drop_first(), right.drop_first(), has_pseudonym_key);
        }
    }
}
