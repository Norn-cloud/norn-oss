#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-cell/src/marking_evidence.rs"]
mod marking_evidence;
#[path = "../../crates/norn-api/src/privacy/row_visibility.rs"]
pub(crate) mod row_visibility;

use self::marking_evidence::{
    Slot, Snapshot, complete_read, complete_read_iff_exact_revision_and_count, occupied, read_head,
    same_revision,
};
use self::row_visibility::{
    Disclosure, Grant, compose, composition_is_complete, disclose, grant, release_cases,
};
use vstd::prelude::*;

verus! {
    pub(crate) closed spec fn current(requested: i64, stored: i64, count: usize, slots: Seq<Slot>) -> bool {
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
    pub(crate) fn exact_grid_observations<I, V, M>(
        requested: i64, stored: i64, count: usize, slots: &[(i64, bool)],
        row_population: bool, row_values: bool, source_population: bool, source_values: bool,
        occurrence: bool, held: bool, identity: I, value: V, markings: M,
    ) -> (result: Option<Disclosure<I, V, M>>)
        ensures result ==
            if !current(requested, stored, count, slots@) || !occurrence || !row_population
                || !source_population || (!(row_values && source_values) && held) {
                None
            } else if held {
                Some(Disclosure::Quarantined)
            } else if !(row_values && source_values) {
                Some(Disclosure::Withheld(identity))
            } else {
                Some(Disclosure::Projected(identity, value, markings))
            },
    {
        proof {
            composition_is_complete(row_population, row_values, source_population, source_values);
        }
        let row = grant(row_population, row_values);
        let source = grant(source_population, source_values);
        let values = match compose(row, source) {
            Grant::Hidden => return None,
            Grant::Population => false,
            Grant::Values => true,
        };
        let evidence = read_all(requested, stored, count, slots);
        proof {
            complete_read_iff_exact_revision_and_count(requested, count as int, slots@);
            release_cases(occurrence, values, evidence, held, identity, value, markings);
        }
        disclose(grant(occurrence, values), held, identity, value,
            if evidence { Some(markings) } else { None })
    }
}
