#![allow(
    dead_code,
    unreachable_pub,
    clippy::duplicate_mod,
    reason = "each suite keeps the visibility and the shared helpers it had as its own test binary"
)]

mod builders;
mod common;
#[path = "support/governed.rs"]
mod governed;
#[path = "support/hegel.rs"]
mod hegel_support;
mod quantity_support;

#[path = "cell_host.rs"]
mod cell_host;

#[cfg(feature = "native")]
#[test]
fn deleted_row_reads_refuse_link_mutations() {
    cell_host::deleted_row_link_refusal_regression();
}

#[cfg(not(target_arch = "wasm32"))]
#[path = "definition_limit.rs"]
mod definition_limit;
#[path = "dpor_cell_interleavings.rs"]
mod dpor_cell_interleavings;
#[cfg(feature = "native")]
mod extraction_review;
#[cfg(feature = "native")]
#[path = "fork_reopen.rs"]
mod fork_reopen;
#[cfg(feature = "native")]
#[path = "interface_laws.rs"]
mod interface_laws;
#[path = "read_envelope.rs"]
mod read_envelope;
#[cfg(feature = "native")]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "snapshots against a counted model"
)]
mod snapshots;
#[cfg(feature = "native")]
#[path = "sod_typed_paths.rs"]
mod sod_typed_paths;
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
#[test]
fn acyclic_roles_use_the_committed_graph() {
    dpor_cell_interleavings::acyclic_commit_regression();
}
