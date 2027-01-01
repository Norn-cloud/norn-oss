#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub enum End {
    WithLeeway,
    AtExpiry,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Window {
    issued: u64,
    from: u64,
    until: u64,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct KeyPin {
    pub(crate) high: u128,
    pub(crate) low: u128,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct Signed {
    window: Window,
    pin: KeyPin,
}

#[derive(Clone, Copy)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub(crate) struct CurrentKey {
    pub(crate) pin: KeyPin,
    pub(crate) age_ms: u64,
}

#[cfg(verus_keep_ghost)]
verus! {
    pub(crate) closed spec fn fresh(exp: u64, iat: u64, nbf: Option<u64>, now: u64) -> bool {
        &&& (now as int) < exp + 30
        &&& now < u64::MAX
        &&& iat - 30 <= now
        &&& (nbf matches Some(start) ==> start - 30 <= now)
        &&& exp - iat <= 300
    }

    pub(crate) closed spec fn usable(exp: u64, iat: u64, nbf: Option<u64>, end: End, now: u64) -> bool {
        fresh(exp, iat, nbf, now) && (end is AtExpiry ==> now < exp)
    }

    pub(crate) closed spec fn ended(issued: u64, epoch: u64) -> bool {
        issued <= epoch
    }

    impl Window {
        pub(crate) closed spec fn admits(self, now: u64) -> bool {
            self.from <= now < self.until
        }

        pub(crate) closed spec fn issued_spec(self) -> u64 {
            self.issued
        }
    }

    impl Signed {
        pub(crate) closed spec fn window_spec(self) -> Window {
            self.window
        }

        pub(crate) closed spec fn pinned(self) -> KeyPin {
            self.pin
        }
    }

    pub(crate) closed spec fn key_current(pinned: KeyPin, current: Option<CurrentKey>) -> bool {
        current matches Some(key) && key.age_ms < 300_000 && key.pin == pinned
    }

    proof fn an_ended_sign_in_never_returns(exp: u64, iat: u64, nbf: Option<u64>, end: End, earlier: u64, later: u64)
        requires
            usable(exp, iat, nbf, end, earlier),
            earlier <= later,
            !usable(exp, iat, nbf, end, later),
        ensures
            forall|after: u64| later <= after ==> !usable(exp, iat, nbf, end, after),
    {}
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r is None <==> exp - iat > 300,
    r matches Some(window) ==> forall|now: u64| #[trigger] window.admits(now) == usable(exp, iat, nbf, end, now),
    r matches Some(window) ==> window.issued_spec() == iat,
))]
pub(crate) const fn window(exp: u64, iat: u64, nbf: Option<u64>, end: End) -> Option<Window> {
    if exp.saturating_sub(iat) > 300 {
        return None;
    }
    let start = match nbf {
        Some(nbf) if nbf > iat => nbf,
        Some(_) | None => iat,
    };
    let until = match end {
        End::WithLeeway => exp.saturating_add(30),
        End::AtExpiry => exp,
    };
    Some(Window {
        issued: iat,
        from: start.saturating_sub(30),
        until,
    })
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    forall|now: u64, later: u64|
        #[trigger] signed.window_spec().admits(now) && now <= later
            ==> (#[trigger] signed.window_spec().admits(later) <==> later < r),
))]
pub(crate) const fn ends_at(signed: &Signed) -> u64 {
    signed.window.until
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == signed.window_spec().issued_spec(),))]
pub(crate) const fn issued_at(signed: &Signed) -> u64 {
    signed.window.issued
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    forall|exp: u64, iat: u64, nbf: Option<u64>, end: End, used: u64|
        #[trigger] usable(exp, iat, nbf, end, used) && used <= at ==> ended(iat, r),
    forall|issued: u64| #[trigger] ended(issued, previous) ==> ended(issued, r),
    forall|issued: u64| #[trigger] ended(issued, r)
        ==> ended(issued, previous) || issued <= at + 30,
))]
pub(crate) const fn ended_by(at: u64, previous: u64) -> u64 {
    let ended = at.saturating_add(30);
    if previous > ended { previous } else { ended }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == !ended(issued, epoch),))]
pub(crate) const fn outlives(issued: u64, epoch: u64) -> bool {
    issued > epoch
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == window.admits(now),))]
const fn holds(window: Window, now: u64) -> bool {
    window.from <= now && now < window.until
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    !window.admits(now) ==> r is None,
    window.admits(now) ==> r is Some,
    r matches Some(signed) ==> signed.window_spec() == window && signed.pinned() == pin,
))]
pub(crate) const fn sign(window: Window, now: u64, pin: KeyPin) -> Option<Signed> {
    if holds(window, now) {
        Some(Signed { window, pin })
    } else {
        None
    }
}

#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
    r == (signed.window_spec().admits(now) && key_current(signed.pinned(), current)),
))]
pub(crate) const fn stands(signed: &Signed, now: u64, current: Option<CurrentKey>) -> bool {
    match current {
        Some(key) => {
            holds(signed.window, now)
                && key.age_ms < 300_000
                && key.pin.high == signed.pin.high
                && key.pin.low == signed.pin.low
        }
        None => false,
    }
}
