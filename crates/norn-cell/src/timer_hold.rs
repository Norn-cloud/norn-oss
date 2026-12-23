use norn_kernel::timer_schedule::{deadline, retry_attempt};

use crate::due_retry::{DUE_RETRY, backoff, timer_item};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::read::{HostReader, to_i64, to_u64};
use crate::store::{Consumption, HostStore};
use crate::system::TIMER;

pub(crate) const TIMER_HOLD: &str = "_norn_timer_hold";
pub(crate) const HELD_EVENT_TYPE: &str = "norn.action.timer.held/v1";

pub(crate) const DDL: [&str; 1] = [r#"CREATE TABLE IF NOT EXISTS "_norn_timer_hold" (
  "timer_id" TEXT NOT NULL,
  "incarnation" INTEGER NOT NULL,
  "seen" INTEGER NOT NULL,
  "again" INTEGER NOT NULL,
  "quiet" INTEGER NOT NULL,
  "tried" INTEGER NOT NULL,
  PRIMARY KEY ("timer_id")
)"#];

pub(crate) const CHANGED: &str =
    r#"h."seen"<(SELECT COALESCE(MAX(c."commit_seq"),0) FROM "_norn_receipt" AS c)"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoldPauses {
    pub first_ms: u64,
    pub after_change_ms: u64,
    pub quiet_ms: u64,
}

#[derive(Debug, Clone)]
pub struct TimerHold<'a> {
    pub action: &'a str,
    pub code: &'a str,
    pub head: u64,
    pub now: u64,
    pub pauses: HoldPauses,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverdueAction {
    pub action: String,
    pub overdue: u64,
    pub oldest_due: u64,
    pub refused: u64,
}

struct Known {
    held: bool,
    attempts: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldTry {
    pub seen: u64,
    pub again: u64,
    pub quiet: u64,
    pub tried: u64,
}

enum HoldChange {
    Keep(HeldTry),
    Note(HeldTry),
    Recall { seen: u64 },
    Prune,
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn known_hold(&self, timer_id: &str, incarnation: u64) -> Result<Known, CellError> {
        self.check_live()?;
        let row = self.conn.query_optional(
            &format!(
                r#"SELECT h."incarnation",r."incarnation",r."attempts" FROM (SELECT 1) LEFT JOIN "{TIMER_HOLD}" AS h ON h."timer_id"=?1 LEFT JOIN "{DUE_RETRY}" AS r ON r."item"=?2"#
            ),
            params![timer_id, timer_item(timer_id)],
            |row| {
                Ok((
                    row.get::<Option<i64>>(0)?,
                    row.get::<Option<i64>>(1)?,
                    row.get::<Option<i64>>(2)?,
                ))
            },
        )?;
        let (held, tried, attempts) = row.unwrap_or_default();
        let same = |stored: Option<i64>| {
            crate::timer_hold_core::same_firing(
                stored.and_then(|value| u64::try_from(value).ok()),
                incarnation,
            )
        };
        Ok(Known {
            held: same(held),
            attempts: attempts
                .filter(|_| same(tried))
                .map(|count| u32::try_from(count).unwrap_or(u32::MAX)),
        })
    }

    pub(crate) fn is_held(&self, timer_id: &str, incarnation: u64) -> Result<bool, CellError> {
        Ok(self.known_hold(timer_id, incarnation)?.held)
    }

