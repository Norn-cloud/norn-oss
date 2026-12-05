#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]

use crate::support::{
    AllowAll, Cell, HookCell, add_link, demo_scope, fk, j, jv, main_turn, new_cell, put_commit,
    put_fact, rec, scalar_schema,
};
use norn_ir::{ActionRoot, ObjectTypeDef, RuntimeValue, SliceKey};
use norn_kernel::cell_host::{BoundedFact, JsonObject};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionOutcome, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit,
    CellHost, CommitError, CommitReceipt, DueTimer, FactEvent, FactKey, FactState, FactVersion,
    LinkKey, Observed, Performed, TypeCatalog, commit_action,
};
use norn_testkit::expect_test::expect;
use serde_json::{Value, json};
use std::cell::{Cell as Counter, RefCell};
use std::convert::Infallible;

const SEASON: &str = "fashion.Season";
const COLLECTION: &str = "fashion.Collection";
const GUARD: &str = "len(slice.collections) == 0";
const FAILED: &str = "action.precondition_failed";
type ActionCommit = CellCommit<FactEvent, JsonObject, JsonObject>;

fn types() -> Vec<ObjectTypeDef> {
    jv(json!([
        {"name": "fashion.Season", "properties": [
            {"id": "code", "type": {"kind": "text"}},
            {"id": "brand", "type": {"kind": "text"}},
            {"id": "notes", "type": {"kind": "text"}},
            {"id": "active", "type": {"kind": "boolean"}}
        ]},
        {"name": "fashion.Collection", "properties": [
            {"id": "code", "type": {"kind": "text"}},
            {"id": "season_code", "type": {"kind": "text"}},
            {"id": "brand", "type": {"kind": "text"}},
            {"id": "label", "type": {"kind": "text"}}
        ]}
    ]))
}

fn action() -> ActionRoot {
    jv(json!({
        "actionId": "fashion.collection.create",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true, "ledgered": true,
        "inputSchema": {
            "type": "object", "additionalProperties": false,
            "properties": {
                "code": {"type": "string"}, "season_code": {"type": "string"},
                "brand": {"type": "string"}, "label": {"type": "string"}
            },
            "required": ["code", "season_code", "brand", "label"]
        },
        "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "derive": [
            {"field": "code", "expression": "trim(input.code)"},
            {"field": "code", "expression": "upper(input.code)"},
            {"field": "season_code", "expression": "upper(trim(input.season_code))"},
            {"field": "label", "expression": "input.label ?? input.code", "inputRequired": false}
        ],
        "slice": [{"name": "season", "objectType": "fashion.Season",
                   "key": {"property": {"from": "input", "property": "season_code"}}}],
        "preconditions": ["code == input.code", "slice.season.brand == input.brand", "slice.season.active"],
        "writes": [{"entityKind": "fashion.Collection", "change": "created"}],
        "effectProgram": {
            "kind": "upsert_input_object", "objectKind": "fashion.Collection", "objectIdField": "code",
            "entityArtifactId": "fashion.Collection.entity", "entityArtifactVersion": "0.1.0",
            "writeMode": {"kind": "create_only"}
        }
    }))
}

fn call<'a>(
    action: &'a ActionRoot,
    artifact: &'a str,
    version: &'a str,
    actor: &str,
    id: &str,
    now: u64,
    input: Value,
) -> ActionCall<'a> {
    ActionCall {
        action,
        action_artifact_id: artifact,
        action_version: version,
        scope: demo_scope(),
        actor: actor.to_owned(),
        approved_intent: None,
        input: rec(input),
        idempotency_key: id.to_owned(),
        object_type: None,
        turn: main_turn(format!("{id}-turn"), now),
        trace: None,
    }
}

fn invocation(action: &ActionRoot) -> ActionCall<'_> {
    call(
        action,
        "fashion.collection.create.action",
        "0.1.0",
        "fashion:manager",
        "create-c26",
        1000,
        json!({"code":" c26 ", "season_code":" ss26 ", "brand":"NORN"}),
    )
}

fn put(cell: &mut Cell, key: FactKey, values: JsonObject) {
    let expected = cell.load(&key).unwrap().version;
    cell.commit(put_commit(key, expected, values)).unwrap();
}

