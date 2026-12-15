//! Native change stamps for proofs over physical rowid tables.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rusqlite::Connection;

use super::{CellError, NativeEngine, SqlEngine, retained_table};

#[derive(Debug, Default)]
struct Revisions {
    database: Option<(u64, i64, i64)>,
    epoch: u64,
    tables: BTreeMap<String, u64>,
    exhausted: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct TableRevisions {
    watched: Arc<AtomicBool>,
    state: Arc<Mutex<Revisions>>,
}

impl TableRevisions {
    /// Advance the revision epoch after a transaction rollback so proofs or
    /// caches populated from uncommitted writes cannot outlive the rollback.
    pub(super) fn invalidate(&self) {
        let mut revisions = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(epoch) = revisions.epoch.checked_add(1) {
            revisions.epoch = epoch;
        } else {
            revisions.exhausted = true;
        }
        revisions.tables.clear();
        self.watched.store(false, Ordering::Release);
    }

    /// Disable SQLite's truncate optimization for watched tables. Deleting
    /// rows individually lets the hook see every physical change.
    pub(super) fn watches(&self, table: &str) -> bool {
        if !self.watched.load(Ordering::Acquire) {
            return false;
        }
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .tables
            .contains_key(table)
    }

    pub(super) fn observe(&self, conn: &mut Connection) -> rusqlite::Result<()> {
        let watched = Arc::clone(&self.watched);
        let state = Arc::clone(&self.state);
        conn.update_hook(Some(move |_, database: &str, table: &str, _| {
            if database == "main" && watched.load(Ordering::Acquire) {
                let mut revisions = state.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(revision) = revisions.tables.get_mut(table) {
                    if let Some(next) = revision.checked_add(1) {
                        *revision = next;
                    } else {
                        revisions.exhausted = true;
                    }
                }
            }
        }))
    }

    /// Enroll only main-database rowid tables, which the update hook covers.
    /// Temporary tables can shadow a generated unqualified name.
    fn snapshot(
        &self,
        engine: &NativeEngine,
        names: &[&str],
    ) -> Result<Option<(u64, Vec<u64>)>, CellError> {
        let conn = &engine.conn;
        let Some(external) = engine.external_data_version()? else {
            return Ok(None);
        };
        let cookie = |database| {
            conn.pragma_query_value(Some(database), "schema_version", |row| row.get::<_, i64>(0))
        };
        let database = (external, cookie("main")?, cookie("temp")?);
        let mut revisions = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if revisions.database != Some(database) {
            let Some(epoch) = revisions.epoch.checked_add(1) else {
                return Ok(None);
            };
            revisions.epoch = epoch;
            revisions.database = Some(database);
            revisions.tables.clear();
            self.watched.store(false, Ordering::Release);
            revisions.exhausted = false;
        }
        if revisions.exhausted {
            return Ok(None);
        }
        if names
            .iter()
            .any(|name| !revisions.tables.contains_key(*name))
        {
            let mut statement = conn.prepare(
                "SELECT name FROM pragma_table_list WHERE schema = 'main' AND type = 'table' AND wr = 0 \
                 AND name COLLATE NOCASE NOT IN (SELECT name FROM pragma_table_list WHERE schema = 'temp')",
            )?;
            let eligible = statement
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<BTreeSet<_>, _>>()?;
            if !names.iter().all(|name| eligible.contains(*name)) {
                return Ok(None);
            }
            conn.flush_prepared_statement_cache();
            for &name in names {
                if !revisions.tables.contains_key(name) {
                    revisions.tables.insert(name.to_owned(), 0);
                }
            }
            if !revisions.tables.is_empty() {
                self.watched.store(true, Ordering::Release);
            }
        }
        let stamps = names
            .iter()
            .map(|&name| revisions.tables.get(name).copied())
            .collect::<Option<Vec<_>>>();
        Ok(stamps.map(|stamps| (revisions.epoch, stamps)))
    }
}

impl NativeEngine {
    pub(crate) fn configured(mut conn: rusqlite::Connection) -> Result<Self, CellError> {
        use rusqlite::config::DbConfig;
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)?;
        conn.set_prepared_statement_cache_capacity(512);
        let user_sql = Arc::new(AtomicBool::new(false));
        let authorizer_flag = Arc::clone(&user_sql);
        let definitions = Arc::new(AtomicBool::new(false));
        let installing = Arc::clone(&definitions);
        let target = Arc::new(std::sync::Mutex::new(None::<String>));
        let statement_target = Arc::clone(&target);
        let table_revisions = TableRevisions::default();
        table_revisions.observe(&mut conn)?;
        let watched_tables = table_revisions.clone();
        conn.authorizer(Some(move |context: AuthContext<'_>| {
            let written = if let AuthAction::Insert { table_name }
            | AuthAction::Update { table_name, .. }
            | AuthAction::Delete { table_name } = context.action
            {
                Some(table_name)
            } else {
                None
            };
            let refused_write = written.is_some_and(|table| {
                if !installing.load(Ordering::Relaxed) {
                    return retained_table(table);
                }
                if context.accessor.is_some() {
                    return true;
                }
                if table
                    .get(..7)
                    .is_some_and(|head| head.eq_ignore_ascii_case("sqlite_"))
                {
                    return false;
                }
                let Ok(mut target) = statement_target.lock() else {
                    return true;
                };
                match target.as_deref() {
                    None => {
                        *target = Some(table.to_owned());
                        false
                    }
                    Some(own) => !own.eq_ignore_ascii_case(table),
                }
            });
            if refused_write
                || (authorizer_flag.load(Ordering::Relaxed)
                    && matches!(
                        context.action,
                        AuthAction::Transaction { .. } | AuthAction::Savepoint { .. }
                    ))
            {
                Authorization::Deny
            } else if let AuthAction::Delete { table_name } = context.action
                && watched_tables.watches(table_name)
            {
                Authorization::Ignore
            } else {
                Authorization::Allow
            }
        }))?;
        Ok(Self {
            table_revisions,
            conn,
            user_sql,
            definitions,
            target,
            journal_mode: std::cell::Cell::new(None),
            checkpoint_key: None,
        })
    }

    pub(super) fn table_revisions(
        &self,
        names: &[&str],
    ) -> Result<Option<(u64, Vec<u64>)>, CellError> {
        self.table_revisions.snapshot(self, names)
    }
}
