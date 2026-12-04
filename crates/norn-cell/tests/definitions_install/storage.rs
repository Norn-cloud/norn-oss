use super::*;

type BeforeTransaction = Box<dyn FnOnce() -> Result<(), CellError>>;

#[test]
fn failed_migration_rolls_back_new_table_pointer_receipt_and_ddl() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("cell.sqlite");
    let original = model(false);
    let candidate = model_from_json(vec![
        item_type(vec![json!({"id":"name", "type":{"kind":"integer"}})]),
        json!({"name":"defs.Added"}),
    ]);
    let added_table = candidate
        .schema()
        .object_table("defs.Added")
        .expect("new type table")
        .table
        .clone();
    let mut store = CellStore::from_engine(
        NativeEngine::open(&path, StoreOptions::default()).expect("engine opens"),
        original.clone(),
    )
    .expect("store opens");
    store.inst(&original, "v1", 1, Some(0));

    assert_mig_refused(store.try_inst(&candidate, "v2", 2, Some(1)));
    assert_eq!(store.defs(None).map(|set| set.version), Some(1));
    assert_eq!(store.ledger_ok().commits, 1);
    let observer = NativeEngine::open(&path, StoreOptions::default()).expect("observer opens");
    let table_exists = observer
        .query_optional(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
            &[SqlValue::from(added_table)],
            |row| row.get::<i64>(0),
        )
        .expect("query schema")
        .is_some();
    assert!(
        !table_exists,
        "the failed install rolled back its new table"
    );
}

#[test]
fn tampered_definition_history_fails_closed_on_reopen() {
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("cell.sqlite");
    let original = model(false);
    let mut store = CellStore::from_engine(
        NativeEngine::open(&path, StoreOptions::default()).expect("engine opens"),
        original.clone(),
    )
    .expect("store opens");
    store.inst(&original, "v1", 1, Some(0));
    drop(store);

    let tamper = NativeEngine::open(&path, StoreOptions::default()).expect("tamper engine opens");
    tamper
        .definition_writes(|| {
            tamper.execute(
                "UPDATE \"_norn_definition_version\" SET \"canonical_set\" = ?1 WHERE \"version\" = 1",
                &[SqlValue::from("[]")],
            )
        })
        .expect("tamper retained artifact bytes");
    drop(tamper);

    assert!(matches!(
        CellStore::from_engine(
            NativeEngine::open(&path, StoreOptions::default()).expect("reopen engine"),
            original,
        ),
        Err(CellError::LedgerCorrupt { .. })
    ));
}
#[derive(Clone, Default)]
pub(super) struct WriteCounter {
    pub(super) before_transaction: std::rc::Rc<std::cell::RefCell<Option<BeforeTransaction>>>,
    after_active_read: std::rc::Rc<std::cell::RefCell<Option<BeforeTransaction>>>,
    attempts: std::rc::Rc<std::cell::Cell<usize>>,
    forbid: std::rc::Rc<std::cell::Cell<bool>>,
    outgoing_reads: std::rc::Rc<std::cell::Cell<usize>>,
    pub(super) evidence_reads: std::rc::Rc<std::cell::Cell<usize>>,
    pub(super) revision_bumps: std::rc::Rc<std::cell::Cell<usize>>,
    revision_epoch: std::rc::Rc<std::cell::Cell<u64>>,
}

pub(super) struct CountedEngine {
    pub(super) inner: NativeEngine,
    pub(super) counter: WriteCounter,
}

impl CountedEngine {
    fn record_write(&self) {
        self.counter
            .attempts
            .set(self.counter.attempts.get().saturating_add(1));
        assert!(
            !self.counter.forbid.get(),
            "check attempted a SQL write or transaction"
        );
    }
}

impl SqlEngine for CountedEngine {
    delegate_sql_engine!(inner => read_isolation, definition_writes);

    fn read_cache_revision(&self) -> Result<Option<(u64, u64)>, CellError> {
        let Some((writes, remote)) = self.inner.read_cache_revision()? else {
            return Ok(None);
        };
        if self.counter.revision_bumps.get() > 0 {
            self.counter
                .revision_bumps
                .set(self.counter.revision_bumps.get().saturating_sub(1));
            let epoch = self
                .counter
                .revision_epoch
                .get()
                .checked_add(1)
                .ok_or(CellError::OutOfRange("test revision"))?;
            self.counter.revision_epoch.set(epoch);
        }
        let remote = remote
            .checked_add(self.counter.revision_epoch.get())
            .ok_or(CellError::OutOfRange("test revision"))?;
        Ok(Some((writes, remote)))
    }

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.record_write();
        self.inner.execute(sql, params)
    }

    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let is_evidence_scan = sql.contains("observation_id LIKE 'mapping-conflict:%'")
            || sql.contains("observation_id LIKE 'mapping-identity:%'")
            || (sql.contains("observation_id COLLATE NOCASE >=")
                && matches!(
                    params.first(),
                    Some(SqlValue::Text(prefix))
                        if prefix == "mapping-conflict:" || prefix == "mapping-identity:"
                ));
        if is_evidence_scan {
            self.counter
                .evidence_reads
                .set(self.counter.evidence_reads.get().saturating_add(1));
        }

        if sql.starts_with("SELECT \"_target\" FROM ") {
            assert!(sql.ends_with("LIMIT ?3"), "unbounded outgoing query: {sql}");
            assert!(matches!(params.last(), Some(SqlValue::Integer(limit)) if *limit <= 1001));
            self.counter
                .outgoing_reads
                .set(self.counter.outgoing_reads.get().saturating_add(1));
            let rows = self.inner.query(sql, params)?;
            assert!(
                rows.len() <= 1001,
                "outgoing read exceeded the sentinel limit"
            );
            return Ok(rows);
        }
        let rows = self.inner.query(sql, params)?;
        if sql.contains("\"_norn_definition_active\"") {
            let hook = self.counter.after_active_read.borrow_mut().take();
            if let Some(install) = hook {
                install()?;
            }
        }
        Ok(rows)
    }

    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.record_write();
        self.inner.execute_batch(sql)
    }

    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        self.record_write();
        if let Some(hook) = self.counter.before_transaction.borrow_mut().take() {
            hook().map_err(X::from)?;
        }
        self.inner.transaction(f)
    }
}

