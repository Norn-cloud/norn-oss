use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context as _, Result};
use rivetkit::{Actor, BindParam, ColumnValue, Ctx, SqliteDb, SqliteTransaction};
use tokio::sync::Mutex;

#[doc = "`pub const WAKE_ACTION: &str`"]
pub const WAKE_ACTION: &str = "norn.wake";
const EARLY_MS: i64 = 0;
const RETRY_FIRST_MS: i64 = 2_000;
const RETRY_MAX_MS: i64 = 60_000;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_alarm (id INTEGER PRIMARY KEY CHECK (id = 1), at INTEGER NOT NULL, retries INTEGER NOT NULL, generation INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS _norn_host_scope (id INTEGER PRIMARY KEY CHECK (id = 1), scope TEXT NOT NULL)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc = "`pub struct Delivery`"]
pub struct Delivery {
    #[doc = "`pub retry_count: i64`"]
    pub retry_count: i64,
}

#[derive(Debug, Clone, Copy)]
struct Row {
    at: i64,
    retries: i64,
    generation: i64,
}

#[derive(Debug, Default)]
#[doc = "`pub struct Alarm`"]
pub struct Alarm {
    lock: Mutex<Option<i64>>,
    requested: std::sync::Mutex<Option<i64>>,
    run_lock: Mutex<()>,
    created: AtomicBool,
}

fn settle(next: Option<i64>, requested: Option<i64>, stored: Option<i64>) -> Option<i64> {
    let at = |value: Option<i64>| value.map(|at| u64::try_from(at).unwrap_or(0));
    norn_kernel::timer_schedule::alarm_after_firing(at(next), at(requested), at(stored))
        .map(|at| i64::try_from(at).unwrap_or(i64::MAX))
}

fn integer(value: Option<&ColumnValue>) -> Option<i64> {
    match value {
        Some(ColumnValue::Integer(value)) => Some(*value),
        Some(
            ColumnValue::Null | ColumnValue::Float(_) | ColumnValue::Text(_) | ColumnValue::Blob(_),
        )
        | None => None,
    }
}

impl Alarm {
    fn request(&self, at: i64) {
        let mut requested = self
            .requested
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *requested = settle(Some(at), *requested, None);
    }