fn season(active: bool, brand: &str, notes: usize) -> JsonObject {
    rec(json!({"code":"SS26", "brand":brand, "active":active, "notes":"n".repeat(notes)}))
}

fn seeded(values: JsonObject) -> Cell {
    let mut host = new_cell();
    put(&mut host, fk(SEASON, "SS26"), values);
    host
}

fn absent(host: &impl CellHost, ty: &str, key: &str) {
    assert!(!host.load(&fk(ty, key)).expect("fact state").exists());
}

#[test]
fn derived_inputs_and_related_guards_commit_once_with_original_evidence() {
    let types = types();
    let catalog = TypeCatalog::new(&types);
    let action = action();
    let call = invocation(&action);
    let mut host = seeded(season(true, "NORN", 0));
    let winner = commit_action(&mut host, &catalog, &call, &AllowAll).unwrap();
    let ActionOutcome::Committed {
        record, receipt, ..
    } = &winner
    else {
        panic!("first delivery")
    };
    assert_eq!(receipt.written.len(), 2);
    assert_eq!(record.input, call.input);
    let effective = rec(json!({"code":"C26","season_code":"SS26","brand":"NORN","label":"C26"}));
    assert_eq!(record.effective_input.as_ref(), Some(&effective));
    let derived: Vec<_> = record
        .derived_values
        .iter()
        .map(|step| (step.field.as_str(), step.value.as_str()))
        .collect();
    assert_eq!(
        derived,
        [
            ("code", Some("c26")),
            ("code", Some("C26")),
            ("season_code", Some("SS26")),
            ("label", Some("C26"))
        ]
    );
    assert_eq!(record.precondition_outcomes.len(), 3);
    assert!(
        record
            .precondition_outcomes
            .iter()
            .all(|guard| guard.satisfied)
    );
    assert_eq!(
        host.load(&fk(COLLECTION, "C26")).unwrap().values,
        Some(effective)
    );
    absent(&host, COLLECTION, " c26 ");
    for (active, brand, guard) in [
        (true, "OTHER", "slice.season.brand == input.brand"),
        (false, "NORN", "slice.season.active"),
        (false, "OTHER", "slice.season.brand == input.brand"),
    ] {
        let values = season(active, brand, 0);
        let mut fresh = seeded(values.clone());
        let refusal = commit_action(&mut fresh, &catalog, &call, &AllowAll).unwrap_err();
        assert_eq!(refusal.code(), FAILED);
        assert!(refusal.to_string().contains(guard));
        assert_eq!(fresh.ledger().len(), 1);
        absent(&fresh, COLLECTION, "C26");
        absent(
            &fresh,
            ACTION_CALL_TYPE,
            "fashion.collection.create/create-c26",
        );
        put(&mut host, fk(SEASON, "SS26"), values);
        let before = host.ledger().len();
        let replay = ActionOutcome::Replayed {
            record: record.clone(),
        };
        assert_eq!(
            commit_action(&mut host, &catalog, &call, &AllowAll).unwrap(),
            replay
        );
        let mut changed = call.clone();
        changed
            .input
            .insert("code".into(), RuntimeValue::from("C26"));
        assert_eq!(
            commit_action(&mut host, &catalog, &changed, &AllowAll)
                .unwrap_err()
                .code(),
            "action.idempotency_conflict"
        );
        assert_eq!(host.ledger().len(), before);
    }
    let mut independent = seeded(season(true, "NORN", 0));
    assert_eq!(
        commit_action(&mut independent, &catalog, &call, &AllowAll).unwrap(),
        winner
    );
}

#[derive(Default)]
struct ReadPolicy {
    hidden: bool,
    deny_collection: bool,
    type_attempts: Counter<usize>,
    precision: Counter<bool>,
    precision_after_read: bool,
}

