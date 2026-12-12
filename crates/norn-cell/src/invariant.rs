//! Always-on cell-scoped invariant enforcement and quarantine fencing.
//!
//! Workspace policy forbids raw `panic!` in production code (`clippy::panic = "deny"`).
//! When a cell-level invariant fails in debug or release builds,
//! [`crate::norn_cell_invariant!`] and [`HostStore::enforce_invariant`] fence only
//! that single tenant cell and return [`CellError::InvariantViolation`] so one broken
//! tenant cell never crashes a shared host isolate and never silently degrades.

use crate::engine::{SqlEngine, params};
use crate::read::to_u64;
use crate::system::{DEFINITION_ACTIVE, DEFINITION_VERSION, RECEIPT};
use crate::{CellError, GuardedError, HostStore, Model, Receipt};

/// Always-on cell invariant check evaluated in both debug and release builds.
///
/// When `$cond` is `false`, this fences only `$store` (in memory and durably in
/// `_norn_meta` when outside an active transaction) and returns
/// `Err(CellError::InvariantViolation { .. }.into())` via `?` without panicking
/// the host isolate.
#[macro_export]
macro_rules! norn_cell_invariant {
    ($store:expr, $cond:expr, $id:expr $(,)?) => {
        if !($cond) {
            ($store).enforce_invariant_failed($id, ::core::stringify!($cond))?;
        }
    };
    ($store:expr, $cond:expr, $id:expr, $($arg:tt)+) => {
        if !($cond) {
            ($store).enforce_invariant_failed_fmt($id, ::core::format_args!($($arg)+))?;
        }
    };
}

impl<E: SqlEngine> HostStore<E> {
    /// Always-on invariant check for this tenant cell.
    ///
    /// Evaluated unconditionally in both debug and release builds. When
    /// `condition` is `false`, fences only this cell and returns
    /// [`CellError::InvariantViolation`] without panicking the host isolate.
    ///
    /// # Errors
    /// [`CellError::InvariantViolation`] when `condition` is `false`.
    pub fn enforce_invariant(
        &self,
        condition: bool,
        id: &'static str,
        detail: impl Into<String>,
    ) -> Result<(), CellError> {
        if condition {
            return Ok(());
        }
        Err(self.quarantine_invariant_violation(id, detail.into()))
    }

    /// Cold failure entry point used by [`crate::norn_cell_invariant!`].
    #[cold]
    #[inline(never)]
    pub fn enforce_invariant_failed(
        &self,
        id: &'static str,
        detail: impl Into<String>,
    ) -> Result<(), CellError> {
        Err(self.quarantine_invariant_violation(id, detail.into()))
    }

    /// Cold formatted failure entry point used by [`crate::norn_cell_invariant!`].
    #[cold]
    #[inline(never)]
    pub fn enforce_invariant_failed_fmt(
        &self,
        id: &'static str,
        args: std::fmt::Arguments<'_>,
    ) -> Result<(), CellError> {
        Err(self.quarantine_invariant_violation(id, std::fmt::format(args)))
    }

