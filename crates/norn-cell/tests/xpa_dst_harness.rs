//! Pack-independent exact arithmetic, deterministic seeds and driver-tree scenarios.

#![cfg(feature = "native")]

#[path = "xpa_dst/driver_tree.rs"]
mod driver_tree;
#[path = "xpa_dst/layer1_invariants.rs"]
mod layer1_invariants;
#[path = "xpa_dst/prng.rs"]
mod prng;

use prng::{active_seeds, format_replay_err, verify_prng_and_percentile_laws};

#[test]
fn prng_nearest_rank_percentiles_and_seed_profile_binding() -> Result<(), String> {
    verify_prng_and_percentile_laws()?;
    Ok(())
}

#[test]
fn layer1_checked_decimal_and_ratio_algebra() -> Result<(), String> {
    layer1_invariants::verify_checked_decimal_and_ratio_algebra()?;
    Ok(())
}

#[test]
fn layer4_driver_tree_ripple_convergence_and_cycle_refusal() -> Result<(), String> {
    for seed in active_seeds()? {
        driver_tree::run_driver_tree_ripple_and_cycle_check(seed)
            .map_err(|e| format_replay_err(seed, None, &e))?;
    }
    Ok(())
}
