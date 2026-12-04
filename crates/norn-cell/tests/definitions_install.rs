#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use super::builders::{add_link, delete_row, put_row, writes_batch};
use super::common::delegate_sql_engine;
use norn_cell::test_door::TestCommit as _;
use std::collections::BTreeMap;
use std::{path::Path, sync::OnceLock};

use norn_cell::engine::{
    EngineFault, EngineFaultKind, FaultEngine, FaultSwitch, NativeEngine, SqlEngine, SqlValue,
};
use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::{
    BindingIndexSpec, CellError, CellStore, CommitBatch, CommitOutcome, DefinitionReadmission,
    FactWriteRow, InstalledDefinitionInput, LinkChange, MAIN_WORLD, Model, StoreOptions,
};
use norn_ir::{InterfaceDef, RuntimeValue as Value};
use norn_kernel::OWNED_ROWS_TYPE;
use norn_projections::sqlite_ddl::{VERSION_COLUMN, quote_identifier};
use norn_testkit::hegel;
use serde_json::json;

fn model(with_optional_property: bool) -> Model {
    static MODELS: [OnceLock<Model>; 2] = [const { OnceLock::new() }; 2];
    MODELS[usize::from(with_optional_property)]
        .get_or_init(|| {
            let mut properties = vec![json!({"id":"name","type":{"kind":"text"}})];
            if with_optional_property {
                properties.push(
                    json!({ "id":"note", "type":{"kind":"text"}, "constraints":{"nullable":true} }),
                );
            }
            let definition =
                serde_json::from_value(json!({ "name":"defs.Item", "properties":properties }))
                    .expect("object type decodes");
            Model::from_definitions(&[definition], &[]).expect("model projects")
        })
        .clone()
}

fn parent_rows_migration_model(owned: bool) -> Model {
    let mut parent = json!({ "name":"defs.Parent", "properties":[{"id":"title", "type":{"kind":"text"}}], "links":[{ "id":"lines", "target":"defs.Line", "cardinality":{"to":"many", "from":"one"} }] });
    if owned {
        parent["ownedCollections"] = json!([{ "id":"lines", "childType":"defs.Line", "rowIdProperty":"row_id", "orderingKey":"idx", "cascadeOnParentDelete":true, "maxRows":10 }]);
    }
    model_from_json(vec![
        parent,
        json!({ "name":"defs.Line", "properties":[{"id":"row_id", "type":{"kind":"text"}}, {"id":"idx", "type":{"kind":"integer"}}, {"id":"label", "type":{"kind":"text"}}] }),
        owned_rows_record(),
    ])
}

/// The kernel's owned-row manifest type, exactly as hosts add it.
fn owned_rows_record() -> serde_json::Value {
    norn_cell::kernel_record_types()
        .into_iter()
        .find(|record| record.name.as_str() == OWNED_ROWS_TYPE)
        .map_or(serde_json::Value::Null, |record| json!(record))
}

fn model_with_name_binding_index(model: &Model) -> Model {
    let object_types = model.object_types().cloned().collect::<Vec<_>>();
    let interfaces = model.interfaces().cloned().collect::<Vec<_>>();
    Model::from_definitions_with_binding_indexes(
        &object_types,
        model.property_types(),
        &interfaces,
        &[BindingIndexSpec {
            object_type: "defs.Item".to_owned(),
            property_id: "name".to_owned(),
            sort: true,
            filter: true,
        }],
    )
    .expect("binding index model projects")
}

fn admission_receipt(checker_version: &str, expr_profile: &str) -> (String, String) {
    let value = Value::from_json(json!({ "format": "norn-checker/receipt@1", "checker": { "name": "norn-checker", "version": checker_version }, "artifactSet": { "artifacts": [], "base": [], "sha256": "0".repeat(64) }, "limitProfile": { "id": "norn.limits", "version": 1, "sha256": "0".repeat(64) }, "exprProfile": expr_profile, "diagnostics": { "count": 0, "errors": 0, "sha256": "0".repeat(64) }, "admitted": true }))
    .expect("receipt is exact JSON");
    let receipt = String::from_utf8(value.canonical_json().expect("receipt canonicalizes"))
        .expect("canonical receipt is UTF-8");
    let digest = norn_checker::admission_receipt_sha256(&receipt).expect("receipt hashes");
    (receipt, digest)
}

fn model_from_json(definitions: Vec<serde_json::Value>) -> Model {
    let definitions: Vec<norn_ir::entity_v2::object::ObjectTypeDef> = definitions
        .into_iter()
        .map(|definition| serde_json::from_value(definition).expect("object type decodes"))
        .collect();
    Model::from_definitions(&definitions, &[]).expect("model projects")
}

fn total_invariant_model(
    include_total: bool,
    default_total: Option<i64>,
    with_invariant: bool,
) -> Model {
    let mut properties = vec![json!({"id":"name", "type":{"kind":"text"}})];
    if include_total {
        let mut total = json!({ "id":"total", "type":{"kind":"integer"} });
        if let Some(default) = default_total {
            total["default"] = json!(default.to_string());
        }
        properties.push(total);
    }
    let mut definition = json!({"name":"defs.Item", "properties":properties});
    if with_invariant {
        definition["invariants"] = json!([{ "id":"non_negative_total", "expression":"self.total >= 0", "message":"total must be non-negative" }]);
    }
    model_from_json(vec![definition])
}

fn temporal_contract_model(with_invariant: bool) -> Model {
    let mut definition = json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}, { "id":"service_date", "type":{"kind":"date"}, "constraints":{"nullable":true} }] });
    if with_invariant {
        definition["invariants"] = json!([{ "id":"migration_gate", "expression":"true", "message":"the candidate invariant is satisfied" }]);
    }
    model_from_json(vec![definition])
}

fn name_invariant_model(expression: &str) -> Model {
    model_from_json(vec![
        json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}], "invariants":[{ "id":"name_invariant", "expression":expression, "message":"name invariant must hold" }] }),
    ])
}

fn name_quality_invariant_model(expression: &str) -> Model {
    model_from_json(vec![
        json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}], "invariants":[{ "id":"name_invariant", "classification":"quality", "expression":expression, "message":"name is a quality expectation" }] }),
    ])
}

fn inherited_total_invariant_model(with_invariant: bool) -> Model {
    let mut base = json!({ "name":"defs.Base", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"total", "type":{"kind":"integer"}}] });
    if with_invariant {
        base["invariants"] = json!([{ "id":"non_negative_total", "expression":"self.total >= 0", "message":"total must be non-negative" }]);
    }
    model_from_json(vec![
        base,
        json!({"name":"defs.Child", "extends":"defs.Base"}),
    ])
}

