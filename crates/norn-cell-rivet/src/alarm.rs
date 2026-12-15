//! Thin Rivet adapter over [`norn_host::alarm::DurableAlarm`].

use anyhow::Result;
pub use norn_host::alarm::{Delivery, WAKE_ACTION};
use norn_host::alarm::{DurableAlarm, SET_ALARM_IN_TX_SQL};
use rivetkit::{Actor, BindParam, Ctx, SqliteDb, SqliteTransaction};

use crate::runtime_adapter::{RivetAlarmTrigger, RivetSql};

/// The durable alarm of one Rivet actor, backed by [`DurableAlarm`].
#[derive(Debug, Default)]
pub struct Alarm {
    inner: DurableAlarm,
}

impl Alarm {
    /// When the alarm fires next (Unix milliseconds), if set.
    ///
    /// # Errors
    /// Storage errors.
    pub async fn get<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Option<i64>> {
        self.inner.get(&RivetSql(ctx.sql())).await
    }

    /// Set the alarm to `at`; a passed time fires at once.
    ///
    /// # Errors
    /// Storage or scheduling errors.
    pub async fn set<A: Actor>(&self, ctx: &Ctx<A>, at: i64) -> Result<()> {
        self.inner
            .set(&RivetSql(ctx.sql()), &RivetAlarmTrigger(ctx), at)
            .await
    }

    /// Move the alarm to `at` when none is set or the set one is later.
    ///
    /// # Errors
    /// Storage or scheduling errors.
    pub async fn set_earliest<A: Actor>(&self, ctx: &Ctx<A>, at: i64) -> Result<()> {
        self.inner
            .set_earliest(&RivetSql(ctx.sql()), &RivetAlarmTrigger(ctx), at)
            .await
    }

    /// Create the alarm's tables before a transaction that sets it.
    ///
    /// # Errors
    /// Storage errors.
    pub async fn prepare(&self, db: &SqliteDb) -> Result<()> {
        self.inner.prepare(&RivetSql(db)).await
    }

    /// Set the alarm to `at` inside `tx` (after [`Self::prepare`]).
    ///
    /// # Errors
    /// Storage errors.
    pub async fn set_in(&self, tx: &SqliteTransaction, at: i64) -> Result<()> {
        tx.execute(SET_ALARM_IN_TX_SQL, Some(vec![BindParam::Integer(at)]))
            .await?;
        Ok(())
    }

    /// Remove the alarm.
    ///
    /// # Errors
    /// Storage or scheduling errors.
    pub async fn delete<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()> {
        self.inner
            .delete(&RivetSql(ctx.sql()), &RivetAlarmTrigger(ctx))
            .await
    }

    /// Re-arm the trigger from the row on actor start or after commit.
    ///
    /// # Errors
    /// Storage or scheduling errors.
    pub async fn resync<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()> {
        self.inner
            .resync(&RivetSql(ctx.sql()), &RivetAlarmTrigger(ctx))
            .await
    }

    /// The trigger fired at `now`: run `handler` when the alarm is due.
    ///
    /// # Errors
    /// Storage, scheduling, or handler errors.
    pub async fn fire<A: Actor, F, Fut>(&self, ctx: &Ctx<A>, now: i64, handler: F) -> Result<()>
    where
        F: FnOnce(Delivery) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        self.inner
            .fire(&RivetSql(ctx.sql()), &RivetAlarmTrigger(ctx), now, handler)
            .await
    }

    /// The scope a serving cell keeps for its alarm, if any.
    ///
    /// # Errors
    /// Storage errors.
    pub async fn scope<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Option<String>> {
        self.inner.scope(&RivetSql(ctx.sql())).await
    }

    /// Keep `scope` (JSON) for alarms.
    ///
    /// # Errors
    /// Storage errors.
    pub async fn keep_scope<A: Actor>(&self, ctx: &Ctx<A>, scope: &str) -> Result<()> {
        self.inner.keep_scope(&RivetSql(ctx.sql()), scope).await
    }

    /// Forget a kept scope.
    ///
    /// # Errors
    /// Storage errors.
    pub async fn forget_scope<A: Actor>(&self, ctx: &Ctx<A>) -> Result<()> {
        self.inner.forget_scope(&RivetSql(ctx.sql())).await
    }
}