type QueryPlan = (String, Vec<String>);

#[derive(Clone, Default)]
struct GroupedQueryPlan(std::rc::Rc<std::cell::RefCell<Option<QueryPlan>>>);

struct ExplainEngine {
    inner: NativeEngine,
    grouped_query: GroupedQueryPlan,
}

impl SqlEngine for ExplainEngine {
    delegate_sql_engine!(inner => read_isolation, definition_writes, execute, execute_batch, transaction);

    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        if sql.contains(" GROUP BY ") {
            let plan = self
                .inner
                .query(&format!("EXPLAIN QUERY PLAN {sql}"), params)?
                .into_iter()
                .map(|values| norn_cell::engine::SqlRow(values).get::<String>(3))
                .collect::<Result<Vec<_>, _>>()?;
            *self.grouped_query.0.borrow_mut() = Some((sql.to_owned(), plan));
        }
        self.inner.query(sql, params)
    }
}
#[test]
fn added_identity_index_uses_a_rowid_bounded_query_without_sorting_before_limit() {
    let original = model_from_json(vec![
        json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"rowid", "type":{"kind":"text"}, "constraints":{"nullable":true}}] }),
    ]);
    let candidate = model_from_json(vec![
        json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"rowid", "type":{"kind":"text"}, "constraints":{"nullable":true}}], "identity":[{"name":"by_name", "properties":["name"]}] }),
    ]);
    let grouped_query = GroupedQueryPlan::default();
    let engine = ExplainEngine {
        inner: NativeEngine::open_in_memory().expect("engine opens"),
        grouped_query: grouped_query.clone(),
    };
    let mut store = CellStore::from_engine(engine, original.clone()).expect("store opens");
    store.inst(&original, "identity-plan-v1", 1, Some(0));

    store
        .check_definitions_in_scope(
            &candidate,
            &install_input("identity-plan-v2", 3, &candidate),
            Some(1),
            "org_demo/dev",
        )
        .expect("empty identity scan passes");
    let (sql, plan) = grouped_query
        .0
        .borrow()
        .clone()
        .expect("identity grouping query was captured");
    assert!(
        sql.contains("SELECT \"rowid\" AS _migration_rowid")
            && sql.contains("ORDER BY \"rowid\" LIMIT ?1"),
        "a `rowid` property column (`p:rowid`) must not shadow the hidden rowid: {sql}"
    );
    assert!(
        !plan
            .iter()
            .any(|detail| detail.contains("USE TEMP B-TREE FOR ORDER BY")),
        "bounded identity query sorted before its limit: {plan:?}"
    );
}
#[test]
fn hierarchy_sql_host_bounds_outgoing_reads_before_materializing_high_fan_in() {
    use norn_kernel::{
        CellCommit, CellHost, Command, FactKey, FactVersion, LinkKey, LinkMutation, LinkWrite,
    };
    let model = hierarchy_model(true);
    let counter = WriteCounter::default();
    let engine = CountedEngine {
        inner: NativeEngine::open_in_memory().expect("engine"),
        counter: counter.clone(),
    };
    let mut store = CellStore::from_engine(engine, model).expect("store");
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: "org_demo/dev".to_owned(),
            logical_time: 1,
            writes: (0..1100)
                .map(|i| put_type("defs.TreeNode", &format!("child-{i}"), "Child", None))
                .chain([
                    put_type("defs.TreeNode", "ancestor", "Ancestor", None),
                    put_type("defs.TreeNode", "middle", "Middle", None),
                    put_type("defs.TreeNode", "leaf", "Leaf", None),
                ])
                .collect(),
            links: (0..1100)
                .map(|i| hierarchy_link(&format!("child-{i}"), "ancestor"))
                .chain([hierarchy_link("middle", "ancestor")])
                .collect(),
            ..CommitBatch::default()
        })
        .expect("fan-in seed");
    let mut cell: norn_cell::SqliteCell<String, String, String, _> =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |command: &Command<String>| {
            command.payload.clone()
        })
        .expect("host");
    cell.commit(CellCommit {
        links: vec![LinkWrite {
            key: LinkKey::new(
                FactKey::new("defs.TreeNode", "leaf"),
                "parent",
                FactKey::new("defs.TreeNode", "middle"),
            ),
            expected: FactVersion::ABSENT,
            mutation: LinkMutation::Add {
                values: BTreeMap::new(),
            },
        }],
        ..CellCommit::empty()
    })
    .expect("bounded outgoing traversal ignores incoming fan-in");
    assert_eq!(
        counter.outgoing_reads.get(),
        3,
        "only leaf to:one check and middle/ancestor acyclicity adjacency were read"
    );
}

