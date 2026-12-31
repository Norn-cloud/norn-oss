use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use crate::CellError;

#[derive(Debug, Default)]
pub struct StoreState {
    turn: RwLock<()>,
    first: u64,
    opened: AtomicU64,
    changes: AtomicU64,
}

#[derive(Debug, Clone)]
pub struct ReaderSource {
    pub(crate) path: PathBuf,
    pub(crate) state: Arc<StoreState>,
    pub(crate) checkpoint_key: Option<crate::open_checkpoint::CheckpointKey>,
}

pub(crate) const fn snapshot_unavailable() -> CellError {
    CellError::ComputeRefused("object.snapshot_unavailable")
}

impl StoreState {
    pub(crate) fn opened_as(opened: u64) -> Self {
        Self {
            turn: RwLock::default(),
            first: opened,
            opened: AtomicU64::new(opened),
            changes: AtomicU64::new(0),
        }
    }

    pub(crate) fn publishing(&self) -> RwLockWriteGuard<'_, ()> {
        self.turn.write().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn opening(&self) -> RwLockReadGuard<'_, ()> {
        self.turn.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn raise(&self) {
        self.changes.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn opened(&self) -> u64 {
        self.opened.load(Ordering::Acquire)
    }

    pub(crate) fn edited_outside(&self) -> bool {
        self.opened() != self.first
    }

    pub(crate) fn changed_outside(&self, before: u64, opened: u64) -> bool {
        self.opened
            .compare_exchange(before, opened, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(crate) fn changes(&self) -> u64 {
        self.changes.load(Ordering::Acquire)
    }
}
