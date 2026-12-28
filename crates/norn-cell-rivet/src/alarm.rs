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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Row {
    at: i64,
    retries: i64,
    generation: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Armed {
    at: i64,
    generation: i64,
}

const fn can_skip_resync(armed: Option<Armed>, row: Row, now: i64) -> bool {
    match armed {
        Some(cur) => cur.at == row.at && row.at > now,
        None => false,
    }
}

#[async_trait::async_trait]
trait AlarmSchedule: Sync {
    async fn arm_trigger(&self, at: i64) -> Result<()>;
}

#[async_trait::async_trait]
impl<A: Actor> AlarmSchedule for Ctx<A> {
    async fn arm_trigger(&self, at: i64) -> Result<()> {
        arm(self, at).await
    }
}

#[derive(Debug, Default)]
#[doc = "`pub struct Alarm`"]
pub struct Alarm {
    lock: Mutex<Option<Armed>>,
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

    async fn arm_row(
        armed: &mut Option<Armed>,
        row: Row,
        sched: &impl AlarmSchedule,
    ) -> Result<()> {
        *armed = None;
        sched.arm_trigger(row.at).await?;
        *armed = Some(Armed {
            at: row.at,
            generation: row.generation,
        });
        Ok(())
    }

    async fn maybe_skip_earliest(
        armed: &mut Option<Armed>,
        row: Row,
        sched: &impl AlarmSchedule,
    ) -> Result<()> {
        if armed.is_some_and(|cur| cur.generation == row.generation) {
            return Ok(());
        }
        Self::arm_row(armed, row, sched).await
    }

    async fn sync_row(
        armed: &mut Option<Armed>,
        row: Option<Row>,
        now: Option<i64>,
        sched: &impl AlarmSchedule,
    ) -> Result<()> {
        let Some(row) = row else {
            *armed = None;
            return Ok(());
        };
        if let Some(now) = now
            && can_skip_resync(*armed, row, now)
        {
            *armed = Some(Armed {
                at: row.at,
                generation: row.generation,
            });
            return Ok(());
        }
        Self::arm_row(armed, row, sched).await
    }

    #[doc = "`pub async fn set_earliest<A: Actor>(&self, ctx: &Ctx<A>, at: i64) -> Result<()>`\n\n# Errors\n\n`Result<()>`"]
    pub async fn set_earliest<A: Actor>(&self, ctx: &Ctx<A>, at: i64) -> Result<()> {
        let mut armed = self.lock.lock().await;
        self.request(at);
        if let Some(row) = self.row(ctx.sql()).await?
            && row.at <= at
        {
            return Self::maybe_skip_earliest(&mut armed, row, ctx).await;
        }
        self.ensure(ctx.sql()).await?;
        let generation = Self::write(ctx.sql(), at, 0).await?;
        Self::arm_row(
            &mut armed,
            Row {
                at,
                retries: 0,
                generation,
            },
            ctx,
        )
        .await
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
        let row = self.row(ctx.sql()).await?;
        Self::sync_row(&mut armed, row, None, ctx).await
    }

    pub(crate) async fn resync_after_write<A: Actor>(&self, ctx: &Ctx<A>, now: i64) -> Result<()> {
        let mut armed = self.lock.lock().await;
        let row = self.row(ctx.sql()).await?;
        Self::sync_row(&mut armed, row, Some(now), ctx).await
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
                Self::arm_row(&mut armed, row, ctx).await?;
                return Ok(());
            }
            let shift = u32::try_from(row.retries.clamp(0, 16)).unwrap_or(16);
            let backoff = RETRY_FIRST_MS
                .saturating_mul(2_i64.saturating_pow(shift))
                .min(RETRY_MAX_MS);
            let retry_at = now.saturating_add(backoff);
            let next_retries = row.retries.saturating_add(1);
            let generation = Self::write(ctx.sql(), retry_at, next_retries).await?;
            Self::arm_row(
                &mut armed,
                Row {
                    at: retry_at,
                    retries: next_retries,
                    generation,
                },
                ctx,
            )
            .await?;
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
            Self::arm_row(
                &mut armed,
                Row {
                    at,
                    retries: 0,
                    generation,
                },
                ctx,
            )
            .await?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    #[derive(Default)]
    struct FakeSchedule {
        calls: std::sync::Mutex<Vec<i64>>,
        live: std::sync::Mutex<Option<i64>>,
        fail_next: AtomicBool,
    }

    impl FakeSchedule {
        fn set_fail_next(&self) {
            self.fail_next.store(true, Ordering::Release);
        }

        fn clear_fail_next(&self) {
            self.fail_next.store(false, Ordering::Release);
        }

        fn calls(&self) -> Vec<i64> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
        }

        fn call_count(&self) -> usize {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len()
        }

        fn live(&self) -> Option<i64> {
            *self.live.lock().unwrap_or_else(PoisonError::into_inner)
        }

        fn clear_live(&self) {
            *self.live.lock().unwrap_or_else(PoisonError::into_inner) = None;
        }

        fn deliver_if_due(&self, now: i64) -> Option<i64> {
            let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
            if live.is_some_and(|at| at <= now) {
                live.take()
            } else {
                None
            }
        }
    }

    #[async_trait::async_trait]
    impl AlarmSchedule for FakeSchedule {
        async fn arm_trigger(&self, at: i64) -> Result<()> {
            if self.fail_next.swap(false, Ordering::AcqRel) {
                *self.live.lock().unwrap_or_else(PoisonError::into_inner) = None;
                return Err(anyhow!("injected arm failure"));
            }
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(at);
            *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Some(at);
            Ok(())
        }
    }

    #[derive(Default)]
    struct LawCounts {
        skipped_same_future: usize,
        armed_earlier: usize,
        armed_later: usize,
        armed_overdue_eq: usize,
        armed_overdue_lt: usize,
        armed_after_failure: usize,
        armed_on_restart: usize,
        armed_none_row: usize,
    }

    async fn check_one_transition(
        initial: Option<Armed>,
        row: Option<Row>,
        now: Option<i64>,
        fail_arm: bool,
        counts: &mut LawCounts,
    ) -> Result<()> {
        let alarm = Alarm::default();
        *alarm.lock.lock().await = initial;
        let sched = FakeSchedule::default();
        if fail_arm {
            sched.set_fail_next();
        }
        let outcome = {
            let mut armed = alarm.lock.lock().await;
            Alarm::sync_row(&mut armed, row, now, &sched).await
        };
        let Some(stored) = row else {
            assert!(outcome.is_ok());
            assert_eq!(sched.calls(), Vec::<i64>::new());
            assert!(!alarm.is_set().await);
            counts.armed_none_row = counts.armed_none_row.saturating_add(1);
            return Ok(());
        };
        let should_skip = match (initial, now) {
            (Some(cur), Some(clock)) => cur.at == stored.at && stored.at > clock,
            _ => false,
        };
        if should_skip {
            assert!(outcome.is_ok());
            assert_eq!(sched.calls(), Vec::<i64>::new());
            assert!(alarm.is_set().await);
            let after = FakeSchedule::default();
            {
                let mut armed = alarm.lock.lock().await;
                Alarm::maybe_skip_earliest(&mut armed, stored, &after).await?;
            }
            assert_eq!(after.calls(), Vec::<i64>::new());
            counts.skipped_same_future = counts.skipped_same_future.saturating_add(1);
            return Ok(());
        }
        if fail_arm {
            assert!(outcome.is_err());
            assert_eq!(sched.calls(), Vec::<i64>::new());
            assert!(!alarm.is_set().await);
            let retry_sched = FakeSchedule::default();
            {
                let mut armed = alarm.lock.lock().await;
                Alarm::sync_row(
                    &mut armed,
                    Some(stored),
                    Some(stored.at.saturating_sub(1)),
                    &retry_sched,
                )
                .await?;
            }
            assert_eq!(retry_sched.calls(), vec![stored.at]);
            assert!(alarm.is_set().await);
            counts.armed_after_failure = counts.armed_after_failure.saturating_add(1);
            return Ok(());
        }
        assert!(outcome.is_ok());
        assert_eq!(sched.calls(), vec![stored.at]);
        assert!(alarm.is_set().await);
        match (initial, now) {
            (None, _) | (_, None) => {
                counts.armed_on_restart = counts.armed_on_restart.saturating_add(1);
            }
            (Some(cur), Some(_)) if stored.at < cur.at => {
                counts.armed_earlier = counts.armed_earlier.saturating_add(1);
            }
            (Some(cur), Some(_)) if stored.at > cur.at => {
                counts.armed_later = counts.armed_later.saturating_add(1);
            }
            (Some(_), Some(clock)) if stored.at == clock => {
                counts.armed_overdue_eq = counts.armed_overdue_eq.saturating_add(1);
            }
            (Some(_), Some(clock)) if stored.at < clock => {
                counts.armed_overdue_lt = counts.armed_overdue_lt.saturating_add(1);
            }
            (Some(_), Some(_)) => {}
        }
        Ok(())
    }

    #[tokio::test]
    async fn resync_after_write_law_covers_all_transitions() -> Result<()> {
        let mut counts = LawCounts::default();
        let initials = [
            None,
            Some(Armed {
                at: 100,
                generation: 1,
            }),
            Some(Armed {
                at: 200,
                generation: 1,
            }),
            Some(Armed {
                at: 300,
                generation: 1,
            }),
        ];
        let rows = [
            None,
            Some(Row {
                at: 100,
                retries: 0,
                generation: 2,
            }),
            Some(Row {
                at: 200,
                retries: 0,
                generation: 2,
            }),
            Some(Row {
                at: 300,
                retries: 0,
                generation: 2,
            }),
        ];
        let clocks = [None, Some(50), Some(100), Some(200), Some(300), Some(350)];
        for initial in initials {
            for row in rows {
                for now in clocks {
                    for fail_arm in [false, true] {
                        check_one_transition(initial, row, now, fail_arm, &mut counts).await?;
                    }
                }
            }
        }
        assert!(counts.skipped_same_future > 0);
        assert!(counts.armed_earlier > 0);
        assert!(counts.armed_later > 0);
        assert!(counts.armed_overdue_eq > 0);
        assert!(counts.armed_overdue_lt > 0);
        assert!(counts.armed_after_failure > 0);
        assert!(counts.armed_on_restart > 0);
        assert!(counts.armed_none_row > 0);
        Ok(())
    }

    struct Rng(u64);

    impl Rng {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        fn next_bits(&mut self, mask: u64) -> u64 {
            self.next_u64() & mask
        }
    }

    #[derive(Clone, Copy)]
    enum SequenceStep {
        WriteSame,
        WriteEarlier,
        WriteLater,
        ClearRow,
        DeliverDue,
        LoseWake,
        Restart,
        AdvanceClock,
    }

    impl SequenceStep {
        fn draw(rng: &mut Rng) -> Self {
            match rng.next_bits(15) {
                0..=2 => Self::WriteSame,
                3..=4 => Self::WriteEarlier,
                5..=6 => Self::WriteLater,
                7 => Self::ClearRow,
                8..=9 => Self::DeliverDue,
                10..=11 => Self::LoseWake,
                12 => Self::Restart,
                _ => Self::AdvanceClock,
            }
        }
    }

    #[derive(Default)]
    struct SequenceCounts {
        skipped_same_future: usize,
        rearmed_lost_due_eq: usize,
        rearmed_lost_due_lt: usize,
        recovered_same_after_failure: usize,
        recovered_prior_after_failure: usize,
        delivered_due: usize,
        restarted: usize,
        cleared: usize,
    }

    struct SequenceState {
        alarm: Alarm,
        sched: FakeSchedule,
        stored: Option<Row>,
        now: i64,
        next_gen: i64,
        armed_in_process: Option<i64>,
        failed_target: Option<i64>,
        prior_before_failure: Option<i64>,
    }

    impl SequenceState {
        fn new() -> Self {
            Self {
                alarm: Alarm::default(),
                sched: FakeSchedule::default(),
                stored: None,
                now: 100,
                next_gen: 1,
                armed_in_process: None,
                failed_target: None,
                prior_before_failure: None,
            }
        }

        fn next_row(&mut self, at: i64) -> Row {
            let generation = self.next_gen;
            self.next_gen = self.next_gen.saturating_add(1);
            Row {
                at,
                retries: 0,
                generation,
            }
        }

        async fn apply_write(
            &mut self,
            at: i64,
            fail_arm: bool,
            counts: &mut SequenceCounts,
        ) -> Result<()> {
            let row = self.next_row(at);
            self.stored = Some(row);
            let horizon = self.now.saturating_add(EARLY_MS);
            let unchanged_ahead = self.armed_in_process == Some(row.at) && row.at > horizon;
            let was_same_due_unscheduled = self.armed_in_process == Some(row.at)
                && row.at <= horizon
                && self.sched.live().is_none();
            let calls_before = self.sched.call_count();
            if fail_arm {
                self.sched.set_fail_next();
            }
            let outcome = {
                let mut armed = self.alarm.lock.lock().await;
                Alarm::sync_row(&mut armed, Some(row), Some(self.now), &self.sched).await
            };
            self.sched.clear_fail_next();
            if outcome.is_err() {
                assert!(!unchanged_ahead);
                assert!(!self.alarm.is_set().await);
                self.prior_before_failure = self.armed_in_process;
                self.failed_target = Some(row.at);
                self.armed_in_process = None;
                return Ok(());
            }
            if row.at > horizon {
                assert_eq!(self.sched.live(), Some(row.at));
            }
            if was_same_due_unscheduled {
                assert_eq!(self.sched.call_count(), calls_before.saturating_add(1));
                assert_eq!(self.sched.live(), Some(row.at));
                if row.at == horizon {
                    counts.rearmed_lost_due_eq = counts.rearmed_lost_due_eq.saturating_add(1);
                } else {
                    counts.rearmed_lost_due_lt = counts.rearmed_lost_due_lt.saturating_add(1);
                }
            }
            if unchanged_ahead {
                assert_eq!(self.sched.call_count(), calls_before);
                let mut armed = self.alarm.lock.lock().await;
                Alarm::maybe_skip_earliest(&mut armed, row, &self.sched).await?;
                assert_eq!(self.sched.call_count(), calls_before);
                counts.skipped_same_future = counts.skipped_same_future.saturating_add(1);
            } else {
                assert_eq!(self.sched.call_count(), calls_before.saturating_add(1));
                assert_eq!(self.sched.live(), Some(row.at));
            }
            if self.failed_target == Some(row.at) && row.at > horizon {
                counts.recovered_same_after_failure =
                    counts.recovered_same_after_failure.saturating_add(1);
            }
            if self.prior_before_failure == Some(row.at)
                && self.failed_target != Some(row.at)
                && row.at > horizon
            {
                counts.recovered_prior_after_failure =
                    counts.recovered_prior_after_failure.saturating_add(1);
            }
            self.armed_in_process = Some(row.at);
            self.failed_target = None;
            self.prior_before_failure = None;
            Ok(())
        }

        async fn apply_deliver_due(
            &mut self,
            rng: &mut Rng,
            counts: &mut SequenceCounts,
        ) -> Result<()> {
            if self.sched.deliver_if_due(self.now).is_none() {
                return Ok(());
            }
            let next_row = match rng.next_bits(3) {
                0 => None,
                1 => Some(self.next_row(self.now.saturating_add(10))),
                2 => Some(self.next_row(self.now.saturating_add(20))),
                _ => Some(self.next_row(self.now)),
            };
            self.stored = next_row;
            {
                let mut armed = self.alarm.lock.lock().await;
                Alarm::sync_row(&mut armed, next_row, None, &self.sched).await?;
            }
            if let Some(row) = next_row {
                assert_eq!(self.sched.live(), Some(row.at));
                self.armed_in_process = Some(row.at);
            } else {
                self.sched.clear_live();
                assert!(!self.alarm.is_set().await);
                self.armed_in_process = None;
            }
            self.failed_target = None;
            self.prior_before_failure = None;
            counts.delivered_due = counts.delivered_due.saturating_add(1);
            Ok(())
        }

        async fn apply_restart(
            &mut self,
            rng: &mut Rng,
            fail_arm: bool,
            counts: &mut SequenceCounts,
        ) -> Result<()> {
            self.alarm = Alarm::default();
            self.armed_in_process = None;
            self.failed_target = None;
            self.prior_before_failure = None;
            if rng.next_bits(1) == 0 {
                self.sched.clear_live();
            }
            let calls_before = self.sched.call_count();
            if fail_arm && self.stored.is_some() {
                self.sched.set_fail_next();
            }
            let outcome = {
                let mut armed = self.alarm.lock.lock().await;
                Alarm::sync_row(&mut armed, self.stored, None, &self.sched).await
            };
            self.sched.clear_fail_next();
            if outcome.is_err() {
                assert!(!self.alarm.is_set().await);
                self.failed_target = self.stored.map(|row| row.at);
                return Ok(());
            }
            if let Some(row) = self.stored {
                assert_eq!(self.sched.call_count(), calls_before.saturating_add(1));
                assert_eq!(self.sched.live(), Some(row.at));
                self.armed_in_process = Some(row.at);
            } else {
                assert_eq!(self.sched.call_count(), calls_before);
                assert!(!self.alarm.is_set().await);
            }
            counts.restarted = counts.restarted.saturating_add(1);
            Ok(())
        }

        async fn apply_step(
            &mut self,
            step: SequenceStep,
            rng: &mut Rng,
            counts: &mut SequenceCounts,
        ) -> Result<()> {
            let fail_arm = rng.next_bits(3) == 0;
            match step {
                SequenceStep::WriteSame => {
                    let at = self
                        .stored
                        .map_or_else(|| self.now.saturating_add(20), |row| row.at);
                    self.apply_write(at, fail_arm, counts).await?;
                }
                SequenceStep::WriteEarlier => {
                    let at = self.stored.map_or_else(
                        || self.now.saturating_add(10),
                        |row| row.at.saturating_sub(10).max(10),
                    );
                    self.apply_write(at, fail_arm, counts).await?;
                }
                SequenceStep::WriteLater => {
                    let at = self.stored.map_or_else(
                        || self.now.saturating_add(30),
                        |row| row.at.saturating_add(10),
                    );
                    self.apply_write(at, fail_arm, counts).await?;
                }
                SequenceStep::ClearRow => {
                    self.stored = None;
                    {
                        let mut armed = self.alarm.lock.lock().await;
                        Alarm::sync_row(&mut armed, None, Some(self.now), &self.sched).await?;
                    }
                    self.sched.clear_live();
                    assert!(!self.alarm.is_set().await);
                    assert_eq!(self.sched.live(), None);
                    self.armed_in_process = None;
                    self.failed_target = None;
                    self.prior_before_failure = None;
                    counts.cleared = counts.cleared.saturating_add(1);
                }
                SequenceStep::DeliverDue => self.apply_deliver_due(rng, counts).await?,
                SequenceStep::LoseWake => {
                    let _lost = self.sched.deliver_if_due(self.now);
                }
                SequenceStep::Restart => self.apply_restart(rng, fail_arm, counts).await?,
                SequenceStep::AdvanceClock => {
                    let next_now = match self.stored {
                        Some(row) if row.at > self.now => match rng.next_bits(3) {
                            0 => row.at,
                            1 => row.at.saturating_add(10),
                            _ => self.now.saturating_add(5),
                        },
                        Some(_) | None => self.now.saturating_add(10),
                    };
                    self.now = next_now.max(self.now);
                }
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn resync_sequence_property_preserves_schedule_and_recovers_lost_or_failed_wakes()
    -> Result<()> {
        let mut counts = SequenceCounts::default();
        for seed in 0_u64..400 {
            let mut rng = Rng(seed.wrapping_add(1));
            let mut state = SequenceState::new();
            for _ in 0..50 {
                let step = SequenceStep::draw(&mut rng);
                state.apply_step(step, &mut rng, &mut counts).await?;
            }
        }
        assert!(counts.skipped_same_future > 0);
        assert!(counts.rearmed_lost_due_eq > 0);
        assert!(counts.rearmed_lost_due_lt > 0);
        assert!(counts.recovered_same_after_failure > 0);
        assert!(counts.recovered_prior_after_failure > 0);
        assert!(counts.delivered_due > 0);
        assert!(counts.restarted > 0);
        assert!(counts.cleared > 0);
        Ok(())
    }
}