fn interface_total_invariant_model(with_invariant: bool) -> Model {
    let object_type = serde_json::from_value(json!({ "name":"defs.Item", "implements":["defs.NonnegativeTotal"], "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"total", "type":{"kind":"integer"}}] }))
    .expect("object type decodes");
    let mut interface = json!({ "name":"defs.NonnegativeTotal", "properties":[{"id":"total", "type":{"kind":"integer"}}] });
    if with_invariant {
        interface["invariants"] = json!([{ "id":"non_negative_total", "expression":"self.total >= 0", "message":"total must be non-negative" }]);
    }
    let interface: InterfaceDef = serde_json::from_value(interface).expect("interface decodes");
    Model::from_definitions_with_interfaces(&[object_type], &[], &[interface])
        .expect("interface model projects")
}

fn integer_value(value: i64) -> Value {
    Value::from_json_text(value.to_string()).expect("integer is an exact runtime value")
}

fn item_type(properties: Vec<serde_json::Value>) -> serde_json::Value {
    json!({"name":"defs.Item", "properties":serde_json::Value::Array(properties)})
}

fn lifecycle_model(remove_inherited_state: bool) -> Model {
    let status_values = if remove_inherited_state {
        json!([{"value":"draft"}, {"value":"done"}])
    } else {
        json!([{"value":"draft"}, {"value":"active"}, {"value":"done"}])
    };
    let transitions = if remove_inherited_state {
        json!([{"id":"finish", "from":["draft"], "to":"done"}])
    } else {
        json!([{"id":"activate", "from":["draft"], "to":"active"}, {"id":"finish", "from":["active"], "to":"done"}])
    };
    model_from_json(vec![
        json!({ "name":"defs.Base", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"status", "type":{"kind":"enum", "values":status_values}}], "lifecycles":[{ "property":"status", "initial":["draft"], "terminal":["done"], "transitions":transitions }] }),
        json!({"name":"defs.Child", "extends":"defs.Base"}),
    ])
}

fn overflow_model(add_boolean_default: bool) -> Model {
    let mut properties = item_fields(110).collect::<Vec<_>>();
    if add_boolean_default {
        properties.push(json!({"id":"enabled","type":{"kind":"boolean"},"default":true}));
    }
    model_from_json(vec![item_type(properties)])
}

fn rowid_overflow_model(add_migration_properties: bool) -> Model {
    let mut properties = item_fields(92).collect::<Vec<_>>();
    if add_migration_properties {
        properties.extend([
            json!({"id":"rowid", "type":{"kind":"text"}, "default":"property-rowid"}),
            json!({"id":"enabled", "type":{"kind":"boolean"}, "default":true}),
            json!({"id":"extra", "type":{"kind":"text"}, "constraints":{"nullable":true}}),
        ]);
    }
    model_from_json(vec![item_type(properties)])
}

fn enum_model(values: &[&str]) -> Model {
    let values = values
        .iter()
        .map(|value| json!({"value":value}))
        .collect::<Vec<_>>();
    model_from_json(vec![item_type(vec![
        json!({"id":"name", "type":{"kind":"text"}}),
        json!({"id":"status", "type":{"kind":"enum", "values":values}}),
    ])])
}

fn inherited_enum_model(values: &[&str]) -> Model {
    let values = values
        .iter()
        .map(|value| json!({"value":value}))
        .collect::<Vec<_>>();
    model_from_json(vec![
        json!({ "name":"defs.Base", "properties":[{"id":"name", "type":{"kind":"text"}}, {"id":"status", "type":{"kind":"enum", "values":values}}] }),
        json!({"name":"defs.Child", "extends":"defs.Base"}),
    ])
}

fn overflow_enum_model(values: &[&str]) -> Model {
    let mut properties = item_fields(110).collect::<Vec<_>>();
    let values = values
        .iter()
        .map(|value| json!({"value":value}))
        .collect::<Vec<_>>();
    properties.push(json!({"id":"status","type":{"kind":"enum","values":values}}));
    model_from_json(vec![item_type(properties)])
}

fn link_enum_model(values: &[&str]) -> Model {
    let values = values
        .iter()
        .map(|value| json!({"value":value}))
        .collect::<Vec<_>>();
    model_from_json(vec![
        json!({ "name":"defs.Item", "properties":[{"id":"name", "type":{"kind":"text"}}], "links":[{ "id":"next", "target":"defs.Item", "cardinality":{"to":"many", "from":"many"}, "properties":[{"id":"role", "type":{"kind":"enum", "values":values}}] }] }),
    ])
}

fn required_link_model() -> Model {
    model_from_json(vec![
        json!({ "name":"defs.Source", "properties":[{"id":"name", "type":{"kind":"text"}}], "links":[{ "id":"target", "target":"defs.Target", "cardinality":{"to":"many", "from":"many", "required":true} }] }),
        json!({ "name":"defs.Target", "properties":[{"id":"name", "type":{"kind":"text"}}] }),
    ])
}

fn interface_link_model(customer_implements: bool, other_implements: bool) -> Model {
    let customer_implements = if customer_implements {
        json!(["party.Party"])
    } else {
        json!([])
    };
    let other_implements = if other_implements {
        json!(["party.Party"])
    } else {
        json!([])
    };
    let definitions: Vec<norn_ir::entity_v2::object::ObjectTypeDef> = vec![
        json!({ "name":"crm.Customer", "implements":customer_implements, "properties":[{"id":"name", "type":{"kind":"text"}}] }),
        json!({ "name":"crm.Other", "implements":other_implements, "properties":[{"id":"name", "type":{"kind":"text"}}] }),
        json!({ "name":"sales.Order", "properties":[{"id":"name", "type":{"kind":"text"}}], "links":[{ "id":"customer", "target":"party.Party", "cardinality":{"to":"many", "from":"many"} }] }),
    ]
    .into_iter()
    .map(|definition| serde_json::from_value(definition).expect("object type decodes"))
    .collect();
    let party_interface: InterfaceDef =
        serde_json::from_value(json!({ "name":"party.Party", "properties":[] }))
            .expect("party interface decodes");
    Model::from_definitions_with_interfaces(&definitions, &[], &[party_interface])
        .expect("interface link model projects")
}

fn decimal_unit_model(unit: &str) -> Model {
    model_from_json(vec![item_type(vec![
        json!({"id":"name", "type":{"kind":"text"}}),
        json!({ "id":"amount", "type":{"kind":"decimal", "scale":2, "unit":{"system":"ucum", "code":unit}} }),
    ])])
}

/// The canonical set of `model`'s definitions, declared at `scope`.
pub(crate) fn model_set(model: &Model, scope: &serde_json::Value) -> String {
    let mut artifacts: Vec<serde_json::Value> = model
        .object_types()
        // The projected test model includes the host-owned manifest table,
        // but installed definition sets contain admitted user artifacts only.
        // In particular, internal camelCase storage fields must not be
        // mislabeled as EntityIR property ids.
        .filter(|object_type| object_type.name.as_str() != OWNED_ROWS_TYPE)
        .map(|object_type| {
            let type_name = object_type.name.as_str();
            let (namespace, name) = type_name
                .rsplit_once('.')
                .unwrap_or(("definitions_test", type_name));
            json!({ "irVersion": "0.1", "artifactId": format!("{type_name}.entity"), "kind": "entity", "namespace": namespace, "name": name, "version": "0.1.0", "lifecycle": "draft", "scope": scope, "dependencies": [], "provenance": {"source": "authoring_sdk"}, "payload": {"entityVersion": "2.0", "objectType": object_type} })
        })
        .collect();
    artifacts.extend(model.interfaces().map(|interface| {
        let type_name = interface.name.as_str();
        let (namespace, name) = type_name
            .rsplit_once('.')
            .unwrap_or(("definitions_test", type_name));
        json!({ "irVersion": "0.1", "artifactId": format!("{type_name}.interface"), "kind": "entity", "namespace": namespace, "name": name, "version": "0.1.0", "lifecycle": "draft", "scope": scope, "dependencies": [], "provenance": {"source": "authoring_sdk"}, "payload": {"entityVersion": "2.0", "interface": interface} })
    }));
    let canonical_set = String::from_utf8(
        Value::from_json(json!(artifacts))
            .expect("artifact set is exact JSON")
            .canonical_json()
            .expect("artifact set canonicalizes"),
    );
    assert!(canonical_set.is_ok(), "canonical artifact set is UTF-8");
    canonical_set.unwrap_or_default()
}

fn install_input(
    version_label: &str,
    installed_at: u64,
    model: &Model,
) -> InstalledDefinitionInput {
    let canonical_set = model_set(model, &json!({"orgId": "org_demo", "environmentId": "dev"}));
    super::builders::install_input(
        canonical_set,
        format!("receipt-{version_label}"),
        json!({"added":{"count":1,"ids":[version_label]}}),
        installed_at,
    )
}

fn layout_sidecar(x: i64) -> String {
    let value = Value::from_json(json!({ "layoutVersion": "0.1", "artifacts": { "defs.Item.entity": { "nodes": { "node-1": { "position": { "x": x, "y": 2 } } } } } }))
    .expect("layout sidecar is exact JSON");
    String::from_utf8(value.canonical_json().expect("layout canonicalizes"))
        .expect("layout is UTF-8")
}

fn put(name: &str, note: Option<&str>) -> FactWriteRow {
    put_type("defs.Item", "item-1", name, note)
}

fn put_type(object_type: &str, key: &str, name: &str, note: Option<&str>) -> FactWriteRow {
    let mut values = BTreeMap::from([("name".to_owned(), Value::String(name.to_owned()))]);
    if let Some(note) = note {
        values.insert("note".to_owned(), Value::String(note.to_owned()));
    }
    put_row(object_type.to_owned(), key.to_owned(), values)
}

fn put_total(object_type: &str, key: &str, total: i64) -> FactWriteRow {
    put_row(
        object_type.to_owned(),
        key.to_owned(),
        BTreeMap::from([
            ("name".to_owned(), Value::String(key.to_owned())),
            ("total".to_owned(), integer_value(total)),
        ]),
    )
}

fn batch(write: FactWriteRow, logical_time: u64) -> CommitBatch {
    writes_batch("org_demo/dev", logical_time, vec![write])
}

trait StoreExt {
    fn try_inst(
        &mut self,
        model: &Model,
        label: &str,
        at: u64,
        expected: Option<u64>,
    ) -> Result<norn_cell::InstalledDefinitionSet, CellError>;
    fn inst(
        &mut self,
        model: &Model,
        label: &str,
        at: u64,
        expected: Option<u64>,
    ) -> norn_cell::InstalledDefinitionSet {
        self.try_inst(model, label, at, expected).expect("install")
    }
    fn defs(&self, version: Option<u64>) -> Option<norn_cell::InstalledDefinitionSet>;
    fn put_at(&mut self, write: FactWriteRow, at: u64) -> CommitOutcome;
    fn ledger_ok(&self) -> norn_cell::LedgerHead;
    fn obj(&self, world: &str, ty: &str, key: &str) -> Option<norn_cell::ObjectRecord>;
}

impl<E: SqlEngine> StoreExt for CellStore<E> {
    fn try_inst(
        &mut self,
        model: &Model,
        label: &str,
        at: u64,
        expected: Option<u64>,
    ) -> Result<norn_cell::InstalledDefinitionSet, CellError> {
        self.install_definitions(
            model.clone(),
            install_input(label, at, model),
            expected,
            "org_demo/dev",
        )
    }

    fn defs(&self, version: Option<u64>) -> Option<norn_cell::InstalledDefinitionSet> {
        self.read()
            .installed_definitions(version)
            .expect("installed definitions")
    }

    fn put_at(&mut self, write: FactWriteRow, at: u64) -> CommitOutcome {
        self.commit(&batch(write, at)).expect("commit")
    }

    fn ledger_ok(&self) -> norn_cell::LedgerHead {
        self.read().verify_ledger().expect("ledger")
    }

    fn obj(&self, world: &str, ty: &str, key: &str) -> Option<norn_cell::ObjectRecord> {
        self.read().object(world, ty, key).expect("read")
    }
}

fn assert_mig_refused<T: std::fmt::Debug>(r: Result<T, CellError>) {
    let err = r.expect_err("expected migration refusal");
    assert!(
        matches!(err, CellError::DefinitionMigrationRefused(_)),
        "got {err:?}"
    );
}

fn seeded(model: &Model, label: &str) -> CellStore {
    let mut store = CellStore::open_in_memory(model.clone()).expect("store opens");
    store.inst(model, label, 1, Some(0));
    store
}

/// Add large migration-budget fixture rows without sending huge values through
/// the commit and canonical-value paths. The extra projected rows intentionally
/// have no ledger/export records; migration reads only their SQLite projection.
#[derive(Debug, Clone, Copy)]
enum InstallStep {
    Install(Option<i64>),
    AddNote,
    Write,
    Delete,
    DropNote,
    StaleVersion,
    Fault(EngineFaultKind, u32),
    Reopen,
}

type FaultStore = CellStore<FaultEngine<NativeEngine>>;

struct InstallHistory {
    versions: Vec<norn_cell::InstalledDefinitionSet>,
    head: norn_cell::LedgerHead,
    layout: Option<String>,
    layout_revision: u64,
    item: Option<(String, Option<String>)>,
    with_note: bool,
}

impl InstallHistory {
    fn check(&self, store: &FaultStore) {
        assert_eq!(store.ledger_ok(), self.head);
        assert_eq!(store.defs(None).as_ref(), self.versions.last());
        let reader = store.read();
        let events = reader.ledger(0).expect("install history");
        assert_eq!(events.len(), self.versions.len());
        for (index, (event, installed)) in events.iter().zip(&self.versions).enumerate() {
            assert_eq!(event.commit_seq, installed.commit_seq);
            assert_eq!(
                store.defs(Some(installed.version)).as_ref(),
                Some(installed)
            );
            let proof = reader
                .verified_history_event(event)
                .expect("verified history")
                .expect("install is proven");
            let previous = index
                .checked_sub(1)
                .map(|previous| self.versions[previous].version);
            assert_eq!(
                proof.get("previousVersion"),
                Some(&Value::from_json(json!(previous)).expect("predecessor"))
            );
            assert_eq!(
                event.event.get("version"),
                Some(&Value::from_json(json!(installed.version)).expect("version"))
            );
            assert_eq!(proof.get("version"), event.event.get("version"));
            assert_eq!(
                event.event.get("type").and_then(Value::as_str),
                Some("definitions.installed")
            );
            assert_eq!(
                proof.get("receiptSha256"),
                Some(&Value::from(installed.receipt_sha256.as_str()))
            );
            assert!(event.event.get("diff").is_some());
            assert!(proof.get("diff").is_none());

            let mut wrapper = event.clone();
            let raw = wrapper.event.as_object_mut().expect("event object");
            for field in ["previousVersion", "version", "receiptSha256", "diff"] {
                raw.insert(field.to_owned(), Value::from("unproven"));
            }
            assert_eq!(
                reader
                    .verified_history_event(&wrapper)
                    .expect("authenticate raw wrapper"),
                Some(proof)
            );
            wrapper.commit_seq = wrapper.commit_seq.checked_add(1).expect("next commit");
            assert!(
                reader
                    .verified_history_event(&wrapper)
                    .expect("wrong commit")
                    .is_none()
            );
        }
        let mut versions = self.versions.iter().peekable();
        let mut active = None;
        for seq in 1..=self.head.commits {
            if let Some(version) = versions.next_if(|version| version.commit_seq == seq) {
                active = Some(version.version);
            }
            assert_eq!(
                reader.definitions_version_at(seq).expect("version as of"),
                active
            );
        }
        let row = store.obj(MAIN_WORLD, "defs.Item", "item-1");
        assert_eq!(row.is_some(), self.item.is_some());
        if let (Some(row), Some((name, note))) = (row, &self.item) {
            assert_eq!(
                row.values.get("name").and_then(Value::as_str),
                Some(name.as_str())
            );
            assert_eq!(
                row.values.get("note").and_then(Value::as_str),
                note.as_deref()
            );
        }
    }

    fn apply(&mut self, store: &mut FaultStore, faults: &FaultSwitch, at: u64, step: InstallStep) {
        let version = self
            .versions
            .last()
            .map_or(0, |installed| installed.version);
        match step {
            InstallStep::Write => {
                let name = format!("item-{at}");
                let note = self.with_note.then(|| format!("note-{at}"));
                let CommitOutcome::Committed(receipt) =
                    store.put_at(put(&name, note.as_deref()), at)
                else {
                    panic!("write must commit")
                };
                assert_eq!(receipt.body.definitions_version, version);
                self.item = Some((name, note));
            }
            InstallStep::Delete => {
                if self.item.take().is_none() {
                    return;
                }
                let CommitOutcome::Committed(receipt) =
                    store.put_at(delete_row(ITEM, "item-1"), at)
                else {
                    panic!("deletion must commit");
                };
                assert_eq!(receipt.body.definitions_version, version);
            }
            InstallStep::DropNote if self.item.as_ref().is_some_and(|(_, note)| note.is_some()) => {
                assert_mig_refused(store.try_inst(&model(false), "narrow", at, Some(version)));
                return;
            }
            InstallStep::StaleVersion => {
                let stale = version.checked_sub(1).expect("a version is installed");
                assert!(matches!(
                    store.try_inst(&model(false), "stale", at, Some(stale)),
                    Err(CellError::DefinitionVersionConflict { expected: Some(expected), actual: Some(actual) })
                        if expected == stale && actual == version
                ));
                return;
            }
            InstallStep::Fault(kind, statement) => {
                faults.arm(EngineFault {
                    kind,
                    transaction: 0,
                    at_statement: statement,
                });
                let result = store.try_inst(&model(true), "faulted", at, Some(version));
                assert!(faults.disarm(), "install must reach the injected fault");
                assert!(result.is_err(), "faulted install returned {result:?}");
                return;
            }
            InstallStep::Install(layout) => {
                self.install(store, at, version, self.with_note, layout);
            }
            InstallStep::AddNote => self.install(store, at, version, true, None),
            InstallStep::DropNote => self.install(store, at, version, false, None),
            InstallStep::Reopen => return,
        }
        let head = store.ledger_ok();
        assert_eq!(
            head.commits,
            self.head.commits.checked_add(1).expect("next commit")
        );
        self.head = head;
    }

    fn install(
        &mut self,
        store: &mut FaultStore,
        at: u64,
        version: u64,
        with_note: bool,
        layout: Option<i64>,
    ) {
        let candidate = model(with_note);
        let mut input = install_input(&format!("v{at}"), at, &candidate);
        if let Some(x) = layout {
            input.layout = Some(layout_sidecar(x));
            if input.layout != self.layout {
                self.layout.clone_from(&input.layout);
                self.layout_revision = self
                    .layout_revision
                    .checked_add(1)
                    .expect("next layout revision");
            }
        }
        let receipt = input.receipt_sha256.clone();
        let installed = store
            .install_definitions(candidate, input, Some(version), SCOPE)
            .expect("model transition installs");
        assert_eq!(
            installed.version,
            version.checked_add(1).expect("next version")
        );
        assert_eq!(
            installed.commit_seq,
            self.head.commits.checked_add(1).expect("next commit")
        );
        assert_eq!(installed.receipt_sha256, receipt);
        assert_eq!(installed.layout, self.layout);
        assert_eq!(installed.layout_revision, self.layout_revision);
        self.versions.push(installed);
        self.with_note = with_note;
    }
}

fn open_install_history(path: &Path, faults: &FaultSwitch, with_note: bool) -> FaultStore {
    let native = NativeEngine::open(path, StoreOptions::default()).expect("definition database");
    CellStore::from_engine(FaultEngine::new(native, faults.clone()), model(with_note))
        .expect("installed history reopens")
}

#[test]
fn definition_history_matches_install_and_fact_transitions() {
    hegel::Hegel::new(|tc| assert!(exercise_definition_history(&tc) >= 4))
        .settings(
            hegel::Settings::new()
                .test_cases(24)
                .derandomize(true)
                .database(None),
        )
        .run();
}

fn exercise_definition_history(tc: &hegel::TestCase) -> usize {
    use InstallStep::{AddNote, Delete, DropNote, Fault, Install, Reopen, StaleVersion, Write};
    use hegel::generators as gs;

    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("definitions.sqlite");
    let faults = FaultSwitch::default();
    let mut store = open_install_history(&path, &faults, false);
    let mut history = InstallHistory {
        versions: Vec::new(),
        head: norn_cell::LedgerHead::genesis(),
        layout: None,
        layout_revision: 0,
        item: None,
        with_note: false,
    };
    let statement = tc.draw(gs::integers::<u32>().max_value(100));
    let choices = [
        Write,
        Delete,
        AddNote,
        Install(None),
        Install(Some(10)),
        Install(Some(20)),
        DropNote,
        StaleVersion,
        Fault(EngineFaultKind::Io, statement),
        Fault(EngineFaultKind::Crash, statement),
        Reopen,
    ];
    let steps = tc.draw(gs::vecs(gs::sampled_from(choices.as_slice())).max_size(10));
    let prefix = [
        Install(Some(10)),
        Write,
        AddNote,
        Install(Some(10)),
        Install(Some(20)),
        Write,
        DropNote,
        StaleVersion,
        Fault(EngineFaultKind::Io, 0),
        Fault(EngineFaultKind::Crash, 0),
        Delete,
        DropNote,
        AddNote,
        Reopen,
    ];
    for (at, step) in (1..).zip(prefix.into_iter().chain(steps)) {
        history.apply(&mut store, &faults, at, step);
        if matches!(step, Reopen | Fault(EngineFaultKind::Crash, _)) {
            drop(store);
            store = open_install_history(&path, &faults, history.with_note);
        }
        history.check(&store);
    }
    history.versions.len()
}

#[test]
fn binding_sort_index_installs_and_retires_with_live_rows() {
    let original = model(false);
    let indexed = model_with_name_binding_index(&original);
    let mut store = seeded(&original, "binding-index-v1");
    store.put_at(put("Alpha", None), 2);

    store.inst(&indexed, "binding-index-v2", 3, Some(1));
    let limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    let mut budget = DecodeBudget::new(&limits);
    let candidate_bytes = budget.remaining_bytes();
    let candidate = store
        .read()
        .binding_sorted_candidate_after_with_budget(
            MAIN_WORLD,
            "defs.Item",
            "name",
            false,
            None,
            &mut budget,
            candidate_bytes,
        )
        .expect("installed sort index is usable")
        .expect("live candidate fits");
    assert_eq!(
        candidate.identity,
        Some(("item-1".to_owned(), "defs.Item".to_owned()))
    );

    store.inst(&original, "binding-index-v3", 4, Some(2));
}

fn hierarchy_model(acyclic: bool) -> Model {
    model_from_json(vec![
        json!({"name":"defs.Node", "properties":[{"id":"name","type":{"kind":"text"}}], "links":[{"id":"parent","target":"defs.Node","acyclic":acyclic,"cardinality":{"to":"one","from":"many"}}]}),
        json!({"name":"defs.TreeNode", "extends":"defs.Node"}),
    ])
}

fn hierarchy_link(source: &str, target: &str) -> LinkChange {
    add_link(
        "defs.TreeNode",
        "parent",
        source.to_owned(),
        target.to_owned(),
    )
}

#[path = "definitions_install/observations.rs"]
mod observations;
#[path = "definitions_install/receipts.rs"]
mod receipts;
#[path = "definitions_install/storage.rs"]
mod storage;

use norn_cell::InstalledDefinitionSet;
use norn_testkit::expect_test::expect;

const SCOPE: &str = "org_demo/dev";
const ITEM: &str = "defs.Item";

fn check_and_install<E: SqlEngine>(
    store: &mut CellStore<E>,
    candidate: &Model,
    version: u64,
    at: u64,
) -> Result<InstalledDefinitionSet, CellError> {
    let head = store.ledger_ok();
    let active = store.defs(None);
    let input = install_input("candidate", at, candidate);
    let checked = store.check_definitions_in_scope(candidate, &input, Some(version), SCOPE);
    assert_eq!(store.ledger_ok(), head, "preview changed the ledger");
    assert_eq!(
        store.defs(None),
        active,
        "preview changed active definitions"
    );
    let installed = store.install_definitions(candidate.clone(), input, Some(version), SCOPE);
    match (&checked, &installed) {
        (Ok(preview), Ok(actual)) => {
            assert_eq!(preview, actual);
            assert_eq!(
                actual.version,
                version.checked_add(1).expect("next version")
            );
            assert_eq!(store.defs(None).as_ref(), Some(actual));
            assert_eq!(head.commits.checked_add(1), Some(store.ledger_ok().commits));
        }
        (Err(preview), Err(actual)) => {
            assert_eq!(format!("{preview:?}"), format!("{actual:?}"));
            assert_eq!(store.ledger_ok(), head, "refusal changed the ledger");
            assert_eq!(
                store.defs(None),
                active,
                "refusal changed active definitions"
            );
        }
        _ => panic!("preview {checked:?} disagrees with install {installed:?}"),
    }
    installed
}

fn assert_migration<E: SqlEngine>(
    store: &mut CellStore<E>,
    candidate: &Model,
    version: u64,
    at: u64,
    allowed: bool,
) {
    let before = store.read().dump().expect("before migration");
    let result = check_and_install(store, candidate, version, at);
    if allowed {
        result.expect("compatible candidate installs");
    } else {
        assert_mig_refused(result);
        assert_eq!(store.read().dump().expect("after refusal"), before);
    }
}

fn fact(object_type: &str, key: &str, values: &[(&str, Value)]) -> FactWriteRow {
    put_row(
        object_type,
        key,
        values
            .iter()
            .map(|(key, value)| ((*key).into(), value.clone()))
            .collect(),
    )
}

fn seed_batch(
    store: &mut CellStore,
    at: u64,
    world: &str,
    writes: Vec<FactWriteRow>,
    links: Vec<LinkChange>,
) {
    store
        .commit(&CommitBatch {
            world: world.into(),
            scope: SCOPE.into(),
            logical_time: at,
            writes,
            links,
            ..CommitBatch::default()
        })
        .expect("fixture batch commits");
}

fn keyed_item(property: &str, key_name: &str) -> Model {
    let mut definition = json!({"name":ITEM, "properties":[{"id":"name","type":{"kind":"text"}}],
        "identity":[{"name":key_name,"properties":[property]}]});
    if property == "rank" {
        definition["properties"]
            .as_array_mut()
            .expect("properties")
            .push(json!({"id":"rank","type":{"kind":"integer"},"default":"5"}));
    }
    model_from_json(vec![definition])
}

fn typed_link(ty: &str, role: &str, source: &str, target: &str, target_type: &str) -> LinkChange {
    LinkChange::Add {
        object_type: ty.into(),
        link: role.into(),
        source: source.into(),
        target: target.into(),
        target_type: Some(target_type.into()),
        values: BTreeMap::new(),
    }
}

#[test]
fn live_type_link_key_lifecycle_and_unit_removals_are_refused() {
    let with_link = link_enum_model(&["lead"]);
    let mut objects = model(false).definitions_snapshot().object_types;
    objects.push(
        serde_json::from_value(
            json!({"name":"defs.Other","properties":[{"id":"name","type":{"kind":"text"}}]}),
        )
        .expect("other type"),
    );
    let two_types = Model::from_definitions(&objects, &[]).expect("two types");
    let cases = [
        (
            two_types,
            model(false),
            vec![put_type("defs.Other", "other-1", "other", None)],
            vec![],
        ),
        (
            model(false),
            model_from_json(vec![]),
            vec![put("one", None)],
            vec![],
        ),
        (
            with_link,
            model(false),
            vec![put("one", None), put_type(ITEM, "item-2", "two", None)],
            vec![link_role("lead")],
        ),
        (
            keyed_item("name", "binding_property_name"),
            model(false),
            vec![put("one", None)],
            vec![],
        ),
        (
            lifecycle_model(false),
            lifecycle_model(true),
            vec![fact(
                "defs.Child",
                "child-1",
                &[
                    ("name", Value::from("Child")),
                    ("status", Value::from("active")),
                ],
            )],
            vec![],
        ),
        (
            decimal_unit_model("kg"),
            decimal_unit_model("g"),
            vec![fact(
                ITEM,
                "item-1",
                &[
                    ("name", Value::from("Weight")),
                    ("amount", integer_value(100)),
                ],
            )],
            vec![],
        ),
    ];
    let mut diagnostics = Vec::new();
    for (original, candidate, writes, links) in cases {
        let mut store = seeded(&original, "original");
        seed_batch(&mut store, 2, MAIN_WORLD, writes, links);
        let before = store.read().dump().expect("live data");
        let error =
            check_and_install(&mut store, &candidate, 1, 3).expect_err("live migration refuses");
        assert!(matches!(error, CellError::DefinitionMigrationRefused(_)));
        assert_eq!(store.read().dump().expect("refused migration"), before);
        diagnostics.push(error.to_string());
    }
    expect![[r#"
        definitions migration refused: removing object type `defs.Other` would orphan stored rows
        definitions migration refused: removing object type `defs.Item` would orphan stored rows
        definitions migration refused: removing link `defs.Item.next` would orphan stored rows
        definitions migration refused: removing index `o:defs.Item/key:binding_property_name` requires an empty table `o:defs.Item`
        definitions migration refused: stored value violates candidate contract for `defs.Child.status`: TypeMismatch("enum")
        definitions migration refused: stored value violates candidate contract for `defs.Item.amount`: Unsupported("decimal unit changed from Some(UnitRef { system: Ucum, code: \"kg\" }) to Some(UnitRef { system: Ucum, code: \"g\" }); stored value needs an explicit conversion")"#]].assert_eq(&diagnostics.join("\n"));
}

fn link_role(value: &str) -> LinkChange {
    LinkChange::Add {
        object_type: ITEM.into(),
        link: "next".into(),
        source: "item-1".into(),
        target: "item-2".into(),
        target_type: None,
        values: [("role".into(), Value::from(value))].into(),
    }
}

#[test]
fn first_install_requires_a_legacy_link_and_narrowing_requires_the_endpoint_type() {
    let required = required_link_model();
    for present in [false, true] {
        let mut store = CellStore::open_in_memory(required.clone()).expect("legacy");
        seed_batch(
            &mut store,
            1,
            MAIN_WORLD,
            vec![
                put_type("defs.Source", "src", "source", None),
                put_type("defs.Target", "dst", "target", None),
            ],
            present
                .then(|| typed_link("defs.Source", "target", "src", "dst", "defs.Target"))
                .into_iter()
                .collect(),
        );
        assert_migration(&mut store, &required, 0, 2, present);
    }

    let original = interface_link_model(true, true);
    for customer in [false, true] {
        for other in [false, true] {
            let candidate = interface_link_model(customer, other);
            for (endpoint, allowed) in [
                (None, true),
                (Some("crm.Customer"), customer),
                (Some("crm.Other"), other),
            ] {
                let mut store = seeded(&original, "wide");
                if let Some(ty) = endpoint {
                    seed_batch(
                        &mut store,
                        2,
                        MAIN_WORLD,
                        vec![
                            put_type("crm.Customer", "same", "customer", None),
                            put_type("crm.Other", "same", "other", None),
                            put_type("sales.Order", "order", "order", None),
                        ],
                        vec![typed_link("sales.Order", "customer", "order", "same", ty)],
                    );
                }
                assert_migration(&mut store, &candidate, 1, 3, allowed);
            }
        }
    }
}

#[test]
fn enum_narrowing_checks_every_storage_layout_and_first_install() {
    type EnumModel = fn(&[&str]) -> Model;
    let layouts: [(EnumModel, &str, bool); 3] = [
        (enum_model, ITEM, false),
        (inherited_enum_model, "defs.Child", false),
        (overflow_enum_model, ITEM, true),
    ];
    for (build, ty, overflow) in layouts {
        let original = build(&["open", "closed"]);
        let candidate = build(&["open"]);
        assert_eq!(
            original
                .schema()
                .object_table(if ty == "defs.Child" { "defs.Base" } else { ty })
                .expect("enum table")
                .columns
                .iter()
                .find(|col| col.property.as_str() == "status")
                .expect("status")
                .column
                .is_none(),
            overflow
        );
        for installed in [false, true] {
            for value in ["open", "closed"] {
                let mut store = CellStore::open_in_memory(original.clone()).expect("store");
                if installed {
                    store.inst(&original, "wide", 1, Some(0));
                }
                let row = || {
                    fact(
                        ty,
                        "enum",
                        &[
                            ("name", Value::from("enum")),
                            ("status", Value::from(value)),
                        ],
                    )
                };
                store.put_at(row(), 2);
                assert_migration(
                    &mut store,
                    &candidate,
                    u64::from(installed),
                    3,
                    value == "open",
                );
                assert_eq!(
                    store
                        .obj(MAIN_WORLD, ty, "enum")
                        .expect("enum remains")
                        .values
                        .get("status"),
                    Some(&Value::from(value))
                );
                if value == "closed" {
                    assert!(matches!(
                        store.put_at(row(), 4),
                        CommitOutcome::Committed(_)
                    ));
                }
            }
        }
    }
    for value in ["lead", "contributor"] {
        let original = link_enum_model(&["lead", "contributor"]);
        let mut store = seeded(&original, "wide");
        seed_batch(
            &mut store,
            2,
            MAIN_WORLD,
            vec![put("one", None), put_type(ITEM, "item-2", "two", None)],
            vec![link_role(value)],
        );
        assert_migration(
            &mut store,
            &link_enum_model(&["lead"]),
            1,
            3,
            value == "lead",
        );
    }
}

#[test]
fn live_owned_collections_allow_only_bound_widening() {
    use serde_json::Value as Json;

    let plain = parent_rows_migration_model(false);
    let owned = parent_rows_migration_model(true);
    let changed = |max_rows, cascades| {
        let mut snapshot = owned.definitions_snapshot();
        let collection = snapshot
            .object_types
            .iter_mut()
            .flat_map(|ty| &mut ty.owned_collections)
            .next()
            .expect("lines collection");
        collection.max_rows = norn_ir::WholeNumber(max_rows);
        collection.cascade_on_parent_delete = cascades;
        Model::from_snapshot(&snapshot).expect("changed owned model")
    };
    let parent = || {
        fact(
            "defs.Parent",
            "parent-1",
            &[("title", Value::from("order"))],
        )
    };
    let line = || {
        fact(
            "defs.Line",
            "line-1",
            &[
                ("row_id", Value::from("line-1")),
                ("idx", integer_value(1)),
                ("label", Value::from("line")),
            ],
        )
    };
    let manifest = || {
        fact(
            OWNED_ROWS_TYPE,
            "manifest",
            &[
                ("parentType", Value::from("defs.Parent")),
                ("parentKey", Value::from("parent-1")),
                ("collectionId", Value::from("lines")),
                (
                    "rowIds",
                    Value::from_json(Json::Array(vec![])).expect("empty rows"),
                ),
            ],
        )
    };
    for preexisting in [false, true] {
        let mut store = seeded(&plain, "plain");
        if preexisting {
            store.put_at(line(), 2);
        }
        assert_migration(&mut store, &owned, 1, 3, !preexisting);
    }
    for with_rows in [false, true] {
        let mut store = seeded(&owned, "owned");
        let (child, links) = if with_rows {
            (
                line(),
                vec![typed_link(
                    "defs.Parent",
                    "lines",
                    "parent-1",
                    "line-1",
                    "defs.Line",
                )],
            )
        } else {
            (manifest(), vec![])
        };
        seed_batch(&mut store, 2, MAIN_WORLD, vec![parent(), child], links);
        assert_migration(&mut store, &plain, 1, 3, false);
        assert_migration(&mut store, &changed(20, true), 1, 4, true);
        assert_migration(&mut store, &changed(10, true), 2, 5, false);
        assert_migration(&mut store, &changed(20, false), 2, 5, false);
        if with_rows {
            assert!(store.obj(MAIN_WORLD, "defs.Line", "line-1").is_some());
        }
    }
}

#[test]
fn unique_key_migration_refuses_duplicates_after_backfill() {
    for property in ["name", "rank"] {
        for same in [false, true] {
            let mut store = seeded(&model(false), "no-key");
            store.put_at(put("first", None), 2);
            store.put_at(
                put_type(ITEM, "two", if same { "first" } else { "second" }, None),
                3,
            );
            assert_migration(
                &mut store,
                &keyed_item(property, "new_key"),
                1,
                4,
                !same && property == "name",
            );
        }
    }
}

fn interface_parent_candidates() -> (Model, Model, norn_ir::InvariantOwner) {
    let parent: InterfaceDef = serde_json::from_value(json!({"name":"defs.ParentTotal",
        "properties":[{"id":"total","type":{"kind":"integer"}}],
        "invariants":[{"id":"non_negative_total","expression":"self.total >= 0","message":"nonnegative"}]}))
        .expect("parent interface");
    let mut snapshot = interface_total_invariant_model(false).definitions_snapshot();
    snapshot.interfaces.push(parent.clone());
    let original = Model::from_snapshot(&snapshot).expect("old interfaces");
    snapshot.interfaces[0].extends = vec![parent.name.clone()];
    let candidate = Model::from_snapshot(&snapshot).expect("candidate interfaces");
    assert_ne!(original.model_hash(), candidate.model_hash());
    (
        original,
        candidate,
        norn_ir::InvariantOwner::Interface(parent.name),
    )
}

fn assert_invariant_result(
    result: Result<InstalledDefinitionSet, CellError>,
    world: &str,
    ty: &str,
    id: &str,
) -> norn_cell::error::DefinitionInvariantFinding {
    let Err(CellError::DefinitionInvariantViolation {
        mut violations,
        truncated: false,
    }) = result
    else {
        panic!("expected an untruncated invariant refusal, got {result:?}");
    };
    assert_eq!(violations.len(), 1);
    let finding = violations.pop().expect("single finding");
    assert_eq!(
        (
            &*finding.object.world,
            &*finding.object.object_type,
            &*finding.object.id
        ),
        (world, ty, id)
    );
    assert_eq!(finding.outcome, norn_ir::DataQualityOutcome::NotSatisfied);
    finding
}

#[test]
fn candidate_invariants_validate_concrete_inherited_and_interface_values() {
    use hegel::generators as gs;
    hegel::hegel(|tc| {
        let amount = tc.draw(gs::integers::<i64>().min_value(1).max_value(999));
        let (old_parent, new_parent, parent_owner) = interface_parent_candidates();
        let routes = [
            (
                total_invariant_model(true, None, false),
                total_invariant_model(true, None, true),
                MAIN_WORLD,
                ITEM,
                None,
            ),
            (
                inherited_total_invariant_model(false),
                inherited_total_invariant_model(true),
                MAIN_WORLD,
                "defs.Child",
                None,
            ),
            (
                interface_total_invariant_model(false),
                interface_total_invariant_model(true),
                "simulation-17",
                ITEM,
                None,
            ),
            (old_parent, new_parent, MAIN_WORLD, ITEM, Some(parent_owner)),
        ];
        for (original, candidate, world, ty, owner) in routes {
            for total in [amount.checked_neg().expect("bounded amount"), 0, amount] {
                let mut store = seeded(&original, "unconstrained");
                seed_batch(
                    &mut store,
                    2,
                    world,
                    vec![put_total(ty, "item-1", total)],
                    vec![],
                );
                let result = check_and_install(&mut store, &candidate, 1, 3);
                if total < 0 {
                    let finding = assert_invariant_result(result, world, ty, "item-1");
                    assert_eq!(finding.id.as_str(), "non_negative_total");
                    if let Some(owner) = &owner {
                        assert_eq!(&finding.owner, owner);
                    }
                } else {
                    assert_eq!(result.expect("nonnegative row").version, 2);
                }
            }
        }
    });
}

#[test]
fn first_install_checks_defaults_and_changed_invariants_check_temporal_contracts() {
    let original = total_invariant_model(false, None, false);
    let mut diagnostics = Vec::new();
    for default in [-1, 1] {
        let candidate = total_invariant_model(true, Some(default), true);
        let mut store = CellStore::open_in_memory(original.clone()).expect("legacy");
        store.put_at(put("legacy", None), 1);
        let result = check_and_install(&mut store, &candidate, 0, 2);
        if default < 0 {
            let finding = assert_invariant_result(result, MAIN_WORLD, ITEM, "item-1");
            assert_eq!(finding.id.as_str(), "non_negative_total");
            diagnostics.push(format!("{}: {}", finding.id.as_str(), finding.message));
            assert!(
                !store
                    .obj(MAIN_WORLD, ITEM, "item-1")
                    .expect("legacy row")
                    .values
                    .contains_key("total")
            );
            assert_eq!(
                store
                    .inst(
                        &total_invariant_model(true, Some(1), true),
                        "retry",
                        3,
                        Some(0)
                    )
                    .version,
                1
            );
        }
        let row = store.obj(MAIN_WORLD, ITEM, "item-1").expect("legacy row");
        assert_eq!(row.values.get("total").and_then(Value::as_i64), Some(1));
    }
    for (date, allowed) in [("2025-02-29", false), ("2024-02-29", true)] {
        let mut store = seeded(&temporal_contract_model(false), "temporal");
        store.put_at(
            fact(
                ITEM,
                "item-1",
                &[
                    ("name", Value::from("Item")),
                    ("service_date", Value::from(date)),
                ],
            ),
            2,
        );
        let result = check_and_install(&mut store, &temporal_contract_model(true), 1, 3);
        if allowed {
            assert_eq!(result.expect("valid leap day").version, 2);
        } else {
            let finding = assert_invariant_result(result, MAIN_WORLD, ITEM, "item-1");
            assert_eq!(finding.id.as_str(), "$property.service_date");
            diagnostics.push(format!("{}: {}", finding.id.as_str(), finding.message));
        }
    }
    expect![[r"
        non_negative_total: total must be non-negative
        $property.service_date: property `service_date` must be a valid date"]]
    .assert_eq(&diagnostics.join("\n"));
}

#[test]
fn unchanged_empty_and_quality_invariants_do_not_scan_legacy_rows() {
    let original = total_invariant_model(true, None, false);
    let with_invariant = total_invariant_model(true, None, true);
    for unchanged in [false, true] {
        let (original, mut objects) = if unchanged {
            (
                with_invariant.clone(),
                with_invariant.definitions_snapshot().object_types,
            )
        } else {
            (
                original.clone(),
                original.definitions_snapshot().object_types,
            )
        };
        let other = if unchanged {
            json!({"name":"defs.Added"})
        } else {
            json!({"name":"defs.Added", "extends":ITEM,
                "invariants":[{"id":"non_negative_total","expression":"self.total >= 0","message":"nonnegative"}]})
        };
        objects.push(serde_json::from_value(other).expect("new type"));
        let candidate = Model::from_definitions(&objects, &[]).expect("new type model");
        let mut store = seeded(&original, "old");
        store.put_at(put_total(ITEM, "known-bad", -1), 2);
        assert_eq!(
            check_and_install(&mut store, &candidate, 1, 3)
                .expect("unaffected legacy row")
                .version,
            2
        );
    }
    let mut store = seeded(&model(false), "old");
    seed_batch(
        &mut store,
        2,
        MAIN_WORLD,
        named_rows(4097, "legacy"),
        vec![],
    );
    let quality = name_quality_invariant_model("false");
    assert_eq!(
        check_and_install(&mut store, &quality, 1, 3)
            .expect("quality isn't a migration gate")
            .version,
        2
    );
    assert!(store.obj(MAIN_WORLD, ITEM, "row-0").is_some());
}

fn named_rows(count: usize, name: &str) -> Vec<FactWriteRow> {
    (0..count)
        .map(|i| put_type(ITEM, &format!("row-{i}"), name, None))
        .collect()
}

#[test]
fn candidate_invariant_validation_has_global_finding_row_and_fuel_limits() {
    use norn_cell::error::DefinitionInvariantBudget::{Fuel, Rows};
    for (rows, length, expression) in [
        (35, 1, "false"),
        (4_096, 1, "true"),
        (4_097, 1, "true"),
        (128, 10_000, "len(self.name) >= 0"),
    ] {
        let mut store = seeded(&model(false), "unconstrained");
        seed_batch(
            &mut store,
            2,
            MAIN_WORLD,
            named_rows(rows, &"n".repeat(length)),
            vec![],
        );
        let result = check_and_install(&mut store, &name_invariant_model(expression), 1, 3);
        match rows {
            35 => assert!(
                matches!(result, Err(CellError::DefinitionInvariantViolation { violations, truncated: true }) if violations.len() == 32)
            ),
            4_096 => assert_eq!(result.expect("exact row budget").version, 2),
            4_097 => assert!(matches!(
                result,
                Err(CellError::DefinitionInvariantBudgetExceeded {
                    resource: Rows,
                    limit: 4_096,
                    scanned: 4_096,
                    object: None
                })
            )),
            _ => assert!(
                matches!(result, Err(CellError::DefinitionInvariantBudgetExceeded {
                resource: Fuel, limit: 1_000_000, scanned, object: Some(_)
            }) if scanned <= 128)
            ),
        }
    }
}

fn item_fields(extra: usize) -> impl Iterator<Item = serde_json::Value> {
    std::iter::once(json!({"id":"name","type":{"kind":"text"}})).chain(overflow_fields(extra))
}

fn overflow_fields(count: usize) -> impl Iterator<Item = serde_json::Value> {
    (0..count).map(|index| json!({"id":format!("field_{index}"),"type":{"kind":"text"},"constraints":{"nullable":true}}))
}

#[test]
fn scalar_record_and_temporal_defaults_survive_column_and_overflow_backfill() {
    let record = json!({"id":"zz_record","type":{"kind":"record","members":[{"id":"amount","type":{"kind":"decimal","scale":2}}]},"constraints":{"nullable":true},"default":{"amount":"1.25"}});
    let timestamp = json!({"id":"occurred_at","type":{"kind":"timestamp","timezone":"utc"},"default":"2024-02-29T12:30:00+02:30"});
    for extra_fields in [0, 110] {
        let properties = || item_fields(extra_fields);
        let original = model_from_json(vec![item_type(properties().collect())]);
        let candidate = model_from_json(vec![item_type(
            properties()
                .chain([
                    timestamp.clone(),
                    record.clone(),
                    json!({"id":"tag","type":{"kind":"text"},"default":"backfilled"}),
                    json!({"id":"enabled","type":{"kind":"boolean"},"default":true}),
                ])
                .collect(),
        )]);
        let table = candidate.schema().object_table(ITEM).expect("item table");
        let mut store = seeded(&original, "before-defaults");
        store.put_at(put("original", None), 2);
        check_and_install(&mut store, &candidate, 1, 3).expect("backfilled defaults");
        let row = store
            .obj(MAIN_WORLD, ITEM, "item-1")
            .expect("backfilled object");
        for (id, value) in [
            ("occurred_at", Value::from("2024-02-29T10:00:00Z")),
            (
                "zz_record",
                Value::from_json_text(r#"{"amount":1.25}"#).expect("exact record"),
            ),
            ("tag", Value::from("backfilled")),
            ("enabled", Value::Bool(true)),
        ] {
            let column = table
                .columns
                .iter()
                .find(|c| c.property.as_str() == id)
                .expect("default column");
            assert_eq!(column.column.is_none(), extra_fields > 0);
            assert_eq!(row.values.get(id), Some(&value));
        }
        store.put_at(
            fact(
                ITEM,
                "item-1",
                &[
                    ("name", Value::from("original")),
                    ("enabled", Value::Bool(false)),
                ],
            ),
            4,
        );
        assert_eq!(
            store
                .obj(MAIN_WORLD, ITEM, "item-1")
                .expect("updated object")
                .values
                .get("enabled"),
            Some(&Value::Bool(false))
        );
    }
}

#[test]
fn first_overflow_backfill_keeps_rowid_aliases_and_nullable_values() {
    let mut store = seeded(&rowid_overflow_model(false), "before-overflow");
    store.put_at(put("rowid-shadow", None), 2);
    check_and_install(&mut store, &rowid_overflow_model(true), 1, 3).expect("first overflow");
    let row = store
        .obj(MAIN_WORLD, ITEM, "item-1")
        .expect("backfilled object");
    for (id, value) in [
        ("rowid", Value::from("property-rowid")),
        ("enabled", Value::Bool(true)),
        ("extra", Value::Null),
    ] {
        assert_eq!(row.values.get(id), Some(&value));
    }
}

fn concrete_defaults(non_root: bool, overflow: bool, defaults: Option<(i64, i64)>) -> Model {
    let mut types = Vec::new();
    let mut properties = vec![json!({"id":"name","type":{"kind":"text"}})];
    if overflow {
        properties.extend(overflow_fields(110));
    }
    let mut child = json!({"name":"defs.Child","extends":"defs.Base"});
    if let Some((base, child_total)) = defaults {
        properties.extend([
            json!({"id":"total","type":{"kind":"integer"},"default":base.to_string()}),
            json!({"id":"note","type":{"kind":"text"},"constraints":{"nullable":true}}),
        ]);
        child["properties"] = json!([
            {"id":"total","type":{"kind":"integer"},"default":child_total.to_string()},
            {"id":"note","type":{"kind":"text"},"constraints":{"nullable":true},"default":"child"}
        ]);
        child["invariants"] = json!([
            {"id":"child_total","expression":format!("self.total == {child_total}"),"message":"child total"}
        ]);
    }
    let mut owner = json!({"name":"defs.Base","properties":properties});
    if non_root {
        types.push(json!({"name":"defs.Root"}));
        owner["extends"] = json!("defs.Root");
    }
    if defaults.is_some() && !overflow {
        owner["identity"] = json!([{"name":"by_total","properties":["total"]}]);
    }
    types.extend([owner, child]);
    model_from_json(types)
}

#[test]
fn migration_matches_concrete_create_defaults() {
    use hegel::generators as gs;
    hegel::hegel(|tc| {
        let base = tc.draw(gs::integers::<i64>().min_value(1).max_value(999));
        let child = base.checked_add(11).expect("distinct defaults");
        for non_root in [false, true] {
            for overflow in [false, true] {
                let original = concrete_defaults(non_root, overflow, None);
                let candidate = concrete_defaults(non_root, overflow, Some((base, child)));
                let mut migrated = seeded(&original, "before-defaults");
                let mut fresh = seeded(&candidate, "fresh-defaults");
                let cases = [
                    ("defs.Base", "base", base, None),
                    ("defs.Child", "child", child, Some("child")),
                ];
                for ((ty, id, _, _), time) in cases.into_iter().zip([2, 3]) {
                    migrated.put_at(put_type(ty, id, id, None), time);
                    fresh.put_at(put_type(ty, id, id, None), time);
                }
                check_and_install(&mut migrated, &candidate, 1, 4)
                    .expect("distinct concrete defaults");
                for (ty, id, total, note) in cases {
                    let row = migrated.obj(MAIN_WORLD, ty, id).expect("migrated row");
                    assert_eq!(
                        row.values,
                        fresh.obj(MAIN_WORLD, ty, id).expect("created row").values
                    );
                    assert_eq!(row.values.get("total").and_then(Value::as_i64), Some(total));
                    assert_eq!(row.values.get("note").and_then(Value::as_str), note);
                }
            }
        }
    });
}

fn graph_chain(ty: &str, edges: usize) -> (Vec<FactWriteRow>, Vec<LinkChange>) {
    let writes = (0..=edges)
        .map(|i| put_type(ty, &i.to_string(), "node", None))
        .collect();
    let ids = (0..=edges).map(|i| i.to_string()).collect::<Vec<_>>();
    let links = ids
        .windows(2)
        .map(|pair| add_link(ty, "parent", &pair[0], &pair[1]))
        .collect();
    (writes, links)
}

#[test]
fn acyclic_migration_proves_the_affected_role_across_worlds_within_budget() {
    use hegel::generators as gs;
    hegel::hegel(|tc| {
        let edges = tc.draw(gs::integers::<usize>().min_value(1).max_value(10));
        let original = hierarchy_model(false);
        let candidate = hierarchy_model(true);
        for world in [MAIN_WORLD, "world-branch"] {
            for cyclic in [false, true] {
                let mut store = seeded(&original, "before");
                let (writes, mut links) = graph_chain("defs.TreeNode", edges);
                if cyclic {
                    links.push(hierarchy_link(&edges.to_string(), "0"));
                }
                seed_batch(&mut store, 2, world, writes, links);
                let before = store.read().dump().expect("unconstrained graph");
                let result = check_and_install(&mut store, &candidate, 1, 3);
                if cyclic {
                    assert!(
                        matches!(result, Err(CellError::DefinitionMigrationRefused(message)) if message.contains("cycle"))
                    );
                    assert_eq!(store.read().dump().expect("unchanged graph"), before);
                } else {
                    assert_eq!(result.expect("chain admits").version, 2);
                }
            }
        }
    });
}

#[test]
fn acyclicity_budget_ignores_large_graphs_of_an_unrelated_role_owner() {
    let hierarchy = |acyclic| {
        model_from_json(vec![
            json!({"name":"defs.A","properties":[{"id":"name","type":{"kind":"text"}}],
                "links":[{"id":"parent","target":"defs.A","acyclic":acyclic,"cardinality":{"to":"one","from":"many"}}]}),
            json!({"name":"defs.B","properties":[{"id":"name","type":{"kind":"text"}}],
                "links":[{"id":"parent","target":"defs.B","cardinality":{"to":"one","from":"many"}}]}),
        ])
    };
    for ty in ["defs.A", "defs.B"] {
        let mut store = seeded(&hierarchy(false), "before");
        let (writes, links) = graph_chain(ty, 4097);
        seed_batch(&mut store, 2, MAIN_WORLD, writes, links);
        let before = store.read().dump().expect("unconstrained graph");
        let result = check_and_install(&mut store, &hierarchy(true), 1, 3);
        if ty == "defs.A" {
            assert!(
                matches!(result, Err(CellError::DefinitionMigrationRefused(message)) if message.contains("4,096-row"))
            );
            assert_eq!(store.read().dump().expect("unchanged graph"), before);
        } else {
            assert_eq!(result.expect("empty affected graph").version, 2);
        }
    }
}

fn additivity_migration_model(integer: bool, scale: u64, additive: bool) -> Model {
    let mut snapshot = model(false).definitions_snapshot();
    let additivity = if additive {
        norn_ir::PropertyAdditivity::Additive {}
    } else {
        norn_ir::PropertyAdditivity::Undeclared {}
    };
    let kind = if integer {
        norn_ir::PropertyType::Integer { additivity }
    } else {
        norn_ir::PropertyType::Decimal {
            scale: norn_ir::WholeNumber(scale),
            additivity,
            rounding: None,
            unit: None,
            currency_source: None,
            per_unit: None,
            unit_source: Vec::new(),
        }
    };
    snapshot.object_types[0].properties.push(norn_ir::Property {
        id: norn_ir::PropertyId("amount".into()),
        property_type: kind,
        protected: false,
        origin: None,
        immutable_after_create: false,
        description: None,
        constraints: norn_ir::PropertyConstraints::default(),
        default: None,
        markings: vec![],
        computed: None,
    });
    Model::from_snapshot(&snapshot).expect("numeric model")
}

#[test]
fn additivity_only_skips_the_scan_but_value_narrowing_requires_a_proof() {
    for (integer, scale, allowed) in [(true, 3, true), (false, 3, true), (false, 2, false)] {
        let original = additivity_migration_model(integer, 3, false);
        let candidate = additivity_migration_model(integer, scale, true);
        let mut store = seeded(&original, "non-additive");
        let rows = (0..4097)
            .map(|i| {
                fact(
                    ITEM,
                    &format!("row-{i}"),
                    &[("name", Value::from("item")), ("amount", integer_value(1))],
                )
            })
            .collect();
        seed_batch(&mut store, 2, MAIN_WORLD, rows, vec![]);
        let result = check_and_install(&mut store, &candidate, 1, 3);
        if allowed {
            assert_eq!(
                result.expect("aggregation change skips value scan").version,
                2
            );
        } else {
            assert!(
                matches!(result, Err(CellError::DefinitionMigrationRefused(message)) if message.contains("4,096-row migration scan limit"))
            );
        }
    }
}

fn governing_law_input(expression: &str, at: u64) -> (Model, InstalledDefinitionInput) {
    let plain = model(false);
    let mut input = install_input("governing-laws", at, &plain);
    let mut artifacts: Vec<norn_ir::ArtifactEnvelope> =
        serde_json::from_str(&input.canonical_set).expect("artifacts");
    artifacts.push(serde_json::from_value(json!({ "irVersion":"0.1", "artifactId":"defs.name.law", "kind":"law", "namespace":"defs", "name":"name", "version":"0.1.0", "lifecycle":"draft", "scope":{"orgId":"org_demo", "environmentId":"dev"}, "dependencies":[{"artifactId":"defs.Item.entity", "kind":"entity", "version":"0.1.0", "required":true}], "provenance":{"source":"authoring_sdk"}, "payload":{ "lawVersion":"0.1", "id":"defs.name", "owner":"defs.controls", "severity":"error", "rationale":"Observed names meet the declared contract", "provenance":{"source":"authoring_sdk"}, "subject":"defs.Item", "scope":{"root":{"kind":"entity", "id":"defs.Item"}, "objectTypes":["defs.Item"]}, "modality":{"kind":"always"}, "response":{"kind":"predicate", "expression":expression} } })).expect("law"));
    let findings = norn_checker::check_artifact_set(
        &artifacts,
        &norn_checker::EntityArtifactSetContext {
            registry: &std::collections::BTreeSet::new(),
            base: &[],
            tenant: None,
        },
    );
    assert_eq!(findings, [], "{findings:?}");
    input.canonical_set = String::from_utf8(
        norn_ir::canonical::canonical_json_of(&artifacts).expect("canonical set"),
    )
    .expect("UTF8");
    (
        plain
            .with_governing_laws(&artifacts)
            .expect("retained laws"),
        input,
    )
}

#[test]
fn retained_law_history_tracks_admitted_versions_and_refuses_substitution() {
    use hegel::generators as gs;
    hegel::hegel(|tc| {
        let values = tc.draw(
            gs::vecs(gs::integers::<u16>().max_value(999))
                .min_size(2)
                .max_size(5),
        );
        let mut store = CellStore::open_in_memory(model(false)).expect("store");
        let mut retained = Vec::new();
        for (version, value) in (1u64..).zip(values) {
            let (candidate, input) =
                governing_law_input(&format!("self.name != 'bad-{version}-{value}'"), version);
            let accepted_laws = candidate.governing_laws(ITEM).expect("direct laws");
            let snapshot = candidate.definitions_snapshot();
            let decoded = serde_json::from_slice(&serde_json::to_vec(&snapshot).expect("encode"))
                .expect("decode");
            let restored = Model::from_snapshot(&decoded).expect("restore");
            assert_eq!(restored.model_hash(), candidate.model_hash());
            assert_eq!(
                restored.governing_laws(ITEM).expect("restored laws"),
                accepted_laws
            );

            let (substituted, _) =
                governing_law_input(&format!("self.name != 'other-{value}'"), version);
            assert_ne!(substituted.model_hash(), candidate.model_hash());
            assert_eq!(substituted.ddl_hash(), candidate.ddl_hash());
            let previous = version.checked_sub(1).expect("previous version");
            let before = store.ledger_ok();
            let active = store.defs(None);
            for wrong in [model(false), substituted] {
                assert!(matches!(
                    store.install_definitions(wrong, input.clone(), Some(previous), SCOPE),
                    Err(CellError::DefinitionReceiptInvalid(_) | CellError::LegacyLawSnapshot)
                ));
                assert_eq!(store.ledger_ok(), before);
                assert_eq!(store.defs(None), active);
            }
            let installed = store
                .install_definitions(candidate, input, Some(previous), SCOPE)
                .expect("matching laws");
            assert_eq!(installed.version, version);
            retained.push((version, accepted_laws));
            for (pinned, expected) in &retained {
                assert_eq!(
                    &store
                        .read()
                        .governing_laws_at(*pinned, ITEM)
                        .expect("retained laws"),
                    expected
                );
            }
            assert!(store.read().governing_laws_at(99, ITEM).is_err());
        }
    });
}

#[test]
fn law_interface_inherited_scope_governs_and_effective_scopes_refuse_until_b2() {
    let (model, _) = governing_law_input("self.name != 'bad'", 1);
    let mut snapshot = model.definitions_snapshot();
    snapshot.object_types.push(
        serde_json::from_value(json!({"name":"defs.Child", "extends":"defs.Item"})).expect("child"),
    );
    let inherited = Model::from_snapshot(&snapshot).expect("snapshot");
    assert_eq!(
        inherited
            .governing_laws("defs.Child")
            .expect("LAW-INTERFACE-1: the supertype law governs its subtype"),
        inherited.governing_laws("defs.Item").expect("direct scope")
    );
    let mut mixed = serde_json::to_value(&snapshot.law_artifacts[0]).expect("law");
    mixed["payload"]["scope"]["objectTypes"] = json!(["defs.Item", "defs.Child"]);
    let mut mixed_snapshot = snapshot.clone();
    mixed_snapshot.law_artifacts[0] = serde_json::from_value(mixed).expect("mixed scope");
    let refusal = Model::from_snapshot(&mixed_snapshot)
        .expect("model")
        .governing_laws("defs.Child")
        .expect_err("mixed scope");
    assert!(matches!(refusal, CellError::UnsupportedLawScope { .. }));
    assert!(
        refusal
            .to_string()
            .contains("core.laws.unsupported_semantics")
    );
    let mut artifact = serde_json::to_value(&snapshot.law_artifacts[0]).expect("law");
    artifact["payload"]["scope"]["root"] = json!({"kind":"app", "id":"defs"});
    snapshot.law_artifacts[0] = serde_json::from_value(artifact).expect("effective scope");
    assert!(matches!(
        Model::from_snapshot(&snapshot)
            .expect("model")
            .governing_laws("defs.Item"),
        Err(CellError::UnsupportedLawScope { .. })
    ));
}

type LawPatchFn = fn(&mut serde_json::Value);

#[test]
fn install_refuses_unsupported_law_scope_and_modality_even_with_zero_live_rows() {
    let (base, base_input) = governing_law_input("self.name != 'bad'", 1);
    let mut store = CellStore::open_in_memory(base.clone()).expect("store");
    store
        .install_definitions(base, base_input, Some(0), "org_demo/dev")
        .expect("v1");

    let patches: [(&str, LawPatchFn); 2] = [
        ("app_root", |law| {
            law["payload"]["scope"]["root"] = json!({"kind": "app", "id": "defs"});
        }),
        ("eventually_modality", |law| {
            law["payload"]["modality"] = json!({"kind": "eventually"});
        }),
    ];
    for (label, patch) in patches {
        let (candidate, mut input) = governing_law_input("self.name != 'bad'", 2);
        let mut artifacts: Vec<serde_json::Value> =
            serde_json::from_str(&input.canonical_set).expect("artifacts");
        let law = artifacts
            .iter_mut()
            .find(|a| a["kind"] == "law")
            .expect("law");
        patch(law);
        let envelopes: Vec<norn_ir::ArtifactEnvelope> =
            serde_json::from_value(serde_json::Value::Array(artifacts)).expect("envelopes");
        input.canonical_set = String::from_utf8(
            norn_ir::canonical::canonical_json_of(&envelopes).expect("canonical set"),
        )
        .expect("UTF8");
        let patched_model = candidate
            .with_governing_laws(&envelopes)
            .expect("patched model");
        let err = store
            .install_definitions(patched_model, input, Some(1), "org_demo/dev")
            .expect_err("unsupported candidate law must refuse upfront on empty cell");
        let CellError::DefinitionLawRefused {
            checked: 0,
            findings,
            ..
        } = err
        else {
            panic!("{label}: expected upfront DefinitionLawRefused with checked=0, got {err:?}");
        };
        assert!(
            findings
                .iter()
                .any(|finding| finding.message.contains("core.laws.unsupported_semantics")),
            "{label}: expected core.laws.unsupported_semantics in findings, got {findings:?}"
        );
    }
}

#[test]
fn historical_identity_survives_removed_and_reparented_types() {
    for old_is_a in [false, true] {
        for unrelated_versions in 1..=4 {
            assert_retained_identity(old_is_a, unrelated_versions);
        }
    }
}

fn assert_retained_identity(first_a: bool, unrelated_versions: u64) {
    use norn_cell::{HistoricalEvidence, KnowledgeCutoff};
    let model_for = |parent: Option<&str>| {
        let mut definitions = vec![
            json!({"name":"defs.A","properties":[{"id":"name","type":{"kind":"text"}}]}),
            json!({"name":"defs.B","properties":[{"id":"name","type":{"kind":"text"}}]}),
        ];
        if let Some(parent) = parent {
            definitions.push(json!({"name":"defs.Child","extends":parent}));
        }
        model_from_json(definitions)
    };
    let (old_root, new_root) = if first_a {
        ("defs.A", "defs.B")
    } else {
        ("defs.B", "defs.A")
    };
    let original = model_for(Some(old_root));
    let directory = tempfile::tempdir().expect("directory");
    let path = directory.path().join("cell.sqlite");
    let mut store =
        CellStore::open(&path, original.clone(), StoreOptions::default()).expect("store");
    store.inst(&original, "identity-v1", 1, Some(0));
    let write = |kind: &str| {
        put_row(
            kind,
            "same",
            [("name".into(), Value::from("retained"))].into(),
        )
    };
    for version in 1..=unrelated_versions {
        store.put_at(write(new_root), version.checked_add(1).expect("bounded"));
    }
    let at = unrelated_versions.checked_add(2).expect("bounded");
    store.put_at(write("defs.Child"), at);
    let cutoff = KnowledgeCutoff {
        recorded_at: norn_kernel::LogicalTime::from_millis(at),
        frontier: at,
    };
    store.put_at(
        delete_row("defs.Child", "same"),
        at.checked_add(1).expect("bounded"),
    );
    for (index, parent) in [None, Some(new_root)].into_iter().enumerate() {
        let candidate = model_for(parent);
        let clock = at
            .checked_add(u64::try_from(index).expect("index"))
            .and_then(|n| n.checked_add(2))
            .expect("bounded");
        store.inst(
            &candidate,
            "identity-next",
            clock,
            Some(
                u64::try_from(index)
                    .expect("index")
                    .checked_add(1)
                    .expect("bounded"),
            ),
        );
        drop(store);
        store = CellStore::open(&path, candidate, StoreOptions::default())
            .expect("reopen migrated history");
        let limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        for kind in ["defs.Child", old_root] {
            let HistoricalEvidence::Found(proof) = store
                .read()
                .fact_evidence_known_at_with_budget(
                    MAIN_WORLD,
                    kind,
                    "same",
                    cutoff,
                    &mut DecodeBudget::new(&limits),
                )
                .expect("retained identity")
            else {
                panic!("history disappeared")
            };
            assert_eq!(proof.snapshot().root_type, old_root);
            assert_eq!(proof.snapshot().version, 1);
        }
    }
    let connection = rusqlite::Connection::open(path).expect("locator corruption");
    connection.execute("UPDATE _norn_fact_values SET root_type='defs.Child' WHERE object_type='defs.Child' AND version=1",[]).expect("retag retained root");
    let limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    assert!(
        store
            .read()
            .fact_evidence_known_at_with_budget(
                MAIN_WORLD,
                "defs.Child",
                "same",
                cutoff,
                &mut DecodeBudget::new(&limits)
            )
            .is_err()
    );
}

#[test]
fn subtype_composite_key_is_kept_in_sync_with_concrete_rows() {
    let mut store = CellStore::open_in_memory(subtype_key_model(true)).expect("schema applies");
    let account = |id, manager, number| account_write("test.Sub", id, manager, number);
    store.put_at(account("a", "Sam", "123"), 1);
    store.put_at(account("b", "Sam", "456"), 2);
    store.put_at(account_write("crm.KeyAccount", "parent", "Sam", "123"), 3);
    assert!(matches!(
        store.commit(&batch(account("c", "Sam", "123"), 4)),
        Err(CellError::Sqlite(_))
    ));
    let set = |manager: &str, logical_time| CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: "org_demo/dev".to_owned(),
        logical_time,
        facts: vec![norn_ir::FactChange::Set {
            object_type: norn_ir::ObjectTypeName("crm.KeyAccount".into()),
            key: "a".into(),
            property: norn_ir::PropertyId("account_manager".into()),
            value: Value::String(manager.into()),
        }],
        ..CommitBatch::default()
    };
    store
        .commit(&set("Pat", 5))
        .expect("inherited property changes");
    store.put_at(account("c", "Sam", "123"), 6);
    assert!(matches!(
        store.commit(&set("Sam", 7)),
        Err(CellError::Sqlite(_))
    ));
    assert!(matches!(
        store.commit(&batch(account("c", "Pat", "123"), 7)),
        Err(CellError::Sqlite(_))
    ));
    store.put_at(account("c", "Lee", "123"), 8);
    store.put_at(account("d", "Sam", "123"), 9);
    store.put_at(delete_row("test.Sub", "a"), 10);
    store.put_at(account("e", "Pat", "123"), 11);
}

fn subtype_key_model(with_key: bool) -> Model {
    let identity = if with_key {
        json!([{ "name": "by_manager", "properties": ["account_manager", "customer_number"] }])
    } else {
        json!([])
    };
    // Keep the fixture's inheritance and properties. Omit the separate
    // customer-number key so it cannot mask subtype-key conflicts.
    model_from_json(vec![
        json!({"name":"crm.Customer","properties":[{"id":"customer_number","type":{"kind":"text"}}]}),
        json!({"name":"crm.KeyAccount","extends":"crm.Customer","properties":[{"id":"account_manager","type":{"kind":"text"}}]}),
        json!({"name":"test.Sub","extends":"crm.KeyAccount","identity":identity}),
        json!({"name":"test.Leaf","extends":"test.Sub"}),
    ])
}

fn account_write(object_type: &str, key: &str, manager: &str, number: &str) -> FactWriteRow {
    put_row(
        object_type,
        key,
        BTreeMap::from([
            ("account_manager".into(), Value::String(manager.into())),
            ("customer_number".into(), Value::String(number.into())),
        ]),
    )
}

#[test]
fn populated_migration_backfills_the_key_and_refuses_existing_duplicates() {
    let original = subtype_key_model(false);
    let candidate = subtype_key_model(true);
    for (number, collides) in [("123", true), ("456", false)] {
        let mut store = seeded(&original, "subtype-v1");
        store.put_at(account_write("test.Sub", "a", "Sam", "123"), 2);
        store.put_at(account_write("test.Leaf", "b", "Sam", number), 3);
        assert_migration(&mut store, &candidate, 1, 4, !collides);
        if !collides {
            assert!(matches!(
                store.commit(&batch(account_write("test.Sub", "c", "Sam", number), 5)),
                Err(CellError::Sqlite(_))
            ));
        }
    }
}

#[test]
fn normalized_identity_activation_refuses_other_world_collisions_without_mutation() {
    let original = model(false);
    let mut definitions: Vec<_> = original.object_types().cloned().collect();
    definitions[0].identity.push(norn_ir::KeySpec {
        name: norn_ir::KeyName("by_name".into()),
        properties: vec![norn_ir::PropertyId("name".into())],
        naming_series: None,
        rule: Some(norn_ir::IdentityRule {
            match_policy: None,
            normalize: vec![norn_ir::ComponentNormalization {
                property: norn_ir::PropertyId("name".into()),
                steps: vec![
                    norn_ir::Normalization::Trim,
                    norn_ir::Normalization::Uppercase,
                ],
            }],
        }),
    });
    let candidate = Model::from_definitions(&definitions, &[]).expect("normalized candidate");
    let mut store = seeded(&original, "normalized-v1");
    for (id, name, time) in [("a", " abc ", 2), ("b", "ABC", 3)] {
        let mut write = batch(put_type("defs.Item", id, name, None), time);
        write.world = "simulation-key".into();
        store.commit(&write).expect("raw-distinct old keys");
    }
    let before = store.read().dump().expect("before");
    let input = install_input("normalized-v2", 4, &candidate);
    assert!(matches!(
        store.check_definitions_in_scope(&candidate, &input, Some(1), "org_demo/dev"),
        Err(CellError::IdentityCollision { .. })
    ));
    assert_eq!(store.read().dump().expect("after check"), before);
    assert!(matches!(
        store.install_definitions(candidate, input, Some(1), "org_demo/dev"),
        Err(CellError::IdentityCollision { .. })
    ));
    assert_eq!(store.read().dump().expect("after install"), before);
}
