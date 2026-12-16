//! `norn-cell-rivet`: unified `RivetKit` actor runtime hosting `CellActor` alongside
//! disaggregated `AnalyticsActor`, `SearchActor`, and `GitRepoActor`.

pub mod access;
/// Scoped cell requests and alarm delivery.
pub mod actor;
/// Durable alarms backed by `_norn_host_alarm`.
pub mod alarm;
pub mod analytics_actor;
pub mod blob_store;
/// Runner authentication and tenant scope validation.
pub mod config;
/// Deterministic frontier sealing into `core.Evidence`.
pub mod crdt_seal;
/// Synchronous SQL adapter for Rivet SQLite.
pub mod engine;
pub mod git_actor;
/// Conditional HTTP responses for `/v1/labels`.
pub mod labels;
pub mod router;
pub mod search_actor;
/// Cell worker scheduling and ingress limits.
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
