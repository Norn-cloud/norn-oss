use norn_cell::{
    HostReader, HostStore,
    engine::{ReadIsolation, SqlEngine},
};

use crate::host::Reads;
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
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    read: impl FnOnce(&HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    locked_store(host, access, start, |_store, reader| read(reader))
}

pub(crate) fn locked_store<E: SqlEngine, T>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    start: &mut Option<(u64, Option<(u64, u64)>)>,
    read: impl FnOnce(&HostStore<E>, &HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    host.with_store(|store| {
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
    })
}
