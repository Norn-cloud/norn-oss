//! Deterministic test seeds, exact scaled decimal helpers, and latency percentiles.

use std::time::Duration;

use norn_checker::metric::compute::arithmetic::{FACTOR, MAX_SUM, ratio};
use norn_ir::Decimal;

/// Primary deterministic seed for single-seed runs (`multi_entity_16w`).
pub const PRIMARY_SEED: u64 = 0x5850_415F_4453_5401;
/// Secondary deterministic seed for 52-week annual simulation runs (`annual_52w`).
pub const SECONDARY_SEED: u64 = 0x5850_415F_4453_5402;
/// Tertiary deterministic seed for multi-cell isolation runs (`multi_entity_16w`).
pub const TERTIARY_SEED: u64 = 0x5850_415F_4453_5403;
/// Default deterministic seed batch run in normal CI test executions.
pub const DEFAULT_SEEDS: [u64; 3] = [PRIMARY_SEED, SECONDARY_SEED, TERTIARY_SEED];

/// Named Layer 2 simulation workload profile bound explicitly to each default seed
/// so single-seed replay via `XPA_DST_SEED` reproduces the exact same schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimProfile {
    /// 4 legal-entity cells across 16 simulated weeks (2 stores x 2 SKUs each).
    MultiEntity16w,
    /// 3 legal-entity cells across 52 simulated weeks (2 stores x 2 SKUs each).
    Annual52w,
}

impl SimProfile {
    /// Canonical string representation used in `XPA_DST_PROFILE` and replay logs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MultiEntity16w => "multi_entity_16w",
            Self::Annual52w => "annual_52w",
        }
    }

    /// Parse `XPA_DST_PROFILE` environment variable values.
    ///
    /// # Errors
    /// Returns an error if the profile string is unrecognized.
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "multi_entity_16w" | "16w" | "4x16" => Ok(Self::MultiEntity16w),
            "annual_52w" | "52w" | "3x52" => Ok(Self::Annual52w),
            other => Err(format!(
                "invalid XPA_DST_PROFILE `{other}` (expected multi_entity_16w|annual_52w)"
            )),
        }
    }
}

/// Default Layer 2 `(seed, profile)` schedule with explicit profile binding.
pub const DEFAULT_SIM_RUNS: [(u64, SimProfile); 3] = [
    (PRIMARY_SEED, SimProfile::MultiEntity16w),
    (SECONDARY_SEED, SimProfile::Annual52w),
    (TERTIARY_SEED, SimProfile::MultiEntity16w),
];

/// Look up the default [`SimProfile`] bound to `seed` so single-seed replay
/// never silently alters a known default seed's workload.
#[must_use]
pub fn default_profile_for_seed(seed: u64) -> SimProfile {
    DEFAULT_SIM_RUNS
        .iter()
        .find_map(|(known_seed, profile)| (*known_seed == seed).then_some(*profile))
        .unwrap_or(SimProfile::MultiEntity16w)
}

/// Format an error with exact deterministic replay coordinates.
#[must_use]
pub fn format_replay_err(seed: u64, profile: Option<SimProfile>, detail: &str) -> String {
    match profile {
        Some(prof) => format!(
            "[replay: XPA_DST_SEED=0x{seed:016x} XPA_DST_PROFILE={}] {detail}",
            prof.as_str()
        ),
        None => format!("[replay: XPA_DST_SEED=0x{seed:016x}] {detail}"),
    }
}

/// Scale a whole integer quantity into 6-decimal `i128` units (`units * FACTOR`).
#[must_use]
pub const fn scaled(units: i128) -> i128 {
    units.saturating_mul(FACTOR)
}

/// Checked remainder helper for `u64` (`a % b`, returning `0` when `b == 0`).
#[must_use]
pub const fn rem_u64(value: u64, divisor: u64) -> u64 {
    match value.checked_rem(divisor) {
        Some(rem) => rem,
        None => 0,
    }
}

/// Checked integer division helper for `i128` (`a / b`, returning `0` when `b == 0`).
#[must_use]
pub const fn div_i128(value: i128, divisor: i128) -> i128 {
    match value.checked_div(divisor) {
        Some(q) => q,
        None => 0,
    }
}