    #[cold]
    #[inline(never)]
    fn record_fence(&self, id: &'static str, detail: &str, context: &str) {
        let finding = format!("invariant violation [{id}]: {detail}");
        match crate::open_checkpoint::fence_durably(&self.conn, &finding) {
            Ok(()) => {
                if let Ok(mut scrub) = self.scrub.try_borrow_mut() {
                    scrub.record_durable_fence(finding);
                }
            }
            Err(fence_error) => {
                tracing::warn!(invariant_id = id, %fence_error, "{context}");
                if let Ok(mut scrub) = self.scrub.try_borrow_mut() {
                    scrub.fence_pending(finding);
                }
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn quarantine_invariant_violation(&self, id: &'static str, detail: String) -> CellError {
        tracing::error!(
            invariant_id = id,
            %detail,
            "cell invariant violated; fencing cell"
        );
        self.record_fence(
            id,
            &detail,
            "cell invariant: immediate durable fence write deferred",
        );
        CellError::InvariantViolation { id, detail }
    }

    /// Persist a durable fence after a rolling-back transaction aborted on
    /// [`CellError::InvariantViolation`].
    #[cold]
    #[inline(never)]
    pub(crate) fn persist_invariant_fence(&self, id: &'static str, detail: &str) {
        self.record_fence(
            id,
            detail,
            "cell invariant: durable fence persistence failed after rollback",
        );
    }

    /// Persist the durable fence outside a rolled-back transaction when a cell
    /// operation aborts with [`CellError::InvariantViolation`].
    pub(crate) fn fence_on_invariant(&self, error: CellError) -> CellError {
        if let CellError::InvariantViolation { id, ref detail } = error {
            self.persist_invariant_fence(id, detail);
        }
        error
    }

    /// Persist the durable fence outside the rolled-back transaction when a
    /// guarded commit aborts with [`CellError::InvariantViolation`].
    pub(crate) fn fence_on_guarded_invariant<X>(&self, error: GuardedError<X>) -> GuardedError<X> {
        if let GuardedError::Store(CellError::InvariantViolation { id, ref detail }) = error {
            self.persist_invariant_fence(id, detail);
        }
        error
    }
}

/// Paired post-open invariant checks ensuring the opened store's active
/// definitions and commit head agree with the loaded model.
pub(crate) fn check_open<E: SqlEngine>(
    store: &HostStore<E>,
    verified_commits: u64,
) -> Result<(), CellError> {
    if let Some(active) = HostStore::<E>::read_active_definitions(&store.conn)? {
        crate::norn_cell_invariant!(
            store,
            active.model_hash == store.model.model_hash()
                && active.ddl_hash == store.model.ddl_hash(),
            "CELL-OPEN-MODEL-1",
            "active definitions model/ddl mismatch on open: active=({}/{}) store=({}/{})",
            active.model_hash,
            active.ddl_hash,
            store.model.model_hash(),
            store.model.ddl_hash()
        );
        crate::norn_cell_invariant!(
            store,
            active.commit_seq <= verified_commits,
            "CELL-OPEN-COMMIT-1",
            "active definitions commit_seq {} exceeds verified head commits {verified_commits}",
            active.commit_seq
        );
    }
    Ok(())
}

/// Paired post-commit invariant checks ensuring commit sequence advances
/// monotonically by 1 and active definitions agree with the commit model.
pub(crate) fn check_commit<E: SqlEngine>(
    store: &HostStore<E>,
    commit_model: &Model,
    old_commits: u64,
    receipt: &Receipt,
) -> Result<(), CellError> {
    crate::norn_cell_invariant!(
        store,
        old_commits.checked_add(1) == Some(receipt.body.commit_seq),
        "CELL-COMMIT-HEAD-1",
        "commit sequence did not advance by 1: old={old_commits} new={}",
        receipt.body.commit_seq
    );
    let persisted_head: i64 = store.conn.query_row(
        &format!("SELECT COALESCE(MAX(\"commit_seq\"), 0) FROM \"{RECEIPT}\""),
        params![],
        |row| row.get(0),
    )?;
    let persisted_commits = to_u64(persisted_head, "commit_seq")?;
    crate::norn_cell_invariant!(
        store,
        persisted_commits == receipt.body.commit_seq,
        "CELL-COMMIT-HEAD-2",
        "persisted receipt head {persisted_commits} disagrees with receipt commit_seq {}",
        receipt.body.commit_seq
    );
    let active_hashes: Option<(String, String)> = store.conn.query_optional(
        &format!(
            "SELECT v.\"model_hash\", v.\"ddl_hash\" \
             FROM \"{DEFINITION_ACTIVE}\" a \
             JOIN \"{DEFINITION_VERSION}\" v ON v.\"version\" = a.\"version\" \
             WHERE a.\"id\" = 1"
        ),
        params![],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if let Some((model_hash, ddl_hash)) = active_hashes {
        crate::norn_cell_invariant!(
            store,
            model_hash == commit_model.model_hash() && ddl_hash == commit_model.ddl_hash(),
            "CELL-COMMIT-MODEL-1",
            "active definitions model/ddl mismatch on commit {}: active=({model_hash}/{ddl_hash}) commit=({}/{})",
            receipt.body.commit_seq,
            commit_model.model_hash(),
            commit_model.ddl_hash()
        );
    }
    Ok(())
}
