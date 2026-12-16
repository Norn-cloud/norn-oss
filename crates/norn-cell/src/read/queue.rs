#![doc = " Pending outbox commands, due timers, pending observations, and run records."]

use norn_ir::RuntimeValue as Value;
use norn_kernel::world::outbox::Queue;
use norn_kernel::world::outbox_ledger::OperationLedger;
use serde::{Deserialize, Serialize};

use super::{HostReader, to_i64, to_u64};
use crate::engine::{SqlEngine, SqlRow, SqlValue, params};
use crate::error::CellError;
use crate::store::{Consumption, OutboxCommand, TimerEntry};
use crate::system::{INBOX, OUTBOX, OUTBOX_RECORD, RUN, TIMER};

macro_rules! queue_dto {
    ($( pub struct $n:ident { $( $(#[$fm:meta])* pub $f:ident : $t:ty ),* $(,)? } )*) => {$(
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $n { $( $(#[$fm])* pub $f: $t ),* }
    )*};
}

queue_dto! {
    pub struct PendingCommand {
        pub position: u64, pub commit_seq: u64, pub command: OutboxCommand, pub result: Option<Value>,
        #[serde(skip, default = "fifo")] pub queue: Queue,
    }
    pub struct PendingTimer { pub commit_seq: u64, pub timer: TimerEntry }
    pub struct RunRecord { pub command_id: String, pub generation: u64, pub attempt: u64, pub outcome: Value, pub consumed_commit_seq: Option<u64> }
    pub struct PendingObservation { pub position: u64, pub observation_id: String, pub observed: Value }
}

const fn fifo() -> Queue {
    Queue::Fifo
}

#[must_use]
pub fn classify(command: &Value) -> Queue {
    if command.get("payload").is_some_and(norn_builtins::parks) {
        Queue::Parked
    } else {
        Queue::Fifo
    }
}

fn decode_timer(row: &SqlRow) -> Result<PendingTimer, CellError> {
    Ok(PendingTimer {
        commit_seq: to_u64(row.get(0)?, "timer incarnation")?,
        timer: TimerEntry {
            timer_id: row.get(1)?,
            due: to_u64(row.get(2)?, "timer due")?,
            timer: serde_json::from_str(&row.get::<String>(3)?)?,
        },
    })
}

fn decode_observation(row: &SqlRow) -> Result<PendingObservation, CellError> {
    Ok(PendingObservation {
        position: to_u64(row.get(0)?, "position")?,
        observation_id: row.get(1)?,
        observed: serde_json::from_str(&row.get::<String>(2)?)?,
    })
}

impl<E: SqlEngine> HostReader<'_, E> {
    #[doc = " Pending outbox commands, in enqueue order."]
    pub fn pending_commands(&self) -> Result<Vec<PendingCommand>, CellError> {
        self.outbox_rows("", params![], "")
    }

    #[doc = " The oldest pending non-parked command."]
    pub fn head_command(&self) -> Result<Option<PendingCommand>, CellError> {
        Ok(self
            .outbox_rows(
                &format!("AND \"queue\" = '{}'", Queue::Fifo.as_str()),
                params![],
                " LIMIT 1",
            )?
            .into_iter()
            .next())
    }

    #[doc = " The pending result delivery of `command_id` at `generation`."]
    pub fn pending_result(
        &self,
        command_id: &str,
        generation: u64,
    ) -> Result<Option<PendingCommand>, CellError> {
        let Some(row) = self
            .pending_command(command_id)?
            .filter(|r| r.command.generation == generation && r.result.is_some())
        else {
            return Ok(None);
        };
        if self
            .outbox_ledger(command_id)?
            .is_some_and(|l| l.head_projection().outcome.is_none())
        {
            return Ok(None);
        }
        if row.queue == Queue::Parked {
            return Ok(Some(row));
        }
        Ok((self.head_command()?.map(|h| h.position) == Some(row.position)).then_some(row))
    }

    #[doc = " The unconsumed outbox row of `command_id`, if any."]
    pub fn pending_command(&self, command_id: &str) -> Result<Option<PendingCommand>, CellError> {
        Ok(self
            .outbox_rows("AND \"command_id\" = ?1", params![command_id], " LIMIT 1")?
            .into_iter()
            .next())
    }

    pub(crate) fn pending_at(&self, position: u64) -> Result<Option<PendingCommand>, CellError> {
        Ok(self
            .outbox_rows(
                "AND \"position\" = ?1",
                params![to_i64(position, "position")?],
                " LIMIT 1",
            )?
            .into_iter()
            .next())
    }

    #[doc = " Reconstruct the active [`OperationLedger`] of `command_id`."]
    pub fn outbox_ledger(&self, command_id: &str) -> Result<Option<OperationLedger>, CellError> {
        self.check_live()?;
        crate::outbox_ledger::load_active_ledger(self.conn, command_id)
    }

    fn outbox_rows(
        &self,
        filter: &str,
        bindings: &[SqlValue],
        limit: &str,
    ) -> Result<Vec<PendingCommand>, CellError> {
        self.check_live()?;
        let rows = self.conn.query(
            &format!("SELECT \"position\", \"commit_seq\", \"command_id\", \"generation\", \"idempotency_key\", \"deadline\", \"command\", \"result\", \"queue\" FROM \"{OUTBOX}\" WHERE \"consumed_commit_seq\" IS NULL {filter} ORDER BY \"position\"{limit}"),
            bindings,
        )?;
        rows.into_iter()
            .map(|values| {
                let row = SqlRow(values);
                let deadline: Option<i64> = row.get(5)?;
                let command: String = row.get(6)?;
                let result: Option<String> = row.get(7)?;
                let queue = Queue::parse(&row.get::<String>(8)?).ok_or_else(|| {
                    CellError::CorruptValue {
                        table: OUTBOX.to_owned(),
                        column: "queue".to_owned(),
                    }
                })?;
                Ok(PendingCommand {
                    position: to_u64(row.get(0)?, "position")?,
                    commit_seq: to_u64(row.get(1)?, "commit_seq")?,
                    command: OutboxCommand {
                        enqueue_position: None,
                        command_id: row.get(2)?,
                        generation: to_u64(row.get(3)?, "generation")?,
                        idempotency_key: row.get(4)?,
                        deadline: deadline.map(|v| to_u64(v, "deadline")).transpose()?,
                        command: Value::from_json_text(&command)
                            .map_err(|e| CellError::Encoding(e.to_string()))?,
                    },
                    result: result
                        .map(|t| {
                            Value::from_json_text(&t)
                                .map_err(|e| CellError::Encoding(e.to_string()))
                        })
                        .transpose()?,
                    queue,
                })
            })
            .collect()
    }

    fn one_timer(&self, sql: &str, args: &[SqlValue]) -> Result<Option<PendingTimer>, CellError> {
        self.check_live()?;
        self.conn.query_optional(sql, args, decode_timer)
    }

    #[doc = " Enumerate all pending timers, earliest due first (ties by id)."]
    pub fn pending_timers(&self) -> Result<Vec<PendingTimer>, CellError> {
        self.check_live()?;
        self.conn.query(&format!("SELECT \"commit_seq\", \"timer_id\", \"due\", \"timer\" FROM \"{TIMER}\" ORDER BY \"due\", \"timer_id\""), params![])?
            .into_iter().map(|v| decode_timer(&SqlRow(v))).collect()
    }

    #[doc = " One pending timer by its unique primary key."]
    pub fn pending_timer(&self, timer_id: &str) -> Result<Option<PendingTimer>, CellError> {
        self.one_timer(r#"SELECT "commit_seq","timer_id","due","timer" FROM "_norn_timer" WHERE "timer_id"=?1 LIMIT 1"#, params![timer_id])
    }

    #[doc = " The earliest ordinary timer due at `now` (ties by id), if any."]
    pub fn due_timer(&self, now: u64) -> Result<Option<PendingTimer>, CellError> {
        self.one_timer(
            r#"SELECT "commit_seq","timer_id","due","timer" FROM "_norn_timer" INDEXED BY "_norn_timer/ordinary_due" WHERE ("timer_id"<'norn.quantity.expiry/' OR "timer_id">='norn.quantity.expiry0') AND "due"<=?1 ORDER BY "due","timer_id" LIMIT 1"#,
            params![to_i64(now, "timer time")?],
        )
    }

    #[doc = " Earliest due host-owned quantity deadline."]
    pub fn due_quantity_timer(&self, now: u64) -> Result<Option<PendingTimer>, CellError> {
        self.one_timer(
            r#"SELECT "commit_seq","timer_id","due","timer" FROM "_norn_timer" INDEXED BY "_norn_timer/quantity_due" WHERE "timer_id" >= 'norn.quantity.expiry/' AND "timer_id" < 'norn.quantity.expiry0' AND "due"<=?1 ORDER BY "due","timer_id" LIMIT 1"#,
            params![to_i64(now, "quantity expiry time")?],
        )
    }

    #[doc = " Pending (unconsumed) observations, in ingestion order."]
    pub fn pending_observations(&self) -> Result<Vec<PendingObservation>, CellError> {
        self.check_live()?;
        self.conn.query(&format!("SELECT \"position\", \"observation_id\", \"observed\" FROM \"{INBOX}\" WHERE \"consumed_commit_seq\" IS NULL ORDER BY \"position\""), params![])?
            .into_iter().map(|v| decode_observation(&SqlRow(v))).collect()
    }

    #[doc = " One pending (unconsumed) observation by its id."]
    pub fn pending_observation(
        &self,
        observation_id: &str,
    ) -> Result<Option<PendingObservation>, CellError> {
        self.check_live()?;
        self.conn.query_optional(
            &format!("SELECT \"position\", \"observation_id\", \"observed\" FROM \"{INBOX}\" WHERE \"observation_id\" = ?1 AND \"consumed_commit_seq\" IS NULL"),
            params![observation_id],
            decode_observation,
        )
    }

    #[doc = " The runs of `command_id`, in order."]
    pub fn runs(&self, command_id: &str) -> Result<Vec<RunRecord>, CellError> {
        self.check_live()?;
        self.conn.query(
            &format!("SELECT \"generation\", \"attempt\", \"outcome\", \"consumed_commit_seq\" FROM \"{RUN}\" WHERE \"command_id\" = ?1 ORDER BY \"generation\", \"attempt\""),
            params![command_id],
        )?.into_iter().map(|values| {
            let row = SqlRow(values);
            let outcome: String = row.get(2)?;
            let consumed: Option<i64> = row.get(3)?;
            Ok(RunRecord {
                command_id: command_id.to_owned(),
                generation: to_u64(row.get(0)?, "generation")?,
                attempt: to_u64(row.get(1)?, "attempt")?,
                outcome: Value::from_json_text(&outcome).map_err(|e| CellError::Encoding(e.to_string()))?,
                consumed_commit_seq: consumed.map(|v| to_u64(v, "commit_seq")).transpose()?,
            })
        }).collect()
    }

    #[doc = " How many times any command was executed (`perform` runs)."]
    pub fn executions(&self) -> Result<u64, CellError> {
        self.check_live()?;
        to_u64(
            self.conn.query_row(
                &format!("SELECT COUNT(*) FROM \"{RUN}\""),
                params![],
                |row| row.get(0),
            )?,
            "executions",
        )
    }

    #[doc = " D1: sorted `(command_id, prior_generation_outcomes)`."]
    pub fn outbox_prior_outcomes(&self) -> Result<Vec<(String, Vec<u64>)>, CellError> {
        self.check_live()?;
        let mut out = Vec::new();
        for values in self.conn.query(
            &format!(
                "SELECT DISTINCT \"command_id\" FROM \"{OUTBOX_RECORD}\" ORDER BY \"command_id\""
            ),
            params![],
        )? {
            let id: String = SqlRow(values).get(0)?;
            if let Some(ledger) = self.outbox_ledger(&id)? {
                let prior: Vec<u64> = ledger
                    .prior_generations()
                    .iter()
                    .filter_map(|(g, r)| r.outcome().is_some().then_some(*g))
                    .collect();
                if !prior.is_empty() {
                    out.push((id, prior));
                }
            }
        }
        Ok(out)
    }

    #[doc = " Whether `consumption` names a pending delivery."]
    pub fn is_pending(&self, consumption: &Consumption) -> Result<bool, CellError> {
        self.check_live()?;
        match consumption {
            Consumption::Timer { timer_id, incarnation } => Ok(self.conn.query_optional(
                &format!("SELECT 1 FROM \"{TIMER}\" WHERE \"timer_id\" = ?1 AND \"commit_seq\" = ?2 LIMIT 1"),
                params![timer_id, to_i64(*incarnation, "incarnation")?],
                |row| row.get::<i64>(0),
            )?.is_some()),
            Consumption::Result { command_id, generation } => Ok(self.pending_result(command_id, *generation)?.is_some()),
            Consumption::Observation { observation_id } => Ok(self.conn.query_optional(
                &format!("SELECT 1 FROM \"{INBOX}\" WHERE \"observation_id\" = ?1 AND \"consumed_commit_seq\" IS NULL"),
                params![observation_id],
                |row| row.get::<i64>(0),
            )?.is_some()),
        }
    }
}
