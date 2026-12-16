#![doc = " FORK-PIN-1 and WORLD-ISOLATE-1: the store fork contract."]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::read::LedgerHead;
use crate::store::{HostStore, MAIN_WORLD};
use crate::system::META;

const WORLD_KEY: &str = "fork:world";
const PARENT_KEY: &str = "fork:parent";
const BASE_KEY: &str = "fork:base";
const HORIZON_KEY: &str = "fork:main_horizon";
const STATE_KEY: &str = "fork:state";
const PROMOTING_KEY: &str = "fork:promoting_head";

macro_rules! fork_types { ($($item:item)*) => {$($item)*}; }

fork_types! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    pub enum ForkState { Open, Discarded, Expired, Promoted }
    pub trait ForkEngine: SqlEngine + Sized {
        fn fork_engine(&self) -> Result<Self, CellError>;
        fn fork_bytes(&self) -> Result<u64, CellError>;
        fn cap_bytes(&self, bytes: u64) -> Result<(), CellError>;
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ForkPin { pub world: String, pub parent: String, pub base: LedgerHead, pub main_horizon: u64 }
    #[derive(Debug, Clone, PartialEq)]
    pub struct StoreImage { pub tables: BTreeMap<String, Vec<Vec<SqlValue>>> }
}

impl ForkState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Discarded => "discarded",
            Self::Expired => "expired",
            Self::Promoted => "promoted",
        }
    }
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }
    fn from_meta(raw: &str) -> Result<Self, CellError> {
        match raw {
            "open" => Ok(Self::Open),
            "discarded" => Ok(Self::Discarded),
            "expired" => Ok(Self::Expired),
            "promoted" => Ok(Self::Promoted),
            _other => Err(CellError::Encoding(format!("invalid fork state `{raw}`"))),
        }
    }
}

fn meta_get<E: SqlEngine>(conn: &E, key: &str) -> Result<Option<String>, CellError> {
    conn.query_optional(
        &format!("SELECT \"value\" FROM \"{META}\" WHERE \"key\"=?1"),
        params![key],
        |r| r.get::<String>(0),
    )
}
pub(crate) fn read_state<E: SqlEngine>(conn: &E) -> Result<ForkState, CellError> {
    meta_get(conn, STATE_KEY)?.map_or(Ok(ForkState::Open), |v| ForkState::from_meta(&v))
}
pub(crate) fn write_state<E: SqlEngine>(conn: &E, state: ForkState) -> Result<(), CellError> {
    conn.execute(
        &format!("DELETE FROM \"{META}\" WHERE \"key\" IN (?1,?2)"),
        params![STATE_KEY, PROMOTING_KEY],
    )?;
    conn.execute(
        &format!("INSERT INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)"),
        params![STATE_KEY, state.as_str()],
    )
}
pub(crate) fn read_promoting_head<E: SqlEngine>(conn: &E) -> Result<Option<String>, CellError> {
    meta_get(conn, PROMOTING_KEY)
}

pub(crate) fn read_pin_unvalidated_state<E: SqlEngine>(
    conn: &E,
) -> Result<Option<ForkPin>, CellError> {
    let rows = conn.query(
        &format!("SELECT \"key\",\"value\" FROM \"{META}\" WHERE \"key\" IN (?1,?2,?3,?4)"),
        params![WORLD_KEY, PARENT_KEY, BASE_KEY, HORIZON_KEY],
    )?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut map: BTreeMap<String, String> = rows
        .into_iter()
        .map(|v| {
            let r = SqlRow(v);
            Ok((r.get(0)?, r.get(1)?))
        })
        .collect::<Result<_, CellError>>()?;
    let (Some(world), Some(parent), Some(base), Some(horizon)) = (
        map.remove(WORLD_KEY),
        map.remove(PARENT_KEY),
        map.remove(BASE_KEY),
        map.remove(HORIZON_KEY),
    ) else {
        return Err(CellError::Encoding("incomplete fork pin".to_owned()));
    };
    let base: LedgerHead =
        serde_json::from_str(&base).map_err(|e| CellError::Encoding(format!("fork base: {e}")))?;
    let main_horizon: u64 = horizon
        .parse()
        .map_err(|e| CellError::Encoding(format!("fork main horizon: {e}")))?;
    if main_horizon > base.commits {
        return Err(CellError::Encoding(
            "fork pin: the main horizon is past the base".to_owned(),
        ));
    }
    Ok(Some(ForkPin {
        world,
        parent,
        base,
        main_horizon,
    }))
}

