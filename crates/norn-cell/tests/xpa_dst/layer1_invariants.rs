//! Checked decimal and ratio-of-sums arithmetic against an independent integer oracle.

use norn_checker::metric::compute::arithmetic::ratio;

use super::prng::{
    PRIMARY_SEED, SplitMix64, decimal_from_scaled, decimal_to_scaled, div_i128,
    exact_ratio_of_sums, independent_ratio_scaled, scaled,
};

pub(super) fn verify_checked_decimal_and_ratio_algebra() -> Result<(), String> {
    let mut rng = SplitMix64::new(PRIMARY_SEED);
    for _ in 0..64 {
        let primary_revenue = scaled(i128::from(rng.range_u64(100, 10_000)));
        let secondary_revenue = scaled(i128::from(rng.range_u64(100, 10_000)));
        let primary_cogs =
            div_i128(primary_revenue, 4).saturating_mul(i128::from(rng.range_u64(1, 3)));
        let secondary_cogs =
            div_i128(secondary_revenue, 5).saturating_mul(i128::from(rng.range_u64(1, 4)));
        let sum_gm = primary_revenue
            .checked_sub(primary_cogs)
            .and_then(|first_gm| {
                secondary_revenue
                    .checked_sub(secondary_cogs)
                    .and_then(|second_gm| first_gm.checked_add(second_gm))
            })
            .ok_or("checked margin overflow")?;
        let sum_rev = primary_revenue
            .checked_add(secondary_revenue)
            .ok_or("checked revenue overflow")?;
        let engine_scaled = ratio(sum_gm, sum_rev).ok_or("engine ratio returned None")?;
        let oracle_scaled =
            independent_ratio_scaled(sum_gm, sum_rev).ok_or("independent oracle returned None")?;
        if engine_scaled != oracle_scaled {
            return Err(format!(
                "ratio oracle divergence: engine={engine_scaled} oracle={oracle_scaled}"
            ));
        }
        let exact_dec = exact_ratio_of_sums(sum_gm, sum_rev)?.ok_or("expected exact ratio")?;
        if exact_dec != decimal_from_scaled(oracle_scaled)? {
            return Err(format!("exact_ratio_of_sums mismatch: {exact_dec:?}"));
        }
        if sum_gm.checked_neg().and_then(|neg| sum_gm.checked_add(neg)) != Some(0) {
            return Err("exact additive inverse failed".to_owned());
        }
        if exact_ratio_of_sums(sum_gm, 0)?.is_some() || ratio(sum_gm, 0).is_some() {
            return Err("zero denominator must return None".to_owned());
        }
        if decimal_to_scaled(decimal_from_scaled(sum_gm)?)? != sum_gm {
            return Err("decimal_from_scaled round-trip mismatch".to_owned());
        }
    }

    let checks = [
        (scaled(2_400), scaled(3_800), "0.631579", "GM rate"),
        (scaled(60), scaled(10), "6", "WOS"),
        (scaled(5_000), scaled(8_000), "0.625", "GMROI"),
        (scaled(40), scaled(100), "0.4", "sell-through"),
        (1, 128, "0.007813", "half-away-from-zero +"),
        (-1, 128, "-0.007813", "half-away-from-zero -"),
    ];
    for (numerator, denominator, expected_str, label) in checks {
        let got = exact_ratio_of_sums(numerator, denominator)?
            .ok_or_else(|| format!("expected {label}"))?
            .canonical();
        let oracle_dec = decimal_from_scaled(
            independent_ratio_scaled(numerator, denominator)
                .ok_or_else(|| format!("oracle none for {label}"))?,
        )?
        .canonical();
        if got != expected_str || oracle_dec != expected_str {
            return Err(format!(
                "{label}: expected {expected_str}, got engine={got}, oracle={oracle_dec}"
            ));
        }
    }
    Ok(())
}
