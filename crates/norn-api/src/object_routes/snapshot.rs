use norn_cell::{
    HostReader, HostStore,
    engine::{ReadIsolation, SqlEngine},
};

use crate::host::DevHost;
use crate::refusal::Refusal;

use super::{ObjectAccess, snapshot_moved, snapshot_unavailable};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Version {
    pub(crate) commit: u64,
    pub(crate) revision: Option<(u64, u64)>,
    writes: Option<u64>,
}

impl Version {
    pub(crate) const fn told_by((commit, revision): (u64, Option<(u64, u64)>)) -> Self {
        Self {
            commit,
            revision,
            writes: None,
        }
    }

    fn holds(self, now: Self) -> bool {
        self.told() == now.told() && (self.writes.is_none() || self.writes == now.writes)
    }

    pub(crate) const fn told(self) -> (u64, Option<(u64, u64)>) {
        (self.commit, self.revision)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoreState {
    Revision(u64, u64),
    Commit(u64, Option<u64>),
}

impl StoreState {
    pub(crate) fn now<E: SqlEngine>(reader: &HostReader<'_, E>) -> Result<Self, Refusal> {
        match revision_of(reader)? {
            Some((own, others)) => Ok(Self::Revision(own, others)),
            None => Ok(Self::of(version_of(reader)?)),
        }
    }

    const fn of(version: Version) -> Self {
        match version.revision {
            Some((own, others)) => Self::Revision(own, others),
            None => Self::Commit(version.commit, version.writes),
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
    let writes = if revision.is_some() {
        None
    } else {
        let writes = reader.database_revision().map_err(Refusal::host)?;
        Some(writes.ok_or_else(snapshot_unavailable)?.0)
    };
    Ok(Version {
        commit: reader.head_commit_seq().map_err(Refusal::host)?,
        revision,
        writes,
    })
}

pub(crate) fn locked<E: SqlEngine, T>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    start: &mut Option<Version>,
    read: impl FnOnce(&HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let cell = host.cell_to_pin()?;
    let reader = cell.store().read();
    let admit = |state| cell.admit_at(state);
    reader
        .in_snapshot(|| Ok(pinned(&reader, access, start, admit, || read(&reader))))
        .map_err(Refusal::host)?
}

pub(crate) fn locked_store<E: SqlEngine, T>(
    host: &DevHost<E>,
    access: &dyn ObjectAccess,
    start: &mut Option<Version>,
    read: impl FnOnce(&HostStore<E>, &HostReader<'_, E>) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let cell = host.cell_to_pin()?;
    let store = cell.store();
    let reader = store.read();
    let admit = |state| cell.admit_at(state);
    pinned(&reader, access, start, admit, || read(store, &reader))
}

fn pinned<E: SqlEngine, T>(
    reader: &HostReader<'_, E>,
    access: &dyn ObjectAccess,
    start: &mut Option<Version>,
    admit: impl FnOnce(StoreState) -> Result<(), Refusal>,
    read: impl FnOnce() -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let version = version_of(reader)?;
    admit(StoreState::of(version))?;
    if access
        .read_version()
        .is_some_and(|expected| expected != version.told())
        || start.is_some_and(|start| !start.holds(version))
    {
        return Err(snapshot_moved());
    }
    *start = Some(version);
    access.within_snapshot();
    let value = read()?;
    if version_of(reader)? != version {
        return Err(snapshot_moved());
    }
    Ok(value)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod laws;
