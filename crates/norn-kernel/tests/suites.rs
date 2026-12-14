#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]
mod accounting_commit;
mod action_aggregates;
#[path = "action_commit.rs"]
mod action_commit;
mod action_parameters;
#[allow(
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
mod action_preconditions;
mod action_preparation;
mod action_series_context;
mod authz_action;
mod cell_host;
mod decision_commit;
mod execution_profile;
#[cfg(not(target_arch = "wasm32"))]
mod host_parity;
mod invariant_commit;
#[allow(
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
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
mod predicate_slice_and_links;
mod psm_action_transition;
mod receipt_effect;
mod refusal_taxonomy;
#[allow(
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
mod result_reconciliation;
mod snapshot_observe;
mod support;
