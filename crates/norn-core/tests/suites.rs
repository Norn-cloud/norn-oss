#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::wildcard_enum_match_arm,
    reason = "table rows number their arm bodies with small bounded ids; fixtures fail loudly"
)]
#[path = "cases.rs"]
mod cases;
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::wildcard_enum_match_arm,
    reason = "test fixtures fail loudly"
)]
#[path = "lowering.rs"]
mod lowering;
#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    dead_code,
    unreachable_pub,
    clippy::unnecessary_wraps,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::wildcard_enum_match_arm,
    reason = "the seeded generator mixes bounded choices with casts; helpers are shared across suites"
)]
#[path = "programs.rs"]
mod programs;
#[allow(
    clippy::arithmetic_side_effects,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "exhaustive scaled arithmetic over pinned vectors"
)]
#[path = "scaled.rs"]
mod scaled;
#[cfg(not(target_arch = "wasm32"))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::wildcard_enum_match_arm,
    reason = "property failures fail loudly"
)]
#[path = "soundness.rs"]
mod soundness;

fn check_property<T>(domain: impl IntoIterator<Item = T>, law: impl FnMut(T)) {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty property domain");
    cases.for_each(law);
}
