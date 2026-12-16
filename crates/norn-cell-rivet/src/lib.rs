//! `norn-cell-rivet`: unified `RivetKit` actor runtime hosting `CellActor` alongside
//! disaggregated `AnalyticsActor`, `SearchActor`, and `GitRepoActor`.
//!
//! - [`engine`]: `RivetEngine`, the synchronous [`norn_cell::engine::SqlEngine`] over Rivet `SQLite`.
//! - [`thread`]: `CellThread`, the actor's dedicated FIFO cell worker slot.
//! - [`actor`]: `CellActor`, delegating `HTTP` requests directly to [`norn_api::CellRuntime`].
//! - [`blob_store`]: portable [`blob_store::DisaggregatedBlobStore`] and verified `LRU` [`blob_store::DisposableByteCache`].
//! - [`analytics_actor`]: `AnalyticsActor`, disaggregated columnar lake actor with pin-safe `GC`.
//! - [`search_actor`]: `SearchActor`, disaggregated governed hybrid search actor (`NSG2`).
//! - [`git_actor`]: `GitRepoActor`, disaggregated Git Smart `HTTP` actor with Ring-0 push governance.
//! - [`labels`]: `HTTP` `ETag` and `If-None-Match` (`304 Not Modified`) handling for `/v1/labels`.
//! - [`router`]: thin `Axum` `HTTP` router dispatching requests to the scoped specialized actor.
//! - [`alarm`]: durable actor alarm backed by `_norn_host_alarm`.
//! - [`crdt_seal`]: deterministic Ring-1 `CRDT` frontier sealing into immutable `core.Evidence`.

pub mod access;
pub mod actor;
pub mod alarm;
pub mod analytics_actor;
pub mod blob_store;
pub mod config;
pub mod crdt_seal;
pub mod engine;
pub mod git_actor;
pub mod labels;
pub mod router;
pub mod search_actor;
pub mod thread;

/// The `RivetKit` actor registry served by this runner, hosting `CellActor`,
/// `AnalyticsActor`, `SearchActor`, and `GitRepoActor` in one shared runtime.
#[must_use]
pub fn registry() -> rivetkit::Registry {
    let mut registry = rivetkit::Registry::new();
    registry.register_actor::<actor::CellActor>(actor::CELL_ACTOR);
    registry.register_actor::<analytics_actor::AnalyticsActor>(analytics_actor::ANALYTICS_ACTOR);
    registry.register_actor::<search_actor::SearchActor>(search_actor::SEARCH_ACTOR);
    registry.register_actor::<git_actor::GitRepoActor>(git_actor::GIT_REPO_ACTOR);
    registry
}
