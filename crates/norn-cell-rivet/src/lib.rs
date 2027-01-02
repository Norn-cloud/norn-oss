#![doc = module_path!()]

#[doc = "`pub mod access`"]
pub mod access;
#[doc = "`pub mod actor`"]
pub mod actor;
#[doc = "`pub mod agent_actor`"]
pub mod agent_actor;
#[doc = "`pub mod alarm`"]
pub mod alarm;
#[doc = "`pub mod analytics_actor`"]
pub mod analytics_actor;
#[doc = "`pub mod blob_store`"]
pub mod blob_store;
mod blob_upload_core;
#[doc = "`pub mod config`"]
pub mod config;
mod cover;
mod disclosure_cache;
mod disclosure_reuse;
#[doc = "`pub mod engine`"]
pub mod engine;
#[doc = "`pub mod fork_core`"]
pub mod fork_core;
#[doc = "`pub mod fork_host`"]
pub mod fork_host;
#[doc = "`pub mod fork_registry`"]
pub mod fork_registry;
#[doc = "`pub mod home`"]
pub mod home;
mod ignored_rule;
#[doc = "`pub mod labels`"]
pub mod labels;
mod live;
mod live_delivery;
mod live_route;
#[doc = "`pub mod meaning`"]
pub mod meaning;
mod meaning_core;
#[doc = "`pub mod meaning_endpoint`"]
pub mod meaning_endpoint;
#[doc = "`pub mod readiness`"]
pub mod readiness;
#[doc = "`pub mod router`"]
pub mod router;
#[doc = "`pub mod search_actor`"]
pub mod search_actor;
pub(crate) mod search_follow;
mod seat_core;
#[doc = "`pub mod services`"]
pub mod services;
#[doc = "`pub mod thread`"]
pub mod thread;
#[doc = "`pub mod work_fence`"]
pub mod work_fence;

use services::{ActorKind, StorageServices};

#[must_use]
#[doc = "`pub fn registry() -> rivetkit::Registry`"]
pub fn registry() -> rivetkit::Registry {
    registry_with_storage(StorageServices::default())
}

#[must_use]
#[doc = "`pub fn registry_with_storage(services: StorageServices) -> rivetkit::Registry`"]
pub fn registry_with_storage(services: StorageServices) -> rivetkit::Registry {
    let mut registry = rivetkit::Registry::new();
    for actor in services.actors() {
        match actor {
            ActorKind::Cell => registry.register_actor::<actor::CellActor>(actor::CELL_ACTOR),
            ActorKind::Analytics => registry.register_actor::<analytics_actor::AnalyticsActor>(
                analytics_actor::ANALYTICS_ACTOR,
            ),
            ActorKind::Search => {
                registry.register_actor::<search_actor::SearchActor>(search_actor::SEARCH_ACTOR)
            }
            ActorKind::Agent => {
                registry.register_actor::<agent_actor::AgentActor>(agent_actor::AGENT_ACTOR)
            }
        };
    }
    registry
}

#[cfg(test)]
fn check_oracle<T, E>(
    domain: impl IntoIterator<Item = T>,
    law: impl FnMut(T) -> Result<(), E>,
) -> Result<(), E> {
    let mut cases = domain.into_iter().peekable();
    assert!(cases.peek().is_some(), "empty oracle domain");
    cases.try_for_each(law)
}
