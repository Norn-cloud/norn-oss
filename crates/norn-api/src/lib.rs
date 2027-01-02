mod access_schema;
pub mod actions;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod auth_lease;
mod auth_lease_core;
pub mod authz;
pub mod cell_definitions;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod cell_restore;
pub mod change_lock;
pub mod clock;
pub mod contracts;
pub mod declared_reads;
pub mod definition_changes;
#[cfg(all(feature = "scenario-harness", not(target_arch = "wasm32")))]
pub mod explore;
pub mod fork_access;
mod fork_access_core;
#[doc = "`pub mod fork_clock`"]
pub mod fork_clock;
mod fork_gate;
mod fork_plan;
#[doc = "`pub mod fork_rebase`"]
pub mod fork_rebase;
pub mod goal_routes;
pub mod host;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod http_server;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod http_wire;
pub mod intelligence_routes;
pub mod kernel_set;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod key_service;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod key_service_core;
pub mod label_routes;
pub mod live;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
pub mod local_cell;
pub mod mcp;
pub mod net;
pub mod nornfs;
pub mod object_query;
pub mod object_routes;
pub mod objects;
pub mod openapi;
pub mod pack_registry;
pub mod personal;
pub mod personal_erase;
pub mod policy;
pub mod principal;
pub mod privacy;
pub mod provision;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod pseudonym_secret;
pub mod refusal;
pub mod refusal_disclosure;
pub mod route_table;
pub mod routes;
pub mod runtime;
pub mod science_routes;
pub mod scope;
#[cfg(not(target_arch = "wasm32"))]
mod seen;
pub mod signed_in;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod socket_host;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod socket_io;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod store_share;
mod text_release_core;
pub mod timer_service;
pub mod uploads;
pub mod view_routes;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod wire;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod wire_order_core;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod ws_frame;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
mod ws_frame_core;
#[cfg(all(feature = "http-server", not(target_arch = "wasm32")))]
pub mod ws_relay;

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
