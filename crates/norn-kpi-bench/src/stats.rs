//! Exact sample statistics: nearest-rank percentiles over nanosecond samples,
//! lossless-enough integer to float conversion, and the empirical growth
//! exponent of a measurement taken at `N` and `4N`.

use std::time::{Duration, Instant};

/// Growth exponent above which a curve counts as a quadratic regression.
pub const QUADRATIC_EXPONENT_CAP: f64 = 1.65;

const NANOS_PER_MICRO: f64 = 1_000.0;
const NANOS_PER_SECOND: f64 = 1_000_000_000.0;
const TWO_POW_32: f64 = 4_294_967_296.0;

/// The nearest-rank `per_hundred` percentile of `sorted` (ascending); `0`
/// for an empty slice. Ranks past the end clamp to the maximum.
#[must_use]
pub fn percentile(sorted: &[u64], per_hundred: usize) -> u64 {
    let rank = sorted
        .len()
        .saturating_mul(per_hundred)
        .div_ceil(100)
        .clamp(1, sorted.len().max(1));
    sorted
        .get(rank.saturating_sub(1))
        .copied()
        .unwrap_or_default()
}

/// `value` as `f64`, exact below `2^53`.
#[must_use]
pub fn u64_to_f64(value: u64) -> f64 {
    let high = u32::try_from(value.checked_shr(32).unwrap_or_default()).unwrap_or(u32::MAX);
    let low = u32::try_from(value & 0xFFFF_FFFF).unwrap_or(u32::MAX);
    f64::from(high).mul_add(TWO_POW_32, f64::from(low))
}

/// `value` as `u64`, saturating.
#[must_use]
pub fn usize_to_u64(value: usize) -> u64 {
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// Nanoseconds as microseconds.
#[must_use]
pub fn nanos_to_micros(nanos: u64) -> f64 {
    u64_to_f64(nanos) / NANOS_PER_MICRO
}

/// Nanoseconds elapsed since `start`, saturating.
#[must_use]
pub fn elapsed_nanos(start: Instant) -> u64 {
    duration_nanos(start.elapsed())
}

/// A duration in nanoseconds, saturating.
#[must_use]
pub fn duration_nanos(duration: Duration) -> u64 {
    u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX)
}

/// Items per second for `items` processed in `nanos`; `0` for no time.
#[must_use]
pub fn per_second(items: u64, nanos: u64) -> f64 {
    if nanos == 0 {
        return 0.0;
    }
    u64_to_f64(items) * NANOS_PER_SECOND / u64_to_f64(nanos)
}

/// The median of `samples`, sorting them in place.
#[must_use]
pub fn median(samples: &mut [u64]) -> u64 {
    samples.sort_unstable();
    percentile(samples, 50)
}

/// Minimum floor (1 nanosecond in microseconds) for sub-resolution scaling
/// measurements so ratio and growth-exponent math stay finite without masking
/// blowups.
pub const SCALING_FLOOR: f64 = 1e-3;

/// The empirical growth exponent `log2(t(4N) / t(N)) / 2`: `1` for linear
/// work, `2` for quadratic. Uses log-difference after flooring at
/// [`SCALING_FLOOR`] so large ratios never overflow to `+inf`.
#[must_use]
pub fn growth_exponent(small: f64, quad: f64) -> f64 {
    let base = small.max(SCALING_FLOOR);
    let top = quad.max(SCALING_FLOOR);
    (top.log2() - base.log2()) / 2.0
}

/// `value` when finite, else `0`, so every reported number survives JSON.
#[must_use]
pub fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}
