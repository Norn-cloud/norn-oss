use serde::{Deserialize, Serialize};

use crate::engine::{MAX_SAFE_INTEGER, SqlEngine, params};
use crate::error::CellError;
use crate::fork_clock_core::{Aim, aim, reached};
use crate::promotion::{keep, read_kept};
use crate::promotion_core::Decision;
use crate::read::{HostReader, PendingTimer, to_i64};
use crate::store::HostStore;
use crate::system::{META, TIMER};
use crate::timer_hold::ACTION_TIMER;

#[doc = "`pub const CLOCK_BACK: &str`"]
pub const CLOCK_BACK: &str = "fork.clock_back";
#[doc = "`pub const CLOCK_OPEN: &str`"]
pub const CLOCK_OPEN: &str = "fork.clock_open";
#[doc = "`pub const CLOCK_LIMIT: &str`"]
pub const CLOCK_LIMIT: &str = "fork.clock_limit";

const CLOCK: &str = "fork:clock";
const TRIED: &str = "fork:tried/";
const TEN_YEARS_MS: u64 = 315_576_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Kept {
    now: u64,
    target: Option<u64>,
    open: bool,
    limit: u64,
}

const fn starts(now: u64) -> Kept {
    Kept {
        now,
        target: None,
        open: false,
        limit: now.saturating_add(TEN_YEARS_MS),
    }
}

fn write<E: SqlEngine>(engine: &E, kept: Kept) -> Result<(), CellError> {
    keep(engine, (CLOCK, &kept), (None, Decision::Pending))
}

