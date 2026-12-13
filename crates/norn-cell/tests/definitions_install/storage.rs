use super::*;
use crate::hegel_support::{assert_hegel, draw};

type BeforeTransaction = Box<dyn FnOnce() -> Result<(), CellError>>;

fn raw_engine(path: &Path) -> NativeEngine {
    NativeEngine::open(path, StoreOptions::default()).expect("engine opens")
}

#[test]
fn failed_migration_rolls_back_new_table_pointer_receipt_and_ddl() {
    assert_hegel(5, |tc| {
        let name = draw(&tc, "defs[.]Added[A-Za-z]{1,20}");
        let directory = tempfile::tempdir().expect("temp directory");
        let path = directory.path().join("cell.sqlite");
        let original = model(false);
        let candidate = model_from_json(vec![
            item_type(vec![json!({"id":"name", "type":{"kind":"integer"}})]),
            json!({"name":name}),
        ]);
        let added_table = candidate
            .schema()
            .object_table(&name)
            .expect("new type table")
            .table
            .clone();
        let mut store = open_at(&path, original.clone());
        store.inst(&original, "v1", 1, Some(0));

        assert_mig_refused(store.try_inst(&candidate, "v2", 2, Some(1)));
        assert_eq!(store.defs(None).map(|set| set.version), Some(1));
        assert_eq!(store.ledger_ok().commits, 1);
        let table_exists = raw_engine(&path)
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
    });
}

fn assert_corrupt<T>(result: &Result<T, CellError>) {
    assert!(matches!(result, Err(CellError::LedgerCorrupt { .. })));
}

#[test]
fn tampered_definition_history_fails_closed_on_reopen() {
    assert_hegel(5, |tc| {
        let at = draw(&tc, 1u64..100_000);
        let directory = tempfile::tempdir().expect("temp directory");
        let original = model(false);
        let path = directory.path().join("cell.sqlite");
        let mut store = open_at(&path, original.clone());
        store.inst(&original, "v1", at, Some(0));
        drop(store);

        let tamper = raw_engine(&path);
        tamper
                .definition_writes(|| {
                    tamper.execute(
                        "UPDATE \"_norn_definition_version\" SET \"canonical_set\" = ?1 WHERE \"version\" = 1",
                        &[SqlValue::from("[]")],
                    )
                })
                .expect("tamper retained artifact bytes");
        drop(tamper);
        assert_corrupt(&HostStore::open(&path, original, StoreOptions::default()));
    });
}

