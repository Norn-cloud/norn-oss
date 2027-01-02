use crate::hegel_support::{TestCase, cases, draw};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::NativeEngine;
use norn_cell::test_door::{TestCommit as _, with_earlier_install_checks, with_earlier_keys};
use norn_cell::{CellError, FactWriteRow, HostStore, Model, StoreOptions, WithoutSights};
use norn_ir::{FactChange, ObjectTypeDef, RuntimeValue};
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

fn model(types: &[Value]) -> Model {
    let types = types
        .iter()
        .map(|found| serde_json::from_value::<ObjectTypeDef>(found.clone()).expect("type"));
    model_of(&types.collect::<Vec<_>>())
}

fn artifacts(types: &[Value]) -> Result<String, CellError> {
    let stated = types.iter().map(|object| {
        json!({"irVersion": "0.1", "artifactId": object["name"], "kind": "entity",
            "namespace": "desk", "name": object["name"], "version": "1.0.0",
            "lifecycle": "active", "scope": {}, "dependencies": [],
            "provenance": {"source": "system"},
            "payload": {"entityVersion": "2.0", "objectType": object}})
    });
    norn_cell::codec::canonical_json(&stated.collect::<Vec<_>>())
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

    fn told(self, held: &BTreeMap<usize, Row>) -> Vec<String> {
        let owner = if self.inherited { FIRM } else { PARTY };
        let fields: Vec<_> = self.fields().into_iter().map(|at| FIELDS[at]).collect();
        let told = self.is_shared(held);
        told.then(|| format!("{owner} ({})", fields.join(", ")))
            .into_iter()
            .collect()
    }

    fn accepts(self, held: &BTreeMap<usize, Row>, rows: &BTreeMap<usize, Row>) -> bool {
        let mut after = held.clone();
        if !self.is_shared(held) {
            return rows.iter().all(|(id, row)| {
                after.insert(*id, row.clone());
                self.alike(&after, *id, row).len() <= 1
            });
        }
        after.extend(rows.clone());
        rows.iter().all(|(id, row)| {
            let now = self.alike(&after, *id, row).len();
            let stays = |old: &Row| {
                self.key(old) == self.key(row) && now <= self.alike(held, *id, old).len()
            };
            now <= 1 || held.get(id).is_some_and(stays)
        })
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
                .governed_objects_by_text_key(
                    self.world(*id),
                    SCOPE,
                    FIRM,
                    &asked.collect(),
                    (None, 256),
                )
                .expect("look up");
            let alike = self.alike(held, *id, row).into_iter();
            let wanted = Some(alike.map(named).collect::<Vec<_>>());
            let found = found.map(|rows| rows.into_iter().map(|row| row.id).collect::<Vec<_>>());
            assert_eq!(found, wanted, "{self:?} {row:?} {held:?}");
        }
    }
}

fn named(id: usize) -> String {
    if id == 0 {
        String::new()
    } else {
        format!("p{id}")
    }
}

fn firm(id: usize, row: &Row, as_fact: bool) -> (Option<FactWriteRow>, Option<FactChange>) {
    let values = FIELDS
        .iter()
        .zip(row)
        .map(|(field, text)| ((*field).to_owned(), RuntimeValue::from(text.as_str())));
    let (key, values) = (named(id), values.collect::<BTreeMap<_, _>>());
    if as_fact {
        let object_type = norn_ir::ObjectTypeName(FIRM.to_owned());
        return (
            None,
            Some(FactChange::Create {
                object_type,
                key,
                values,
            }),
        );
    }
    (Some(put_row(FIRM, key, values)), None)
}

fn put(
    store: &mut HostStore,
    at: u64,
    (world, as_facts): (&str, bool),
    rows: &BTreeMap<usize, Row>,
) -> Result<(), CellError> {
    let (writes, facts): (Vec<_>, Vec<_>) = rows
        .iter()
        .map(|(id, row)| firm(*id, row, as_facts))
        .unzip();
    let writes = writes.into_iter().flatten().collect();
    let mut batch = world_writes_batch(world, SCOPE, at, writes);
    batch.facts = facts.into_iter().flatten().collect();
    store.commit(&batch).map(|_saved| ())
}

