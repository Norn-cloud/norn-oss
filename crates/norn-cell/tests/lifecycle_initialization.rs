#![cfg(feature = "native")]
//! GRAPH-STATE-1 at the shared canonical commit boundary through `SqliteCell`.

use super::common;
use crate::hegel_support::{assert_hegel, draw};

use norn_cell::SqliteCell;
use norn_ir::{
    DecisionOutput, FactChange, ObjectTypeDef, ObjectTypeName, PropertyId, TransitionId,
};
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
const TYPES_JSON: &str = r#"[{"name":"test.Document","properties":[{"id":"status","default":"draft","type":{"kind":"enum","values":[{"value":"draft"},{"value":"submitted"},{"value":"published"}]}},{"id":"pages","type":{"kind":"integer"}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["published"],"transitions":[{"id":"submit","from":["draft"],"to":"submitted","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"pages"}}},{"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}]},{"id":"publish","from":["submitted"],"to":"published"}]}]},{"name":"test.Batch","properties":[{"id":"state","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"sealed"}]}},{"id":"size","default":"1","type":{"kind":"integer"}}],"lifecycles":[{"property":"state","initial":["open"],"terminal":["sealed"],"transitions":[{"id":"seal","from":["open"],"to":"sealed","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"size"}}},{"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"gt","lhs":0,"rhs":1}}],"result":2}}]}]}]},{"name":"test.Memo","extends":"test.Record"},{"name":"test.Record","properties":[{"id":"phase","default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"lifecycles":[{"property":"phase","initial":["open"],"terminal":["closed"],"transitions":[{"id":"close","from":["open"],"to":"closed"}]}]},{"name":"test.Report","extends":"test.Record","properties":[{"id":"review","default":"pending","type":{"kind":"enum","values":[{"value":"pending"},{"value":"approved"}]}}],"lifecycles":[{"property":"review","initial":["pending"],"terminal":["approved"],"transitions":[{"id":"approve","from":["pending"],"to":"approved"}]}]},{"name":"test.Ticket","properties":[{"id":"state","type":{"kind":"enum","values":[{"value":"new"},{"value":"done"}]}}],"lifecycles":[{"property":"state","initial":["new"],"terminal":["done"],"transitions":[{"id":"finish","from":["new"],"to":"done"}]}]},{"name":"test.Grant","properties":[{"id":"state","protected":true,"default":"open","type":{"kind":"enum","values":[{"value":"open"},{"value":"closed"}]}}],"lifecycles":[{"property":"state","initial":["open"],"terminal":["closed"],"transitions":[{"id":"close","from":["open"],"to":"closed"}]}]},{"name":"test.Window","properties":[{"id":"status","default":"draft","type":{"kind":"enum","values":[{"value":"draft"},{"value":"accepted"}]}},{"id":"a","type":{"kind":"timestamp","timezone":"offset"}},{"id":"b","type":{"kind":"timestamp","timezone":"offset"}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["accepted"],"transitions":[{"id":"accept","from":["draft"],"to":"accepted","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"a"}}},{"id":1,"ty":{"kind":"instant"},"op":{"kind":"read","path":{"alias":"self","property":"b"}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ne","lhs":0,"rhs":1}}],"result":2}}]}]}]},{"name":"test.Claim","properties":[{"id":"status","default":"draft","type":{"kind":"enum","values":[{"value":"draft"},{"value":"granted"}]}},{"id":"verified","protected":true,"default":false,"type":{"kind":"boolean"}}],"lifecycles":[{"property":"status","initial":["draft"],"terminal":["granted"],"transitions":[{"id":"grant","from":["draft"],"to":"granted","guards":[{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"bool"},"op":{"kind":"read","path":{"alias":"self","property":"verified"}}},{"id":1,"ty":{"kind":"bool"},"op":{"kind":"const","value":{"kind":"bool","value":true}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"eq","lhs":0,"rhs":1}}],"result":2}}]}]}]}]"#;
const PROVENANCE_JSON: &str = r#"{"source":{"system":"synthetic","record":"document/D-1"},"mappingVersion":"fixture.document@1","recordedAt":"2026-11-01T00:00:00Z","sourceFields":["pages"]}"#;

