use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::JournalMode;
use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, SqlEngine as _, SqlValue,
};
use norn_kernel::{
    CellHost as _, CommitError, Consumed, Effect, LogicalTime, ObservationId, Observed, Provenance,
    Timer, TimerId,
};
use serde_json::json;

use super::super::scenarios::{
    Batch, FaultedCell, acct_b, base_model, open_cell, open_native, tmp,
};
use super::super::{VoprResult, bump, eq, ok, req};
use super::model::{INITIAL, Reference};
use super::plan::{Cut, Op};

#[derive(Debug, Default)]
pub(super) struct Coverage {
    pub(super) hits: BTreeMap<&'static str, u64>,
    pub(super) statements: BTreeSet<u32>,
    pub(super) body_statements: u32,
    pub(super) commits: u64,
}

impl Coverage {
    fn hit(&mut self, name: &'static str) {
        bump(self.hits.entry(name).or_default());
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Defect {
    None,
    CreditTwice,
    ForgetDedup,
}

struct Run<'a> {
    path: &'a Path,
    journal: JournalMode,
    full: bool,
    faults: FaultSwitch,
    state: Reference,
    before_restart: BTreeSet<u8>,
    counts: Coverage,
    defect: Defect,
}

impl Run<'_> {
    fn open(&self) -> VoprResult<FaultedCell> {
        let engine = open_native(self.path, self.journal, self.full)?;
        ok(engine.admitted())?;
        let mode = match self.journal {
            JournalMode::Wal => "wal",
            JournalMode::Delete => "delete",
        };
        eq(
            "journal",
            &ok(engine.query("PRAGMA journal_mode", &[]))?,
            &vec![vec![SqlValue::Text(mode.to_owned())]],
        )?;
        let synchronous = if self.full { 2 } else { 0 };
        eq(
            "sync",
            &ok(engine.query("PRAGMA synchronous", &[]))?,
            &vec![vec![SqlValue::Integer(synchronous)]],
        )?;
        open_cell(FaultEngine::new(engine, self.faults.clone()), base_model()?)
    }

    fn recover(&mut self, cell: FaultedCell) -> VoprResult<FaultedCell> {
        drop(cell);
        let mut cell = self.open()?;
        self.before_restart.clone_from(&self.state.published);
        self.state.now = self.state.durable;
        self.state.check(&mut cell)?;
        self.counts.hit("recovered");
        Ok(cell)
    }

    fn interrupt(
        &mut self,
        mut cell: FaultedCell,
        batch: &Batch,
        kind: EngineFaultKind,
        at: u32,
    ) -> VoprResult<FaultedCell> {
        let before = ok(cell.owner().image())?;
        self.faults.arm(EngineFault {
            kind,
            transaction: 0,
            at_statement: at,
        });
        let result = cell.commit(batch.clone());
        req("fault fired", self.faults.disarm())?;
        req("fault refused", matches!(result, Err(CommitError::Host(_))))?;
        let visited = self.faults.targeted_statements();
        if let Some(position) = self.faults.fired_statement() {
            eq("interrupted statement", &position, &at)?;
            eq(
                "statement count at interruption",
                &visited,
                &position.saturating_add(1),
            )?;
            self.counts.statements.insert(position);
            self.counts.hit("statement fault");
        } else {
            req("commit boundary reached", visited > 0 && visited <= at)?;
            self.counts.body_statements = visited;
            self.counts.hit("body completed before fault");
        }
        if kind == EngineFaultKind::Io {
            self.state.check(&mut cell)?;
            req("I/O rollback image", ok(cell.owner().image())? == before)?;
        }
        let reopened = self.recover(cell)?;
        req(
            "rollback image on reopen",
            ok(reopened.owner().image())? == before,
        )?;
        Ok(reopened)
    }

