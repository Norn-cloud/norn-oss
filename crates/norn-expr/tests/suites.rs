//! `norn-expr`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-expr::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-expr --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! A new suite is a new module here: `scripts/codemods/fold_integration_tests.py`
//! keeps this list and every reference to it in step.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

#[allow(
    clippy::arithmetic_side_effects,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::expect_used,
    clippy::panic,
    reason = "shared expression fixture helpers use test-only panics and bounded size casts"
)]
mod support;

#[path = "check.rs"]
mod check;
#[path = "corpus.rs"]
mod corpus;
#[rustfmt::skip]
#[path = "cost.rs"]
mod cost;
#[path = "decimal_binding_zero.rs"]
mod decimal_binding_zero;
#[rustfmt::skip]
#[allow(clippy::expect_used, reason = "fold assertions")]
#[path = "decision/aggregate.rs"]
mod decision_aggregate;
#[rustfmt::skip]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "corpus fixture assertions"
)]
#[path = "decision/corpus.rs"]
mod decision_corpus;
#[rustfmt::skip]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::manual_assert_eq,
    clippy::many_single_char_names,
    clippy::panic,
    clippy::unwrap_in_result,
    clippy::unwrap_used,
    reason = "decision fixture assertions"
)]
#[path = "decision/evaluate.rs"]
mod decision_evaluate;
#[rustfmt::skip]
#[path = "decision/principal_inputs.rs"]
mod decision_principal_inputs;
#[rustfmt::skip]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "shared decision fixture helpers"
)]
#[path = "decision/support.rs"]
mod decision_support;
#[rustfmt::skip]
#[path = "decision/table_decimals.rs"]
mod decision_table_decimals;
#[path = "profile_conformance.rs"]
mod profile_conformance;
#[rustfmt::skip]
#[path = "temporal_intervals.rs"]
mod temporal_intervals;
#[path = "type_env.rs"]
mod type_env;
