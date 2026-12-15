//! Unified portable Norn cell runtime, HTTP server, and core API contracts.

/// Governed v2 action contracts and execution (`/v2/actions/{id}`).
pub mod actions;
/// Default-deny server authorization for host operations and kernel action requests.
pub mod authz;
/// HOST-INSTALL-1: plan and apply a running cell's kernel definitions.
pub mod cell_definitions;
/// Native operator backup, restore, diagnosis, and transparency proof verification.
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod cell_restore;
/// Deterministic and wall-clock traits for cell hosts.
pub mod clock;
/// Core wire schema contracts.
pub mod contracts;
/// Shared declared entity read-policy compiler and evaluator.
pub mod declared_reads;
/// Compatibility shim for CLI explore commands.
#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
pub mod explore;
/// Shared cell and definition epoch.
pub mod host;
/// Single Axum HTTP/1.1 server and principal resolver shared by `norn dev` and `norn serve`.
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod http_server;
/// Compiler identifier parser retained for CLI compatibility.
pub mod intelligence_routes;
/// Agent self-reporting V1: governed issue submission, receipt binding, and root-cause clustering (#407).
pub mod issue_routes;
/// Admission of a cell's full kernel artifact set.
pub mod kernel_set;
/// Resolved layered label catalog read route (`GET /v1/labels`).
pub mod label_routes;
/// Compatibility alias over [`runtime::CellRuntime`] for native local CLI commands.
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod local_cell;
/// Generic MCP catalog and dispatch boundary.
pub mod mcp;
/// NET-ADDR-1: shared internal-address rules for outbound calls.
pub mod net;
/// Compatibility shim for CLI `norn mount`.
pub mod nornfs;
/// HOST-READ-3: object grid query grammar and evaluation.
pub mod object_query;
/// HOST-READ-2: authorized typed object pages and objects.
pub mod object_routes;
/// Typed object records and query page DTOs.
pub mod objects;
/// OpenAPI specification generator.
pub mod openapi;
/// Process-wide content-addressed compiled pack registry.
pub mod pack_registry;
/// Unified fail-closed Cedar/`AccessIR` + privacy policy engine.
pub mod policy;
/// Trusted transport identity seam: verified host JWTs to Norn principals.
pub mod principal;
/// Principal membership helper.
pub mod principal_member;
/// PRIVACY-1/2: server-side projection of marked properties and governed reveals.
pub mod privacy;
/// HOST-PROVISION-1: host-neutral tenant provisioning contract.
pub mod provision;
/// Stable host refusal wire contract.
pub mod refusal;
/// Scoped PDP authority for complete refusal diagnostics.
pub mod refusal_disclosure;
/// Single static route metadata table shared across transports.
pub mod route_table;
/// Authorized definition reads shared by transports.
pub mod routes;
/// Unified portable transport-free cell runtime over any `SqlEngine`.
pub mod runtime;
/// Science operation parser retained for CLI compatibility.
pub mod science_routes;
/// Explicit cell and request scope perimeter.
pub mod scope;
/// Content digest helper retained for cache and seal verification.
pub mod uploads;
/// `GET /v1/views/{viewId}`: live governed `Norn.view` execution.
pub mod view_routes;

pub use clock::{Clock, ManualClock};
pub use policy::{LEGACY_STATIC_KEY_AUTH_METHOD, LocalActor, PolicyEngine, PolicyObjectAccess};
pub use runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest, HttpResponse, LocalCellPacks};

#[cfg(all(test, not(target_arch = "wasm32")))]
extern crate self as norn_api;
#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/support/action_cell.rs"]
mod action_cell;
#[cfg(all(test, not(target_arch = "wasm32")))]
fn hegel_cases(cases: u64) -> hegel::Settings {
    norn_testkit::hegel_settings(cases)
}
#[cfg(all(test, not(target_arch = "wasm32")))]
fn ints<T: hegel::generators::Integer>(lo: T, hi: T) -> hegel::generators::IntegerGenerator<T> {
    hegel::generators::integers().min_value(lo).max_value(hi)
}

#[cfg(feature = "native")]
pub use norn_cell::{
    SqliteColumn, SqliteForeignKey, SqliteSample, SqliteTable, inspect_sqlite, sample_sqlite,
};
