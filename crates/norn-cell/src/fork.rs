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
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "stage", rename_all = "snake_case", deny_unknown_fields)]
    pub enum ForkPromotionStage {
        Checking,
        Committing {
            #[serde(rename = "targetVersion")]
            target_version: u64,
            #[serde(rename = "targetReceiptSha256")]
            target_receipt_sha256: String,
        },
    }
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct ForkPromotionHead {
        pub main_version: u64,
        pub main_receipt_sha256: String,
        pub fork_version: u64,
        pub fork_receipt_sha256: String,
        pub stage: ForkPromotionStage,
    }
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ForkDefinitionsForPromotion {
        pub pin: ForkPin,
        pub cell_id: crate::cell_identity::CellId,
        pub scope: String,
        pub definitions: crate::store::InstalledDefinitionSet,
    }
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

fn parse_promoting_head(raw: &str) -> Result<ForkPromotionHead, CellError> {
    serde_json::from_str(raw).map_err(|e| CellError::Encoding(format!("fork promoting head: {e}")))
}

fn check_digest_token(digest: &str) -> Result<(), CellError> {
    if digest.is_empty()
        || !digest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(CellError::ForkMergeRefused {
            reason: "fork promotion receipt digest must be a non-empty identifier".to_owned(),
        });
    }
    Ok(())
}

fn encode_promoting_head(head: &ForkPromotionHead) -> Result<String, CellError> {
    check_digest_token(&head.main_receipt_sha256)?;
    check_digest_token(&head.fork_receipt_sha256)?;
    match &head.stage {
        ForkPromotionStage::Checking => Ok(format!(
            r#"{{"mainVersion":{},"mainReceiptSha256":"{}","forkVersion":{},"forkReceiptSha256":"{}","stage":{{"stage":"checking"}}}}"#,
            head.main_version,
            head.main_receipt_sha256,
            head.fork_version,
            head.fork_receipt_sha256
        )),
        ForkPromotionStage::Committing {
            target_version,
            target_receipt_sha256,
        } => {
            check_digest_token(target_receipt_sha256)?;
            Ok(format!(
                r#"{{"mainVersion":{},"mainReceiptSha256":"{}","forkVersion":{},"forkReceiptSha256":"{}","stage":{{"stage":"committing","targetVersion":{target_version},"targetReceiptSha256":"{target_receipt_sha256}"}}}}"#,
                head.main_version,
                head.main_receipt_sha256,
                head.fork_version,
                head.fork_receipt_sha256
            ))
        }
    }
}

fn write_promoting_head<E: SqlEngine>(conn: &E, head: &ForkPromotionHead) -> Result<(), CellError> {
    let encoded = encode_promoting_head(head)?;
    write_state(conn, ForkState::Open)?;
    crate::store::meta_insert(conn, PROMOTING_KEY, &encoded)
}

fn require_promoting_match<E: SqlEngine>(
    conn: &E,
    pin: &ForkPin,
    expected: &ForkPromotionHead,
) -> Result<ForkPromotionHead, CellError> {
    let state = read_state(conn)?;
    if !state.is_open() {
        return Err(CellError::ForkClosed {
            world: pin.world.clone(),
            state: state.as_str().to_owned(),
        });
    }
    let Some(raw) = read_promoting_head(conn)? else {
        return Err(CellError::ForkMergeRefused {
            reason: "no fork promotion is in progress".to_owned(),
        });
    };
    let current = parse_promoting_head(&raw)?;
    if &current != expected {
        return Err(CellError::ForkMergeRefused {
            reason: "the fork promotion marker does not match the active promotion".to_owned(),
        });
    }
    Ok(current)
}

pub(crate) fn read_pin_unvalidated_state<E: SqlEngine>(
    conn: &E,
) -> Result<Option<ForkPin>, CellError> {
    let rows = conn.query(
        &format!("SELECT \"key\",\"value\" FROM \"{META}\" WHERE \"key\" IN (?1,?2,?3,?4)"),
        params![WORLD_KEY, PARENT_KEY, BASE_KEY, HORIZON_KEY],
    )?;
    let map: BTreeMap<String, String> = rows
        .into_iter()
        .map(|v| {
            let r = SqlRow(v);
            Ok((r.get(0)?, r.get(1)?))
        })
        .collect::<Result<_, CellError>>()?;
    ForkPin::from_meta(map)
}