pub(crate) fn load_pin<E: SqlEngine>(conn: &E) -> Result<Option<ForkPin>, CellError> {
    let (pin, state_raw) = (
        read_pin_unvalidated_state(conn)?,
        meta_get(conn, STATE_KEY)?,
    );
    let Some(pin) = pin else {
        return if state_raw.is_some() {
            Err(CellError::Encoding(
                "orphan fork state without fork pin".to_owned(),
            ))
        } else {
            Ok(None)
        };
    };
    let state = state_raw.map_or(Ok(ForkState::Open), |r| ForkState::from_meta(&r))?;
    if !state.is_open() {
        return Err(CellError::ForkClosed {
            world: pin.world,
            state: state.as_str().to_owned(),
        });
    }
    Ok(Some(pin))
}

pub(crate) fn write_pin<E: SqlEngine>(conn: &E, pin: &ForkPin) -> Result<(), CellError> {
    let base = serde_json::to_string(&pin.base)
        .map_err(|e| CellError::Encoding(format!("fork base: {e}")))?;
    conn.execute(
        &format!("DELETE FROM \"{META}\" WHERE \"key\" GLOB 'fork:*'"),
        params![],
    )?;
    let insert = format!("INSERT INTO \"{META}\" (\"key\",\"value\") VALUES (?1,?2)");
    for (k, v) in [
        (WORLD_KEY, pin.world.as_str()),
        (PARENT_KEY, pin.parent.as_str()),
        (BASE_KEY, base.as_str()),
        (HORIZON_KEY, &pin.main_horizon.to_string()),
        (STATE_KEY, ForkState::Open.as_str()),
    ] {
        conn.execute(&insert, params![k, v])?;
    }
    Ok(())
}

impl<E: ForkEngine> HostStore<E> {
    #[doc = " Current byte size of this fork store."]
    pub fn fork_bytes(&self) -> Result<u64, CellError> {
        self.conn.fork_bytes()
    }

    #[doc = " FORK-PIN-1: fork this store as world `world`, pinned at `base`."]
    pub fn fork(&self, world: &str, base: &LedgerHead) -> Result<Self, CellError> {
        let pin = self.fork_pin_for(world, base)?;
        let engine = self.conn.fork_engine()?;
        if let Err(err) = adopt_fork(&engine, &pin) {
            if let CellError::ForkClosed { state, .. } = &err {
                self.fork_state.set(ForkState::from_meta(state).ok());
            }
            return Err(err);
        }
        Ok(self.forked(engine, pin))
    }
}

#[cfg(feature = "native")]
impl HostStore<crate::engine::NativeEngine> {
    #[doc = " Copy this committed store to a standalone SQLite snapshot file at `dest`."]
    pub fn backup_to_file(&self, dest: &std::path::Path) -> Result<(), CellError> {
        self.conn.backup_to_file(dest)
    }
}

impl<E: SqlEngine> HostStore<E> {
    #[doc = " Compute the fork pin for a new fork world pinned at `base`."]
    pub fn fork_pin_for(&self, world: &str, base: &LedgerHead) -> Result<ForkPin, CellError> {
        self.check_writable()?;
        self.scrub.borrow().refuse_fork()?;
        self.refuse_fork_write()?;
        let parent = self
            .fork_pin()
            .map_or(MAIN_WORLD, |p| p.world.as_str())
            .to_owned();
        if world.is_empty() || world == MAIN_WORLD || world == parent {
            return Err(CellError::ForkInvalidWorld);
        }
        let head = self.verified_head()?;
        if &head != base {
            return Err(CellError::ForkStaleBase {
                expected: base.commits,
                head: head.commits,
            });
        }
        Ok(ForkPin {
            world: world.to_owned(),
            parent,
            main_horizon: self.fork_pin().map_or(head.commits, |p| p.main_horizon),
            base: head,
        })
    }

    #[must_use]
    pub const fn fork_pin(&self) -> Option<&ForkPin> {
        self.fork.as_ref()
    }

    #[doc = " FORK-LIFE-1: durable lifecycle state of a forked store, or `None` on main."]
    pub fn fork_state(&self) -> Result<Option<ForkState>, CellError> {
        if self.fork.is_none() {
            return Ok(None);
        }
        if let Some(s) = self.fork_state.get()
            && !s.is_open()
        {
            return Ok(Some(s));
        }
        let durable = read_state(&self.conn)?;
        self.fork_state.set(Some(durable));
        Ok(Some(durable))
    }

    pub(crate) fn refuse_closed_fork(&self) -> Result<(), CellError> {
        if let Some(pin) = &self.fork
            && let Some(s) = self.fork_state()?
            && !s.is_open()
        {
            return Err(CellError::ForkClosed {
                world: pin.world.clone(),
                state: s.as_str().to_owned(),
            });
        }
        Ok(())
    }

    pub(crate) fn refuse_fork_write(&self) -> Result<(), CellError> {
        self.refuse_closed_fork()?;
        if let Some(pin) = &self.fork
            && read_promoting_head(&self.conn)?.is_some()
        {
            return Err(CellError::ForkClosed {
                world: pin.world.clone(),
                state: "promoting".to_owned(),
            });
        }
        Ok(())
    }

