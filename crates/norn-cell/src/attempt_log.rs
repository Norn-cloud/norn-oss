use serde::{Deserialize, Serialize};
use transparency_sha2::{Digest as _, Sha256};

use crate::CellError;
use crate::codec::canonical_json;
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};

const HOUR_MS: u64 = 3_600_000;
const DAY_MS: u64 = 86_400_000;
const GENESIS: &str = "norn/attempts@1";
pub const PERSON_ROWS: u64 = 50;
pub const WORKSPACE_ROWS: u64 = 500;
pub const DEFAULT_KEEP_DAYS: u32 = 400;
const VERIFY_PAGE: usize = 512;
pub const TOP: u64 = 9_007_199_254_740_991;
const LARGEST: i64 = 9_007_199_254_740_991;

const FORMAT: i64 = 0;
const TABLES: [&str; 5] = [
    "CREATE TABLE IF NOT EXISTS attempt_entry (
  seq INTEGER PRIMARY KEY, at INTEGER NOT NULL, actor TEXT, body TEXT NOT NULL, hash TEXT NOT NULL,
  mark TEXT NOT NULL
) STRICT",
    "CREATE INDEX IF NOT EXISTS attempt_entry_actor ON attempt_entry (actor, seq)",
    "CREATE INDEX IF NOT EXISTS attempt_entry_mark ON attempt_entry (mark)",
    "CREATE TABLE IF NOT EXISTS attempt_open (
  hour INTEGER NOT NULL, subject TEXT NOT NULL, first_at INTEGER NOT NULL, last_at INTEGER NOT NULL,
  times INTEGER NOT NULL, PRIMARY KEY (hour, subject)
) STRICT, WITHOUT ROWID",
    "CREATE TABLE IF NOT EXISTS attempt_day (
  day INTEGER NOT NULL, actor TEXT NOT NULL, used INTEGER NOT NULL, PRIMARY KEY (day, actor)
) STRICT, WITHOUT ROWID",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttemptTarget {
    pub object_type: String,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptReason {
    NotAllowed,
    RuleNotMet,
    LimitExceeded,
    InvalidRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Attempt {
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<AttemptTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<AttemptReason>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
enum Subject {
    Refused { attempt: Attempt },
    More { actor: Option<String> },
}

impl Subject {
    fn actor(&self) -> Option<&str> {
        match self {
            Self::Refused { attempt } => Some(&attempt.actor),
            Self::More { actor } => actor.as_deref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind", deny_unknown_fields)]
pub enum AttemptEntry {
    Refused {
        attempt: Attempt,
        first: u64,
        last: u64,
        count: u64,
    },
    More {
        actor: Option<String>,
        first: u64,
        last: u64,
        count: u64,
    },
    Keep {
        days: u32,
    },
    Removed {
        entries: u64,
        through: u64,
        hash: String,
        before: u64,
    },
}

impl AttemptEntry {
    fn of(subject: Subject, first: u64, last: u64, count: u64) -> Self {
        match subject {
            Subject::Refused { attempt } => Self::Refused {
                attempt,
                first,
                last,
                count,
            },
            Subject::More { actor } => Self::More {
                actor,
                first,
                last,
                count,
            },
        }
    }

    fn actor(&self) -> Option<&str> {
        match self {
            Self::Refused { attempt, .. } => Some(&attempt.actor),
            Self::More { actor, .. } => actor.as_deref(),
            Self::Keep { .. } | Self::Removed { .. } => None,
        }
    }

    fn removed(self) -> Option<(u64, String)> {
        if let Self::Removed { through, hash, .. } = self {
            Some((through, hash))
        } else {
            None
        }
    }

    fn days(self) -> Option<u32> {
        if let Self::Keep { days } = self {
            Some(days)
        } else {
            None
        }
    }

    fn at(&self, now: u64) -> u64 {
        match self {
            Self::Refused { last, .. } | Self::More { last, .. } => *last,
            Self::Keep { .. } | Self::Removed { .. } => now,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptAttempt {
    pub seq: u64,
    pub at: u64,
    pub entry: AttemptEntry,
    pub mark: String,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AttemptFilter<'q> {
    pub actor: Option<&'q str>,
    pub from: Option<u64>,
    pub to: Option<u64>,
    pub before: Option<u64>,
}

pub struct AttemptLog<E: SqlEngine> {
    engine: E,
    keep_days: u32,
    intact: bool,
}

fn bind(
    stored: impl Fn(i64) -> Option<u64>,
    numbers: &[u64],
    texts: &[Option<&str>],
) -> Result<Vec<SqlValue>, CellError> {
    let texts = texts
        .iter()
        .map(|text| text.map_or(SqlValue::Null, SqlValue::from));
    numbers
        .iter()
        .map(|number| {
            i64::try_from(*number)
                .ok()
                .filter(|value| stored(*value) == Some(*number))
                .map(SqlValue::Integer)
                .ok_or(CellError::OutOfRange("attempt log number"))
        })
        .chain(texts.map(Ok))
        .collect()
}

fn count(
    stored: impl Fn(i64) -> Option<u64>,
    row: &SqlRow,
    index: usize,
) -> Result<u64, CellError> {
    stored(row.get(index)?).ok_or(CellError::OutOfRange("attempt log"))
}

fn link(previous: &str, seq: u64, at: u64, body: &str) -> String {
    let mut hash = Sha256::new();
    for part in [previous, &seq.to_string(), &at.to_string(), body] {
        hash.update(part.len().to_be_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl<E: SqlEngine> AttemptLog<E> {
    pub fn open(engine: E, keep_days: u32, now: u64) -> Result<Self, CellError> {
        let mut log = Self {
            engine,
            keep_days,
            intact: false,
        };
        let known = |number| crate::history_selection::decode_high_water(Some(number), FORMAT);
        log.engine
            .query_optional("SELECT user_version FROM pragma_user_version", &[], |row| {
                count(known, row, 0)
            })?;
        for table in TABLES {
            log.engine.execute(table, &[])?;
        }
        log.intact = log.verify()?;
        log.engine.transaction::<_, CellError>(|| {
            log.close_hours(now)?;
            if log.recorded_days(0)? != Some(keep_days) {
                log.append(&AttemptEntry::Keep { days: keep_days }, now)?;
            }
            log.prune(now)
        })?;
        Ok(log)
    }

    #[must_use]
    pub const fn intact(&self) -> bool {
        self.intact
    }

    pub fn record(&self, attempt: Attempt, now: u64) -> Result<(), CellError> {
        self.engine.transaction(|| {
            self.close_hours(now)?;
            self.prune(now)?;
            let actor = attempt.actor.clone();
            let subject = Subject::Refused { attempt };
            if self.repeat(&subject, now)? {
                return Ok(());
            }
            let day = now.div_euclid(DAY_MS);
            if self.used(day, "")? >= WORKSPACE_ROWS {
                return self.count(&Subject::More { actor: None }, now);
            }
            if self.used(day, &actor)? >= PERSON_ROWS {
                let more = Subject::More { actor: Some(actor) };
                if !self.repeat(&more, now)? {
                    self.count(&more, now)?;
                    self.use_row(day, "")?;
                }
                return Ok(());
            }
            self.count(&subject, now)?;
            self.use_row(day, "")?;
            self.use_row(day, &actor)
        })
    }

    pub fn page(
        &self,
        filter: &AttemptFilter<'_>,
        limit: usize,
        now: u64,
    ) -> Result<Vec<KeptAttempt>, CellError> {
        self.engine.transaction::<_, CellError>(|| {
            self.close_hours(now)?;
            self.prune(now)
        })?;
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        let sql = if filter.actor.is_some() {
            "SELECT seq,at,body,mark FROM attempt_entry WHERE seq<?1 AND at>=?2 AND at<?3 AND actor=?5 ORDER BY seq DESC LIMIT ?4"
        } else {
            "SELECT seq,at,body,mark FROM attempt_entry WHERE seq<?1 AND at>=?2 AND at<?3 ORDER BY seq DESC LIMIT ?4"
        };
        let numbers = [
            filter.before.unwrap_or(TOP),
            filter.from.unwrap_or(0),
            filter.to.unwrap_or(TOP),
            limit.try_into().unwrap_or(0),
        ];
        let actor = filter.actor.map(Some);
        let rows = self
            .engine
            .query(sql, &bind(stored, &numbers, actor.as_slice())?)?;
        rows.into_iter()
            .map(|row| {
                let row = SqlRow(row);
                Ok(KeptAttempt {
                    seq: count(stored, &row, 0)?,
                    at: count(stored, &row, 1)?,
                    entry: serde_json::from_str(&row.get::<String>(2)?)?,
                    mark: row.get(3)?,
                })
            })
            .collect()
    }

    pub fn place(&self, mark: &str) -> Result<Option<u64>, CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        self.engine.query_optional(
            "SELECT seq FROM attempt_entry WHERE mark=?1",
            params![mark],
            |row| count(stored, row, 0),
        )
    }

    pub fn open_now(
        &self,
        actor: Option<&str>,
        limit: usize,
    ) -> Result<Vec<AttemptEntry>, CellError> {
        let mut found = self.open_rows(None)?;
        found.retain(|(subject, ..)| actor.is_none_or(|actor| subject.actor() == Some(actor)));
        found.reverse();
        found.truncate(limit);
        Ok(found
            .into_iter()
            .map(|(subject, first, last, count)| AttemptEntry::of(subject, first, last, count))
            .collect())
    }

    pub fn verify(&self) -> Result<bool, CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        let mut head = None::<(u64, String)>;
        loop {
            let after = head.as_ref().map_or(0, |(seq, _hash)| *seq);
            let numbers = [after, VERIFY_PAGE.try_into().unwrap_or(1)];
            let rows = self.engine.query(
                "SELECT seq,at,body,hash FROM attempt_entry WHERE seq>?1 ORDER BY seq LIMIT ?2",
                &bind(stored, &numbers, &[])?,
            )?;
            let last = rows.len() < VERIFY_PAGE;
            for row in rows {
                let row = SqlRow(row);
                let (seq, at) = (count(stored, &row, 0)?, count(stored, &row, 1)?);
                let (body, hash) = (row.get::<String>(2)?, row.get::<String>(3)?);
                let (earlier, previous) = match head.take() {
                    Some(head) => head,
                    None if seq == 1 => (0, GENESIS.to_owned()),
                    None => match self.latest_note(0, AttemptEntry::removed)? {
                        Some(removed) => removed,
                        None => return Ok(false),
                    },
                };
                if seq != earlier.saturating_add(1)
                    || hash != link(&previous, seq, at, &body)
                    || serde_json::from_str::<AttemptEntry>(&body).is_err()
                {
                    return Ok(false);
                }
                head = Some((seq, hash));
            }
            if last {
                return Ok(true);
            }
        }
    }

    fn latest_note<T>(
        &self,
        after: u64,
        pick: impl Fn(AttemptEntry) -> Option<T>,
    ) -> Result<Option<T>, CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        let rows = self.engine.query(
            "SELECT body FROM attempt_entry WHERE actor IS NULL AND seq>?1 ORDER BY seq DESC",
            &bind(stored, &[after], &[])?,
        )?;
        for row in rows {
            let body = SqlRow(row).get::<String>(0)?;
            if let Some(found) = serde_json::from_str(&body).ok().and_then(&pick) {
                return Ok(Some(found));
            }
        }
        Ok(None)
    }

    fn recorded_days(&self, after: u64) -> Result<Option<u32>, CellError> {
        self.latest_note(after, AttemptEntry::days)
    }

    fn head(&self) -> Result<(u64, String), CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        Ok(self
            .engine
            .query_optional(
                "SELECT seq,hash FROM attempt_entry ORDER BY seq DESC LIMIT 1",
                &[],
                |row| Ok((count(stored, row, 0)?, row.get::<String>(1)?)),
            )?
            .unwrap_or_else(|| (0, GENESIS.to_owned())))
    }

    fn append(&self, entry: &AttemptEntry, now: u64) -> Result<(), CellError> {
        let (last, previous) = self.head()?;
        let (seq, at) = (last.saturating_add(1), entry.at(now));
        let body = canonical_json(entry)?;
        let hash = link(&previous, seq, at, &body);
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        let texts = [entry.actor(), Some(body.as_str()), Some(hash.as_str())];
        self.engine.execute(
            "INSERT INTO attempt_entry (seq,at,actor,body,hash,mark) VALUES (?1,?2,?3,?4,?5,lower(hex(randomblob(16))))",
            &bind(stored, &[seq, at], &texts)?,
        )
    }

    fn open_rows(&self, closed: Option<u64>) -> Result<Vec<(Subject, u64, u64, u64)>, CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        self.engine
            .query(
                "SELECT subject,first_at,last_at,times FROM attempt_open WHERE hour<?1 ORDER BY hour,last_at,subject",
                &bind(stored, &[closed.unwrap_or(TOP)], &[])?,
            )?
            .into_iter()
            .map(|row| {
                let row = SqlRow(row);
                Ok((
                    serde_json::from_str(&row.get::<String>(0)?)?,
                    count(stored, &row, 1)?,
                    count(stored, &row, 2)?,
                    count(stored, &row, 3)?,
                ))
            })
            .collect()
    }

    fn close_hours(&self, now: u64) -> Result<(), CellError> {
        let hour = now.div_euclid(HOUR_MS);
        let closed = self.open_rows(Some(hour))?;
        if closed.is_empty() {
            return Ok(());
        }
        for (subject, first, last, count) in closed {
            self.append(&AttemptEntry::of(subject, first, last, count), now)?;
        }
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        self.engine.execute(
            "DELETE FROM attempt_open WHERE hour<?1",
            &bind(stored, &[hour], &[])?,
        )?;
        self.forget_days(now.div_euclid(DAY_MS))
    }

    fn forget_days(&self, today: u64) -> Result<(), CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        self.engine.execute(
            "DELETE FROM attempt_day WHERE day<?1",
            &bind(stored, &[today], &[])?,
        )
    }

    fn prune(&self, now: u64) -> Result<(), CellError> {
        while self.prune_page(now)? {}
        Ok(())
    }

    fn prune_page(&self, now: u64) -> Result<bool, CellError> {
        let today = now.div_euclid(DAY_MS);
        let before = today
            .saturating_sub(u64::from(self.keep_days))
            .saturating_mul(DAY_MS);
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        let limit = VERIFY_PAGE.try_into().unwrap_or(1);
        let oldest = self
            .engine
            .query(
                "SELECT seq,at FROM attempt_entry ORDER BY seq LIMIT ?1",
                &bind(stored, &[limit], &[])?,
            )?
            .into_iter()
            .map(|row| {
                let row = SqlRow(row);
                Ok((count(stored, &row, 0)?, count(stored, &row, 1)?))
            })
            .collect::<Result<Vec<_>, CellError>>()?;
        let Some((first, _)) = oldest.first().copied() else {
            return Ok(false);
        };
        let times: Vec<u64> = oldest
            .iter()
            .zip(first..)
            .take_while(|((seq, _), place)| seq == place)
            .map(|((_, at), _)| *at)
            .collect();
        let Some(through) = crate::attempt_retention::removable_through(first, &times, before)
        else {
            return Ok(false);
        };
        let Some(hash) = self.engine.query_optional(
            "SELECT hash FROM attempt_entry WHERE seq=?1",
            &bind(stored, &[through], &[])?,
            |row| row.get::<String>(0),
        )?
        else {
            return Ok(false);
        };
        let removed = AttemptEntry::Removed {
            entries: through.saturating_sub(first).saturating_add(1),
            through,
            hash,
            before,
        };
        self.append(&removed, now)?;
        if self.recorded_days(through)?.is_none() {
            self.append(
                &AttemptEntry::Keep {
                    days: self.keep_days,
                },
                now,
            )?;
        }
        self.engine.execute(
            "DELETE FROM attempt_entry WHERE seq<=?1",
            &bind(stored, &[through], &[])?,
        )?;
        Ok(through.saturating_sub(first).saturating_add(1) == limit)
    }

    fn repeat(&self, subject: &Subject, now: u64) -> Result<bool, CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        let hour = now.div_euclid(HOUR_MS);
        let subject = canonical_json(subject)?;
        let open = self
            .engine
            .query_optional(
                "SELECT times FROM attempt_open WHERE hour=?1 AND subject=?2",
                &bind(stored, &[hour], &[Some(&subject)])?,
                |row| count(stored, row, 0),
            )?
            .is_some();
        if open {
            self.engine.execute(
                "UPDATE attempt_open SET last_at=?2,times=times+1 WHERE hour=?1 AND subject=?3",
                &bind(stored, &[hour, now], &[Some(&subject)])?,
            )?;
        }
        Ok(open)
    }

    fn count(&self, subject: &Subject, now: u64) -> Result<(), CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        let subject = canonical_json(subject)?;
        self.engine.execute(
            "INSERT INTO attempt_open (hour,subject,first_at,last_at,times) VALUES (?1,?3,?2,?2,1) ON CONFLICT (hour,subject) DO UPDATE SET last_at=excluded.last_at,times=times+1",
            &bind(stored, &[now.div_euclid(HOUR_MS), now], &[Some(&subject)])?,
        )
    }

    fn used(&self, day: u64, actor: &str) -> Result<u64, CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        Ok(self
            .engine
            .query_optional(
                "SELECT used FROM attempt_day WHERE day=?1 AND actor=?2",
                &bind(stored, &[day], &[Some(actor)])?,
                |row| count(stored, row, 0),
            )?
            .unwrap_or(0))
    }

    fn use_row(&self, day: u64, actor: &str) -> Result<(), CellError> {
        let stored = |number| crate::history_selection::decode_high_water(Some(number), LARGEST);
        self.engine.execute(
            "INSERT INTO attempt_day (day,actor,used) VALUES (?1,?2,1) ON CONFLICT (day,actor) DO UPDATE SET used=used+1",
            &bind(stored, &[day], &[Some(actor)])?,
        )
    }
}
