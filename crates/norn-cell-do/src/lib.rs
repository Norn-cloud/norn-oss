//! `norn-cell-do`: shared hosted cell server, `norn-dev-host` and `norn-olapd`.
//!
//! Ring 1 host perimeter. The portable [`server::handle`] dispatch and [`tenant::Tenant`]
//! run over any [`norn_cell::engine::SqlEngine`] (native SQLite in `norn-dev-host` and
//! tests, and Rivet's embedded SQLite in `crates/norn-cell-rivet`).
//!
//! - [`principal`]: the one seam that turns transport credentials into a Norn
//!   principal, and the server policy for fixture principals (until ).
//! - [`analytics`]: the scrap-yield cell and its admitted question runtime.
//! - [`policy`]: HOST-READ-1 data-read decisions by the kernel PDP over an
//!   `AccessIR` policy compiled against the cell model's Cedar projection.
//! - [`reads`]: the active definitions' declared `norn.read` rules, decided
//!   for every hosted and dev read of a type they govern.
//! - [`questions`]: ad-hoc questions over the metrics the active revision
//!   derives, for the dev host and a hosted cell alike.
//! - [`seed`]: the public three-systems demo cell, provisioned idempotently.
//! - [`server`]: read-only fetch dispatch over `norn_api`'s shared services.
//! - [`mcp`]: `POST /v1/mcp`, the cell's catalog as MCP tools whose calls
//!   re-enter [`server`] as the same caller.
//! - [`base`]: the trusted base this host compiles in.
//! - [`tenant`]: one scope's cell, vacant until `POST /v1/cell:provision`
//!   (HOST-PROVISION-1) creates it, then served and reopened on restart.
//! - [`actions`]: governed action calls decided by the scope's own policy
//! - `connections` (native only): connector credentials in a per-cell
//!   vault, OAuth + PKCE, single-flight refresh and the pinned egress client
//! - `dev` (native, `native` feature): `norn-dev-host`, the developer loop over a
//!   project's own SQLite cell, serving the same dispatch on loopback.
//! - [`olap`]: the cell's link to its tenant analytics engine.
//! - `olapd` (native, `duckdb`): `norn-olapd`, the tenant analytics engine
//!   the cell host reaches for analytical questions and loads.

mod action_lineage;
pub mod actions;
pub mod analytics;
pub mod base;
pub mod caller;
pub mod connect;
#[cfg(not(target_arch = "wasm32"))]
pub mod connections;
mod connector_policy;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod dev;
pub mod federation;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/support/property.rs"]
mod property;
pub use norn_kernel::timer_schedule::earliest;
#[cfg(all(
    any(feature = "native", feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
mod http_head;
pub mod incident;
pub mod mcp;
pub mod olap;
#[cfg(all(
    any(feature = "datafusion", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
pub mod olapd;
mod optimize_compose;
pub mod policy;
pub mod principal;
pub mod principal_inputs;
pub mod questions;
pub mod reads;
pub mod recorded;
pub mod reveal;
mod role_reads;
mod runs;
pub use runs::run_due_with_runtime;
mod scenarios;
pub mod seed;
pub mod server;
pub mod tenant;

/// Whether this build accepts fixture principals (the `fixtures` feature,
/// local smoke and test builds only). Hosts refuse a fixtures build outside a
/// smoke or test stage.
#[must_use]
pub const fn fixtures_enabled() -> bool {
    cfg!(feature = "fixtures")
}
