#![allow(
    clippy::panic,
    missing_docs,
    reason = "a property run reports the failing case by panicking"
)]

use crate::hegel_support::{TestCase, assert_hegel, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use norn_cell::classification::ClassificationLabel;
use norn_cell::disclosure::{AuthorityGrants, DisclosureRole, KeptTotal, TotalState};
use norn_cell::engine::{NativeEngine, SqlEngine};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, CheckpointKey, CommitBatch, CommitOutcome, CommitPoint, FactWriteRow, HostStore,
    MAIN_WORLD, Model, ProofStep, StoreOptions,
};
use norn_ir::{MarkingIr, ObjectTypeDef, RuntimeValue};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value as Json, json};

use super::builders::{delete_row, install_input, put_row, writes_batch};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const PAPER: &str = "desk.Paper";
const MEMO: &str = "desk.Memo";
const SOURCE: &str = "desk.Source";
const TYPES: [&str; 3] = [PAPER, MEMO, SOURCE];
const MARKS: [&str; 2] = ["desk.first", "desk.second"];
const SCOPES: [&str; 2] = ["example/a", "example/b"];
const SHOWN: [[bool; 2]; 4] = [[false, false], [true, false], [false, true], [true, true]];
const SEEDED: usize = 300;
const RECORDS_PER_SCOPE: usize = 160;
const STEPS_TO_FINISH: usize = 64;

fn marking(id: &str) -> Json {
    json!({"id": id, "label": id, "severity": "high", "category": "restricted", "mask": {"kind": "redacted"}})
}

fn text(id: &str, markings: &[&str]) -> Json {
    json!({"id": id, "type": {"kind": "text"}, "markings": markings, "constraints": {"nullable": true}})
}

fn object_types(added: usize) -> Vec<Json> {
    let mut paper = vec![text("body", &MARKS)];
    paper.extend((0..added).map(|index| text(&format!("added{index}"), &[])));
    let [first, second] = MARKS;
    vec![
        json!({"name": PAPER, "properties": paper}),
        json!({"name": MEMO, "extends": PAPER}),
        json!({"name": SOURCE, "properties": [text("first", &[first]), text("second", &[second])]}),
    ]
}

fn envelope(id: &str, payload: &Json) -> Json {
    json!({"irVersion": "0.1", "artifactId": id, "kind": "entity", "namespace": "desk", "name": id,
        "version": "1.0.0", "lifecycle": "active", "scope": {}, "dependencies": [],
        "provenance": {"source": "system"}, "payload": payload})
}

fn model(added: usize) -> Outcome<Model> {
    let types = serde_json::from_value::<Vec<ObjectTypeDef>>(json!(object_types(added)))?;
    Ok(Model::from_definitions(&types, &[])?)
}

struct Desk {
    path: PathBuf,
    store: Option<HostStore>,
    added: usize,
    clock: u64,
    last: Option<CommitBatch>,
}

impl Desk {
    fn options() -> StoreOptions {
        StoreOptions {
            checkpoint_key: Some(CheckpointKey::from_bytes([7_u8; 32])),
            ..StoreOptions::default()
        }
    }

    fn open(path: &Path) -> Outcome<Self> {
        let mut desk = Self {
            path: path.to_owned(),
            store: Some(HostStore::open(path, model(0)?, Self::options())?),
            added: 0,
            clock: 1,
            last: None,
        };
        desk.install()?;
        for scope in 0..SCOPES.len() {
            let key = format!("source-{scope}");
            let fields = ["first", "second"].map(|name| (name.to_owned(), RuntimeValue::from("x")));
            let batch = desk.batch(scope, vec![put_row(SOURCE, key, BTreeMap::from(fields))])?;
            let _written = desk.store()?.commit(&batch)?;
            let rows = (0..SEEDED)
                .filter(|record| record.checked_rem(SCOPES.len()) == Some(scope))
                .map(|record| Self::record(record, "seed"))
                .collect();
            let batch = desk.batch(scope, rows)?;
            let _written = desk.store()?.commit(&batch)?;
        }
        Ok(desk)
    }

    fn store(&mut self) -> Outcome<&mut HostStore> {
        self.store
            .as_mut()
            .ok_or_else(|| "the store is closed".into())
    }