    fn change_hold(
        &self,
        (timer_id, incarnation): (&str, u64),
        change: &HoldChange,
    ) -> Result<(), CellError> {
        let pending = self.is_pending(&Consumption::Timer {
            timer_id: timer_id.to_owned(),
            incarnation,
        })?;
        if !crate::timer_hold_core::may_change(pending, matches!(change, HoldChange::Prune)) {
            return Ok(());
        }
        let row = |attempt: &HeldTry| -> Result<Vec<SqlValue>, CellError> {
            Ok(params![
                timer_id,
                to_i64(incarnation, "timer incarnation")?,
                to_i64(attempt.seen, "commit_seq")?,
                to_i64(attempt.again, "timer hold")?,
                to_i64(attempt.quiet, "timer hold")?,
                to_i64(attempt.tried, "timer hold")?
            ]
            .to_vec())
        };
        let (sql, values) = match change {
            HoldChange::Keep(attempt) => (
                format!(
                    r#"INSERT INTO "{TIMER_HOLD}" ("timer_id","incarnation","seen","again","quiet","tried") VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT("timer_id") DO UPDATE SET "incarnation"=excluded."incarnation","seen"=excluded."seen","again"=excluded."again","quiet"=excluded."quiet","tried"=excluded."tried""#
                ),
                row(attempt)?,
            ),
            HoldChange::Note(attempt) => (
                format!(
                    r#"UPDATE "{TIMER_HOLD}" SET "seen"=?3,"again"=?4,"quiet"=?5,"tried"=?6 WHERE "timer_id"=?1 AND "incarnation"=?2"#
                ),
                row(attempt)?,
            ),
            HoldChange::Recall { seen } => (
                format!(
                    r#"INSERT INTO "{TIMER_HOLD}" ("timer_id","incarnation","seen","again","quiet","tried") VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT("timer_id") DO NOTHING"#
                ),
                row(&HeldTry {
                    seen: *seen,
                    again: 0,
                    quiet: 0,
                    tried: 0,
                })?,
            ),
            HoldChange::Prune => (
                format!(
                    r#"DELETE FROM "{TIMER_HOLD}" WHERE NOT EXISTS (SELECT 1 FROM "{TIMER}" AS t WHERE t."timer_id"="{TIMER_HOLD}"."timer_id" AND t."commit_seq"="{TIMER_HOLD}"."incarnation")"#
                ),
                Vec::new(),
            ),
        };
        self.conn.execute(&sql, &values)
    }

    fn pause_retry(
        &self,
        timer_id: &str,
        incarnation: u64,
        (attempts, eligible_at): (u32, u64),
    ) -> Result<(), CellError> {
        let eligible_at = crate::timer_hold_core::stored_time(eligible_at);
        self.conn.execute(
            &format!(
                r#"INSERT INTO "{DUE_RETRY}" ("item","incarnation","attempts","eligible_at") VALUES (?1,?2,?3,?4) ON CONFLICT("item") DO UPDATE SET "incarnation"=excluded."incarnation","attempts"=excluded."attempts","eligible_at"=excluded."eligible_at""#
            ),
            params![
                timer_item(timer_id),
                to_i64(incarnation, "timer incarnation")?,
                i64::from(attempts),
                to_i64(eligible_at, "timer hold")?
            ],
        )
    }

    pub(crate) fn write_hold(
        &self,
        timer_id: &str,
        incarnation: u64,
        hold: &TimerHold<'_>,
    ) -> Result<Option<bool>, CellError> {
        if !self.is_pending(&Consumption::Timer {
            timer_id: timer_id.to_owned(),
            incarnation,
        })? {
            return Ok(None);
        }
        let known = self.known_hold(timer_id, incarnation)?;
        let first = !known.held;
        let attempts = retry_attempt(
            incarnation,
            known.attempts.map(|count| (incarnation, count)),
        );
        let after = |longest_ms: u64| {
            deadline(
                hold.now,
                hold.now,
                backoff(attempts, hold.pauses.first_ms, longest_ms),
            )
            .ok_or(CellError::OutOfRange("timer hold"))
        };
        let again = after(hold.pauses.after_change_ms)?;
        self.pause_retry(timer_id, incarnation, (attempts, again))?;
        self.change_hold(
            (timer_id, incarnation),
            &HoldChange::Keep(HeldTry {
                seen: crate::timer_hold_core::seen_commit(hold.head, first),
                again,
                quiet: after(hold.pauses.quiet_ms)?.max(again),
                tried: hold.now,
            }),
        )?;
        Ok(Some(first))
    }