    fn take_requested(&self) -> Option<i64> {
        self.requested
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    async fn ensure(&self, db: &SqliteDb) -> Result<()> {
        if !self.created.load(Ordering::Acquire) {
            db.exec(SCHEMA)
                .await
                .context("create the host alarm tables")?;
            self.created.store(true, Ordering::Release);
        }
        Ok(())
    }

    async fn exists(&self, db: &SqliteDb) -> Result<bool> {
        if self.created.load(Ordering::Acquire) {
            return Ok(true);
        }
        let found = db
            .query(
                "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('_norn_host_alarm', '_norn_host_scope')",
                None,
            )
            .await?;
        let both = integer(found.rows.first().and_then(|row| row.first())) == Some(2);
        if both {
            self.created.store(true, Ordering::Release);
        }
        Ok(both)
    }

    async fn row(&self, db: &SqliteDb) -> Result<Option<Row>> {
        if !self.exists(db).await? {
            return Ok(None);
        }
        let result = db
            .query(
                "SELECT at, retries, generation FROM _norn_host_alarm WHERE id = 1",
                None,
            )
            .await?;
        Ok(result.rows.first().and_then(|row| {
            Some(Row {
                at: integer(row.first())?,
                retries: integer(row.get(1))?,
                generation: integer(row.get(2))?,
            })
        }))
    }

    async fn write(db: &SqliteDb, at: i64, retries: i64) -> Result<i64> {
        let result = db
            .execute(
                "INSERT INTO _norn_host_alarm (id, at, retries, generation) VALUES (1, ?1, ?2, 1)
                 ON CONFLICT (id) DO UPDATE SET at = excluded.at, retries = excluded.retries, generation = generation + 1
                 RETURNING generation",
                Some(vec![BindParam::Integer(at), BindParam::Integer(retries)]),
            )
            .await?;
        integer(result.rows.first().and_then(|row| row.first())).context("the alarm generation")
    }

    #[doc = "`pub async fn get<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Option<i64>>`\n\n# Errors\n\n`Result<Option<i64>>`"]
    pub async fn get<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Option<i64>> {
        let _held = self.lock.lock().await;
        Ok(self.row(ctx.sql()).await?.map(|row| row.at))
    }

    #[doc = "`pub async fn is_set(&self) -> bool`"]
    pub async fn is_set(&self) -> bool {
        self.lock.lock().await.is_some()
    }

    #[doc = "`pub async fn failed_wakes<A: Actor>(&self, ctx: &Ctx<A>) -> Result<u32>`\n\n# Errors\n\n`Result<u32>`"]
    pub async fn failed_wakes<A: Actor>(&self, ctx: &Ctx<A>) -> Result<u32> {
        let _held = self.lock.lock().await;
        Ok(self
            .row(ctx.sql())
            .await?
            .map_or(0, |row| u32::try_from(row.retries).unwrap_or(0)))
    }

    #[doc = "`pub async fn set_earliest<A: Actor>(&self, ctx: &Ctx<A>, at: i64) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn set_earliest<A: Actor>(&self, ctx: &Ctx<A>, at: i64) -> Result<()> {
        let mut armed = self.lock.lock().await;
        self.request(at);
        if let Some(row) = self.row(ctx.sql()).await?
            && row.at <= at
        {
            if *armed == Some(row.generation) {
                return Ok(());
            }
            *armed = None;
            arm(ctx, row.at).await?;
            *armed = Some(row.generation);
            return Ok(());
        }
        self.ensure(ctx.sql()).await?;
        let generation = Self::write(ctx.sql(), at, 0).await?;
        *armed = None;
        arm(ctx, at).await?;
        *armed = Some(generation);
        Ok(())
    }

