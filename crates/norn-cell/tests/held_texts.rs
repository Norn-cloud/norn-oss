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
use norn_cell::{CellError, FactWriteRow, HeldTexts, HostStore, MAIN_WORLD, Model};
use norn_ir::RuntimeValue;
use serde_json::{Value as Json, json};

use super::builders::{delete_row, put_row, world_writes_batch};
use crate::hegel_support::{TestCase, assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;
type Saved = BTreeMap<(&'static str, usize), Option<String>>;

const CALL: &str = "desk.Call";
const LONG_CALL: &str = "desk.LongCall";
const NOTE: &str = "desk.Note";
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
    };
    let stated = StatedMarkings::of_artifacts(&[])?;
    Ok(Model::from_snapshot(&snapshot, &stated)?)
}

fn kind(record: usize) -> &'static str {
    match record {
        0 | 3 => NOTE,
        1 | 4 => LONG_CALL,
        _ => CALL,
    }
}

struct Desk {
    store: HostStore<FaultEngine<NativeEngine>>,
    switch: FaultSwitch,
    clock: u64,
    fresh: usize,
    saved: Saved,
    held: HeldTexts,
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
            held: HeldTexts::default(),
        })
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
            let row = if live && !rows.contains_key(&record) && draw(tc, 0..2_u8) == 0 {
                let _gone = self.saved.remove(&(world, record));
                delete_row(kind(record), key)
            } else {
                let by = PEOPLE.get(draw(tc, 0..=PEOPLE.len()));
                let by = by.map(|name| (*name).to_owned());
                let _before = self.saved.insert((world, record), by.clone());
                let values = by.map(|name| ("by".to_owned(), RuntimeValue::String(name)));
                put_row(kind(record), key, values.into_iter().collect())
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
        while !self.read(limit)? {
            turns = turns.saturating_add(1);
            assert!(turns <= self.saved.len());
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
        Ok(left == 0)
    }

    fn fail_a_read(&mut self, at_statement: u32, limit: u32) {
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
    }

    fn expected(&self) -> BTreeSet<String> {
        self.saved
            .iter()
            .filter(|((world, record), _by)| *world == MAIN_WORLD && kind(*record) != NOTE)
            .filter_map(|(_record, by)| by.clone())
            .collect()
    }
}

fn steps_give_the_full_list(tc: &TestCase) -> Outcome<()> {
    let mut desk = Desk::open()?;
    for _ in 0..draw(tc, 1..40_usize) {
        match draw(tc, 0..8_u8) {
            0..=3 => desk.save(tc)?,
            4 => desk.fail_a_read(draw(tc, 0..6), draw(tc, 1..8)),
            _ => {
                let _complete = desk.read(draw(tc, 1..8))?;
            }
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