impl ActionAuthorizer for ReadPolicy {
    fn supports_reference_lineage(&self) -> bool {
        self.precision.get()
    }
    fn authorize(&self, _: &ActionAuthzRequest<'_>) -> Result<(), ActionDenial> {
        Ok(())
    }
    fn authorize_read(&self, _: &ActionReadAuthzRequest<'_>) -> Result<(), ActionDenial> {
        self.precision.set(self.precision_after_read);
        if self.hidden {
            Err(ActionDenial::Invisible)
        } else {
            Ok(())
        }
    }
    fn authorize_read_type(
        &self,
        request: &ActionReadTypeAuthzRequest<'_>,
    ) -> Result<(), ActionDenial> {
        if self.deny_collection && request.object_type.as_str() == COLLECTION {
            self.type_attempts
                .set(self.type_attempts.get().saturating_add(1));
            return Err(ActionDenial::Invisible);
        }
        Ok(())
    }
}

#[test]
fn slice_refusals_are_atomic_and_opaque() {
    let types = types();
    let catalog = TypeCatalog::new(&types);
    let action = action();
    let policy = ReadPolicy {
        hidden: true,
        ..ReadPolicy::default()
    };
    for notes in [None, Some(0), Some(300_000)] {
        let mut host = notes.map_or_else(new_cell, |size| seeded(season(true, "NORN", size)));
        let before = host.ledger().len();
        let refused =
            commit_action(&mut host, &catalog, &invocation(&action), &policy).unwrap_err();
        assert_eq!(refused.code(), "action.target_not_found");
        expect!["the target object was not found"].assert_eq(&refused.to_string());
        assert_eq!(host.ledger().len(), before);
    }
    let mut aliased = action.clone();
    let mut alias = aliased.slice[0].clone();
    alias.name = "season_alias".into();
    aliased.slice.push(alias);
    let mut host = seeded(season(true, "NORN", 140_000));
    let refused = commit_action(&mut host, &catalog, &invocation(&aliased), &AllowAll).unwrap_err();
    assert_eq!(refused.code(), "action.slice_unavailable");
    assert_eq!(host.ledger().len(), 1);
    for key in [
        SliceKey::TriggerObject,
        SliceKey::TriggerBefore,
        SliceKey::TriggerAfter,
        SliceKey::TriggerChanges,
    ] {
        let mut trigger = action.clone();
        trigger.slice[0].key = key;
        let mut host = seeded(season(true, "NORN", 0));
        let refused =
            commit_action(&mut host, &catalog, &invocation(&trigger), &AllowAll).unwrap_err();
        assert_eq!(refused.code(), "action.slice_unavailable");
        assert_eq!(host.ledger().len(), 1);
        absent(&host, COLLECTION, "C26");
    }
}

struct RacingCell {
    cell: RefCell<Cell>,
    bounded_race: RefCell<Option<(FactKey, JsonObject)>>,
}
impl CellHost for RacingCell {
    type Event = FactEvent;
    type Command = JsonObject;
    type Input = JsonObject;
    type Error = Infallible;
    fn load(&self, key: &FactKey) -> Result<FactState, Self::Error> {
        self.cell.borrow().load(key)
    }
    fn supports_reference_reads(&self) -> bool {
        true
    }
    fn load_reference(&self, key: &FactKey, _: u64) -> Result<Option<BoundedFact>, Self::Error> {
        let mut state = self.cell.borrow().load(key)?;
        let concrete_type = state.exists().then(|| key.object_type.clone());
        state.values = state.values.map(|_| JsonObject::new());
        Ok(Some(BoundedFact {
            concrete_type,
            state,
        }))
    }
    fn commit_action_references(
        &mut self,
        _: ActionCommit,
        _: norn_kernel::action_commit::ActionReferenceReads,
        _: Option<(&norn_ir::quantity_ledger::QuantityRequest, &str)>,
    ) -> Result<CommitReceipt, CommitError<Self::Error>> {
        panic!("a changed policy proof must never retroactively grant reference precision")
    }
    fn load_bounded(
        &self,
        key: &FactKey,
        max_bytes: u64,
    ) -> Result<Option<BoundedFact>, Self::Error> {
        if self
            .bounded_race
            .borrow()
            .as_ref()
            .is_some_and(|(target, _)| target == key)
        {
            let (target, values) = self.bounded_race.borrow_mut().take().expect("pending race");
            put(&mut self.cell.borrow_mut(), target, values);
        }
        self.cell.borrow().load_bounded(key, max_bytes)
    }
    fn load_link(&self, key: &LinkKey) -> Result<norn_kernel::LinkState, Self::Error> {
        self.cell.borrow().load_link(key)
    }
    fn commit(&mut self, commit: ActionCommit) -> Result<CommitReceipt, CommitError<Self::Error>> {
        self.cell.get_mut().commit(commit)
    }
    fn perform(&mut self) -> Result<Option<Performed<Self::Input>>, Self::Error> {
        self.cell.get_mut().perform()
    }
    fn observe(&mut self) -> Result<Option<Observed<Self::Input>>, Self::Error> {
        self.cell.get_mut().observe()
    }
    fn clock(&mut self) -> Result<Option<DueTimer<Self::Input>>, Self::Error> {
        self.cell.get_mut().clock()
    }
    fn publish(&mut self, receipt: &CommitReceipt) -> Result<(), Self::Error> {
        self.cell.get_mut().publish(receipt)
    }
}

