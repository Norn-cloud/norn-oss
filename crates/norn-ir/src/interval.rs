//! L0 exact interval value (law C6 "proper interval").
//!
//! An [`Interval<T>`] is the closed range `[lo, hi]` of an exactly ordered value type with
//! `lo <= hi`. It bounds an exact quantity without estimating it, so:
//!
//! - the only constructors ([`Interval::new`], [`Interval::point`] and deserialization) refuse an
//!   improper range with [`ImproperInterval`]; they never clamp or swap the bounds;
//! - the bounds are read only by explicit selection ([`Interval::lo`], [`Interval::hi`],
//!   [`Interval::into_bounds`]);
//! - comparison ([`Interval::compare`]) is three-valued and answers
//!   [`IntervalOrdering::Indeterminate`] whenever the bounds leave the order undecided.
//!
//! The type deliberately implements neither `PartialOrd` nor `Ord` (either would force a
//! decision on overlapping intervals), nor any conversion into `T`, `Deref`, midpoint or other
//! point estimate. Arithmetic is not part of this module: each operator will be admitted only
//! with a containment proof over its shipped code.
//!
//! The comparison is generic over `T: Ord` and reads only the order of the four endpoints, so
//! native and `wasm32` builds give identical answers for identical inputs.

#![deny(missing_docs)]

use core::cmp::Ordering;
use core::fmt;

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize};

/// A closed, proper interval `[lo, hi]` with `lo <= hi`.
///
/// `==` on intervals is structural identity of the two ranges (same `lo` and same `hi`); it is
/// not a comparison of the quantities they bound. Use [`Interval::compare`] for that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
pub struct Interval<T> {
    lo: T,
    hi: T,
}

/// The refusal for a range whose lower bound exceeds its upper bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImproperInterval;

impl fmt::Display for ImproperInterval {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("improper interval: the lower bound exceeds the upper bound")
    }
}

impl std::error::Error for ImproperInterval {}

/// The three-valued result of comparing two intervals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IntervalOrdering {
    /// Every value of the left interval is below every value of the right one.
    Less,
    /// Both intervals have identical bounds.
    Equal,
    /// Every value of the left interval is above every value of the right one.
    Greater,
    /// The intervals overlap, so the bounds leave the order undecided.
    Indeterminate,
}

impl IntervalOrdering {
    /// The result of the comparison with its operands swapped. `Indeterminate` stays
    /// `Indeterminate`.
    #[must_use]
    pub const fn reverse(self) -> Self {
        match self {
            Self::Less => Self::Greater,
            Self::Equal => Self::Equal,
            Self::Greater => Self::Less,
            Self::Indeterminate => Self::Indeterminate,
        }
    }

    /// The decided order, or `None` when the comparison is indeterminate. There is no
    /// default for the undecided case: the caller handles it explicitly.
    #[must_use]
    pub const fn decided(self) -> Option<Ordering> {
        match self {
            Self::Less => Some(Ordering::Less),
            Self::Equal => Some(Ordering::Equal),
            Self::Greater => Some(Ordering::Greater),
            Self::Indeterminate => None,
        }
    }
}

impl<T: Ord> Interval<T> {
    /// The interval `[lo, hi]`.
    ///
    /// # Errors
    ///
    /// [`ImproperInterval`] exactly when `lo > hi`. The bounds are never clamped or swapped.
    pub fn new(lo: T, hi: T) -> Result<Self, ImproperInterval> {
        if lo <= hi {
            Ok(Self { lo, hi })
        } else {
            Err(ImproperInterval)
        }
    }

    /// Compare the quantities bounded by `self` and `other`.
    ///
    /// With closed bounds: `Less` iff `self.hi < other.lo`; `Greater` iff
    /// `self.lo > other.hi`; `Equal` iff both intervals have identical bounds; otherwise
    /// (the intervals share at least one value and their bounds differ) `Indeterminate`.
    /// Touching intervals such as `[1, 2]` and `[2, 3]` share the value `2` and are
    /// therefore `Indeterminate`.
    #[must_use]
    pub fn compare(&self, other: &Self) -> IntervalOrdering {
        if self.hi < other.lo {
            IntervalOrdering::Less
        } else if self.lo > other.hi {
            IntervalOrdering::Greater
        } else if self.lo == other.lo && self.hi == other.hi {
            IntervalOrdering::Equal
        } else {
            IntervalOrdering::Indeterminate
        }
    }
}

impl<T: Clone> Interval<T> {
    /// The single-point interval `[x, x]`.
    #[must_use]
    pub fn point(x: T) -> Self {
        Self {
            lo: x.clone(),
            hi: x,
        }
    }
}