fn drawn_rows(tc: &TestCase, apart: bool) -> BTreeMap<usize, Row> {
    let (id, other, two) = draw(tc, (0usize..5, 0usize..5, 0u8..2));
    let ids = [Some(id), (two == 1 && !apart).then_some(other)];
    let rows = ids.into_iter().flatten().map(|id| {
        let row = draw(tc, (0u8..3, 0u8..3, 0u8..3));
        (id, [row.0, row.1, row.2].map(|n| n.to_string()))
    });
    rows.collect()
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
    let (first, back, reopened) = (rule, draw(&tc, 0u8..2), draw(&tc, 0u8..2));
    let mut store = rule.open(&path);
    rule.install(&mut store, 1).expect("install");
    let mut held: BTreeMap<usize, Row> = BTreeMap::new();
    let steps = draw(&tc, 4usize..14);
    for (step, at) in (0..steps).zip((10_u64..).step_by(10)) {
        let later = at.saturating_add(1);
        if step < earlier {
            let mut next = Rule::of(draw(&tc, 0usize..32), apart);
            if back == 1 && step.saturating_add(1) == earlier {
                next = first;
            }
            let rows = drawn_rows(&tc, apart);
            let world = rule.world(rows.keys().next().copied().unwrap_or_default());
            with_earlier_keys(|| {
                if next.install(&mut store, at).is_ok() {
                    rule = next;
                }
                if put(&mut store, later, (world, false), &rows).is_ok() {
                    held.extend(rows);
                }
            });
            continue;
        }
        if step == earlier && reopened == 1 {
            drop(store);
            store = rule.open(&path);
        }
        if step == earlier {
            rule.finds(&store, &held);
        }
        let next = Rule::of(draw(&tc, 0usize..32), apart);
        let rows = drawn_rows(&tc, apart);
        let world = rule.world(rows.keys().next().copied().unwrap_or_default());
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
        let as_facts = draw(&tc, 0u8..2) == 1 && !rows.keys().any(|id| held.contains_key(id));
        let saved = put(&mut store, later, (world, as_facts), &rows);
        let allowed = rule.accepts(&held, &rows);
        assert_eq!(
            saved.is_ok(),
            allowed,
            "{rule:?} {held:?} {rows:?} {saved:?}"
        );
        if allowed {
            held.extend(rows);
        } else {
            assert!(matches!(saved, Err(CellError::UniqueConflict)), "{saved:?}");
        }
        rule.finds(&store, &held);
        let told = store
            .keys_still_shared(&model(&rule.types()))
            .expect("keys");
        assert_eq!(told, rule.told(&held), "{rule:?}");
        drop(store);
        store = rule.open(&path);
        rule.finds(&store, &held);
    }
    drop(store);
    if apart {
        return;
    }
    let (mut copy, told) = restored(&rule.types(), &path, dir.path());
    assert_eq!(told, rule.told(&held), "{rule:?}");
    rule.finds(&copy, &held);
    for (id, row) in &held {
        let saved = put(
            &mut copy,
            1_001,
            ("main", false),
            &BTreeMap::from([(id.saturating_add(90), row.clone())]),
        );
        assert_eq!(
            saved.is_ok(),
            rule.fields == 0,
            "{rule:?} {held:?} {saved:?}"
        );
    }
}

