#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test assertions"
)]

use std::collections::{BTreeMap, BTreeSet};

use crate::hegel_support::{TestCase, cases, draw};
use norn_cell::classification::{ClassificationLabel, ClassificationLevel};
use norn_cell::disclosure::{AuthorityGrants, DisclosureRole};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{HostStore, MAIN_WORLD, Model, ReportedMarkings, SqliteCell, StoreOptions};
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::{ACTION_CALL_TYPE, ActionCallRecord, FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use super::builders::{delete_row, install_input, put_row, writes_batch};

const SCOPE: &str = "org_demo/dev";
const ITEM: &str = "shop.Item";
const NOTE: &str = "shop.Note";
const SECRET: &str = "shop.secret";
const LATER: &str = "shop.later";
const UNKNOWN: &str = "norn.unknown-lineage";
const CALL: &str = "shop.add/t1";
const RULE_RUN: &str = "norn.RuleRun";

type Cell = SqliteCell<(), (), ()>;
type Marks = BTreeMap<String, Vec<String>>;

#[derive(Clone, Copy, Debug)]
enum Body {
    Copied,
    Computed,
    Absent,
}

#[derive(Clone, Debug)]
struct Case {
    field: &'static str,
    core: Value,
    stored: Value,
    sent: Value,
    body: Body,
}

fn from_v<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("decode")
}

fn runtime(value: Value) -> RuntimeValue {
    RuntimeValue::from_json(value).expect("runtime")
}

fn row(value: Value) -> BTreeMap<String, RuntimeValue> {
    runtime(value).as_object().expect("object").clone()
}

fn case(kind: u16, body: Body, number: u32) -> Case {
    let int = json!({"kind": "int", "lo": 0, "hi": 1_000_000});
    let (field, core, stored, sent) = match kind {
        0 => ("price", int, json!({"kind": "integer"}), json!(number)),
        1 => (
            "detail",
            json!({"kind": "record", "members": {"cost": int}}),
            json!({"kind": "json-ext"}),
            json!({"cost": number}),
        ),
        _ => (
            "lines",
            json!({"kind": "list", "elem": int, "maxLen": 4}),
            json!({"kind": "json-ext"}),
            json!([number, 1]),
        ),
    };
    Case {
        field,
        core,
        stored,
        sent,
        body,
    }
}

fn draw_case(tc: &TestCase) -> Case {
    let body = match draw(tc, 0u16..3) {
        0 => Body::Copied,
        1 => Body::Computed,
        _ => Body::Absent,
    };
    case(draw(tc, 0u16..3), body, draw(tc, 1u32..1_000_000))
}

fn envelope(kind: &str, id: &str, payload: &Value) -> Value {
    json!({
        "irVersion": "0.1", "artifactId": id, "kind": kind, "namespace": "shop", "name": id,
        "version": "1.0.0", "lifecycle": "active",
        "scope": {"orgId": "org_demo", "environmentId": "dev"}, "dependencies": [],
        "provenance": {"source": "system", "sourcePath": "test"}, "payload": payload
    })
}

fn write_rule(field: &str, ty: &Value, lets: &Value, result: u32) -> Value {
    json!({
        "binding": "item", "objectType": ITEM, "property": field,
        "rule": {
            "ruleId": format!("shop.add.write.item.{field}"), "ruleVersion": "3",
            "params": {"value": ty}, "output": ty,
            "program": {
                "params": [{"name": "value", "ty": ty}],
                "body": {"lets": lets, "result": result}
            }
        }
    })
}

fn action(case: &Case) -> Value {
    let ty = &case.core;
    let param = json!({"id": 0, "ty": ty, "op": {"kind": "param", "param": 0}});
    let writes = match case.body {
        Body::Copied => json!([write_rule(case.field, ty, &json!([param]), 0)]),
        Body::Computed => {
            let max =
                json!({"id": 1, "ty": ty, "op": {"kind": "bin", "fun": "max", "lhs": 0, "rhs": 0}});
            json!([write_rule(case.field, ty, &json!([param, max]), 1)])
        }
        Body::Absent => json!([]),
    };
    json!({
        "actionId": "shop.add", "idempotent": false, "ledgered": true,
        "inputSchema": {"type": "object"}, "outputSchema": {"type": "object"},
        "scopeRequired": ["orgId", "environmentId"],
        "writes": [{"change": "created", "entityKind": ITEM}],
        "extensions": {"norn.v2/1.0.0": {"refusals": [], "action": {
            "contract": {"actionId": "shop.add", "actionVersion": "2", "bindings": [
                {"mode": "produce", "name": "item", "objectType": ITEM}
            ]},
            "inputSchema": {"value": ty}, "scope": ["org", "environment"], "writes": writes
        }}}
    })
}

