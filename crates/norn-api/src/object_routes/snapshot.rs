use norn_cell::{
    HostReader, HostStore,
    engine::{ReadIsolation, SqlEngine},
};

use crate::host::DevHost;
use crate::refusal::Refusal;

use super::{ObjectAccess, snapshot_moved, snapshot_unavailable};

pub(crate) fn version_of<E: SqlEngine>(
    reader: &HostReader<'_, E>,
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

pub(crate) fn locked<E: SqlEngine, T>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    read: impl FnOnce(&HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let cell = host.cell()?;
    let reader = cell.owner().read();
    reader
        .in_snapshot(|| Ok(pinned(&reader, access, start, || read(&reader))))
        .map_err(Refusal::host)?
}

pub(crate) fn locked_store<E: SqlEngine, T>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    read: impl FnOnce(&HostStore<E>, &HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let cell = host.cell()?;
    let store = cell.owner();
    let reader = store.read();
    pinned(&reader, access, start, || read(store, &reader))
}

fn pinned<E: SqlEngine, T>(
    reader: &HostReader<'_, E>,
    access: &dyn ObjectAccess,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    read: impl FnOnce() -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let version = version_of(reader)?;
    if access
        .read_version()
        .is_some_and(|expected| expected != version)
        || *start.get_or_insert(version) != version
    {
        return Err(snapshot_moved());
    }
    access.within_snapshot();
    let value = read()?;
    if version_of(reader)? != version {
        return Err(snapshot_moved());
    }
    Ok(value)
}