    fn kind(record: usize) -> &'static str {
        if record.checked_rem(3) == Some(0) {
            MEMO
        } else {
            PAPER
        }
    }

    fn record(record: usize, body: &str) -> FactWriteRow {
        let values = BTreeMap::from([("body".to_owned(), RuntimeValue::from(body))]);
        put_row(Self::kind(record), format!("r{record:04}"), values)
    }

    fn batch(&mut self, scope: usize, writes: Vec<FactWriteRow>) -> Outcome<CommitBatch> {
        self.clock = self.clock.saturating_add(1);
        let scope = SCOPES.get(scope).ok_or("scope")?;
        let mut batch = writes_batch(*scope, self.clock, writes);
        batch.idempotency_key = Some(format!("write-{}", self.clock));
        Ok(batch)
    }

    fn install(&mut self) -> Outcome<()> {
        let artifacts = object_types(self.added)
            .iter()
            .map(|object| json!({"entityVersion": "2.0", "objectType": object}))
            .chain([json!({"entityVersion": "2.0", "markings": MARKS.map(marking)})])
            .enumerate()
            .map(|(index, payload)| envelope(&format!("desk.part{index}.entity"), &payload))
            .collect::<Vec<_>>();
        let canonical = RuntimeValue::from_json(json!(artifacts))?.canonical_json()?;
        self.clock = self.clock.saturating_add(1);
        let input = install_input(
            String::from_utf8(canonical)?,
            format!("receipt-{}", self.clock),
            json!({}),
            self.clock,
        );
        let candidate = model(self.added)?;
        let store = self.store()?;
        let live = store.read().active_definitions_version()?;
        let [scope, _] = SCOPES;
        let _installed =
            store.install_definitions(candidate, input, Some(live.unwrap_or_default()), scope)?;
        Ok(())
    }

    fn reopen(&mut self) -> Outcome<()> {
        drop(self.store.take());
        self.store = Some(HostStore::open(
            &self.path,
            model(self.added)?,
            Self::options(),
        )?);
        Ok(())
    }

    fn drawn_write(&mut self, tc: &TestCase) -> Outcome<CommitBatch> {
        let scope = draw(tc, 0..SCOPES.len());
        let mut rows = BTreeMap::new();
        for _ in 0..draw(tc, 1..5_usize) {
            let record = draw(tc, 0..RECORDS_PER_SCOPE)
                .saturating_mul(SCOPES.len())
                .saturating_add(scope);
            let key = format!("r{record:04}");
            let live = self.store()?.read().version(MAIN_WORLD, PAPER, &key)? > 0;
            let row = if live && draw(tc, 0..3_u8) == 0 {
                delete_row(Self::kind(record), key)
            } else {
                Self::record(record, &draw(tc, "[a-z]{1,4}"))
            };
            rows.insert(record, row);
        }
        let mut batch = self.batch(scope, rows.into_values().collect())?;
        let read = (0..MARKS.len())
            .filter(|_| draw(tc, 0..3_u8) == 0)
            .filter_map(|mark| ["first", "second"].get(mark))
            .map(|property| (*property).to_owned())
            .collect::<Vec<_>>();
        if !read.is_empty() {
            let source = FactExpectation {
                key: FactKey::new(SOURCE, format!("source-{scope}")),
                expected: FactVersion(1),
            };
            batch.marking_property_reads = vec![(source, read)];
        }
        Ok(batch)
    }

    fn write(&mut self, tc: &TestCase) -> Outcome<()> {
        let batch = self.drawn_write(tc)?;
        let written = self.store()?.commit(&batch)?;
        assert!(matches!(written, CommitOutcome::Committed(_)));
        self.last = Some(batch);
        Ok(())
    }

    fn repeat(&mut self) -> Outcome<()> {
        if let Some(batch) = self.last.clone() {
            let repeated = self.store()?.commit(&batch)?;
            assert!(matches!(repeated, CommitOutcome::Replayed(_)));
        }
        Ok(())
    }

    fn stop_inside_a_write(&mut self, tc: &TestCase) -> Outcome<()> {
        let batch = self.drawn_write(tc)?;
        let points = CommitPoint::ALL;
        let stop = *points
            .get(draw(tc, 0..points.len()))
            .ok_or("commit point")?;
        let stopped = self.store()?.commit_probed(&batch, &mut |at| {
            if at == stop {
                return Err(CellError::InjectedCrash(at));
            }
            Ok(())
        });
        assert!(matches!(stopped, Err(CellError::InjectedCrash(at)) if at == stop));
        if draw(tc, 0..2_u8) == 0 {
            self.reopen()?;
        }
        self.same_as_full_count()?;
        let retried = self.store()?.commit(&batch)?;
        assert_eq!(
            matches!(retried, CommitOutcome::Replayed(_)),
            stop == CommitPoint::Committed
        );
        self.last = Some(batch);
        Ok(())
    }

    fn damage_saved(&mut self, tc: &TestCase) -> Outcome<()> {
        let change = match draw(tc, 0..3_u8) {
            0 => "DELETE FROM _norn_meta WHERE key = 'count:type:desk.Paper'",
            1 => "UPDATE _norn_meta SET value = replace(value, '1', '2') WHERE key LIKE 'count:%'",
            _ => "DELETE FROM _norn_meta WHERE key = 'count:head'",
        };
        drop(self.store.take());
        NativeEngine::open(&self.path, Self::options())?.execute_batch(change)?;
        self.reopen()
    }

    fn change_definitions(&mut self) -> Outcome<()> {
        self.added = self.added.saturating_add(1);
        self.install()
    }

    fn count_some(&mut self, tc: &TestCase) -> Outcome<()> {
        for _ in 0..draw(tc, 1..4_usize) {
            let now = self.clock;
            let _step = self.store()?.prove_next_records(now)?;
        }
        Ok(())
    }

    fn finish_counting(&mut self) -> Outcome<()> {
        let now = self.clock;
        let store = self.store()?;
        for _ in 0..STEPS_TO_FINISH {
            if store.prove_next_records(now)? == ProofStep::Rested {
                return Ok(());
            }
        }
        Err("the count did not finish".into())
    }

    fn same_as_full_count(&mut self) -> Outcome<usize> {
        let markings = MARKS
            .map(|id| serde_json::from_value::<MarkingIr>(marking(id)))
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let store = self.store()?;
        let mut counted = 0_usize;
        for shown in SHOWN {
            let cleared = markings
                .iter()
                .zip(shown)
                .filter(|(_, shown)| *shown)
                .map(|(marking, _)| marking)
                .collect::<Vec<_>>();
            let clearance = cleared
                .iter()
                .fold(ClassificationLabel::default(), |label, marking| {
                    label.join(&ClassificationLabel::from_marking(marking))
                });
            let reveals = cleared
                .iter()
                .map(|marking| marking.id.as_str().to_owned())
                .collect::<Vec<_>>();
            for scope in SCOPES {
                let roles =
                    BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([scope.to_owned()]))]);
                let authority = store.issue_caller_authority(AuthorityGrants {
                    principal: "reader".to_owned(),
                    clearance: clearance.clone(),
                    roles,
                    declassifications: BTreeSet::new(),
                });
                for hidden in [None, Some(MEMO), Some(PAPER)] {
                    let reads = |name: &str, _: &str| (hidden != Some(name), true);
                    for object_type in TYPES {
                        let kept = store.kept_total(&authority, &reveals, object_type, reads)?;
                        let TotalState::Counted(kept) = kept else {
                            assert_eq!(kept, TotalState::Counting);
                            continue;
                        };
                        counted = counted.saturating_add(1);
                        let rows = store
                            .read()
                            .list_after(MAIN_WORLD, object_type, None, 1_000)?;
                        let rows = rows.iter().collect::<Vec<_>>();
                        let mut full = KeptTotal { listed: 0, held: 0 };
                        for row in store.classified_for_read(&authority, &reveals, &rows)? {
                            let (counts, values) =
                                reads(&row.record.object_type, &row.record.scope);
                            if row.markings.is_none() {
                                continue;
                            }
                            if row.held && values {
                                full.held = full.held.saturating_add(1);
                            } else if !row.held && counts {
                                full.listed = full.listed.saturating_add(1);
                            }
                        }
                        assert_eq!(kept, full, "{object_type} {scope} {reveals:?} {hidden:?}");
                    }
                }
            }
        }
        Ok(counted)
    }
}