fn types(case: &Case, marks: &[&str], label_marks: &[&str]) -> [Value; 2] {
    let label = json!({"id": "label", "type": {"kind": "text"}, "markings": label_marks});
    [
        json!({"name": ITEM, "properties": [
            label, {"id": case.field, "type": case.stored, "markings": marks,
                "constraints": {"nullable": true}}
        ]}),
        json!({"name": NOTE, "properties": [{"id": "body", "type": {"kind": "text"}}]}),
    ]
}

fn model(types: &[Value]) -> Model {
    let mut defs = norn_cell::kernel_record_types_recording_claim_deltas();
    defs.push(norn_cell::function_command_record_type());
    defs.push(norn_cell::naming_series_counter_record_type());
    defs.push(norn_cell::observed_tombstone_record_type());
    defs.extend(types.iter().cloned().map(from_v::<ObjectTypeDef>));
    Model::from_definitions(&defs, &[]).expect("model")
}

fn install(store: &mut HostStore, types: &[Value], action: Option<Value>, version: u64) {
    let marking = |id: &str| {
        json!({"id": id, "label": id, "severity": "high", "category": "restricted",
            "mask": {"kind": "redacted"}})
    };
    let mut artifacts = vec![envelope(
        "entity",
        "shop.markings.entity",
        &json!({"entityVersion": "2.0", "markings": [marking(SECRET), marking(LATER)]}),
    )];
    artifacts.extend(types.iter().map(|ty| {
        envelope(
            "entity",
            &format!("{}.entity", ty["name"].as_str().expect("name")),
            &json!({"entityVersion": "2.0", "objectType": ty}),
        )
    }));
    artifacts.extend(action.map(|payload| envelope("action", "shop.add.action", &payload)));
    let set = runtime(json!(artifacts))
        .canonical_json()
        .expect("canonical");
    let input = install_input(
        String::from_utf8(set).expect("utf-8"),
        format!("saved-input-{version}"),
        json!({}),
        if version == 1 { 1 } else { 12 },
    );
    store
        .install_definitions(model(types), input, Some(version.saturating_sub(1)), SCOPE)
        .expect("install");
}

fn call(case: &Case) -> ActionCallRecord {
    call_on(case, "i1", "t1")
}

fn call_on(case: &Case, item: &str, turn: &str) -> ActionCallRecord {
    from_v(json!({
        "actionId": "shop.add", "object": {"objectType": ITEM, "key": item},
        "input": {"ids": {"item": item}, "input": {"value": case.sent}},
        "actor": "clerk", "turn": turn, "transition": "shop.add", "from": "", "to": ""
    }))
}

fn commit(store: &mut HostStore, case: &Case) {
    commit_on(store, case, ("i1", "t1"), 10);
}

fn commit_on(store: &mut HostStore, case: &Case, (id, turn): (&str, &str), time: u64) {
    let mut item = json!({"label": "Box"});
    if !matches!(case.body, Body::Absent) {
        item[case.field] = case.sent.clone();
    }
    let writes = vec![
        put_row(
            ACTION_CALL_TYPE,
            &format!("shop.add/{turn}"),
            call_on(case, id, turn).to_values(),
        ),
        put_row(ITEM, id, row(item)),
    ];
    store
        .commit(&writes_batch(SCOPE, time, writes))
        .expect("commit");
}

fn installed(case: &Case, marks: &[&str], label_marks: &[&str], declared: bool) -> HostStore {
    let types = types(case, marks, label_marks);
    let mut store = HostStore::open_in_memory(model(&types)).expect("store");
    store.bind("scope", SCOPE).expect("scope");
    install(&mut store, &types, declared.then(|| action(case)), 1);
    store
}

fn store(case: &Case, marks: &[&str], label_marks: &[&str], declared: bool) -> HostStore {
    let mut store = installed(case, marks, label_marks, declared);
    commit(&mut store, case);
    store
}