fn forget_tried<E: SqlEngine>(engine: &E, last: Option<u64>, to: u64) -> Result<(), CellError> {
    if !crate::fork_clock_core::tries_again(last, to) {
        return Ok(());
    }
    engine.execute(
        &format!(r#"DELETE FROM "{META}" WHERE "key" GLOB ?1"#),
        params![format!("{TRIED}*")],
    )
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn untried_timer(
        &self,
        now: u64,
        (from, until): (u64, u64),
    ) -> Result<Option<(PendingTimer, u64)>, CellError> {
        self.check_live()?;
        let next = self.conn.query_optional(
                &format!(
                    r#"SELECT t."commit_seq",t."timer_id",t."due",t."timer" FROM "{TIMER}" AS t INDEXED BY "_norn_timer/due" JOIN "{ACTION_TIMER}" AS a ON a."timer_id"=t."timer_id" AND a."incarnation"=t."commit_seq" WHERE t."due">=?1 AND t."due"<=?2 AND NOT EXISTS (SELECT 1 FROM "{META}" AS m WHERE m."key"=?3||t."commit_seq"||'/'||t."timer_id") ORDER BY t."due",t."timer_id" LIMIT 1"#
                ),
                params![
                    to_i64(from, "timer time")?,
                    i64::try_from(until)
                        .unwrap_or(MAX_SAFE_INTEGER)
                        .min(MAX_SAFE_INTEGER),
                    TRIED
                ],
                crate::due_retry::pending_timer,
            )?;
        Ok(next.map(|next| {
            let at = crate::fork_clock_core::reached(now, next.timer.due);
            (next, at)
        }))
    }
}

impl<E: SqlEngine> HostStore<E> {
    fn kept_clock(&self) -> Result<Kept, CellError> {
        if self.fork.is_none() {
            return Err(CellError::WorldPerformForbidden);
        }
        let stored = self.read().clock_floor()?;
        let kept = read_kept(&self.conn, CLOCK)?.unwrap_or_else(|| starts(stored));
        Ok(Kept {
            now: reached(kept.now, stored),
            ..kept
        })
    }

    #[doc = "`pub fn open_clock(&self, wall: u64) -> Result<u64, CellError>`\n\n# Errors\n\n`Result<u64, CellError>`"]
    pub fn open_clock(&self, wall: u64) -> Result<u64, CellError> {
        if self.fork.is_none() {
            return Ok(wall);
        }
        if read_kept::<E, Kept>(&self.conn, CLOCK)?.is_some() {
            return Ok(self.kept_clock()?.now);
        }
        let stored = self.read().clock_floor()?;
        if self.frozen()?.is_some() {
            return Ok(stored);
        }
        let now = reached(wall, stored);
        self.write_tx(|| write(&self.conn, starts(now)))?;
        Ok(now)
    }

    #[doc = "`pub fn clock(&self) -> Result<(u64, bool), CellError>`\n\n# Errors\n\n`Result<(u64, bool), CellError>`"]
    pub fn clock(&self) -> Result<(u64, bool), CellError> {
        let kept = self.kept_clock()?;
        Ok((kept.now, !kept.open))
    }

    #[doc = "`pub fn aim_clock(&self, to: u64) -> Result<u64, CellError>`\n\n# Errors\n\n`Result<u64, CellError>`"]
    pub fn aim_clock(&self, to: u64) -> Result<u64, CellError> {
        self.match_action_timers()?;
        self.write_tx(|| {
            let kept = self.kept_clock()?;
            let refused = |code| Err(CellError::ComputeRefused(code));
            let open = kept.target.filter(|_target| kept.open);
            match aim(kept.now, open, kept.limit, to) {
                Aim::Toward => {}
                Aim::Back => return refused(CLOCK_BACK),
                Aim::Open => return refused(CLOCK_OPEN),
                Aim::TooFar => return refused(CLOCK_LIMIT),
            }
            forget_tried(&self.conn, kept.target, to)?;
            write(
                &self.conn,
                Kept {
                    target: Some(to),
                    open: true,
                    ..kept
                },
            )?;
            Ok(kept.now)
        })
    }

    #[doc = "`pub fn next_untried_timer(&self, until: u64) -> Result<Option<(PendingTimer, u64)>, CellError>`\n\n# Errors\n\n`Result<Option<(PendingTimer, u64)>, CellError>`"]
    pub fn next_untried_timer(&self, until: u64) -> Result<Option<(PendingTimer, u64)>, CellError> {
        let now = self.kept_clock()?.now;
        self.read().untried_timer(now, (0, until))
    }

    #[doc = "`pub fn next_timer_after(&self, now: u64) -> Result<Option<u64>, CellError>`\n\n# Errors\n\n`Result<Option<u64>, CellError>`"]
    pub fn next_timer_after(&self, now: u64) -> Result<Option<u64>, CellError> {
        let later = (now.saturating_add(1), u64::MAX);
        let next = self.read().untried_timer(now, later)?;
        Ok(next.map(|(_, at)| at))
    }

    #[doc = "`pub fn pass_timer(&self, tried: &PendingTimer, at: u64) -> Result<(), CellError>`\n\n# Errors\n\n`Result<(), CellError>`"]
    pub fn pass_timer(&self, tried: &PendingTimer, at: u64) -> Result<(), CellError> {
        self.write_tx(|| {
            let kept = self.kept_clock()?;
            let slot = format!("{TRIED}{}/{}", tried.commit_seq, tried.timer.timer_id);
            keep(&self.conn, (&slot, &at), (None, Decision::Pending))?;
            write(
                &self.conn,
                Kept {
                    now: reached(kept.now, at),
                    ..kept
                },
            )
        })
    }

    #[doc = "`pub fn reach_target(&self) -> Result<u64, CellError>`\n\n# Errors\n\n`Result<u64, CellError>`"]
    pub fn reach_target(&self) -> Result<u64, CellError> {
        self.write_tx(|| {
            let kept = self.kept_clock()?;
            let target = kept.target.unwrap_or(kept.now);
            let waiting = self.read().untried_timer(kept.now, (0, target))?;
            if waiting.is_some() {
                return Err(CellError::ComputeRefused(CLOCK_OPEN));
            }
            let now = reached(kept.now, target);
            write(
                &self.conn,
                Kept {
                    now,
                    open: false,
                    ..kept
                },
            )?;
            Ok(now)
        })
    }
}
