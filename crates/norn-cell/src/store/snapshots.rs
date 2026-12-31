use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use super::HostStore;
use crate::engine::{ReaderSource, SqlEngine};
use crate::{CellError, Model};

pub type DefinitionsIdentity = Option<(u64, String)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StoreVersion {
    opened: u64,
    changes: u64,
    commit: u64,
}

impl StoreVersion {
    #[must_use]
    pub fn is_newer_than(self, other: Self) -> bool {
        self.opened == other.opened && (self.changes, self.commit) > (other.changes, other.commit)
    }

    #[must_use]
    pub const fn commit(self) -> u64 {
        self.commit
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Served {
    model: Model,
    identity: DefinitionsIdentity,
}

#[derive(Debug, Clone)]
pub struct SnapshotSource {
    engine: ReaderSource,
    served: Arc<Mutex<Option<Served>>>,
    catalog: Arc<Mutex<Option<crate::disclosure::CachedCatalog>>>,
    counts: crate::kept_count::ShownCounts,
}

fn moved() -> CellError {
    CellError::ComputeRefused("object.snapshot_moved")
}

impl<E: SqlEngine> HostStore<E> {
    #[must_use]
    pub fn snapshots(&self) -> Option<SnapshotSource> {
        if self.fork.is_some() {
            return None;
        }
        let engine = self.conn.reader_source()?;
        self.serve_model();
        let counts = Arc::clone(&self.shown_counts);
        self.show_counts();
        Some(SnapshotSource {
            engine,
            counts,
            served: Arc::clone(&self.served),
            catalog: Arc::clone(&self.disclosure_catalog),
        })
    }

    pub(crate) fn serve_model(&self) {
        let served = self
            .read()
            .active_definitions_identity()
            .ok()
            .map(|identity| Served {
                model: self.model.clone(),
                identity,
            });
        *self.served.lock().unwrap_or_else(PoisonError::into_inner) = served;
    }

    pub fn version(&self) -> Result<Option<StoreVersion>, CellError> {
        let reader = self.read();
        let commit = reader.head_commit_seq()?;
        Ok(reader
            .database_revision()?
            .map(|(changes, opened)| StoreVersion {
                opened,
                changes,
                commit,
            }))
    }

    #[must_use]
    pub fn snapshot_expired(&self) -> bool {
        self.conn.snapshot_expired()
    }

    #[must_use]
    pub fn end_snapshot(&self) -> bool {
        self.conn.end_snapshot()
    }
}

impl SnapshotSource {
    pub fn connect<E: SqlEngine>(&self) -> Result<HostStore<E>, CellError> {
        let served = self.served()?;
        let mut store = HostStore::unverified(E::open_reader(&self.engine)?, served.model);
        store.disclosure_catalog = Arc::clone(&self.catalog);
        store.shown_counts = Arc::clone(&self.counts);
        Ok(store)
    }

    fn served(&self) -> Result<Served, CellError> {
        self.served
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .ok_or_else(moved)
    }

    pub fn begin<E: SqlEngine>(
        &self,
        store: &mut HostStore<E>,
        longest: Duration,
    ) -> Result<DefinitionsIdentity, CellError> {
        let served = self.served()?;
        store.model = served.model;
        store.conn.begin_snapshot(longest)?;
        match store.read().active_definitions_identity() {
            Ok(identity) if identity == served.identity => Ok(identity),
            Ok(_) => {
                let _usable = store.conn.end_snapshot();
                Err(moved())
            }
            Err(error) => {
                let expired = store.conn.snapshot_expired();
                let _usable = store.conn.end_snapshot();
                Err(if expired {
                    CellError::ComputeRefused("object.read_expired")
                } else {
                    error
                })
            }
        }
    }
}