fn reported(store: &HostStore, fields: &[&str]) -> ReportedMarkings {
    let reader = store.read();
    let row = |object_type: &str, id: &str| {
        reader
            .object(MAIN_WORLD, object_type, id)
            .expect("read")
            .expect("row")
    };
    reader
        .reported_markings(
            MAIN_WORLD,
            &row(ACTION_CALL_TYPE, CALL),
            &row(ITEM, "i1"),
            fields.iter().copied(),
        )
        .expect("markings")
}

fn marks(store: &HostStore) -> Marks {
    marks_of(store, CALL)
}

fn marks_of(store: &HostStore, call: &str) -> Marks {
    let reader = store.read();
    let record = reader
        .object(MAIN_WORLD, ACTION_CALL_TYPE, call)
        .expect("read")
        .expect("record");
    let current = reader
        .effective_markings(MAIN_WORLD, ACTION_CALL_TYPE, call, None)
        .expect("current")
        .expect("marks");
    let exact = reader
        .effective_markings(MAIN_WORLD, ACTION_CALL_TYPE, call, Some(1))
        .expect("exact")
        .expect("marks");
    let batch = reader
        .effective_markings_batch(MAIN_WORLD, &[&record])
        .expect("batch");
    assert_eq!(current, exact);
    assert_eq!(batch, vec![Some(current.clone())]);
    current
}

fn shown(cell: &Cell, principal: &str, granted: bool) -> Option<BTreeMap<String, RuntimeValue>> {
    let clearance = if granted {
        ClassificationLabel::new(
            ClassificationLevel::Critical,
            [SECRET.to_owned(), LATER.to_owned()],
            true,
        )
    } else {
        ClassificationLabel::default()
    };
    let authority = cell.owner().issue_caller_authority(AuthorityGrants {
        principal: principal.to_owned(),
        clearance,
        roles: BTreeMap::from([(DisclosureRole::Read, BTreeSet::from([SCOPE.to_owned()]))]),
        declassifications: BTreeSet::new(),
    });
    cell.store()
        .read(&authority)
        .object(ACTION_CALL_TYPE, CALL)
        .expect("read")
        .map(|found| {
            found
                .row()
                .fields()
                .iter()
                .map(|(name, field)| (name.clone(), field.value().clone()))
                .collect()
        })
}

fn cell(store: HostStore) -> Cell {
    SqliteCell::new(store, SCOPE, |_| ()).expect("cell")
}

#[hegel::test(cases(24))]
fn a_saved_input_keeps_the_protection_of_the_field_it_fills(tc: TestCase) {
    let case = draw_case(&tc);
    let store = store(&case, &[SECRET], &[], true);
    let found = marks(&store);
    assert_eq!(found["input"], [SECRET], "{case:?}");
    for public in ["actionId", "actor", "turn", "transition"] {
        assert_eq!(found[public], Vec::<String>::new(), "{public}");
    }
    let cell = cell(store);
    for principal in ["viewer", "clerk", "owner"] {
        assert_eq!(shown(&cell, principal, false), None, "{principal}");
    }
    let saved = call(&case).to_values();
    for principal in ["auditor", "owner"] {
        let seen = shown(&cell, principal, true).expect("permitted");
        assert_eq!(seen.get("input"), saved.get("input"), "{principal}");
    }
}

#[hegel::test(cases(12))]
fn an_input_used_only_for_an_open_field_stays_open(tc: TestCase) {
    let mut case = draw_case(&tc);
    if matches!(case.body, Body::Absent) {
        case.body = Body::Copied;
    }
    let store = store(&case, &[], &[SECRET], true);
    assert_eq!(marks(&store)["input"], Vec::<String>::new());
    assert!(shown(&cell(store), "viewer", false).is_some());
}

#[hegel::test(cases(12))]
fn an_input_without_a_known_field_takes_every_touched_mark(tc: TestCase) {
    let mut case = draw_case(&tc);
    case.body = Body::Absent;
    let store = store(&case, &[], &[SECRET], true);
    assert_eq!(marks(&store)["input"], [SECRET]);
}

#[hegel::test(cases(12))]
fn a_call_without_its_definition_is_closed_to_everyone(tc: TestCase) {
    let case = draw_case(&tc);
    let store = store(&case, &[SECRET], &[], false);
    assert_eq!(marks(&store)["input"], [UNKNOWN]);
    assert_eq!(shown(&cell(store), "auditor", true), None);
}

