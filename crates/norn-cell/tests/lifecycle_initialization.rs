#![cfg(feature = "native")]

//! GRAPH-STATE-1 at the shared canonical commit boundary, through the
//! production `SqliteCell` host: the first write of a lifecycle-bearing
//! object begins every effective lifecycle (inherited ones included) in an
//! admitted initial state, or reaches its written state only through the
//! transitions the same commit records, replayed in order from
//! initialization. A refused first write leaves no effect: no row, no
//! version, no ledger entry.

use super::common;

use norn_cell::SqliteCell;
use norn_ir::{DecisionOutput, FactChange, ObjectTypeName, PropertyId, TransitionId};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::snapshot_observe::{ObservedSnapshot, prepare_observed_snapshot};
use norn_kernel::{
    CellCommit, CellHost, CommitError, DecisionTurn, EnvelopeLimits, FactEvent, FactKey,
    FactMutation, FactVersion, FactWrite, LifecycleInitRefusal, LogicalTime,
    ObservationAuthorization, ObservationEvent, World, commit_decision,
    decision_cell_commit_with_host, load_slice,
};
use serde_json::json;

type Cell = SqliteCell<FactEvent, JsonObject, JsonObject>;
type ObservedCell = SqliteCell<ObservationEvent, JsonObject, JsonObject>;
type Commit = CellCommit<FactEvent, JsonObject, JsonObject>;

const SCOPE: &str = "org_demo/dev";

