use crate::hegel_support::{TestCase, cases, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::test_door::{TestCommit as _, with_earlier_keys};
use norn_cell::{CellError, FactWriteRow, HostStore, Model, StoreOptions, WithoutSights};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value, json};

use super::builders::{install_input, put_row, writes_batch};
use super::common::model_of;

const PARTY: &str = "desk.Party";
const FIRM: &str = "desk.Firm";
const SCOPE: &str = "example/a";
const FIELDS: [&str; 3] = ["one", "two", "three"];
const NAMES: [&str; 2] = ["code", "Code"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rule {
    fields: usize,
    inherited: bool,
    name: usize,
}

type Row = [String; 3];

impl Rule {
    fn of(number: usize) -> Self {
        Self {
            fields: number % 8,
            inherited: number / 8 % 2 == 1,
            name: number / 16 % 2,
        }
    }

    fn fields(self) -> Vec<usize> {
        (0..3).filter(|at| self.fields >> at & 1 == 1).collect()
    }

    fn types(self) -> [Value; 2] {
        let fields = FIELDS.map(|id| json!({"id": id, "type": {"kind": "text"}}));
        let mut party = json!({"name": PARTY, "properties": fields});
        let mut firm = json!({"name": FIRM, "extends": PARTY});
        let named: Vec<_> = self.fields().into_iter().map(|at| FIELDS[at]).collect();
        if !named.is_empty() {
            let owner = if self.inherited {
                &mut firm
            } else {
                &mut party
            };
            owner["identity"] = json!([{"name": NAMES[self.name], "properties": named}]);
        }
        [party, firm]
    }

    fn model(self) -> Model {
        let types = self.types().map(serde_json::from_value::<ObjectTypeDef>);
        model_of(&types.map(|found| found.expect("type")))
    }

    fn open(self, path: &Path) -> HostStore {
        HostStore::open(path, self.model(), StoreOptions::default()).expect("open")
    }

    fn install(self, store: &mut HostStore, at: u64) -> Result<(), CellError> {
        let artifacts = self.types().map(|object| {
            json!({"irVersion": "0.1", "artifactId": object["name"], "kind": "entity",
                "namespace": "desk", "name": object["name"], "version": "1.0.0",
                "lifecycle": "active", "scope": {}, "dependencies": [],
                "provenance": {"source": "system"},
                "payload": {"entityVersion": "2.0", "objectType": object}})
        });
        let set = norn_cell::codec::canonical_json(&artifacts)?;
        let input = install_input(set, format!("{at:064x}"), json!({}), at);
        let live = store.read().active_definitions_version()?;
        store
            .install_definitions(self.model(), input, Some(live.unwrap_or_default()), SCOPE)
            .map(|_installed| ())
    }

    fn key(self, row: &Row) -> Option<Vec<&str>> {
        let fields = self.fields();
        (!fields.is_empty()).then(|| fields.into_iter().map(|at| row[at].as_str()).collect())
    }

    fn surplus(self, held: &BTreeMap<usize, Row>) -> usize {
        let keys: Vec<_> = held.values().filter_map(|row| self.key(row)).collect();
        keys.len() - keys.iter().collect::<BTreeSet<_>>().len()
    }

    fn finds(self, store: &HostStore, held: &BTreeMap<usize, Row>) {
        if self.fields == 0 {
            return;
        }
        for (id, row) in held {
            let asked = self.fields().into_iter();
            let asked = asked.map(|at| (FIELDS[at].to_owned(), row[at].clone()));
            let found = store
                .read()
                .governed_objects_by_text_key("main", SCOPE, FIRM, &asked.collect())
                .expect("look up");
            let alike = held
                .values()
                .filter(|other| self.key(other) == self.key(row));
            let wanted = (alike.count() == 1).then(|| vec![format!("p{id}")]);
            let found = found.map(|rows| rows.into_iter().map(|row| row.id).collect::<Vec<_>>());
            assert_eq!(found, wanted, "{self:?} {row:?} {held:?}");
        }
    }
}

fn put(store: &mut HostStore, at: u64, id: usize, row: &Row) -> Result<(), CellError> {
    let values = FIELDS.iter().zip(row);
    let values =
        values.map(|(field, text)| ((*field).to_owned(), RuntimeValue::from(text.as_str())));
    let row: FactWriteRow = put_row(FIRM, format!("p{id}"), values.collect());
    store
        .commit(&writes_batch(SCOPE, at, vec![row]))
        .map(|_saved| ())
}

fn restored(rule: Rule, path: &Path, dir: &Path, at: u64) -> HostStore {
    let [target, staging] = ["restored", "export"].map(|name| dir.join(format!("{name}-{at}")));
    HostStore::restore_proven_prefix_sync(
        path,
        &target,
        &staging,
        None,
        StoreOptions::default(),
        Some(WithoutSights { restored_at: None }),
    )
    .expect("restore");
    rule.open(&target)
}

#[hegel::test(cases(64))]
fn a_store_keeps_exactly_the_keys_its_definitions_state(tc: TestCase) {
    let earlier = draw(&tc, 0usize..6);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut rule = Rule::of(draw(&tc, 0usize..32));
    let mut store = rule.open(&path);
    rule.install(&mut store, 1).expect("install");
    let mut held: BTreeMap<usize, Row> = BTreeMap::new();
    let steps = draw(&tc, 4usize..14);
    for (step, at) in (0..steps).zip((10_u64..).step_by(10)) {
        if step < earlier {
            let next = Rule::of(draw(&tc, 0usize..32));
            let id = draw(&tc, 0usize..5);
            let row = draw(&tc, (0u8..3, 0u8..3, 0u8..3));
            let row = [row.0, row.1, row.2].map(|n| n.to_string());
            with_earlier_keys(|| {
                if next.install(&mut store, at).is_ok() {
                    rule = next;
                }
                if put(&mut store, at + 1, id, &row).is_ok() {
                    held.insert(id, row);
                }
            });
            continue;
        }
        if step == earlier {
            drop(store);
            store = rule.open(&path);
            rule.finds(&store, &held);
        }
        let (number, id, row) = draw(&tc, (0usize..32, 0usize..5, (0u8..3, 0u8..3, 0u8..3)));
        let row = [row.0, row.1, row.2].map(|n| n.to_string());
        let next = Rule::of(number);
        let changes =
            (next.fields, next.inherited, next.name) != (rule.fields, rule.inherited, rule.name);
        let installed = next.install(&mut store, at);
        let allowed = !changes || next.surplus(&held) == 0;
        assert_eq!(
            installed.is_ok(),
            allowed,
            "{rule:?} {next:?} {held:?} {installed:?}"
        );
        if installed.is_ok() {
            rule = next;
        }
        let mut after = held.clone();
        after.insert(id, row.clone());
        let saved = put(&mut store, at + 1, id, &row);
        let allowed = rule.surplus(&after) <= rule.surplus(&held);
        assert_eq!(
            saved.is_ok(),
            allowed,
            "{rule:?} {held:?} {row:?} {saved:?}"
        );
        if allowed {
            held = after;
        } else {
            assert!(matches!(saved, Err(CellError::UniqueConflict)), "{saved:?}");
        }
        rule.finds(&store, &held);
        drop(store);
        store = rule.open(&path);
        rule.finds(&store, &held);
    }
    drop(store);
    let mut copy = restored(rule, &path, dir.path(), 1_000);
    rule.finds(&copy, &held);
    for (id, row) in &held {
        let saved = put(&mut copy, 1_001, 90 + id, row);
        assert_eq!(
            saved.is_ok(),
            rule.fields == 0,
            "{rule:?} {held:?} {saved:?}"
        );
    }
}
