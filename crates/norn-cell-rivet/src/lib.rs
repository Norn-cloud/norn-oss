pub mod actor;
pub mod alarm;
pub mod config;
pub mod crdt_seal;
pub mod engine;
pub mod labels;
pub mod router;
pub mod thread;

#[must_use]
pub fn registry() -> rivetkit::Registry {
    let mut registry = rivetkit::Registry::new();
    registry.register_actor::<actor::CellActor>(actor::CELL_ACTOR);
    registry
}
