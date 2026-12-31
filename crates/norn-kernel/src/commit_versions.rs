#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

pub(crate) type Conflict<K> = (K, u64, u64);

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn observation<K, E>(
        key: K, expected: u64, observed: Result<u64, E>, result: Result<Option<(K, u64, u64)>, E>,
    ) -> bool {
        match observed {
            Err(error) => result == Err(error),
            Ok(current) => if current == expected {
                result == Ok(None)
            } else {
                result == Ok(Some((key, expected, current)))
            },
        }
    }

    #[verifier::verify]
    proof fn cas_safe<K, E>(key: K, expected: u64, observed: Result<u64, E>)
        ensures observation(key, expected, observed, Ok(None)) <==> observed == Ok(expected),
    {
        match observed {
            Err(_) => {},
            Ok(_) => {},
        }
    }

    pub struct Slot<R> {
        pub version: u64,
        pub live: Option<R>,
        pub open: Map<int, u64>,
        pub published: Seq<R>,
    }

    pub enum Move<R> {
        Resolve(int),
        Publish(int, R),
        Delete,
    }

    pub open spec fn fresh_slot<R>() -> Slot<R> {
        Slot { version: 0, live: None, open: Map::empty(), published: Seq::empty() }
    }

    pub open spec fn resolves_fresh<R>(slot: Slot<R>) -> bool {
        slot.version == 0 && slot.live.is_none()
    }

    pub open spec fn next<R>(slot: Slot<R>, step: Move<R>) -> Slot<R> {
        match step {
            Move::Resolve(attempt) => if resolves_fresh(slot) {
                Slot { open: slot.open.insert(attempt, slot.version), ..slot }
            } else {
                Slot { open: slot.open.remove(attempt), ..slot }
            },
            Move::Publish(attempt, record) => if slot.open.dom().contains(attempt)
                && slot.version < u64::MAX
                && observation((), slot.open[attempt], Ok::<u64, ()>(slot.version), Ok(None))
            {
                Slot {
                    version: (slot.version + 1) as u64,
                    live: Some(record),
                    open: slot.open.remove(attempt),
                    published: slot.published.push(record),
                }
            } else {
                slot
            },
            Move::Delete => if slot.live.is_some() && slot.version < u64::MAX {
                Slot { version: (slot.version + 1) as u64, live: None, ..slot }
            } else {
                slot
            },
        }
    }

    pub open spec fn run<R>(slot: Slot<R>, steps: Seq<Move<R>>) -> Slot<R>
        decreases steps.len(),
    {
        if steps.len() == 0 {
            slot
        } else {
            next(run(slot, steps.drop_last()), steps.last())
        }
    }

    pub open spec fn sound<R>(slot: Slot<R>) -> bool {
        &&& (slot.version == 0 <==> slot.published.len() == 0)
        &&& (slot.version == 0 ==> slot.live.is_none())
        &&& slot.published.len() <= 1
        &&& forall |attempt: int| #[trigger] slot.open.dom().contains(attempt)
            ==> slot.open[attempt] == 0
    }

    #[verifier::verify]
    proof fn a_step_keeps_the_slot_sound<R>(slot: Slot<R>, step: Move<R>)
        requires sound(slot),
        ensures
            sound(next(slot, step)),
            slot.published.len() == 1 ==> next(slot, step).published == slot.published,
    {}

    #[verifier::verify]
    proof fn a_slot_publishes_at_most_once<R>(steps: Seq<Move<R>>)
        ensures
            sound(run(fresh_slot::<R>(), steps)),
            run(fresh_slot::<R>(), steps).published.len() <= 1,
        decreases steps.len(),
    {
        if steps.len() > 0 {
            a_slot_publishes_at_most_once(steps.drop_last());
            a_step_keeps_the_slot_sound(run(fresh_slot::<R>(), steps.drop_last()), steps.last());
        }
    }

    #[verifier::verify]
    proof fn the_first_publication_is_never_replaced<R>(steps: Seq<Move<R>>, later: Seq<Move<R>>)
        requires run(fresh_slot::<R>(), steps).published.len() == 1,
        ensures run(run(fresh_slot::<R>(), steps), later).published
            == run(fresh_slot::<R>(), steps).published,
            sound(run(run(fresh_slot::<R>(), steps), later)),
        decreases later.len(),
    {
        a_slot_publishes_at_most_once(steps);
        if later.len() > 0 {
            the_first_publication_is_never_replaced(steps, later.drop_last());
            a_step_keeps_the_slot_sound(
                run(run(fresh_slot::<R>(), steps), later.drop_last()), later.last());
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    observation(key, expected, observed, r),
))]
pub(crate) fn compare_version<K, E>(
    key: K,
    expected: u64,
    observed: Result<u64, E>,
) -> Result<Option<Conflict<K>>, E> {
    match observed {
        Err(error) => Err(error),
        Ok(current) if current != expected => Ok(Some((key, expected, current))),
        Ok(_) => Ok(None),
    }
}
