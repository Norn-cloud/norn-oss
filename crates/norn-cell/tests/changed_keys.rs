use crate::hegel_support::{TestCase, cases, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::test_door::{TestCommit as _, with_earlier_keys};
use norn_cell::{CellError, FactWriteRow, HostStore, Model, StoreOptions, WithoutSights};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use serde_json::{Value, json};

use super::builders::{
    add_link, install_input, links_batch, put_row, world_writes_batch, writes_batch,
};
use super::common::model_of;

const PARTY: &str = "desk.Party";
const FIRM: &str = "desk.Firm";
const SCOPE: &str = "example/a";
const WORLDS: [&str; 2] = ["main", "other"];
const FIELDS: [&str; 3] = ["one", "two", "three"];
const NAMES: [&str; 2] = ["code", "Code"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rule {
    fields: usize,
    inherited: bool,
    name: usize,
    apart: bool,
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
    fn of(number: usize, apart: bool) -> Self {
        Self {
            apart,
            fields: number % 8,
            inherited: number / 8 % 2 == 1,
            name: number / 16 % 2,
        }
    }

    fn world(self, id: usize) -> &'static str {
        WORLDS[if self.apart { id % 2 } else { 0 }]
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

    fn alike(self, held: &BTreeMap<usize, Row>, id: usize, row: &Row) -> Vec<usize> {
        let alike = |(other, saved): &(&usize, &Row)| {
            self.world(**other) == self.world(id)
                && self.key(row).is_some()
                && self.key(saved) == self.key(row)
        };
        held.iter().filter(alike).map(|(other, _)| *other).collect()
    }

    fn is_shared(self, held: &BTreeMap<usize, Row>) -> bool {
        held.iter()
            .any(|(id, row)| self.alike(held, *id, row).len() > 1)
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
                .governed_objects_by_text_key(self.world(*id), SCOPE, FIRM, &asked.collect())
                .expect("look up");
            let alike = self.alike(held, *id, row).into_iter();
            let wanted = Some(alike.map(|id| format!("p{id}")).collect::<Vec<_>>());
            let found = found.map(|rows| rows.into_iter().map(|row| row.id).collect::<Vec<_>>());
            assert_eq!(found, wanted, "{self:?} {row:?} {held:?}");
        }
    }
}

fn put(
    store: &mut HostStore,
    at: u64,
    (world, id): (&str, usize),
    row: &Row,
) -> Result<(), CellError> {
    let values = FIELDS.iter().zip(row);
    let values =
        values.map(|(field, text)| ((*field).to_owned(), RuntimeValue::from(text.as_str())));
    let row: FactWriteRow = put_row(FIRM, format!("p{id}"), values.collect());
    store
        .commit(&world_writes_batch(world, SCOPE, at, vec![row]))
        .map(|_saved| ())
}

fn restored(types: &[Value; 2], path: &Path, dir: &Path) -> (HostStore, Vec<String>) {
    let [target, staging] = ["restored", "export"].map(|name| dir.join(name));
    let report = HostStore::restore_proven_prefix_sync(
        path,
        &target,
        &staging,
        None,
        StoreOptions::default(),
        Some(WithoutSights { restored_at: None }),
    )
    .expect("restore");
    let store = HostStore::open(&target, model(types), StoreOptions::default()).expect("open");
    (store, report.report.shared_keys)
}

#[hegel::test(cases(64))]
fn a_store_keeps_exactly_the_keys_its_definitions_state(tc: TestCase) {
    let earlier = draw(&tc, 0usize..6);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let apart = draw(&tc, 0u8..2) == 1;
    let mut rule = Rule::of(draw(&tc, 0usize..32), apart);
    let mut store = rule.open(&path);
    rule.install(&mut store, 1).expect("install");
    let mut held: BTreeMap<usize, Row> = BTreeMap::new();
    let steps = draw(&tc, 4usize..14);
    for (step, at) in (0..steps).zip((10_u64..).step_by(10)) {
        let later = at.saturating_add(1);
        if step < earlier {
            let next = Rule::of(draw(&tc, 0usize..32), apart);
            let id = draw(&tc, 0usize..5);
            let row = draw(&tc, (0u8..3, 0u8..3, 0u8..3));
            let row = [row.0, row.1, row.2].map(|n| n.to_string());
            with_earlier_keys(|| {
                if next.install(&mut store, at).is_ok() {
                    rule = next;
                }
                if put(&mut store, later, (rule.world(id), id), &row).is_ok() {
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
        let next = Rule::of(number, apart);
        let changes =
            (next.fields, next.inherited, next.name) != (rule.fields, rule.inherited, rule.name);
        let installed = next.install(&mut store, at);
        let allowed = !changes || !next.is_shared(&held);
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
        let saved = put(&mut store, later, (rule.world(id), id), &row);
        let others = rule.alike(&after, id, &row).len() > 1;
        let stays = held
            .get(&id)
            .is_some_and(|old| rule.key(old) == rule.key(&row));
        let allowed = !others || stays;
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
        let told = store
            .keys_still_shared(&model(&rule.types()))
            .expect("keys");
        assert_eq!(!told.is_empty(), rule.is_shared(&held), "{rule:?} {told:?}");
        drop(store);
        store = rule.open(&path);
        rule.finds(&store, &held);
    }
    drop(store);
    if apart {
        return;
    }
    let (mut copy, told) = restored(&rule.types(), &path, dir.path());
    assert_eq!(!told.is_empty(), rule.is_shared(&held), "{rule:?} {told:?}");
    rule.finds(&copy, &held);
    for (id, row) in &held {
        let saved = put(&mut copy, 1_001, ("main", id.saturating_add(90)), row);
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

fn alike(limits: usize, held: &BTreeSet<(usize, usize)>, pair: (usize, usize)) -> bool {
    let same = |other: &(usize, usize)| {
        limits & 1 == 1 && other.1 == pair.1 || limits & 2 == 2 && other.0 == pair.0
    };
    held.iter().any(|other| *other != pair && same(other))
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
        let fits = !held.iter().any(|pair| alike(next & !limits, &held, *pair));
        let installed = install_types(&mut store, &linked_types(next), at);
        assert_eq!(installed.is_ok(), fits, "{limits} {next} {held:?}");
        if installed.is_ok() {
            limits = next;
        }
        let allowed = held.contains(&pair) || !alike(limits, &held, pair);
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
    drop(store);
    let (_copy, told) = restored(&linked_types(limits), &path, dir.path());
    let shared = held.iter().any(|pair| alike(limits, &held, *pair));
    assert_eq!(!told.is_empty(), shared, "{limits} {held:?} {told:?}");
}

fn widened(keyed: bool, inherited: bool) -> [Value; 2] {
    let one = json!({"id": "one", "type": {"kind": "text"}});
    let two = json!({"id": "two", "type": {"kind": "text"}, "default": "x"});
    let mut party = json!({"name": PARTY, "properties": [one]});
    let mut firm = json!({"name": FIRM, "extends": PARTY});
    if keyed {
        party["properties"] = json!([one, two]);
        let owner = if inherited { &mut firm } else { &mut party };
        owner["identity"] = json!([{"name": "code", "properties": ["one", "two"]}]);
    }
    [party, firm]
}

fn wide_firm(id: usize, one: &str, two: Option<&str>) -> FactWriteRow {
    let fields = [("one", Some(one)), ("two", two)].into_iter();
    let values = fields
        .filter_map(|(field, text)| text.map(|text| (field.to_owned(), RuntimeValue::from(text))));
    put_row(FIRM, format!("p{id}"), values.collect())
}

#[hegel::test(cases(32))]
fn a_key_over_an_added_field_counts_its_default(tc: TestCase) {
    let (inherited, count, texts) =
        draw(&tc, (0u8..2, 0usize..5, (0u8..4, 0u8..4, 0u8..4, 0u8..4)));
    let texts = [texts.0, texts.1, texts.2, texts.3].map(|n| n.to_string());
    let held: Vec<&String> = texts.iter().take(count).collect();
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let [before, after] = [false, true].map(|keyed| widened(keyed, inherited == 1));
    let mut store = HostStore::open(&path, model(&before), StoreOptions::default()).expect("open");
    install_types(&mut store, &before, 1).expect("install");
    let rows = held
        .iter()
        .enumerate()
        .map(|(id, text)| wide_firm(id, text, None));
    store
        .commit(&writes_batch(SCOPE, 2, rows.collect()))
        .expect("save");
    let distinct = held.iter().collect::<BTreeSet<_>>().len() == held.len();
    let installed = install_types(&mut store, &after, 3);
    assert_eq!(installed.is_ok(), distinct, "{held:?} {installed:?}");
    if distinct {
        for (at, text) in (4_u64..).zip(held) {
            let row = wide_firm(9, text, Some("x"));
            let again = store.commit(&writes_batch(SCOPE, at, vec![row]));
            assert!(matches!(again, Err(CellError::UniqueConflict)), "{again:?}");
        }
    }
}
