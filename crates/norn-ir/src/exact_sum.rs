#![deny(clippy::default_numeric_fallback)]

#[cfg(verus_keep_ghost)]
use vstd::prelude::*;

#[cfg_attr(verus_keep_ghost, verus_verify)]
const MIN_MAGNITUDE: u128 = 0x8000_0000_0000_0000_0000_0000_0000_0000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct U160 {
    hi: u32,
    lo: u128,
}

#[allow(
    clippy::as_conversions,
    clippy::cast_sign_loss,
    clippy::arithmetic_side_effects,
    reason = "MIN has a dedicated unsigned branch; all other absolute values fit in i128"
)]
#[cfg_attr(verus_keep_ghost, verus_spec(r => ensures
        r.value() == positive(term as int) + positive(-(term as int))
    ))]
const fn absolute(term: i128) -> U160 {
    let lo: u128 = if term == i128::MIN {
        MIN_MAGNITUDE
    } else if term < 0 {
        (-term) as u128
    } else {
        term as u128
    };
    U160 { hi: 0, lo }
}

impl U160 {
    #[must_use]
    pub const fn from_u128(lo: u128) -> Self {
        Self { hi: 0, lo }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires self.value() + rhs.value() < radix() * 0x1_0000_0000,
        ensures r.value() == self.value() + rhs.value()
    ))]
    const fn plus(self, rhs: Self) -> Self {
        let lo: u128 = self.lo.wrapping_add(rhs.lo);
        let carry: bool = lo < self.lo;
        let hi: u32 = self
            .hi
            .wrapping_add(rhs.hi)
            .wrapping_add(if carry { 1 } else { 0 });
        Self { hi, lo }
    }

    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures r.is_some() == (self.value() >= rhs.value()),
            r.is_some() ==> r.unwrap().value() == self.value() - rhs.value()
    ))]
    const fn minus(self, rhs: Self) -> Option<Self> {
        let lo: u128 = self.lo.wrapping_sub(rhs.lo);
        let borrow: bool = self.lo < rhs.lo;
        if self.hi < rhs.hi || (self.hi == rhs.hi && borrow) {
            return None;
        }
        let hi: u32 = self
            .hi
            .wrapping_sub(rhs.hi)
            .wrapping_sub(if borrow { 1 } else { 0 });
        Some(Self { hi, lo })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Amount(i128);

impl Amount {
    #[must_use]
    pub const fn new(term: i128) -> Option<Self> {
        if term == i128::MIN {
            None
        } else {
            Some(Self(term))
        }
    }

    #[must_use]
    pub const fn get(self) -> i128 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(verus_keep_ghost, verus_verify)]
pub struct ExactSum {
    pos: U160,
    neg: U160,
    terms: u32,
}

impl ExactSum {
    pub const ZERO: Self = Self::EMPTY;

    #[cfg_attr(verus_keep_ghost, verus_verify)]
    const EMPTY: Self = Self {
        pos: U160 { hi: 0, lo: 0 },
        neg: U160 { hi: 0, lo: 0 },
        terms: 0,
    };

    #[must_use]
    #[allow(
        clippy::should_implement_trait,
        reason = "addition explicitly reports capacity"
    )]
    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires self.bounded(),
        ensures r.is_none() == (self.count() == u32::MAX),
            r.is_some() ==> r.unwrap().count() == self.count() + 1,
            r.is_some() ==> r.unwrap().positives() == self.positives() + positive(term as int),
            r.is_some() ==> r.unwrap().negatives() == self.negatives() + positive(-(term as int)),
            r.is_some() ==> r.unwrap().bounded(),
            forall|xs: Seq<int>| r.is_some() && #[trigger] self.represents(xs)
                ==> r.unwrap().represents(xs.push(term as int))
    ))]
    pub const fn add(mut self, term: i128) -> Option<Self> {
        if self.terms == u32::MAX {
            return None;
        }
        let limb = absolute(term);
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(self.bounded());
            assert(self.pos.value() + self.neg.value() <= self.terms as int * (radix()/2));
            assert(radix()/2 == 170141183460469231731687303715884105728int) by (compute);
            assert(self.pos.value() >= 0 && self.neg.value() >= 0);
            assert(self.pos.value() + self.neg.value() <= (u32::MAX as int) * (radix() / 2));
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall|xs: Seq<int>| #[trigger] self.represents(xs) implies
                subtotal(xs.push(term as int), true) == self.positives() + positive(term as int) &&
                subtotal(xs.push(term as int), false) == self.negatives() + positive(-(term as int)) by {
                append(xs, term as int, true);
                append(xs, term as int, false);
            }
        }
        if term < 0 {
            self.neg = self.neg.plus(limb);
        } else {
            self.pos = self.pos.plus(limb);
        }
        self.terms = self.terms.wrapping_add(1);
        Some(self)
    }

    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires self.bounded(),
        ensures r.is_some() == (self.count() > 0
                && self.positives() >= positive(term as int)
                && self.negatives() >= positive(-(term as int))
                && self.positives() + self.negatives() - positive(term as int) - positive(-(term as int))
                    <= (self.count() - 1) * (radix()/2)),
            r.is_some() ==> r.unwrap().count() == self.count() - 1,
            r.is_some() ==> r.unwrap().positives() == self.positives() - positive(term as int),
            r.is_some() ==> r.unwrap().negatives() == self.negatives() - positive(-(term as int)),
            r.is_some() ==> r.unwrap().net() == self.net() - term as int,
            r.is_some() ==> r.unwrap().bounded(),
            forall|xs: Seq<int>, i: int|
                r.is_some()
                && #[trigger] self.represents(xs)
                && 0 <= i < xs.len()
                && #[trigger] xs[i] == term as int
                ==> r.unwrap().represents(xs.remove(i)),
            forall|xs: Seq<int>, i: int|
                #[trigger] self.represents(xs)
                && valid_terms(xs)
                && 0 <= i < xs.len()
                && #[trigger] xs[i] == term as int
                ==> r.is_some() && r.unwrap().represents(xs.remove(i))
    ))]
    pub const fn retract(mut self, term: i128) -> Option<Self> {
        #[cfg(verus_keep_ghost)]
        proof! {
            assert forall|xs: Seq<int>, i: int|
                #[trigger] self.represents(xs)
                && 0 <= i < xs.len()
                && #[trigger] xs[i] == term as int
            implies
                self.count() > 0
                && self.positives() - positive(term as int) == subtotal(xs.remove(i), true)
                && self.negatives() - positive(-(term as int)) == subtotal(xs.remove(i), false)
                && self.positives() >= positive(term as int)
                && self.negatives() >= positive(-(term as int))
                && (valid_terms(xs) ==>
                    self.positives() + self.negatives() - positive(term as int) - positive(-(term as int))
                        <= (self.count() - 1) * (radix() / 2))
            by {
                remove_subtotal(xs, i, true);
                remove_subtotal(xs, i, false);
                if valid_terms(xs) {
                    let rest = xs.remove(i);
                    assert forall|j: int| 0 <= j < rest.len() implies
                        -(radix() / 2) <= #[trigger] rest[j] < radix() / 2 by {
                        if j < i {
                            assert(rest[j] == xs[j]);
                        } else {
                            assert(rest[j] == xs[j + 1]);
                        }
                    }
                    no_internal_overflow(rest);
                }
            }
        }
        if self.terms == 0 {
            return None;
        }
        #[cfg(verus_keep_ghost)]
        proof! {
            assert(radix()/2 == 170141183460469231731687303715884105728int) by (compute);
            assert(self.positives() + self.negatives() <= u32::MAX as int * (radix()/2));
        }
        let limb = absolute(term);
        if term < 0 {
            match self.neg.minus(limb) {
                Some(rest) => self.neg = rest,
                None => return None,
            }
        } else {
            match self.pos.minus(limb) {
                Some(rest) => self.pos = rest,
                None => return None,
            }
        }
        self.terms = self.terms.wrapping_sub(1);
        let magnitude = self.magnitude();
        let hi: u32 = self.terms >> 1_u32;
        let lo: u128 = if self.terms & 1 == 0 {
            0
        } else {
            MIN_MAGNITUDE
        };
        #[cfg(verus_keep_ghost)]
        proof! {
            let n = self.terms;
            assert((n >> 1u32) == n / 2u32 && (n & 1u32) == n % 2u32) by (bit_vector);
            assert((hi as int)*radix() + lo as int == (n as int)*(radix()/2));
        }
        if magnitude.hi > hi || (magnitude.hi == hi && magnitude.lo > lo) {
            return None;
        }
        Some(self)
    }

    #[must_use]
    #[allow(
        clippy::as_conversions,
        clippy::cast_possible_wrap,
        clippy::arithmetic_side_effects,
        clippy::cast_sign_loss,
        reason = "range checked below"
    )]
    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        ensures r.is_some() == ((i128::MIN as int) <= self.net() <= i128::MAX),
            r.is_some() ==> r.unwrap() as int == self.net(),
            forall|xs: Seq<int>| #[trigger] self.represents(xs) ==> self.net() == sum(xs)
    ))]
    pub const fn total(self) -> Option<i128> {
        let (difference, negative) = match self.pos.minus(self.neg) {
            Some(d) => (d, false),
            None => match self.neg.minus(self.pos) {
                Some(d) => (d, true),
                None => return None,
            },
        };
        if negative && difference.hi == 0 && difference.lo == MIN_MAGNITUDE {
            return Some(i128::MIN);
        }
        if difference.hi != 0 || difference.lo > i128::MAX as u128 {
            return None;
        }
        let value: i128 = difference.lo as i128;
        Some(if negative { -value } else { value })
    }

    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(r =>
        requires self.positives() + self.negatives() < radix() * 0x1_0000_0000,
        ensures r.value() == self.positives() + self.negatives(),
            forall|xs: Seq<int>| #[trigger] self.represents(xs) ==> r.value() == mag(xs)
    ))]
    pub const fn magnitude(self) -> U160 {
        self.pos.plus(self.neg)
    }

    #[must_use]
    #[cfg_attr(verus_keep_ghost, verus_spec(r => ensures r == (self.net() == 0),
        forall|xs: Seq<int>| #[trigger] self.represents(xs) ==> r == (sum(xs) == 0)))]
    pub const fn is_zero(self) -> bool {
        #[cfg(verus_keep_ghost)]
        proof! {
            if self.pos.hi < self.neg.hi { assert(self.pos.value() < self.neg.value()); }
            if self.pos.hi > self.neg.hi { assert(self.pos.value() > self.neg.value()); }
        }
        self.pos.hi == self.neg.hi && self.pos.lo == self.neg.lo
    }
}

