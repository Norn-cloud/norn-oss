#![doc = " Typed world identity and the outbox lifecycle (Ring 0)."]
#![doc = ""]
#![doc = " - [`outbox`](crate::world::outbox): the outbox command lifecycle as one total, pure"]
#![doc = "   transition function ([`step`](crate::world::outbox::step)), the [`Queue`](crate::world::outbox::Queue) a command"]
#![doc = "   waits in, and the generation-free [`OperationKey`](crate::world::outbox::OperationKey)."]
#![doc = " - [`pin`](crate::world::pin): the typed [`WorldId`](crate::world::pin::WorldId) (`Main` or a fork bound to"]
#![doc = "   its base anchor), the [`SnapshotPin`](crate::world::pin::SnapshotPin) every pinned read carries, and"]
#![doc = "   [`Bounded`](crate::world::pin::Bounded), which keeps a truncated answer distinct from a complete"]
#![doc = "   one."]

pub mod outbox;
pub mod outbox_ledger;
pub mod pin;
