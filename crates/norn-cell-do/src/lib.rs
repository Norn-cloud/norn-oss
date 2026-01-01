//! `norn-cell-do`: shared hosted cell server, `norn-dev-host` and `norn-olapd` (#728, #819).
//!
//! Ring 1 host perimeter. The portable [`server::handle`] dispatch and [`tenant::Tenant`]
//! run over any [`norn_cell::engine::SqlEngine`] (native SQLite in `norn-dev-host` and
//! tests, and Rivet's embedded SQLite in `crates/norn-cell-rivet`).
//!
//! - [`principal`]: the one seam that turns transport credentials into a Norn
//!   principal, and the server policy for fixture principals (until #817).
//! - [`analytics`]: the scrap-yield cell and its admitted question runtime.
//! - [`policy`]: HOST-READ-1 data-read decisions by the kernel PDP over an
//!   `AccessIR` policy compiled against the cell model's Cedar projection.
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
//!   (#1252).
//! - `connections` (native only): connector credentials in a per-cell
//!   vault, OAuth + PKCE, single-flight refresh and the pinned egress client
//!   (D126).
//! - `dev` (native, `native` feature): `norn-dev-host`, the developer loop over a
//!   project's own SQLite cell, serving the same dispatch on loopback (#207).
//! - [`olap`]: the cell's link to its tenant analytics engine (D102).
//! - `olapd` (native, `duckdb`): `norn-olapd`, the tenant analytics engine
//!   the cell host reaches for analytical questions and loads (D102).

pub mod actions;
pub mod analytics;
pub mod base;
pub mod caller;
pub mod connect;
#[cfg(not(target_arch = "wasm32"))]
pub mod connections;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod dev;
#[cfg(all(
    any(feature = "native", feature = "duckdb"),
    not(target_arch = "wasm32")
))]
mod http_head;
pub mod incident;
pub mod mcp;
pub mod olap;
#[cfg(all(feature = "duckdb", not(target_arch = "wasm32")))]
pub mod olapd;
pub mod policy;
pub mod principal;
pub mod principal_inputs;
pub mod questions;
pub mod recorded;
pub mod reveal;
mod runs;
pub use runs::run_due_with_runtime;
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

#[cfg(test)]
mod tests {
    #[test]
    fn fixtures_enabled_reports_the_feature() {
        assert_eq!(super::fixtures_enabled(), cfg!(feature = "fixtures"));
    }
}
