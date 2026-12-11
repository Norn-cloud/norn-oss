//! `norn-cell`'s integration tests, built as one test binary.
//!
//! Each `tests/<name>.rs` is the module `<name>` here, so nextest names a test
//! `binary_id(norn-cell::suites)` and `test(=<name>::<test>)`, and
//! `cargo test -p norn-cell --test suites <name>::` runs one former binary.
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

mod builders;
mod common;
#[cfg(all(feature = "duckdb", feature = "native"))]
#[path = "support/dataset_cell.rs"]
mod dataset_cell;
mod quantity_support;
mod query_support;

#[cfg(all(feature = "duckdb", feature = "native"))]
#[path = "analytics_backend.rs"]
mod analytics_backend;
#[path = "asof_reader.rs"]
mod asof_reader;
#[path = "cell_host.rs"]
mod cell_host;
#[cfg(feature = "native")]
#[path = "concurrency_exhaustive.rs"]
mod concurrency_exhaustive;
#[path = "constitution.rs"]
mod constitution;
#[cfg(all(feature = "duckdb", feature = "native"))]
#[path = "dataset_laws.rs"]
mod dataset_laws;
#[path = "definition_scope.rs"]
mod definition_scope;
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
#[path = "dirty_data_wedge.rs"]
mod dirty_data_wedge;
#[path = "dpor_cell_interleavings.rs"]
mod dpor_cell_interleavings;
#[cfg(feature = "native")]
#[path = "dst_protocols.rs"]
mod dst_protocols;
#[path = "fork_evidence.rs"]
mod fork_evidence;
#[path = "fork_merge.rs"]
mod fork_merge;
#[path = "fork_questions.rs"]
mod fork_questions;
#[path = "fork_scenarios.rs"]
mod fork_scenarios;
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
#[path = "governed_create.rs"]
mod governed_create;
#[path = "label_identity.rs"]
mod label_identity;
#[path = "lifecycle_initialization.rs"]
mod lifecycle_initialization;
#[path = "lifecycle_updates.rs"]
mod lifecycle_updates;
#[path = "mapping_links.rs"]
mod mapping_links;
#[cfg(not(target_arch = "wasm32"))]
#[path = "mcp_kernel_parity.rs"]
mod mcp_kernel_parity;
#[path = "model_interfaces.rs"]
mod model_interfaces;
#[cfg(feature = "native")]
#[path = "outbox_generations.rs"]
mod outbox_generations;
#[cfg(feature = "native")]
#[path = "outbox_generations_restore.rs"]
mod outbox_generations_restore;
#[path = "parent_rows.rs"]
mod parent_rows;
#[path = "path_equations.rs"]
mod path_equations;
#[path = "principal_inputs.rs"]
mod principal_inputs;
#[path = "query_lineage_sources.rs"]
mod query_lineage_sources;
#[path = "rea_inventory.rs"]
mod rea_inventory;
#[path = "read_envelope.rs"]
mod read_envelope;
#[path = "receipt_consume.rs"]
mod receipt_consume;
#[path = "retained_definitions.rs"]
mod retained_definitions;
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
#[path = "single_currency_clearing.rs"]
mod single_currency_clearing;
#[path = "synchronous_action.rs"]
mod synchronous_action;
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::expect_used, reason = "integration test fixtures")]
#[path = "v2_blind_cashier.rs"]
mod v2_blind_cashier;
#[cfg(feature = "native")]
#[path = "v2_connector_receipt.rs"]
mod v2_connector_receipt;
#[cfg(not(target_arch = "wasm32"))]
#[path = "v2_install_laws.rs"]
mod v2_install_laws;
#[cfg(feature = "native")]
#[path = "vopr/mod.rs"]
mod vopr;
#[cfg(feature = "native")]
#[path = "vortex_iceberg.rs"]
mod vortex_iceberg;
#[path = "wave3_runtime.rs"]
mod wave3_runtime;
