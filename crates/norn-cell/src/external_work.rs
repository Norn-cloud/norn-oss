mod desk;
mod record;

use norn_ir::RuntimeValue as Value;
use norn_kernel::world::outbox_ledger::ClaimClosure;
use serde::{Deserialize, Serialize};

use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::external_work_core::{Attempt, Evidence, Phase, Step};
use crate::read::{HostReader, to_i64, to_u64};

pub use desk::{
    ClaimAnswer, ClaimRequest, ExternalAttempt, ExternalClaim, ExternalEntry, ExternalList,
    ExternalStage, ReportAnswer, SettleAnswer, Settling,
};

pub const MAX_LEASE_MILLIS: u64 = 15 * 60 * 1000;
pub const MAX_REPORT_BYTES: usize = 64 * 1024;
pub const MAX_NOTE_BYTES: usize = 512;
pub(crate) const WORK: &str = "_norn_external_work";
const CLAIM_PARTS: i64 = 6;

pub(crate) const DDL: [&str; 5] = [
    r#"CREATE TABLE IF NOT EXISTS "_norn_external_work" (
  "command_id" TEXT NOT NULL, "generation" INTEGER NOT NULL, "operation" TEXT NOT NULL,
  "connector" TEXT NOT NULL, "target" TEXT, "position" INTEGER NOT NULL,
  "service" TEXT, "request" TEXT, "token" TEXT, "expires_at" INTEGER,
  "responsible" TEXT, "nonce" TEXT, "closed" INTEGER NOT NULL DEFAULT 0, "report" TEXT, "evidence" TEXT, "evidence_commit" INTEGER, "left_commit" INTEGER,
  PRIMARY KEY ("command_id", "generation")
)"#,
    r#"CREATE INDEX IF NOT EXISTS "_norn_external_work/lane" ON "_norn_external_work" ("connector", "position") WHERE "left_commit" IS NULL"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_external_work/operation" ON "_norn_external_work" ("operation", "generation")"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_external_work/request" ON "_norn_external_work" ("request") WHERE "request" IS NOT NULL"#,
    r#"CREATE UNIQUE INDEX IF NOT EXISTS "_norn_external_work/token" ON "_norn_external_work" ("token") WHERE "token" IS NOT NULL"#,
];

macro_rules! external_enum {
    ($( pub enum $name:ident { $( $variant:ident $({ $( $field:ident : $type:ty ),* $(,)? })? ),* $(,)? } )*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case", rename_all_fields = "camelCase", deny_unknown_fields)]
        pub enum $name { $( $variant $({ $( $field: $type ),* })? ),* }
    )*};
}