#[hegel::test(cases(12))]
fn protection_added_later_covers_calls_already_saved(tc: TestCase) {
    let mut case = draw_case(&tc);
    if matches!(case.body, Body::Absent) {
        case.body = Body::Copied;
    }
    let mut store = store(&case, &[], &[], true);
    assert_eq!(marks(&store)["input"], Vec::<String>::new());
    let stored = |store: &HostStore| {
        store
            .read()
            .object(MAIN_WORLD, ACTION_CALL_TYPE, CALL)
            .expect("read")
            .expect("record")
    };
    let before = stored(&store);
    let widened = types(&case, &[LATER], &[]);
    install(&mut store, &widened, Some(action(&case)), 2);
    assert_eq!(marks(&store)["input"], [LATER]);
    assert_eq!(stored(&store), before);
    assert_eq!(shown(&cell(store), "clerk", false), None);
}

#[hegel::test(cases(12))]
fn reading_protection_changes_no_stored_row_or_receipt(tc: TestCase) {
    let case = draw_case(&tc);
    let store = store(&case, &[SECRET], &[], true);
    let receipt = || {
        store
            .read()
            .receipt_for_fact_version(MAIN_WORLD, ACTION_CALL_TYPE, CALL, 1)
            .expect("receipt")
    };
    let before = (store.read().dump().expect("dump"), receipt());
    marks(&store);
    assert_eq!((store.read().dump().expect("dump"), receipt()), before);
    let record = store
        .read()
        .object(MAIN_WORLD, ACTION_CALL_TYPE, CALL)
        .expect("read")
        .expect("record");
    let replayed = ActionCallRecord::from_values(&record.values).expect("decodes");
    assert_eq!(replayed.to_values(), {
        let mut expected = call(&case);
        expected.attribution = replayed.attribution;
        expected.to_values()
    });
}

#[test]
fn a_cell_without_protection_keeps_its_open_records() {
    for declared in [true, false] {
        let store = store(&case(0, Body::Copied, 7), &[], &[], declared);
        assert!(marks(&store).values().all(Vec::is_empty));
    }
}

#[hegel::test(cases(12))]
fn a_mark_inherited_from_another_row_covers_the_input_that_fills_the_new_one(tc: TestCase) {
    let case = case(draw(&tc, 0u16..3), Body::Copied, draw(&tc, 1u32..1_000_000));
    let mut store = store(&case, &[], &[SECRET], true);
    let mut item = json!({"label": "Crate"});
    item[case.field] = case.sent.clone();
    let second = "shop.add/t2";
    let mut batch = writes_batch(
        SCOPE,
        11,
        vec![
            put_row(
                ACTION_CALL_TYPE,
                second,
                call_on(&case, "i2", "t2").to_values(),
            ),
            put_row(ITEM, "i2", row(item)),
        ],
    );
    let read = FactExpectation {
        key: FactKey::new(ITEM, "i1"),
        expected: FactVersion(1),
    };
    batch.marking_write_reads = vec![(
        FactKey::new(ITEM, "i2"),
        case.field.to_owned(),
        vec![(read, vec!["label".to_owned()])],
    )];
    store.commit(&batch).expect("commit");
    let found = |object_type: &str, id: &str| {
        store
            .read()
            .effective_markings(MAIN_WORLD, object_type, id, None)
            .expect("read")
            .expect("marks")
    };
    assert_eq!(found(ITEM, "i2")[case.field], [SECRET]);
    assert_eq!(found(ACTION_CALL_TYPE, second)["input"], [SECRET]);
    assert_eq!(marks(&store)["input"], Vec::<String>::new());
}

#[hegel::test(cases(12))]
fn a_source_is_judged_by_the_fields_it_lists_and_the_fields_its_call_filled(tc: TestCase) {
    let mut case = draw_case(&tc);
    if matches!(case.body, Body::Absent) {
        case.body = Body::Copied;
    }
    for (marks, expected) in [(vec![SECRET], vec![SECRET]), (vec![], vec![])] {
        let store = store(&case, &marks, &[], true);
        let found = reported(&store, &["label", case.field, "gone"]);
        let labels = |names: &[&str]| -> BTreeSet<String> {
            names.iter().map(|name| (*name).to_owned()).collect()
        };
        let gone: &[&str] = if marks.is_empty() { &[] } else { &[UNKNOWN] };
        assert_eq!(found.filled, labels(&expected), "{case:?}");
        assert_eq!(found.listed["label"], labels(&[]));
        assert_eq!(found.listed[case.field], labels(&expected));
        assert_eq!(found.listed["gone"], labels(gone));
    }
}

