use norn_kernel::FactKey;
use norn_kernel::timer_schedule::{hold_retry, retry_attempt};

use crate::due_retry::{DUE_RETRY, backoff, timer_item};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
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

struct Known {
    since: Option<u64>,
    attempts: Option<u32>,
}

enum HoldChange<'a> {
    Pause {
        definitions: i64,
        since: i64,
        key: (&'a str, &'a str, i64),
    },
    Seen,
    Lift,
    Prune,
}

impl HoldChange<'_> {
    const fn removes(&self) -> bool {
        matches!(self, Self::Lift | Self::Prune)
    }
}

pub(crate) fn stopped() -> Result<i64, CellError> {
    to_i64(crate::timer_hold_core::stored_wake(None), "timer retry")
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn known_hold(&self, timer_id: &str, incarnation: u64) -> Result<Known, CellError> {
        self.check_live()?;
        let row = self.conn.query_optional(
            &format!(
                r#"SELECT h."incarnation",h."since",r."incarnation",r."attempts" FROM (SELECT 1) LEFT JOIN "{TIMER_HOLD}" AS h ON h."timer_id"=?1 LEFT JOIN "{DUE_RETRY}" AS r ON r."item"=?2 LIMIT 1"#
            ),
            params![timer_id, timer_item(timer_id)],
            |row| {
                Ok((
                    row.get::<Option<i64>>(0)?,
                    row.get::<Option<i64>>(1)?,
                    row.get::<Option<i64>>(2)?,
                    row.get::<Option<i64>>(3)?,
                ))
            },
        )?;
        let (held, since, tried, attempts) = row.unwrap_or_default();
        let same = |seen: Option<i64>| {
            crate::timer_hold_core::same_firing(
                seen.and_then(|value| u64::try_from(value).ok()),
                incarnation,
            )
        };
        Ok(Known {
            since: since
                .filter(|_| same(held))
                .map(|value| to_u64(value, "timer hold"))
                .transpose()?,
            attempts: attempts
                .filter(|_| same(tried))
                .map(|count| u32::try_from(count).unwrap_or(u32::MAX)),
        })
    }

    pub(crate) fn held_since(
        &self,
        timer_id: &str,
        incarnation: u64,
    ) -> Result<Option<u64>, CellError> {
        Ok(self.known_hold(timer_id, incarnation)?.since)
    }

    fn change_hold(
        &self,
        (timer_id, incarnation): (&str, u64),
        change: &HoldChange<'_>,
    ) -> Result<(), CellError> {
        let pending = self.is_pending(&Consumption::Timer {
            timer_id: timer_id.to_owned(),
            incarnation,
        })?;
        if !crate::timer_hold_core::may_change(pending, change.removes()) {
            return Ok(());
        }
        let (sql, values): (String, Vec<SqlValue>) = match *change {
            HoldChange::Pause {
                definitions,
                since,
                key: (root_type, object_id, version),
            } => (
                format!(
                    r#"INSERT INTO "{TIMER_HOLD}" ("timer_id","incarnation","since","definitions","root_type","object_id","version") VALUES (?1,?2,?3,?4,?5,?6,?7)"#
                ),
                params![
                    timer_id,
                    to_i64(incarnation, "timer incarnation")?,
                    since,
                    definitions,
                    root_type,
                    object_id,
                    version
                ]
                .to_vec(),
            ),
            HoldChange::Seen => (
                format!(
                    r#"UPDATE "{TIMER_HOLD}" SET "definitions"=COALESCE((SELECT a."version" FROM "_norn_definition_active" AS a WHERE a."id"=1),0),"version"=COALESCE((SELECT v."version" FROM "_norn_version" AS v WHERE v."world"='main' AND v."root_type"="{TIMER_HOLD}"."root_type" AND v."id"="{TIMER_HOLD}"."object_id"),0) WHERE "timer_id"=?1"#
                ),
                params![timer_id].to_vec(),
            ),
            HoldChange::Lift => (
                format!(r#"DELETE FROM "{TIMER_HOLD}" WHERE "timer_id"=?1"#),
                params![timer_id].to_vec(),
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
        (attempts, next): (u32, Option<u64>),
    ) -> Result<(), CellError> {
        let eligible_at = crate::timer_hold_core::stored_wake(next);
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
    ) -> Result<Option<Held>, CellError> {
        if !self.is_pending(&Consumption::Timer {
            timer_id: timer_id.to_owned(),
            incarnation,
        })? {
            return Ok(None);
        }
        let known = self.known_hold(timer_id, incarnation)?;
        let since = known.since.unwrap_or(hold.now);
        let attempts = retry_attempt(
            incarnation,
            known.attempts.map(|count| (incarnation, count)),
        );
        let next = hold_retry(
            hold.now,
            since,
            hold.pauses.window_ms,
            backoff(attempts, hold.pauses.first_ms, hold.pauses.longest_ms),
        );
        self.pause_retry(timer_id, incarnation, (attempts, next))?;
        self.change_hold((timer_id, incarnation), &HoldChange::Lift)?;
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
        for (root_type, object_id, version) in &rows {
            self.change_hold(
                (timer_id, incarnation),
                &HoldChange::Pause {
                    definitions,
                    since,
                    key: (root_type, object_id, to_i64(*version, "object version")?),
                },
            )?;
        }
        Ok(Some(Held {
            first: known.since.is_none(),
            next,
        }))
    }

    pub fn overdue_action_timers(&self, now: u64) -> Result<Vec<OverdueAction>, CellError> {
        self.check_live()?;
        let stopped = crate::timer_hold_core::stored_wake(None);
        let rows = self.conn.query(
            &format!(
                r#"SELECT json_extract(t."timer",'$.payload.action'),COUNT(*),MIN(t."due"),COUNT(CASE WHEN r."eligible_at"=?3 THEN 1 END) FROM "{TIMER}" AS t LEFT JOIN "{DUE_RETRY}" AS r ON r."item"=('timer/'||t."timer_id") AND r."incarnation"=t."commit_seq" WHERE json_type(t."timer",'$.payload.type')='text' AND json_extract(t."timer",'$.payload.type')=?1 AND json_type(t."timer",'$.payload.action')='text' AND t."due"<=?2 GROUP BY 1 ORDER BY 1"#
            ),
            params![
                norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE,
                to_i64(now, "timer time")?,
                to_i64(stopped, "timer retry")?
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
        let ever = crate::timer_hold_core::stored_wake(None);
        Ok(!self.overdue_action_timers(ever)?.is_empty())
    }
}

impl<E: SqlEngine> HostStore<E> {
    pub(crate) fn repeat_hold(
        &self,
        timer_id: &str,
        incarnation: u64,
        hold: &TimerHold<'_>,
    ) -> Result<Option<Held>, CellError> {
        self.with_holds(|reader| reader.write_hold(timer_id, incarnation, hold))
    }

    pub fn note_hold_seen(&self, timer_id: &str, incarnation: u64) -> Result<(), CellError> {
        self.with_holds(|reader| reader.change_hold((timer_id, incarnation), &HoldChange::Seen))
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
