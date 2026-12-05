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
#[path = "bench_clauses.rs"]
mod bench_clauses;
#[path = "bench_import.rs"]
mod bench_import;
#[cfg(all(feature = "duckdb", feature = "native"))]
#[path = "bench_manifest.rs"]
mod bench_manifest;
#[path = "bench_mapping.rs"]
mod bench_mapping;
#[path = "bench_rules.rs"]
mod bench_rules;
#[path = "cell_host.rs"]
mod cell_host;
#[path = "cell_host_dst.rs"]
mod cell_host_dst;
#[path = "commit_path.rs"]
mod commit_path;
#[path = "constitution.rs"]
mod constitution;
#[cfg(all(feature = "duckdb", feature = "native"))]
#[path = "dataset_laws.rs"]
mod dataset_laws;
#[cfg(all(feature = "datafusion", feature = "duckdb"))]
#[path = "dataset_laws_datafusion.rs"]
mod dataset_laws_datafusion;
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
#[cfg(feature = "native")]
#[path = "dpor_dst.rs"]
mod dpor_dst;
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
#[path = "ontology_lending.rs"]
mod ontology_lending;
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
#[path = "query_envelope.rs"]
mod query_envelope;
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
#[path = "source_agreement.rs"]
mod source_agreement;
#[path = "stress_purchase.rs"]
mod stress_purchase;
#[path = "synchronous_action.rs"]
mod synchronous_action;
#[cfg(feature = "native")]
#[path = "vortex_iceberg.rs"]
mod vortex_iceberg;
#[cfg(feature = "native")]
#[path = "xpa_dst_harness.rs"]
mod xpa_dst_harness;