#[hegel::test(cases(24))]
fn a_call_has_the_same_protection_on_main_and_in_every_fork(tc: TestCase) {
    let case = draw_case(&tc);
    let choices: [&[&str]; 2] = [&[], &[SECRET]];
    let field_marks = choices[draw(&tc, 0usize..2)];
    let label_marks = choices[draw(&tc, 0usize..2)];
    let mut main = installed(&case, field_marks, label_marks, true);
    let head = main.verified_head().expect("head");
    let mut fork = main.fork("simulation", &head).expect("fork");
    let head = fork.verified_head().expect("fork head");
    let mut nested = fork.fork("nested", &head).expect("nested fork");
    let [on_main, in_fork, in_nested] = [&mut main, &mut fork, &mut nested].map(|store| {
        commit(store, &case);
        (marks(store), reported(store, &["label", case.field]))
    });
    assert_eq!(in_fork, on_main, "{case:?}");
    assert_eq!(in_nested, on_main, "{case:?}");
}

#[hegel::test(cases(12))]
fn a_fork_of_a_store_with_older_rows_protects_calls_like_main(tc: TestCase) {
    let case = draw_case(&tc);
    let later: &[&str] = if draw(&tc, 0u16..2) == 0 {
        &[]
    } else {
        &[LATER]
    };
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("cell.sqlite");
    let open = |types: &[Value]| {
        HostStore::open(&path, model(types), StoreOptions::default()).expect("store")
    };
    let first = types(&case, &[], &[]);
    let mut old = open(&first);
    old.bind("scope", SCOPE).expect("scope");
    install(&mut old, &first, Some(action(&case)), 1);
    commit(&mut old, &case);
    drop(old);
    NativeEngine::open(&path, StoreOptions::default())
        .expect("engine")
        .execute_batch(
            "UPDATE _norn_meta SET value = 'norn.cell.store/8' WHERE key = 'format'; DELETE FROM _norn_meta WHERE key = 'marking_snapshot_adopted_through'; DELETE FROM _norn_marking_snapshot;",
        )
        .expect("older rows");
    let mut main = open(&first);
    install(&mut main, &types(&case, later, &[]), Some(action(&case)), 2);
    let head = main.verified_head().expect("head");
    let mut fork = main.fork("simulation", &head).expect("fork");
    let [on_main, in_fork] = [&mut main, &mut fork].map(|store| {
        let before = marks(store);
        commit_on(store, &case, ("i2", "t2"), 13);
        commit_on(store, &case, ("i1", "t3"), 14);
        [
            before,
            marks(store),
            marks_of(store, "shop.add/t2"),
            marks_of(store, "shop.add/t3"),
        ]
    });
    assert_eq!(in_fork, on_main, "{case:?}");
    if !matches!(case.body, Body::Absent) {
        for found in &on_main {
            assert_eq!(found["input"], later, "{case:?}");
        }
    }
}

#[hegel::test(cases(12))]
fn a_call_on_a_dropped_type_is_closed_to_everyone(tc: TestCase) {
    let case = draw_case(&tc);
    let mut store = store(&case, &[SECRET], &[], true);
    store
        .commit(&writes_batch(SCOPE, 11, vec![delete_row(ITEM, "i1")]))
        .expect("delete");
    let [_, note] = types(&case, &[SECRET], &[]);
    install(&mut store, &[note], None, 2);
    assert_eq!(marks(&store)["input"], [UNKNOWN]);
    let cell = cell(store);
    for (principal, granted) in [("viewer", false), ("owner", true)] {
        assert_eq!(shown(&cell, principal, granted), None, "{principal}");
    }
}