    #[doc = " FORK-LIFE-1: transition an open fork to `discarded`."]
    pub fn discard_fork(&mut self) -> Result<(), CellError> {
        self.close_fork(ForkState::Discarded)
    }
    #[doc = " FORK-LIFE-1: transition an open fork to `expired`."]
    pub fn expire_fork(&mut self) -> Result<(), CellError> {
        self.close_fork(ForkState::Expired)
    }

    fn close_fork(&mut self, target: ForkState) -> Result<(), CellError> {
        let Some(pin) = self.fork.clone() else {
            return Err(CellError::WorldSimulationForbidden);
        };
        self.write_tx(|| {
            if !matches!(target, ForkState::Promoted) && read_promoting_head(&self.conn)?.is_some()
            {
                return Err(CellError::ForkClosed {
                    world: pin.world.clone(),
                    state: "promoting".to_owned(),
                });
            }
            write_state(&self.conn, target)
        })?;
        self.fork_state.set(Some(target));
        Ok(())
    }

    #[must_use]
    pub fn world(&self) -> norn_kernel::World {
        self.fork
            .as_ref()
            .map_or(norn_kernel::World::Main, |p| norn_kernel::World::Fork {
                id: norn_kernel::WorldId(p.world.clone()),
            })
    }

    pub(crate) fn refuse_perform_in_fork(&self) -> Result<(), CellError> {
        if self.fork.is_some() {
            Err(CellError::WorldPerformForbidden)
        } else {
            Ok(())
        }
    }

    #[doc = " The store's complete committed contents ([`StoreImage`])."]
    pub fn image(&self) -> Result<StoreImage, CellError> {
        self.persist_pending_fence();
        self.read().check_history("store image")?;
        let platform = self.conn.platform_table_globs();
        let filter = " AND name NOT GLOB ?".repeat(platform.len());
        let globs: Vec<SqlValue> = platform.iter().map(|g| SqlValue::from(*g)).collect();
        self.conn.transaction(|| {
            crate::open_checkpoint::check_fence(&self.conn)?;
            let catalog = self.conn.query(&format!("SELECT type,name,tbl_name,sql FROM sqlite_master WHERE 1{filter} ORDER BY type,name"), &globs)?;
            let mut tables = BTreeMap::from([("sqlite_master".to_owned(), catalog)]);
            for name in self.conn.query(&format!("SELECT name FROM sqlite_master WHERE type='table'{filter} ORDER BY name"), &globs)? {
                let name: String = SqlRow(name).get(0)?;
                let rows = self.conn.query(&format!("SELECT rowid,* FROM {} ORDER BY rowid", norn_projections::sqlite_ddl::quote_identifier(&name)), &[])?;
                tables.insert(name, rows);
            }
            Ok(StoreImage { tables })
        })
    }
}

#[doc = " Adopt a copied engine image as a fork pinned at `pin`."]
pub fn adopt_fork<E: SqlEngine>(engine: &E, pin: &ForkPin) -> Result<(), CellError> {
    if pin.world.is_empty()
        || pin.world == MAIN_WORLD
        || pin.world == pin.parent
        || pin.main_horizon > pin.base.commits
    {
        return Err(CellError::ForkInvalidWorld);
    }
    crate::engine_release::require_current(engine)?;
    crate::open_checkpoint::check_fence(engine)?;
    let source = read_pin_unvalidated_state(engine)?;
    if source.as_ref().map_or(MAIN_WORLD, |s| s.world.as_str()) != pin.parent {
        return Err(CellError::ForkInvalidWorld);
    }
    if source.is_some() {
        let state = read_state(engine)?;
        if !state.is_open() {
            return Err(CellError::ForkClosed {
                world: pin.parent.clone(),
                state: state.as_str().to_owned(),
            });
        }
    }
    let copied = copied_head(engine, &crate::Model::from_definitions(&[], &[])?)?;
    if copied != (pin.base.commits, pin.base.hash.clone()) {
        return Err(CellError::ForkStaleBase {
            expected: pin.base.commits,
            head: copied.0,
        });
    }
    engine.transaction(|| write_pin(engine, pin))
}

pub(crate) fn copied_head<E: SqlEngine>(
    engine: &E,
    model: &crate::Model,
) -> Result<(u64, String), CellError> {
    let reader = crate::HostReader::new(engine, model);
    let commits = reader.next_commit_seq()?.saturating_sub(1);
    if commits == 0 {
        return Ok((0, crate::system::GENESIS_HASH.to_owned()));
    }
    let hash = reader
        .receipts_after(commits.saturating_sub(1), 1)?
        .first()
        .filter(|r| r.body.commit_seq == commits)
        .map(|r| r.body.ledger_head.clone())
        .ok_or_else(|| CellError::LedgerCorrupt {
            seq: commits,
            reason: "the fork copy has no newest receipt".to_owned(),
        })?;
    Ok((commits, hash))
}
