use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use norn_kernel::{
    CellCommit, Command, CommandId, CommitError, CommitReceipt, Consumed, DueTimer, FactKey,
    FactVersion, Generation, LedgerSeq, LinkKey, ObservationId, OwnedRowsCommitProof, TimerId,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::{
    CommitRecord, SqliteCell, due_timer, from_runtime, written_link_versions, written_versions,
};
use crate::due_retry::DUE_RETRY;
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::reactive::{DecodeBudget, ReactiveLimits};
use crate::read::{HostReader, PendingTimer, to_i64, to_u64};
use crate::store::{Consumption, EffectRow, FactWriteRow, MAIN_WORLD, TimerEntry};
use crate::system::LEDGER;
use crate::timer_hold::{CHANGED, HELD_EVENT_TYPE, TIMER_HOLD, TimerHold};

const ACTION_TIMER_REFUSED_EVENT_TYPE: &str = "norn.action.timer.refused/v1";
const ACTION_TIMER_JOIN: &str = r#"LEFT JOIN "_norn_due_retry" AS r ON r."item"=('timer/'||t."timer_id") AND r."incarnation"=t."commit_seq""#;
const ACTION_TIMER_ORDINARY: &str =
    r#"(t."timer_id"<'norn.quantity.expiry/' OR t."timer_id">='norn.quantity.expiry0')"#;
const ACTION_TIMER_TYPE_MATCH: &str = r#"json_type(t."timer", '$.payload.type')='text' AND json_extract(t."timer", '$.payload.type')=?1"#;

#[derive(Default)]
pub(crate) struct CommitProofs {
    pub(crate) owned_rows: Option<OwnedRowsCommitProof>,
    pub(crate) stamp: Option<norn_kernel::CreatorStampProof>,
}

#[derive(Default)]
pub(crate) struct CommitAttachments<'a> {
    pub(crate) quantity: Option<(&'a [norn_ir::quantity_ledger::QuantityRequest], &'a str)>,
    pub(crate) quantity_auto_fence: bool,
    pub(crate) bookkeeping: Option<(norn_ir::RuntimeValue, Option<u64>)>,
    pub(crate) settling: Option<crate::store::ParkedSettlement>,
    pub(crate) hold: Option<HoldAttachment<'a>>,
}

pub(crate) struct HoldAttachment<'a> {
    pub(crate) timer_id: &'a str,
    pub(crate) incarnation: u64,
    pub(crate) hold: &'a TimerHold<'a>,
    pub(crate) held: &'a Cell<Option<bool>>,
}

#[derive(Default)]
pub(crate) struct CommitOptions<'a> {
    pub(crate) proofs: CommitProofs,
    pub(crate) attachments: CommitAttachments<'a>,
    pub(crate) derived: &'a [(FactKey, Vec<String>)],
    pub(crate) references: &'a [norn_kernel::FactExpectation],
    pub(crate) property_reads: &'a [(norn_kernel::FactExpectation, Vec<String>)],
    pub(crate) write_lineage: Option<&'a norn_kernel::action_commit::ActionWriteLineage>,
    pub(crate) cleared_link_markings: Option<&'a BTreeSet<String>>,
    pub(crate) action_call_markings: BTreeSet<String>,
    pub(crate) admission: Option<&'a norn_kernel::action_commit::v2_commit::V2Admitted>,
}

impl<'a> CommitOptions<'a> {
    pub(crate) fn with_quantity(
        mut self,
        requests: &'a [norn_ir::quantity_ledger::QuantityRequest],
        key: &'a str,
    ) -> Self {
        self.attachments.quantity = Some((requests, key));
        self
    }

