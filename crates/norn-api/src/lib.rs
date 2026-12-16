#![doc = " Unified portable Norn cell runtime, HTTP server, and core API contracts."]

#[doc = " Governed v2 action contracts and execution (`/v2/actions/{id}`)."]
pub mod actions;
#[doc = " Default-deny server authorization for host operations and kernel action requests."]
pub mod authz;
#[doc = " HOST-INSTALL-1: plan and apply a running cell's kernel definitions."]
pub mod cell_definitions;
#[doc = " Native operator backup, restore, diagnosis, and transparency proof verification."]
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod cell_restore;
#[doc = " Deterministic and wall-clock traits for cell hosts."]
pub mod clock;
#[doc = " Core wire schema contracts."]
pub mod contracts;
#[doc = " Shared declared entity read-policy compiler and evaluator."]
pub mod declared_reads;
#[doc = " Compatibility shim for CLI explore commands."]
#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
pub mod explore;
#[doc = " Shared cell and definition epoch."]
pub mod host;
#[doc = " Single Axum HTTP/1.1 server and principal resolver shared by `norn dev` and `norn serve`."]
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod http_server;
#[doc = " Compiler identifier parser retained for CLI compatibility."]
pub mod intelligence_routes;
#[doc = " Agent self-reporting V1: governed issue submission, receipt binding, and root-cause clustering (#407)."]
pub mod issue_routes;
#[doc = " Admission of a cell's full kernel artifact set."]
pub mod kernel_set;
#[doc = " Resolved layered label catalog read route (`GET /v1/labels`)."]
pub mod label_routes;
#[doc = " Compatibility alias over [`runtime::CellRuntime`] for native local CLI commands."]
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod local_cell;
#[doc = " Generic MCP catalog and dispatch boundary."]
pub mod mcp;
#[doc = " NET-ADDR-1: shared internal-address rules for outbound calls."]
pub mod net;
#[doc = " Compatibility shim for CLI `norn mount`."]
pub mod nornfs;
#[doc = " HOST-READ-3: object grid query grammar and evaluation."]
pub mod object_query;
#[doc = " HOST-READ-2: authorized typed object pages and objects."]
pub mod object_routes;
#[doc = " Typed object records and query page DTOs."]
pub mod objects;
#[doc = " OpenAPI specification generator."]
pub mod openapi;
#[doc = " Process-wide content-addressed compiled pack registry."]
pub mod pack_registry;
#[doc = " Unified fail-closed Cedar/`AccessIR` + privacy policy engine."]
pub mod policy;
#[doc = " Trusted transport identity seam: verified host JWTs to Norn principals."]
pub mod principal;
#[doc = " Principal membership helper."]
pub mod principal_member;
#[doc = " PRIVACY-1/2: server-side projection of marked properties and governed reveals."]
pub mod privacy;
#[doc = " HOST-PROVISION-1: host-neutral tenant provisioning contract."]
pub mod provision;
#[doc = " Stable host refusal wire contract."]
pub mod refusal;
#[doc = " Scoped PDP authority for complete refusal diagnostics."]
pub mod refusal_disclosure;
#[doc = " Single static route metadata table shared across transports."]
pub mod route_table;
#[doc = " Authorized definition reads shared by transports."]
pub mod routes;
#[doc = " Unified portable transport-free cell runtime over any `SqlEngine`."]
pub mod runtime;
#[doc = " Science operation parser retained for CLI compatibility."]
pub mod science_routes;
#[doc = " Explicit cell and request scope perimeter."]
pub mod scope;
#[doc = " Content digest helper retained for cache and seal verification."]
pub mod uploads;
#[doc = " `GET /v1/views/{viewId}`: live governed `Norn.view` execution."]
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