    pub(crate) fn recall_holds(
        &self,
        events: &[norn_ir::RuntimeValue],
        seen: u64,
    ) -> Result<(), CellError> {
        let text = |event: &norn_ir::RuntimeValue, name: &str| {
            event
                .get(name)
                .and_then(norn_ir::RuntimeValue::as_str)
                .map(str::to_owned)
        };
        for event in events {
            if text(event, "type").as_deref() != Some(HELD_EVENT_TYPE) {
                continue;
            }
            let incarnation = event.get("incarnation").and_then(|value| match value {
                norn_ir::RuntimeValue::Number(number) => number.to_string().parse().ok(),
                norn_ir::RuntimeValue::Null
                | norn_ir::RuntimeValue::Bool(_)
                | norn_ir::RuntimeValue::String(_)
                | norn_ir::RuntimeValue::Array(_)
                | norn_ir::RuntimeValue::Object(_) => None,
            });
            if let (Some(timer_id), Some(incarnation)) = (text(event, "timer"), incarnation) {
                self.change_hold((&timer_id, incarnation), &HoldChange::Recall { seen })?;
            }
        }
        Ok(())
    }

    pub fn overdue_action_timers(&self, now: u64) -> Result<Vec<OverdueAction>, CellError> {
        self.check_live()?;
        let until = crate::timer_hold_core::stored_time(now);
        let rows = self.conn.query(
            &format!(
                r#"SELECT json_extract(t."timer",'$.payload.action'),COUNT(*),MIN(t."due"),COUNT(h."timer_id") FROM "{TIMER}" AS t LEFT JOIN "{TIMER_HOLD}" AS h ON h."timer_id"=t."timer_id" AND h."incarnation"=t."commit_seq" WHERE json_type(t."timer",'$.payload.type')='text' AND json_extract(t."timer",'$.payload.type')=?1 AND json_type(t."timer",'$.payload.action')='text' AND t."due"<=?2 GROUP BY 1 ORDER BY 1"#
            ),
            params![
                norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE,
                to_i64(until, "timer time")?
            ],
        )?;
        rows.into_iter()
            .map(|values| {
                let row = SqlRow(values);
                Ok(OverdueAction {
                    action: row.get(0)?,
                    overdue: to_u64(row.get(1)?, "timer count")?,
                    oldest_due: to_u64(row.get(2)?, "timer due")?,
                    refused: to_u64(row.get(3)?, "timer count")?,
                })
            })
            .collect()
    }

    pub fn has_action_timers(&self) -> Result<bool, CellError> {
        Ok(!self.overdue_action_timers(u64::MAX)?.is_empty())
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn repeat_hold(
        &self,
        timer_id: &str,
        incarnation: u64,
        hold: &TimerHold<'_>,
    ) -> Result<Option<bool>, CellError> {
        self.with_holds(|reader| reader.write_hold(timer_id, incarnation, hold))
    }

    pub fn note_hold_seen(
        &self,
        timer_id: &str,
        incarnation: u64,
        attempt: HeldTry,
    ) -> Result<(), CellError> {
        self.with_holds(|reader| {
            reader.change_hold((timer_id, incarnation), &HoldChange::Note(attempt))
        })
    }

    pub fn prune_timer_holds(&self) -> Result<(), CellError> {
        self.with_holds(|reader| reader.change_hold(("", 0), &HoldChange::Prune))
    }

    fn with_holds<T>(
        &self,
        change: impl FnOnce(&HostReader<'_, E>) -> Result<T, CellError>,
    ) -> Result<T, CellError> {
        self.persist_pending_fence();
        self.scrub.borrow().refuse_fenced()?;
        self.conn.transaction(|| {
            crate::open_checkpoint::check_fence(&self.conn)?;
            change(&self.read())
        })
    }
}
