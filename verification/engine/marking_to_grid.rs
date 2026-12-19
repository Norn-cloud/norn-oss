#[path = "../../crates/norn-cell/src/marking_evidence.rs"]
mod marking_evidence;
#[path = "../../crates/norn-api/src/privacy/row_visibility.rs"]
mod row_visibility;

use marking_evidence::{
    Slot, Snapshot, complete_read, complete_read_iff_exact_revision_and_count, occupied, read_head,
    same_revision,
};
use row_visibility::{Presentation, decide, grant, observable_cases};
use vstd::prelude::*;

verus! {
    spec fn current(requested: i64, stored: i64, count: usize, slots: Seq<Slot>) -> bool {
        requested > 0 && requested == stored && same_revision(requested, slots)
            && occupied(slots) == count
    }

    #[verifier::verify]
    fn read_all(requested: i64, stored: i64, count: usize, slots: &[(i64, bool)]) -> (ok: bool)
        ensures ok == (requested > 0 && stored == requested
            && complete_read(requested, count as int, slots@)),
    {
        let mut snapshot = match Snapshot::bind_snapshot(requested, stored, count) {
            None => return false,
            Some(s) => s,
        };
        let mut i: usize = 0;
        assert(slots@.subrange(0, slots@.len() as int) =~= slots@);
        while i < slots.len()
            invariant
                i <= slots.len(),
                requested > 0,
                stored == requested,
                snapshot.revision() == requested,
                complete_read(requested, count as int, slots@) ==
                    complete_read(requested, snapshot.slots_left(),
                        slots@.subrange(i as int, slots@.len() as int)),
            decreases slots.len() - i,
        {
            let item = slots[i];
            proof {
                let rest = slots@.subrange(i as int, slots@.len() as int);
                read_head(requested, snapshot.slots_left(), rest);
                assert(rest[0] == item);
                assert(rest.drop_first() =~= slots@.subrange(i as int + 1, slots@.len() as int));
            }
            snapshot = match snapshot.accept_slot(item.0, item.1) {
                Some(next) => next,
                None => return false,
            };
            i += 1;
        }
        proof {
            read_head(requested, snapshot.slots_left(),
                slots@.subrange(i as int, slots@.len() as int));
        }
        snapshot.is_complete()
    }

    #[verifier::verify]
    fn exact_grid_observations(
        requested: i64, stored: i64, count: usize, slots: &[(i64, bool)],
        occurrence: bool, values: bool, held: bool,
    ) -> (result: Presentation)
        ensures
            (result == Presentation::Project) <==>
                current(requested, stored, count, slots@) && occurrence && values && !held,
            (result == Presentation::CountQuarantine) <==>
                current(requested, stored, count, slots@) && occurrence && values && held,
            (result == Presentation::Withhold) <==>
                current(requested, stored, count, slots@) && occurrence && !values && !held,
            (result == Presentation::Omit) <==>
                !current(requested, stored, count, slots@) || !occurrence || (!values && held),
    {
        let evidence = read_all(requested, stored, count, slots);
        let result = decide(grant(occurrence, values), evidence, held);
        proof {
            complete_read_iff_exact_revision_and_count(requested, count as int, slots@);
            observable_cases(occurrence, values, evidence, held, result);
        }
        result
    }
}