    #[doc = "`pub async fn prepare(&self, db: &SqliteDb) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn prepare(&self, db: &SqliteDb) -> Result<()> {
        self.ensure(db).await
    }

    #[doc = "`pub async fn set_in(&self, tx: &SqliteTransaction, at: i64) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn set_in(&self, tx: &SqliteTransaction, at: i64) -> Result<()> {
        tx.execute(
            "INSERT INTO _norn_host_alarm (id, at, retries, generation) VALUES (1, ?1, 0, 1)
             ON CONFLICT (id) DO UPDATE SET at = excluded.at, retries = 0, generation = generation + 1",
            Some(vec![BindParam::Integer(at)]),
        )
        .await?;
        Ok(())
    }

    #[doc = "`pub async fn delete<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn delete<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()> {
        let mut armed = self.lock.lock().await;
        if !self.exists(ctx.sql()).await? {
            *armed = None;
            return Ok(());
        }
        ctx.sql()
            .run("DELETE FROM _norn_host_alarm WHERE id = 1", None)
            .await?;
        *armed = None;
        disarm(ctx, None).await
    }

    #[doc = "`pub async fn resync<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn resync<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()> {
        let mut armed = self.lock.lock().await;
        *armed = None;
        if let Some(row) = self.row(ctx.sql()).await? {
            arm(ctx, row.at).await?;
            *armed = Some(row.generation);
        }
        Ok(())
    }

    #[doc = "`pub async fn fire<A: Actor, F, Fut>(&self, ctx: &Ctx<A>, now: i64, handler: F) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn fire<A: Actor, F, Fut>(&self, ctx: &Ctx<A>, now: i64, handler: F) -> Result<()>
    where
        F: FnOnce(Delivery) -> Fut,
        Fut: Future<Output = Result<Option<i64>>>,
    {
        let _running = self.run_lock.lock().await;
        let (claimed, delivery) = {
            let mut armed = self.lock.lock().await;
            let Some(row) = self.row(ctx.sql()).await? else {
                *armed = None;
                return Ok(());
            };
            if row.at > now.saturating_add(EARLY_MS) {
                *armed = None;
                arm(ctx, row.at).await?;
                *armed = Some(row.generation);
                return Ok(());
            }
            let shift = u32::try_from(row.retries.clamp(0, 16)).unwrap_or(16);
            let backoff = RETRY_FIRST_MS
                .saturating_mul(2_i64.saturating_pow(shift))
                .min(RETRY_MAX_MS);
            let retry_at = now.saturating_add(backoff);
            let generation =
                Self::write(ctx.sql(), retry_at, row.retries.saturating_add(1)).await?;
            *armed = None;
            arm(ctx, retry_at).await?;
            *armed = Some(generation);
            let _earlier = self.take_requested();
            (
                generation,
                Delivery {
                    retry_count: row.retries,
                },
            )
        };
        let next = handler(delivery).await?;
        let mut armed = self.lock.lock().await;
        let stored = self
            .row(ctx.sql())
            .await?
            .filter(|row| row.generation != claimed)
            .map(|row| row.at);
        if let Some(at) = settle(next, self.take_requested(), stored) {
            let generation = Self::write(ctx.sql(), at, 0).await?;
            *armed = None;
            arm(ctx, at).await?;
            *armed = Some(generation);
        } else {
            ctx.sql()
                .run("DELETE FROM _norn_host_alarm WHERE id = 1", None)
                .await?;
            *armed = None;
            disarm(ctx, None).await?;
        }
        Ok(())
    }

    #[doc = "`pub async fn scope<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Option<String>>`\n\n# Errors\n\n`Result<Option<String>>`"]
    pub async fn scope<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Option<String>> {
        let _held = self.lock.lock().await;
        if !self.exists(ctx.sql()).await? {
            return Ok(None);
        }
        let result = ctx
            .sql()
            .query("SELECT scope FROM _norn_host_scope WHERE id = 1", None)
            .await?;
        Ok(match result.rows.first().and_then(|row| row.first()) {
            Some(ColumnValue::Text(scope)) => Some(scope.clone()),
            Some(
                ColumnValue::Null
                | ColumnValue::Integer(_)
                | ColumnValue::Float(_)
                | ColumnValue::Blob(_),
            )
            | None => None,
        })
    }

    #[doc = "`pub async fn keep_scope<A: Actor>(&self, ctx: &Ctx<A>, scope: &str) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn keep_scope<A: Actor>(&self, ctx: &Ctx<A>, scope: &str) -> Result<()> {
        let _held = self.lock.lock().await;
        self.ensure(ctx.sql()).await?;
        ctx.sql()
            .run(
                "INSERT INTO _norn_host_scope (id, scope) VALUES (1, ?1) ON CONFLICT (id) DO UPDATE SET scope = excluded.scope",
                Some(vec![BindParam::Text(scope.to_owned())]),
            )
            .await?;
        Ok(())
    }

    #[doc = "`pub async fn forget_scope<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn forget_scope<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()> {
        let _held = self.lock.lock().await;
        if !self.exists(ctx.sql()).await? {
            return Ok(());
        }
        ctx.sql()
            .run("DELETE FROM _norn_host_scope WHERE id = 1", None)
            .await?;
        Ok(())
    }
}

async fn arm<A: Actor>(ctx: &Ctx<A>, at: i64) -> Result<()> {
    let id = ctx
        .schedule()
        .at(at, WAKE_ACTION, &[])
        .await
        .context("arm the alarm trigger")?;
    disarm(ctx, Some(&id)).await
}

async fn disarm<A: Actor>(ctx: &Ctx<A>, keep: Option<&str>) -> Result<()> {
    for event in ctx.schedule().list().await? {
        if event.action == WAKE_ACTION && Some(event.id.as_str()) != keep {
            ctx.schedule().cancel(&event.id).await?;
        }
    }
    Ok(())
}
