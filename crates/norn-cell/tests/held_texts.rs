#![allow(
    clippy::panic,
    missing_docs,
    reason = "a property run reports the failing case by panicking"
)]

use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine as _,
};
use norn_cell::model::{ModelDefinitionSnapshot, StatedMarkings};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{
    CellError, FactWriteRow, HeldRecords, HeldSoFar, HeldTexts, HostStore, MAIN_WORLD, Model,
    ObjectRecord,
};
use norn_ir::RuntimeValue;
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row, world_writes_batch};
use crate::hegel_support::{TestCase, assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type Saved = BTreeMap<(&'static str, usize), Option<String>>;

const CALL: &str = "desk.Call";
const LONG_CALL: &str = "desk.LongCall";
const NOTE: &str = "desk.Note";
const TYPES: [&str; 3] = [CALL, LONG_CALL, NOTE];
const HELD: [&str; 2] = [CALL, LONG_CALL];
const OTHER: &str = "other";
const RECORDS: usize = 6;
const PEOPLE: [&str; 5] = ["ada", "ben", "cleo", "dan", "eve"];

fn model() -> Outcome<Model> {
    let by = json!([{"id": "by", "type": {"kind": "text"}, "constraints": {"nullable": true}}]);
    let types: [Json; 3] = [
        json!({"name": CALL, "properties": by}),
        json!({"name": LONG_CALL, "extends": CALL}),
        json!({"name": NOTE, "properties": by}),
    ];
    let snapshot = ModelDefinitionSnapshot {
        object_types: serde_json::from_value(json!(types))?,
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: None,
        derived_aggregates: Vec::new(),
        reversals: Vec::new(),
    };
    let stated = StatedMarkings::of_artifacts(&[])?;
    Ok(Model::from_snapshot(&snapshot, &stated)?)
}

struct Desk {
    store: HostStore<FaultEngine<NativeEngine>>,
    switch: FaultSwitch,
    clock: u64,
    fresh: usize,
    saved: Saved,
    types: BTreeMap<(&'static str, usize), &'static str>,
    held: HeldTexts,
    records: [HeldRecords; 2],
    hidden: Option<String>,
}

impl Desk {
    fn open() -> Outcome<Self> {
        let switch = FaultSwitch::default();
        let engine = FaultEngine::new(NativeEngine::open_in_memory()?, switch.clone());
        Ok(Self {
            store: HostStore::from_engine(engine, model()?)?,
            switch,
            clock: 1,
            fresh: RECORDS,
            saved: Saved::new(),
            types: BTreeMap::new(),
            held: HeldTexts::default(),
            records: HELD.map(HeldRecords::of),
            hidden: None,
        })
    }

    fn read_again_within_limits(&mut self, tc: &TestCase) {
        let hidden = draw(tc, 0..RECORDS.saturating_mul(2));
        self.hidden = (hidden < RECORDS).then(|| format!("r{hidden}"));
        for held in &mut self.records {
            *held = HeldRecords::of(held.object_type());
            held.most_changed = draw(tc, 0..5_usize);
            if draw(tc, 0..2_u8) == 0 {
                held.most_bytes = draw(tc, 1..8_usize).saturating_mul(1_100);
            }
        }
    }

    fn save(&mut self, tc: &TestCase) -> Outcome<()> {
        let world = if draw(tc, 0..2_u8) == 0 {
            OTHER
        } else {
            MAIN_WORLD
        };
        let mut rows: BTreeMap<usize, FactWriteRow> = BTreeMap::new();
        for _ in 0..draw(tc, 1..3_usize) {
            let record = draw(tc, 0..RECORDS);
            let key = format!("r{record}");
            let live = self.saved.contains_key(&(world, record));
            let drawn = TYPES.get(draw(tc, 0..TYPES.len())).copied();
            let known = self.types.entry((world, record)).or_insert(CALL);
            if !live && !rows.contains_key(&record) {
                *known = drawn.unwrap_or(CALL);
            }
            let kind = *known;
            let row = if live && !rows.contains_key(&record) && draw(tc, 0..2_u8) == 0 {
                let _gone = self.saved.remove(&(world, record));
                delete_row(kind, key)
            } else {
                let by = PEOPLE.get(draw(tc, 0..=PEOPLE.len()));
                let by = by.map(|name| (*name).to_owned());
                let _before = self.saved.insert((world, record), by.clone());
                let values = by.map(|name| ("by".to_owned(), RuntimeValue::String(name)));
                put_row(kind, key, values.into_iter().collect())
            };
            let _earlier = rows.insert(record, row);
        }
        self.commit(world, rows.into_values().collect())
    }

    fn commit(&mut self, world: &str, rows: Vec<FactWriteRow>) -> Outcome<()> {
        self.clock = self.clock.saturating_add(1);
        let batch = world_writes_batch(world, "example/a", self.clock, rows);
        let _written = self.store.commit(&batch)?;
        Ok(())
    }

    fn save_new(&mut self, world: &'static str) -> Outcome<usize> {
        let record = self.fresh;
        self.fresh = self.fresh.saturating_add(1);
        let by = format!("new{record}");
        let values = BTreeMap::from([("by".to_owned(), RuntimeValue::String(by.clone()))]);
        let _before = self.saved.insert((world, record), Some(by));
        let _new = self.types.insert((world, record), CALL);
        self.commit(world, vec![put_row(CALL, format!("r{record}"), values)])?;
        Ok(record)
    }

    fn replace_the_last_read(&mut self, world: &'static str, limit: u32) -> Outcome<()> {
        let last = self.save_new(world)?;
        self.read_to_the_end(limit)?;
        let _gone = self.saved.remove(&(world, last));
        self.commit(world, vec![delete_row(CALL, format!("r{last}"))])?;
        let _in_its_place = self.save_new(MAIN_WORLD)?;
        self.read_to_the_end(limit)
    }

    fn read_to_the_end(&mut self, limit: u32) -> Outcome<()> {
        let mut turns = 0_usize;
        self.hidden = None;
        while !self.read(limit)? {
            turns = turns.saturating_add(1);
            assert!(turns <= self.saved.len().saturating_mul(2).saturating_add(6));
        }
        Ok(())
    }

    fn read(&mut self, limit: u32) -> Outcome<bool> {
        let before = self.held.texts().len();
        let left = self
            .store
            .read_held_texts((CALL, "by"), &mut self.held, limit)?;
        let most = before.saturating_add(usize::try_from(limit)?);
        assert!(self.held.texts().len() <= most);
        if left == 0 {
            assert_eq!(self.held.texts(), &self.expected());
        }
        Ok(self.read_records(usize::try_from(limit)?)? && left == 0)
    }

    fn read_records(&mut self, limit: usize) -> Outcome<bool> {
        let mut whole = [false; 2];
        for (held, whole) in self.records.iter_mut().zip(&mut whole) {
            let withheld = |record: &ObjectRecord| Some(&record.id) == self.hidden.as_ref();
            let told = self.store.read_held_records(held, limit, withheld)?;
            *whole = told == HeldSoFar::All;
            if told == HeldSoFar::GivenUp {
                *held = HeldRecords::of(held.object_type());
            }
        }
        assert_eq!(self.records_kept()?, whole);
        Ok(whole == [true; 2])
    }

    fn records_kept(&self) -> Outcome<[bool; 2]> {
        let mut whole = [false; 2];
        for (held, whole) in self.records.iter().zip(&mut whole) {
            let (mut kept, mut stored) = (Vec::new(), Vec::new());
            let (reader, of) = (self.store.read(), held.object_type());
            let told = reader.any_held(held, |record| {
                kept.push(record.clone());
                false
            })?;
            let _none = reader.any_of_type(MAIN_WORLD, of, |record| {
                stored.push(record.clone());
                false
            })?;
            *whole = told.is_some();
            if *whole {
                assert_eq!(kept, stored);
                assert!(kept.len().saturating_mul(1_024) <= held.most_bytes);
                assert!(
                    kept.iter()
                        .all(|record| Some(&record.id) != self.hidden.as_ref())
                );
            }
        }
        Ok(whole)
    }

    fn fail_a_record_read(&mut self, at_statement: u32, limit: u32) -> Outcome<()> {
        let limit = usize::try_from(limit)?;
        for held in &mut self.records {
            self.switch.arm(EngineFault {
                kind: EngineFaultKind::Io,
                transaction: 0,
                at_statement,
            });
            let store = &self.store;
            let withheld = |record: &ObjectRecord| Some(&record.id) == self.hidden.as_ref();
            let told = store
                .conn
                .transaction(|| store.read_held_records(held, limit, withheld));
            let failed = self.switch.disarm();
            assert_eq!(told.is_err(), failed);
        }
        let _whole = self.records_kept()?;
        Ok(())
    }

    fn fail_a_read(&mut self, at_statement: u32, limit: u32) -> Outcome<()> {
        self.switch.arm(EngineFault {
            kind: EngineFaultKind::Io,
            transaction: 0,
            at_statement,
        });
        let (store, held) = (&self.store, &mut self.held);
        let told = store
            .conn
            .transaction(|| store.read_held_texts((CALL, "by"), held, limit));
        assert!(matches!(told, Err(CellError::Engine(_))), "{told:?}");
        assert!(self.switch.disarm());
        self.fail_a_record_read(at_statement, limit)
    }

    fn expected(&self) -> BTreeSet<String> {
        self.saved
            .iter()
            .filter(|(key, _by)| key.0 == MAIN_WORLD && self.types.get(*key) != Some(&NOTE))
            .filter_map(|(_record, by)| by.clone())
            .collect()
    }
}

fn steps_give_the_full_list(tc: &TestCase) -> Outcome<()> {
    let mut desk = Desk::open()?;
    for _ in 0..draw(tc, 1..40_usize) {
        match draw(tc, 0..9_u8) {
            0..=3 => desk.save(tc)?,
            8 => desk.read_again_within_limits(tc),
            4 => desk.fail_a_read(draw(tc, 0..6), draw(tc, 1..8))?,
            _ => {
                let _complete = desk.read(draw(tc, 1..8))?;
            }
        }
        let _whole = desk.records_kept()?;
        if draw(tc, 0..4_u8) == 0 {
            let _whole = desk.read_records(0)?;
        }
    }
    desk.read_to_the_end(1)?;
    for world in [OTHER, MAIN_WORLD] {
        desk.replace_the_last_read(world, draw(tc, 1..8))?;
    }
    Ok(())
}

#[test]
fn texts_read_in_steps_are_the_full_list_whatever_is_saved_or_fails_in_between() {
    assert_hegel(300, |tc| {
        steps_give_the_full_list(&tc).unwrap_or_else(|error| panic!("{error}"));
    });
}
