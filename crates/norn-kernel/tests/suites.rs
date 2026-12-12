//! `norn-kernel`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-kernel::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-kernel --test suites <name>::` runs one former binary.
//! A `#[path]` module owns its directory as a crate root does, so each suite's
//! own `mod` and `#[path]` helpers resolve as they did when it was a binary.
//! A new suite is a new module here: `scripts/codemods/fold_integration_tests.py`
//! keeps this list and every reference to it in step.
#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]
#[path = "accounting_commit.rs"]
mod accounting_commit;
#[path = "action_aggregates.rs"]
mod action_aggregates;
#[path = "action_commit.rs"]
mod action_commit;
#[path = "action_parameters.rs"]
mod action_parameters;
#[allow(
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
#[path = "action_preconditions.rs"]
mod action_preconditions;
#[path = "action_preparation.rs"]
mod action_preparation;
#[path = "action_series_context.rs"]
mod action_series_context;
#[path = "authz_action.rs"]
mod authz_action;
#[path = "cell_host.rs"]
mod cell_host;
#[path = "decision_commit.rs"]
mod decision_commit;
#[path = "execution_profile.rs"]
mod execution_profile;
#[path = "invariant_commit.rs"]
mod invariant_commit;
#[allow(
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
#[path = "location_hierarchy.rs"]
mod location_hierarchy;
#[path = "outbox_ledger.rs"]
mod outbox_ledger;
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
#[path = "predicate_slice_and_links.rs"]
mod predicate_slice_and_links;
#[path = "psm_action_transition.rs"]
mod psm_action_transition;
#[path = "receipt_effect.rs"]
mod receipt_effect;
#[path = "refusal_taxonomy.rs"]
mod refusal_taxonomy;
#[allow(
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
#[path = "result_reconciliation.rs"]
mod result_reconciliation;
#[path = "snapshot_observe.rs"]
mod snapshot_observe;
#[cfg(not(target_arch = "wasm32"))]
#[path = "stateright_admission.rs"]
mod stateright_admission;
#[cfg(not(target_arch = "wasm32"))]
#[path = "stateright_ifc_migration.rs"]
mod stateright_ifc_migration;
#[cfg(not(target_arch = "wasm32"))]
#[path = "stateright_timer_overlay.rs"]
mod stateright_timer_overlay;
#[path = "support.rs"]
mod support;