external_enum! {
    pub enum ExternalChange {
        Claim {
            command_id: String, generation: u64, connector: String, service: String,
            responsible: String, request: String, nonce: String, token: String, expires_at: u64,
        },
        Expire { command_id: String, generation: u64 },
        Report { command_id: String, generation: u64, service: String, outcome: ReportedOutcome, value: Value },
        KeepEvidence { command_id: String, generation: u64, service: String, outcome: ReportedOutcome, value: Value },
        Settle {
            command_id: String, generation: u64, revision: String, actor: String, decision: Settlement, note: String,
            fenced_at: Option<u64>,
        },
        FenceAll { actor: String },
    }
    pub enum Settlement {
        Confirm { ok: bool, value: Value },
        Reissue,
        RequireCompensation,
        Compensated { ok: bool },
        NotDispatched,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportedOutcome {
    Succeeded,
    Failed,
    TimedOut,
    Unknown,
}

impl ReportedOutcome {
    const fn settles(self) -> Result<bool, ClaimClosure> {
        match self {
            Self::Succeeded => Ok(true),
            Self::Failed => Ok(false),
            Self::TimedOut => Err(ClaimClosure::TimedOut),
            Self::Unknown => Err(ClaimClosure::Unknown),
        }
    }

    const fn teaches(self) -> Step {
        match self {
            Self::Succeeded => Step::LearnSuccess,
            Self::Failed | Self::TimedOut | Self::Unknown => Step::LearnOther,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeptReport {
    pub outcome: ReportedOutcome,
    pub value: Value,
    pub at: u64,
}

impl KeptReport {
    fn says(&self, outcome: ReportedOutcome, value: &Value) -> bool {
        self.outcome == outcome && self.value == *value
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WorkRow {
    command_id: String,
    generation: u64,
    operation: String,
    connector: String,
    target: Option<String>,
    service: Option<String>,
    token: Option<String>,
    nonce: Option<String>,
    evidence_commit: Option<u64>,
    expires_at: Option<u64>,
    closed: bool,
    report: Option<KeptReport>,
    evidence: Option<KeptReport>,
    left: bool,
    claim_parts: i64,
}

impl WorkRow {
    const fn attempt(&self) -> Attempt {
        Attempt {
            phase: match (self.closed, &self.report) {
                (true, _) => Phase::Closed,
                (false, Some(_)) => Phase::Reported,
                (false, None) if self.claim_parts != 0 => Phase::Claimed,
                (false, None) => Phase::Waiting,
            },
            evidence: match &self.evidence {
                None => Evidence::Nothing,
                Some(kept) if matches!(kept.outcome, ReportedOutcome::Succeeded) => {
                    Evidence::Success
                }
                Some(_) => Evidence::Other,
            },
            left: self.left,
        }
    }

    const fn held(&self) -> bool {
        self.claim_parts == CLAIM_PARTS
    }

    const fn running_at(&self, now: u64) -> bool {
        crate::external_work_core::running(self.attempt(), self.expires_at, now)
    }

    const fn learns_from(&self, outcome: ReportedOutcome) -> bool {
        crate::external_work_core::allowed(self.attempt(), outcome.teaches())
    }

    const fn unanswered(&self) -> bool {
        matches!(self.attempt().phase, Phase::Claimed)
    }
}

#[must_use]
pub(crate) fn is_external(command: &Value) -> bool {
    command
        .get("payload")
        .and_then(Value::as_object)
        .is_some_and(|payload| {
            payload.get("type").and_then(Value::as_str)
                == Some(norn_kernel::connector_function::CONNECTOR_COMMAND_PAYLOAD_TYPE)
                && !payload.contains_key("functionBinding")
                && payload.get("connector").and_then(Value::as_str).is_some()
        })
}

pub(crate) fn operation_text<E: SqlEngine>(
    conn: &E,
    command_id: &str,
) -> Result<String, CellError> {
    let cell = crate::cell_identity::read(conn)?;
    crate::outbox_ledger::operation_key_for_cell(cell.as_ref(), command_id)
        .map(|key| key.to_string())
}

fn kept(text: Option<String>) -> Result<Option<KeptReport>, CellError> {
    text.map(|text| serde_json::from_str(&text))
        .transpose()
        .map_err(CellError::from)
}

fn work_row(row: &SqlRow) -> Result<WorkRow, CellError> {
    Ok(WorkRow {
        command_id: row.get(0)?,
        generation: to_u64(row.get(1)?, "generation")?,
        operation: row.get(2)?,
        connector: row.get(3)?,
        target: row.get(4)?,
        service: row.get(5)?,
        token: row.get(6)?,
        expires_at: row
            .get::<Option<i64>>(7)?
            .map(|at| to_u64(at, "claim expiry"))
            .transpose()?,
        closed: row.get::<i64>(8)? != 0,
        report: kept(row.get(9)?)?,
        evidence: kept(row.get(10)?)?,
        nonce: row.get(11)?,
        evidence_commit: row
            .get::<Option<i64>>(12)?
            .map(|seq| to_u64(seq, "evidence commit"))
            .transpose()?,
        left: row.get::<i64>(13)? != 0,
        claim_parts: row.get(14)?,
    })
}

impl<E: SqlEngine> HostReader<'_, E> {
    fn external_rows(&self, rest: &str, bindings: &[SqlValue]) -> Result<Vec<WorkRow>, CellError> {
        self.check_live()?;
        self.conn
            .query(
                &format!("SELECT \"command_id\",\"generation\",\"operation\",\"connector\",\"target\",\"service\",\"token\",\"expires_at\",\"closed\",\"report\",\"evidence\",\"nonce\",\"evidence_commit\",\"left_commit\" IS NOT NULL,(\"service\" IS NOT NULL)+(\"request\" IS NOT NULL)+(\"token\" IS NOT NULL)+(\"expires_at\" IS NOT NULL)+(\"responsible\" IS NOT NULL)+(\"nonce\" IS NOT NULL) FROM \"{WORK}\" WHERE {rest}"),
                bindings,
            )?
            .into_iter()
            .map(|values| {
                let row = work_row(&SqlRow(values))?;
                if crate::external_work_core::whole(row.attempt(), row.held()) {
                    Ok(row)
                } else {
                    Err(CellError::CorruptValue {
                        table: WORK.to_owned(),
                        column: "token".to_owned(),
                    })
                }
            })
            .collect()
    }

    fn external_row(
        &self,
        rest: &str,
        bindings: &[SqlValue],
    ) -> Result<Option<WorkRow>, CellError> {
        Ok(self.external_rows(rest, bindings)?.into_iter().next())
    }

    fn external_work(
        &self,
        command_id: &str,
        generation: u64,
    ) -> Result<Option<WorkRow>, CellError> {
        self.external_row(
            "\"command_id\"=?1 AND \"generation\"=?2",
            params![command_id, to_i64(generation, "generation")?],
        )
    }

    fn open_work(&self, command_id: &str) -> Result<Option<WorkRow>, CellError> {
        self.external_row(
            "\"command_id\"=?1 AND \"left_commit\" IS NULL",
            params![command_id],
        )
    }

    fn lane_head(&self, connector: &str) -> Result<Option<WorkRow>, CellError> {
        self.external_row(
            "\"connector\"=?1 AND \"left_commit\" IS NULL ORDER BY \"position\" LIMIT 1",
            params![connector],
        )
    }

    fn fenceable_commands(&self) -> Result<Vec<(String, u64)>, CellError> {
        let mut commands = Vec::new();
        for pending in self.pending_commands()? {
            if let Some(ledger) = self.outbox_ledger(&pending.command.command_id)?
                && !ledger.is_terminal()
                && ledger.compensation().is_none()
            {
                commands.push((pending.command.command_id, pending.command.generation));
            }
        }
        Ok(commands)
    }

    fn earlier_attempts(&self, row: &WorkRow) -> Result<Vec<WorkRow>, CellError> {
        self.external_rows(
            "\"command_id\"=?1 AND \"generation\"<?2 ORDER BY \"generation\"",
            params![row.command_id, to_i64(row.generation, "generation")?],
        )
    }

    fn claimed_by(&self, command_id: &str, actor: &str) -> Result<bool, CellError> {
        Ok(self
            .external_row(
                "\"command_id\"=?1 AND (\"service\"=?2 OR \"responsible\"=?2) LIMIT 1",
                params![command_id, actor],
            )?
            .is_some())
    }
}
