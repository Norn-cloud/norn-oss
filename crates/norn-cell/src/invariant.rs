#![doc = " Always-on cell-scoped invariant enforcement."]

use crate::engine::{SqlEngine, params};
use crate::read::to_u64;
use crate::system::{DEFINITION_ACTIVE, DEFINITION_VERSION, RECEIPT};
use crate::{CellError, HostStore, Model, Receipt};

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
    #[cold]
    #[inline(never)]
    pub fn enforce_invariant_failed(
        &self,
        id: &'static str,
        detail: impl Into<String>,
    ) -> Result<(), CellError> {
        Err(Self::quarantine_invariant_violation(id, detail.into()))
    }

    #[cold]
    #[inline(never)]
    pub fn enforce_invariant_failed_fmt(
        &self,
        id: &'static str,
        args: std::fmt::Arguments<'_>,
    ) -> Result<(), CellError> {
        Err(Self::quarantine_invariant_violation(
            id,
            std::fmt::format(args),
        ))
    }

    #[cold]
    #[inline(never)]
    fn quarantine_invariant_violation(id: &'static str, detail: String) -> CellError {
        tracing::error!(invariant_id = id, %detail, "cell invariant violated");
        CellError::InvariantViolation { id, detail }
    }
}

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
