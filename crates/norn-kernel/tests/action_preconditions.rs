#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test fixtures and assertions"
)]

use crate::support::{
    AllowAll, Cell, HookCell, demo_scope, fk, j, jv, main_turn, new_cell, put_commit, rec,
};
use norn_ir::{ActionRoot, ObjectTypeDef, RuntimeValue, SliceKey};
use norn_kernel::cell_host::{BoundedFact, JsonObject};
use norn_kernel::{
    ACTION_CALL_TYPE, ActionAuthorizer, ActionAuthzRequest, ActionCall, ActionDenial,
    ActionOutcome, ActionReadAuthzRequest, ActionReadTypeAuthzRequest, ActionRefusal, CellCommit,
    CellHost, CommitError, CommitReceipt, DueTimer, FactEvent, FactKey, FactState, FactVersion,
    LinkKey, Observed, Performed, TypeCatalog, commit_action,
};
use norn_testkit::insta;
use serde_json::{Value, json};
use std::cell::{Cell as Counter, RefCell};
use std::convert::Infallible;

const SEASON: &str = "fashion.Season";
const COLLECTION: &str = "fashion.Collection";
const GUARD: &str = "len(slice.collections) == 0";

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
        insta::allow_duplicates! { insta::assert_snapshot!(refused.to_string(), @"the target object was not found"); }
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