    fn transfer(
        &mut self,
        mut cell: FaultedCell,
        amount: i16,
        cut: Cut,
    ) -> VoprResult<FaultedCell> {
        let ver = self.state.version;
        let delta = i64::from(amount);
        let left = INITIAL.saturating_sub(self.state.net).saturating_sub(delta);
        let mut right = INITIAL.saturating_add(self.state.net).saturating_add(delta);
        if self.defect == Defect::CreditTwice && cut == Cut::BeforeCommit {
            right = right.saturating_add(delta);
        }
        let mut batch = acct_b("left", ver, left, "L")?;
        let other = if cut == Cut::Conflict {
            ver.saturating_sub(1)
        } else {
            ver
        };
        batch
            .writes
            .extend(acct_b("right", other, right, "R")?.writes);
        let event = json!({"transfer": amount});
        batch.events = vec![event.clone()];
        let timer = Timer {
            id: TimerId("audit".to_owned()),
            due: LogicalTime::from_millis(self.state.now.saturating_add(5)),
            payload: format!("audit-{ver}"),
        };
        batch.effects.push(Effect::Schedule(timer.clone()));
        match cut {
            Cut::Conflict => {
                let before = ok(cell.owner().image())?;
                let refused = cell.commit(batch);
                req(
                    "stale second write",
                    matches!(refused, Err(CommitError::Conflict { key, expected, current })
                    if key.key == "right" && expected.0 == other && current.0 == ver),
                )?;
                req(
                    "conflict rollback image",
                    ok(cell.owner().image())? == before,
                )?;
                return Ok(cell);
            }
            Cut::Io(at) => {
                cell = self.interrupt(cell, &batch, EngineFaultKind::Io, at)?;
            }
            Cut::Crash(at) => {
                cell = self.interrupt(cell, &batch, EngineFaultKind::Crash, at)?;
            }
            Cut::BeforeCommit => {
                cell = self.interrupt(cell, &batch, EngineFaultKind::Crash, u32::MAX)?;
            }
            Cut::LostReply | Cut::None => {}
        }
        let retry = (cut == Cut::LostReply).then(|| batch.clone());
        let want = self.state.commit(None, Some(amount), Some(event));
        self.state.schedule(timer);
        eq("transfer receipt", &ok(cell.commit(batch))?, &want)?;
        if let Some(retry) = retry {
            cell = self.recover(cell)?;
            let before = ok(cell.owner().image())?;
            req(
                "duplicate transfer",
                matches!(cell.commit(retry), Err(CommitError::Conflict { .. })),
            )?;
            req(
                "duplicate transfer image",
                ok(cell.owner().image())? == before,
            )?;
        }
        Ok(cell)
    }

    fn consume(&mut self, cell: &mut FaultedCell, item: Consumed, pending: bool) -> VoprResult {
        let before = (!pending).then(|| ok(cell.owner().image())).transpose()?;
        let result = cell.commit(Batch::empty().consuming(item.clone()));
        if pending {
            let want = self.state.commit(Some(item), None, None);
            eq("consumption receipt", &ok(result)?, &want)
        } else {
            req(
                "stale consumption",
                matches!(result, Err(CommitError::NotPending { consumed }) if consumed == item),
            )?;
            req(
                "stale consumption image",
                Some(ok(cell.owner().image())?) == before,
            )?;
            self.counts.hit("stale consumption");
            Ok(())
        }
    }

    fn schedule(&mut self, cell: &mut FaultedCell, slot: u8, delay: u16) -> VoprResult {
        let timer = Timer {
            id: TimerId(format!("t{slot}")),
            due: LogicalTime::from_millis(self.state.now.saturating_add(u64::from(delay))),
            payload: format!("{slot}/{delay}"),
        };
        let old = self
            .state
            .timers
            .get(&timer.id)
            .map(norn_kernel::DueTimer::consumed);
        let batch = Batch {
            effects: vec![Effect::Schedule(timer.clone())],
            ..Batch::empty()
        };
        eq(
            "schedule receipt",
            &ok(cell.commit(batch))?,
            &self.state.commit(None, None, None),
        )?;
        self.state.schedule(timer);
        if let Some(old) = old {
            self.consume(cell, old, false)?;
            self.counts.hit("superseded timer");
        }
        Ok(())
    }

    fn inject(&mut self, cell: &mut FaultedCell, slot: u8, value: u16) -> VoprResult {
        let observed = Observed {
            id: ObservationId(format!("o{slot}")),
            provenance: Provenance {
                source: "feed".to_owned(),
                source_id: format!("sensor-{slot}"),
                observed_at: LogicalTime::from_millis(self.state.now),
                mapping_version: "v1".to_owned(),
            },
            input: format!("v{value}"),
        };
        let fresh = self.state.seen.insert(slot);
        eq("inbox dedup", &ok(cell.inject(&observed))?, &fresh)?;
        if fresh {
            self.state.pending.push(observed);
        } else if self.state.pending.iter().any(|o| o.id == observed.id) {
            self.counts.hit("duplicate pending");
        } else {
            self.counts.hit("duplicate delivered");
        }
        Ok(())
    }

