use super::*;
use norn_cell::TallyPlan;
use std::io::{self, Write};

const SECOND: usize = 50;
const COUNTED: &str = "hours";
const SEED: &str = "desk.sqlite";

#[derive(Debug, Clone, Copy)]
enum Step {
    Save(i64, i64),
    Undo,
    Fill,
    Fail,
    Outside { second: bool, counted: bool },
    Read,
}

const STEPS: [Step; 8] = [
    Step::Save(0, 1),
    Step::Save(1, 0),
    Step::Undo,
    Step::Fill,
    Step::Fail,
    Step::Outside {
        second: false,
        counted: false,
    },
    Step::Outside {
        second: true,
        counted: true,
    },
    Step::Read,
];

const STARTS: [&[Step]; 4] = [
    &[],
    &[Step::Save(1, 1), Step::Fill],
    &[Step::Fill, Step::Fill, Step::Save(1, 1)],
    &[Step::Save(1, 1), Step::Fill, Step::Fail, Step::Fail],
];

struct Driven {
    desk: Desk,
    plan: TallyPlan,
    first_commit: u64,
    outside: Vec<u64>,
    stop: CommitPoint,
}

fn row(record: usize, value: i64) -> FactWriteRow {
    let id = record_id(record, false);
    let values = BTreeMap::from([
        ("code".to_owned(), RuntimeValue::from(id.as_str())),
        (COUNTED.to_owned(), RuntimeValue::from(value)),
    ]);
    put_row(PAPER, id, values)
}

fn recounted(first: i64, second: i64) -> i128 {
    i128::from(first).saturating_add(i128::from(second).saturating_mul(2))
}

fn tell(action: &str, args: &Json, state: &Json) -> Outcome<()> {
    let line = json!({"action": action, "args": args, "state": state});
    writeln!(io::stdout().lock(), "\n{line}")?;
    Ok(())
}

impl Driven {
    fn seed(folder: &Path) -> Outcome<u64> {
        let mut desk = Desk::unbound(&folder.join(SEED), false)?;
        desk.install()?;
        let batch = desk.batch((0..=SECOND).map(|record| row(record, 0)).collect());
        let _written = desk.store()?.commit(&batch)?;
        Ok(desk.clock)
    }

    fn copied(seed: &Path, folder: &Path, clock: u64, stop: CommitPoint) -> Outcome<Self> {
        for file in std::fs::read_dir(seed)? {
            let file = file?;
            let _bytes = std::fs::copy(file.path(), folder.join(file.file_name()))?;
        }
        let mut desk = Desk::unbound(&folder.join(SEED), false)?;
        desk.clock = clock;
        let store = desk.store()?;
        let first_commit = store.read().head_commit_seq()?;
        let outside = vec![Self::version(store)?];
        let plan = TallyPlan {
            object_type: PAPER.to_owned(),
            keys: BTreeSet::new(),
            sums: BTreeMap::from([(COUNTED.to_owned(), None)]),
            marked: BTreeSet::from([COUNTED.to_owned()]),
        };
        let mut driven = Self {
            desk,
            plan,
            first_commit,
            outside,
            stop,
        };
        driven.planned()?;
        Ok(driven)
    }

    fn version(store: &HostStore) -> Outcome<u64> {
        Ok(store
            .conn
            .external_data_version()?
            .ok_or("no file version")?)
    }

    fn planned(&mut self) -> Outcome<()> {
        let plan = self.plan.clone();
        let store = self.desk.store()?;
        if store.wants_tally_plans()? {
            let definitions = store.read().active_definitions_identity()?;
            store.plan_tallies(definitions.as_ref(), vec![plan])?;
        }
        Ok(())
    }

    fn stamp(&mut self, commit: u64, outside: u64) -> Outcome<Json> {
        let known = self.outside.iter().position(|seen| *seen == outside);
        let at = known.unwrap_or(self.outside.len());
        if known.is_none() {
            self.outside.push(outside);
        }
        let commit = commit.checked_sub(self.first_commit).ok_or("commit")?;
        Ok(json!({"commit": commit, "outside": at}))
    }

    fn saved(&mut self) -> Outcome<(i64, i64)> {
        let store = self.desk.store()?;
        let saved = store.read().list_after(MAIN_WORLD, PAPER, None, 1_000)?;
        let value = |record: usize| {
            let found = saved
                .get(record)
                .filter(|row| row.id == record_id(record, false));
            found
                .and_then(|row| row.values.get(COUNTED)?.as_i64())
                .ok_or("a saved record")
        };
        let doubled = value(SECOND)?;
        let second = doubled
            .checked_div(2)
            .filter(|half| half.checked_mul(2) == Some(doubled));
        Ok((value(0)?, second.ok_or("a doubled value")?))
    }

    fn now(&mut self) -> Outcome<Json> {
        let (first, second) = self.saved()?;
        let store = self.desk.store()?;
        let (commit, outside) = (store.read().head_commit_seq()?, Self::version(store)?);
        let at = self.stamp(commit, outside)?;
        Ok(json!({"rows": {"first": first, "second": second}, "at": at}))
    }

    fn told(&mut self) -> Outcome<Json> {
        let mut told = self.now()?;
        let kept = self.desk.store()?.kept_progress(&self.plan, COUNTED)?;
        told["stage"] = json!("Idle");
        told["kept"] = json!({"upto": kept.portions, "total": kept.sum});
        if let Some((commit, outside)) = kept.at {
            told["kept"]["at"] = self.stamp(commit, outside)?;
        }
        Ok(told)
    }