#[test]
fn required_to_many_scalar_updates_use_bounded_presence_above_the_adjacency_limit() {
    use norn_kernel::{CellCommit, CellHost, Command, FactKey, FactMutation, FactWrite};
    let model = model_from_json(vec![
        json!({"name":"defs.Item", "properties":[{"id":"name","type":{"kind":"text"}}], "links":[{"id":"owners","target":"defs.Owner","cardinality":{"to":"many","from":"many","required":true}}]}),
        json!({"name":"defs.Owner"}),
    ]);
    let counter = WriteCounter::default();
    let engine = CountedEngine {
        inner: NativeEngine::open_in_memory().expect("engine"),
        counter: counter.clone(),
    };
    let mut store = CellStore::from_engine(engine, model).expect("store");
    store
        .commit(&CommitBatch {
            world: MAIN_WORLD.to_owned(),
            scope: "org_demo/dev".to_owned(),
            logical_time: 1,
            writes: std::iter::once(put_type("defs.Item", "item", "Item", None))
                .chain(
                    (0..1002)
                        .map(|i| put_row("defs.Owner", format!("owner-{i:04}"), BTreeMap::new())),
                )
                .collect(),
            links: (0..1001)
                .map(|i| add_link("defs.Item", "owners", "item", format!("owner-{i:04}")))
                .collect(),
            ..CommitBatch::default()
        })
        .expect("valid many-owner seed");
    let mut cell: norn_cell::SqliteCell<String, String, String, _> =
        norn_cell::SqliteCell::new(store, "org_demo/dev", |command: &Command<String>| {
            command.payload.clone()
        })
        .expect("host");
    let key = FactKey::new("defs.Item", "item");
    let expected = cell.load(&key).expect("item").version;
    cell.commit(CellCommit {
        writes: vec![FactWrite {
            key,
            expected,
            mutation: FactMutation::Put {
                values: BTreeMap::from([("name".to_owned(), Value::String("Updated".to_owned()))]),
            },
        }],
        ..CellCommit::empty()
    })
    .expect("presence needs one witness, not the full 1001-target adjacency");
    assert_eq!(counter.outgoing_reads.get(), 1);
}
const RESERVED_PROPERTY_IDS: [&str; 11] = [
    "rowid",
    "oid",
    "_rowid_",
    "_world",
    "_id",
    "_type",
    "_version",
    "_scope",
    "_overflow",
    "_source",
    "_target",
];

/// Every SQLite keyword (<https://sqlite.org/lang_keywords.html>), lowercased
/// to fit the property id grammar.
const SQLITE_KEYWORDS: &str = "
abort action add after all alter always analyze and as asc attach autoincrement
before begin between by cascade case cast check collate column commit conflict
constraint create cross current current_date current_time current_timestamp database
default deferrable deferred delete desc detach distinct do drop each else end escape
except exclude exclusive exists explain fail filter first following for foreign from
full generated glob group groups having if ignore immediate in index indexed
initially inner insert instead intersect into is isnull join key last left like limit
match materialized natural no not nothing notnull null nulls of offset on or order
others outer over partition plan pragma preceding primary query raise range recursive
references regexp reindex release rename replace restrict returning right rollback
row rows savepoint select set table temp temporary then ties to transaction trigger
unbounded union unique update using vacuum values view virtual when where window with
without
";

fn reserved_value(id: &str, generation: u32) -> Value {
    Value::String(format!("{id}-{generation}"))
}

fn binding_lookups(store: &CellStore, key: &[(String, Value)], sort_property: &str) {
    let limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    let mut budget = DecodeBudget::new(&limits);
    let (rows, complete) = store
        .read()
        .binding_key_rows_with_budget(MAIN_WORLD, "org_demo/dev", "defs.Item", key, 1, &mut budget)
        .expect("identity key lookup");
    assert!(complete);
    assert_eq!(rows.len(), 1, "identity key index finds the object");
    let mut budget = DecodeBudget::new(&limits);
    let candidate_bytes = budget.remaining_bytes();
    let candidate = store
        .read()
        .binding_sorted_candidate_after_with_budget(
            MAIN_WORLD,
            "defs.Item",
            sort_property,
            false,
            None,
            &mut budget,
            candidate_bytes,
        )
        .expect("binding sort index is usable")
        .expect("candidate fits");
    assert_eq!(
        candidate.identity.map(|(_, object_type)| object_type),
        Some("defs.Item".to_owned())
    );
}

fn table_columns(engine: &NativeEngine, table: &str) -> Vec<String> {
    engine
        .query(
            "SELECT \"name\" FROM pragma_table_info(?1) ORDER BY \"cid\"",
            &[SqlValue::from(table)],
        )
        .expect("table columns")
        .into_iter()
        .map(|row| match row.first() {
            Some(SqlValue::Text(name)) => name.clone(),
            other => panic!("column name: {other:?}"),
        })
        .collect()
}

fn index_sql(engine: &NativeEngine, index: &str) -> String {
    engine
        .query_row(
            "SELECT \"sql\" FROM \"sqlite_master\" WHERE \"name\" = ?1",
            &[SqlValue::from(index)],
            |row| row.get::<String>(0),
        )
        .expect("index exists")
}

