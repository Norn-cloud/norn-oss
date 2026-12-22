use norn_kernel::FactKey;
use norn_kernel::timer_schedule::{hold_retry, retry_attempt};

use crate::due_retry::{DUE_RETRY, backoff, timer_item};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::read::{HostReader, active_definition_version, to_i64, to_u64};
use crate::store::{Consumption, HostStore, MAIN_WORLD};
use crate::system::TIMER;

pub(crate) const TIMER_HOLD: &str = "_norn_timer_hold";

pub(crate) const DDL: [&str; 1] = [r#"CREATE TABLE IF NOT EXISTS "_norn_timer_hold" (
  "timer_id" TEXT NOT NULL,
  "incarnation" INTEGER NOT NULL,
  "since" INTEGER NOT NULL,
  "definitions" INTEGER NOT NULL,
  "root_type" TEXT NOT NULL,
  "object_id" TEXT NOT NULL,
  "version" INTEGER NOT NULL,
  PRIMARY KEY ("timer_id", "root_type", "object_id")
)"#];

pub(crate) const STOPPED: i64 = MAX_SAFE_INTEGER;

pub(crate) const RELEASED: &str = r#"(h."definitions"<>COALESCE((SELECT a."version" FROM "_norn_definition_active" AS a WHERE a."id"=1),0) OR h."version"<>COALESCE((SELECT v."version" FROM "_norn_version" AS v WHERE v."world"='main' AND v."root_type"=h."root_type" AND v."id"=h."object_id"),0))"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldPauses {
    pub first_ms: u64,
    pub longest_ms: u64,
    pub window_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TimerHold<'a> {
    pub action: &'a str,
    pub code: &'a str,
    pub bound: &'a [FactKey],
    pub now: u64,
    pub pauses: HoldPauses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Held {
    pub first: bool,
    pub next: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverdueAction {
    pub action: String,
    pub overdue: u64,
    pub oldest_due: u64,
    pub stopped: u64,
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn held_since(
        &self,
        timer_id: &str,
        incarnation: u64,
    ) -> Result<Option<u64>, CellError> {
        self.check_live()?;
        self.conn
            .query_optional(
                &format!(
                    r#"SELECT "since" FROM "{TIMER_HOLD}" WHERE "timer_id"=?1 AND "incarnation"=?2 LIMIT 1"#
                ),
                params![timer_id, to_i64(incarnation, "timer incarnation")?],
                |row| row.get::<i64>(0),
            )?
            .map(|since| to_u64(since, "timer hold"))
            .transpose()
    }

    pub(crate) fn write_hold(
        &self,
        timer_id: &str,
        incarnation: u64,
        hold: &TimerHold<'_>,
    ) -> Result<Option<Held>, CellError> {
        if !self.is_pending(&Consumption::Timer {
            timer_id: timer_id.to_owned(),
            incarnation,
        })? {
            return Ok(None);
        }
        let since = self.held_since(timer_id, incarnation)?;
        let first = since.is_none();
        let since = since.unwrap_or(hold.now);
        let item = timer_item(timer_id);
        let previous = self.conn.query_optional(
            &format!(r#"SELECT "incarnation","attempts" FROM "{DUE_RETRY}" WHERE "item"=?1"#),
            params![item],
            |row| Ok((row.get::<i64>(0)?, row.get::<i64>(1)?)),
        )?;
        let attempts = retry_attempt(
            incarnation,
            previous.and_then(|(seen, count)| {
                Some((
                    u64::try_from(seen).ok()?,
                    u32::try_from(count).unwrap_or(u32::MAX),
                ))
            }),
        );
        let next = hold_retry(
            hold.now,
            since,
            hold.pauses.window_ms,
            backoff(attempts, hold.pauses.first_ms, hold.pauses.longest_ms),
        );
        let incarnation = to_i64(incarnation, "timer incarnation")?;
        let eligible_at = match next {
            Some(at) => to_i64(at, "timer hold")?,
            None => STOPPED,
        };
        self.conn.execute(
            &format!(
                r#"INSERT INTO "{DUE_RETRY}" ("item","incarnation","attempts","eligible_at") VALUES (?1,?2,?3,?4) ON CONFLICT("item") DO UPDATE SET "incarnation"=excluded."incarnation","attempts"=excluded."attempts","eligible_at"=excluded."eligible_at""#
            ),
            params![item, incarnation, i64::from(attempts), eligible_at],
        )?;
        self.conn.execute(
            &format!(r#"DELETE FROM "{TIMER_HOLD}" WHERE "timer_id"=?1"#),
            params![timer_id],
        )?;
        let definitions = to_i64(
            active_definition_version(self.conn)?.unwrap_or(0),
            "definitions version",
        )?;
        let since = to_i64(since, "timer hold")?;
        let mut rows = std::collections::BTreeSet::new();
        for key in hold.bound {
            let object_type = key.object_type.as_str();
            rows.insert((
                self.root_type(object_type)?.to_owned(),
                key.key.clone(),
                self.version(MAIN_WORLD, object_type, &key.key)?,
            ));
        }
        if rows.is_empty() {
            rows.insert((String::new(), String::new(), 0));
        }
        for (root_type, object_id, version) in rows {
            self.conn.execute(
                &format!(
                    r#"INSERT INTO "{TIMER_HOLD}" ("timer_id","incarnation","since","definitions","root_type","object_id","version") VALUES (?1,?2,?3,?4,?5,?6,?7)"#
                ),
                params![
                    timer_id,
                    incarnation,
                    since,
                    definitions,
                    root_type,
                    object_id,
                    to_i64(version, "object version")?
                ],
            )?;
        }
        Ok(Some(Held { first, next }))
    }

    pub fn overdue_action_timers(&self, now: u64) -> Result<Vec<OverdueAction>, CellError> {
        self.check_live()?;
        let rows = self.conn.query(
            &format!(
                r#"SELECT json_extract(t."timer",'$.payload.action'),COUNT(*),MIN(t."due"),COUNT(CASE WHEN r."eligible_at"=?3 THEN 1 END) FROM "{TIMER}" AS t LEFT JOIN "{DUE_RETRY}" AS r ON r."item"=('timer/'||t."timer_id") AND r."incarnation"=t."commit_seq" WHERE json_type(t."timer",'$.payload.type')='text' AND json_extract(t."timer",'$.payload.type')=?1 AND json_type(t."timer",'$.payload.action')='text' AND t."due"<=?2 GROUP BY 1 ORDER BY 1"#
            ),
            params![
                norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE,
                to_i64(now, "timer time")?,
                STOPPED
            ],
        )?;
        rows.into_iter()
            .map(|values| {
                let row = SqlRow(values);
                Ok(OverdueAction {
                    action: row.get(0)?,
                    overdue: to_u64(row.get(1)?, "timer count")?,
                    oldest_due: to_u64(row.get(2)?, "timer due")?,
                    stopped: to_u64(row.get(3)?, "timer count")?,
                })
            })
            .collect()
    }

    pub fn has_action_timers(&self) -> Result<bool, CellError> {
        self.check_live()?;
        Ok(self
            .conn
            .query_optional(
                &format!(
                    r#"SELECT 1 FROM "{TIMER}" AS t WHERE json_type(t."timer",'$.payload.type')='text' AND json_extract(t."timer",'$.payload.type')=?1 LIMIT 1"#
                ),
                params![norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE],
                |row| row.get::<i64>(0),
            )?
            .is_some())
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn repeat_hold(
        &self,
        timer_id: &str,
        incarnation: u64,
        hold: &TimerHold<'_>,
    ) -> Result<Option<Held>, CellError> {
        self.persist_pending_fence();
        self.scrub.borrow().refuse_fenced()?;
        self.conn.transaction(|| {
            crate::open_checkpoint::check_fence(&self.conn)?;
            self.read().write_hold(timer_id, incarnation, hold)
        })
    }

    pub fn note_hold_seen(&self, timer_id: &str) -> Result<(), CellError> {
        self.persist_pending_fence();
        self.scrub.borrow().refuse_fenced()?;
        self.conn.transaction(|| -> Result<(), CellError> {
            crate::open_checkpoint::check_fence(&self.conn)?;
            self.conn.execute(
                &format!(
                    r#"UPDATE "{TIMER_HOLD}" SET "definitions"=COALESCE((SELECT a."version" FROM "_norn_definition_active" AS a WHERE a."id"=1),0),"version"=COALESCE((SELECT v."version" FROM "_norn_version" AS v WHERE v."world"='main' AND v."root_type"="{TIMER_HOLD}"."root_type" AND v."id"="{TIMER_HOLD}"."object_id"),0) WHERE "timer_id"=?1"#
                ),
                params![timer_id],
            )?;
            Ok(())
        })
    }

    pub fn prune_timer_holds(&self) -> Result<(), CellError> {
        self.persist_pending_fence();
        self.scrub.borrow().refuse_fenced()?;
        self.conn.transaction(|| -> Result<(), CellError> {
            crate::open_checkpoint::check_fence(&self.conn)?;
            self.conn.execute(
                &format!(
                    r#"DELETE FROM "{TIMER_HOLD}" WHERE NOT EXISTS (SELECT 1 FROM "{TIMER}" AS t WHERE t."timer_id"="{TIMER_HOLD}"."timer_id" AND t."commit_seq"="{TIMER_HOLD}"."incarnation")"#
                ),
                params![],
            )?;
            Ok(())
        })
    }
}