fn kept_totals_equal_a_full_count(tc: &TestCase) -> Outcome<()> {
    let folder = tempfile::tempdir()?;
    let mut desk = Desk::open(&folder.path().join("cell.sqlite"))?;
    if draw(tc, 0..4_u8) != 0 {
        desk.finish_counting()?;
    }
    for _ in 0..draw(tc, 4..16_usize) {
        match draw(tc, 0..12_u8) {
            0 => desk.repeat()?,
            1 => desk.stop_inside_a_write(tc)?,
            2 => desk.reopen()?,
            3 => desk.damage_saved(tc)?,
            4 => desk.change_definitions()?,
            5 => desk.count_some(tc)?,
            6 => desk.finish_counting()?,
            _ => desk.write(tc)?,
        }
        let _counted = desk.same_as_full_count()?;
    }
    desk.finish_counting()?;
    let questions = SHOWN
        .len()
        .saturating_mul(SCOPES.len())
        .saturating_mul(3)
        .saturating_mul(TYPES.len());
    assert_eq!(desk.same_as_full_count()?, questions);
    desk.write(tc)?;
    desk.reopen()?;
    assert_eq!(desk.same_as_full_count()?, questions);
    Ok(())
}

#[test]
fn a_kept_total_is_the_full_count_for_every_reader_after_every_change() {
    assert_hegel(24, |tc| {
        kept_totals_equal_a_full_count(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}