#[test]
fn mixed_or_incomplete_property_column_layouts_are_refused_and_left_untouched() {
    let definition = serde_json::from_value(json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"code", "type":{"kind":"text"}}, {"id":"note", "type":{"kind":"text"}, "constraints":{"nullable":true}}], "identity":[{"name":"by_code", "properties":["code"]}] }))
    .expect("object type decodes");
    let model = Model::from_definitions(&[definition], &[]).expect("model projects");
    let directory = tempfile::tempdir().expect("temp directory");
    // Mixed: one raw column beside two generated ones. Incomplete: the raw
    // layout with a property column missing.
    let cases: [(&str, &[&str]); 2] = [
        (
            "mixed",
            &["ALTER TABLE \"o:defs.Item\" RENAME COLUMN \"p:name\" TO \"name\""],
        ),
        (
            "incomplete",
            &[
                "ALTER TABLE \"o:defs.Item\" RENAME COLUMN \"p:name\" TO \"name\"",
                "ALTER TABLE \"o:defs.Item\" RENAME COLUMN \"p:code\" TO \"code\"",
                "ALTER TABLE \"o:defs.Item\" DROP COLUMN \"p:note\"",
            ],
        ),
    ];
    for (case, edits) in cases {
        let path = directory.path().join(format!("{case}.sqlite"));
        drop(CellStore::open(&path, model.clone(), StoreOptions::default()).expect("creates"));
        let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine opens");
        for edit in edits {
            engine.execute_batch(edit).expect("edits the layout");
        }
        engine
            .execute_batch("DELETE FROM \"_norn_meta\" WHERE \"key\" = 'property_columns'")
            .expect("drops the layout marker");
        let before = table_columns(&engine, "o:defs.Item");
        drop(engine);

        let refused = CellStore::open(&path, model.clone(), StoreOptions::default());
        assert!(
            matches!(refused, Err(CellError::SchemaMismatch { .. })),
            "{case}: {:?}",
            refused.err()
        );
        let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine opens");
        assert_eq!(
            table_columns(&engine, "o:defs.Item"),
            before,
            "{case}: no rename kept"
        );
        let marker = engine
            .query(
                "SELECT \"value\" FROM \"_norn_meta\" WHERE \"key\" = 'property_columns'",
                &[],
            )
            .expect("reads meta");
        assert_eq!(marker.len(), 0, "{case}: the layout marker is not written");
    }
}

#[test]
fn raw_named_property_columns_are_renamed_on_open_with_data_and_indexes() {
    let definition = serde_json::from_value(json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"code", "type":{"kind":"text"}}, {"id":"note", "type":{"kind":"text"}, "constraints":{"nullable":true}}], "identity":[{"name":"by_code", "properties":["code"]}] }))
    .expect("object type decodes");
    let model = Model::from_definitions_with_binding_indexes(
        &[definition],
        &[],
        &[],
        &[BindingIndexSpec {
            object_type: "defs.Item".to_owned(),
            property_id: "name".to_owned(),
            sort: true,
            filter: true,
        }],
    )
    .expect("model projects");
    let directory = tempfile::tempdir().expect("temp directory");
    let path = directory.path().join("legacy.sqlite");
    let mut store = CellStore::open(&path, model.clone(), StoreOptions::default()).expect("opens");
    let values = |code: &str| {
        BTreeMap::from([
            ("name".to_owned(), Value::String(format!("name {code}"))),
            ("code".to_owned(), Value::String(code.to_owned())),
            ("note".to_owned(), Value::String(format!("note {code}"))),
        ])
    };
    let write = |key: &str, code: &str| put_row("defs.Item", key.to_owned(), values(code));
    store.put_at(write("legacy", "A-1"), 1);
    let head = store.ledger_ok();
    drop(store);

    // Rewrite the file into the raw-id layout older binaries created.
    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine opens");
    for id in ["name", "code", "note"] {
        engine
            .execute_batch(&format!(
                "ALTER TABLE \"o:defs.Item\" RENAME COLUMN \"p:{id}\" TO \"{id}\""
            ))
            .expect("restores the raw column name");
    }
    engine
        .execute_batch("DELETE FROM \"_norn_meta\" WHERE \"key\" = 'property_columns'")
        .expect("drops the layout marker");
    assert!(index_sql(&engine, "o:defs.Item/key:by_code").ends_with("\"_world\", \"code\")"));
    drop(engine);

    let mut store = CellStore::open(&path, model, StoreOptions::default()).expect("upgrades");
    assert_eq!(store.ledger_ok(), head);
    let object = store
        .obj(MAIN_WORLD, "defs.Item", "legacy")
        .expect("object survives");
    assert_eq!(object.values, values("A-1"));
    binding_lookups(
        &store,
        &[("code".to_owned(), Value::String("A-1".to_owned()))],
        "name",
    );
    store.put_at(write("fresh", "B-2"), 2);
    assert!(
        store.commit(&batch(write("duplicate", "A-1"), 3)).is_err(),
        "the renamed identity index still enforces uniqueness"
    );
    drop(store);

    let engine = NativeEngine::open(&path, StoreOptions::default()).expect("engine opens");
    let columns = table_columns(&engine, "o:defs.Item");
    assert!(
        ["p:name", "p:code", "p:note"]
            .iter()
            .all(|column| columns.iter().any(|found| found == column))
            && !columns
                .iter()
                .any(|found| ["name", "code", "note"].contains(&found.as_str())),
        "{columns:?}"
    );
    assert!(index_sql(&engine, "o:defs.Item/key:by_code").ends_with("\"_world\", \"p:code\")"));
    assert!(index_sql(&engine, "o:defs.Item/binding-property/name/asc").contains("\"p:name\" ASC"));
}
fn provision_engine(path: &Path) -> NativeEngine {
    NativeEngine::open(
        path,
        StoreOptions {
            cache_pages: Some(1),
            ..StoreOptions::default()
        },
    )
    .expect("file engine with page spills")
}

struct ProvisionFault {
    inner: NativeEngine,
    step: std::rc::Rc<std::cell::Cell<usize>>,
    fail: usize,
    crash: bool,
}

impl ProvisionFault {
    #[expect(
        clippy::disallowed_methods,
        reason = "the crash probe deliberately exits without running transaction destructors"
    )]
    fn boundary(&self) -> Result<(), CellError> {
        let step = self.step.get().saturating_add(1);
        self.step.set(step);
        if step == self.fail {
            if self.crash {
                std::process::exit(73);
            }
            return Err(CellError::Engine("provision fault".to_owned()));
        }
        Ok(())
    }
}

