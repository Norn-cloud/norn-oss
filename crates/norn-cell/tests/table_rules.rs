use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_cell::engine::{NativeEngine, SqlEngine as _, SqlValue};
use norn_cell::test_door::TestCommit as _;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Field {
    number: bool,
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
        number: flag(tc),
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
        let kind = if self.number { "integer" } else { "text" };
        let mut declared = json!({"id": id, "type": {"kind": kind}});
        if !self.required {
            declared["constraints"] = json!({"nullable": true});
        }
        if self.default {
            declared["default"] = json!(if self.number { "0" } else { "v0" });
        }
        declared
    }

    fn value(self, seed: usize) -> Value {
        if self.number {
            json!(seed)
        } else {
            json!(format!("v{seed}"))
        }
    }
}

impl Yard {
    fn required(&self, at: usize) -> bool {
        self.fields
            .get(at)
            .is_some_and(|field| field.is_some_and(|field| field.required))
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
        let changed = |before: Option<Field>, after: Option<Field>| matches!((before, after), (Some(a), Some(b)) if a.number != b.number);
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
        assert_eq!(held.indexes, wanted.indexes, "{name}");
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
        let one_crate = self.yard.shelf.is_some_and(|shelf| shelf.one_crate) && !links.is_empty();
        let batch = writes_links_batch(SCOPE, self.at, writes, links);
        match self.store.commit(&batch) {
            Ok(_) => {
                self.live.insert(id);
            }
            Err(error) => {
                self.live.remove(&shelf);
                let taken = one_crate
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
                    0..=2 => life.publish(yard(&tc))?,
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

fn statements(path: &Path) -> Outcome<BTreeMap<String, Vec<String>>> {
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let mut tables = BTreeMap::<String, Vec<String>>::new();
    for row in engine.query(
        "SELECT tbl_name, sql FROM sqlite_schema WHERE sql IS NOT NULL \
         AND (tbl_name GLOB 'o:yard.*' OR tbl_name GLOB 'l:yard.*') ORDER BY type = 'table' DESC",
        &[],
    )? {
        if let [table, sql] = row.as_slice() {
            tables.entry(text(table)).or_default().push(text(sql));
        }
    }
    Ok(tables)
}

type Rows = Vec<Vec<SqlValue>>;

fn stored_rows(path: &Path, table: &str) -> Outcome<Rows> {
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    Ok(engine.query(&format!("SELECT * FROM \"{table}\""), &[])?)
}

fn leave_tables_of(
    path: &Path,
    earlier: &BTreeMap<String, (Vec<String>, Rows)>,
) -> Outcome<BTreeSet<String>> {
    let now = statements(path)?;
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let mut left = BTreeSet::new();
    for (table, (held, rows)) in earlier {
        if let Some(indexes) = now.get(table) {
            if indexes.first() == held.first() {
                continue;
            }
            engine.execute_batch(&format!("DROP TABLE \"{table}\""))?;
            for sql in held.iter().take(1).chain(indexes.iter().skip(1)) {
                engine.execute_batch(sql)?;
            }
        } else {
            for sql in held {
                engine.execute_batch(sql)?;
            }
            for row in rows {
                let marks = vec!["?"; row.len()].join(", ");
                engine.execute(&format!("INSERT INTO \"{table}\" VALUES ({marks})"), row)?;
            }
            left.insert(table.clone());
        }
    }
    Ok(left)
}

impl Yard {
    fn with_plain_keys(mut self, tc: &TestCase) -> Self {
        for at in [0, INHERITED] {
            if let Some(field) = self.fields.get_mut(at) {
                *field = Some(Field {
                    number: flag(tc),
                    required: true,
                    default: false,
                });
            }
        }
        self
    }

    fn without_some(&self, tc: &TestCase, filled: bool) -> Self {
        let mut less = self.clone();
        for field in &mut less.fields {
            if !filled && field.is_some_and(|field| !field.required) && flag(tc) {
                *field = None;
            }
        }
        less.parent_key &= flag(tc);
        less.child_key &= flag(tc);
        less
    }

    fn fits(&self, records: &[BTreeMap<String, RuntimeValue>]) -> bool {
        let distinct = |over: &[&str]| {
            let keys: BTreeSet<Vec<String>> = records
                .iter()
                .map(|values| {
                    over.iter()
                        .map(|id| format!("{:?}", values.get(*id)))
                        .collect()
                })
                .collect();
            keys.len() == records.len()
        };
        (!self.parent_key || distinct(&["p0"])) && (!self.child_key || distinct(&["p0", "c0"]))
    }
}

fn records(store: &HostStore) -> Outcome<Vec<BTreeMap<String, RuntimeValue>>> {
    let listed = store.read().list_after(MAIN_WORLD, CHILD, None, 100)?;
    Ok(listed.into_iter().map(|record| record.values).collect())
}

#[test]
fn tables_left_from_earlier_definitions_never_stand_for_what_a_publish_adds() {
    assert_hegel(4096, |tc| {
        let run = || -> Outcome<()> {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("yard.db");
            let full = yard(&tc).with_plain_keys(&tc);
            let mut life = Life::begin(&path, full.clone())?;
            for _ in 0..draw(&tc, 0_usize..3) {
                life.save(&tc)?;
            }
            let less = full.without_some(&tc, !life.live.is_empty());
            let mut earlier = BTreeMap::new();
            for (table, held) in statements(&path)? {
                let rows = stored_rows(&path, &table)?;
                earlier.insert(table, (held, rows));
            }
            life.publish(less.clone())?;
            assert_eq!(life.yard, less);
            let Life {
                store,
                version,
                at,
                live,
                ..
            } = life;
            drop(store);
            let left = leave_tables_of(&path, &earlier)?;
            let mut life = Life {
                store: HostStore::open(&path, less.definitions(2)?.0, StoreOptions::default())?,
                yard: less.clone(),
                at,
                version,
                live,
            };
            for _ in 0..draw(&tc, 0_usize..5) {
                life.save(&tc)?;
            }
            let before = records(&life.store)?;
            let fits = full.fits(&before) || less == full;
            let (model, input) = full.definitions(life.at.saturating_add(1))?;
            let checked =
                life.store
                    .check_definitions_in_scope(&model, &input, Some(version), SCOPE);
            assert_eq!(checked.is_ok(), fits, "{less:?} to {full:?}: {checked:?}");
            life.publish(full.clone())?;
            assert_eq!(life.yard == full, fits, "{less:?} to {full:?}");
            if life.yard != full {
                return Ok(());
            }
            for values in records(&life.store)? {
                for ((id, field), kept) in FIELDS.iter().zip(&full.fields).zip(&less.fields) {
                    if let (Some(field), None) = (field, kept) {
                        let wanted = if field.default {
                            RuntimeValue::from_json(field.value(0))?
                        } else {
                            RuntimeValue::Null
                        };
                        assert_eq!(
                            values.get(*id).unwrap_or(&RuntimeValue::Null),
                            &wanted,
                            "{id} in {full:?}"
                        );
                    }
                }
            }
            drop(life);
            for table in &left {
                assert_eq!(stored_rows(&path, table)?.len(), before.len(), "{table}");
            }
            assert_follows(&path, &full, true)
        };
        let ended = run();
        assert!(ended.is_ok(), "{ended:?}");
    });
}
