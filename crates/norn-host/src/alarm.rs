//! Portable durable alarm with Durable Object semantics (`_norn_host_alarm`)
//! and persisted wake scope (`_norn_host_scope`).
//!
//! Built purely over [`ActorSql`] (Primitive 1) and [`AlarmTrigger`] (Primitive 3):
//! - The alarm row lives in the actor's own `SQLite` database (`_norn_host_alarm`),
//!   so an alarm written inside a transaction commits or rolls back with it.
//! - The platform trigger (`AlarmTrigger::arm`) is only the wake signal: on fire,
//!   the row decides whether anything is due, and every actor start re-arms the
//!   trigger from the row via [`DurableAlarm::resync`].
//! - Delivery is at-least-once with exponential retry backoff (`2s ..= 60s`).

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};
use norn_cell::engine::SqlValue;
use tokio::sync::Mutex;

use crate::runtime::{ActorSql, AlarmTrigger};
use crate::sql::{col_i64, col_text};

/// The scheduled action name used by hosts with named schedule triggers.
pub const WAKE_ACTION: &str = "norn.wake";
/// A trigger never runs before its due time; early wakes re-arm for the row's time.
const EARLY_MS: i64 = 0;
/// First retry delay after a failed handler; doubles per retry.
const RETRY_FIRST_MS: i64 = 2_000;
/// Longest retry delay.
const RETRY_MAX_MS: i64 = 60_000;

/// Schema for the host alarm and scope tables.
pub const ALARM_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_alarm (id INTEGER PRIMARY KEY CHECK (id = 1), at INTEGER NOT NULL, retries INTEGER NOT NULL, generation INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS _norn_host_scope (id INTEGER PRIMARY KEY CHECK (id = 1), scope TEXT NOT NULL)";

/// SQL statement that upserts the alarm row inside an existing transaction.
pub const SET_ALARM_IN_TX_SQL: &str =
    "INSERT INTO _norn_host_alarm (id, at, retries, generation) VALUES (1, ?1, 0, 1)
 ON CONFLICT (id) DO UPDATE SET at = excluded.at, retries = 0, generation = generation + 1";

/// A delivery's retry information, matching a Durable Object's `alarm(info)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Delivery {
    /// Failed deliveries before this one.
    pub retry_count: i64,
}

#[derive(Debug, Clone, Copy)]
struct Row {
    at: i64,
    retries: i64,
    generation: i64,
}

/// Durable alarm coordinator for one actor instance.
#[derive(Debug, Default)]
pub struct DurableAlarm {
    /// Serializes row + trigger mutations and caches the last armed generation.
    lock: Mutex<Option<i64>>,
    /// Serializes concurrent `fire` executions so two triggers never overlap.
    run_lock: Mutex<()>,
    created: AtomicBool,
}