impl SqlEngine for ProvisionFault {
    delegate_sql_engine!(inner => read_isolation, definition_writes);

    fn execute(&self, sql: &str, params: &[SqlValue]) -> Result<(), CellError> {
        self.inner.execute(sql, params)?;
        self.boundary()
    }
    fn query(&self, sql: &str, params: &[SqlValue]) -> Result<Vec<Vec<SqlValue>>, CellError> {
        let rows = self.inner.query(sql, params)?;
        self.boundary()?;
        Ok(rows)
    }
    fn execute_batch(&self, sql: &str) -> Result<(), CellError> {
        self.inner.execute_batch(sql)?;
        self.boundary()
    }
    fn transaction<T, X: From<CellError>>(&self, f: impl FnOnce() -> Result<T, X>) -> Result<T, X> {
        let value = self.inner.transaction(|| {
            let value = f()?;
            self.boundary()?;
            Ok::<T, X>(value)
        })?;
        self.boundary()?;
        Ok(value)
    }
}

fn provision_input() -> InstalledDefinitionInput {
    static INPUT: OnceLock<InstalledDefinitionInput> = OnceLock::new();
    INPUT
        .get_or_init(|| InstalledDefinitionInput {
            canonical_set: model_set(&model(false), &json!({})),
            registry: Vec::new(),
            receipt_sha256: "synthetic".to_owned(),
            admission_receipt: None,
            readmission: None,
            diff: json!({}),
            installed_at: 1,
            layout: Some(
                String::from_utf8(
                    norn_ir::runtime::encode(&norn_ir::LayoutSidecar::default())
                        .expect("layout")
                        .canonical_json()
                        .expect("canonical layout"),
                )
                .expect("UTF-8 layout"),
            ),
        })
        .clone()
}

#[test]
fn host_provision_atomic_crash_child() {
    let Ok(path) = std::env::var("NORN_PROVISION_CRASH_PATH") else {
        return;
    };
    let fail = std::env::var("NORN_PROVISION_CRASH_STEP")
        .expect("step")
        .parse()
        .expect("number");
    let engine = ProvisionFault {
        inner: provision_engine(Path::new(&path)),
        step: std::rc::Rc::new(std::cell::Cell::new(0)),
        fail,
        crash: true,
    };
    let _store =
        CellStore::provision_definitions(engine, model(false), &provision_input(), "demo/dev")
            .expect("provision");
    panic!("crash boundary was not reached");
}

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "crash conformance requires an isolated copy of this test executable"
)]
fn host_provision_atomic_at_every_storage_boundary() {
    fn crash_child_name() -> String {
        let module = module_path!().split_once("::").map_or("", |(_, rest)| rest);
        if module.is_empty() {
            "host_provision_atomic_crash_child".to_owned()
        } else {
            format!("{module}::host_provision_atomic_crash_child")
        }
    }
    let engine = ProvisionFault {
        inner: NativeEngine::open_in_memory().expect("open"),
        step: std::rc::Rc::new(std::cell::Cell::new(0)),
        fail: usize::MAX,
        crash: false,
    };
    let counter = std::rc::Rc::clone(&engine.step);
    let _store =
        CellStore::provision_definitions(engine, model(false), &provision_input(), "demo/dev")
            .expect("provision");
    // Count only the public provisioning path, including its commit/lost-reply boundary.
    let steps = counter.get();
    for crash in [false, true] {
        for fail in 1..=steps {
            let dir = tempfile::tempdir().expect("dir");
            let path = dir.path().join("tenant.sqlite");
            if crash {
                let output =
                    std::process::Command::new(std::env::current_exe().expect("test binary"))
                        .args(["--exact", &crash_child_name()])
                        .env("NORN_PROVISION_CRASH_PATH", &path)
                        .env("NORN_PROVISION_CRASH_STEP", fail.to_string())
                        .output()
                        .expect("crash child");
                assert_eq!(output.status.code(), Some(73), "step {fail}");
            } else {
                let engine = ProvisionFault {
                    inner: provision_engine(&path),
                    step: std::rc::Rc::new(std::cell::Cell::new(0)),
                    fail,
                    crash: false,
                };
                assert!(
                    CellStore::provision_definitions(
                        engine,
                        model(false),
                        &provision_input(),
                        "demo/dev"
                    )
                    .is_err()
                );
            }
            let engine = provision_engine(&path);
            assert_eq!(
                CellStore::engine_is_fresh(&engine).expect("fresh"),
                fail < steps,
                "crash={crash} step={fail}"
            );
            let store = CellStore::provision_definitions(
                engine,
                model(false),
                &provision_input(),
                "demo/dev",
            )
            .expect("retry");
            assert_eq!(store.read().receipts().expect("receipts").len(), 1);
            assert_eq!(store.defs(None).expect("active").version, 1);
            drop(store);
            for change in 0..3 {
                let engine = provision_engine(&path);
                let mut input = provision_input();
                if change == 0 {
                    input.canonical_set = "[{}]".to_owned();
                }
                let scope = if change == 1 { "other/dev" } else { "demo/dev" };
                assert!(
                    CellStore::provision_definitions(engine, model(change == 2), &input, scope)
                        .is_err()
                );
            }
            let store = CellStore::provision_definitions(
                provision_engine(&path),
                model(false),
                &provision_input(),
                "demo/dev",
            )
            .expect("unchanged retry");
            assert_eq!(
                store.read().receipts().expect("unchanged receipts").len(),
                1
            );
        }
    }
}

