//! `norn-cell-rivet`: ultra-thin Rivet actor adapter over [`norn_api::CellRuntime`].
//!
//! - [`engine`]: `RivetEngine`, the synchronous [`norn_cell::engine::SqlEngine`] over Rivet `SQLite`.
//! - [`thread`]: `CellThread`, the actor's dedicated FIFO cell worker slot.
//! - [`actor`]: `CellActor`, delegating HTTP requests directly to [`norn_api::CellRuntime`].
//! - [`labels`]: HTTP `ETag` and `If-None-Match` (`304 Not Modified`) handling for `/v1/labels`.
//! - [`router`]: thin Axum HTTP router forwarding requests to the scoped `CellActor`.
//! - [`alarm`]: durable actor alarm backed by `_norn_host_alarm`.
//! - [`crdt_seal`]: deterministic Ring-1 CRDT frontier sealing into immutable `core.Evidence`.

pub mod actor;
pub mod alarm;
pub mod config;
pub mod crdt_seal;
pub mod engine;
pub mod labels;
pub mod router;
pub mod thread;

/// The `RivetKit` actor registry served by this runner.
#[must_use]
pub fn registry() -> rivetkit::Registry {
    let mut registry = rivetkit::Registry::new();
    registry.register_actor::<actor::CellActor>(actor::CELL_ACTOR);
    registry
}
