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
#[path = "constitution.rs"]
mod constitution;
#[path = "dpor_cell_interleavings.rs"]
mod dpor_cell_interleavings;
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
#[cfg(not(target_arch = "wasm32"))]
#[path = "mcp_kernel_parity.rs"]
mod mcp_kernel_parity;
#[path = "principal_inputs.rs"]
mod principal_inputs;
#[path = "read_envelope.rs"]
mod read_envelope;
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
#[path = "wave3_runtime.rs"]
mod wave3_runtime;
