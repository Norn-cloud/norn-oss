#[allow(clippy::expect_used, reason = "fold assertions")]
#[path = "decision/aggregate.rs"]
mod decision_aggregate;
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::pedantic,
    clippy::unwrap_used,
    missing_docs,
    reason = "decision-engine property and corpus checks assert on fixture shapes"
)]
#[deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]
#[path = "decision/corpus.rs"]
mod decision_corpus;
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::pedantic,
    clippy::unwrap_used,
    missing_docs,
    reason = "decision-engine property and corpus checks assert on fixture shapes"
)]
#[deny(
    clippy::match_wildcard_for_single_variants,
    clippy::format_collect,
    clippy::format_push_string,
    clippy::inefficient_to_string,
    clippy::large_types_passed_by_value,
    clippy::needless_pass_by_value,
    clippy::large_futures
)]
#[path = "decision/evaluate.rs"]
mod decision_evaluate;
#[path = "decision/principal_inputs.rs"]
mod decision_principal_inputs;
#[path = "decision/table_decimals.rs"]
mod decision_table_decimals;
#[path = "harness.rs"]
mod harness;
#[path = "pack_mbt_adversarial.rs"]
mod pack_mbt_adversarial;
#[allow(
    dead_code,
    unreachable_pub,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "shared decision fixture helpers use test-only unwrap/expect/indexing/panic"
)]
#[path = "decision/support.rs"]
mod support;
