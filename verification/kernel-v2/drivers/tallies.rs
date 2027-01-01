use super::*;
use norn_cell::TallyPlan;
#[path = "stream.rs"]
mod spock;

const SECOND: usize = 50;
const COUNTED: &str = "hours";

struct Driven {
    desk: Desk,
    plan: TallyPlan,
    asked: Vec<FactWriteRow>,
    first_commit: u64,
    outside: Vec<u64>,
    stops: usize,
}

fn row(record: usize, value: i64) -> FactWriteRow {
    let id = record_id(record, false);
    let values = BTreeMap::from([
        ("code".to_owned(), RuntimeValue::from(id.as_str())),
        (COUNTED.to_owned(), RuntimeValue::from(value)),
    ]);
    put_row(PAPER, id, values)
}

fn pair(first: i64, second: i64) -> Vec<FactWriteRow> {
    vec![row(0, first), row(SECOND, second.saturating_mul(2))]
}

impl Driven {
    fn open(path: &Path) -> Outcome<Self> {
        let mut desk = Desk::unbound(path, false)?;
        desk.install()?;
        let batch = desk.batch((0..=SECOND).map(|record| row(record, 0)).collect());
        let _written = desk.store()?.commit(&batch)?;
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
            asked: Vec::new(),
            first_commit,
            outside,
            stops: 0,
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

    fn now(&mut self) -> Outcome<(Json, Json)> {
        let store = self.desk.store()?;
        let (commit, outside) = (store.read().head_commit_seq()?, Self::version(store)?);
        let saved = store.read().list_after(MAIN_WORLD, PAPER, None, 1_000)?;
        let value = |record: usize| {
            let found = saved
                .get(record)
                .filter(|row| row.id == record_id(record, false));
            found
                .and_then(|row| row.values.get(COUNTED)?.as_i64())
                .ok_or("a saved record")
        };
        let rows = json!({"first": value(0)?, "second": value(SECOND)? / 2});
        Ok((rows, self.stamp(commit, outside)?))
    }

    fn told(&mut self) -> Outcome<Json> {
        let (rows, at) = self.now()?;
        let kept = self.desk.store()?.kept_progress(&self.plan, COUNTED)?;
        let mut told = json!({"stage": "Idle", "rows": rows, "at": at,
            "kept": {"upto": kept.portions, "total": kept.sum}});
        if let Some((commit, outside)) = kept.at {
            told["kept"]["at"] = self.stamp(commit, outside)?;
        }
        Ok(told)
    }

    fn other_process_writes(&mut self, second: bool, value: i64, counted: bool) -> Outcome<()> {
        let (record, value) = if second {
            (SECOND, value.saturating_mul(2))
        } else {
            (0, value)
        };
        if !counted {
            let [papers, hours, id] = paper_column(&self.desk, COUNTED)?;
            let set = format!("UPDATE {papers} SET {hours} = ?2 WHERE {id} = ?1");
            let key = SqlValue::from(record_id(record, false));
            NativeEngine::open(&self.desk.path, Desk::options())?
                .execute(&set, &[key, SqlValue::from(value)])?;
            return Ok(());
        }
        let batch = self.desk.batch(vec![row(record, value)]);
        let mut other =
            HostStore::open(&self.desk.path, model(self.desk.edition)?, Desk::options())?;
        let _written = other.commit(&batch)?;
        Ok(())
    }

    fn stopped_save(&mut self) -> Outcome<()> {
        let points = CommitPoint::ALL;
        let before = points
            .iter()
            .filter(|point| **point != CommitPoint::Committed);
        let stop = *before.cycle().nth(self.stops).ok_or("commit point")?;
        self.stops = self.stops.saturating_add(1);
        let rows = std::mem::take(&mut self.asked);
        let batch = self.desk.batch(rows);
        let stopped = self.desk.store()?.commit_probed(&batch, &mut |at| {
            if at == stop {
                Err(CellError::InjectedCrash(at))
            } else {
                Ok(())
            }
        });
        if matches!(stopped, Err(CellError::InjectedCrash(at)) if at == stop) {
            Ok(())
        } else {
            Err("the save was not stopped".into())
        }
    }

    fn save(&mut self) -> Outcome<()> {
        let rows = std::mem::take(&mut self.asked);
        let batch = self.desk.batch(rows);
        match self.desk.store()?.commit(&batch)? {
            CommitOutcome::Committed(_) => Ok(()),
            CommitOutcome::Replayed(_) => Err("a repeated save".into()),
        }
    }

    fn read(&mut self) -> Outcome<i128> {
        let store = self.desk.store()?;
        let (authority, reveals) = reader(store, [true, true])?;
        let tally = store.permitted_tally(&authority, &reveals, &self.plan, |_, _| (true, true))?;
        let Some(tally) = tally else {
            return Ok(-1);
        };
        let rows = (0..tally.rows().len()).collect();
        let total = tally
            .total(Some(COUNTED), &rows)
            .and_then(|total| total.sum);
        Ok(total.ok_or("a kept total")?)
    }

    fn step(&mut self, action: &str, args: &Json) -> Outcome<Json> {
        let value = |at: usize| args[at].as_i64().ok_or("a value");
        match action {
            "init" => {}
            "begin" => {
                self.asked = pair(value(0)?, value(1)?);
                return Ok(json!({}));
            }
            "commit" => return Ok(json!({})),
            "publish" => self.save()?,
            "undo" => self.stopped_save()?,
            "outside" => self.other_process_writes(args[0] == true, value(1)?, args[2] == true)?,
            "fill" => {
                self.planned()?;
                let _filled = self.desk.store()?.fill_next_tallies()?;
            }
            "wait" => {
                if self.desk.store()?.fill_next_tallies()? {
                    return Err("a count that had to wait".into());
                }
            }
            "fail" => {
                self.planned()?;
                let store = self.desk.store()?;
                let _failed = with_failed_fill(|| store.fill_next_tallies())?;
            }
            "read" => {
                let (rows, at) = self.now()?;
                let said = self.read()?;
                let mut told = self.told()?;
                told["reader"] = json!({"on": true, "said": said, "rows": rows, "at": at});
                return Ok(told);
            }
            _ => return Err(action.to_owned().into()),
        }
        self.told()
    }
}

#[test]
fn trace_tallies() -> spock::Result {
    let directory = tempfile::tempdir()?;
    let mut driven = Driven::open(&directory.path().join("desk.sqlite"))?;
    spock::record(|action, args| driven.step(action, args))
}