#[test]
fn pack_seal_binding_verifies_committed_receipt_and_rejects_forged_journal() {
    assert_hegel(5, |tc| {
        let pin = draw(&tc, "[0-9a-f]{64}");
        let directory = tempfile::tempdir().expect("temp directory");
        let original = model(false);

        let sealed_input = |diff: Json, at: u64| InstalledDefinitionInput {
            diff,
            ..install_input("seal", at, &original)
        };
        for bad_diff in [
            json!({"packSealPolicy": "A".repeat(64)}),
            json!({"packSealPolicy": pin, "packSealOverride": {"reason": "x"}}),
            json!({"packSealOverride": {"reason": "x"}}),
        ] {
            let err = HostStore::provision_definitions(
                NativeEngine::open_in_memory().expect("mem"),
                original.clone(),
                &sealed_input(bad_diff, 1),
                SCOPE,
            );
            assert!(matches!(err, Err(CellError::DefinitionMigrationRefused(_))));
        }

        let sealed_path = directory.path().join("sealed.sqlite");
        let (old_receipt, old_hash) = admission_receipt("0.1.0", "norn-zen/4");
        let mut v1_in = sealed_input(json!({"packSealPolicy": pin}), 1);
        (v1_in.receipt_sha256, v1_in.admission_receipt) = (old_hash.clone(), Some(old_receipt));
        let mut store = HostStore::provision_definitions(
            raw_engine(&sealed_path),
            original.clone(),
            &v1_in,
            SCOPE,
        )
        .expect("sealed provision");

        let (new_receipt, new_hash) = admission_receipt("0.1.0", "norn-zen/6");
        let mut v2_in = sealed_input(json!({"packSealPolicy": pin}), 2);
        (v2_in.receipt_sha256, v2_in.admission_receipt) = (new_hash, Some(new_receipt));
        v2_in.readmission = Some(DefinitionReadmission {
            previous_receipt_sha256: old_hash,
            previous_checker_version: "0.1.0".to_owned(),
            previous_expr_profile: "norn-zen/4".to_owned(),
            checker_version: "0.1.0".to_owned(),
            expr_profile: "norn-zen/6".to_owned(),
            layout_migration: false,
        });
        let active = store
            .install_definitions(original.clone(), v2_in, Some(1), SCOPE)
            .expect("sealed readmission");
        let raw = raw_engine(&sealed_path);
        assert_eq!(
            HostStore::read_pack_seal(&raw, &active).expect("sealed readmission verifies"),
            Some(pin.clone())
        );
        assert_eq!(
            open_at(&sealed_path, original.clone())
                .pack_seal_binding()
                .expect("reopen binding"),
            Some(pin)
        );

        let mut forged = store
            .export_record(active.commit_seq)
            .expect("journal")
            .expect("record");
        raw.definition_writes(|| {
            raw.execute(
                r#"DELETE FROM "_norn_meta" WHERE "key" = 'binding:packSealPolicy'"#,
                &[],
            )
        })
        .expect("delete seal binding");
        let open_sealed =
            || HostStore::open(&sealed_path, original.clone(), StoreOptions::default());
        assert_corrupt(&open_sealed());

        forged.bindings.remove("packSealPolicy");
        if let Some(install) = forged.definition_install.as_mut()
            && let Some(diff) = install.diff.as_object_mut()
        {
            diff.remove("packSealPolicy");
        }
        let params = [
            SqlValue::Text(forged.hash().expect("forged hash")),
            SqlValue::Text(serde_json::to_string(&forged).expect("forged json")),
            SqlValue::Integer(i64::try_from(active.commit_seq).expect("seq")),
        ];
        raw.definition_writes(|| {
                raw.execute(
                    r#"UPDATE "_norn_export_journal" SET "hash" = ?1, "record" = ?2 WHERE "commit_seq" = ?3"#,
                    &params,
                )
            })
            .expect("overwrite journal");
        let unsealed = sealed_input(json!({}), 3);
        assert_corrupt(&HostStore::read_pack_seal(&raw, &active));
        assert_corrupt(&open_sealed());
        assert_corrupt(&store.install_definitions(original.clone(), unsealed, Some(2), SCOPE));
    });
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
    assert_hegel(5, |tc| {
        let identity = draw(&tc, "by_name_[a-z]{1,10}");
        let original = model_from_json(vec![
            json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"rowid", "type":{"kind":"text"}, "constraints":{"nullable":true}}] }),
        ]);
        let candidate = model_from_json(vec![
            json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"rowid", "type":{"kind":"text"}, "constraints":{"nullable":true}}], "identity":[{"name":identity, "properties":["name"]}] }),
        ]);
        let grouped_query = GroupedQueryPlan::default();
        let engine = ExplainEngine {
            inner: NativeEngine::open_in_memory().expect("engine opens"),
            grouped_query: grouped_query.clone(),
        };
        let mut store = HostStore::from_engine(engine, original.clone()).expect("store opens");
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
    });
}
const RESERVED_PROPERTY_IDS: &str =
    "rowid oid _rowid_ _world _id _type _version _scope _overflow _source _target";
const SQLITE_KEYWORDS: &str = include_str!("../fixtures/sqlite-keywords.txt");

fn reserved_value(id: &str, generation: u32) -> Value {
    Value::String(format!("{id}-{generation}"))
}

fn binding_lookups(store: &HostStore, key: &[(String, Value)], sort_property: &str) {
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

#[test]
fn mixed_or_incomplete_property_column_layouts_are_refused_and_left_untouched() {
    assert_hegel(5, |tc| {
        let identity = draw(&tc, "by_code_[a-z]{1,10}");
        let definition = serde_json::from_value(json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"code", "type":{"kind":"text"}}, {"id":"note", "type":{"kind":"text"}, "constraints":{"nullable":true}}], "identity":[{"name":identity, "properties":["code"]}] }))
            .expect("object type decodes");
        let model = Model::from_definitions(&[definition], &[]).expect("model projects");
        let directory = tempfile::tempdir().expect("temp directory");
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
            drop(open_at(&path, model.clone()));
            let engine = raw_engine(&path);
            for edit in edits {
                engine.execute_batch(edit).expect("edits the layout");
            }
            engine
                .execute_batch("DELETE FROM \"_norn_meta\" WHERE \"key\" = 'property_columns'")
                .expect("drops the layout marker");
            let before = table_columns(&engine, "o:defs.Item");
            drop(engine);

            let refused = HostStore::open(&path, model.clone(), StoreOptions::default());
            assert!(
                matches!(refused, Err(CellError::SchemaMismatch { .. })),
                "{case}: {:?}",
                refused.err()
            );
            let engine = raw_engine(&path);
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
    });
}

