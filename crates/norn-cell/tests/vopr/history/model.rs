use std::collections::{BTreeMap, BTreeSet};

use norn_cell::CommitRecord;
use norn_kernel::{
    CellHost as _, CommitReceipt, Consumed, DueTimer, FactKey, FactVersion, LedgerSeq, Observed,
    Timer, TimerId, WrittenVersion,
};
use serde_json::Value;

use super::super::scenarios::{ACCOUNT, FaultedCell};
use super::super::{VoprResult, bump, eq, ok};

pub(super) const INITIAL: i64 = 1_000_000_000;

#[derive(Default)]
pub(super) struct Reference {
    pub(super) net: i64,
    pub(super) version: u64,
    pub(super) now: u64,
    pub(super) durable: u64,
    pub(super) seen: BTreeSet<u8>,
    pub(super) published: BTreeSet<u8>,
    pub(super) pending: Vec<Observed<String>>,
    pub(super) timers: BTreeMap<TimerId, DueTimer<String>>,
    ledger: Vec<CommitRecord<Value>>,
    receipt_times: Vec<u64>,
}

impl Reference {
    pub(super) fn commit(
        &mut self,
        consumed: Option<Consumed>,
        transfer: Option<i16>,
        event: Option<Value>,
    ) -> CommitReceipt {
        let seq = LedgerSeq(self.seq().saturating_add(1));
        self.durable = self.now;
        self.receipt_times.push(self.now);
        let mut written = Vec::new();
        if let Some(amount) = transfer {
            self.net = self.net.saturating_add(i64::from(amount));
            bump(&mut self.version);
            for id in ["left", "right"] {
                written.push(WrittenVersion {
                    key: FactKey::new(ACCOUNT, id),
                    version: FactVersion(self.version),
                });
            }
        }
        self.ledger.push(CommitRecord {
            seq,
            consumed,
            written: written.clone(),
            linked: Vec::new(),
            events: event.into_iter().collect(),
        });
        CommitReceipt {
            seq,
            written,
            linked: Vec::new(),
        }
    }

    pub(super) fn schedule(&mut self, timer: Timer<String>) {
        self.timers.insert(
            timer.id.clone(),
            DueTimer {
                timer,
                incarnation: LedgerSeq(self.seq()),
            },
        );
    }

    fn seq(&self) -> u64 {
        u64::try_from(self.ledger.len()).unwrap_or(u64::MAX)
    }

    pub(super) fn first_due(&self) -> Option<DueTimer<String>> {
        self.timers
            .values()
            .filter(|t| t.timer.due.as_millis() <= self.now)
            .min_by_key(|t| (t.timer.due, &t.timer.id))
            .cloned()
    }

    pub(super) fn check(&self, cell: &mut FaultedCell) -> VoprResult {
        let reader = cell.owner().read();
        eq("commit count", &ok(reader.head_commit_seq())?, &self.seq())?;
        eq("logical time", &cell.now().as_millis(), &self.now)?;
        let mut total = 0_i64;
        for (id, want) in [
            ("left", INITIAL.saturating_sub(self.net)),
            ("right", INITIAL.saturating_add(self.net)),
        ] {
            let got = ok(cell.load(&FactKey::new(ACCOUNT, id)))?;
            eq("account version", &got.version.0, &self.version)?;
            let row = got.values.ok_or_else(|| format!("missing account {id}"))?;
            let balance = row.get("balance").and_then(norn_ir::RuntimeValue::as_i64);
            eq("account balance", &balance, &Some(want))?;
            eq(
                "account identity",
                &row.get("id").and_then(norn_ir::RuntimeValue::as_str),
                &Some(id),
            )?;
            let secret = row.get("secret").and_then(norn_ir::RuntimeValue::as_str);
            eq(
                "account secret",
                &secret,
                &Some(if id == "left" { "L" } else { "R" }),
            )?;
            total = total.saturating_add(balance.unwrap_or_default());
        }
        eq("conservation", &total, &INITIAL.saturating_mul(2))?;
        let timers = ok(cell.pending_timers())?;
        eq(
            "timer set",
            &timers,
            &self.timers.values().cloned().collect(),
        )?;
        eq("next timer", &ok(cell.clock())?, &self.first_due())?;
        eq(
            "queue head",
            &ok(cell.observe())?.as_ref(),
            &self.pending.first(),
        )
    }

    pub(super) fn audit(&self, cell: &FaultedCell) -> VoprResult {
        let reader = cell.owner().read();
        eq("durable time", &ok(reader.clock_floor())?, &self.durable)?;
        let times = ok(reader.receipts())?
            .into_iter()
            .map(|r| r.body.logical_time)
            .collect::<Vec<_>>();
        eq("receipt times", &times, &self.receipt_times)?;
        let head = ok(reader.verify_ledger())?;
        eq("durable commits", &head.commits, &self.seq())?;
        eq("verified head", &ok(cell.owner().verified_head())?, &head)?;
        eq(
            "receipt and event history",
            &ok(cell.commits())?,
            &self.ledger,
        )?;
        let pending = ok(reader.pending_observations())?
            .into_iter()
            .map(|row| ok(norn_ir::runtime::decode::<Observed<String>>(&row.observed)))
            .collect::<VoprResult<Vec<_>>>()?;
        eq("pending observations", &pending, &self.pending)
    }
}