impl DurableAlarm {
    /// Create a fresh alarm coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    async fn ensure(&self, sql: &dyn ActorSql) -> Result<()> {
        if !self.created.load(Ordering::Acquire) {
            sql.exec_batch(ALARM_SCHEMA)
                .await
                .context("create the host alarm tables")?;
            self.created.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Whether the host alarm tables exist; reads never create them so a vacant
    /// cell leaves no trace.
    async fn exists(&self, sql: &dyn ActorSql) -> Result<bool> {
        if self.created.load(Ordering::Acquire) {
            return Ok(true);
        }
        let rows = sql
            .query(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('_norn_host_alarm', '_norn_host_scope')",
                &[],
            )
            .await?;
        let both = col_i64(rows.first().and_then(|row| row.first())) == Some(2);
        if both {
            self.created.store(true, Ordering::Release);
        }
        Ok(both)
    }

    async fn row(&self, sql: &dyn ActorSql) -> Result<Option<Row>> {
        if !self.exists(sql).await? {
            return Ok(None);
        }
        let rows = sql
            .query(
                "SELECT at, retries, generation FROM _norn_host_alarm WHERE id = 1",
                &[],
            )
            .await?;
        Ok(rows.first().and_then(|row| {
            Some(Row {
                at: col_i64(row.first())?,
                retries: col_i64(row.get(1))?,
                generation: col_i64(row.get(2))?,
            })
        }))
    }

    async fn write(sql: &dyn ActorSql, at: i64, retries: i64) -> Result<i64> {
        let rows = sql
            .execute(
                "INSERT INTO _norn_host_alarm (id, at, retries, generation) VALUES (1, ?1, ?2, 1)
                 ON CONFLICT (id) DO UPDATE SET at = excluded.at, retries = excluded.retries, generation = generation + 1
                 RETURNING generation",
                &[SqlValue::Integer(at), SqlValue::Integer(retries)],
            )
            .await?;
        col_i64(rows.first().and_then(|row| row.first())).context("the alarm generation")
    }

    /// Create the alarm tables before a transaction that sets the alarm.
    pub async fn prepare(&self, sql: &dyn ActorSql) -> Result<()> {
        self.ensure(sql).await
    }

    /// When the alarm fires next (Unix milliseconds), if set.
    pub async fn get(&self, sql: &dyn ActorSql) -> Result<Option<i64>> {
        let _held = self.lock.lock().await;
        Ok(self.row(sql).await?.map(|row| row.at))
    }

    /// Set the alarm to `at`; a passed time fires at once.
    pub async fn set(&self, sql: &dyn ActorSql, trigger: &dyn AlarmTrigger, at: i64) -> Result<()> {
        let mut armed = self.lock.lock().await;
        self.ensure(sql).await?;
        let generation = Self::write(sql, at, 0).await?;
        *armed = None;
        trigger.arm(at).await?;
        *armed = Some(generation);
        Ok(())
    }

    /// Move the alarm to `at` when none is set or the set one is later, and
    /// ensure the trigger is armed for the stored generation.
    pub async fn set_earliest(
        &self,
        sql: &dyn ActorSql,
        trigger: &dyn AlarmTrigger,
        at: i64,
    ) -> Result<()> {
        let mut armed = self.lock.lock().await;
        if let Some(row) = self.row(sql).await?
            && row.at <= at
        {
            if *armed == Some(row.generation) {
                return Ok(());
            }
            *armed = None;
            trigger.arm(row.at).await?;
            *armed = Some(row.generation);
            return Ok(());
        }
        self.ensure(sql).await?;
        let generation = Self::write(sql, at, 0).await?;
        *armed = None;
        trigger.arm(at).await?;
        *armed = Some(generation);
        Ok(())
    }

    /// Remove the alarm and disarm any pending trigger.
    pub async fn delete(&self, sql: &dyn ActorSql, trigger: &dyn AlarmTrigger) -> Result<()> {
        let mut armed = self.lock.lock().await;
        if !self.exists(sql).await? {
            *armed = None;
            return Ok(());
        }
        let _rows = sql
            .execute("DELETE FROM _norn_host_alarm WHERE id = 1", &[])
            .await?;
        *armed = None;
        trigger.disarm().await
    }

    /// Re-arm the trigger from the durable row on actor start or post-commit.
    pub async fn resync(&self, sql: &dyn ActorSql, trigger: &dyn AlarmTrigger) -> Result<()> {
        let mut armed = self.lock.lock().await;
        *armed = None;
        if let Some(row) = self.row(sql).await? {
            trigger.arm(row.at).await?;
            *armed = Some(row.generation);
        }
        Ok(())
    }

    /// Fire the alarm at `now`: run `handler` when the durable row is due.
    pub async fn fire<F, Fut>(
        &self,
        sql: &dyn ActorSql,
        trigger: &dyn AlarmTrigger,
        now: i64,
        handler: F,
    ) -> Result<()>
    where
        F: FnOnce(Delivery) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let _running = self.run_lock.lock().await;
        let (claimed, delivery) = {
            let mut armed = self.lock.lock().await;
            let Some(row) = self.row(sql).await? else {
                *armed = None;
                return Ok(());
            };
            if row.at > now.saturating_add(EARLY_MS) {
                *armed = None;
                trigger.arm(row.at).await?;
                *armed = Some(row.generation);
                return Ok(());
            }
            let shift = u32::try_from(row.retries.clamp(0, 16)).unwrap_or(16);
            let backoff = RETRY_FIRST_MS
                .saturating_mul(2_i64.saturating_pow(shift))
                .min(RETRY_MAX_MS);
            let retry_at = now.saturating_add(backoff);
            let generation = Self::write(sql, retry_at, row.retries.saturating_add(1)).await?;
            *armed = None;
            trigger.arm(retry_at).await?;
            *armed = Some(generation);
            (
                generation,
                Delivery {
                    retry_count: row.retries,
                },
            )
        };
        handler(delivery).await?;
        let mut armed = self.lock.lock().await;
        if self
            .row(sql)
            .await?
            .is_some_and(|row| row.generation == claimed)
        {
            let _rows = sql
                .execute("DELETE FROM _norn_host_alarm WHERE id = 1", &[])
                .await?;
            *armed = None;
            trigger.disarm().await?;
        }
        Ok(())
    }

    /// The scope a serving cell keeps for its alarm, if any.
    pub async fn scope(&self, sql: &dyn ActorSql) -> Result<Option<String>> {
        let _held = self.lock.lock().await;
        if !self.exists(sql).await? {
            return Ok(None);
        }
        let rows = sql
            .query("SELECT scope FROM _norn_host_scope WHERE id = 1", &[])
            .await?;
        Ok(col_text(rows.first().and_then(|row| row.first())))
    }

    /// Persist `scope` (JSON) for alarms.
    pub async fn keep_scope(&self, sql: &dyn ActorSql, scope: &str) -> Result<()> {
        let _held = self.lock.lock().await;
        self.ensure(sql).await?;
        let _rows = sql
            .execute(
                "INSERT INTO _norn_host_scope (id, scope) VALUES (1, ?1) ON CONFLICT (id) DO UPDATE SET scope = excluded.scope",
                &[SqlValue::Text(scope.to_owned())],
            )
            .await?;
        Ok(())
    }

    /// Forget a kept scope.
    pub async fn forget_scope(&self, sql: &dyn ActorSql) -> Result<()> {
        let _held = self.lock.lock().await;
        if !self.exists(sql).await? {
            return Ok(());
        }
        let _rows = sql
            .execute("DELETE FROM _norn_host_scope WHERE id = 1", &[])
            .await?;
        Ok(())
    }
}
