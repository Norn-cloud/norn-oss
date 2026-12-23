use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine as _, SqlValue,
};
use norn_cell::test_door::{TestCommit as _, as_earlier_engine};
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, MAIN_WORLD, Model, StoreOptions};
use norn_ir::RuntimeValue;
use serde_json::{Map, Value, from_value, json};

use super::builders::{add_link, delete_row, install_input, put_row, writes_links_batch};
use crate::hegel_support::{TestCase, assert_hegel, draw};

type Outcome<T> = Result<T, Box<dyn std::error::Error>>;

const SCOPE: &str = "example/dev";
const PARENT: &str = "yard.Thing";
const CHILD: &str = "yard.Crate";
const TARGET: &str = "yard.Shelf";
const FIELDS: [&str; 5] = ["p0", "p1", "p2", "c0", "c1"];
const INHERITED: usize = 3;

const KINDS: [&str; 5] = ["text", "integer", "decimal", "boolean", "json-ext"];
const PLAIN_KINDS: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Field {
    kind: usize,
    required: bool,
    default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shelf {
    single: bool,
    one_crate: bool,
    note: Option<Field>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Yard {
    fields: [Option<Field>; 5],
    parent_key: bool,
    child_key: bool,
    shelf: Option<Shelf>,
}

fn flag(tc: &TestCase) -> bool {
    draw(tc, 0_usize..2) == 1
}

fn field(tc: &TestCase) -> Option<Field> {
    flag(tc).then(|| Field {
        kind: draw(tc, 0..KINDS.len()),
        required: flag(tc),
        default: draw(tc, 0_usize..4) == 0,
    })
}

fn yard(tc: &TestCase) -> Yard {
    Yard {
        fields: [field(tc), field(tc), field(tc), field(tc), field(tc)],
        parent_key: flag(tc),
        child_key: flag(tc),
        shelf: flag(tc).then(|| Shelf {
            single: flag(tc),
            one_crate: flag(tc),
            note: field(tc).map(|held| Field {
                default: false,
                ..held
            }),
        }),
    }
}

impl Field {
    fn declared(self, id: &str) -> Value {
        let mut declared = json!({"id": id, "type": {"kind": KINDS.get(self.kind)}});
        if self.kind == 2 {
            declared["type"]["scale"] = json!(2);
            declared["type"]["rounding"] = json!("half_even");
        }
        if !self.required {
            declared["constraints"] = json!({"nullable": true});
        }
        let default = match self.kind {
            0 => json!("v0"),
            1 => json!("0"),
            2 => json!("0.5"),
            3 => json!(false),
            _ => Value::Null,
        };
        if self.default && default != Value::Null {
            declared["default"] = default;
        }
        declared
    }

    fn value(self, seed: usize) -> Value {
        match self.kind {
            0 => json!(format!("v{seed}")),
            1 | 2 => json!(seed),
            3 => json!(seed == 0),
            _ => json!({"seed": seed}),
        }
    }
}

impl Yard {
    fn required(&self, at: usize) -> bool {
        self.fields.get(at).is_some_and(|field| {
            field.is_some_and(|field| field.required && field.kind < PLAIN_KINDS)
        })
    }

    fn changed(&self, tc: &TestCase) -> Self {
        let mut next = yard(tc);
        if flag(tc) {
            return next;
        }
        let fresh = std::mem::replace(&mut next, self.clone());
        match draw(tc, 0_usize..8) {
            5 => next.parent_key = !next.parent_key,
            6 => next.child_key = !next.child_key,
            7 => next.shelf = fresh.shelf,
            at => {
                for (field, value) in next.fields.iter_mut().zip(fresh.fields).skip(at).take(1) {
                    *field = value;
                }
            }
        }
        next
    }

    fn keyed(&self) -> bool {
        self.required(0) && (self.parent_key || (self.child_key && self.required(INHERITED)))
    }

    fn types(&self) -> [Value; 3] {
        let declared = |from: usize, to: usize| -> Vec<Value> {
            FIELDS
                .iter()
                .zip(&self.fields)
                .take(to)
                .skip(from)
                .filter_map(|(id, field)| Some(field.as_ref()?.declared(id)))
                .collect()
        };
        let key = |wanted: bool, name: &str, over: &[&str]| {
            if wanted {
                json!([{"name": name, "properties": over}])
            } else {
                json!([])
            }
        };
        let links = self.shelf.map_or_else(Vec::new, |shelf| {
            let end = |one: bool| if one { "one" } else { "many" };
            vec![json!({
                "id": "shelf", "target": TARGET,
                "cardinality": {"to": end(shelf.single), "from": end(shelf.one_crate)},
                "properties": shelf.note.map(|note| note.declared("note")).into_iter().collect::<Vec<_>>(),
            })]
        });
        [
            json!({
                "name": PARENT, "properties": declared(0, INHERITED),
                "identity": key(self.parent_key && self.required(0), "by_first", &["p0"]),
            }),
            json!({
                "name": CHILD, "extends": PARENT, "properties": declared(INHERITED, FIELDS.len()),
                "links": links,
                "identity": key(
                    self.child_key && self.required(0) && self.required(INHERITED),
                    "by_both", &["p0", "c0"],
                ),
            }),
            json!({"name": TARGET, "properties": [{"id": "title", "type": {"kind": "text"}}]}),
        ]
    }

    fn definitions(&self, at: u64) -> Outcome<(Model, InstalledDefinitionInput)> {
        let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
        let mut set = Vec::new();
        for def in self.types() {
            let name = def["name"].as_str().unwrap_or_default().to_owned();
            defs.push(from_value(def.clone())?);
            set.push(json!({
                "irVersion": "0.1", "artifactId": format!("{name}.entity"), "kind": "entity",
                "namespace": "yard", "name": name, "version": "1.0.0", "lifecycle": "draft",
                "scope": {}, "dependencies": [], "provenance": {"source": "system"},
                "payload": {"entityVersion": "2.0", "objectType": def},
            }));
        }
        let model = Model::from_definitions(&defs, &[])?;
        let canonical = String::from_utf8(RuntimeValue::from_json(json!(set))?.canonical_json()?)?;
        let input = install_input(canonical, format!("{at:064x}"), json!({}), at);
        Ok((model, input))
    }

    fn record(&self, tc: &TestCase) -> Map<String, Value> {
        FIELDS
            .iter()
            .zip(&self.fields)
            .filter_map(|(id, field)| {
                let field = (*field)?;
                (field.required || flag(tc))
                    .then(|| ((*id).to_owned(), field.value(draw(tc, 0_usize..3))))
            })
            .collect()
    }

    fn retypes(&self, next: &Self) -> bool {
        let changed = |before: Option<Field>, after: Option<Field>| matches!((before, after), (Some(a), Some(b)) if a.kind != b.kind);
        self.fields
            .iter()
            .zip(&next.fields)
            .any(|(before, after)| changed(*before, *after))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Shape {
    columns: BTreeMap<String, (String, bool, i64, Option<String>)>,
    references: BTreeSet<Vec<String>>,
    indexes: BTreeMap<String, String>,
    filled: bool,
}

fn text(value: &SqlValue) -> String {
    match value {
        SqlValue::Null => String::new(),
        SqlValue::Integer(number) => number.to_string(),
        SqlValue::Real(number) => number.to_string(),
        SqlValue::Text(text) => text.clone(),
        SqlValue::Blob(bytes) => format!("{bytes:?}"),
    }
}

fn shapes(path: &Path) -> Outcome<BTreeMap<String, Shape>> {
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let ask = |sql: &str, table: &str| engine.query(sql, &[SqlValue::Text(table.to_owned())]);
    let mut shapes = BTreeMap::new();
    let tables = engine.query(
        "SELECT name FROM sqlite_schema WHERE type = 'table' AND (name GLOB 'o:yard.*' OR name GLOB 'l:yard.*')",
        &[],
    )?;
    for table in tables.iter().flatten().map(text) {
        let columns = ask(
            "SELECT name, type, \"notnull\", pk, dflt_value FROM pragma_table_info(?1)",
            &table,
        )?;
        let columns = columns.iter().filter_map(|row| match row.as_slice() {
            [
                name,
                kind,
                SqlValue::Integer(required),
                SqlValue::Integer(key),
                default,
            ] => Some((
                text(name),
                (
                    text(kind),
                    *required != 0,
                    *key,
                    (*default != SqlValue::Null).then(|| text(default)),
                ),
            )),
            _ => None,
        });
        let references = ask(
            "SELECT \"table\", \"from\", \"to\", on_delete FROM pragma_foreign_key_list(?1)",
            &table,
        )?;
        let indexes = ask(
            "SELECT name, sql FROM sqlite_schema WHERE type = 'index' AND tbl_name = ?1 AND sql IS NOT NULL",
            &table,
        )?;
        let quoted = format!("SELECT 1 FROM \"{table}\" LIMIT 1");
        let shape = Shape {
            columns: columns.collect(),
            references: references
                .iter()
                .map(|row| row.iter().map(text).collect())
                .collect(),
            indexes: indexes
                .iter()
                .filter_map(|row| Some((text(row.first()?), text(row.get(1)?))))
                .collect(),
            filled: !engine.query(&quoted, &[])?.is_empty(),
        };
        shapes.insert(table, shape);
    }
    Ok(shapes)
}

fn assert_follows(path: &Path, yard: &Yard, strict: bool) -> Outcome<()> {
    let dir = tempfile::tempdir()?;
    let fresh = dir.path().join("fresh.db");
    let (model, _) = yard.definitions(1)?;
    drop(HostStore::open(&fresh, model, StoreOptions::default())?);
    let (held, wanted) = (shapes(path)?, shapes(&fresh)?);
    assert_eq!(
        held.keys().collect::<Vec<_>>(),
        wanted.keys().collect::<Vec<_>>()
    );
    for (name, wanted) in &wanted {
        let held = held.get(name).ok_or("the same tables")?;
        if strict {
            assert_eq!(held.indexes, wanted.indexes, "{name}");
        } else {
            let unique = |shape: &Shape| -> BTreeSet<(String, String)> {
                let rules = shape.indexes.clone().into_iter();
                rules
                    .filter(|(_, sql)| sql.starts_with("CREATE UNIQUE "))
                    .collect()
            };
            assert!(unique(held).is_subset(&unique(wanted)), "{name}");
            assert!(held.filled || held.indexes == wanted.indexes, "{name}");
        }
        assert_eq!(held.references, wanted.references, "{name}");
        for (column, (kind, required, key, default)) in &wanted.columns {
            let (held_kind, held_required, held_key, held_default) =
                held.columns.get(column).ok_or("the same columns")?;
            assert_eq!((held_kind, held_key), (kind, key), "{name} {column}");
            assert!(*required || !held_required, "{name} {column} is too strict");
            if !held.filled {
                assert_eq!((held_required, held_default), (required, default));
            }
        }
        let extra = held
            .columns
            .iter()
            .find(|(column, _)| !wanted.columns.contains_key(*column));
        assert!(
            extra.is_none_or(|(_, (_, required, ..))| !strict && !required),
            "{name} keeps {extra:?}"
        );
    }
    Ok(())
}

fn is_plain(error: &CellError) -> bool {
    !matches!(
        error,
        CellError::Sqlite(_) | CellError::Engine(_) | CellError::TableRuleRefused { .. }
    )
}

struct Life {
    store: HostStore,
    yard: Yard,
    at: u64,
    version: u64,
    live: BTreeSet<String>,
    taken: BTreeSet<String>,
}

impl Life {
    fn begin(path: &Path, yard: Yard) -> Outcome<Self> {
        let (model, input) = yard.definitions(1)?;
        let mut store = HostStore::open(path, model.clone(), StoreOptions::default())?;
        store.install_definitions(model, input, Some(0), SCOPE)?;
        Ok(Self {
            store,
            yard,
            at: 1,
            version: 1,
            live: BTreeSet::new(),
            taken: BTreeSet::new(),
        })
    }

    fn save(&mut self, tc: &TestCase) -> Outcome<()> {
        self.at = self.at.saturating_add(1);
        let id = format!("crate-{}", self.at);
        let shelf = format!("shelf-{}", draw(tc, 0_usize..2));
        let values = from_value(Value::Object(self.yard.record(tc)))?;
        let mut writes = vec![put_row(CHILD, id.as_str(), values)];
        let mut links = Vec::new();
        if let Some(declared) = self.yard.shelf
            && flag(tc)
        {
            if self.live.insert(shelf.clone()) {
                writes.push(put_row(
                    TARGET,
                    shelf.as_str(),
                    from_value(json!({"title": "x"}))?,
                ));
            }
            let mut link = add_link(CHILD, "shelf", id.as_str(), shelf.as_str());
            if let norn_cell::LinkChange::Add { values, .. } = &mut link
                && let Some(note) = declared.note
                && (note.required || flag(tc))
            {
                values.insert("note".to_owned(), RuntimeValue::from_json(note.value(1))?);
            }
            links.push(link);
        }
        let free = !self.yard.keyed() && links.is_empty();
        let linked = !links.is_empty();
        let whole = !linked || writes.len() > 1;
        let full = linked
            && self.taken.contains(&shelf)
            && self.yard.shelf.is_some_and(|shelf| shelf.one_crate);
        let batch = writes_links_batch(SCOPE, self.at, writes, links);
        let mut fork = self.store.fork("trial", &self.store.verified_head()?)?;
        let mut tried = batch.clone();
        "trial".clone_into(&mut tried.world);
        let forked = fork.commit(&tried);
        match self.store.commit(&batch) {
            Ok(_) => {
                assert!(
                    forked.is_ok() || !whole,
                    "{:?} in a fork: {forked:?}",
                    self.yard
                );
                self.live.insert(id);
                assert!(!full, "{:?} takes a full shelf", self.yard);
                if linked {
                    self.taken.insert(shelf);
                }
            }
            Err(error) => {
                self.live.remove(&shelf);
                let taken = full
                    && error
                        .to_string()
                        .contains("UNIQUE constraint failed: l:yard.Crate.shelf._world, l:yard.Crate.shelf._target");
                assert!(
                    (is_plain(&error) || taken) && !free,
                    "{:?}: {error:?}",
                    self.yard
                );
                if self.exists(&shelf)? {
                    self.live.insert(shelf);
                }
            }
        }
        Ok(())
    }

    fn exists(&self, id: &str) -> Outcome<bool> {
        Ok(self.store.read().object(MAIN_WORLD, TARGET, id)?.is_some())
    }

    fn empty(&mut self) -> Outcome<()> {
        self.at = self.at.saturating_add(1);
        self.taken.clear();
        let writes = std::mem::take(&mut self.live)
            .iter()
            .map(|id| {
                let kind = if id.starts_with("crate") {
                    CHILD
                } else {
                    TARGET
                };
                delete_row(kind, id.as_str())
            })
            .collect::<Vec<_>>();
        if !writes.is_empty() {
            self.store
                .commit(&writes_links_batch(SCOPE, self.at, writes, Vec::new()))?;
        }
        Ok(())
    }

    fn publish(&mut self, next: Yard) -> Outcome<()> {
        self.at = self.at.saturating_add(1);
        let (model, input) = next.definitions(self.at)?;
        match self
            .store
            .install_definitions(model, input, Some(self.version), SCOPE)
        {
            Ok(installed) => {
                self.version = installed.version;
                self.yard = next;
            }
            Err(error) => {
                assert!(is_plain(&error), "{:?} to {next:?}: {error:?}", self.yard);
                assert!(
                    !self.live.is_empty() || self.yard.retypes(&next),
                    "{:?} to {next:?} without records: {error:?}",
                    self.yard
                );
            }
        }
        Ok(())
    }
}

#[test]
fn after_any_accepted_changes_the_tables_equal_ones_built_from_the_final_definitions() {
    assert_hegel(96, |tc| {
        let run = || -> Outcome<()> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("yard.db");
            let mut life = Life::begin(&path, yard(&tc))?;
            for _ in 0..draw(&tc, 1_usize..8) {
                match draw(&tc, 0_usize..6) {
                    0..=2 => life.publish(life.yard.changed(&tc))?,
                    3 | 4 => life.save(&tc)?,
                    _ => life.empty()?,
                }
                life.save(&tc)?;
                assert_follows(&path, &life.yard, true)?;
            }
            Ok(())
        };
        let ended = run();
        assert!(ended.is_ok(), "{ended:?}");
    });
}

fn layout(path: &Path) -> Outcome<Vec<Vec<SqlValue>>> {
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    Ok(engine.query("PRAGMA schema_version", &[])?)
}

fn age(tc: &TestCase, path: &Path) -> Outcome<(Yard, u64, u64, BTreeSet<String>)> {
    as_earlier_engine(|| {
        let mut life = Life::begin(path, yard(tc))?;
        for _ in 0..draw(tc, 1_usize..5) {
            let next = life.yard.changed(tc);
            life.at = life.at.saturating_add(1);
            let (model, input) = next.definitions(life.at)?;
            let installed = life
                .store
                .install_definitions(model, input, Some(life.version), SCOPE);
            if let Ok(installed) = installed {
                life.version = installed.version;
                life.yard = next;
            }
            life.at = life.at.saturating_add(1);
            let id = format!("crate-{}", life.at);
            let values = from_value(Value::Object(life.yard.record(tc)))?;
            let batch = writes_links_batch(
                SCOPE,
                life.at,
                vec![put_row(CHILD, id.as_str(), values)],
                Vec::new(),
            );
            if life.store.commit(&batch).is_ok() {
                life.live.insert(id);
            }
        }
        Ok((life.yard, life.version, life.at, life.live))
    })
}

#[test]
fn opening_a_store_of_an_earlier_engine_repairs_its_tables_once_and_loses_nothing() {
    assert_hegel(96, |tc| {
        let run = || -> Outcome<()> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("yard.db");
            let (yard, version, at, live) = age(&tc, &path)?;
            let (model, _) = yard.definitions(at)?;
            let options = StoreOptions::default;
            let records = |store: &HostStore| {
                store
                    .read()
                    .list_after(MAIN_WORLD, CHILD, None, 100)
                    .map(|listed| {
                        listed
                            .into_iter()
                            .map(|record| (record.id, record.version, record.values))
                            .collect::<Vec<_>>()
                    })
            };
            let before =
                as_earlier_engine(|| records(&HostStore::open(&path, model.clone(), options())?))?;
            assert_eq!(before.len(), live.len());

            let switch = FaultSwitch::default();
            switch.arm(EngineFault {
                kind: EngineFaultKind::Io,
                transaction: draw(&tc, 0_u32..2),
                at_statement: draw(&tc, 0_u32..120),
            });
            let faulty = FaultEngine::new(NativeEngine::open(&path, options())?, switch);
            if let Ok(opened) = HostStore::from_engine(faulty, model.clone()) {
                let listed = opened.read().list_after(MAIN_WORLD, CHILD, None, 100)?;
                assert_eq!(listed.len(), before.len());
            }

            let mut store = HostStore::open(&path, model.clone(), options())?;
            assert_eq!(records(&store)?, before);
            drop(store);
            assert_follows(&path, &yard, false)?;
            let repaired = layout(&path)?;
            store = HostStore::open(&path, model.clone(), options())?;
            assert_eq!(layout(&path)?, repaired);
            let mut life = Life {
                store,
                yard,
                at,
                version,
                live,
                taken: BTreeSet::new(),
            };
            life.save(&tc)?;
            let after = records(&life.store)?;
            drop(life);
            let earlier =
                as_earlier_engine(|| records(&HostStore::open(&path, model.clone(), options())?))?;
            assert_eq!(earlier, after);
            Ok(())
        };
        let ended = run();
        assert!(ended.is_ok(), "{ended:?}");
    });
}

#[test]
fn a_publish_cut_at_any_statement_leaves_the_tables_as_they_were() {
    assert_hegel(24, |tc| {
        let run = || -> Outcome<()> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("yard.db");
            let mut life = Life::begin(&path, yard(&tc))?;
            for _ in 0..draw(&tc, 0_usize..4) {
                life.save(&tc)?;
            }
            let (from, version, at) = (life.yard.clone(), life.version, life.at.saturating_add(1));
            drop(life);
            let next = from.changed(&tc);
            let before = shapes(&path)?;
            for reach in (0_u32..12).map(|power| 1_u32 << power) {
                let at_statement = draw(&tc, reach.saturating_sub(1)..reach.saturating_mul(2));
                let switch = FaultSwitch::default();
                let engine = NativeEngine::open(&path, StoreOptions::default())?;
                let faulty = FaultEngine::new(engine, switch.clone());
                let mut store = HostStore::from_engine(faulty, from.definitions(1)?.0)?;
                switch.arm(EngineFault {
                    kind: EngineFaultKind::Io,
                    transaction: 0,
                    at_statement,
                });
                let (model, input) = next.definitions(at)?;
                let said = store.install_definitions(model, input, Some(version), SCOPE);
                assert!(said.is_err());
                drop(store);
                assert_eq!(shapes(&path)?, before);
                if !switch.disarm() {
                    return Ok(());
                }
            }
            let mut store =
                HostStore::open(&path, from.definitions(1)?.0, StoreOptions::default())?;
            let (model, input) = next.definitions(at)?;
            store.install_definitions(model, input, Some(version), SCOPE)?;
            drop(store);
            assert_follows(&path, &next, true)
        };
        let ended = run();
        assert!(ended.is_ok(), "{ended:?}");
    });
}
