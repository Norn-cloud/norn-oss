#![doc = " Bounded periodic `PASSIVE` WAL checkpoint coordinator for durable `norn serve`."]
#![doc = ""]
#![doc = " Tracks committed writes atomically off the critical path so the background"]
#![doc = " maintenance thread folds WAL frames with `PRAGMA wal_checkpoint(PASSIVE)`"]
#![doc = " without stalling concurrent readers or writers, keeping the shutdown"]
#![doc = " `TRUNCATE` fast and bounded."]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use norn_api::local_cell::{LocalCell, WalCheckpoint};

use super::serve::log;

#[doc = " Committed writes between automatic non-blocking `PASSIVE` WAL checkpoints."]
pub(super) const WAL_CHECKPOINT_WRITE_THRESHOLD: u64 = 64;
#[doc = " Maximum interval between `PASSIVE` WAL checkpoints while writes are pending."]
pub(super) const WAL_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(5);

#[doc = " Scheduling policy for bounded periodic `PASSIVE` WAL checkpoints."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WalCheckpointPolicy {
    pub(super) write_threshold: u64,
    pub(super) interval: Duration,
}

impl WalCheckpointPolicy {
    pub(super) const fn default_serve() -> Self {
        Self {
            write_threshold: WAL_CHECKPOINT_WRITE_THRESHOLD,
            interval: WAL_CHECKPOINT_INTERVAL,
        }
    }

    pub(super) fn should_checkpoint(self, pending_writes: u64, elapsed: Duration) -> bool {
        pending_writes > 0 && (pending_writes >= self.write_threshold || elapsed >= self.interval)
    }
}

#[doc = " Non-blocking WAL checkpoint coordinator for durable `norn serve`."]
pub(super) struct WalCheckpointer {
    policy: WalCheckpointPolicy,
    pending_writes: AtomicU64,
    last_checkpoint: Mutex<Instant>,
}

impl WalCheckpointer {
    pub(super) fn new(policy: WalCheckpointPolicy) -> Self {
        Self {
            policy,
            pending_writes: AtomicU64::new(0),
            last_checkpoint: Mutex::new(Instant::now()),
        }
    }

    #[doc = " Record one committed write; returns `true` when the write-count threshold"]
    #[doc = " has been reached and the maintenance thread should wake immediately."]
    pub(super) fn record_write(&self) -> bool {
        let count = self
            .pending_writes
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1);
        count >= self.policy.write_threshold
    }

    #[doc = " Run a non-blocking `PASSIVE` WAL checkpoint if the policy says one is due."]
    pub(super) fn maybe_checkpoint(
        &self,
        cell: &LocalCell,
    ) -> Option<Result<WalCheckpoint, String>> {
        self.maybe_checkpoint_with(|| {
            cell.checkpoint_wal_passive()
                .map_err(|refusal| refusal.message)
        })
    }

    pub(super) fn maybe_checkpoint_with<F>(&self, run: F) -> Option<Result<WalCheckpoint, String>>
    where
        F: FnOnce() -> Result<WalCheckpoint, String>,
    {
        let pending = self.pending_writes.load(Ordering::Acquire);
        if pending == 0 {
            return None;
        }
        let elapsed = self
            .last_checkpoint
            .lock()
            .map_or(Duration::ZERO, |last| last.elapsed());
        if !self.policy.should_checkpoint(pending, elapsed) {
            return None;
        }
        let drained = self.pending_writes.swap(0, Ordering::AcqRel);
        if drained == 0 {
            return None;
        }
        let outcome = run();
        match &outcome {
            Ok(stats) => {
                if stats.busy || stats.log_frames > stats.checkpointed_frames {
                    self.pending_writes.fetch_max(1, Ordering::AcqRel);
                }
                if let Ok(mut last) = self.last_checkpoint.lock() {
                    *last = Instant::now();
                }
            }
            Err(err) => {
                self.pending_writes.fetch_add(drained, Ordering::AcqRel);
                log(&format!(
                    "norn serve: passive WAL checkpoint skipped: {err}"
                ));
            }
        }
        Some(outcome)
    }

    #[cfg(test)]
    pub(super) fn pending_writes(&self) -> u64 {
        self.pending_writes.load(Ordering::Acquire)
    }
}
