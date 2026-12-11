//! Snapshot-pinned store locks shared by object collection queries, indexed
//! grid pages, and live v2 views.

use norn_cell::{
    CellStore, StoreReader,
    engine::{ReadIsolation, SqlEngine},
};

use crate::host::DevHost;
use crate::refusal::Refusal;

use super::{ObjectAccess, snapshot_moved, snapshot_unavailable};

/// The cell's version: the receipt head and, when revisioned, the database revision.
pub(crate) fn version_of<E: SqlEngine>(
    reader: &StoreReader<'_, E>,
) -> Result<(u64, Option<(u64, u64)>), Refusal> {
    let revision = match reader.read_isolation() {
        ReadIsolation::Revisioned => Some(
            reader
                .database_revision()
                .map_err(Refusal::host)?
                .ok_or_else(snapshot_unavailable)?,
        ),
        ReadIsolation::ExclusiveSynchronous => None,
    };
    Ok((reader.head_commit_seq().map_err(Refusal::host)?, revision))
}

/// Read one locked section at `start` (the first section fixes it): the
/// version before and after the read must both equal it.
pub(crate) fn locked<E: SqlEngine, T>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    read: impl FnOnce(&StoreReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    locked_store(host, access, start, |_store, reader| read(reader))
}

/// Read one locked section with both the store and its reader pinned to `start`.
pub(crate) fn locked_store<E: SqlEngine, T>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    read: impl FnOnce(&CellStore<E>, &StoreReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let cell = host.cell()?;
    let store = cell.store();
    let reader = store.read();
    let version = version_of(&reader)?;
    if access
        .read_version()
        .is_some_and(|expected| expected != version)
        || *start.get_or_insert(version) != version
    {
        return Err(snapshot_moved());
    }
    access.within_snapshot();
    let value = read(store, &reader)?;
    if version_of(&reader)? != version {
        return Err(snapshot_moved());
    }
    Ok(value)
}
