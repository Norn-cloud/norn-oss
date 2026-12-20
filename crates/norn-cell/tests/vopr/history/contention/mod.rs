mod book;
mod orders;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;

use norn_cell::engine::NativeEngine;
use norn_cell::{CommitRecord, SqliteCell};
use norn_testkit::cell_host::MemoryCell;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::scenarios::{account_defs, base_model, open_cell};
use super::super::{VoprResult, eq, ok, req};
use super::{Failure, bounded_reduction, observe, saved_history};
use book::{Host, Report, exercise};
use orders::{Payment, Step, schedule};

impl Host for MemoryCell<Value, String, String> {
    fn audit(&self, ledger: &[CommitRecord<Value>]) -> VoprResult {
        eq("memory ledger length", &self.ledger().len(), &ledger.len())?;
        for (got, want) in self.ledger().iter().zip(ledger) {
            eq("memory ledger seq", &got.seq, &want.seq)?;
            eq("memory ledger writes", &got.written, &want.written)?;
            eq("memory events", &got.events, &want.events)?;
            req(
                "unexpected side effect",
                got.linked.is_empty() && got.consumed.is_none(),
            )?;
        }
        Ok(())
    }
}

impl Host for SqliteCell<Value, String, String, NativeEngine> {
    fn audit(&self, ledger: &[CommitRecord<Value>]) -> VoprResult {
        eq("SQLite ledger", ok(self.commits())?.as_slice(), ledger)?;
        let head = ok(self.owner().read().verify_ledger())?;
        eq("SQLite head", &head, &ok(self.owner().verified_head())?)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
enum Backend {
    Memory,
    Sqlite,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Trace {
    backend: Backend,
    seed: u64,
    steps: Vec<Step>,
}

impl Trace {
    fn run(&self, steps: &[Step], omit_pin: bool) -> Result<Report, Failure> {
        observe(steps, Step::kind, |position| match self.backend {
            Backend::Memory => {
                let host = MemoryCell::new(|_| String::new()).with_types(account_defs()?);
                exercise(host, steps, omit_pin, position)
            }
            Backend::Sqlite => {
                let host = open_cell(ok(NativeEngine::open_in_memory())?, base_model()?)?;
                exercise(host, steps, omit_pin, position)
            }
        })
    }

    fn compare(&self, report: &Report) -> VoprResult {
        let other = Self {
            backend: Backend::Sqlite,
            steps: self.steps.clone(),
            seed: self.seed,
        };
        eq("cross-host coverage", &other.checked()?, report)
    }

    fn reduce(&self, omit_pin: bool, failure: &Failure) -> VoprResult<(String, Self)> {
        let reproduces = |candidate: &[Step]| {
            self.run(candidate, omit_pin)
                .is_err_and(|e| e.law() == failure.law())
        };
        let steps = bounded_reduction(&self.steps, reproduces);
        let (json, saved) = saved_history(&Self { steps, ..*self })?;
        req(
            "contention trace did not reproduce",
            reproduces(&saved.steps),
        )?;
        Ok((json, saved))
    }

    fn checked(&self) -> VoprResult<Report> {
        req("empty contention history", !self.steps.is_empty())?;
        match self.run(&self.steps, false) {
            Ok(report) => Ok(report),
            Err(failure) => {
                let (json, _) = saved_history(self)?;
                ok(writeln!(std::io::stderr().lock(), "MEMORY_ORIGINAL {json}"))?;
                let (reduced, _) = self.reduce(false, &failure)?;
                ok(writeln!(
                    std::io::stderr().lock(),
                    "MEMORY_REDUCED {reduced}"
                ))?;
                Err(format!(
                    "host={:?} seed={} {failure:?}",
                    self.backend, self.seed
                ))
            }
        }
    }
}

pub(in crate::vopr) fn replay() -> VoprResult {
    let trace: Trace = ok(serde_json::from_reader(std::io::stdin().lock()))?;
    trace.checked().map(|_| ())
}

pub(super) fn controls() -> VoprResult {
    let guarded = Payment {
        debit: 0,
        credit: 1,
        pin: Some(2),
        amount: 25,
    };
    let concurrent = Payment {
        debit: 2,
        credit: 3,
        pin: None,
        amount: 7,
    };
    let minimal = [
        Step::Hold(guarded),
        Step::Send(concurrent),
        Step::Deliver(0),
    ];
    let mut trace = Trace {
        backend: Backend::Memory,
        seed: 0,
        steps: vec![Step::Send(guarded), Step::Retry(0)],
    };
    trace.steps.extend(minimal);
    let mut reference = None;
    for backend in [Backend::Memory, Backend::Sqlite] {
        trace.backend = backend;
        let failure = trace
            .run(&trace.steps, true)
            .err()
            .ok_or("missed absent read pin")?;
        eq(
            "omitted pin",
            &failure.law(),
            &("deliver", "stale pin accepted"),
        )?;
        let (_, smaller) = trace.reduce(true, &failure)?;
        eq(
            "minimal stale read",
            smaller.steps.as_slice(),
            minimal.as_slice(),
        )?;
        smaller.checked()?;
        let report = trace.checked()?;
        if let Some(expected) = &reference {
            eq("host outcome", &report, expected)?;
        }
        reference = Some(report);
        let both = Trace {
            backend,
            seed: 0,
            steps: vec![
                Step::Send(guarded),
                Step::Hold(guarded),
                Step::Send(concurrent),
                Step::Send(Payment {
                    debit: 0,
                    credit: 3,
                    pin: None,
                    amount: 1,
                }),
                Step::Deliver(0),
            ],
        };
        let wrong = both
            .run(&both.steps, true)
            .err()
            .ok_or("missed conflict on wrong account")?;
        eq(
            "wrong refusal",
            &wrong.law(),
            &("deliver", "wrong pin conflict"),
        )?;
        let (_, reduced) = both.reduce(true, &wrong)?;
        eq("both must conflict", &reduced.steps.len(), &4)?;
        reduced.checked()?;
    }
    let (seed, steps) = schedule(0, 0);
    let sample = Trace {
        backend: Backend::Memory,
        seed,
        steps,
    };
    sample.compare(&sample.checked()?)
}

#[derive(Default)]
struct Lane {
    schedules: BTreeSet<Vec<u8>>,
    hits: BTreeMap<&'static str, u64>,
    steps: usize,
    long: usize,
    depth: usize,
    lag: usize,
    contested: usize,
    sqlite: usize,
}

impl Lane {
    fn add(&mut self, hits: BTreeMap<&'static str, u64>) {
        for (name, count) in hits {
            let total = self.hits.entry(name).or_default();
            *total = total.saturating_add(count);
        }
    }

    fn execute(campaign: u64, start: u32, cases: u32, sqlite: u32) -> VoprResult<Self> {
        let mut lane = Self::default();
        for index in (start..cases).step_by(4) {
            let (seed, steps) = schedule(campaign, index);
            let trace = Trace {
                backend: Backend::Memory,
                seed,
                steps,
            };
            let report = trace.checked()?;
            if index < sqlite {
                trace.compare(&report)?;
                lane.sqlite = lane.sqlite.saturating_add(1);
            }
            let order = trace.steps.iter().map(|step| step.shape()).collect();
            req("duplicate order", lane.schedules.insert(order))?;
            lane.steps = lane.steps.saturating_add(trace.steps.len());
            lane.long = lane
                .long
                .saturating_add(usize::from(trace.steps.len() == 256));
            lane.depth = lane.depth.max(report.depth);
            lane.lag = lane.lag.max(report.max_lag);
            let contested = [
                "committed",
                "reordered",
                "delayed refusal",
                "retry committed",
            ]
            .iter()
            .all(|label| report.hits.contains_key(label));
            lane.contested = lane.contested.saturating_add(usize::from(contested));
            lane.add(report.hits);
        }
        Ok(lane)
    }

    fn merge(&mut self, lane: Self) {
        self.schedules.extend(lane.schedules);
        self.add(lane.hits);
        self.steps = self.steps.saturating_add(lane.steps);
        self.long = self.long.saturating_add(lane.long);
        self.depth = self.depth.max(lane.depth);
        self.lag = self.lag.max(lane.lag);
        self.contested = self.contested.saturating_add(lane.contested);
        self.sqlite = self.sqlite.saturating_add(lane.sqlite);
    }

    fn validate(&self, campaign: u64, histories: u32, sqlite: u32) -> VoprResult {
        let n = ok(usize::try_from(histories))?;
        ok(writeln!(
            std::io::stderr().lock(),
            "MEMORY_COVERAGE {}",
            serde_json::json!({
                "campaign":campaign, "distinct":self.schedules.len(), "steps":self.steps,
                "long":self.long, "depth":self.depth, "maxLag":self.lag,
                "sqlite":self.sqlite, "contested":self.contested, "hits":self.hits,
            })
        ))?;
        eq("distinct orders", &self.schedules.len(), &n)?;
        eq("256-step orders", &self.long, &n.div_ceil(32))?;
        eq("steps", &self.steps, &n.saturating_mul(70))?;
        eq("cross-checks", &self.sqlite, &ok(usize::try_from(sqlite))?)?;
        req(
            "contested histories",
            self.contested >= n.saturating_mul(3).div_ceil(4),
        )?;
        req("late delivery", self.lag >= 16)?;
        req("commit depth", self.depth >= 48)?;
        for path in [
            "pin only",
            "debit",
            "credit",
            "reordered",
            "delayed commit",
            "delayed refusal",
            "retry committed",
            "retry refused",
        ] {
            req(
                path,
                self.hits.get(path).copied().unwrap_or_default()
                    >= u64::from(histories).div_ceil(100),
            )?;
        }
        Ok(())
    }
}

pub(in crate::vopr) fn sweep(campaign: u64, histories: u32, sqlite: u32) -> VoprResult {
    req(
        "whole groups of 32 histories",
        histories > 0 && histories.is_multiple_of(32),
    )?;
    std::thread::scope(|scope| {
        let jobs = [0, 1, 2, 3]
            .map(|start| scope.spawn(move || Lane::execute(campaign, start, histories, sqlite)));
        let mut combined = Lane::default();
        for job in jobs {
            combined.merge(
                job.join()
                    .map_err(|panic| format!("contention worker: {panic:?}"))??,
            );
        }
        combined.validate(campaign, histories, sqlite)
    })
}
