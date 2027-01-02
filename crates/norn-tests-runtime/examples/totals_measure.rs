use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, DisclosureRole, TotalState};
use norn_cell::engine::NativeEngine;
use norn_cell::store::{JournalMode, StoreOptions};
use norn_cell::{CheckpointKey, Model, Portion, ProofStep, SqliteCell};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::{FactKey, FactMutation, FactVersion, FactWrite, JsonObject};
use norn_kernel::{CellCommit, CellHost};
use serde_json::{Value, json};

const OBJECT_TYPE: &str = "bench.Record";
const SCOPE: &str = "org_bench/dev";
const SEED_BATCH: usize = 500;
const SIZES: [(usize, usize); 2] = [(1, 200), (25, 80)];

type Cell = SqliteCell<(), JsonObject, JsonObject, NativeEngine>;

struct Desk {
    cell: Cell,
    next: usize,
}

impl Desk {
    fn open(path: &Path, records: usize) -> Result<Self, Box<dyn Error>> {
        let properties = (0..8)
            .map(|at| json!({"id": format!("field{at}"), "type": {"kind": "text"}}))
            .collect::<Vec<_>>();
        let types: Vec<ObjectTypeDef> =
            serde_json::from_value(json!([{"name": OBJECT_TYPE, "properties": properties}]))?;
        let options = StoreOptions {
            journal_mode: JournalMode::Wal,
            checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
            ..StoreOptions::default()
        };
        let model = Model::from_definitions(&types, &[])?;
        let cell = Cell::open(path, model, options, SCOPE, |command| {
            command.payload.clone()
        })?;
        let mut desk = Self { cell, next: 0 };
        while desk.next < records {
            let rows = records.saturating_sub(desk.next).min(SEED_BATCH);
            let _elapsed = desk.write(rows)?;
        }
        Ok(desk)
    }

    fn write(&mut self, rows: usize) -> Result<Duration, Box<dyn Error>> {
        let from = self.next;
        self.next = from.saturating_add(rows);
        let writes = (from..self.next)
            .map(|at| FactWrite {
                key: FactKey::new(OBJECT_TYPE, format!("record-{at:09}")),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put {
                    values: (0..8)
                        .map(|field| {
                            let value =
                                RuntimeValue::from(format!("value {field} of {at}").as_str());
                            (format!("field{field}"), value)
                        })
                        .collect(),
                },
            })
            .collect();
        let started = Instant::now();
        self.cell.commit(CellCommit {
            writes,
            ..CellCommit::empty()
        })?;
        Ok(started.elapsed())
    }

    fn count(&self) -> Result<(Duration, u64), Box<dyn Error>> {
        let started = Instant::now();
        let mut steps = 0_u64;
        let spent = || started.elapsed();
        let counted = Portion::Last(ProofStep::Counted);
        while self.cell.owner().prove_next_records(0, &spent)? != counted {
            steps = steps.saturating_add(1);
        }
        Ok((started.elapsed(), steps))
    }

    fn total(&self) -> Result<Duration, Box<dyn Error>> {
        let store = self.cell.owner();
        let authority = store.issue_caller_authority(AuthorityGrants {
            principal: "reader".to_owned(),
            clearance: ClassificationLabel::default(),
            reveals: Vec::new(),
            roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
            declassifications: BTreeSet::new(),
        });
        let started = Instant::now();
        let total = store.kept_total(&authority, &[], OBJECT_TYPE, |_, _| (true, true))?;
        let elapsed = started.elapsed();
        match total {
            TotalState::Counted(kept) if usize::try_from(kept.listed)? == self.next => Ok(elapsed),
            TotalState::Counted(_) | TotalState::Counting | TotalState::NotKept => {
                Err(format!("the kept total is wrong: {total:?}").into())
            }
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let records = std::env::args()
        .nth(1)
        .map_or(Ok(30_000), |text| text.parse::<usize>())?;
    let folder = tempfile::tempdir()?;
    let mut counted = Desk::open(&folder.path().join("counted.sqlite"), records)?;
    let mut uncounted = Desk::open(&folder.path().join("uncounted.sqlite"), records)?;
    let (first_count, steps) = counted.count()?;
    let mut writes = Vec::new();
    for (rows, turns) in SIZES {
        let (mut with, mut without) = (Vec::new(), Vec::new());
        for _ in 0..turns {
            without.push(micros(uncounted.write(rows)?));
            with.push(micros(counted.write(rows)?));
        }
        let (with, without) = (summary(with), summary(without));
        writes.push(json!({"records": rows, "counted": with, "uncounted": without}));
    }
    let totals = (0..200)
        .map(|_| counted.total().map(micros))
        .collect::<Result<Vec<_>, _>>()?;
    let output = json!({
        "schema": "norn.totals.measurement/1",
        "evidence": "sampled",
        "workload": {
            "engine": "SQLite NativeEngine",
            "journal_mode": "WAL",
            "synchronous": "FULL",
            "records": records,
            "properties": 8,
            "saved_with_each_commit": true
        },
        "first_count_us": micros(first_count),
        "first_count_steps": steps,
        "writes_us": writes,
        "kept_total_us": summary(totals)
    });
    writeln!(
        std::io::stdout().lock(),
        "{}",
        serde_json::to_string(&output)?
    )?;
    Ok(())
}

fn summary(mut samples: Vec<f64>) -> Value {
    samples.sort_by(f64::total_cmp);
    let at = |permille: usize| {
        let index = samples
            .len()
            .saturating_mul(permille)
            .div_ceil(1_000)
            .saturating_sub(1);
        samples.get(index).copied().unwrap_or_default()
    };
    json!({"n": samples.len(), "p50": at(500), "p95": at(950), "max": at(1_000)})
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "seconds-to-microseconds conversion for benchmark output"
)]
fn micros(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1_000_000.0
}