fn cell() -> Cell {
    open()
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
/// A domain-neutral model: guarded lifecycles ([`guarded_types`]), an
/// inherited one ([`hierarchy_types`]), and guards over temporal and
/// rules-only inputs ([`replay_types`]).
fn open<E>() -> SqliteCell<E, JsonObject, JsonObject> {
    let types = guarded_types()
        .into_iter()
        .chain(hierarchy_types())
        .chain(replay_types())
        .map(|value| serde_json::from_value(value).expect("definition decodes"))
        .collect::<Vec<norn_ir::ObjectTypeDef>>();
    SqliteCell::open_in_memory(
        common::model_of(&types),
        SCOPE,
        |command: &norn_kernel::Command<JsonObject>| command.payload.clone(),
    )
    .expect("opens")
}

/// Lifecycles whose transitions are guarded.
fn guarded_types() -> [serde_json::Value; 2] {
    [
        json!({
            "name": "test.Document",
            "properties": [
                { "id": "status", "default": "draft", "type": { "kind": "enum", "values": [
                    { "value": "draft" }, { "value": "submitted" }, { "value": "published" }
                ] } },
                { "id": "pages", "type": { "kind": "integer" } }
            ],
            "lifecycles": [{
                "property": "status",
                "initial": ["draft"],
                "terminal": ["published"],
                "transitions": [
                    { "id": "submit", "from": ["draft"], "to": "submitted",
                      "guards": ["self.pages > 0"] },
                    { "id": "publish", "from": ["submitted"], "to": "published" }
                ]
            }]
        }),
        json!({
            "name": "test.Batch",
            "properties": [
                { "id": "state", "default": "open", "type": { "kind": "enum", "values": [
                    { "value": "open" }, { "value": "sealed" }
                ] } },
                { "id": "size", "default": "1", "type": { "kind": "integer" } }
            ],
            "lifecycles": [{
                "property": "state",
                "initial": ["open"],
                "terminal": ["sealed"],
                "transitions": [{ "id": "seal", "from": ["open"], "to": "sealed",
                                  "guards": ["self.size > 0"] }]
            }]
        }),
    ]
}

/// An inherited lifecycle beside the subtype's own, a sibling subtype that
/// adds none, and a lifecycle with no default state.
fn hierarchy_types() -> [serde_json::Value; 4] {
    [
        json!({ "name": "test.Memo", "extends": "test.Record" }),
        json!({
            "name": "test.Record",
            "properties": [
                { "id": "phase", "default": "open", "type": { "kind": "enum", "values": [
                    { "value": "open" }, { "value": "closed" }
                ] } }
            ],
            "lifecycles": [{
                "property": "phase",
                "initial": ["open"],
                "terminal": ["closed"],
                "transitions": [{ "id": "close", "from": ["open"], "to": "closed" }]
            }]
        }),
        json!({
            "name": "test.Report",
            "extends": "test.Record",
            "properties": [
                { "id": "review", "default": "pending", "type": { "kind": "enum", "values": [
                    { "value": "pending" }, { "value": "approved" }
                ] } }
            ],
            "lifecycles": [{
                "property": "review",
                "initial": ["pending"],
                "terminal": ["approved"],
                "transitions": [{ "id": "approve", "from": ["pending"], "to": "approved" }]
            }]
        }),
        json!({
            "name": "test.Ticket",
            "properties": [
                { "id": "state", "type": { "kind": "enum", "values": [
                    { "value": "new" }, { "value": "done" }
                ] } }
            ],
            "lifecycles": [{
                "property": "state",
                "initial": ["new"],
                "terminal": ["done"],
                "transitions": [{ "id": "finish", "from": ["new"], "to": "done" }]
            }]
        }),
    ]
}

/// A rules-only lifecycle, and guards over a temporal comparison and over a
/// rules-only property.
fn replay_types() -> [serde_json::Value; 3] {
    [
        json!({
            "name": "test.Grant",
            "properties": [
                { "id": "state", "protected": true, "default": "open",
                  "type": { "kind": "enum", "values": [
                    { "value": "open" }, { "value": "closed" }
                ] } }
            ],
            "lifecycles": [{
                "property": "state",
                "initial": ["open"],
                "terminal": ["closed"],
                "transitions": [{ "id": "close", "from": ["open"], "to": "closed" }]
            }]
        }),
        json!({
            "name": "test.Window",
            "properties": [
                { "id": "status", "default": "draft", "type": { "kind": "enum", "values": [
                    { "value": "draft" }, { "value": "accepted" }
                ] } },
                { "id": "a", "type": { "kind": "timestamp", "timezone": "offset" } },
                { "id": "b", "type": { "kind": "timestamp", "timezone": "offset" } }
            ],
            "lifecycles": [{
                "property": "status",
                "initial": ["draft"],
                "terminal": ["accepted"],
                "transitions": [{ "id": "accept", "from": ["draft"], "to": "accepted",
                                  "guards": ["self.a != self.b"] }]
            }]
        }),
        json!({
            "name": "test.Claim",
            "properties": [
                { "id": "status", "default": "draft", "type": { "kind": "enum", "values": [
                    { "value": "draft" }, { "value": "granted" }
                ] } },
                { "id": "verified", "protected": true, "default": false,
                  "type": { "kind": "boolean" } }
            ],
            "lifecycles": [{
                "property": "status",
                "initial": ["draft"],
                "terminal": ["granted"],
                "transitions": [{ "id": "grant", "from": ["draft"], "to": "granted",
                                  "guards": ["self.verified == true"] }]
            }]
        }),
    ]
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
fn values(value: serde_json::Value) -> JsonObject {
    serde_json::from_value(value).expect("values")
}

fn document() -> FactKey {
    FactKey::new("test.Document", "D-1")
}

/// A first write of `key` with `values` and the recorded `events`.
fn put<E>(
    key: &FactKey,
    values: JsonObject,
    events: Vec<E>,
) -> CellCommit<E, JsonObject, JsonObject> {
    CellCommit {
        writes: vec![FactWrite {
            key: key.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put { values },
        }],
        events,
        ..CellCommit::empty()
    }
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
/// Everything a refusal must leave untouched: the verified ledger head, the
/// stored rows, and the object's absence (no burned version).
fn snapshot<E: serde::Serialize + 'static>(
    cell: &SqliteCell<E, JsonObject, JsonObject>,
    key: &FactKey,
) -> (String, String, FactVersion) {
    let head = cell.store().verified_head().expect("verified head");
    let dump = cell.store().read().dump().expect("dump");
    let state = cell.load(key).expect("loads");
    assert!(state.values.is_none(), "{key} must not exist");
    (format!("{head:?}"), format!("{dump:?}"), state.version)
}

#[allow(
    clippy::panic,
    reason = "test fixture: a failed setup step fails the test"
)]
fn refusal(error: CommitError<norn_cell::CellError>) -> (FactKey, LifecycleInitRefusal) {
    let CommitError::LifecycleInitialization { key, refusal } = error else {
        panic!("expected a lifecycle initialization refusal, got {error:?}");
    };
    (key, *refusal)
}