#[test]
fn host_provision_atomic_retry_preserves_later_installs() {
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("tenant.sqlite");
    let original = provision_input();
    let mut store = CellStore::provision_definitions(
        provision_engine(&path),
        model(false),
        &original,
        "demo/dev",
    )
    .expect("first provision");
    let mut next = original.clone();
    next.installed_at = 2;
    next.canonical_set = model_set(&model(true), &json!({}));
    store
        .install_definitions(model(true), next, Some(1), "demo/dev")
        .expect("later install");
    drop(store);
    let store = CellStore::provision_definitions(
        provision_engine(&path),
        model(false),
        &original,
        "demo/dev",
    )
    .expect("original retry");
    assert_eq!(store.model().model_hash(), model(true).model_hash());
    assert_eq!(store.read().receipts().expect("receipts").len(), 2);
    assert_eq!(
        store.read().active_definitions_version().expect("active"),
        Some(2)
    );
}
#[test]
fn active_definition_pointer_and_latest_version_share_one_snapshot_during_install() {
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let initial = model(false);
    let counter = WriteCounter::default();
    let engine = CountedEngine {
        inner: NativeEngine::open(&path, StoreOptions::default()).expect("reader engine"),
        counter: counter.clone(),
    };
    let mut reader = CellStore::from_engine(engine, initial.clone()).expect("reader store");
    reader.inst(&initial, "v1", 1, Some(0));
    let mut writer = CellStore::from_engine(
        NativeEngine::open(&path, StoreOptions::default()).expect("writer engine"),
        initial.clone(),
    )
    .expect("second store");
    *counter.after_active_read.borrow_mut() = Some(Box::new(move || {
        writer.try_inst(&initial, "v2", 2, Some(1))?;
        Ok(())
    }));
    let before = reader.defs(None).expect("v1");
    assert!(
        counter.after_active_read.borrow().is_none(),
        "install was interleaved"
    );
    assert_eq!(before.version, 1);
    assert_eq!(before.receipt_sha256, "receipt-v1");
    let after = reader.defs(None).expect("v2");
    assert_eq!(after.version, 2);
    assert_eq!(after.receipt_sha256, "receipt-v2");
}

/// S1: inside its scope an install writes only the tables its own
/// statements name. Another connection to the cell file (an out-of-process
/// editor) gives the retained admission receipts a foreign key to the active
/// definitions pointer, with `ON DELETE CASCADE`. The next install deletes and
/// re-inserts the pointer row; the cascade would delete the earlier version's
/// receipt on the install's own commit. The install is refused, and the cell
/// is left exactly as it was: the same active version, the same receipt, the
/// same ledger.
#[test]
fn an_install_whose_pointer_cascades_into_the_receipts_is_refused_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("directory");
    let path = dir.path().join("cell.sqlite");
    let original = model(false);
    let mut store =
        CellStore::open(&path, original.clone(), StoreOptions::default()).expect("store opens");
    let (receipt, digest) = admission_receipt("0.1.0", "norn-zen/4");
    let mut first = install_input("v1", 1, &original);
    first.receipt_sha256 = digest;
    first.admission_receipt = Some(receipt.clone());
    store
        .install_definitions(original.clone(), first, Some(0), "org_demo/dev")
        .expect("the first install");
    rusqlite::Connection::open(&path)
        .expect("editor connection")
        .execute_batch(
            r#"ALTER TABLE "_norn_definition_admission_receipt" ADD COLUMN "editor_pointer" INTEGER REFERENCES "_norn_definition_active" ("id") ON DELETE CASCADE;
            UPDATE "_norn_definition_admission_receipt" SET "editor_pointer" = 1;"#,
        )
        .expect("the editor's cascade");
    let receipts = |store: &CellStore| -> Vec<String> {
        store
            .read()
            .installed_definitions(Some(1))
            .expect("version 1")
            .expect("retained")
            .admission_receipt
            .into_iter()
            .collect()
    };
    let before = store.ledger_ok();
    assert_eq!(receipts(&store), vec![receipt.clone()]);
    let (second_receipt, second_digest) = admission_receipt("0.1.0", "norn-zen/6");
    let mut second = install_input("v2", 2, &original);
    second.receipt_sha256 = second_digest;
    second.admission_receipt = Some(second_receipt);
    assert!(
        store
            .install_definitions(original, second, Some(1), "org_demo/dev")
            .is_err(),
        "the install's pointer delete would cascade into a retained receipt"
    );
    assert_eq!(store.ledger_ok(), before);
    assert_eq!(receipts(&store), vec![receipt]);
    let editor = rusqlite::Connection::open(&path).expect("editor connection");
    let (active, receipt_rows): (i64, i64) = editor
        .query_row(
            r#"SELECT (SELECT "version" FROM "_norn_definition_active" WHERE "id" = 1), (SELECT COUNT(*) FROM "_norn_definition_admission_receipt")"#,
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("the cell as left");
    assert_eq!((active, receipt_rows), (1, 1));
}

