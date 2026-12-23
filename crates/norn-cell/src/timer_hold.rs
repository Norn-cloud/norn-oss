use norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE;
use norn_kernel::timer_schedule::{deadline, retry_attempt};

use crate::due_retry::{DueRetry, backoff};
use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::read::{HostReader, to_i64, to_u64};
use crate::store::{Consumption, HostStore, TimerEntry};
use crate::system::TIMER;

pub(crate) const ACTION_TIMER: &str = "_norn_action_timer";
pub(crate) const REFUSED_EVENT_TYPE: &str = "norn.action.timer.refused/v1";
pub(crate) const HELD_EVENT_TYPE: &str = "norn.action.timer.held/v1";
const QUANTITY_PREFIX: &str = "norn.quantity.expiry/";

pub(crate) const DDL: [&str; 3] = [
    r#"CREATE TABLE IF NOT EXISTS "_norn_action_timer" (
  "timer_id" TEXT NOT NULL,
  "incarnation" INTEGER NOT NULL,
  "held" INTEGER NOT NULL,
  "at" INTEGER NOT NULL,
  "quiet" INTEGER NOT NULL,
  "seen" INTEGER NOT NULL,
  "tried" INTEGER NOT NULL,
  "attempts" INTEGER NOT NULL,
  "fault" INTEGER NOT NULL,
  PRIMARY KEY ("timer_id")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_action_timer/next" ON "_norn_action_timer" ("held", "at", "seen", "quiet", "tried")"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_action_timer/fault" ON "_norn_action_timer" ("fault") WHERE "fault"=1"#,
];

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimerFailure {
    pub head: u64,
    pub sample: u64,
    pub now: u64,
    pub pauses: (u64, u64),
    pub fault: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TimerOutlook {
    pub next: Option<u64>,
    pub faulty: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverdueTimer {
    pub timer: norn_ir::RuntimeValue,
    pub due: u64,
    pub held: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    held: bool,
    attempts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wait {
    held: bool,
    at: u64,
    quiet: u64,
    seen: u64,
    tried: u64,
    attempts: u32,
    fault: bool,
}

#[derive(Clone, Copy)]
enum Change<'a> {
    Drop(&'a str),
    Add(&'a TimerEntry, u64),
    DropGone,
    AddMissing,
}

const GONE: &str = r#"NOT EXISTS (SELECT 1 FROM "_norn_timer" AS t WHERE t."timer_id"="_norn_action_timer"."timer_id" AND t."commit_seq"="_norn_action_timer"."incarnation")"#;
const MISSING: &str = r#"FROM "_norn_timer" AS t WHERE NOT EXISTS (SELECT 1 FROM "_norn_action_timer" AS a WHERE a."timer_id"=t."timer_id" AND a."incarnation"=t."commit_seq") AND (t."timer_id"<'norn.quantity.expiry/' OR t."timer_id">='norn.quantity.expiry0') AND json_type(t."timer",'$.payload.type')='text' AND json_extract(t."timer",'$.payload.type')=?1"#;
const COLUMNS: &str =
    r#""timer_id","incarnation","held","at","quiet","seen","tried","attempts","fault""#;

fn is_action_timer(entry: &TimerEntry) -> bool {
    entry
        .timer
        .pointer("/payload/type")
        .and_then(norn_ir::RuntimeValue::as_str)
        == Some(ACTION_TIMER_PAYLOAD_TYPE)
}

fn change_tracked<E: SqlEngine>(conn: &E, change: Change<'_>) -> Result<(), CellError> {
    let (adds, action, quantity) = match change {
        Change::Drop(_) | Change::DropGone => (false, false, false),
        Change::Add(entry, _) => (
            true,
            is_action_timer(entry),
            entry.timer_id.starts_with(QUANTITY_PREFIX),
        ),
        Change::AddMissing => (true, true, false),
    };
    if !crate::timer_hold_core::may_track(adds, action, quantity) {
        return Ok(());
    }
    let (sql, values) = match change {
        Change::Drop(timer_id) => (
            format!(r#"DELETE FROM "{ACTION_TIMER}" WHERE "timer_id"=?1"#),
            params![timer_id].to_vec(),
        ),
        Change::Add(entry, commit_seq) => (
            format!(r#"INSERT INTO "{ACTION_TIMER}" ({COLUMNS}) VALUES (?1,?2,0,?3,0,0,0,0,0)"#),
            params![
                entry.timer_id,
                to_i64(commit_seq, "timer incarnation")?,
                to_i64(entry.due, "timer due")?
            ]
            .to_vec(),
        ),
        Change::DropGone => (
            format!(r#"DELETE FROM "{ACTION_TIMER}" WHERE {GONE}"#),
            Vec::new(),
        ),
        Change::AddMissing => (
            format!(
                r#"INSERT INTO "{ACTION_TIMER}" ({COLUMNS}) SELECT t."timer_id",t."commit_seq",0,t."due",0,0,0,0,0 {MISSING}"#
            ),
            params![ACTION_TIMER_PAYLOAD_TYPE].to_vec(),
        ),
    };
    conn.execute(&sql, &values)
}

pub(crate) fn untrack<E: SqlEngine>(conn: &E, timer_id: &str) -> Result<(), CellError> {
    change_tracked(conn, Change::Drop(timer_id))
}

pub(crate) fn track<E: SqlEngine>(
    conn: &E,
    entry: &TimerEntry,
    commit_seq: u64,
) -> Result<(), CellError> {
    untrack(conn, &entry.timer_id)?;
    change_tracked(conn, Change::Add(entry, commit_seq))
}

pub(crate) fn match_tracked_timers<E: SqlEngine>(conn: &E) -> Result<(), CellError> {
    let found = conn.query_optional(
        &format!(
            r#"SELECT EXISTS (SELECT 1 FROM "{ACTION_TIMER}" WHERE {GONE}) OR EXISTS (SELECT 1 {MISSING})"#
        ),
        params![ACTION_TIMER_PAYLOAD_TYPE],
        |row| row.get::<i64>(0),
    )?;
    if crate::timer_hold_core::must_match(found) {
        change_tracked(conn, Change::DropGone)?;
        change_tracked(conn, Change::AddMissing)?;
    }
    Ok(())
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn known_wait(&self, timer_id: &str, incarnation: u64) -> Result<Option<Known>, CellError> {
        self.check_live()?;
        let row = self.conn.query_optional(
            &format!(
                r#"SELECT "incarnation","held","attempts" FROM "{ACTION_TIMER}" WHERE "timer_id"=?1"#
            ),
            params![timer_id],
            |row| {
                Ok((
                    row.get::<i64>(0)?,
                    Known {
                        held: row.get::<i64>(1)? != 0,
                        attempts: u32::try_from(row.get::<i64>(2)?).unwrap_or(u32::MAX),
                    },
                ))
            },
        )?;
        Ok(row
            .filter(|(stored, _known)| {
                crate::timer_hold_core::same_firing(u64::try_from(*stored).ok(), incarnation)
            })
            .map(|(_stored, known)| known))
    }

    pub(crate) fn is_held(&self, timer_id: &str, incarnation: u64) -> Result<bool, CellError> {
        Ok(self
            .known_wait(timer_id, incarnation)?
            .is_some_and(|known| known.held))
    }

    fn set_wait(&self, timer_id: &str, incarnation: u64, wait: &Wait) -> Result<(), CellError> {
        let time = |at| to_i64(crate::timer_hold_core::stored_time(at), "timer retry");
        self.conn.execute(
            &format!(
                r#"UPDATE "{ACTION_TIMER}" SET "held"=?3,"at"=?4,"quiet"=?5,"seen"=?6,"tried"=?7,"attempts"=?8,"fault"=?9 WHERE "timer_id"=?1 AND "incarnation"=?2"#
            ),
            params![
                timer_id,
                to_i64(incarnation, "timer incarnation")?,
                i64::from(wait.held),
                time(wait.at)?,
                time(wait.quiet)?,
                to_i64(wait.seen, "commit_seq")?,
                time(wait.tried)?,
                i64::from(wait.attempts),
                i64::from(wait.fault)
            ],
        )
    }

    fn pending_wait(&self, timer_id: &str, incarnation: u64) -> Result<Option<Known>, CellError> {
        let pending = self.is_pending(&Consumption::Timer {
            timer_id: timer_id.to_owned(),
            incarnation,
        })?;
        if !pending {
            return Ok(None);
        }
        self.known_wait(timer_id, incarnation)
    }

    pub(crate) fn write_hold(
        &self,
        timer_id: &str,
        incarnation: u64,
        hold: &TimerHold<'_>,
    ) -> Result<Option<bool>, CellError> {
        let Some(known) = self.pending_wait(timer_id, incarnation)? else {
            return Ok(None);
        };
        let first = !known.held;
        let attempts = retry_attempt(incarnation, Some((incarnation, known.attempts)));
        let after = |longest_ms: u64| {
            deadline(
                hold.now,
                hold.now,
                backoff(attempts, hold.pauses.first_ms, longest_ms),
            )
            .ok_or(CellError::OutOfRange("timer hold"))
        };
        let at = after(hold.pauses.after_change_ms)?;
        self.set_wait(
            timer_id,
            incarnation,
            &Wait {
                held: true,
                at,
                quiet: after(hold.pauses.quiet_ms)?.max(at),
                seen: crate::timer_hold_core::seen_commit(hold.head, first),
                tried: hold.now,
                attempts,
                fault: false,
            },
        )?;
        Ok(Some(first))
    }

    fn write_failure(
        &self,
        timer_id: &str,
        incarnation: u64,
        failure: &TimerFailure,
    ) -> Result<Option<DueRetry>, CellError> {
        let Some(known) = self.pending_wait(timer_id, incarnation)? else {
            return Ok(None);
        };
        let attempts = retry_attempt(incarnation, Some((incarnation, known.attempts)));
        let (first_ms, longest_ms) = failure.pauses;
        let eligible_at = deadline(
            failure.sample,
            failure.now,
            backoff(attempts, first_ms, longest_ms),
        )
        .ok_or(CellError::OutOfRange("timer retry"))?;
        self.set_wait(
            timer_id,
            incarnation,
            &Wait {
                held: known.held,
                at: eligible_at,
                quiet: eligible_at,
                seen: failure.head,
                tried: failure.now,
                attempts,
                fault: failure.fault,
            },
        )?;
        Ok(Some(DueRetry {
            incarnation,
            attempts,
            eligible_at,
        }))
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
        for event in events.iter().filter(|event| is_held_event(event)) {
            let incarnation = event.get("incarnation").and_then(|value| match value {
                norn_ir::RuntimeValue::Number(number) => number.to_string().parse().ok(),
                norn_ir::RuntimeValue::Null
                | norn_ir::RuntimeValue::Bool(_)
                | norn_ir::RuntimeValue::String(_)
                | norn_ir::RuntimeValue::Array(_)
                | norn_ir::RuntimeValue::Object(_) => None,
            });
            if let (Some(timer_id), Some(incarnation)) = (text(event, "timer"), incarnation) {
                self.set_wait(
                    &timer_id,
                    incarnation,
                    &Wait {
                        held: true,
                        at: 0,
                        quiet: 0,
                        seen,
                        tried: 0,
                        attempts: 0,
                        fault: false,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub fn overdue_action_timers(
        &self,
        now: u64,
        limit: usize,
    ) -> Result<Vec<OverdueTimer>, CellError> {
        self.check_live()?;
        let until = crate::timer_hold_core::stored_time(now);
        let rows = self.conn.query(
            &format!(
                r#"SELECT t."timer",t."due",a."held" FROM "{ACTION_TIMER}" AS a JOIN "{TIMER}" AS t ON t."timer_id"=a."timer_id" AND t."commit_seq"=a."incarnation" WHERE t."due"<=?1 ORDER BY t."due",t."timer_id" LIMIT ?2"#
            ),
            params![
                to_i64(until, "timer time")?,
                i64::try_from(limit)
                    .unwrap_or(MAX_SAFE_INTEGER)
                    .min(MAX_SAFE_INTEGER)
            ],
        )?;
        rows.into_iter()
            .map(|values| {
                let row = SqlRow(values);
                let timer: String = row.get(0)?;
                Ok(OverdueTimer {
                    timer: serde_json::from_str(&timer)?,
                    due: to_u64(row.get(1)?, "timer due")?,
                    held: row.get::<i64>(2)? != 0,
                })
            })
            .collect()
    }

    pub fn has_action_timers(&self) -> Result<bool, CellError> {
        Ok(!self.overdue_action_timers(u64::MAX, 1)?.is_empty())
    }
}

fn is_held_event(event: &norn_ir::RuntimeValue) -> bool {
    event.get("type").and_then(norn_ir::RuntimeValue::as_str) == Some(HELD_EVENT_TYPE)
}

pub(crate) fn is_timer_event(event: &norn_ir::RuntimeValue) -> bool {
    is_held_event(event)
        || event.get("type").and_then(norn_ir::RuntimeValue::as_str) == Some(REFUSED_EVENT_TYPE)
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn repeat_hold(
        &self,
        timer_id: &str,
        incarnation: u64,
        hold: &TimerHold<'_>,
    ) -> Result<Option<bool>, CellError> {
        self.with_timers(|reader| reader.write_hold(timer_id, incarnation, hold))
    }

    pub fn record_timer_failure(
        &self,
        timer_id: &str,
        incarnation: u64,
        failure: &TimerFailure,
    ) -> Result<Option<DueRetry>, CellError> {
        self.with_timers(|reader| reader.write_failure(timer_id, incarnation, failure))
    }

    pub fn match_action_timers(&self) -> Result<(), CellError> {
        self.with_timers(|reader| match_tracked_timers(reader.conn))
    }

    fn with_timers<T>(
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
