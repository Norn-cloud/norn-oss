use std::collections::BTreeMap;

use norn_cell::CommitRecord;
use norn_ir::RuntimeValue;
use norn_kernel::{
    CellHost, CommitError, CommitReceipt, FactExpectation, FactKey, FactMutation, FactVersion,
    FactWrite, LedgerSeq, WrittenVersion,
};
use serde_json::Value;

use super::super::super::scenarios::{ACCOUNT, Batch};
use super::super::super::{VoprResult, bump, eq, ok, req};
use super::super::model::INITIAL;
use super::orders::{Payment, Step};

pub(super) trait Host: CellHost<Event = Value, Command = String, Input = String> {
    fn audit(&self, ledger: &[CommitRecord<Value>]) -> VoprResult;
}

#[derive(Clone, Copy)]
struct Row {
    version: u64,
    balance: i64,
}

type Snapshot = [Row; 4];

fn row(snapshot: &Snapshot, id: u8) -> VoprResult<Row> {
    snapshot
        .get(usize::from(id))
        .copied()
        .ok_or_else(|| format!("unknown account {id}"))
}

fn key(id: u8) -> FactKey {
    FactKey::new(ACCOUNT, id.to_string())
}

fn write(id: u8, previous: Row, delta: i64) -> FactWrite {
    let values = BTreeMap::from([
        ("id".to_owned(), RuntimeValue::from(id.to_string())),
        (
            "balance".to_owned(),
            RuntimeValue::from(previous.balance.saturating_add(delta)),
        ),
        ("secret".to_owned(), RuntimeValue::from("private")),
    ]);
    FactWrite {
        key: key(id),
        expected: FactVersion(previous.version),
        mutation: FactMutation::Put { values },
    }
}

#[derive(Clone, Copy)]
struct Envelope {
    payment: Payment,
    snapshot: Snapshot,
    sent: usize,
}

impl Envelope {
    fn batch(self, omit_pin: bool) -> VoprResult<Batch> {
        let Payment {
            debit,
            credit,
            pin,
            amount,
        } = self.payment;
        let mut batch = Batch::empty();
        if let Some(id) = pin.filter(|_| !omit_pin) {
            batch.reads.push(FactExpectation {
                key: key(id),
                expected: FactVersion(row(&self.snapshot, id)?.version),
            });
        }
        let delta = i64::from(amount);
        batch.writes = vec![
            write(debit, row(&self.snapshot, debit)?, delta.saturating_neg()),
            write(credit, row(&self.snapshot, credit)?, delta),
        ];
        batch.events.push(Value::from(self.sent));
        Ok(batch)
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    pub(super) hits: BTreeMap<&'static str, u64>,
    pub(super) max_lag: usize,
    pub(super) depth: usize,
}

impl Report {
    fn hit(&mut self, label: &'static str) {
        bump(self.hits.entry(label).or_default());
    }
}

struct Book {
    rows: Snapshot,
    ledger: Vec<CommitRecord<Value>>,
    pending: Vec<Envelope>,
    sent: Vec<(Envelope, bool)>,
    report: Report,
}

impl Book {
    fn open(host: &mut impl Host) -> VoprResult<Self> {
        let initial = Row {
            version: 0,
            balance: INITIAL,
        };
        let batch = Batch {
            writes: (0..4).map(|id| write(id, initial, 0)).collect(),
            ..Batch::empty()
        };
        let mut book = Self {
            rows: [Row {
                version: 1,
                ..initial
            }; 4],
            ledger: Vec::new(),
            pending: Vec::new(),
            sent: Vec::new(),
            report: Report::default(),
        };
        book.record(&ok(host.commit(batch))?, 0..4, Vec::new())?;
        book.check(host)?;
        Ok(book)
    }

    fn record(
        &mut self,
        got: &CommitReceipt,
        ids: impl IntoIterator<Item = u8>,
        events: Vec<Value>,
    ) -> VoprResult {
        let seq = LedgerSeq(ok(u64::try_from(self.ledger.len()))?.saturating_add(1));
        let written = ids
            .into_iter()
            .map(|id| {
                Ok(WrittenVersion {
                    key: key(id),
                    version: FactVersion(row(&self.rows, id)?.version),
                })
            })
            .collect::<VoprResult<Vec<_>>>()?;
        eq("sequence", &got.seq, &seq)?;
        eq("write receipt", &got.written, &written)?;
        req("unexpected link write", got.linked.is_empty())?;
        self.ledger.push(CommitRecord {
            seq,
            consumed: None,
            written,
            linked: Vec::new(),
            events,
        });
        Ok(())
    }