impl<T> Interval<T> {
    /// The lower bound, selected explicitly.
    #[must_use]
    pub const fn lo(&self) -> &T {
        &self.lo
    }

    /// The upper bound, selected explicitly.
    #[must_use]
    pub const fn hi(&self) -> &T {
        &self.hi
    }

    /// Both bounds, as `(lo, hi)`.
    #[must_use]
    pub fn into_bounds(self) -> (T, T) {
        (self.lo, self.hi)
    }
}

/// The wire shape of an interval before the `lo <= hi` check.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IntervalBounds<T> {
    lo: T,
    hi: T,
}

/// Decoding goes through [`Interval::new`], so an improper interval is unrepresentable after
/// deserialization too.
impl<'de, T> Deserialize<'de> for Interval<T>
where
    T: Ord + Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let IntervalBounds { lo, hi } = IntervalBounds::deserialize(deserializer)?;
        Self::new(lo, hi).map_err(de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    //! Exhaustive-finite evidence. `compare` is generic over `T: Ord` and reads only the
    //! order of the four endpoints, so its answer depends only on their order pattern. A
    //! five-value domain realises every pattern of two proper intervals (26 of them; four
    //! values already suffice), which `five_values_realise_every_order_pattern` checks
    //! against a larger domain.

    use super::{ImproperInterval, Interval, IntervalOrdering};
    use core::cmp::Ordering;
    use std::collections::BTreeSet;
    use strum::IntoEnumIterator;

    #[derive(strum::EnumIter, PartialEq, Eq, PartialOrd, Ord, Clone, Copy, Debug)]
    enum Point {
        P0,
        P1,
        P2,
        P3,
        P4,
    }

    fn domain() -> Vec<Point> {
        Point::iter().collect()
    }

    fn proper<T: Ord + Copy>(domain: &[T]) -> Vec<Interval<T>> {
        let mut intervals = Vec::new();
        for &lo in domain {
            for &hi in domain {
                if let Ok(interval) = Interval::new(lo, hi) {
                    intervals.push(interval);
                }
            }
        }
        intervals
    }

    /// The independent specification, by endpoint comparisons.
    fn spec<T: Ord>(a: &Interval<T>, b: &Interval<T>) -> IntervalOrdering {
        let (al, ah, bl, bh) = (a.lo(), a.hi(), b.lo(), b.hi());
        let less = ah < bl;
        let greater = al > bh;
        let equal = al == bl && ah == bh;
        match (less, equal, greater) {
            (true, false, false) => IntervalOrdering::Less,
            (false, true, false) => IntervalOrdering::Equal,
            (false, false, true) => IntervalOrdering::Greater,
            (false, false, false) => IntervalOrdering::Indeterminate,
            other => panic!("inconsistent specification {other:?}"),
        }
    }

    fn overlap<T: Ord>(a: &Interval<T>, b: &Interval<T>) -> bool {
        a.lo() <= b.hi() && b.lo() <= a.hi()
    }

    fn pattern<T: Ord + Copy>(a: &Interval<T>, b: &Interval<T>) -> [Ordering; 6] {
        let e = [*a.lo(), *a.hi(), *b.lo(), *b.hi()];
        [
            e[0].cmp(&e[1]),
            e[0].cmp(&e[2]),
            e[0].cmp(&e[3]),
            e[1].cmp(&e[2]),
            e[1].cmp(&e[3]),
            e[2].cmp(&e[3]),
        ]
    }

    fn patterns<T: Ord + Copy>(domain: &[T]) -> BTreeSet<[Ordering; 6]> {
        let intervals = proper(domain);
        let mut out = BTreeSet::new();
        for a in &intervals {
            for b in &intervals {
                out.insert(pattern(a, b));
            }
        }
        out
    }

    #[test]
    fn five_values_realise_every_order_pattern() {
        let small = patterns(&domain());
        let large = patterns(&(0_u8..8).collect::<Vec<u8>>());
        assert_eq!(small, large);
        assert_eq!(small.len(), 26);
    }

    #[test]
    fn constructor_refuses_exactly_when_lower_exceeds_upper() {
        let domain = domain();
        for &lo in &domain {
            for &hi in &domain {
                match Interval::new(lo, hi) {
                    Ok(interval) => {
                        assert!(lo <= hi, "accepted improper [{lo:?}, {hi:?}]");
                        assert_eq!((*interval.lo(), *interval.hi()), (lo, hi));
                        assert_eq!(interval.into_bounds(), (lo, hi));
                    }
                    Err(error) => {
                        assert!(lo > hi, "refused proper [{lo:?}, {hi:?}]");
                        assert_eq!(error, ImproperInterval);
                    }
                }
            }
        }
        assert_eq!(proper(&domain).len(), 15);
    }

    #[test]
    fn comparison_matches_endpoint_specification_exhaustively() {
        let intervals = proper(&domain());
        let mut seen = BTreeSet::new();
        for a in &intervals {
            for b in &intervals {
                let got = a.compare(b);
                assert_eq!(got, spec(a, b), "compare({a:?}, {b:?})");
                seen.insert(format!("{got:?}"));
            }
        }
        // Non-vacuity: every outcome occurs.
        assert_eq!(seen.len(), 4, "outcomes seen: {seen:?}");
    }

    #[test]
    fn decided_results_are_member_agreement_or_identical_bounds() {
        let domain = domain();
        let members = |i: &Interval<Point>| -> Vec<Point> {
            domain
                .iter()
                .copied()
                .filter(|p| i.lo() <= p && p <= i.hi())
                .collect()
        };
        let intervals = proper(&domain);
        for a in &intervals {
            for b in &intervals {
                let mut outcomes = BTreeSet::new();
                for x in members(a) {
                    for y in members(b) {
                        outcomes.insert(x.cmp(&y));
                    }
                }
                let expected = match outcomes.into_iter().collect::<Vec<_>>().as_slice() {
                    [only] => Some(*only),
                    _ if a == b => Some(Ordering::Equal),
                    _ => None,
                };
                assert_eq!(a.compare(b).decided(), expected, "compare({a:?}, {b:?})");
            }
        }
    }

    #[test]
    fn comparison_is_converse_symmetric() {
        let intervals = proper(&domain());
        for a in &intervals {
            for b in &intervals {
                assert_eq!(b.compare(a), a.compare(b).reverse(), "{a:?} vs {b:?}");
            }
        }
        for outcome in [
            IntervalOrdering::Less,
            IntervalOrdering::Equal,
            IntervalOrdering::Greater,
            IntervalOrdering::Indeterminate,
        ] {
            assert_eq!(outcome.reverse().reverse(), outcome);
        }
        assert_eq!(
            IntervalOrdering::Indeterminate.reverse(),
            IntervalOrdering::Indeterminate
        );
    }

    #[test]
    fn indeterminate_exactly_on_overlap_with_different_bounds() {
        let intervals = proper(&domain());
        for a in &intervals {
            for b in &intervals {
                assert_eq!(
                    a.compare(b) == IntervalOrdering::Equal,
                    a == b,
                    "{a:?} vs {b:?}"
                );
                assert_eq!(
                    a.compare(b) == IntervalOrdering::Indeterminate,
                    overlap(a, b) && a != b,
                    "{a:?} vs {b:?}"
                );
            }
        }
        // Closed bounds: touching intervals share their common endpoint.
        let left = Interval::new(Point::P0, Point::P1).expect("proper");
        let right = Interval::new(Point::P1, Point::P2).expect("proper");
        assert_eq!(left.compare(&right), IntervalOrdering::Indeterminate);
        assert_eq!(right.compare(&left), IntervalOrdering::Indeterminate);
    }

    #[test]
    fn point_is_a_degenerate_interval() {
        for p in Point::iter() {
            let point = Interval::point(p);
            assert_eq!((*point.lo(), *point.hi()), (p, p));
            assert_eq!(point.compare(&point), IntervalOrdering::Equal);
            assert_eq!(Interval::new(p, p), Ok(point));
        }
        assert_eq!(IntervalOrdering::Indeterminate.decided(), None);
    }

    #[test]
    fn decoding_goes_through_the_constructor() {
        let decoded: Interval<i64> = serde_json::from_str(r#"{"lo":-1,"hi":2}"#).expect("proper");
        assert_eq!(decoded, Interval::new(-1, 2).expect("proper"));
        assert_eq!(
            serde_json::to_string(&decoded).expect("encode"),
            r#"{"lo":-1,"hi":2}"#
        );
        let improper = serde_json::from_str::<Interval<i64>>(r#"{"lo":2,"hi":1}"#);
        assert!(
            improper.is_err(),
            "decoded an improper interval: {improper:?}"
        );
        let unknown = serde_json::from_str::<Interval<i64>>(r#"{"lo":1,"hi":2,"mid":1}"#);
        assert!(unknown.is_err(), "accepted an unknown field: {unknown:?}");
    }
}
