#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "marking_to_grid.rs"]
mod grid;
#[path = "../../crates/norn-cell/src/search/visibility_core.rs"]
mod visibility_core;

use grid::read_binding::ReadCapability;
use grid::row_visibility::Disclosure;
use grid::{PublicIdentity, RowBinding, current, exact_grid_observations};
use visibility_core::{Access, DocumentBinding, include_bound_document};
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct SearchRow<'a> {
    binding: RowBinding<'a>,
    authorized_segment: usize,
    authorized_document: u32,
    candidate_type: &'a str,
    candidate_id: &'a str,
    candidate: DocumentBinding,
    slot_count: usize,
    slots: Vec<(i64, bool)>,
    row_population: bool,
    row_values: bool,
    source_population: bool,
    source_values: bool,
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
            && grid::occurrence_permitted_spec(row.binding) && !grid::held_by_review(row.binding)
            && row.candidate_type@ == row.binding.requested.object_type@
            && row.candidate_id@ == row.binding.requested.id@
            && row.candidate.version as int == row.binding.requested.version as int
            && row.candidate.segment_idx == row.authorized_segment
            && row.candidate.doc_id == row.authorized_document
            && visibility_core::search_fields_valid(row.field_evidence@)
            && row.predicate_visible && (!row.restricted || row.fieldwise_mode)
    }

    #[verifier::verify]
    fn include_row(row: &SearchRow) -> (included: bool)
        ensures included == eligible(*row),
    {
        let presented = exact_grid_observations(
            &row.binding, row.slot_count, &row.slots,
            row.row_population, row.row_values, row.source_population, row.source_values,
            row.binding.requested.version, row.slot_count,
        );
        let access = match presented {
            Some(Disclosure::Projected(_, _, _)) => if row.restricted { Access::Limited } else { Access::Full },
            _ => Access::Denied,
        };
        row.binding.requested.version >= 0
            && row.candidate_type == row.binding.requested.object_type
            && row.candidate_id == row.binding.requested.id
            && visibility_core::projected_fields_valid(&row.field_evidence)
            && include_bound_document(access, row.predicate_visible, row.fieldwise_mode,
                Some(DocumentBinding {
                    segment_idx: row.authorized_segment,
                    doc_id: row.authorized_document,
                    version: row.binding.requested.version as u64,
                }), row.candidate)
    }

    spec fn row_eligible<'a>() -> spec_fn(SearchRow<'a>) -> bool {
        |row: SearchRow<'a>| eligible(row)
    }

    spec fn row_identity<'a>() -> spec_fn(SearchRow<'a>) -> PublicIdentity<'a> {
        |row: SearchRow<'a>| (row.binding.requested.object_type, row.binding.requested.id, row.binding.scope)
    }

    spec fn selected<'a>(rows: Seq<SearchRow<'a>>) -> Seq<PublicIdentity<'a>> {
        rows.filter(row_eligible()).map_values(row_identity())
    }

    #[verifier::verify]
    proof fn excluded_row_is_inert_at_every_position(
        before: Seq<SearchRow>, hidden: SearchRow, after: Seq<SearchRow>,
    )
        requires !eligible(hidden),
        ensures selected(before + seq![hidden] + after) == selected(before + after),
    {
        assert(before + seq![hidden] + after =~= before + (seq![hidden] + after));
        Seq::filter_distributes_over_add(before, seq![hidden] + after, row_eligible());
        Seq::lemma_filter_prepend(after, hidden, row_eligible());
        Seq::filter_distributes_over_add(before, after, row_eligible());
        assert((before + seq![hidden] + after).filter(row_eligible())
            =~= (before + after).filter(row_eligible()));
    }

    #[verifier::verify]
    fn selected_identities<'a>(rows: &[SearchRow<'a>]) -> (identities: Vec<PublicIdentity<'a>>)
        ensures identities@ == selected(rows@),
    {
        let mut identities: Vec<PublicIdentity<'a>> = Vec::new();
        let mut index: usize = 0;
        proof {
            rows@.take(0).lemma_filter_len(row_eligible());
            assert(identities@ =~= selected(rows@.take(0)));
        }
        while index < rows.len()
            invariant
                index <= rows.len(),
                identities@ == selected(rows@.take(index as int)),
            decreases rows.len() - index,
        {
            let row = &rows[index];
            let include = include_row(row);
            let identity = (row.binding.requested.object_type, row.binding.requested.id, row.binding.scope);
            proof {
                let prefix = rows@.take(index as int);
                let next = rows@.take(index as int + 1);
                assert(next =~= prefix.push(*row));
                prefix.lemma_filter_push(*row, row_eligible());
                if include {
                    prefix.filter(row_eligible()).lemma_push_map_commute(row_identity(), *row);
                    assert(selected(next) =~= identities@.push(identity));
                } else {
                    assert(selected(next) == identities@);
                }
            }
            if include {
                identities.push(identity);
            }
            index += 1;
        }
        proof {
            assert(rows@.take(rows@.len() as int) =~= rows@);
        }
        identities
    }
}
