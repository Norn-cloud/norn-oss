#![doc = " P5: pinned, world-typed snapshot reads."]

use std::marker::PhantomData;

use norn_kernel::read_envelope::DefinitionPin;
use norn_kernel::world::pin::{ForkId, LedgerAnchor, SnapshotPin, WorldId};

use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::model::Model;
use crate::read::{LedgerHead, ObjectRecord, PendingCommand};
use crate::store::{HostStore, MAIN_WORLD};

macro_rules! snapshot_types { ($($item:item)*) => {$($item)*}; }

snapshot_types! {
    #[derive(Debug)] pub enum Main {}
    #[derive(Debug)] pub enum Fork {}
    mod sealed { pub trait Sealed {} impl Sealed for super::Main {} impl Sealed for super::Fork {} }
    pub trait WorldKind: sealed::Sealed { const MAIN: bool; }
    impl WorldKind for Main { const MAIN: bool = true; }
    impl WorldKind for Fork { const MAIN: bool = false; }
    #[derive(Debug)]
    pub struct Snapshot<'tx, W: WorldKind, E: SqlEngine> {
        store: &'tx HostStore<E>, pin: SnapshotPin, head: LedgerHead, world: PhantomData<fn() -> W>,
    }
}

impl<W: WorldKind, E: SqlEngine> Snapshot<'_, W, E> {
    #[must_use]
    pub const fn pin(&self) -> &SnapshotPin {
        &self.pin
    }
    #[must_use]
    pub const fn head(&self) -> &LedgerHead {
        &self.head
    }
    #[must_use]
    pub const fn model(&self) -> &Model {
        self.store.model()
    }
    #[doc = " The object `id` of `object_type` (or a subtype), as of the pin."]
    pub fn object(&self, object_type: &str, id: &str) -> Result<Option<ObjectRecord>, CellError> {
        self.store.read().object(MAIN_WORLD, object_type, id)
    }
}

static FORK_HORIZON_UNSET: LedgerAnchor = LedgerAnchor {
    seq: 0,
    entry_hash: String::new(),
};

impl<E: SqlEngine> Snapshot<'_, Fork, E> {
    #[must_use]
    pub fn horizon(&self) -> &LedgerAnchor {
        match &self.pin.world {
            WorldId::Fork(fork) => fork.base(),
            WorldId::Main => &FORK_HORIZON_UNSET,
        }
    }
}

impl<E: SqlEngine> Snapshot<'_, Main, E> {
    #[doc = " The FIFO outbox head, the next command to claim."]
    pub fn head_command(&self) -> Result<Option<PendingCommand>, CellError> {
        self.store.read().head_command()
    }
    #[doc = " The export record of `commit_seq`, as evidence."]
    pub fn export_record(
        &self,
        commit_seq: u64,
    ) -> Result<Option<crate::export::ExportRecord>, CellError> {
        self.store.export_record(commit_seq)
    }
}

impl<E: SqlEngine> HostStore<E> {
    #[doc = " The typed world this store serves: `Main`, or `Fork`."]
    pub fn world_id(&self) -> Result<WorldId, CellError> {
        let Some(pin) = self.fork_pin() else {
            return Ok(WorldId::Main);
        };
        LedgerAnchor::new(pin.base.seq, pin.base.hash.clone())
            .and_then(|base| ForkId::new(pin.world.clone(), base))
            .map(WorldId::Fork)
            .map_err(|e| CellError::Encoding(format!("fork pin: {e}")))
    }

    #[doc = " Run `read` against one pinned snapshot of world `W`."]
    pub fn snapshot<W: WorldKind, T>(
        &self,
        read: impl FnOnce(&Snapshot<'_, W, E>) -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        let world = self.world_id()?;
        if world.is_main() != W::MAIN {
            return Err(CellError::SnapshotWorldMismatch {
                expected: if W::MAIN { "main" } else { "a fork" },
                found: world.encode(),
            });
        }
        self.conn.transaction(|| {
            let cell = self.cell_id()?.ok_or_else(|| {
                CellError::Encoding("unqualified history cannot pin a snapshot".to_owned())
            })?;
            let (head, installed) = (
                self.verified_head()?,
                self.read().installed_definitions(None)?,
            );
            if let Some(d) = &installed
                && d.model_hash != self.model().model_hash()
            {
                return Err(CellError::SchemaMismatch {
                    expected: self.model().model_hash().to_owned(),
                    found: d.model_hash.clone(),
                });
            }
            let definitions = DefinitionPin {
                version: installed.as_ref().map_or(0, |d| d.version),
                model_hash: self.model().model_hash().to_owned(),
                admission_receipt: installed.map(|d| d.receipt_sha256),
            };
            read(&Snapshot {
                store: self,
                pin: SnapshotPin {
                    cell,
                    world,
                    revision: head.commits,
                    definitions,
                },
                head,
                world: PhantomData,
            })
        })
    }
}