#[test]
fn check_is_read_only_even_at_engine_boundary() {
    let original = model(false);
    let counter = WriteCounter::default();
    let engine = CountedEngine {
        inner: NativeEngine::open_in_memory().expect("engine"),
        counter: counter.clone(),
    };
    let mut store = CellStore::from_engine(engine, original.clone()).expect("store");
    for (candidate, version, expected, at) in [
        (original.clone(), 0, "accepted", 1),
        (
            total_invariant_model(true, Some(-1), true),
            1,
            "invariant",
            3,
        ),
        (original, 0, "conflict", 3),
        (total_invariant_model(true, Some(1), true), 1, "accepted", 4),
    ] {
        let input = install_input(expected, at, &candidate);
        let before = store.ledger_ok();
        let active = store.defs(None);
        counter.attempts.set(0);
        counter.forbid.set(true);
        let preview = store.check_definitions_in_scope(&candidate, &input, Some(version), SCOPE);
        assert_eq!(counter.attempts.get(), 0);
        assert_eq!(store.ledger_ok(), before);
        assert_eq!(store.defs(None), active);
        counter.forbid.set(false);
        let actual = store.install_definitions(candidate, input, Some(version), SCOPE);
        match expected {
            "accepted" => assert_eq!(preview.expect("preview"), actual.expect("install")),
            "invariant" => {
                for result in [preview, actual] {
                    assert!(matches!(
                        result,
                        Err(CellError::DefinitionInvariantViolation { .. })
                    ));
                }
                assert_eq!(store.ledger_ok(), before);
            }
            "conflict" => {
                for result in [preview, actual] {
                    let err = result.expect_err("stale definition");
                    assert!(matches!(
                        err,
                        CellError::DefinitionVersionConflict {
                            expected: Some(0),
                            actual: Some(1)
                        }
                    ));
                    expect!["definitions version conflict: expected Some(0), found Some(1)"]
                        .assert_eq(&err.to_string());
                }
            }
            other => panic!("unknown expectation {other}"),
        }
        if at == 1 {
            store.put_at(put("live", None), 2);
        }
    }
}

fn without_overflow_field(original: &Model, property: &str) -> Model {
    let mut snapshot = original.definitions_snapshot();
    snapshot.object_types[0]
        .properties
        .retain(|p| p.id.as_str() != property);
    Model::from_snapshot(&snapshot).expect("removal model")
}

#[test]
fn migration_row_scan_admits_the_boundary_and_refuses_incomplete_proofs() {
    let overflow = overflow_model(false);
    let by_name = keyed_item("name", "by_name");
    for (original, candidate, rows, distinct, allowed) in [
        (model(false), by_name.clone(), 4096, true, true),
        (model(false), by_name, 4097, true, false),
        (overflow.clone(), overflow_model(true), 4097, false, false),
        (
            overflow.clone(),
            without_overflow_field(&overflow, "field_109"),
            4097,
            false,
            false,
        ),
    ] {
        let mut store = seeded(&original, "before");
        let writes = (0..rows)
            .map(|i| {
                let key = format!("row-{i}");
                put_type(ITEM, &key, if distinct { &key } else { "same" }, None)
            })
            .collect();
        seed_batch(&mut store, 2, MAIN_WORLD, writes, vec![]);
        let before = store.read().dump().expect("before proof");
        let result = check_and_install(&mut store, &candidate, 1, 3);
        if allowed {
            assert_eq!(result.expect("row boundary admits").version, 2);
        } else {
            assert!(
                matches!(result, Err(CellError::DefinitionMigrationRefused(message)) if message.contains("4,096-row migration scan limit"))
            );
            assert_eq!(
                store.read().dump().expect("incomplete proof rolls back"),
                before
            );
        }
    }
}

fn assert_byte_limit(result: Result<InstalledDefinitionSet, CellError>) {
    let error = result.expect_err("an oversized scan must refuse");
    assert!(
        matches!(&error, CellError::DefinitionMigrationRefused(message) if message.contains("8 MiB migration scan byte limit")),
        "{error:?}"
    );
}

#[test]
fn identity_scan_rejects_an_oversized_key() {
    let mut store = seeded(&model(false), "before");
    let large = "x".repeat(8 * 1024 * 1024 + 1);
    store.put_at(put(&large, None), 2);
    assert_byte_limit(check_and_install(
        &mut store,
        &keyed_item("name", "by_name"),
        1,
        3,
    ));
    let row = store
        .obj(MAIN_WORLD, ITEM, "item-1")
        .expect("large key remains");
    assert_eq!(
        row.values.get("name").and_then(Value::as_str),
        Some(large.as_str())
    );
}

fn budget_state(engine: &NativeEngine, column: &str) -> (i64, i64, i64, i64) {
    engine
        .query_row(
            &format!(
                r#"SELECT sum(octet_length({column})), max(octet_length({column})),
            (SELECT count(*) FROM _norn_version), (SELECT sum(version) FROM _norn_version)
            FROM "o:defs.Item""#
            ),
            &[],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("read budget fixture state")
}

fn seed_budget_projection(
    store: &mut CellStore,
    engine: &NativeEngine,
    world: &str,
    rows: u32,
    column: &str,
    payload: &str,
) {
    seed_batch(
        store,
        2,
        world,
        vec![put_type(ITEM, "seed", "seed", None)],
        vec![],
    );
    let trailing_column = if column == r#""p:name""# {
        column
    } else {
        r#""p:name", "_overflow""#
    };
    let trailing_value = if column == r#""p:name""# {
        "?2 || ?1"
    } else {
        "'seed', ?2"
    };
    engine
        .transaction(|| -> Result<(), CellError> {
            engine.execute(
                &format!(r#"UPDATE "o:defs.Item" SET {column} = ?1"#),
                &[SqlValue::from(payload)],
            )?;
            // These extra rows model existing projections without routing large
            // synthetic payloads through the canonical commit path.
            for index in 1..rows {
                engine.execute(
                    &format!(
                        r#"INSERT INTO "o:defs.Item"
                    (_world, _id, _type, _scope, _version, {trailing_column})
                    SELECT _world, ?1, _type, _scope, _version, {trailing_value}
                    FROM "o:defs.Item" WHERE _id = 'seed'"#
                    ),
                    &[SqlValue::from(index.to_string()), SqlValue::from(payload)],
                )?;
                engine.execute(
                    "INSERT INTO _norn_version (world,root_type,id,version)
                    SELECT world,root_type,?1,version FROM _norn_version WHERE id = 'seed'",
                    &[SqlValue::from(index.to_string())],
                )?;
            }
            Ok(())
        })
        .expect("seed budget rows");
}