impl ForkPin {
    pub const KEYS: [&'static str; 4] = [WORLD_KEY, PARENT_KEY, BASE_KEY, HORIZON_KEY];

    #[must_use]
    pub fn adopted_from_main_as(&self, world: &str) -> bool {
        self.world == world
            && names_a_fork(&self.world, &self.parent)
            && self.parent == MAIN_WORLD
            && self.main_horizon == self.base.commits
    }

    pub fn from_meta(mut map: BTreeMap<String, String>) -> Result<Option<Self>, CellError> {
        if map.is_empty() {
            return Ok(None);
        }
        let (Some(world), Some(parent), Some(base), Some(horizon)) = (
            map.remove(WORLD_KEY),
            map.remove(PARENT_KEY),
            map.remove(BASE_KEY),
            map.remove(HORIZON_KEY),
        ) else {
            return Err(CellError::Encoding("incomplete fork pin".to_owned()));
        };
        let base: LedgerHead = serde_json::from_str(&base)
            .map_err(|e| CellError::Encoding(format!("fork base: {e}")))?;
        let main_horizon: u64 = horizon
            .parse()
            .map_err(|e| CellError::Encoding(format!("fork main horizon: {e}")))?;
        if main_horizon > base.commits {
            return Err(CellError::Encoding(
                "fork pin: the main horizon is past the base".to_owned(),
            ));
        }
        Ok(Some(Self {
            world,
            parent,
            base,
            main_horizon,
        }))
    }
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
    pub fn fork_bytes(&self) -> Result<u64, CellError> {
        self.conn.fork_bytes()
    }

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
    pub fn backup_to_file(&self, dest: &std::path::Path) -> Result<(), CellError> {
        self.conn.backup_to_file(dest)
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub fn fork_pin_for(&self, world: &str, base: &LedgerHead) -> Result<ForkPin, CellError> {
        self.check_writable()?;
        self.scrub.borrow().refuse_fork()?;
        self.refuse_fork_write()?;
        let parent = self
            .fork_pin()
            .map_or(MAIN_WORLD, |p| p.world.as_str())
            .to_owned();
        if !names_a_fork(world, &parent) {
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

    pub fn discard_fork(&mut self) -> Result<(), CellError> {
        self.close_fork(ForkState::Discarded)
    }
    pub fn expire_fork(&mut self) -> Result<(), CellError> {
        self.close_fork(ForkState::Expired)
    }

    fn close_fork(&mut self, target: ForkState) -> Result<(), CellError> {
        if self.fork.is_none() {
            return Err(CellError::WorldSimulationForbidden);
        }
        self.write_tx(|| write_state(&self.conn, target))?;
        self.fork_state.set(Some(target));
        Ok(())
    }

    pub fn promoting_head(&self) -> Result<Option<ForkPromotionHead>, CellError> {
        self.scrub.borrow().refuse_fenced()?;
        crate::open_checkpoint::check_fence(&self.conn)?;
        if self.fork.is_none() {
            return Ok(None);
        }
        read_promoting_head(&self.conn)?
            .as_deref()
            .map(parse_promoting_head)
            .transpose()
    }

    pub fn active_definitions_for_promotion(
        &self,
    ) -> Result<ForkDefinitionsForPromotion, CellError> {
        self.check_writable()?;
        self.refuse_fork_write()?;
        let Some(pin) = self.fork.clone() else {
            return Err(CellError::WorldSimulationForbidden);
        };
        let _head = self.verified_head()?;
        let Some(cell_id) = self.cell_id()? else {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork has no bound cell identity".to_owned(),
            });
        };
        let Some(scope) = crate::definition_scope::bound_scope(&self.conn)? else {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork has no bound scope".to_owned(),
            });
        };
        let Some(definitions) = self.read().installed_definitions(None)? else {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork has no installed definitions".to_owned(),
            });
        };
        if definitions.admission_receipt.is_none()
            || definitions.receipt_sha256.is_empty()
            || definitions.canonical_set.trim().is_empty()
        {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork's active definitions have no verified admission receipt"
                    .to_owned(),
            });
        }
        let decoded: Vec<serde_json::Value> = serde_json::from_str(&definitions.canonical_set)
            .map_err(|e| CellError::ForkMergeRefused {
                reason: format!("the fork's active definitions are malformed: {e}"),
            })?;
        if decoded.is_empty() {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork's active definition set is empty".to_owned(),
            });
        }
        crate::definition_scope::verify_active(&self.conn, &self.model, &definitions)?;
        Ok(ForkDefinitionsForPromotion {
            pin,
            cell_id,
            scope,
            definitions,
        })
    }

    pub fn verify_fork_lineage_for(&self, fork: &Self) -> Result<(), CellError> {
        self.check_writable()?;
        if self.fork.is_some() {
            return Err(CellError::WorldSimulationForbidden);
        }
        fork.check_writable()?;
        let Some(pin) = fork.fork_pin() else {
            return Err(CellError::WorldSimulationForbidden);
        };
        let (Some(main_id), Some(fork_id)) = (self.cell_id()?, fork.cell_id()?) else {
            return Err(CellError::ForkMergeRefused {
                reason: "both main and fork require bound cell identities".to_owned(),
            });
        };
        if main_id != fork_id {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork belongs to a different cell".to_owned(),
            });
        }
        let (Some(main_scope), Some(fork_scope)) = (
            crate::definition_scope::bound_scope(&self.conn)?,
            crate::definition_scope::bound_scope(&fork.conn)?,
        ) else {
            return Err(CellError::ForkMergeRefused {
                reason: "both main and fork require bound scopes".to_owned(),
            });
        };
        if main_scope != fork_scope {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork belongs to a different scope".to_owned(),
            });
        }
        if pin.main_horizon == 0 {
            if pin.parent == MAIN_WORLD && pin.base != LedgerHead::genesis() {
                return Err(CellError::ForkMergeRefused {
                    reason: "the fork base does not match main genesis".to_owned(),
                });
            }
            return Ok(());
        }
        let (Some(main_receipt), Some(fork_receipt)) = (
            self.read().receipt_at(pin.main_horizon)?,
            fork.read().receipt_at(pin.main_horizon)?,
        ) else {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork horizon is absent from main".to_owned(),
            });
        };
        if main_receipt != fork_receipt {
            return Err(CellError::ForkMergeRefused {
                reason: "the fork horizon receipt diverges from main".to_owned(),
            });
        }
        if pin.parent == MAIN_WORLD {
            let last_seq = crate::history_selection::receipt_last_sequence(
                main_receipt.body.first_event_seq,
                main_receipt.body.event_count,
            );
            if main_receipt.body.commit_seq != pin.base.commits
                || main_receipt.body.ledger_head != pin.base.hash
                || last_seq != Some(pin.base.seq)
            {
                return Err(CellError::ForkMergeRefused {
                    reason: "the fork base head does not match main".to_owned(),
                });
            }
        }
        Ok(())
    }

    pub fn begin_fork_promotion(&mut self, head: &ForkPromotionHead) -> Result<(), CellError> {
        if self.fork.is_none() {
            return Err(CellError::WorldSimulationForbidden);
        }
        if !matches!(head.stage, ForkPromotionStage::Checking) {
            return Err(CellError::ForkMergeRefused {
                reason: "fork promotion must begin in the checking stage".to_owned(),
            });
        }
        check_digest_token(&head.main_receipt_sha256)?;
        check_digest_token(&head.fork_receipt_sha256)?;
        self.write_tx(|| {
            let Some((version, digest)) = self.read().active_definitions_identity()? else {
                return Err(CellError::ForkMergeRefused {
                    reason: "the fork has no active definitions".to_owned(),
                });
            };
            if version != head.fork_version {
                return Err(CellError::DefinitionVersionConflict {
                    expected: Some(head.fork_version),
                    actual: Some(version),
                });
            }
            if digest != head.fork_receipt_sha256 {
                return Err(CellError::ForkMergeRefused {
                    reason: "the fork definitions changed before promotion freeze".to_owned(),
                });
            }
            write_promoting_head(&self.conn, head)
        })
    }

    pub fn mark_fork_promotion_committing(
        &mut self,
        expected: &ForkPromotionHead,
        target_version: u64,
        target_receipt_sha256: &str,
    ) -> Result<ForkPromotionHead, CellError> {
        let Some(pin) = self.fork.as_ref() else {
            return Err(CellError::WorldSimulationForbidden);
        };
        if target_version <= expected.main_version {
            return Err(CellError::ForkMergeRefused {
                reason: "committing promotion requires an advancing main version".to_owned(),
            });
        }
        check_digest_token(target_receipt_sha256)?;
        self.check_writable()?;
        self.conn.transaction(|| {
            crate::open_checkpoint::check_fence(&self.conn)?;
            let current = require_promoting_match(&self.conn, pin, expected)?;
            if !matches!(current.stage, ForkPromotionStage::Checking) {
                return Err(CellError::ForkMergeRefused {
                    reason: "fork promotion is already past the checking stage".to_owned(),
                });
            }
            let next = ForkPromotionHead {
                stage: ForkPromotionStage::Committing {
                    target_version,
                    target_receipt_sha256: target_receipt_sha256.to_owned(),
                },
                ..current
            };
            write_promoting_head(&self.conn, &next)?;
            Ok(next)
        })
    }

    pub fn complete_fork_promotion(
        &mut self,
        expected: &ForkPromotionHead,
    ) -> Result<(), CellError> {
        let Some(pin) = self.fork.as_ref() else {
            return Err(CellError::WorldSimulationForbidden);
        };
        self.check_writable()?;
        self.conn.transaction(|| {
            crate::open_checkpoint::check_fence(&self.conn)?;
            let _current = require_promoting_match(&self.conn, pin, expected)?;
            write_state(&self.conn, ForkState::Promoted)
        })?;
        self.fork_state.set(Some(ForkState::Promoted));
        Ok(())
    }

    pub fn abort_fork_promotion(&mut self, expected: &ForkPromotionHead) -> Result<(), CellError> {
        let Some(pin) = self.fork.as_ref() else {
            return Err(CellError::WorldSimulationForbidden);
        };
        self.check_writable()?;
        self.conn.transaction(|| {
            crate::open_checkpoint::check_fence(&self.conn)?;
            let _current = require_promoting_match(&self.conn, pin, expected)?;
            write_state(&self.conn, ForkState::Open)
        })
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
            for table in self.conn.query(&format!("SELECT name, CASE WHEN sql LIKE '%) WITHOUT ROWID' THEN (SELECT group_concat(cid+1) FROM pragma_table_info(sqlite_master.name)) END FROM sqlite_master WHERE type='table'{filter} ORDER BY name"), &globs)? {
                let table = SqlRow(table);
                let (name, columns): (String, Option<String>) = (table.get(0)?, table.get(1)?);
                let (read, order) = columns.as_deref().map_or(("rowid,*", "rowid"), |columns| ("*", columns));
                let rows = self.conn.query(&format!("SELECT {read} FROM {} ORDER BY {order}", norn_projections::sqlite_ddl::quote_identifier(&name)), &[])?;
                tables.insert(name, rows);
            }
            Ok(StoreImage { tables })
        })
    }
}