#[test]
fn active_definition_pointer_and_latest_version_share_one_snapshot_during_install() {
    assert_hegel(5, |tc| {
        let at = draw(&tc, 2u64..100_000);
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let initial = model(false);
        let counter = WriteCounter::default();
        let engine = CountedEngine {
            inner: raw_engine(&path),
            counter: counter.clone(),
        };
        let mut reader = HostStore::from_engine(engine, initial.clone()).expect("reader store");
        reader.inst(&initial, "v1", 1, Some(0));
        let mut writer = open_at(&path, initial.clone());
        *counter.after_active_read.borrow_mut() = Some(Box::new(move || {
            writer.try_inst(&initial, "v2", at, Some(1))?;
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
    });
}

#[test]
fn check_is_read_only_even_at_engine_boundary() {
    assert_hegel(5, |tc| {
        let id = draw(&tc, "live-[a-z]{1,14}");
        let original = model(false);
        let counter = WriteCounter::default();
        let engine = CountedEngine {
            inner: NativeEngine::open_in_memory().expect("engine"),
            counter: counter.clone(),
        };
        let mut store = HostStore::from_engine(engine, original.clone()).expect("store");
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
            let preview =
                store.check_definitions_in_scope(&candidate, &input, Some(version), SCOPE);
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
                        insta::allow_duplicates! { insta::assert_snapshot!(err.to_string(), @"definitions version conflict: expected Some(0), found Some(1)"); }
                    }
                }
                other => panic!("unknown expectation {other}"),
            }
            if at == 1 {
                store.put_at(put(id.as_str(), None), 2);
            }
        }
    });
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
    assert_hegel(3, |tc| {
        let excess = draw(&tc, 4097usize..4110);
        let overflow = overflow_model(false);
        let by_name = keyed_item("name", "by_name");
        for (original, candidate, rows, distinct, allowed) in [
            (model(false), by_name.clone(), 4096, true, true),
            (model(false), by_name, excess, true, false),
            (overflow.clone(), overflow_model(true), excess, false, false),
            (
                overflow.clone(),
                without_overflow_field(&overflow, "field_109"),
                excess,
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
    });
}

fn assert_byte_limit(result: Result<InstalledDefinitionSet, CellError>) {
    let error = result.expect_err("an oversized scan must refuse");
    assert!(
        matches!(&error, CellError::DefinitionMigrationRefused(message) if message.contains("8 MiB migration scan byte limit")),
        "{error:?}"
    );
}

#[test]
fn first_overflow_migration_counts_empty_objects_toward_the_byte_limit() {
    assert_hegel(3, |tc| {
        let width = draw(&tc, 1948usize..1980);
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
        let suffix = "x".repeat(width);
        let rows = (0..4096)
            .map(|i| put_type(ITEM, &format!("{i:04}{suffix}"), "same", None))
            .collect();
        seed_batch(&mut store, 2, MAIN_WORLD, rows, vec![]);
        assert_byte_limit(check_and_install(&mut store, &candidate, 1, 3));
    });
}

#[test]
fn sqlite_keywords_and_system_names_round_trip_through_columns_and_indexes() {
    assert_hegel(3, |tc| {
        let key_id = draw(&tc, "item-[a-z0-9]{1,30}");
        let keywords = SQLITE_KEYWORDS.split_whitespace().collect::<Vec<_>>();
        assert_eq!(keywords.len(), 147);
        let reserved: Vec<_> = RESERVED_PROPERTY_IDS.split_whitespace().collect();
        let keyword_cases = keywords
            .chunks(50)
            .map(|ids| (ids, [ids[0], ids[1]], ids[2]));
        for (ids, key, sort) in
            std::iter::once((reserved.as_slice(), ["rowid", "_id"], "oid")).chain(keyword_cases)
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
                &[BindingIndexSpec::sort_and_filter(ITEM, sort)],
            )
            .expect("indexed reserved names");
            let dir = tempfile::tempdir().expect("directory");
            let path = dir.path().join("columns.sqlite");
            let mut store =
                HostStore::open(&path, model.clone(), StoreOptions::default()).expect("store");
            for generation in [1, 2] {
                store.put_at(
                    put_row(
                        ITEM,
                        key_id.as_str(),
                        ids.iter()
                            .map(|id| ((*id).into(), reserved_value(id, generation)))
                            .collect(),
                    ),
                    u64::from(generation),
                );
            }
            drop(store);
            let store = HostStore::open(&path, model, StoreOptions::default()).expect("reopen");
            let row = store.obj(MAIN_WORLD, ITEM, key_id.as_str()).expect("row");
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
    });
}
