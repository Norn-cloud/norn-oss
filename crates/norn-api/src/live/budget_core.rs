#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
struct Slot {
    bytes: usize,
    turn: u64,
    taken: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Ticket {
    place: usize,
    turn: u64,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Ledger {
    slots: Vec<Slot>,
    free: Vec<usize>,
    used: usize,
}

#[cfg(verus_keep_ghost)]
verus! {
    spec fn weight(slot: Slot) -> int {
        if slot.taken { slot.bytes as int } else { 0 }
    }

    spec fn total(slots: Seq<Slot>) -> int
        decreases slots.len(),
    {
        if slots.len() == 0 { 0 } else { total(slots.drop_last()) + weight(slots.last()) }
    }

    proof fn a_spent_ticket_weighs_nothing(ledger: Ledger, ticket: Ticket)
        requires ledger.adds_up(), ledger.spent(ticket),
        ensures ledger.weighs(ticket) is None,
    {}

    proof fn another_slot(slots: Seq<Slot>, slot: Slot)
        ensures total(slots.push(slot)) == total(slots) + weight(slot),
    {
        assert(slots.push(slot).drop_last() =~= slots);
    }

    proof fn one_slot_changes(slots: Seq<Slot>, place: int, slot: Slot)
        requires 0 <= place < slots.len(),
        ensures
            total(slots.update(place, slot)) == total(slots) - weight(slots[place]) + weight(slot),
            weight(slots[place]) <= total(slots),
        decreases slots.len(),
    {
        let changed = slots.update(place, slot);
        no_total_is_negative(slots.drop_last());
        if place == slots.len() - 1 {
            assert(changed.drop_last() =~= slots.drop_last());
        } else {
            one_slot_changes(slots.drop_last(), place, slot);
            assert(changed.drop_last() =~= slots.drop_last().update(place, slot));
        }
    }

    proof fn no_total_is_negative(slots: Seq<Slot>)
        ensures 0 <= total(slots),
        decreases slots.len(),
    {
        if slots.len() > 0 {
            no_total_is_negative(slots.drop_last());
        }
    }

    impl Ledger {
        pub(crate) closed spec fn weighs(self, ticket: Ticket) -> Option<usize> {
            if ticket.place < self.slots@.len() && self.slots@[ticket.place as int].taken
                && self.slots@[ticket.place as int].turn == ticket.turn
            {
                Some(self.slots@[ticket.place as int].bytes)
            } else {
                None
            }
        }

        pub(crate) closed spec fn spent(self, ticket: Ticket) -> bool {
            &&& ticket.place < self.slots@.len()
            &&& {
                let slot = self.slots@[ticket.place as int];
                ||| ticket.turn < slot.turn
                ||| ticket.turn == slot.turn && !slot.taken && !self.free@.contains(ticket.place)
            }
        }

        pub(crate) closed spec fn sum(self) -> int {
            total(self.slots@)
        }

        pub(crate) closed spec fn said(self) -> usize {
            self.used
        }

        pub(crate) closed spec fn adds_up(self) -> bool {
            &&& self.used == total(self.slots@)
            &&& forall|at: int| 0 <= at < self.free@.len() ==> {
                &&& #[trigger] self.free@[at] < self.slots@.len()
                &&& !self.slots@[self.free@[at] as int].taken
            }
            &&& forall|a: int, b: int| 0 <= a < b < self.free@.len()
                ==> #[trigger] self.free@[a] != #[trigger] self.free@[b]
        }
    }
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
impl Ledger {
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r.adds_up(),
        r.said() == 0,
        forall|ticket: Ticket| #[trigger] r.weighs(ticket) is None,
    ))]
    pub(crate) const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
            used: 0,
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r == self.said(),
        self.adds_up() ==> r == self.sum(),
    ))]
    pub(crate) const fn used(&self) -> usize {
        self.used
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r == self.weighs(ticket),
    ))]
    pub(crate) fn weighed(&self, ticket: Ticket) -> Option<usize> {
        let slot = self.slots.get(ticket.place)?;
        if slot.taken && slot.turn == ticket.turn {
            Some(slot.bytes)
        } else {
            None
        }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => requires
        old(self).adds_up(),
    ensures
        final(self).adds_up(),
        forall|gone: Ticket| #[trigger] old(self).spent(gone) ==> final(self).spent(gone),
        match r {
            Some(ticket) => old(self).weighs(ticket) is None
                && !old(self).spent(ticket)
                && final(self).weighs(ticket) == Some(bytes)
                && final(self).said() == old(self).said() + bytes
                && forall|other: Ticket| other != ticket
                    ==> #[trigger] final(self).weighs(other) == old(self).weighs(other),
            None => old(self).said() + bytes > usize::MAX && *final(self) == *old(self),
        },
    ))]
    pub(crate) fn admit(&mut self, bytes: usize) -> Option<Ticket> {
        let used = self.used.checked_add(bytes)?;
        if let Some(place) = self.free.pop() {
            let free = self.slots.get_mut(place);
            if let Some(slot) = free {
                let turn = slot.turn;
                let taken = Slot {
                    bytes,
                    turn,
                    taken: true,
                };
                #[cfg(verus_keep_ghost)]
                proof! {
                    one_slot_changes(old(self).slots@, place as int, taken);
                }
                *slot = taken;
                self.used = used;
                return Some(Ticket { place, turn });
            }
        }
        let place = self.slots.len();
        let slot = Slot {
            bytes,
            turn: 0,
            taken: true,
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            another_slot(self.slots@, slot);
        }
        self.slots.push(slot);
        self.used = used;
        Some(Ticket { place, turn: 0 })
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => requires
        old(self).adds_up(),
    ensures
        final(self).adds_up(),
        forall|gone: Ticket| #[trigger] old(self).spent(gone) ==> final(self).spent(gone),
        match r {
            Some(before) => old(self).weighs(ticket) == Some(before)
                && final(self).weighs(ticket) == Some(bytes)
                && final(self).said() == old(self).said() - before + bytes
                && forall|other: Ticket| other != ticket
                    ==> #[trigger] final(self).weighs(other) == old(self).weighs(other),
            None => *final(self) == *old(self)
                && (old(self).weighs(ticket) matches Some(before)
                    ==> old(self).said() - before + bytes > usize::MAX),
        },
    ))]
    pub(crate) fn reweigh(&mut self, ticket: Ticket, bytes: usize) -> Option<usize> {
        let held = self.slots.get(ticket.place)?;
        if !held.taken || held.turn != ticket.turn {
            return None;
        }
        let before = held.bytes;
        let changed = Slot {
            bytes,
            turn: ticket.turn,
            taken: true,
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            one_slot_changes(self.slots@, ticket.place as int, changed);
        }
        let used = self.used.checked_sub(before)?.checked_add(bytes)?;
        let slot = self.slots.get_mut(ticket.place)?;
        *slot = changed;
        self.used = used;
        Some(before)
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r => requires
        old(self).adds_up(),
    ensures
        final(self).adds_up(),
        forall|gone: Ticket| #[trigger] old(self).spent(gone) ==> final(self).spent(gone),
        r == old(self).weighs(ticket),
        r is Some ==> final(self).spent(ticket),
        final(self).weighs(ticket) is None,
        final(self).said() == old(self).said() - match r { Some(before) => before as int, None => 0 },
        forall|other: Ticket| other != ticket
            ==> #[trigger] final(self).weighs(other) == old(self).weighs(other),
    ))]
    pub(crate) fn forget(&mut self, ticket: Ticket) -> Option<usize> {
        let held = self.slots.get(ticket.place)?;
        if !held.taken || held.turn != ticket.turn {
            return None;
        }
        let before = held.bytes;
        let next = ticket.turn.checked_add(1);
        let emptied = Slot {
            bytes: 0,
            turn: next.unwrap_or(ticket.turn),
            taken: false,
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            one_slot_changes(self.slots@, ticket.place as int, emptied);
        }
        let used = self.used.checked_sub(before)?;
        let slot = self.slots.get_mut(ticket.place)?;
        *slot = emptied;
        self.used = used;
        if next.is_some() {
            self.free.push(ticket.place);
        }
        Some(before)
    }
}