    fn check(&self, host: &impl Host) -> VoprResult {
        let mut total = 0_i64;
        for (id, want) in (0..4).zip(self.rows) {
            let got = ok(host.load(&key(id)))?;
            eq("account version", &got.version.0, &want.version)?;
            let values = got.values.ok_or_else(|| format!("missing account {id}"))?;
            eq(
                "row owner",
                &values.get("id").and_then(RuntimeValue::as_str),
                &Some(id.to_string().as_str()),
            )?;
            let balance = values.get("balance").and_then(RuntimeValue::as_i64);
            eq("balance", &balance, &Some(want.balance))?;
            total = total.saturating_add(balance.unwrap_or_default());
        }
        eq("account conservation", &total, &INITIAL.saturating_mul(4))
    }

    fn attempt(
        &mut self,
        host: &mut impl Host,
        envelope: Envelope,
        omit_pin: bool,
    ) -> VoprResult<bool> {
        let Payment {
            debit,
            credit,
            pin,
            amount,
        } = envelope.payment;
        let result = host.commit(envelope.batch(omit_pin)?);
        for (name, id) in [
            ("pin", pin),
            ("debit", Some(debit)),
            ("credit", Some(credit)),
        ] {
            let Some(id) = id else { continue };
            let old = row(&envelope.snapshot, id)?.version;
            let now = row(&self.rows, id)?.version;
            if old != now {
                if name == "pin"
                    && [debit, credit].into_iter().all(|i| {
                        let i = usize::from(i);
                        self.rows.get(i).map(|r| r.version)
                            == envelope.snapshot.get(i).map(|r| r.version)
                    })
                {
                    self.report.hit("pin only");
                }
                match result {
                    Ok(_) => return Err(format!("stale {name} accepted")),
                    Err(CommitError::Conflict {
                        key: k,
                        expected,
                        current,
                    }) => {
                        eq(
                            &format!("wrong {name} conflict"),
                            &(k, expected.0, current.0),
                            &(key(id), old, now),
                        )?;
                    }
                    Err(error) => {
                        return Err(format!(
                            "unexpected {name} refusal: expected conflict, got {error:?}"
                        ));
                    }
                }
                self.report.hit(name);
                return Ok(false);
            }
        }
        let receipt = ok(result)?;
        for (id, account) in (0..4).zip(&mut self.rows) {
            if id == debit || id == credit {
                bump(&mut account.version);
                account.balance = if id == debit {
                    account.balance.saturating_sub(i64::from(amount))
                } else {
                    account.balance.saturating_add(i64::from(amount))
                };
            }
        }
        self.record(&receipt, [debit, credit], vec![Value::from(envelope.sent)])?;
        self.report.hit("committed");
        Ok(true)
    }

    fn apply(&mut self, host: &mut impl Host, at: usize, step: Step, omit_pin: bool) -> VoprResult {
        let capture = |payment| Envelope {
            payment,
            snapshot: self.rows,
            sent: at,
        };
        self.report.hit(step.kind());
        let envelope = match step {
            Step::Send(payment) => capture(payment),
            Step::Hold(payment) => {
                self.pending.push(capture(payment));
                return Ok(());
            }
            Step::Deliver(n) => {
                req("missing delayed request", n < self.pending.len())?;
                if n != 0 {
                    self.report.hit("reordered");
                }
                self.pending.remove(n)
            }
            Step::Retry(n) => {
                let &(prior, accepted) = self.sent.get(n).ok_or("missing retry")?;
                self.report.hit(if accepted {
                    "retry committed"
                } else {
                    "retry refused"
                });
                prior
            }
        };
        let accepted = self.attempt(host, envelope, omit_pin)?;
        if matches!(step, Step::Deliver(_)) {
            self.report.max_lag = self.report.max_lag.max(at.saturating_sub(envelope.sent));
            self.report.hit(if accepted {
                "delayed commit"
            } else {
                "delayed refusal"
            });
        }
        self.sent.push((envelope, accepted));
        self.check(host)
    }
}

pub(super) fn exercise(
    mut host: impl Host,
    steps: &[Step],
    omit_pin: bool,
    at: &mut usize,
) -> VoprResult<Report> {
    let mut book = Book::open(&mut host)?;
    for (index, &step) in steps.iter().enumerate() {
        *at = index;
        book.apply(&mut host, index, step, omit_pin)?;
    }
    *at = steps.len();
    req("undelivered requests", book.pending.is_empty())?;
    host.audit(&book.ledger)?;
    book.report.depth = book.ledger.len().saturating_sub(1);
    Ok(book.report)
}
