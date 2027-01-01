#![cfg_attr(verus_keep_ghost, feature(proc_macro_hygiene))]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) enum Act {
    TurnedAway,
    Began,
    Arrived { asks_upgrade: bool },
    Answered { status: u16, last: bool },
    Upgraded,
    Forwarded { midway: bool },
    Framed { opcode: u8 },
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
enum Place {
    New,
    Waiting,
    Began,
    Owing { asks_upgrade: bool },
    Live { forwards: bool },
    Midway,
    Over,
}

#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Phase {
    place: Place,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn forwarded_before(acts: Seq<Act>, at: int) -> bool {
        exists|earlier: int| 0 <= earlier < at && #[trigger] acts[earlier] is Forwarded
    }

    pub(crate) closed spec fn may_frame_after(act: Act) -> bool {
        match act {
            Act::Upgraded => true,
            Act::Forwarded { midway } => !midway,
            Act::Framed { opcode } => opcode != 8,
            _ => false,
        }
    }

    pub(crate) closed spec fn fits(acts: Seq<Act>, at: int) -> bool {
        match acts[at] {
            Act::TurnedAway => at == 0,
            Act::Began => at == 0 || acts[at - 1] matches Act::Answered { last: false, .. },
            Act::Arrived { .. } => at > 0 && acts[at - 1] is Began,
            Act::Answered { status, last } => at > 0 && 200 <= status
                && (acts[at - 1] is Arrived || (last && acts[at - 1] is Began)),
            Act::Upgraded => at > 0 && acts[at - 1] == (Act::Arrived { asks_upgrade: true }),
            Act::Forwarded { .. } => at > 0
                && (may_frame_after(acts[at - 1]) || acts[at - 1] is Forwarded),
            Act::Framed { opcode } => at > 0 && may_frame_after(acts[at - 1])
                && (opcode >= 8 || !forwarded_before(acts, at)),
        }
    }

    pub(crate) closed spec fn orderly(acts: Seq<Act>) -> bool {
        forall|at: int| 0 <= at < acts.len() ==> #[trigger] fits(acts, at)
    }

    impl Phase {
        pub(crate) closed spec fn follows(self, acts: Seq<Act>) -> bool {
            if acts.len() == 0 {
                self.place is New
            } else {
                match acts.last() {
                    Act::TurnedAway => self.place is Over,
                    Act::Began => self.place is Began,
                    Act::Arrived { asks_upgrade } => self.place == (Place::Owing { asks_upgrade }),
                    Act::Answered { last, .. } => if last {
                        self.place is Over
                    } else {
                        self.place is Waiting
                    },
                    Act::Forwarded { midway: true } => self.place is Midway,
                    Act::Framed { opcode: 8 } => self.place is Over,
                    Act::Upgraded | Act::Forwarded { .. } | Act::Framed { .. } => self.place
                        == (Place::Live { forwards: forwarded_before(acts, acts.len() as int) }),
                }
            }
        }
    }

    proof fn one_more(acts: Seq<Act>, act: Act)
        ensures
            orderly(acts.push(act)) <==> orderly(acts) && fits(acts.push(act), acts.len() as int),
            forwarded_before(acts.push(act), acts.len() as int + 1)
                <==> forwarded_before(acts, acts.len() as int) || act is Forwarded,
            forwarded_before(acts.push(act), acts.len() as int)
                <==> forwarded_before(acts, acts.len() as int),
            acts.push(act).len() == acts.len() + 1,
            acts.push(act)[acts.len() as int] == act,
            acts.push(act).last() == act,
            acts.len() > 0 ==> acts.push(act)[acts.len() - 1] == acts.last(),
    {
        let more = acts.push(act);
        assert forall|at: int| 0 <= at < acts.len() implies fits(more, at) == fits(acts, at) by {
            assert(forall|earlier: int| 0 <= earlier < at ==> more[earlier] == acts[earlier]);
            assert(forwarded_before(more, at) == forwarded_before(acts, at)) by {
                if forwarded_before(more, at) {
                    let earlier = choose|earlier: int| 0 <= earlier < at && more[earlier] is Forwarded;
                    assert(acts[earlier] is Forwarded);
                }
                if forwarded_before(acts, at) {
                    let earlier = choose|earlier: int| 0 <= earlier < at && acts[earlier] is Forwarded;
                    assert(more[earlier] is Forwarded);
                }
            }
        }
        let end = acts.len() as int;
        if orderly(more) {
            assert forall|at: int| 0 <= at < acts.len() implies fits(acts, at) by {
                assert(fits(more, at));
            }
            assert(fits(more, end));
        }
        if orderly(acts) && fits(more, end) {
            assert forall|at: int| 0 <= at < more.len() implies fits(more, at) by {
                if at < end {
                    assert(fits(acts, at));
                }
            }
        }
        if forwarded_before(acts, end) {
            let earlier = choose|earlier: int| 0 <= earlier < end && acts[earlier] is Forwarded;
            assert(more[earlier] is Forwarded);
        }
        if act is Forwarded {
            assert(more[end] is Forwarded);
        }
        if forwarded_before(more, end) {
            let earlier = choose|earlier: int| 0 <= earlier < end && more[earlier] is Forwarded;
            assert(acts[earlier] is Forwarded);
        }
        if forwarded_before(more, end + 1) {
            let earlier = choose|earlier: int| 0 <= earlier < end + 1 && more[earlier] is Forwarded;
            if earlier < end {
                assert(acts[earlier] is Forwarded);
            }
        }
    }

    proof fn every_answer_has_its_own_request(acts: Seq<Act>, first: int, second: int)
        requires
            orderly(acts),
            0 <= first < second < acts.len(),
            acts[first] is Answered,
            acts[second] is Answered || acts[second] is Upgraded,
        ensures
            exists|between: int| first < between < second && #[trigger] acts[between] is Began,
    {
        assert(fits(acts, second));
        if acts[second - 1] is Began {
            assert(first < second - 1);
        } else {
            assert(acts[second - 1] is Arrived);
            assert(fits(acts, second - 1));
            assert(acts[second - 2] is Began);
            assert(first < second - 2);
        }
    }

    proof fn nothing_follows_the_end(acts: Seq<Act>, end: int)
        requires
            orderly(acts),
            0 <= end < acts.len(),
            acts[end] is TurnedAway || acts[end] == (Act::Framed { opcode: 8 })
                || acts[end] matches Act::Answered { last: true, .. },
        ensures
            end == acts.len() - 1,
    {
        if end + 1 < acts.len() {
            assert(fits(acts, end + 1));
        }
    }

    proof fn only_frames_follow_an_upgrade(acts: Seq<Act>, begins: int, later: int)
        requires
            orderly(acts),
            0 <= begins < later < acts.len(),
            acts[begins] is Upgraded || acts[begins] is Forwarded || acts[begins] is Framed,
        ensures
            acts[later] is Forwarded || acts[later] is Framed,
        decreases later,
    {
        if begins < later - 1 {
            only_frames_follow_an_upgrade(acts, begins, later - 1);
        }
        assert(fits(acts, later));
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    orderly(Seq::empty()),
    r.follows(Seq::empty()),
))]
pub(crate) const fn opened() -> Phase {
    Phase { place: Place::New }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    orderly(seq![Act::Began, Act::Arrived { asks_upgrade: true }, Act::Upgraded]),
    r.follows(seq![Act::Began, Act::Arrived { asks_upgrade: true }, Act::Upgraded]),
))]
pub(crate) const fn upgraded() -> Phase {
    Phase {
        place: Place::Live { forwards: false },
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    forall|acts: Seq<Act>| orderly(acts) && #[trigger] phase.follows(acts) ==> {
        &&& r is Some <==> orderly(acts.push(act))
        &&& r matches Some(next) ==> next.follows(acts.push(act))
    },
))]
pub(crate) const fn step(phase: Phase, act: Act) -> Option<Phase> {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall|acts: Seq<Act>| orderly(acts) && #[trigger] phase.follows(acts) implies ({
            let more = acts.push(act);
            let end = acts.len() as int;
            &&& orderly(more) <==> fits(more, end)
            &&& forwarded_before(more, end + 1) <==> forwarded_before(acts, end) || act is Forwarded
            &&& forwarded_before(more, end) <==> forwarded_before(acts, end)
            &&& more.len() == end + 1 && more[end] == act && more.last() == act
            &&& end > 0 ==> more[end - 1] == acts.last()
            &&& forwarded_before(acts, end)
                ==> acts.last() is Forwarded || acts.last() is Framed
        }) by {
            one_more(acts, act);
            if forwarded_before(acts, acts.len() as int) {
                let begins = choose|begins: int| 0 <= begins < acts.len() && acts[begins] is Forwarded;
                if begins < acts.len() - 1 {
                    only_frames_follow_an_upgrade(acts, begins, acts.len() - 1);
                }
            }
        }
    }
    let place = match (phase.place, act) {
        (Place::New, Act::TurnedAway) | (Place::Live { .. }, Act::Framed { opcode: 8 }) => {
            Place::Over
        }
        (Place::New | Place::Waiting, Act::Began) => Place::Began,
        (Place::Began, Act::Arrived { asks_upgrade }) => Place::Owing { asks_upgrade },
        (Place::Began, Act::Answered { status, last: true }) if status >= 200 => Place::Over,
        (Place::Owing { .. }, Act::Answered { status, last }) if status >= 200 => {
            if last {
                Place::Over
            } else {
                Place::Waiting
            }
        }
        (Place::Owing { asks_upgrade: true }, Act::Upgraded) => Place::Live { forwards: false },
        (Place::Live { .. } | Place::Midway, Act::Forwarded { midway }) => {
            if midway {
                Place::Midway
            } else {
                Place::Live { forwards: true }
            }
        }
        (Place::Live { forwards }, Act::Framed { opcode }) if opcode > 8 || !forwards => {
            Place::Live { forwards }
        }
        _ => return None,
    };
    Some(Phase { place })
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    forall|acts: Seq<Act>| orderly(acts) && #[trigger] phase.follows(acts)
        ==> r == orderly(acts.push(Act::Framed { opcode: 8 })),
))]
pub(crate) const fn between_frames(phase: &Phase) -> bool {
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall|acts: Seq<Act>| #[trigger] phase.follows(acts) implies
            (orderly(acts.push(Act::Framed { opcode: 8 })) <==> orderly(acts)
                && fits(acts.push(Act::Framed { opcode: 8 }), acts.len() as int)) by {
            one_more(acts, Act::Framed { opcode: 8 });
        }
    }
    matches!(phase.place, Place::Live { .. })
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    forall|acts: Seq<Act>| orderly(acts) && acts.len() > 0
        && acts.last() == (Act::Arrived { asks_upgrade })
        ==> r == orderly(#[trigger] acts.push(reply)),
))]
pub(crate) const fn suits(asks_upgrade: bool, reply: Act) -> bool {
    let owing = Phase {
        place: Place::Owing { asks_upgrade },
    };
    #[cfg(verus_keep_ghost)]
    proof! {
        assert forall|acts: Seq<Act>| acts.len() > 0
            && #[trigger] acts.last() == (Act::Arrived { asks_upgrade }) implies owing.follows(acts) by {}
    }
    step(owing, reply).is_some()
}