fn names_a_fork(world: &str, parent: &str) -> bool {
    !world.is_empty() && world != MAIN_WORLD && world != parent && crate::write::in_one_form(world)
}

pub fn adopt_fork<E: SqlEngine>(engine: &E, pin: &ForkPin) -> Result<(), CellError> {
    if !names_a_fork(&pin.world, &pin.parent) || pin.main_horizon > pin.base.commits {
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
    if copied != pin.base {
        return Err(CellError::ForkStaleBase {
            expected: pin.base.commits,
            head: copied.commits,
        });
    }
    let main_horizon = source.map_or(copied.commits, |s| s.main_horizon);
    if pin.main_horizon != main_horizon {
        return Err(CellError::ForkStaleBase {
            expected: pin.main_horizon,
            head: main_horizon,
        });
    }
    engine.transaction(|| write_pin(engine, pin))
}

pub fn adopt_hosted_fork<E: SqlEngine>(engine: &E, world: &str) -> Result<ForkPin, CellError> {
    crate::engine_release::require_current(engine)?;
    let model = crate::Model::from_definitions(&[], &[])?;
    let base = copied_head(engine, &model)?;
    if !crate::HostReader::new(engine, &model).ledger_ends_at(&base)? {
        return Err(CellError::LedgerCorrupt {
            seq: base.seq,
            reason: "the fork copy's ledger does not end at its newest receipt".to_owned(),
        });
    }
    let pin = ForkPin {
        world: world.to_owned(),
        parent: MAIN_WORLD.to_owned(),
        main_horizon: base.commits,
        base,
    };
    adopt_fork(engine, &pin)?;
    Ok(pin)
}

pub(crate) fn copied_head<E: SqlEngine>(
    engine: &E,
    model: &crate::Model,
) -> Result<LedgerHead, CellError> {
    let reader = crate::HostReader::new(engine, model);
    let commits = reader.next_commit_seq()?.saturating_sub(1);
    if commits == 0 {
        return Ok(LedgerHead::genesis());
    }
    reader
        .receipts_after(commits.saturating_sub(1), 1)?
        .first()
        .filter(|r| r.body.commit_seq == commits)
        .and_then(|r| {
            Some(LedgerHead {
                seq: crate::history_selection::receipt_last_sequence(
                    r.body.first_event_seq,
                    r.body.event_count,
                )?,
                hash: r.body.ledger_head.clone(),
                commits,
            })
        })
        .ok_or_else(|| CellError::LedgerCorrupt {
            seq: commits,
            reason: "the fork copy has no newest receipt".to_owned(),
        })
}
