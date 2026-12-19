#[path = "../../crates/norn-cell/src/marking_evidence.rs"]
mod marking_evidence;
#[path = "../../crates/norn-api/src/privacy/row_visibility.rs"]
mod row_visibility;

use marking_evidence::{
    Slot, complete_read, complete_read_iff_exact_revision_and_count, occupied, same_revision,
};
use row_visibility::{Presentation, authority, observable_cases, permits};
use vstd::prelude::*;

verus! {
    spec fn delivered(
        requested: i64, stored: i64, count: usize, slots: Seq<Slot>,
        occurrence: bool, values: bool, held: bool, result: Presentation,
    ) -> bool {
        let evidence = requested > 0 && stored == requested
            && complete_read(requested, count as int, slots);
        permits(authority(occurrence, values), evidence, held, result)
    }

    spec fn current(requested: i64, stored: i64, count: usize, slots: Seq<Slot>) -> bool {
        requested > 0 && requested == stored && same_revision(requested, slots)
            && occupied(slots) == count
    }

    #[verifier::verify]
    proof fn exact_grid_observations(
        requested: i64, stored: i64, count: usize, slots: Seq<Slot>,
        occurrence: bool, values: bool, held: bool, result: Presentation,
    )
        requires delivered(requested, stored, count, slots, occurrence, values, held, result),
        ensures
            (result == Presentation::Project) <==>
                current(requested, stored, count, slots) && occurrence && values && !held,
            (result == Presentation::CountQuarantine) <==>
                current(requested, stored, count, slots) && occurrence && values && held,
            (result == Presentation::Withhold) <==>
                current(requested, stored, count, slots) && occurrence && !values && !held,
            (result == Presentation::Omit) <==>
                !current(requested, stored, count, slots) || !occurrence || (!values && held),
    {
        complete_read_iff_exact_revision_and_count(requested, count as int, slots);
        observable_cases(occurrence, values, requested > 0 && requested == stored
            && complete_read(requested, count as int, slots), held, result);
    }
}