fn create_link_fixture(stored: bool) -> (Vec<ObjectTypeDef>, ActionRoot) {
    let mut types = types();
    if !stored {
        types[1]
            .properties
            .retain(|property| property.id.as_str() != "season_code");
    }
    types[1].links.push(j(
        r#"{"id":"season","target":"fashion.Season","cardinality":{"to":"one","from":"many"}}"#,
    ));
    let mut action = action();
    action.derive.clear();
    action.preconditions.clear();
    action.create_links =
        j(r#"[{"link":"season","targetType":"fashion.Season","targetIdField":"season_code"}]"#);
    (types, action)
}

#[test]
fn create_link_scalar_storage_and_reference_precision() {
    for stored in [false, true] {
        let (types, action) = create_link_fixture(stored);
        let catalog = TypeCatalog::new(&types);
        let mut request = invocation(&action);
        request.input =
            rec(json!({"code":"C26","season_code":"SS26","brand":"NORN","label":"public input"}));
        let mut host = seeded(season(true, "NORN", 0)).with_types(types.clone());
        assert!(matches!(
            commit_action(&mut host, &catalog, &request, &AllowAll),
            Ok(ActionOutcome::Committed { .. })
        ));
        let target = fk(COLLECTION, "C26");
        assert_eq!(
            host.load(&target)
                .unwrap()
                .values
                .unwrap()
                .contains_key("season_code"),
            stored
        );
        assert!(
            host.load_link(&LinkKey::new(target, "season", fk(SEASON, "SS26")))
                .unwrap()
                .exists()
        );
        for initial in [false, true] {
            let policy = ReadPolicy {
                precision: Counter::new(initial),
                precision_after_read: !initial,
                ..ReadPolicy::default()
            };
            let mut host = RacingCell {
                cell: RefCell::new(seeded(season(true, "NORN", 0)).with_types(types.clone())),
                bounded_race: RefCell::new(None),
            };
            let outcome = commit_action(&mut host, &catalog, &request, &policy);
            if initial {
                assert!(matches!(outcome, Err(ActionRefusal::TargetNotFound)));
            } else {
                assert!(matches!(outcome, Ok(ActionOutcome::Committed { .. })));
            }
            assert_eq!(
                host.cell.borrow().ledger().len(),
                if initial { 1 } else { 2 }
            );
        }
    }
}

#[test]
fn stale_versions_tombstones_and_target_alias_refuse_atomically() {
    let types = types();
    let catalog = TypeCatalog::new(&types);
    let mut action = action();
    for tombstone in [false, true] {
        let mut host = HookCell::on_commit_with_commit(
            seeded(season(true, "NORN", 0)),
            move |host, commit| {
                let key = fk(SEASON, "SS26");
                if tombstone {
                    let marker = norn_kernel::snapshot_observe::tombstone_key(&key);
                    let mut pinned = commit.clone();
                    pinned.reads.push(norn_kernel::FactExpectation {
                        key: marker.clone(),
                        expected: FactVersion::ABSENT,
                    });
                    put(host, marker, JsonObject::new());
                    host.commit(pinned)?;
                    panic!("changed tombstone must invalidate the commit");
                }
                put(host, key, season(false, "OTHER", 0));
                Ok(())
            },
        );
        let refused =
            commit_action(&mut host, &catalog, &invocation(&action), &AllowAll).unwrap_err();
        assert_eq!(refused.code(), "action.precondition_stale_read");
        assert!(
            matches!(refused, ActionRefusal::StalePreconditionRead { key, link: None } if key == fk(SEASON, "SS26"))
        );
        assert_eq!(host.cell().ledger().len(), 2);
        absent(&host, COLLECTION, "C26");
    }
    action.slice.push(j(r#"{"name":"self","objectType":"fashion.Collection","key":{"property":{"from":"input","property":"code"}}}"#));
    let target = fk(COLLECTION, "C26");
    let values =
        rec(json!({"code":"C26","season_code":"SS26","brand":"OTHER","label":"competing"}));
    let mut host = RacingCell {
        cell: RefCell::new(seeded(season(true, "NORN", 0))),
        bounded_race: RefCell::new(Some((target.clone(), values.clone()))),
    };
    let refused = commit_action(&mut host, &catalog, &invocation(&action), &AllowAll).unwrap_err();
    assert_eq!(refused.code(), "action.precondition_stale_read");
    assert_eq!(host.cell.borrow().ledger().len(), 2);
    assert_eq!(host.load(&target).unwrap().values, Some(values));
    absent(
        &host,
        ACTION_CALL_TYPE,
        "fashion.collection.create/create-c26",
    );
}

#[test]
fn link_slices_check_bounded_snapshots_and_authorize_only_present_sources() {
    let mut types = types();
    types[0].links = j(
        r#"[{"id":"collections","target":"fashion.Collection","cardinality":{"to":"many","from":"one"}}]"#,
    );
    types[1].properties.push(j(
        r#"{"id":"optional_season","type":{"kind":"text"},"constraints":{"nullable":true}}"#,
    ));
    let catalog = TypeCatalog::new(&types);
    let mut action = action();
    let link = json!({"name":"collections","objectType":COLLECTION,"key":{"link":{"from":"season","link":"collections"}}});
    action.slice.push(jv(link));
    action
        .preconditions
        .push(norn_ir::ZenExpression(GUARD.into()));
    for winner in [false, true] {
        let mut host = HookCell::on_commit_with_commit(
            seeded(season(true, "NORN", 0)).with_types(types.clone()),
            move |cell, commit| {
                let read = &commit.link_reads[0];
                assert_eq!(read.targets, []);
                if winner {
                    assert!(cell.commit(commit.clone()).is_ok());
                }
                Err(CommitError::UnsupportedLinkRead {
                    source_key: read.source.clone(),
                    link: read.link.clone(),
                })
            },
        );
        let result = commit_action(&mut host, &catalog, &invocation(&action), &AllowAll);
        if winner {
            assert!(matches!(result, Ok(ActionOutcome::Replayed { .. })));
        } else {
            assert!(
                matches!(result, Err(ActionRefusal::StalePreconditionRead { key, link: Some(link) })
                if key == fk(SEASON, "SS26") && link == "collections")
            );
            absent(&host, COLLECTION, "C26");
        }
        assert_eq!(host.cell().ledger().len(), if winner { 2 } else { 1 });
    }
    let mut doc = serde_json::to_value(&action).unwrap();
    doc["inputSchema"]["properties"]["optional_season"] = json!({"type":["string","null"]});
    doc["slice"][0]["optional"] = json!(true);
    doc["slice"][0]["key"]["property"]["property"] = json!("optional_season");
    doc["preconditions"] = json!([GUARD]);
    let action = jv(doc);
    for (selector, present) in [
        (None, false),
        (Some(RuntimeValue::Null), false),
        (Some(RuntimeValue::from("SS26")), true),
    ] {
        let mut call = invocation(&action);
        if let Some(value) = selector {
            call.input.insert("optional_season".into(), value);
        }
        let policy = ReadPolicy {
            deny_collection: true,
            ..ReadPolicy::default()
        };
        let mut host = seeded(season(true, "NORN", 0));
        let result = commit_action(&mut host, &catalog, &call, &policy);
        assert_eq!(policy.type_attempts.get(), usize::from(present));
        if present {
            assert_eq!(result.unwrap_err().code(), "action.target_not_found");
            assert_eq!(host.ledger().len(), 1);
        } else {
            let ActionOutcome::Committed { record, .. } = result.unwrap() else {
                panic!("empty link slice")
            };
            let [guard] = record.precondition_outcomes.as_slice() else {
                panic!("one guard")
            };
            assert_eq!(guard.expression, GUARD);
            assert!(guard.satisfied);
        }
    }
}
fn shift_guard_fixture() -> (Vec<ObjectTypeDef>, ActionRoot) {
    let definitions: Vec<ObjectTypeDef> = jv(json!([
        {
            "name": "time.Shift",
            "properties": [
                {"id": "code", "type": {"kind": "text"}},
                {"id": "count", "type": {"kind": "integer"}},
                {"id": "hours", "type": {"kind": "decimal", "scale": 2}},
                {"id": "start_date", "type": {"kind": "date"}},
                {"id": "end_date", "type": {"kind": "date"}}
            ]
        },
        {
            "name": "time.ShiftLog",
            "properties": [
                {"id": "code", "type": {"kind": "text"}},
                {"id": "shift_code", "type": {"kind": "text"}},
                {"id": "extra_hours", "type": {"kind": "decimal", "scale": 2}}
            ]
        }
    ]));
    let mut input = scalar_schema(&[
        ("code", "string"),
        ("shift_code", "string"),
        ("extra_hours", "number"),
    ]);
    input["properties"]["extra_hours"]["nornType"] = json!({"kind":"decimal","scale":2});
    let guard_action: ActionRoot = jv(json!({
        "actionId": "time.shift_log.create",
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": true,
        "ledgered": true,
        "inputSchema": input,
        "outputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
        "slice": [{
            "name": "shift",
            "objectType": "time.Shift",
            "key": {"property": {"from": "input", "property": "shift_code"}}
        }],
        "preconditions": [
            "((slice.shift.count >= 0) and ((slice.shift.hours + input.extra_hours) <= 24.00)) and (date(slice.shift.start_date) < date(slice.shift.end_date))"
        ],
        "writes": [{"entityKind": "time.ShiftLog", "change": "created"}],
        "effectProgram": {
            "kind": "upsert_input_object",
            "objectKind": "time.ShiftLog",
            "objectIdField": "code",
            "entityArtifactId": "time.ShiftLog.entity",
            "entityArtifactVersion": "0.1.0",
            "writeMode": {"kind": "create_only"}
        }
    }));
    (definitions, guard_action)
}

#[test]
fn action_guard_admits_and_evaluates_exact_decimal_with_temporal_builtins() {
    let (types, action) = shift_guard_fixture();
    let catalog = TypeCatalog::new(&types);
    for (start, end, hours, admits) in [
        ("2026-01-01", "2026-01-05", "2.50", true),
        ("2026-01-05", "2026-01-01", "2.50", false),
        ("2026-01-01", "2026-01-05", "16.00", false),
        ("2026-01-01", "2026-01-05", "15.50", true),
    ] {
        let mut host = new_cell().with_types(types.clone());
        put(
            &mut host,
            fk("time.Shift", "SH1"),
            rec(json!({
                "code":"SH1","count":1,"hours":"8.50","start_date":start,"end_date":end
            })),
        );
        let request = call(
            &action,
            "time.shift_log.create.action",
            "0.1.0",
            "time:manager",
            "log",
            1000,
            json!({"code":"LOG1","shift_code":"SH1","extra_hours":hours}),
        );
        let result = commit_action(&mut host, &catalog, &request, &AllowAll);
        if admits {
            assert!(matches!(result, Ok(ActionOutcome::Committed { .. })));
        } else {
            assert_eq!(result.unwrap_err().code(), FAILED);
            assert_eq!(host.ledger().len(), 1);
        }
    }
}

macro_rules! artifact {
    ($root:literal, $name:literal) => {
        j::<Value>(include_str!(concat!(
            "../../../registry/",
            $root,
            "/artifacts/",
            $name,
            ".json"
        )))
    };
}

fn working_window(
    commit: &mut ActionCommit,
    id: &str,
    day: &str,
    start: &str,
    end: &str,
    offset: Option<Value>,
) {
    let mut values = json!({"id":id,"weekday":day,"start_local":start,"end_local":end});
    if let Some(offset) = offset {
        values["end_day_offset"] = offset;
    }
    let key = fk("time.WorkingWindow", id);
    commit
        .writes
        .push(put_fact(key.clone(), FactVersion::ABSENT, rec(values)));
    commit.links.push(add_link(
        LinkKey::new(key, "calendar", fk("time.Calendar", "cal-ny")),
        FactVersion::ABSENT,
        JsonObject::new(),
    ));
}

#[test]
fn civil_window_laws_and_materialization() {
    let types = [
        artifact!("packs/time", "time.Calendar.entity"),
        artifact!("packs/time", "time.WorkingWindow.entity"),
        artifact!("packs/time", "time.MaterializedWindow.entity"),
    ]
    .map(|doc| jv(doc["payload"]["objectType"].clone()));
    let interfaces = [jv(
        artifact!("core", "core.TimeInterval.interface")["payload"]["interface"].clone(),
    )];
    let props: Vec<_> = [
        artifact!("core", "core.time"),
        artifact!("core", "core.value_types.entity"),
    ]
    .into_iter()
    .flat_map(|doc| jv::<Vec<_>>(doc["payload"]["propertyTypes"].clone()))
    .collect();
    let laws = [
        artifact!("packs/time", "time.Calendar.tzdb_version_pinned.law"),
        artifact!("packs/time", "time.WorkingWindow.valid_local_window.law"),
        artifact!(
            "packs/time",
            "time.MaterializedWindow.resolved_matches_bounds.law"
        ),
    ]
    .map(jv);
    let action =
        jv(artifact!("packs/time", "time.window.materialize_interval.action")["payload"].clone());
    let catalog = TypeCatalog::new(&types)
        .with_interfaces(&interfaces)
        .with_property_types(&props)
        .with_governing_laws(&laws);
    let mut host = new_cell()
        .with_types(types.to_vec())
        .with_interfaces(interfaces.to_vec())
        .with_property_types(props.clone())
        .with_governing_laws(laws.to_vec());
    let mut seed = ActionCommit::empty();
    seed.writes.push(put_fact(
        fk("time.Calendar", "cal-ny"),
        FactVersion::ABSENT,
        rec(json!({
            "id":"cal-ny","code":"US-NY","label":"New York","iana_timezone":"America/New_York",
            "dst_policy":"reject","tzdb_version":"2025b","workweek_start":"monday"
        })),
    ));
    for (id, day, start, end, offset) in [
        ("mon", "monday", "09:00", "17:00", None),
        ("fri", "friday", "22:00", "06:00", Some(1)),
        ("sun", "sunday", "22:00", "06:00", Some(1)),
        ("sat", "saturday", "08:00", "08:00", Some(1)),
        ("wed", "wednesday", "22:00", "06:00", Some(1)),
        ("thu", "thursday", "22:00", "06:00", Some(1)),
        ("fold", "saturday", "22:00", "01:30", Some(1)),
    ] {
        working_window(&mut seed, id, day, start, end, offset.map(|x| json!(x)));
    }
    host.commit(seed).unwrap();
    for (start, end, offset, admits) in [
        ("08:00", "08:00", json!(0), false),
        ("09:00", "17:00", json!(-1), false),
        ("22:00", "06:00", json!(2), false),
        ("22:00", "06:00", Value::Null, false),
        ("08:00", "08:00", json!(1), true),
    ] {
        let mut write = ActionCommit::empty();
        working_window(&mut write, "tue", "tuesday", start, end, Some(offset));
        let result = host.commit(write);
        if admits {
            assert!(result.is_ok());
        } else {
            assert_eq!(result.unwrap_err().code(), "core.laws.violated");
        }
    }
    for (index, row) in WINDOWS.lines().enumerate() {
        let parts: Vec<_> = row.split_ascii_whitespace().collect();
        let &[
            window,
            date,
            local_start,
            local_end,
            utc_start,
            utc_end,
            expected,
        ] = parts.as_slice()
        else {
            panic!("{row}")
        };
        let id = format!("mw-{index}");
        let request = call(
            &action,
            "time.window.materialize_interval.action",
            "0.2.0",
            "time:scheduler",
            &id,
            2000,
            json!({
                "id":id,"calendar_id":"cal-ny","working_window_id":window,"calendar_date":date,
                "start_local_at":format!("{local_start}:00"),"end_local_at":format!("{local_end}:00"),
                "starts_at":format!("{utc_start}:00Z"),"ends_at":format!("{utc_end}:00Z"),
                "timezone":"America/New_York","dst_policy":"reject","tzdb_version":"2025b"
            }),
        );
        let before = host.ledger().len();
        let result = commit_action(&mut host, &catalog, &request, &AllowAll);
        let admits = expected == "commit";
        if admits {
            assert!(
                matches!(result, Ok(ActionOutcome::Committed { .. })),
                "{row}"
            );
        } else {
            let refused = result.unwrap_err();
            assert_eq!(refused.code(), FAILED, "{row}");
            if expected == "weekday" {
                assert!(refused.to_string().contains("slice.working_window.weekday"));
            }
            assert_eq!(host.ledger().len(), before, "{row}");
        }
        let key = fk("time.MaterializedWindow", &id);
        assert_eq!(host.load(&key).unwrap().exists(), admits, "{row}");
        for (role, target) in [
            ("calendar", fk("time.Calendar", "cal-ny")),
            ("working_window", fk("time.WorkingWindow", window)),
        ] {
            assert_eq!(
                host.load_link(&LinkKey::new(key.clone(), role, target))
                    .unwrap()
                    .exists(),
                admits,
                "{row}"
            );
        }
    }
}

/// Window, civil date, local bounds, UTC bounds, and expected outcome.
const WINDOWS: &str =
    "fri 2026-06-12 2026-06-12T22:00 2026-06-13T06:00 2026-06-13T02:00 2026-06-13T10:00 commit
fri 2026-06-12 2026-06-12T22:00 2026-06-12T06:00 2026-06-13T02:00 2026-06-12T10:00 refuse
fri 2026-06-12 2026-06-12T22:00 2026-06-14T06:00 2026-06-13T02:00 2026-06-14T10:00 refuse
mon 2026-06-15 2026-06-15T09:00 2026-06-16T17:00 2026-06-15T13:00 2026-06-16T21:00 refuse
sun 2026-06-14 2026-06-14T22:00 2026-06-15T06:00 2026-06-15T02:00 2026-06-15T10:00 commit
sun 2026-06-15 2026-06-15T22:00 2026-06-16T06:00 2026-06-16T02:00 2026-06-16T10:00 refuse
sat 2026-03-07 2026-03-07T08:00 2026-03-08T08:00 2026-03-07T13:00 2026-03-08T12:00 commit
sat 2026-03-07 2026-03-07T08:00 2026-03-08T08:00 2026-03-07T13:00 2026-03-08T13:00 refuse
sat 2026-10-31 2026-10-31T08:00 2026-11-01T08:00 2026-10-31T12:00 2026-11-01T13:00 commit
sat 2026-10-31 2026-10-31T08:00 2026-11-01T08:00 2026-10-31T12:00 2026-11-01T12:00 refuse
thu 2026-12-31 2026-12-31T22:00 2027-01-01T06:00 2027-01-01T03:00 2027-01-01T11:00 commit
wed 2024-02-28 2024-02-28T22:00 2024-02-29T06:00 2024-02-29T03:00 2024-02-29T11:00 commit
wed 2024-02-28 2024-02-28T22:00 2024-03-01T06:00 2024-02-29T03:00 2024-03-01T11:00 refuse
sat 2026-02-28 2026-02-28T08:00 2026-03-01T08:00 2026-02-28T13:00 2026-03-01T13:00 commit
sat 2026-02-28 2026-02-28T08:00 2026-02-29T08:00 2026-02-28T13:00 2026-03-01T13:00 refuse
fold 2026-10-31 2026-10-31T22:00 2026-11-01T01:30 2026-11-01T02:00 2026-11-01T05:30 refuse
fold 2026-10-31 2026-10-31T22:00 2026-11-01T01:30 2026-11-01T02:00 2026-11-01T06:30 refuse
mon 2026-06-15 2026-06-15T09:00 2026-06-15T17:00 2026-06-15T13:00 2026-06-15T21:00 commit
mon 2026-06-16 2026-06-16T09:00 2026-06-16T17:00 2026-06-16T13:00 2026-06-16T21:00 weekday";
