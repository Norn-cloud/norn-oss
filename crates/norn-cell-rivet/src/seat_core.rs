#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Kind {
    Main,
    Fork,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Paper {
    Missing,
    Foreign,
    Own(Kind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Pin {
    Absent,
    Named,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Lineage {
    Origin,
    Source,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Facts {
    pub(crate) key: Option<Kind>,
    pub(crate) paper: Paper,
    pub(crate) pin: Pin,
    pub(crate) lineage: Lineage,
    pub(crate) quarantined: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Seat {
    Main,
    Preview,
    Uncertified,
    Refused,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn copied(from: Facts, to: Facts) -> bool {
        &&& to.paper == (if from.paper is Missing { Paper::Missing } else { Paper::Foreign })
        &&& from.quarantined ==> to.quarantined
        &&& from.pin is Absent || !(to.pin is Absent)
    }

    pub(crate) closed spec fn acts(facts: Facts) -> bool { seat_spec(facts) is Main }

    pub(crate) closed spec fn seat_spec(facts: Facts) -> Seat {
        if facts.quarantined { Seat::Refused } else {
            match (facts.key, facts.paper, facts.pin, facts.lineage) {
                (Some(Kind::Main), Paper::Own(Kind::Main), Pin::Absent, Lineage::Origin) => Seat::Main,
                (Some(Kind::Main), Paper::Missing, Pin::Absent, Lineage::Origin) => Seat::Uncertified,
                (Some(Kind::Fork), Paper::Own(Kind::Fork), Pin::Named, Lineage::Source) => Seat::Preview,
                _ => Seat::Refused,
            }
        }
    }

    pub(crate) closed spec fn effects(wakes: Seq<Facts>) -> nat
        decreases wakes.len()
    {
        if wakes.len() == 0 { 0 } else {
            effects(wakes.drop_last()) + (if acts(wakes.last()) { 1nat } else { 0nat })
        }
    }

    proof fn a_copy_never_acts(from: Facts, to: Facts)
        requires copied(from, to),
        ensures !acts(to), !(seat_spec(to) is Preview),
    {}

    proof fn a_forked_store_has_no_effects(wakes: Seq<Facts>)
        requires forall|i: int| 0 <= i < wakes.len() ==>
            (#[trigger] wakes[i]).pin !is Absent || wakes[i].lineage !is Origin
                || !(wakes[i].paper is Own),
        ensures effects(wakes) == 0,
        decreases wakes.len()
    {
        if wakes.len() > 0 {
            let rest = wakes.drop_last();
            assert forall|i: int| 0 <= i < rest.len() implies
                (#[trigger] rest[i]).pin !is Absent || rest[i].lineage !is Origin
                    || !(rest[i].paper is Own) by { assert(rest[i] == wakes[i]); }
            a_forked_store_has_no_effects(rest);
            assert(wakes.last() == wakes[wakes.len() - 1]);
        }
    }

    proof fn a_home_store_acts(facts: Facts)
        requires
            facts.key == Some(Kind::Main), facts.paper == Paper::Own(Kind::Main),
            facts.pin is Absent, facts.lineage is Origin, !facts.quarantined,
        ensures acts(facts), effects(seq![facts]) == 1,
    {
        reveal_with_fuel(effects, 2);
        assert(seq![facts].drop_last() =~= Seq::<Facts>::empty());
    }
}

#[must_use]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == seat_spec(facts)))]
pub(crate) const fn seat(facts: Facts) -> Seat {
    if facts.quarantined {
        return Seat::Refused;
    }
    match (facts.key, facts.paper, facts.pin, facts.lineage) {
        (Some(Kind::Main), Paper::Own(Kind::Main), Pin::Absent, Lineage::Origin) => Seat::Main,
        (Some(Kind::Main), Paper::Missing, Pin::Absent, Lineage::Origin) => Seat::Uncertified,
        (Some(Kind::Fork), Paper::Own(Kind::Fork), Pin::Named, Lineage::Source) => Seat::Preview,
        _ => Seat::Refused,
    }
}
