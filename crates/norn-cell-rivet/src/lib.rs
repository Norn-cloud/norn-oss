#![doc = module_path!()]

#[doc = "`pub mod actor`"]
pub mod actor;
#[doc = "`pub mod alarm`"]
pub mod alarm;
#[doc = "`pub mod config`"]
pub mod config;
#[doc = "`pub mod crdt_seal`"]
pub mod crdt_seal;
#[doc = "`pub mod engine`"]
pub mod engine;
#[doc = "`pub mod labels`"]
pub mod labels;
#[doc = "`pub mod router`"]
pub mod router;
#[doc = "`pub mod thread`"]
pub mod thread;

#[must_use]
#[doc = "`pub fn registry() -> rivetkit::Registry`"]
pub fn registry() -> rivetkit::Registry {
    let mut registry = rivetkit::Registry::new();
    registry.register_actor::<actor::CellActor>(actor::CELL_ACTOR);
    registry
}
