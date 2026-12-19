#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[path = "../../crates/norn-cell/src/marking_evidence.rs"]
pub(crate) mod marking_evidence;
#[path = "../../crates/norn-api/src/privacy/row_visibility.rs"]
pub(crate) mod row_visibility;

use self::marking_evidence::{
    EvidenceKey, Slot, Snapshot, complete_read, complete_read_iff_exact_revision_and_count,
    exact_fact, occupied, read_head, same_live_record, same_revision,
};
use self::row_visibility::{
    Disclosure, Grant, compose, composition_is_complete, disclose, grant, release_cases,
};
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct RowBinding<'a> {
    pub(crate) requested: EvidenceKey<'a>,
    pub(crate) fact: EvidenceKey<'a>,
    pub(crate) marked: EvidenceKey<'a>,
    pub(crate) live: EvidenceKey<'a>,
    pub(crate) scope: &'a str,
    pub(crate) stored_scope: &'a str,
}

verus! {
    pub(crate) type PublicIdentity<'a> = (&'a str, &'a str, &'a str);

    pub(crate) closed spec fn current(binding: RowBinding, count: usize, slots: Seq<Slot>) -> bool {
        exact_fact(binding.requested, binding.fact)
            && exact_fact(binding.requested, binding.marked)
            && exact_fact(binding.requested, binding.live)
            && binding.scope@ == binding.stored_scope@
            && same_revision(binding.requested.version, slots)
            && occupied(slots) == count
    }

    #[verifier::verify]
    fn read_all(binding: &RowBinding, count: usize, slots: &[(i64, bool)]) -> (ok: bool)
        ensures ok == (exact_fact(binding.requested, binding.fact)
            && exact_fact(binding.requested, binding.marked)
            && exact_fact(binding.requested, binding.live)
            && binding.scope@ == binding.stored_scope@
            && complete_read(binding.requested.version, count as int, slots@)),
    {
        if !same_live_record(binding.requested, binding.live, binding.scope, binding.stored_scope) {
            return false;
        }
        let snapshot = match Snapshot::bind_snapshot(binding.requested, binding.fact, binding.marked, count) {
            None => return false,
            Some(s) => s,
        };
        consume_slots(snapshot, slots)
    }

    #[verifier::verify]
    fn consume_slots(initial: Snapshot, slots: &[(i64, bool)]) -> (ok: bool)
        ensures ok == complete_read(initial.revision(), initial.slots_left(), slots@),
    {
        let ghost requested = initial.revision();
        let ghost count = initial.slots_left();
        let mut snapshot = initial;
        let mut i: usize = 0;
        assert(slots@.subrange(0, slots@.len() as int) =~= slots@);
        while i < slots.len()
            invariant
                i <= slots.len(),
                requested == initial.revision(),
                count == initial.slots_left(),
                snapshot.revision() == requested,
                complete_read(requested, count, slots@) ==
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
    pub(crate) fn exact_grid_observations<'a, V, M>(
        binding: &RowBinding<'a>, count: usize, slots: &[(i64, bool)],
        row_population: bool, row_values: bool, source_population: bool, source_values: bool,
        occurrence: bool, held: bool, value: V, markings: M,
    ) -> (result: Option<Disclosure<PublicIdentity<'a>, V, M>>)
        ensures result ==
            if !current(*binding, count, slots@) || !occurrence || !row_population
                || !source_population || (!(row_values && source_values) && held) {
                None
            } else if held {
                Some(Disclosure::Quarantined)
            } else if !(row_values && source_values) {
                Some(Disclosure::Withheld((binding.requested.object_type, binding.requested.id, binding.scope)))
            } else {
                Some(Disclosure::Projected((binding.requested.object_type, binding.requested.id, binding.scope), value, markings))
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
        let identity = (binding.requested.object_type, binding.requested.id, binding.scope);
        let evidence = read_all(binding, count, slots);
        proof {
            complete_read_iff_exact_revision_and_count(binding.requested.version, count as int, slots@);
            release_cases(occurrence, values, evidence, held, identity, value, markings);
        }
        disclose(grant(occurrence, values), held, identity, value,
            if evidence { Some(markings) } else { None })
    }
}
