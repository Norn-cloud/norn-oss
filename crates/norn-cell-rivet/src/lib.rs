//! `norn-cell-rivet`: one tenant cell per Rivet actor.
//!
//! Ring 1 host perimeter, the third host behind the `SqlEngine` + `CellHost`
//! seam next to the native host and the Durable Object host
//! (`norn-cell-do`). The cell's `SQLite` is the actor's own, on Rivet's VFS in
//! this process (`RivetKit` 3.1.1 `sqlite-local`); the request layer is
//! `norn-cell-do`'s `Tenant` and `server` dispatch, unchanged.
//!
//! - [`engine`]: `RivetEngine`, the synchronous seam over the actor's `SQLite`.
//! - [`thread`]: the actor's cell thread, the cell's writer lock.
//! - [`core`]: one opened cell, the native counterpart of `NornCell`.
//! - [`actor`]: the cell actor (`Cell` and `wake.mjs` of the Worker).
//! - [`alarm`]: the actor's durable alarm and kept scope.
//! - [`live`]: live subscriptions (`subscribe.mjs`).
//! - [`router`]: the public router (the Worker's default export).
//! - [`gate`]: the router's host-token check before anything reaches a cell.
//! - `jwks`: the issuer's key document, fetched once for the actors and the gate.
//! - [`config`]: the pinned configuration.
//! - [`olap`]: external sidecar and embedded `DataFusion` analytics dispatch.
//! - [`session`]: universal governed `SessionActor` (CRDT, presence, connector, stream).
//! - [`telemetry`]: pluggable IFC-safe telemetry sinks (`PostHogSink`, `NornEventSink`).
//! - [`web_fetch`]: the governed `norn_web_fetch` tool's pinned, capped transport.
//! - `conformance` (feature): the host conformance seams and probe actor.

pub mod actor;
pub mod alarm;
pub mod config;
#[cfg(feature = "conformance")]
pub mod conformance;
pub mod core;
pub mod egress;
pub mod engine;
mod fork;
pub mod gate;
mod jwks;
pub mod live;
pub mod olap;
pub mod router;
pub mod search_repo;
pub mod session;
pub mod telemetry;
pub mod thread;
pub mod web_fetch;

use norn_api::scope::CellScope;

/// The conformance suite's synthetic scope (`org_demo/analytics`).
#[must_use]
pub fn synthetic_scope() -> CellScope {
    CellScope {
        org_id: "org_demo".to_owned(),
        environment_id: "analytics".to_owned(),
    }
}

/// Whether `scope` is the synthetic scope.
#[must_use]
pub fn conformance_scope(scope: &CellScope) -> bool {
    *scope == synthetic_scope()
}

/// The probe actor's name (served only by conformance builds).
#[must_use]
pub const fn conformance_probe_actor() -> &'static str {
    "probe"
}

/// The registry this host serves: the cell actor, the universal session actor,
/// and the probe actor in conformance builds.
#[must_use]
pub fn registry() -> rivetkit::Registry {
    let mut registry = rivetkit::Registry::new();
    registry.register_actor::<actor::CellActor>(actor::CELL_ACTOR);
    registry.register_actor::<search_repo::SearchRepoActor>(search_repo::SEARCH_REPO_ACTOR);
    registry.register_actor::<session::SessionActor>(session::SESSION_ACTOR);
    #[cfg(feature = "conformance")]
    registry.register_actor::<conformance::ProbeActor>(conformance::PROBE_ACTOR);
    registry
}