#[hegel::test(cases(16))]
fn a_lookup_pages_through_the_records_of_its_own_type(tc: TestCase) {
    let (firms, size, wide) = draw(&tc, (0usize..64, 1usize..4, 0usize..2));
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let below = |number: usize| format!("desk.Firm{number}");
    let [first, next] = [1, 2].map(|fields| {
        let kinds =
            (0..wide.saturating_mul(120)).map(|n| json!({"name": below(n), "extends": FIRM}));
        let types = Rule::of(fields, false).types().into_iter();
        types.chain(kinds).collect::<Vec<_>>()
    });
    let open = |types: &[Value]| {
        HostStore::open(&path, model(types), StoreOptions::default()).expect("open")
    };
    let mut store = open(&first);
    install_types(&mut store, &first, 1).expect("install");
    let is_firm = |id: &usize| firms >> id & 1 == 1;
    let rows = (0..6).map(|id| {
        let values = FIELDS.iter().map(|field| {
            let text = if *field == "one" {
                named(id)
            } else {
                "a".to_owned()
            };
            ((*field).to_owned(), RuntimeValue::from(text.as_str()))
        });
        let kind = match (is_firm(&id), wide) {
            (false, _) => PARTY.to_owned(),
            (true, 0) => FIRM.to_owned(),
            (true, _) => below(id),
        };
        put_row(kind, named(id), values.collect())
    });
    store
        .commit(&writes_batch(SCOPE, 2, rows.collect()))
        .expect("save");
    with_earlier_keys(|| install_types(&mut store, &next, 3)).expect("install");
    drop(store);
    let store = open(&next);
    let asked = BTreeMap::from([("two".to_owned(), "a".to_owned())]);
    let mut found: Vec<String> = Vec::new();
    loop {
        let after = found.last().map(String::as_str);
        let page = store
            .read()
            .governed_objects_by_text_key("main", SCOPE, FIRM, &asked, (after, size))
            .expect("look up")
            .expect("key");
        assert!(page.len() <= size);
        let ended = page.len() < size;
        found.extend(page.into_iter().map(|row| row.id));
        if ended {
            break;
        }
    }
    let wanted: Vec<_> = (0..6).filter(is_firm).map(named).collect();
    assert_eq!(found, wanted);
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

fn install_types(store: &mut HostStore, types: &[Value], at: u64) -> Result<(), CellError> {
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

fn widened(keyed: bool, inherited: bool, default: Option<&str>) -> [Value; 2] {
    let one = json!({"id": "one", "type": {"kind": "text"}});
    let mut two = json!({"id": "two", "type": {"kind": "text"}});
    if let Some(default) = default {
        two["default"] = json!(default);
    }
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
    let [before, after] = [false, true].map(|keyed| widened(keyed, inherited == 1, Some("x")));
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

#[hegel::test(cases(16))]
fn an_older_record_without_its_key_field_leaves_the_store_usable(tc: TestCase) {
    let (inherited, count) = draw(&tc, (0u8..2, 1usize..4));
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let [before, after] = [false, true].map(|keyed| widened(keyed, inherited == 1, None));
    let mut store = HostStore::open(&path, model(&before), StoreOptions::default()).expect("open");
    install_types(&mut store, &before, 1).expect("install");
    let rows = (0..count).map(|id| wide_firm(id, "a", None));
    store
        .commit(&writes_batch(SCOPE, 2, rows.collect()))
        .expect("save");
    with_earlier_install_checks(|| with_earlier_keys(|| install_types(&mut store, &after, 3)))
        .expect("install");
    drop(store);
    let mut store = HostStore::open(&path, model(&after), StoreOptions::default()).expect("open");
    let mut save = |at, id| {
        let row = wide_firm(id, "a", Some("x"));
        store
            .commit(&writes_batch(SCOPE, at, vec![row]))
            .map(|_saved| ())
    };
    save(4, 0).expect("save");
    let again = save(5, 9);
    assert!(matches!(again, Err(CellError::UniqueConflict)), "{again:?}");
}

#[hegel::test(cases(16))]
fn a_repeated_setup_follows_the_definitions_in_force(tc: TestCase) {
    let (fields, other) = draw(&tc, (1usize..8, 0usize..8));
    let keyed = Rule::of(fields.saturating_add(8), false);
    let between = Rule::of(other, false);
    let dir = tempfile::tempdir().expect("tmp");
    let path = dir.path().join("cell.sqlite");
    let set = artifacts(&keyed.types()).expect("artifacts");
    let input = install_input(set, format!("{:064x}", 1), json!({}), 1);
    let setup = || {
        let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine");
        HostStore::provision_definitions(engine, model(&keyed.types()), &input, SCOPE)
            .expect("setup")
    };
    let [old, new] = ["0", "1"].map(|text| [text; 3].map(str::to_owned));
    let one = |id: usize, row: &Row| BTreeMap::from([(id, row.clone())]);
    let mut store = setup();
    put(&mut store, 2, ("main", false), &one(0, &old)).expect("save");
    with_earlier_keys(|| {
        between.install(&mut store, 3).expect("install");
        put(&mut store, 4, ("main", false), &one(0, &new)).expect("save");
        keyed.install(&mut store, 5).expect("install");
    });
    drop(store);
    let mut store = setup();
    keyed.finds(&store, &one(0, &new));
    let taken = put(&mut store, 6, ("main", false), &one(1, &new));
    assert!(matches!(taken, Err(CellError::UniqueConflict)), "{taken:?}");
    put(&mut store, 7, ("main", false), &one(1, &old)).expect("save");
}