#[allow(clippy::expect_used, reason = "test fixture setup")]
fn open<E>() -> SqliteCell<E, JsonObject, JsonObject> {
    let types: Vec<ObjectTypeDef> = serde_json::from_str(TYPES_JSON).expect("definitions decode");
    SqliteCell::open_in_memory(
        common::model_of(&types),
        SCOPE,
        |command: &norn_kernel::Command<JsonObject>| command.payload.clone(),
    )
    .expect("opens")
}
fn cell() -> Cell {
    open()
}
#[allow(clippy::expect_used, reason = "test fixture setup")]
fn values(value: serde_json::Value) -> JsonObject {
    serde_json::from_value(value).expect("values")
}
fn document() -> FactKey {
    FactKey::new("test.Document", "D-1")
}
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
#[allow(clippy::expect_used, reason = "test fixture assertions")]
fn snapshot<E: serde::Serialize + 'static>(
    cell: &SqliteCell<E, JsonObject, JsonObject>,
    key: &FactKey,
) -> (String, String, FactVersion) {
    let head = cell.owner().verified_head().expect("verified head");
    let dump = cell.owner().read().dump().expect("dump");
    let state = cell.load(key).expect("loads");
    assert!(state.values.is_none(), "{key} must not exist");
    (format!("{head:?}"), format!("{dump:?}"), state.version)
}
#[allow(clippy::panic, reason = "test fixture assertions")]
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
fn create_and_publish(pages: u64) -> DecisionOutput {
    let key = document();
    let tr = |id: &str| FactChange::Transition {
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
                values: values(json!({"pages": pages})),
            },
            tr("submit"),
            tr("publish"),
        ],
        links: vec![],
        commands: vec![],
        timers: vec![],
    }
}
#[allow(clippy::expect_used, reason = "test fixture setup")]
fn prepared_create_and_publish(cell: &Cell, pages: u64) -> Commit {
    let model = cell.owner().model().clone();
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
#[allow(clippy::expect_used, reason = "test fixture setup")]
fn status(cell: &Cell, key: &FactKey) -> Option<String> {
    cell.load(key)
        .expect("loads")
        .values
        .and_then(|v| v.get("status").and_then(|s| s.as_str().map(str::to_owned)))
}

#[allow(clippy::expect_used, reason = "test fixture setup")]
fn observe_document(
    cell: &ObservedCell,
) -> (
    CellCommit<ObservationEvent, JsonObject, JsonObject>,
    ObservationAuthorization,
) {
    let model = cell.owner().model().clone();
    let catalog = model.type_catalog();
    let key = document();
    let slice = load_slice(cell, [key.clone()]).expect("slice");
    let provenance: norn_ir::provenance::InstanceProvenance =
        serde_json::from_str(PROVENANCE_JSON).expect("source provenance");
    prepare_observed_snapshot(
        &catalog,
        &slice,
        &turn("observe"),
        ObservedSnapshot {
            key: &key,
            values: &values(json!({"pages": 2})),
            lifecycles: &[],
            provenance: &provenance,
        },
    )
    .expect("sealed observed write")
    .into_parts()
}

#[test]
fn a_legal_create_and_transition_in_one_commit_is_admitted() {
    assert_hegel(5, |tc| {
        let pages = draw(&tc, 1u64..10_000);
        let mut cell = cell();
        let model = cell.owner().model().clone();
        let catalog = model.type_catalog();
        let slice = load_slice(&cell, [document()]).expect("slice");
        let output = create_and_publish(pages);
        commit_decision(
            &mut cell,
            &catalog,
            &slice,
            &turn("create-and-publish"),
            &output,
        )
        .expect("create, submit and publish in one decision");
        assert_eq!(status(&cell, &document()).as_deref(), Some("published"));
        let mut direct = self::cell();
        let prepared = prepared_create_and_publish(&direct, pages);
        direct
            .commit(prepared)
            .expect("legal sequence admitted on direct path");
        assert_eq!(status(&direct, &document()).as_deref(), Some("published"));
    });
}

#[test]
fn a_sealed_observation_exempts_only_its_own_writes() {
    assert_hegel(5, |tc| {
        let pages = draw(&tc, 1u64..10_000);
        let mut cell: ObservedCell = open();
        let observed = document();
        let forged = FactKey::new("test.Document", "D-2");
        let before = (snapshot(&cell, &observed), snapshot(&cell, &forged));
        let (mut commit, authorization) = observe_document(&cell);
        commit.writes.push(FactWrite {
            key: forged.clone(),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: values(json!({"status": "published", "pages": pages})),
            },
        });
        let (refused, _) = refusal(
            cell.commit_observed(commit, authorization)
                .expect_err("unsealed write is an ordinary first write"),
        );
        assert_eq!(refused, forged);
        assert_eq!(
            (snapshot(&cell, &observed), snapshot(&cell, &forged)),
            before
        );
        let (commit, authorization) = observe_document(&cell);
        cell.commit_observed(commit, authorization)
            .expect("sealed observation commits");
        assert!(cell.load(&observed).expect("loads").values.is_some());
    });
}

#[test]
fn concurrent_first_writes_admit_one_legal_creation_and_leave_no_partial_effects() {
    assert_hegel(5, |tc| {
        let pages = draw(&tc, 1u64..10_000);
        let mut cell = cell();
        let key = document();
        let before = snapshot(&cell, &key);
        let forged = put(
            &key,
            values(json!({"status": "published", "pages": pages})),
            vec![],
        );
        let legal = put(
            &key,
            values(json!({"status": "draft", "pages": pages})),
            vec![],
        );
        let racing = put(
            &key,
            values(json!({"status": "draft", "pages": pages.saturating_add(1)})),
            vec![],
        );
        refusal(cell.commit(forged.clone()).expect_err("forged first write"));
        assert_eq!(snapshot(&cell, &key), before);
        let receipt = cell.commit(legal).expect("legal first write wins");
        assert_eq!(receipt.written[0].version, FactVersion(1));
        assert!(matches!(
            cell.commit(racing).expect_err("exists"),
            CommitError::Conflict { .. }
        ));
        assert!(matches!(
            cell.commit(forged).expect_err("exists"),
            CommitError::Conflict { .. }
        ));
        assert_eq!(status(&cell, &key).as_deref(), Some("draft"));
        assert_eq!(cell.load(&key).expect("loads").version, FactVersion(1));
    });
}
