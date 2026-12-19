#![doc = module_path!()]

#[doc = "`pub mod access`"]
pub mod access;
#[doc = "`pub mod actor`"]
pub mod actor;
#[doc = "`pub mod alarm`"]
pub mod alarm;
#[doc = "`pub mod analytics_actor`"]
pub mod analytics_actor;
#[doc = "`pub mod blob_store`"]
pub mod blob_store;
#[doc = "`pub mod config`"]
pub mod config;
#[doc = "`pub mod crdt_seal`"]
pub mod crdt_seal;
#[doc = "`pub mod engine`"]
pub mod engine;
#[doc = "`pub mod git_actor`"]
pub mod git_actor;
#[doc = "`pub mod labels`"]
pub mod labels;
#[doc = "`pub mod router`"]
pub mod router;
#[doc = "`pub mod search_actor`"]
pub mod search_actor;
#[doc = "`pub mod thread`"]
pub mod thread;

#[must_use]
#[doc = "`pub fn registry() -> rivetkit::Registry`"]
pub fn registry() -> rivetkit::Registry {
    registry_with_git_hosting(false)
}

#[must_use]
#[doc = "`pub fn registry_with_git_hosting(enabled: bool) -> rivetkit::Registry`"]
pub fn registry_with_git_hosting(enabled: bool) -> rivetkit::Registry {
    let mut registry = rivetkit::Registry::new();
    registry.register_actor::<actor::CellActor>(actor::CELL_ACTOR);
    registry.register_actor::<analytics_actor::AnalyticsActor>(analytics_actor::ANALYTICS_ACTOR);
    registry.register_actor::<search_actor::SearchActor>(search_actor::SEARCH_ACTOR);
    if enabled {
        registry.register_actor::<git_actor::GitRepoActor>(git_actor::GIT_REPO_ACTOR);
    }
    registry
}
