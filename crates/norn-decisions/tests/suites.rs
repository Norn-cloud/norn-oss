//! Integration tests share one binary. Run a module with
//! `cargo test -p norn-decisions --test suites <name>::`.
//! `scripts/codemods/fold_integration_tests.py` maintains the module list.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each suite keeps the visibility it had as its own test binary"
)]

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "shared decision fixture helpers use test-only unwrap/expect/indexing/panic"
)]
mod support;

#[path = "decision_table_decimals.rs"]
mod decision_table_decimals;
#[path = "evaluate.rs"]
mod evaluate;
#[path = "principal_inputs.rs"]
mod principal_inputs;
#[path = "zen_corpus.rs"]
mod zen_corpus;