fn turn(id: &str) -> DecisionTurn {
    DecisionTurn {
        id: id.to_owned(),
        now: LogicalTime::from_millis(1),
        world: World::Main,
        consumes: None,
    }
}

/// Create a document with `pages`, then submit and publish it, as one decision.
fn create_and_publish(pages: u64) -> DecisionOutput {
    let key = document();
    let transition = |id: &str| FactChange::Transition {
        object_type: ObjectTypeName(key.object_type.as_str().into()),
        key: key.key.clone(),
        lifecycle: PropertyId("status".into()),
        transition: TransitionId(id.into()),
    };
    DecisionOutput {
        facts: vec![
            FactChange::Create {
                object_type: ObjectTypeName(key.object_type.as_str().into()),
                key: key.key.clone(),
                values: values(json!({ "pages": pages })),
            },
            transition("submit"),
            transition("publish"),
        ],
        links: vec![],
        commands: vec![],
        timers: vec![],
    }
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
/// The kernel-prepared commit of [`create_and_publish`] on `cell`.
fn prepared_create_and_publish(cell: &Cell, pages: u64) -> Commit {
    let model = cell.store().model().clone();
    let catalog = model.type_catalog();
    let slice = load_slice(cell, [document()]).expect("slice");
    decision_cell_commit_with_host(
        cell,
        &catalog,
        &slice,
        &turn("prepare"),
        &create_and_publish(pages),
        &EnvelopeLimits::V1,
    )
    .expect("a legal create-and-transition prepares")
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
fn status(cell: &Cell, key: &FactKey) -> Option<String> {
    cell.load(key).expect("loads").values.and_then(|values| {
        values
            .get("status")
            .and_then(|v| v.as_str().map(str::to_owned))
    })
}

#[test]
fn a_legal_create_and_transition_in_one_commit_is_admitted() {
    let mut cell = cell();
    let model = cell.store().model().clone();
    let catalog = model.type_catalog();
    let slice = load_slice(&cell, [document()]).expect("slice");
    commit_decision(
        &mut cell,
        &catalog,
        &slice,
        &turn("create-and-publish"),
        &create_and_publish(3),
    )
    .expect("create, submit and publish in one decision");
    assert_eq!(status(&cell, &document()).as_deref(), Some("published"));

    let mut direct = self::cell();
    let prepared = prepared_create_and_publish(&direct, 3);
    direct
        .commit(prepared)
        .expect("a legal recorded sequence is admitted on the direct path");
    assert_eq!(status(&direct, &document()).as_deref(), Some("published"));
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
/// The synthetic source snapshot the observation fixtures cite.
fn source_provenance() -> norn_ir::provenance::InstanceProvenance {
    serde_json::from_value(json!({
        "source": { "system": "synthetic", "record": "document/D-1" },
        "mappingVersion": "fixture.document@1",
        "recordedAt": "2026-11-01T00:00:00Z",
        "sourceFields": ["pages"]
    }))
    .expect("source provenance")
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
/// A sealed observation that creates `D-1` with `pages`.
fn observe_document(
    cell: &ObservedCell,
) -> (
    CellCommit<ObservationEvent, JsonObject, JsonObject>,
    ObservationAuthorization,
) {
    let model = cell.store().model().clone();
    let catalog = model.type_catalog();
    let key = document();
    let slice = load_slice(cell, [key.clone()]).expect("slice");
    let provenance = source_provenance();
    prepare_observed_snapshot(
        &catalog,
        &slice,
        &turn("observe"),
        ObservedSnapshot {
            key: &key,
            values: &values(json!({ "pages": 2 })),
            lifecycles: &[],
            provenance: &provenance,
        },
    )
    .expect("sealed observed write")
    .into_parts()
}

#[test]
fn a_sealed_observation_exempts_only_its_own_writes() {
    let mut cell: ObservedCell = open();
    let observed = document();
    let forged = FactKey::new("test.Document", "D-2");
    let before = (snapshot(&cell, &observed), snapshot(&cell, &forged));

    let (mut commit, authorization) = observe_document(&cell);
    commit.writes.push(FactWrite {
        key: forged.clone(),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: values(json!({ "status": "published", "pages": 1 })),
        },
    });
    let (refused, _) = refusal(
        cell.commit_observed(commit, authorization)
            .expect_err("the unsealed write is an ordinary first write"),
    );
    assert_eq!(refused, forged);
    assert_eq!(
        (snapshot(&cell, &observed), snapshot(&cell, &forged)),
        before
    );

    let (commit, authorization) = observe_document(&cell);
    cell.commit_observed(commit, authorization)
        .expect("the sealed observation commits");
    assert!(cell.load(&observed).expect("loads").values.is_some());
}

#[test]
fn concurrent_first_writes_admit_one_legal_creation_and_leave_no_partial_effects() {
    let mut cell = cell();
    let key = document();
    let before = snapshot(&cell, &key);

    let forged = put(
        &key,
        values(json!({ "status": "published", "pages": 1 })),
        vec![],
    );
    let legal = put(
        &key,
        values(json!({ "status": "draft", "pages": 1 })),
        vec![],
    );
    let racing = put(
        &key,
        values(json!({ "status": "draft", "pages": 2 })),
        vec![],
    );
    refusal(cell.commit(forged.clone()).expect_err("forged first write"));
    assert_eq!(snapshot(&cell, &key), before);
    let receipt = cell.commit(legal).expect("the legal first write wins");
    assert_eq!(receipt.written[0].version, FactVersion(1));

    assert!(matches!(
        cell.commit(racing).expect_err("the object now exists"),
        CommitError::Conflict { .. }
    ));
    assert!(matches!(
        cell.commit(forged).expect_err("the object now exists"),
        CommitError::Conflict { .. }
    ));
    assert_eq!(status(&cell, &key).as_deref(), Some("draft"));
    assert_eq!(cell.load(&key).expect("loads").version, FactVersion(1));
}

/// A first `Put` of `key` with `written`, recording `events` for it.
fn evidence(key: &FactKey, written: serde_json::Value, events: Vec<FactEvent>) -> Commit {
    put(key, values(written), events)
}

fn created(key: &FactKey, created: serde_json::Value) -> FactEvent {
    FactEvent::Created {
        key: key.clone(),
        values: values(created),
    }
}

#[allow(
    clippy::expect_used,
    reason = "test fixture: a failed setup step fails the test"
)]
fn set(key: &FactKey, property: &str, value: serde_json::Value) -> FactEvent {
    FactEvent::Set {
        key: key.clone(),
        property: PropertyId(property.into()),
        value: serde_json::from_value(value).expect("value"),
    }
}

fn fired(key: &FactKey, lifecycle: &str, transition: &str, from: &str, to: &str) -> FactEvent {
    FactEvent::Transitioned {
        key: key.clone(),
        lifecycle: PropertyId(lifecycle.into()),
        transition: TransitionId(transition.into()),
        from: from.into(),
        to: to.into(),
    }
}

fn deleted(key: &FactKey) -> FactEvent {
    FactEvent::Deleted { key: key.clone() }
}

fn modified(key: &FactKey, before: serde_json::Value, after: serde_json::Value) -> FactEvent {
    FactEvent::Modified {
        key: key.clone(),
        before_version: FactVersion(1),
        after_version: FactVersion(2),
        before: values(before),
        after: values(after),
        changed_properties: vec![PropertyId("pages".into())],
    }
}