#[cfg(verus_keep_ghost)]
verus! {
    pub open spec fn radix() -> int { 340282366920938463463374607431768211456int }
    pub open spec fn positive(x: int) -> int { if x > 0 { x } else { 0 } }
    impl U160 {
        pub closed spec fn value(self) -> int { self.hi as int * radix() + self.lo as int }
    }
    impl ExactSum {
        pub closed spec fn bounded(self) -> bool {
            self.pos.value() + self.neg.value() <= self.terms as int * (radix() / 2)
        }
        pub closed spec fn net(self) -> int { self.pos.value() - self.neg.value() }
        pub closed spec fn count(self) -> int { self.terms as int }
        pub closed spec fn positives(self) -> int { self.pos.value() }
        pub closed spec fn negatives(self) -> int { self.neg.value() }
        pub closed spec fn represents(self, xs: Seq<int>) -> bool {
            self.terms == xs.len() && self.pos.value() == subtotal(xs, true)
                && self.neg.value() == subtotal(xs, false)
        }
    }
    spec fn subtotal(xs: Seq<int>, pos: bool) -> int {
        xs.fold_left(0int, |s: int, x: int| s + positive(if pos { x } else { -x }))
    }
    pub closed spec fn sum(xs: Seq<int>) -> int { subtotal(xs, true) - subtotal(xs, false) }
    pub closed spec fn mag(xs: Seq<int>) -> int { subtotal(xs, true) + subtotal(xs, false) }
    pub open spec fn valid_terms(xs: Seq<int>) -> bool {
        forall|j: int| 0 <= j < xs.len() ==> -(radix() / 2) <= #[trigger] xs[j] < radix() / 2
    }

    proof fn empty_represents_empty() ensures ExactSum::EMPTY.represents(Seq::empty()), ExactSum::EMPTY.bounded() {}

    proof fn append(xs: Seq<int>, t: int, pos: bool)
        ensures subtotal(xs.push(t), pos) == subtotal(xs, pos) + positive(if pos { t } else { -t }),
    {
        assert(xs.push(t).drop_last() =~= xs);
    }

    proof fn subtotal_nonneg(xs: Seq<int>, pos: bool)
        ensures subtotal(xs, pos) >= 0,
        decreases xs.len(),
    {
        if xs.len() > 0 {
            let pre = xs.drop_last();
            subtotal_nonneg(pre, pos);
            assert(pre.push(xs.last()) =~= xs);
            append(pre, xs.last(), pos);
        }
    }

    proof fn remove_subtotal(xs: Seq<int>, i: int, pos: bool)
        requires 0 <= i < xs.len(),
        ensures
            subtotal(xs, pos)
                == subtotal(xs.remove(i), pos) + positive(if pos { xs[i] } else { -xs[i] }),
            subtotal(xs.remove(i), pos) >= 0,
    {
        let left = xs.take(i);
        let mid = seq![xs[i]];
        let right = xs.skip(i + 1);
        let rest = xs.remove(i);
        let rebuilt = rest.push(xs[i]);
        assert(xs =~= (left + mid) + right);
        assert(rest =~= left + right);
        assert(rebuilt =~= rest + mid);
        vstd::seq_lib::lemma_multiset_commutative(left + mid, right);
        vstd::seq_lib::lemma_multiset_commutative(left, mid);
        vstd::seq_lib::lemma_multiset_commutative(left, right);
        vstd::seq_lib::lemma_multiset_commutative(rest, mid);
        assert(xs.to_multiset() =~= rebuilt.to_multiset());
        perm_subtotal(xs, rebuilt, pos);
        append(rest, xs[i], pos);
        subtotal_nonneg(rest, pos);
    }

    proof fn perm_subtotal(a: Seq<int>, b: Seq<int>, pos: bool)
        requires a.to_multiset() == b.to_multiset(),
        ensures subtotal(a, pos) == subtotal(b, pos),
    {
        vstd::seq_lib::lemma_fold_left_permutation(a, b, |s: int, x: int| s + positive(if pos { x } else { -x }), 0int);
    }

    proof fn permutation(a: Seq<int>, b: Seq<int>)
        requires a.to_multiset() == b.to_multiset(),
        ensures sum(a) == sum(b), mag(a) == mag(b),
    {
        perm_subtotal(a, b, true);
        perm_subtotal(a, b, false);
    }

    proof fn no_internal_overflow(xs: Seq<int>)
        requires xs.len() <= u32::MAX,
            forall|i: int| 0 <= i < xs.len() ==> -(radix()/2) <= #[trigger] xs[i] < radix()/2,
        ensures 0 <= subtotal(xs, true) < radix() * 0x1_0000_0000,
            0 <= subtotal(xs, false) < radix() * 0x1_0000_0000,
            mag(xs) <= xs.len() * (radix()/2),
        decreases xs.len(),
    {
        if xs.len() > 0 {
            let pre = xs.drop_last();
            assert forall|i: int| 0 <= i < pre.len() implies
                -(radix()/2) <= #[trigger] pre[i] < radix()/2 by { assert(pre[i] == xs[i]); }
            no_internal_overflow(pre);
            assert(xs.last() == xs[xs.len() - 1]);
            assert(pre.push(xs.last()) =~= xs);
            append(pre, xs.last(), true);
            append(pre, xs.last(), false);
        }
    }

    proof fn u160_value_injective(a: U160, b: U160)
        requires a.value() == b.value(),
        ensures a == b,
    {
        assert(0 <= a.lo < radix() && 0 <= b.lo < radix());
        if a.hi < b.hi {
            assert(a.value() < b.value());
        } else if a.hi > b.hi {
            assert(a.value() > b.value());
        }
        assert(a.hi == b.hi && a.lo == b.lo);
    }

    proof fn add_retract_roundtrip(
        s: ExactSum,
        term: i128,
        next: ExactSum,
        back: Option<ExactSum>,
    )
        requires
            s.bounded(),
            s.count() < u32::MAX,
            next.count() == s.count() + 1,
            next.positives() == s.positives() + positive(term as int),
            next.negatives() == s.negatives() + positive(-(term as int)),
            next.bounded(),
            back.is_some() == (next.count() > 0
                && next.positives() >= positive(term as int)
                && next.negatives() >= positive(-(term as int))
                && next.positives() + next.negatives()
                    - positive(term as int) - positive(-(term as int))
                    <= (next.count() - 1) * (radix() / 2)),
            back.is_some() ==> back.unwrap().count() == next.count() - 1,
            back.is_some() ==> back.unwrap().positives() == next.positives() - positive(term as int),
            back.is_some() ==> back.unwrap().negatives() == next.negatives() - positive(-(term as int)),
        ensures
            back == Some(s),
    {
        let recovered = back.unwrap();
        u160_value_injective(recovered.pos, s.pos);
        u160_value_injective(recovered.neg, s.neg);
        assert(recovered == s);
    }
}