    pub(crate) fn for_action_proofs(
        stamp: Option<norn_kernel::CreatorStampProof>,
        quantity: Option<(
            &'a norn_ir::quantity_ledger::QuantityRequest,
            &'a str,
            norn_kernel::QuantityFenceMode,
        )>,
    ) -> Self {
        Self {
            proofs: CommitProofs {
                stamp,
                ..Default::default()
            },
            attachments: CommitAttachments {
                quantity: quantity.map(|(r, k, _)| (std::slice::from_ref(r), k)),
                quantity_auto_fence: matches!(
                    quantity,
                    Some((_, _, norn_kernel::QuantityFenceMode::AutoResolve))
                ),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    pub(crate) fn apply_reference_proof(
        &mut self,
        proof: Option<&'a norn_kernel::action_commit::ActionReferenceReads>,
        model: &crate::Model,
    ) {
        let Some(p) = proof else {
            return;
        };
        if p.matches_governing_laws_and_settings(model.law_artifacts(), model.setting_artifacts()) {
            (self.references, self.property_reads, self.write_lineage) =
                (p.reference_reads(), p.property_reads(), p.write_lineage());
        }
        if !p.cleared_link_markings().is_empty() {
            self.cleared_link_markings = Some(p.cleared_link_markings());
        }
        if !p.action_call_markings().is_empty() {
            p.action_call_markings()
                .clone_into(&mut self.action_call_markings);
        }
    }

    pub(crate) fn for_owned_rows(
        proof: OwnedRowsCommitProof,
        quantity: Option<&'a (norn_ir::quantity_ledger::QuantityRequest, String)>,
    ) -> Self {
        let quantity_auto_fence =
            proof.quantity_fence_mode() == norn_kernel::QuantityFenceMode::AutoResolve;
        Self {
            proofs: CommitProofs {
                owned_rows: Some(proof),
                ..Default::default()
            },
            attachments: CommitAttachments {
                quantity: quantity.map(|(r, k)| (std::slice::from_ref(r), k.as_str())),
                quantity_auto_fence,
                ..Default::default()
            },
            ..Default::default()
        }
    }
}

pub(super) fn bounded_links_of<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    key: &FactKey,
    max_records: usize,
    max_bytes: usize,
) -> Result<Option<Vec<LinkKey>>, CellError> {
    if max_records == 0 {
        return Ok(None);
    }
    let mut limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    limits.max_scan = max_records;
    limits.max_candidate_bytes_per_commit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let mut budget = DecodeBudget::new(&limits);
    let Some(page) = reader.links_touching_page_with_budget(
        MAIN_WORLD,
        key.object_type.as_str(),
        &key.key,
        crate::read::LinkDirection::Both,
        None,
        None,
        max_records,
        &mut budget,
        u64::try_from(max_bytes).unwrap_or(u64::MAX),
    )?
    else {
        return Ok(None);
    };
    if page.has_more_candidates || (page.candidate_count > 0 && page.candidate_bytes == 0) {
        return Ok(None);
    }
    Ok(Some(
        page.items
            .into_iter()
            .map(|r| {
                let l = r.edge;
                LinkKey::new(
                    FactKey::new(l.source_type, l.source),
                    l.link,
                    FactKey::new(l.target_type, l.target),
                )
            })
            .collect(),
    ))
}

pub(super) fn links_of<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    key: &FactKey,
) -> Result<Vec<LinkKey>, CellError> {
    let mut links: Vec<LinkKey> = reader
        .links_touching(MAIN_WORLD, key.object_type.as_str(), &key.key)?
        .into_iter()
        .map(|l| {
            LinkKey::new(
                FactKey::new(l.source_type, l.source),
                l.link,
                FactKey::new(l.target_type, l.target),
            )
        })
        .collect();
    links.sort();
    Ok(links)
}

fn consumed(c: &Consumption) -> Consumed {
    match c {
        Consumption::Timer {
            timer_id,
            incarnation,
        } => Consumed::Timer {
            id: TimerId(timer_id.clone()),
            incarnation: LedgerSeq(*incarnation),
        },
        Consumption::Result {
            command_id,
            generation,
        } => Consumed::Result {
            command: CommandId(command_id.clone()),
            generation: Generation(*generation),
        },
        Consumption::Observation { observation_id } => Consumed::Observation {
            id: ObservationId(observation_id.clone()),
        },
    }
}

struct ActionDefinitionsGuard {
    slot: Arc<Mutex<Option<u64>>>,
    previous: Option<u64>,
}
impl Drop for ActionDefinitionsGuard {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.slot.lock() {
            *slot = self.previous;
        }
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S> {
    pub fn with_definitions_version<T>(
        &mut self,
        expected: u64,
        run: impl FnOnce(&mut Self) -> T,
    ) -> Result<T, CellError> {
        let slot = Arc::clone(&self.store.action_definitions_version);
        let previous = {
            let mut active = slot.lock().map_err(|e| {
                CellError::Engine(format!("action definitions fence poisoned: {e}"))
            })?;
            if active.is_some_and(|v| v != expected) {
                return Err(CellError::DefinitionVersionConflict {
                    expected: Some(expected),
                    actual: *active,
                });
            }
            active.replace(expected)
        };
        let _guard = ActionDefinitionsGuard { slot, previous };
        Ok(run(self))
    }

    pub(super) fn dispatch_lineage(
        &self,
        pending: &crate::read::PendingCommand,
        reads: &mut Vec<norn_kernel::FactExpectation>,
        events: &mut Vec<u64>,
    ) -> Result<(), CellError> {
        let Some(record) = self.store.local_export_record(pending.commit_seq)? else {
            events.push(0);
            return Ok(());
        };
        let batch = record.batch;
        if batch.world != MAIN_WORLD
            || batch.scope != self.scope
            || !batch
                .effects
                .iter()
                .any(|e| matches!(e, EffectRow::Enqueue { command } if command == &pending.command))
        {
            return Err(CellError::HistoricalValueUnproven(
                "Function dispatch does not match its trusted enqueue record".to_owned(),
            ));
        }
        let state_key = FactKey::new(
            crate::function_receipt::FUNCTION_COMMAND_TYPE,
            pending.command.command_id.as_str(),
        );
        let state = batch.writes.iter().find_map(|w| match w {
            FactWriteRow::Put {
                object_type,
                key,
                values,
            } if object_type == state_key.object_type.as_str() && key == &state_key.key => {
                values.get("state").and_then(|v| {
                    norn_ir::runtime::decode::<norn_kernel::result_reconciliation::CommandState>(v)
                        .ok()
                })
            }
            FactWriteRow::Put { .. } | FactWriteRow::Delete { .. } => None,
        });
        if state.is_none_or(|s| {
            s.generation.0 != pending.command.generation || s.cancelled || s.accepted.is_some()
        }) {
            return Err(CellError::HistoricalValueUnproven(
                "Function enqueue lacks its exact dispatch-state snapshot".to_owned(),
            ));
        }
        let version = record
            .receipt
            .body
            .written
            .iter()
            .find(|r| r.object_type == state_key.object_type.as_str() && r.key == state_key.key)
            .map(|r| r.version)
            .ok_or_else(|| {
                CellError::HistoricalValueUnproven(
                    "Function dispatch state lacks its committed version".to_owned(),
                )
            })?;
        reads.push(norn_kernel::FactExpectation {
            key: state_key,
            expected: FactVersion(version),
        });
        events.extend(batch.marking_events);
        Ok(())
    }
}

impl<E, C, I, S: SqlEngine> SqliteCell<E, C, I, S>
where
    E: Serialize + 'static,
    C: Serialize + DeserializeOwned,
    I: Serialize + DeserializeOwned,
{
    pub fn commit_timer_refusal(
        &mut self,
        due: &DueTimer<I>,
        head: u64,
        action: &str,
        code: &str,
    ) -> Result<CommitReceipt, CommitError<CellError>> {
        let mut options = CommitOptions::default();
        options.attachments.bookkeeping = Some((
            timer_event(ACTION_TIMER_REFUSED_EVENT_TYPE, due, action, code)?,
            Some(head),
        ));
        self.commit_admitted(
            CellCommit {
                consumes: Some(due.consumed()),
                ..CellCommit::empty()
            },
            options,
        )
    }

    pub fn hold_timer(
        &mut self,
        due: &DueTimer<I>,
        hold: &TimerHold<'_>,
    ) -> Result<bool, CommitError<CellError>> {
        let (timer_id, incarnation) = (due.timer.id.0.as_str(), due.incarnation.0);
        let gone = || CommitError::NotPending {
            consumed: due.consumed(),
        };
        if self
            .store
            .read()
            .is_held(timer_id, incarnation)
            .map_err(CommitError::Host)?
        {
            return self
                .store
                .repeat_hold(timer_id, incarnation, hold)
                .map_err(CommitError::Host)?
                .ok_or_else(gone);
        }
        let held = Cell::new(None);
        let mut options = CommitOptions::default();
        options.attachments.bookkeeping = Some((
            timer_event(HELD_EVENT_TYPE, due, hold.action, hold.code)?,
            Some(hold.head),
        ));
        options.attachments.hold = Some(HoldAttachment {
            timer_id,
            incarnation,
            hold,
            held: &held,
        });
        let _receipt = self.commit_admitted(CellCommit::empty(), options)?;
        held.take().ok_or_else(gone)
    }
}

fn timer_event<I>(
    event_type: &str,
    due: &DueTimer<I>,
    action: &str,
    code: &str,
) -> Result<norn_ir::RuntimeValue, CommitError<CellError>> {
    norn_ir::runtime::encode(&serde_json::json!({
        "type": event_type,
        "timer": due.timer.id.0,
        "incarnation": due.incarnation.0,
        "action": action,
        "code": code,
    }))
    .map_err(|error| CommitError::Host(CellError::Encoding(error)))
}

fn is_host_bookkeeping_event(event: &norn_ir::RuntimeValue) -> bool {
    matches!(
        event.get("type").and_then(norn_ir::RuntimeValue::as_str),
        Some(
            ACTION_TIMER_REFUSED_EVENT_TYPE
                | HELD_EVENT_TYPE
                | crate::store::guest::EVENT
                | "definitions.installed"
                | "definitions.readmitted"
                | "quantity.transition"
                | crate::system::STORE_FORMAT
                | crate::system::LEGACY_STORE_FORMAT
        )
    )
}

impl<E: DeserializeOwned, C: DeserializeOwned, I: DeserializeOwned, S: SqlEngine>
    SqliteCell<E, C, I, S>
{
    pub fn pending_commands(&self) -> Result<Vec<Command<C>>, CellError> {
        self.store
            .read()
            .pending_commands()?
            .into_iter()
            .map(|p| from_runtime(&p.command.command))
            .collect()
    }

    pub fn pending_timers(&self) -> Result<Vec<DueTimer<I>>, CellError> {
        let mut timers = self
            .store
            .read()
            .pending_timers()?
            .into_iter()
            .filter(|p| {
                !p.timer
                    .timer_id
                    .starts_with(crate::quantity::EXPIRY_TIMER_PREFIX)
            })
            .map(|p| due_timer(&p))
            .collect::<Result<Vec<DueTimer<I>>, CellError>>()?;
        timers.sort_by(|a, b| a.timer.id.cmp(&b.timer.id));
        Ok(timers)
    }

    pub fn commits(&self) -> Result<Vec<CommitRecord<E>>, CellError> {
        let reader = self.store.read();
        let mut events: BTreeMap<u64, Vec<E>> = BTreeMap::new();
        for entry in reader.ledger(0)? {
            if is_host_bookkeeping_event(&entry.event) {
                if let Ok(decoded) = from_runtime::<E>(&entry.event) {
                    events.entry(entry.commit_seq).or_default().push(decoded);
                }
                continue;
            }
            events
                .entry(entry.commit_seq)
                .or_default()
                .push(from_runtime(&entry.event)?);
        }
        reader
            .receipts()?
            .into_iter()
            .map(|r| {
                let body = r.body;
                Ok(CommitRecord {
                    seq: LedgerSeq(body.commit_seq),
                    consumed: body.consumed.as_ref().map(consumed),
                    written: written_versions(&body),
                    linked: written_link_versions(&body),
                    events: events.remove(&body.commit_seq).unwrap_or_default(),
                })
            })
            .collect()
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub fn eligible_due_action_timers(
        &self,
        now: u64,
        limit: usize,
        apart_ms: u64,
    ) -> Result<Vec<PendingTimer>, CellError> {
        self.check_live()?;
        let rows = self.conn.query(
            &format!(
                r#"SELECT t."commit_seq",t."timer_id",t."due",t."timer" FROM "_norn_timer" AS t INDEXED BY "_norn_timer/ordinary_due" {ACTION_TIMER_JOIN} LEFT JOIN "{TIMER_HOLD}" AS h ON h."timer_id"=t."timer_id" AND h."incarnation"=t."commit_seq" WHERE {ACTION_TIMER_ORDINARY} AND {ACTION_TIMER_TYPE_MATCH} AND t."due"<=?2 AND ((h."timer_id" IS NULL AND (r."item" IS NULL OR r."eligible_at"<=?2)) OR ((h."quiet"<=?2 OR (h."again"<=?2 AND {CHANGED})) AND (SELECT MAX(l."tried") FROM "{TIMER_HOLD}" AS l)+?4<=?2)) ORDER BY h."timer_id" IS NOT NULL,r."item" IS NOT NULL,COALESCE(h."again",r."eligible_at",t."due"),t."due",t."timer_id" LIMIT ?3"#
            ),
            params![
                norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE,
                to_i64(now, "timer time")?,
                i64::try_from(limit).unwrap_or(i64::MAX),
                to_i64(apart_ms, "timer time")?
            ],
        )?;
        let mut out = Vec::with_capacity(rows.len());
        for values in rows {
            let row = SqlRow(values);
            let timer: String = row.get(3)?;
            out.push(PendingTimer {
                commit_seq: to_u64(row.get(0)?, "timer incarnation")?,
                timer: TimerEntry {
                    timer_id: row.get(1)?,
                    due: to_u64(row.get(2)?, "timer due")?,
                    timer: serde_json::from_str(&timer)?,
                },
            });
        }
        Ok(out)
    }

    pub fn next_eligible_action_timer(&self, apart_ms: u64) -> Result<Option<u64>, CellError> {
        self.check_live()?;
        let fresh = self.conn.query_optional(
            &format!(
                r#"SELECT t."due" FROM "_norn_timer" AS t INDEXED BY "_norn_timer/ordinary_due" {ACTION_TIMER_JOIN} LEFT JOIN "{TIMER_HOLD}" AS h ON h."timer_id"=t."timer_id" AND h."incarnation"=t."commit_seq" WHERE {ACTION_TIMER_ORDINARY} AND {ACTION_TIMER_TYPE_MATCH} AND r."item" IS NULL AND h."timer_id" IS NULL ORDER BY t."due",t."timer_id" LIMIT 1"#
            ),
            params![norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE],
            |row| to_u64(row.get(0)?, "timer due"),
        )?;
        let waiting = self.conn.query_optional(
            &format!(
                r#"SELECT (SELECT MIN(MAX(t."due",r."eligible_at")) FROM "{DUE_RETRY}" AS r JOIN "_norn_timer" AS t ON r."item"=('timer/'||t."timer_id") AND r."incarnation"=t."commit_seq" LEFT JOIN "{TIMER_HOLD}" AS h ON h."timer_id"=t."timer_id" AND h."incarnation"=t."commit_seq" WHERE {ACTION_TIMER_ORDINARY} AND {ACTION_TIMER_TYPE_MATCH} AND h."timer_id" IS NULL),(SELECT MIN(MAX(t."due",CASE WHEN {CHANGED} THEN MIN(h."again",h."quiet") ELSE h."quiet" END)) FROM "{TIMER_HOLD}" AS h JOIN "_norn_timer" AS t ON h."timer_id"=t."timer_id" AND h."incarnation"=t."commit_seq" WHERE {ACTION_TIMER_ORDINARY} AND {ACTION_TIMER_TYPE_MATCH}),(SELECT MAX(l."tried") FROM "{TIMER_HOLD}" AS l)"#
            ),
            params![norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE],
            |row| Ok([row.get(0)?, row.get(1)?, row.get(2)?]),
        )?;
        let [retried, held, last] = waiting
            .unwrap_or_default()
            .map(|at: Option<i64>| at.map(|at| to_u64(at, "timer retry")).transpose());
        let last = last?;
        let held = held?.map(|at| crate::timer_hold_core::spaced(at, last, apart_ms));
        let retried = norn_kernel::timer_schedule::earliest(retried?, held);
        Ok(norn_kernel::timer_schedule::earliest(fresh, retried))
    }

    pub fn is_action_deadline_superseded(
        &self,
        after_commit_seq: u64,
        (object_type, object_id, property): (&str, &str, &str),
        target_action: &str,
        version_advanced: bool,
    ) -> Result<bool, CellError> {
        self.check_live()?;
        let seq = to_i64(after_commit_seq, "timer commit_seq")?;
        let has_newer_pending = self
            .conn
            .query_optional(
                &format!(
                    r#"SELECT 1 FROM "_norn_timer" AS t WHERE {ACTION_TIMER_ORDINARY} AND t."commit_seq">?2 AND {ACTION_TIMER_TYPE_MATCH} AND json_extract(t."timer", '$.payload.action')=?3 AND json_type(t."timer", '$.payload.instancePin')='object' AND json_extract(t."timer", '$.payload.instancePin.objectType')=?4 AND json_extract(t."timer", '$.payload.instancePin.objectId')=?5 AND json_extract(t."timer", '$.payload.instancePin.property')=?6 LIMIT 1"#
                ),
                params![
                    norn_ir::v2::timer::ACTION_TIMER_PAYLOAD_TYPE,
                    seq,
                    target_action,
                    object_type,
                    object_id,
                    property
                ],
                |row| row.get::<i64>(0),
            )?
            .is_some();
        if has_newer_pending {
            return Ok(true);
        }
        if !version_advanced {
            return Ok(false);
        }
        let recreated = self
            .conn
            .query_optional_ref(
                &format!(
                    r#"SELECT 1 FROM "{LEDGER}" WHERE "world"=?1 AND "commit_seq">?2 AND "event_kind" IN (3, 4) AND "fact_type"=?3 AND "fact_key"=?4 LIMIT 1"#
                ),
                crate::engine::params_ref![MAIN_WORLD, seq, object_type, object_id],
                |row| row.get::<i64>(0),
            )?
            .is_some();
        Ok(recreated)
    }
}

#[cfg(test)]
mod bookkeeping_tests {
    use super::is_host_bookkeeping_event;
    use norn_ir::RuntimeValue;
    use serde_json::json;

    #[test]
    fn current_and_legacy_store_boundaries_are_bookkeeping_events() {
        for format in ["norn.cell.store/8", "norn.cell.store/9"] {
            let event = RuntimeValue::from_json(
                json!({"type": format, "quantityBoundary": {"seq": 1, "commitSeq": 1}}),
            )
            .expect("event");
            assert!(is_host_bookkeeping_event(&event));
        }
        let application =
            RuntimeValue::from_json(json!({"type": "application.event"})).expect("event");
        assert!(!is_host_bookkeeping_event(&application));
    }
}
