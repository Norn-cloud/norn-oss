#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "marking_to_grid.rs"]
mod grid;
#[path = "../../crates/norn-cell/src/search/visibility_core.rs"]
mod visibility_core;

use grid::read_binding::ReadCapability;
use grid::row_visibility::Disclosure;
use grid::{PublicIdentity, RowBinding, current, exact_grid_observations};
use visibility_core::{Access, include_document};
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct SearchRow<'a> {
    binding: RowBinding<'a>,
    slot_count: usize,
    slots: Vec<(i64, bool)>,
    row_population: bool,
    row_values: bool,
    source_population: bool,
    source_values: bool,
    occurrence: bool,
    held: bool,
    field_evidence: Vec<(bool, bool, bool)>,
    restricted: bool,
    predicate_visible: bool,
    fieldwise_mode: bool,
}

verus! {
    spec fn eligible(row: SearchRow) -> bool {
        current(row.binding, row.slot_count, row.slots@)
            && row.row_population && grid::request_bound_spec(row.binding, row.binding.population_binding, ReadCapability::Population)
            && row.row_values && grid::request_bound_spec(row.binding, row.binding.values_binding, ReadCapability::Values)
            && row.source_population && row.source_values
            && row.occurrence && !row.held && visibility_core::search_fields_valid(row.field_evidence@)
            && row.predicate_visible && (!row.restricted || row.fieldwise_mode)
    }

    #[verifier::verify]
    fn include_row(row: &SearchRow) -> (included: bool)
        ensures included == eligible(*row),
    {
        let presented = exact_grid_observations(
            &row.binding, row.slot_count, &row.slots,
            row.row_population, row.row_values, row.source_population, row.source_values,
            row.occurrence, row.held,
            row.binding.requested.version, row.slot_count,
        );
        let access = match presented {
            Some(Disclosure::Projected(_, _, _)) => if row.restricted { Access::Limited } else { Access::Full },
            _ => Access::Denied,
        };
        visibility_core::projected_fields_valid(&row.field_evidence)
            && include_document(access, row.predicate_visible, row.fieldwise_mode)
    }

    spec fn selected<'a>(rows: Seq<SearchRow<'a>>) -> Seq<PublicIdentity<'a>>
        decreases rows.len(),
    {
        if rows.len() == 0 {
            Seq::empty()
        } else if eligible(rows[0]) {
            seq![(rows[0].binding.requested.object_type, rows[0].binding.requested.id, rows[0].binding.scope)] + selected(rows.drop_first())
        } else {
            selected(rows.drop_first())
        }
    }

    #[verifier::verify]
    proof fn excluded_row_is_inert_at_every_position(
        before: Seq<SearchRow>, hidden: SearchRow, after: Seq<SearchRow>,
    )
        requires !eligible(hidden),
        ensures selected(before + seq![hidden] + after) == selected(before + after),
        decreases before.len(),
    {
        let with_row = before + seq![hidden] + after;
        let without_row = before + after;
        if before.len() == 0 {
            assert(with_row[0] == hidden);
            assert(with_row.drop_first() =~= without_row);
        } else {
            excluded_row_is_inert_at_every_position(before.drop_first(), hidden, after);
            assert(with_row[0] == without_row[0]);
            assert(with_row.drop_first() =~= before.drop_first() + seq![hidden] + after);
            assert(without_row.drop_first() =~= before.drop_first() + after);
        }
    }

    #[verifier::verify]
    fn selected_identities<'a>(rows: &[SearchRow<'a>]) -> (identities: Vec<PublicIdentity<'a>>)
        ensures identities@ == selected(rows@),
    {
        let mut identities: Vec<PublicIdentity<'a>> = Vec::new();
        let mut index: usize = 0;
        assert(rows@.subrange(0, rows@.len() as int) =~= rows@);
        while index < rows.len()
            invariant
                index <= rows.len(),
                identities@ + selected(rows@.subrange(index as int, rows@.len() as int)) == selected(rows@),
            decreases rows.len() - index,
        {
            let row = &rows[index];
            let include = include_row(row);
            let identity = (row.binding.requested.object_type, row.binding.requested.id, row.binding.scope);
            proof {
                let rest = rows@.subrange(index as int, rows@.len() as int);
                let tail = rows@.subrange(index as int + 1, rows@.len() as int);
                assert(rest[0] == *row);
                assert(rest.drop_first() =~= tail);
                if include {
                    assert(selected(rest) == seq![identity] + selected(tail));
                    assert(identities@.push(identity) + selected(tail) =~= identities@ + selected(rest));
                } else {
                    assert(selected(rest) == selected(tail));
                }
            }
            if include {
                identities.push(identity);
            }
            index += 1;
        }
        identities
    }
}
