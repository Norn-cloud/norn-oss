use crate::hegel_support::{TestCase, cases, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::test_door::{TestCommit as _, with_earlier_keys};
use norn_cell::{CellError, FactWriteRow, HostStore, Model, StoreOptions, WithoutSights};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value, json};

use super::builders::{add_link, install_input, links_batch, put_row, writes_batch};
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

fn model(types: &[Value; 2]) -> Model {
    let types = types.clone().map(serde_json::from_value::<ObjectTypeDef>);
    model_of(&types.map(|found| found.expect("type")))
}

fn artifacts(types: &[Value; 2]) -> Result<String, CellError> {
    let stated = types.each_ref().map(|object| {
        json!({"irVersion": "0.1", "artifactId": object["name"], "kind": "entity",
            "namespace": "desk", "name": object["name"], "version": "1.0.0",
            "lifecycle": "active", "scope": {}, "dependencies": [],
            "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": object}})
    });
    norn_cell::codec::canonical_json(&stated)
}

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

    fn open(self, path: &Path) -> HostStore {
        HostStore::open(path, model(&self.types()), StoreOptions::default()).expect("open")
    }

    fn install(self, store: &mut HostStore, at: u64) -> Result<(), CellError> {
        install_types(store, &self.types(), at)
    }

    fn key(self, row: &Row) -> Option<Vec<&str>> {
        let fields = self.fields();
        (!fields.is_empty()).then(|| fields.into_iter().map(|at| row[at].as_str()).collect())
    }

    fn surplus(self, held: &BTreeMap<usize, Row>) -> usize {
        let keys: Vec<_> = held.values().filter_map(|row| self.key(row)).collect();
        keys.len()
            .saturating_sub(keys.iter().collect::<BTreeSet<_>>().len())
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
        let later = at.saturating_add(1);
        if step < earlier {
            let next = Rule::of(draw(&tc, 0usize..32));
            let id = draw(&tc, 0usize..5);
            let row = draw(&tc, (0u8..3, 0u8..3, 0u8..3));
            let row = [row.0, row.1, row.2].map(|n| n.to_string());
            with_earlier_keys(|| {
                if next.install(&mut store, at).is_ok() {
                    rule = next;
                }
                if put(&mut store, later, id, &row).is_ok() {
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
        let saved = put(&mut store, later, id, &row);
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
        let saved = put(&mut copy, 1_001, id.saturating_add(90), row);
        assert_eq!(
            saved.is_ok(),
            rule.fields == 0,
            "{rule:?} {held:?} {saved:?}"
        );
    }
}

const BOX: &str = "yard.Box";
const BAY: &str = "yard.Bay";

fn ends(limits: usize) -> [&'static str; 2] {
    [0, 1].map(|at| if limits >> at & 1 == 1 { "one" } else { "many" })
}

fn linked_types(limits: usize) -> [Value; 2] {
    let [from, to] = ends(limits);
    let label = json!([{"id": "label", "type": {"kind": "text"}}]);
    let link = json!({"id": "bay", "target": BAY, "cardinality": {"from": from, "to": to}});
    [
        json!({"name": BOX, "properties": label, "links": [link]}),
        json!({"name": BAY, "properties": label}),
    ]
}

fn install_types(store: &mut HostStore, types: &[Value; 2], at: u64) -> Result<(), CellError> {
    let input = install_input(artifacts(types)?, format!("{at:064x}"), json!({}), at);
    let live = store.read().active_definitions_version()?;
    store
        .install_definitions(model(types), input, Some(live.unwrap_or_default()), SCOPE)
        .map(|_installed| ())
}

fn over_limit(limits: usize, held: &BTreeSet<(usize, usize)>) -> [usize; 2] {
    let targets: BTreeSet<_> = held.iter().map(|(_, target)| target).collect();
    let sources: BTreeSet<_> = held.iter().map(|(source, _)| source).collect();
    let extra = [targets.len(), sources.len()].map(|distinct| held.len().saturating_sub(distinct));
    [0, 1].map(|at| if limits >> at & 1 == 1 { extra[at] } else { 0 })
}

#[hegel::test(cases(64))]
fn a_store_keeps_exactly_the_link_limits_its_definitions_state(tc: TestCase) {
    let earlier = draw(&tc, 0usize..6);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let mut limits = draw(&tc, 0usize..4);
    let open = |path: &Path, limits| {
        HostStore::open(path, model(&linked_types(limits)), StoreOptions::default()).expect("open")
    };
    let mut store = open(&path, limits);
    install_types(&mut store, &linked_types(limits), 1).expect("install");
    let rows = [BOX, BAY].into_iter().flat_map(|ty| {
        (0..3).map(move |id| {
            let label = BTreeMap::from([("label".to_owned(), RuntimeValue::from("a"))]);
            put_row(ty, format!("p{id}"), label)
        })
    });
    store
        .commit(&writes_batch(SCOPE, 2, rows.collect()))
        .expect("save");
    let mut held = BTreeSet::new();
    for (step, at) in (0..draw(&tc, 4usize..14)).zip((10_u64..).step_by(10)) {
        let later = at.saturating_add(1);
        let (next, pair) = draw(&tc, (0usize..4, (0usize..3, 0usize..3)));
        let link = add_link(BOX, "bay", format!("p{}", pair.0), format!("p{}", pair.1));
        let batch = links_batch(SCOPE, later, vec![link]);
        let mut after = held.clone();
        after.insert(pair);
        if step < earlier {
            with_earlier_keys(|| {
                if install_types(&mut store, &linked_types(next), at).is_ok() {
                    limits = next;
                }
                if store.commit(&batch).is_ok() {
                    held = after;
                }
            });
            continue;
        }
        if step == earlier {
            drop(store);
            store = open(&path, limits);
        }
        let added = over_limit(next & !limits, &held);
        let installed = install_types(&mut store, &linked_types(next), at);
        assert_eq!(
            installed.is_ok(),
            added == [0, 0],
            "{limits} {next} {held:?}"
        );
        if installed.is_ok() {
            limits = next;
        }
        let (before, now) = (over_limit(limits, &held), over_limit(limits, &after));
        let allowed = now[0] <= before[0] && now[1] <= before[1];
        let saved = store.commit(&batch);
        assert_eq!(
            saved.is_ok(),
            allowed,
            "{limits} {held:?} {pair:?} {saved:?}"
        );
        if allowed {
            held = after;
        }
        drop(store);
        store = open(&path, limits);
    }
}
