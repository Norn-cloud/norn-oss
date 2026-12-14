#![allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unnecessary_wraps,
    clippy::unwrap_used,
    clippy::wildcard_enum_match_arm,
    dead_code,
    unreachable_pub,
    reason = "integration test fixtures, seeded generator and property oracles fail loudly"
)]
#[path = "cases.rs"]
mod cases;
#[path = "programs.rs"]
mod programs;
#[path = "scaled.rs"]
mod scaled;
#[cfg(not(target_arch = "wasm32"))]
#[path = "soundness.rs"]
mod soundness;
fn check_property<T>(domain: impl IntoIterator<Item = T>, mut law: impl FnMut(T)) -> usize {
    let mut ran = 0_usize;
    for item in domain {
        law(item);
        ran = ran.saturating_add(1);
    }
    assert!(ran > 0, "empty property domain");
    ran
}