    fn pair(&mut self, first: i64, second: i64) -> CommitBatch {
        let rows = vec![row(0, first), row(SECOND, second.saturating_mul(2))];
        self.desk.batch(rows)
    }

    fn save(&mut self, first: i64, second: i64) -> Outcome<()> {
        let batch = self.pair(first, second);
        let CommitOutcome::Committed(_) = self.desk.store()?.commit(&batch)? else {
            return Err("a repeated save".into());
        };
        tell("begin", &json!([first, second]), &json!({}))?;
        tell("commit", &json!([]), &json!({}))?;
        tell("publish", &json!([]), &self.told()?)
    }

    fn undo(&mut self) -> Outcome<()> {
        let before = self.told()?;
        let batch = self.pair(0, 0);
        let stop = self.stop;
        let stopped = self.desk.store()?.commit_probed(&batch, &mut |at| {
            if at == stop {
                Err(CellError::InjectedCrash(at))
            } else {
                Ok(())
            }
        });
        if !matches!(stopped, Err(CellError::InjectedCrash(at)) if at == stop) {
            return Err("the save was not stopped".into());
        }
        let after = self.told()?;
        if stop == CommitPoint::Begun {
            assert_eq!(before, after, "a save that did not start");
            return Ok(());
        }
        tell("begin", &json!([0, 0]), &json!({}))?;
        tell("undo", &json!([]), &after)
    }

    fn outside(&mut self, second: bool, counted: bool) -> Outcome<()> {
        let saved = self.saved()?;
        let (record, old, times) = if second {
            (SECOND, saved.1, 2)
        } else {
            (0, saved.0, 1)
        };
        let new = 1_i64.saturating_sub(old);
        let value = new.saturating_mul(times);
        if counted {
            let batch = self.desk.batch(vec![row(record, value)]);
            let edition = model(self.desk.edition)?;
            let mut other = HostStore::open(&self.desk.path, edition, Desk::options())?;
            let _written = other.commit(&batch)?;
        } else {
            let [papers, hours, id] = paper_column(&self.desk, COUNTED)?;
            let set = format!("UPDATE {papers} SET {hours} = ?2 WHERE {id} = ?1");
            let key = SqlValue::from(record_id(record, false));
            NativeEngine::open(&self.desk.path, Desk::options())?
                .execute(&set, &[key, SqlValue::from(value)])?;
        }
        tell("outside", &json!([second, new, counted]), &self.told()?)
    }

    fn count(&mut self, fails: bool) -> Outcome<()> {
        self.planned()?;
        let store = self.desk.store()?;
        let counted = if fails {
            with_failed_fill(|| store.fill_next_tallies())?
        } else {
            store.fill_next_tallies()?
        };
        let told = self.told()?;
        let action = match (counted, fails) {
            (true, true) => "fail",
            (true, false) => "fill",
            (false, _) if told["kept"]["upto"] == 2 => return Ok(()),
            (false, _) => "wait",
        };
        tell(action, &json!([]), &told)
    }

    fn read(&mut self) -> Outcome<bool> {
        let before = self.now()?;
        let (first, second) = self.saved()?;
        let store = self.desk.store()?;
        let (authority, reveals) = reader(store, [true, true])?;
        let tally = store.permitted_tally(&authority, &reveals, &self.plan, |_, _| (true, true))?;
        let said = tally
            .map(|tally| {
                let rows = (0..tally.rows().len()).collect();
                let total = tally.total(Some(COUNTED), &rows);
                total.and_then(|total| total.sum).ok_or("a kept total")
            })
            .transpose()?;
        assert!(
            said.is_none_or(|said| said == recounted(first, second)),
            "{said:?} for {first} and {second}"
        );
        let mut told = self.told()?;
        told["reader"] = json!({"on": true, "said": said.unwrap_or(-1),
            "rows": before["rows"], "at": before["at"]});
        tell("read", &json!([]), &told)?;
        Ok(said.is_some_and(|said| said > 0))
    }

    fn step(&mut self, step: Step) -> Outcome<bool> {
        match step {
            Step::Save(first, second) => self.save(first, second)?,
            Step::Undo => self.undo()?,
            Step::Fill => self.count(false)?,
            Step::Fail => self.count(true)?,
            Step::Outside { second, counted } => self.outside(second, counted)?,
            Step::Read => return self.read(),
        }
        Ok(false)
    }
}

#[test]
fn trace_tallies() -> Outcome<()> {
    let seed = tempfile::tempdir()?;
    let clock = Driven::seed(seed.path())?;
    let histories = STARTS.into_iter().flat_map(|start| {
        STEPS.into_iter().flat_map(move |first| {
            STEPS.into_iter().flat_map(move |second| {
                STEPS
                    .into_iter()
                    .map(move |third| (start, [first, second, third, Step::Read]))
            })
        })
    });
    let stops = CommitPoint::ALL.map(|point| match point {
        CommitPoint::Committed => CommitPoint::ReceiptWritten,
        earlier => earlier,
    });
    let mut answers = 0_usize;
    norn_testkit::finite::check_oracle(
        histories.zip(stops.iter().cycle()),
        |((start, steps), stop)| -> Outcome<()> {
            let folder = tempfile::tempdir()?;
            let mut driven = Driven::copied(seed.path(), folder.path(), clock, *stop)?;
            tell("init", &json!([]), &driven.told()?)?;
            for step in start.iter().copied().chain(steps) {
                if driven.step(step)? {
                    answers = answers.saturating_add(1);
                }
            }
            Ok(())
        },
    )?;
    assert!(answers > 0, "no history was answered from a kept total");
    Ok(())
}