#[cfg(test)]
mod tests {
    use super::{Amount, ExactSum, U160};

    #[test]
    fn full_width_cancellation_and_minimum_result() {
        use hegel::generators as gs;
        crate::assert_hegel(256, |tc| {
            let (a, b) = (
                tc.draw(gs::integers::<i128>()),
                tc.draw(gs::integers::<i128>()),
            );
            let prefix = ExactSum::ZERO.add(a);
            let sum = prefix.and_then(|s| s.add(b));
            assert_eq!(sum.and_then(ExactSum::total), a.checked_add(b));
            assert_eq!(sum.and_then(|s| s.retract(b)), prefix);
            assert_eq!(Amount::new(a).is_some(), a != i128::MIN);
            let limb = || U160 {
                hi: tc.draw(gs::integers::<u32>()),
                lo: tc.draw(gs::integers::<u128>()),
            };
            let (pos, neg, terms) = (limb(), limb(), tc.draw(gs::integers::<u32>()));
            let s = ExactSum { pos, neg, terms };
            assert_eq!(s.is_zero(), pos == neg);
            assert!(pos != neg || s.total() == Some(0));
            assert_eq!(s.add(a).is_none(), terms == u32::MAX);
            assert!(terms != 0 || s.retract(a).is_none());
        });
    }
}
