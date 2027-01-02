use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::fork::ForkPin;
use crate::fork_rebase_core::{Moving, Step, step};
use crate::promotion::{Landed, add_installers, keep, landed, read_kept};
use crate::promotion_core::Decision;
use crate::read::{HostReader, LedgerHead};
use crate::store::{HostStore, InstalledDefinitionSet};

#[doc = "`pub const NOT_REBASED: &str`"]
pub const NOT_REBASED: &str = "fork.not_rebased";
#[doc = "`pub const REBASED_FROM_ANOTHER: &str`"]
pub const REBASED_FROM_ANOTHER: &str = "fork.rebased_from_another";

const REBASED: &str = "fork:rebased";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Rebase`"]
pub struct Rebase {
    #[doc = "`pub from: String`"]
    pub from: String,
    #[doc = "`pub base: LedgerHead`"]
    pub base: LedgerHead,
    #[doc = "`pub head: LedgerHead`"]
    pub head: LedgerHead,
    #[doc = "`pub authors: BTreeSet<String>`"]
    pub authors: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct Rebased`"]
pub struct Rebased {
    #[doc = "`pub from: String`"]
    pub from: String,
    #[doc = "`pub head: LedgerHead`"]
    pub head: LedgerHead,
    #[doc = "`pub landed: Landed`"]
    pub landed: Landed,
}

pub(crate) fn admit_rebase<E: SqlEngine>(
    engine: &E,
    reader: &HostReader<'_, E>,
    pin: &ForkPin,
    rebase: &Rebase,
) -> Result<(), CellError> {
    let held: Option<Rebased> = read_kept(engine, REBASED)?;
    let active = reader.installed_definitions(None)?;
    let seen = Moving {
        from_itself: rebase.from == pin.world,
        holds_old_base: reader.holds_receipt(&rebase.base)?,
        untouched: active.is_some_and(|set| set.commit_seq <= pin.base.commits),
        old_base: rebase.base.commits,
        new_base: pin.base.commits,
    };
    match step(held.map(|held| held.from == rebase.from), Some(seen)) {
        Step::Install => add_installers(engine, rebase.authors.iter().cloned()),
        Step::Replay | Step::Refused => Err(CellError::ComputeRefused(NOT_REBASED)),
    }
}

pub(crate) fn land_rebase<E: SqlEngine>(
    engine: &E,
    rebase: &Rebase,
    installed: &InstalledDefinitionSet,
) -> Result<(), CellError> {
    let done = Rebased {
        from: rebase.from.clone(),
        head: rebase.head.clone(),
        landed: landed(installed),
    };
    keep(engine, (REBASED, &done), (None, Decision::Committed))
}

impl<E: SqlEngine> HostStore<E> {
    #[doc = "`pub fn rebased_from(&self, from: &str) -> Result<Option<Rebased>, CellError>`\n\n# Errors\n\n`Result<Option<Rebased>, CellError>`"]
    pub fn rebased_from(&self, from: &str) -> Result<Option<Rebased>, CellError> {
        let held: Option<Rebased> = read_kept(&self.conn, REBASED)?;
        match step(held.as_ref().map(|held| held.from == from), None) {
            Step::Replay => Ok(held),
            Step::Refused if held.is_some() => Err(CellError::ComputeRefused(REBASED_FROM_ANOTHER)),
            Step::Refused | Step::Install => Ok(None),
        }
    }

    #[doc = "`pub fn rebase_source(&self) -> Result<Rebase, CellError>`\n\n# Errors\n\n`Result<Rebase, CellError>`"]
    pub fn rebase_source(&self) -> Result<Rebase, CellError> {
        let pin = self.fork_pin().ok_or(CellError::WorldSimulationForbidden)?;
        Ok(Rebase {
            from: pin.world.clone(),
            base: pin.base.clone(),
            head: self.verified_head()?,
            authors: self.fork_installers()?,
        })
    }
}