#[test]
fn migration_accounts_for_bytes_before_fetching_payloads() {
    let overflow = overflow_model(false);
    for (original, candidate, column, world, rows, repeat) in [
        (
            model(false),
            keyed_item("name", "by_name"),
            r#""p:name""#,
            MAIN_WORLD,
            5,
            900_000,
        ),
        (
            overflow.clone(),
            overflow_model(true),
            r#""_overflow""#,
            MAIN_WORLD,
            5,
            900_000,
        ),
        (
            overflow.clone(),
            without_overflow_field(&overflow, "field_108"),
            r#""_overflow""#,
            MAIN_WORLD,
            5,
            900_000,
        ),
        (
            overflow,
            overflow_model(true),
            r#""_overflow""#,
            "simulation-17",
            1,
            4_194_305,
        ),
    ] {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("budget.sqlite");
        let mut store =
            CellStore::open(&path, original.clone(), StoreOptions::default()).expect("store");
        store.inst(&original, "before", 1, Some(0));
        let engine = NativeEngine::open(&path, StoreOptions::default()).expect("fixture engine");
        let mut payload = "é".repeat(repeat);
        if column == r#""_overflow""# {
            payload = json!({"field_109":payload}).to_string();
        }
        seed_budget_projection(&mut store, &engine, world, rows, column, &payload);
        let before = budget_state(&engine, column);
        assert!(before.0 > 8 * 1024 * 1024);
        if rows > 1 {
            assert!(before.1 < 2 * 1024 * 1024);
        } else {
            assert_eq!(before.0, before.1);
        }
        assert_byte_limit(check_and_install(&mut store, &candidate, 1, 3));
        assert_eq!(budget_state(&engine, column), before);
    }
}

#[test]
fn first_overflow_migration_counts_empty_objects_toward_the_byte_limit() {
    let properties = || item_fields(93);
    let original = model_from_json(vec![item_type(properties().collect())]);
    let candidate = model_from_json(vec![item_type(
        properties()
            .chain([
                json!({"id":"enabled","type":{"kind":"boolean"},"default":true}),
                json!({"id":"extra","type":{"kind":"text"},"constraints":{"nullable":true}}),
            ])
            .collect(),
    )]);
    assert!(!original.schema().object_tables[0].has_overflow);
    assert!(candidate.schema().object_tables[0].has_overflow);
    let mut store = seeded(&original, "before");
    // 2,049 bytes per row including the "{}" sentinel. Omitting it would
    // incorrectly admit this 4,096-row scan.
    let suffix = "x".repeat(1948);
    let rows = (0..4096)
        .map(|i| put_type(ITEM, &format!("{i:04}{suffix}"), "same", None))
        .collect();
    seed_batch(&mut store, 2, MAIN_WORLD, rows, vec![]);
    assert_byte_limit(check_and_install(&mut store, &candidate, 1, 3));
}

#[test]
fn sqlite_keywords_and_system_names_round_trip_through_columns_and_indexes() {
    let keywords = SQLITE_KEYWORDS.split_whitespace().collect::<Vec<_>>();
    assert_eq!(keywords.len(), 147);
    let keyword_cases = keywords
        .chunks(50)
        .map(|ids| (ids, [ids[0], ids[1]], ids[2]));
    for (ids, key, sort) in
        std::iter::once((RESERVED_PROPERTY_IDS.as_slice(), ["rowid", "_id"], "oid"))
            .chain(keyword_cases)
    {
        let properties: Vec<_> = ids
            .iter()
            .map(|id| json!({"id":id, "type":{"kind":"text"}}))
            .collect();
        let definition = serde_json::from_value(json!({"name":ITEM, "properties":properties,
            "identity":[{"name":"lookup", "properties":key}]}))
        .expect("definition");
        let model = Model::from_definitions_with_binding_indexes(
            &[definition],
            &[],
            &[],
            &[BindingIndexSpec {
                object_type: ITEM.into(),
                property_id: sort.into(),
                sort: true,
                filter: true,
            }],
        )
        .expect("indexed reserved names");
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("columns.sqlite");
        let mut store =
            CellStore::open(&path, model.clone(), StoreOptions::default()).expect("store");
        for generation in [1, 2] {
            store.put_at(
                put_row(
                    ITEM,
                    "item-1",
                    ids.iter()
                        .map(|id| ((*id).into(), reserved_value(id, generation)))
                        .collect(),
                ),
                u64::from(generation),
            );
        }
        drop(store);
        let store = CellStore::open(&path, model, StoreOptions::default()).expect("reopen");
        let row = store.obj(MAIN_WORLD, ITEM, "item-1").expect("row");
        for id in ids {
            assert_eq!(row.values.get(*id), Some(&reserved_value(id, 2)), "{id}");
        }
        binding_lookups(
            &store,
            &key.map(|id| (id.into(), reserved_value(id, 2))),
            sort,
        );
        let engine = NativeEngine::open(&path, StoreOptions::default()).expect("column reader");
        let mut expected = ["_world", "_id", "_type", "_scope", "_version"]
            .map(str::to_owned)
            .to_vec();
        expected.extend(ids.iter().map(|id| format!("p:{id}")));
        assert_eq!(table_columns(&engine, "o:defs.Item"), expected);
    }
}