/// Deterministic 64-bit `SplitMix64` PRNG (Steele, Lea, Flood 2014; public domain).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    /// Create a generator from an explicit 64-bit seed.
    #[must_use]
    pub const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Derive a domain-separated child generator from this seed and a tag.
    #[must_use]
    pub fn fork(self, domain_tag: u64) -> Self {
        let mut child = Self::new(self.state ^ domain_tag.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mixed = child.next_u64();
        Self::new(mixed)
    }

    /// Next deterministic 64-bit pseudorandom word.
    pub const fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform integer in `[0, upper)` (returns `0` when `upper == 0`).
    pub fn next_below(&mut self, upper: u64) -> u64 {
        if upper == 0 {
            return 0;
        }
        let zone = u64::MAX.wrapping_sub(rem_u64(u64::MAX, upper));
        loop {
            let sample = self.next_u64();
            if sample < zone {
                return rem_u64(sample, upper);
            }
        }
    }

    /// Uniform integer in `[low, high]` inclusive.
    pub fn range_u64(&mut self, low: u64, high: u64) -> u64 {
        if high <= low {
            return low;
        }
        let span = high.saturating_sub(low).saturating_add(1);
        low.saturating_add(self.next_below(span))
    }
}

fn parse_seed_str(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
    } else {
        trimmed.parse::<u64>()
    }
    .map_err(|e| format!("invalid XPA_DST_SEED `{trimmed}`: {e}"))
}

/// Resolve the active DST seed batch: honors `XPA_DST_SEED` (decimal or `0x`
/// hex) for instant single-seed replay, otherwise returns [`DEFAULT_SEEDS`].
///
/// # Errors
/// Returns an error string if `XPA_DST_SEED` is set to an unparseable value.
pub fn active_seeds() -> Result<Vec<u64>, String> {
    match std::env::var("XPA_DST_SEED") {
        Ok(raw) => Ok(vec![parse_seed_str(&raw)?]),
        Err(_) => Ok(DEFAULT_SEEDS.to_vec()),
    }
}

/// Convert a [`Decimal`] (scale <= 6) into a checked 6-decimal scaled `i128`.
///
/// # Errors
/// Returns an error on scale > 6 or arithmetic overflow.
pub fn decimal_to_scaled(value: Decimal) -> Result<i128, String> {
    let text = value.canonical();
    let (negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.as_str()),
    };
    let (whole_str, frac_str) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let whole: i128 = whole_str
        .parse()
        .map_err(|e| format!("parse whole `{text}`: {e}"))?;
    if frac_str.len() > 6 {
        return Err(format!("scale > 6 unsupported: `{text}`"));
    }
    let mut padded = frac_str.to_owned();
    while padded.len() < 6 {
        padded.push('0');
    }
    let frac: i128 = padded
        .parse()
        .map_err(|e| format!("parse frac `{text}`: {e}"))?;
    let magnitude = whole
        .checked_mul(FACTOR)
        .and_then(|w| w.checked_add(frac))
        .ok_or_else(|| format!("scaled overflow: `{text}`"))?;
    if negative {
        magnitude
            .checked_neg()
            .ok_or_else(|| format!("negation overflow: `{text}`"))
    } else {
        Ok(magnitude)
    }
}

/// Format a 6-decimal scaled `i128` as a canonical [`Decimal`].
///
/// # Errors
/// Returns an error if the formatted decimal fails canonical parsing.
pub fn decimal_from_scaled(scaled_val: i128) -> Result<Decimal, String> {
    let negative = scaled_val < 0;
    let abs = scaled_val.unsigned_abs();
    let factor = u128::try_from(FACTOR).map_err(|e| format!("factor: {e}"))?;
    let whole = abs.checked_div(factor).unwrap_or(0);
    let frac = abs.checked_rem(factor).unwrap_or(0);
    let sign = if negative && abs > 0 { "-" } else { "" };
    let text = if frac == 0 {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{frac:06}")
    };
    Decimal::parse(&text).map_err(|e| format!("parse `{text}`: {e}"))
}

/// Checked exact ratio-of-sums using Norn's own `metric::compute::arithmetic::ratio`.
///
/// Returns `Ok(None)` when the denominator is zero (withheld, never `NaN`/`Inf`).
///
/// # Errors
/// Returns an error if ratio arithmetic exceeds profile bounds or formatting fails.
pub fn exact_ratio_of_sums(
    numerator_scaled: i128,
    denominator_scaled: i128,
) -> Result<Option<Decimal>, String> {
    if denominator_scaled == 0 {
        return Ok(None);
    }
    let scaled_ratio = ratio(numerator_scaled, denominator_scaled).ok_or_else(|| {
        format!("exact ratio out of profile bounds: {numerator_scaled}/{denominator_scaled}")
    })?;
    decimal_from_scaled(scaled_ratio).map(Some)
}