#[test]
fn other_built_in_records_are_protected_without_marking_the_rows_that_read_them() {
    let case = case(0, Body::Copied, 7);
    let mut store = store(&case, &[SECRET], &[], true);
    let mut declared = types(&case, &[SECRET], &[]).to_vec();
    declared.push(json!({"name": RULE_RUN, "properties": [
        {"id": "outcome", "type": {"kind": "text"}},
        {"id": "detail", "type": {"kind": "json-ext"}}
    ]}));
    install(&mut store, &declared, Some(action(&case)), 2);
    let digest = |fill: &str| format!("sha256:{}", fill.repeat(64));
    let state = json!({"state": {
        "generation": 1, "cancelled": false, "reschedules": 0,
        "accepted": {"generation": 1, "resultIdentity": digest("a"), "receipt": digest("b")}
    }});
    let rows = json!({
        "parentType": ITEM, "parentKey": "i1", "collectionId": "lines", "rowIds": ["r1"]
    });
    let counter = json!({
        "objectType": NOTE, "keyName": "primary", "scope": {"body": "a"}, "current": 7
    });
    let tombstone = json!({
        "objectType": ITEM, "key": "i1", "source": "erp", "provenance": {"record": "i1"}
    });
    let writes = vec![
        put_row("norn.FunctionCommand", "c1", row(state)),
        put_row("norn.OwnedRows", "m1", row(rows)),
        put_row("norn.NamingSeriesCounter", "s1", row(counter)),
        put_row("norn.ObservedTombstone", "d1", row(tombstone)),
        put_row(
            RULE_RUN,
            "r1",
            row(json!({"outcome": "decided", "detail": {"cost": 7}})),
        ),
    ];
    store
        .commit(&writes_batch(SCOPE, 13, writes))
        .expect("built-in");
    let read = [
        (ACTION_CALL_TYPE, CALL),
        ("norn.OwnedRows", "m1"),
        (RULE_RUN, "r1"),
        ("norn.ObservedTombstone", "d1"),
        ("norn.FunctionCommand", "c1"),
        ("norn.NamingSeriesCounter", "s1"),
    ];
    for (object_type, id) in read {
        let source = FactExpectation {
            key: FactKey::new(object_type, id),
            expected: FactVersion(1),
        };
        let fields = store
            .read()
            .object(MAIN_WORLD, object_type, id)
            .expect("read")
            .expect("record")
            .values
            .into_keys()
            .collect();
        let mut batch = writes_batch(
            SCOPE,
            14,
            vec![put_row(NOTE, object_type, row(json!({"body": "done"})))],
        );
        batch.marking_reads = vec![source.clone()];
        batch.marking_historical_reads = vec![source.clone()];
        batch.marking_reference_reads = vec![source.clone()];
        batch.marking_property_reads = vec![(source, fields)];
        store.commit(&batch).expect("note");
    }
    let found = |object_type: &str, id: &str, property: &str| {
        store
            .read()
            .effective_markings(MAIN_WORLD, object_type, id, None)
            .expect("read")
            .expect("marks")
            .remove(property)
            .expect("property")
    };
    for (object_type, _) in read {
        assert_eq!(
            found(NOTE, object_type, "body"),
            Vec::<String>::new(),
            "{object_type}"
        );
    }
    assert_eq!(found(ACTION_CALL_TYPE, CALL, "input"), [SECRET]);
    for property in ["outcome", "detail"] {
        assert_eq!(found(RULE_RUN, "r1", property), [UNKNOWN]);
    }
    assert_eq!(found("norn.FunctionCommand", "c1", "state"), [UNKNOWN]);
    assert_eq!(found("norn.OwnedRows", "m1", "rowIds"), [UNKNOWN]);
    for property in ["scope", "current"] {
        assert_eq!(found("norn.NamingSeriesCounter", "s1", property), [UNKNOWN]);
    }
    for property in ["source", "provenance"] {
        assert_eq!(found("norn.ObservedTombstone", "d1", property), [UNKNOWN]);
    }
    for (object_type, id, property) in [
        ("norn.OwnedRows", "m1", "parentType"),
        ("norn.OwnedRows", "m1", "parentKey"),
        ("norn.NamingSeriesCounter", "s1", "objectType"),
        ("norn.ObservedTombstone", "d1", "key"),
    ] {
        assert_eq!(
            found(object_type, id, property),
            Vec::<String>::new(),
            "{object_type}.{property}"
        );
    }
    let tables = store.analytics_tables().expect("tables");
    assert_eq!(tables.len(), 2);
    assert!(tables.iter().all(|table| !table.name.starts_with("norn.")));
}