    fn publish(&mut self, cell: &mut FaultedCell, slot: u8) -> VoprResult {
        let mut key = format!("publish-{slot}");
        let event = json!({"published":slot});
        let after_restart = self.before_restart.contains(&slot);
        if self.defect == Defect::ForgetDedup && after_restart {
            key.push_str("-again");
        }
        ok(cell.commit_host_events_idempotently(&key, vec![event.clone()]))?;
        if self.state.published.insert(slot) {
            self.state.commit(None, None, Some(event));
        } else if after_restart {
            self.counts.hit("replayed after reopen");
        }
        Ok(())
    }

    fn apply(&mut self, mut cell: FaultedCell, op: Op) -> VoprResult<FaultedCell> {
        match op {
            Op::Transfer(amount, cut) => cell = self.transfer(cell, amount, cut)?,
            Op::Advance(skew) => {
                let next = self.state.now.saturating_add_signed(i64::from(skew));
                if next < self.state.now {
                    self.counts.hit("backwards clock");
                }
                self.state.now = self.state.now.max(next);
                cell.advance_to(LogicalTime::from_millis(next));
            }
            Op::Schedule(id, delay) => self.schedule(&mut cell, id, delay)?,
            Op::Cancel(slot) => {
                let id = TimerId(format!("t{slot}"));
                let batch = Batch {
                    effects: vec![Effect::CancelTimer(id.clone())],
                    ..Batch::empty()
                };
                eq(
                    "cancel receipt",
                    &ok(cell.commit(batch))?,
                    &self.state.commit(None, None, None),
                )?;
                if let Some(removed) = self.state.timers.remove(&id) {
                    self.consume(&mut cell, removed.consumed(), false)?;
                    self.counts.hit("cancelled pending");
                }
            }
            Op::Fire => {
                if let Some(due) = self.state.first_due() {
                    self.consume(&mut cell, due.consumed(), true)?;
                    self.state.timers.remove(&due.timer.id);
                    self.consume(&mut cell, due.consumed(), false)?;
                    self.counts.hit("timer delivered");
                }
            }
            Op::Inject(slot, value) => self.inject(&mut cell, slot, value)?,
            Op::Consume(slot) => {
                let id = ObservationId(format!("o{slot}"));
                let pos = self.state.pending.iter().position(|o| o.id == id);
                self.consume(&mut cell, Consumed::Observation { id }, pos.is_some())?;
                if let Some(i) = pos {
                    let delivered = self.state.pending.remove(i);
                    if i != 0 {
                        self.counts.hit("reordered");
                    }
                    if delivered.provenance.observed_at.as_millis() < self.state.now {
                        self.counts.hit("delayed");
                    }
                }
            }
            Op::Publish(slot) => self.publish(&mut cell, slot)?,
            Op::Reopen => cell = self.recover(cell)?,
        }
        self.state.check(&mut cell)?;
        self.counts.hit(op.kind());
        Ok(cell)
    }
}

pub(super) fn execute(
    seed: u64,
    full: bool,
    steps: &[Op],
    defect: Defect,
    position: &mut usize,
) -> VoprResult<Coverage> {
    let (_dir, path) = tmp("history.sqlite")?;
    let mut run = Run {
        path: &path,
        journal: if seed & 1 == 0 {
            JournalMode::Wal
        } else {
            JournalMode::Delete
        },
        full,
        faults: FaultSwitch::default(),
        state: Reference::default(),
        before_restart: BTreeSet::new(),
        counts: Coverage::default(),
        defect,
    };
    let mut cell = run.transfer(run.open()?, 0, Cut::None)?;
    run.state.check(&mut cell)?;
    for (index, &op) in steps.iter().enumerate() {
        *position = index;
        cell = run.apply(cell, op)?;
    }
    *position = steps.len();
    let cell = run.recover(cell)?;
    run.state.audit(&cell)?;
    run.counts.commits = ok(cell.owner().read().head_commit_seq())?;
    Ok(run.counts)
}
