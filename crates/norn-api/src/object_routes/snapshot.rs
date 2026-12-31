use norn_cell::{
    HostReader, HostStore,
    engine::{ReadIsolation, SqlEngine},
};

use crate::host::Reads;
use crate::refusal::Refusal;

use super::{ObjectAccess, snapshot_moved, snapshot_unavailable};

type Version = (u64, Option<(u64, u64)>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreState {
    Revision(u64, u64),
    Commit(u64),
}

impl StoreState {
    pub(crate) fn now<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<Self, Refusal> {
        match revision_of(reader)? {
            Some((own, others)) => Ok(Self::Revision(own, others)),
            None => Ok(Self::Commit(
                reader.head_commit_seq().map_err(Refusal::host)?,
            )),
        }
    }

    const fn of((commit, revision): Version) -> Self {
        match revision {
            Some((own, others)) => Self::Revision(own, others),
            None => Self::Commit(commit),
        }
    }
}

fn revision_of<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<Option<(u64, u64)>, Refusal> {
    match reader.read_isolation() {
        ReadIsolation::Revisioned => reader
            .database_revision()
            .map_err(Refusal::host)?
            .ok_or_else(snapshot_unavailable)
            .map(Some),
        ReadIsolation::ExclusiveSynchronous => Ok(None),
    }
}

pub(crate) fn version_of<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<Version, Refusal> {
    let revision = revision_of(reader)?;
    Ok((reader.head_commit_seq().map_err(Refusal::host)?, revision))
}

pub(crate) fn locked<E: SqlEngine, T>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    start: &mut Option<Version>,
    read: impl FnOnce(&HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    host.with_store_to_pin(|store, admit| {
        let reader = store.read();
        reader
            .in_snapshot(|| Ok(pinned(&reader, access, start, admit, || read(&reader))))
            .map_err(Refusal::host)?
    })
}

pub(crate) fn locked_store<E: SqlEngine, T>(
    host: &Reads<'_, E>,
    access: &dyn ObjectAccess,
    start: &mut Option<Version>,
    read: impl FnOnce(&HostStore<E>, &HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    host.with_store_to_pin(|store, admit| {
        let reader = store.read();
        pinned(&reader, access, start, admit, || read(store, &reader))
    })
}

fn pinned<E: SqlEngine, T>(
    reader: &HostReader<'_, E>,
    access: &dyn ObjectAccess,
    start: &mut Option<Version>,
    admit: &dyn Fn(StoreState) -> Result<(), Refusal>,
    read: impl FnOnce() -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let version = version_of(reader)?;
    admit(StoreState::of(version))?;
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