/// Independent pure-integer half-away-from-zero ratio oracle at 6-decimal scale
/// (does not delegate to `norn_checker::metric::compute::arithmetic::ratio`).
#[must_use]
pub fn independent_ratio_scaled(numerator: i128, denominator: i128) -> Option<i128> {
    if denominator == 0
        || !(-MAX_SUM..=MAX_SUM).contains(&numerator)
        || !(-MAX_SUM..=MAX_SUM).contains(&denominator)
    {
        return None;
    }
    let factor_u128 = u128::try_from(FACTOR).ok()?;
    let abs_num = numerator.unsigned_abs();
    let abs_den = denominator.unsigned_abs();
    let scaled_num = abs_num.checked_mul(factor_u128)?;
    let quotient = scaled_num.checked_div(abs_den)?;
    let remainder = scaled_num.checked_rem(abs_den)?;
    let rounded_abs = if remainder.checked_mul(2)? >= abs_den {
        quotient.checked_add(1)?
    } else {
        quotient
    };
    let signed_mag = i128::try_from(rounded_abs).ok()?;
    if (numerator < 0) != (denominator < 0) && signed_mag > 0 {
        signed_mag.checked_neg()
    } else {
        Some(signed_mag)
    }
}

/// Latency distribution summary in microseconds (`p50`, `p95`, `p99`, `max`).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LatencySummary {
    pub samples: usize,
    pub p50_us: u64,
    pub p95_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
}

impl LatencySummary {
    /// Compute deterministic nearest-rank latency percentiles from durations.
    #[must_use]
    pub fn from_durations(durations: &[Duration]) -> Self {
        if durations.is_empty() {
            return Self {
                samples: 0,
                p50_us: 0,
                p95_us: 0,
                p99_us: 0,
                max_us: 0,
            };
        }
        let mut micros: Vec<u64> = durations
            .iter()
            .map(|d| u64::try_from(d.as_micros()).unwrap_or(u64::MAX))
            .collect();
        micros.sort_unstable();
        let max_us = micros.last().copied().unwrap_or(0);
        Self {
            samples: micros.len(),
            p50_us: percentile(&micros, 50),
            p95_us: percentile(&micros, 95),
            p99_us: percentile(&micros, 99),
            max_us,
        }
    }
}

fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let last = sorted.len().saturating_sub(1);
    let rank = sorted
        .len()
        .saturating_mul(pct)
        .div_ceil(100)
        .saturating_sub(1)
        .min(last);
    sorted.get(rank).copied().unwrap_or(0)
}

/// Verify nearest-rank percentile indexing and seed-to-profile replay binding.
///
/// # Errors
/// Returns an error if any percentile rank or profile binding check fails.
pub fn verify_prng_and_percentile_laws() -> Result<(), String> {
    let empty = LatencySummary::from_durations(&[]);
    if empty.samples != 0 || empty.p50_us != 0 || empty.p95_us != 0 || empty.p99_us != 0 {
        return Err(format!("empty latency summary invalid: {empty:?}"));
    }

    let one = LatencySummary::from_durations(&[Duration::from_micros(42)]);
    if one.p50_us != 42 || one.p95_us != 42 || one.p99_us != 42 || one.max_us != 42 {
        return Err(format!("n=1 latency summary invalid: {one:?}"));
    }

    let four = LatencySummary::from_durations(&[
        Duration::from_micros(40),
        Duration::from_micros(10),
        Duration::from_micros(30),
        Duration::from_micros(20),
    ]);
    if four.samples != 4
        || four.p50_us != 20
        || four.p95_us != 40
        || four.p99_us != 40
        || four.max_us != 40
    {
        return Err(format!(
            "n=4 nearest-rank mismatch (want p50=20,p95=40,p99=40): {four:?}"
        ));
    }

    let twenty_durs: Vec<Duration> = (1_u64..=20).map(Duration::from_micros).collect();
    let twenty = LatencySummary::from_durations(&twenty_durs);
    if twenty.p50_us != 10 || twenty.p95_us != 19 || twenty.p99_us != 20 || twenty.max_us != 20 {
        return Err(format!(
            "n=20 nearest-rank mismatch (want p50=10,p95=19,p99=20): {twenty:?}"
        ));
    }

    if default_profile_for_seed(PRIMARY_SEED) != SimProfile::MultiEntity16w
        || default_profile_for_seed(SECONDARY_SEED) != SimProfile::Annual52w
        || default_profile_for_seed(TERTIARY_SEED) != SimProfile::MultiEntity16w
    {
        return Err("default seed-to-profile replay binding drifted".to_owned());
    }
    if SimProfile::parse("annual_52w")? != SimProfile::Annual52w
        || SimProfile::parse("multi_entity_16w")? != SimProfile::MultiEntity16w
        || SimProfile::parse("unknown_profile").is_ok()
    {
        return Err("SimProfile::parse validation failed".to_owned());
    }
    Ok(())
}
