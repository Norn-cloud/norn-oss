#![allow(
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]
use crate::support::{fk, j, jv, main_turn, observed_snapshot, rec};
use norn_ir::PropertyId;
use norn_ir::mapping::ObservedLifecycleSnapshot;
use norn_ir::provenance::InstanceProvenance;
use norn_ir::{ObjectTypeDef, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::governing_laws::NoLinkTargets;
use norn_kernel::snapshot_observe::{
    ObservationRefusal, ObservedDelete, ObservedSnapshot, commit_observed_snapshot,
    finding_rule_is_violated, prepare_observed_delete, prepare_observed_snapshot, tombstone_key,
    verify_finding_values,
};
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitReceipt, DecisionRefusal, DecisionTurn,
    FactExpectation, FactKey, FactSlice, FactVersion, LogicalTime, ObservationAuthorization,
    ObservationEvent, ObservationId, Observed, PredicateQuery, PredicateReadExpectation,
    Provenance, TypeCatalog, load_slice,
};
use norn_testkit::{
    cell_host::MemoryCell,
    hegel::{self, generators as gs},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
type Cell = MemoryCell<ObservationEvent, JsonObject, JsonObject>;
type Commit = CellCommit<ObservationEvent, JsonObject, JsonObject>;
const ORDER: &str = "test.SnapshotOrder";
const ABSENT: FactVersion = FactVersion::ABSENT;
fn cell() -> Cell {
    MemoryCell::new(|_| JsonObject::new())
}
fn provenance(rule: &str) -> InstanceProvenance {
    jv(json!({
        "source":{"system":"ERPNext","record":"Sales Order/SO-0001"},"mappingVersion":"erpnext.norn_core@0.2.0",
        "transform":rule,"observedAt":"2026-09-30T09:00:00Z","recordedAt":"2026-10-01T00:00:00Z"
    }))
}
fn turn(cell: &mut Cell, id: &str) -> DecisionTurn {
    let now = LogicalTime::from_millis(1000);
    assert!(cell.inject(Observed {
        id: ObservationId(id.into()),
        input: JsonObject::new(),
        provenance: Provenance {
            source: "ERPNext".into(),
            source_id: "Sales Order/SO-0001".into(),
            observed_at: now,
            mapping_version: "erpnext.norn_core@0.2.0".into()
        },
    }));
    let mut turn = main_turn(id, 1000);
    turn.consumes = Some(cell.observe().unwrap().unwrap().consumed());
    turn
}
fn status(state: Option<&str>, provenance: &InstanceProvenance) -> Vec<ObservedLifecycleSnapshot> {
    state
        .into_iter()
        .map(|state| ObservedLifecycleSnapshot {
            property: PropertyId("status".into()),
            state: state.into(),
            provenance: provenance.clone(),
        })
        .collect()
}
fn slice(cell: &Cell, key: &FactKey) -> FactSlice {
    load_slice(cell, [key.clone(), tombstone_key(key)]).unwrap()
}
fn value(cell: &Cell, key: &FactKey, property: &str) -> RuntimeValue {
    cell.load(key).unwrap().values.unwrap()[property].clone()
}
fn capture(
    cell: &mut Cell,
    catalog: &TypeCatalog<'_>,
    turn: &DecisionTurn,
    snapshot: ObservedSnapshot<'_>,
) -> CommitReceipt {
    let slice = slice(cell, snapshot.key);
    commit_observed_snapshot(cell, catalog, &slice, turn, snapshot).unwrap()
}
fn model(transitions: &[Value]) -> ObjectTypeDef {
    jv(json!({
        "name":ORDER, "properties":[{"id":"amount","type":{"kind":"integer"},"default":"0"},
        {"id":"status","type":{"kind":"enum","values":[{"value":"draft"},{"value":"submitted"},
        {"value":"pending"},{"value":"review"},{"value":"approved"},{"value":"cancelled"}]},"default":"draft"}],
        "lifecycles":[{"property":"status","initial":["draft"],"terminal":["approved","cancelled"],"transitions":transitions}]
    }))
}
fn transition(id: &str, from: &str, to: &str) -> Value {
    json!({"id":id,"from":[from],"to":to})
}
fn chain(steps: usize) -> ObjectTypeDef {
    let states: Vec<_> = (0..=steps).map(|i| format!("state_{i}")).collect();
    let values: Vec<_> = states.iter().map(|state| json!({"value":state})).collect();
    let transitions: Vec<_> = states
        .windows(2)
        .enumerate()
        .map(|(i, pair)| transition(&format!("advance_{i}"), &pair[0], &pair[1]))
        .collect();
    jv(json!({"name":ORDER,
        "properties":[{"id":"status","type":{"kind":"enum","values":values},"default":states[0]}],
        "lifecycles":[{"property":"status","initial":[states[0]],"terminal":[states[steps]],"transitions":transitions}]
    }))
}
#[test]
fn protected_delete_and_defaultless_initialization() {
    norn_testkit::finite::check_property([false, true], |protected_status| {
        let mut ty = chain(1);
        ty.properties[0].protected = protected_status;
        let mut initial = ty.clone();
        initial.properties[0].default = None;
        let key = fk(ORDER, "protected-delete");
        let prov = provenance("protected.delete");
        let turn = main_turn("seed", 1000);
        let mut initialized = cell();
        let initial_catalog = TypeCatalog::new([&initial]);
        let empty = JsonObject::new();
        let snapshot = observed_snapshot(&key, &empty, &[], &prov);
        capture(&mut initialized, &initial_catalog, &turn, snapshot);
        assert_eq!(
            value(&initialized, &key, "status"),
            RuntimeValue::from("state_0")
        );
        let property = if protected_status {
            "status"
        } else {
            ty.properties.push(j(r#"{"id":"system_marker","type":{"kind":"text"},"protected":true,"default":"initial"}"#));
            "system_marker"
        };
        let catalog = TypeCatalog::new([&ty]);
        let mut cell = cell();
        capture(&mut cell, &catalog, &turn, snapshot);
        let stored = cell.load(&key).unwrap();
        let ledger = cell.ledger().to_vec();
        let before = slice(&cell, &key);
        for target in [None, Some("state_0"), Some("state_1")] {
            let statuses = status(target, &prov);
            let error = prepare_observed_delete(
                &catalog,
                &before,
                &turn,
                ObservedDelete {
                    key: &key,
                    lifecycles: &statuses,
                    provenance: &prov,
                },
            )
            .unwrap_err();
            assert!(
                matches!(error, ObservationRefusal::Properties(error) if matches!(error.as_ref(),
                DecisionRefusal::InvalidOutput { reason } if reason.contains(property) && reason.contains("protected")))
            );
            assert_eq!(cell.load(&key).unwrap(), stored);
            assert_eq!(cell.ledger(), ledger);
            assert!(!cell.load(&tombstone_key(&key)).unwrap().exists());
        }
    });
}
fn delete(
    cell: &mut Cell,
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    target: Option<&str>,
) -> Vec<ObservationEvent> {
    let prov = provenance("snapshot.delete");
    let stages = status(target, &prov);
    let prepared = prepare_observed_delete(
        catalog,
        &slice(cell, key),
        &main_turn("delete", 1000),
        ObservedDelete {
            key,
            lifecycles: &stages,
            provenance: &prov,
        },
    )
    .unwrap();
    let (commit, auth) = prepared.into_parts();
    if commit
        .writes
        .iter()
        .any(|w| w.key == tombstone_key(key) && w.expected != ABSENT)
    {
        assert_eq!(
            cell.commit(commit.clone()).unwrap_err(),
            CommitError::IdentityReuse
        );
    }
    let events = commit.events.clone();
    cell.commit_observed(commit, auth).unwrap();
    events
}
#[derive(Clone, Copy, Debug)]
enum Edit {
    Capture(i64),
    Delete(Option<&'static str>),
}
fn check_history(steps: &[Edit]) {
    let ty = model(&[transition("approve", "draft", "approved")]);
    let catalog = TypeCatalog::new([&ty]);
    let key = fk(ORDER, "SO-1");
    let tombstone = tombstone_key(&key);
    let prov = provenance("snapshot.subject");
    let mut cell = cell();
    let (mut amount, mut deleted, mut version) = (None, false, ABSENT);
    for (i, &edit) in steps.iter().enumerate() {
        match edit {
            Edit::Capture(next) => {
                let before = cell.ledger().len();
                let turn = main_turn(format!("capture-{i}"), 1000);
                capture(
                    &mut cell,
                    &catalog,
                    &turn,
                    observed_snapshot(&key, &rec(json!({"amount":next})), &[], &prov),
                );
                assert_eq!(cell.ledger().len(), before.saturating_add(1));
                let events = &cell.ledger()[before].events;
                assert_eq!(
                    events
                        .iter()
                        .filter(|e| matches!(e, ObservationEvent::ObservedRecreated { .. }))
                        .count(),
                    usize::from(deleted)
                );
                if deleted {
                    version = version.checked_next().unwrap();
                }
                amount = Some(next);
                deleted = false;
            }
            Edit::Delete(target) => {
                let before = cell.load(&key).unwrap();
                let events = delete(&mut cell, &catalog, &key, target);
                if amount.is_none() || deleted {
                    assert_eq!(events, []);
                } else {
                    assert!(matches!(
                        events.as_slice(),
                        [ObservationEvent::ObservedDeleted {
                            tombstoned: true,
                            ..
                        }]
                    ));
                    deleted = true;
                    version = version.checked_next().unwrap();
                }
                assert_eq!(cell.load(&key).unwrap(), before);
            }
        }
        let stored = cell.load(&tombstone).unwrap();
        assert_eq!((stored.version, stored.exists()), (version, deleted));
        if let Some(fields) = stored.values {
            assert_eq!(
                fields["source"],
                RuntimeValue::from("source:ERPNext/Sales Order/SO-0001")
            );
            assert_eq!(fields["at"], RuntimeValue::from("2026-09-30T09:00:00Z"));
        }
        assert_eq!(
            cell.load(&key)
                .unwrap()
                .values
                .map(|values| values["amount"].clone()),
            amount.map(RuntimeValue::from)
        );
    }
}
#[test]
fn observed_delete_and_recreate_follow_the_tombstone_history() {
    use Edit::{Capture, Delete};
    check_history(&[
        Delete(None),
        Capture(5),
        Delete(Some("cancelled")),
        Delete(None),
        Capture(7),
        Delete(None),
    ]);
    hegel::Hegel::new(|tc| {
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(18));
        let edits: Vec<_> = (0..count)
            .map(|_| {
                let amount = tc.draw(gs::integers::<i64>().min_value(1).max_value(10));
                tc.draw(gs::sampled_from(vec![
                    Capture(amount),
                    Delete(None),
                    Delete(Some("cancelled")),
                ]))
            })
            .collect();
        check_history(&edits);
    })
    .run();
}
#[test]
fn snapshot_event_chunks_require_authority_and_bind_the_atomic_batch() {
    let ty = model(&[]);
    let catalog = TypeCatalog::new([&ty]);
    let mut cell = cell().with_types(vec![ty.clone()]);
    let delivery = turn(&mut cell, "complete-snapshot");
    let turn = main_turn("complete-snapshot", 1000);
    let source = provenance("snapshot.batch");
    let values = rec(json!({"amount":0}));
    let mut commit = Commit::empty().consuming(delivery.consumes.unwrap());
    let mut auth = ObservationAuthorization::empty();
    let keys: Vec<_> = (0..32).map(|i| fk(ORDER, &format!("batch-{i}"))).collect();
    norn_testkit::finite::check_property(&keys, |key| {
        let prepared = prepare_observed_snapshot(
            &catalog,
            &slice(&cell, key),
            &turn,
            observed_snapshot(key, &values, &[], &source),
        )
        .unwrap();
        let (prepared, authority) = prepared.into_parts();
        commit.reads.extend(prepared.reads);
        commit.writes.extend(prepared.writes);
        commit.events.extend(prepared.events);
        auth.merge(authority);
    });
    commit.events.insert(0, commit.events[0].clone());
    let mut fake = Commit::empty();
    fake.consumes = commit.consumes.clone();
    fake.events = vec![commit.events[0].clone(); 33];
    assert!(
        ObservationAuthorization::empty()
            .seal_snapshot_event_chunks(&fake)
            .is_err()
    );
    assert!(matches!(
        cell.commit_observed(commit.clone(), auth.clone()),
        Err(CommitError::EventLimitExceeded { limit: 32, .. })
    ));
    let chunks = auth.seal_snapshot_event_chunks(&commit).unwrap();
    assert_eq!(chunks.iter().sum::<usize>(), commit.events.len());
    assert!(chunks.iter().all(|count| (1..=32).contains(count)));
    for omit_delivery in [false, true] {
        let mut changed = commit.clone();
        if omit_delivery {
            changed.consumes = None;
        } else {
            changed.events.push(changed.events[0].clone());
        }
        assert!(matches!(
            cell.commit_observed(changed, auth.clone()),
            Err(CommitError::ObservationAuthorization)
        ));
    }
    assert!(cell.observe().unwrap().is_some());
    cell.commit_observed(commit, auth).unwrap();
    assert!(cell.observe().unwrap().is_none());
    assert!(keys.iter().all(|key| cell.load(key).unwrap().exists()));
}
#[test]
fn observation_authorization_validates_seals_and_preserves_predicate_reads() {
    norn_testkit::finite::check_property(1..=8, |amount| {
        let mut order = model(&[]);
        order.links = j(
            r#"[{"id":"customer","target":"test.Customer","cardinality":{"from":"many","to":"one"}}]"#,
        );
        let customer: ObjectTypeDef =
            j(r#"{"name":"test.Customer","properties":[{"id":"name","type":{"kind":"text"}}]}"#);
        let catalog = TypeCatalog::new([&order, &customer]);
        let (key, target) = (fk(ORDER, "SO-PRED-1"), fk("test.Customer", "CUST-1"));
        let values = rec(json!({"amount":amount}));
        let prov = provenance("predicate_reads");
        let mut cell = cell().with_types(vec![order.clone(), customer.clone()]);
        let turn = turn(&mut cell, "pred-1");
        let slice = slice(&cell, &key);
        let prepare = || {
            prepare_observed_snapshot(
                &catalog,
                &slice,
                &turn,
                observed_snapshot(&key, &values, &[], &prov),
            )
            .unwrap()
        };
        let (mut commit, mut auth) = prepare().into_parts();
        commit.reads.push(FactExpectation {
            key: target.clone(),
            expected: ABSENT,
        });
        auth.seal_link_intent(&catalog, &key, "customer", Some(&target), &[])
            .unwrap();
        auth.seal_link_reference_reads(&commit).unwrap();
        assert!(auth.validates(&commit));
        assert_eq!(auth.reference_reads(&commit).len(), 1);
        let read = PredicateReadExpectation {
            predicate: PredicateQuery {
                object_type: key.object_type.clone(),
                filter: BTreeMap::new(),
                window: None,
            },
            members: vec![],
        };
        commit.predicate_reads.push(read.clone());
        assert!(!auth.validates(&commit));
        assert_eq!(auth.reference_reads(&commit), []);
        let mut prepared = prepare();
        prepared.predicate_reads.push(read.clone());
        let mut combined = Commit::empty().consuming(turn.consumes.unwrap());
        let mut auth = ObservationAuthorization::empty();
        prepared.append_to(&mut combined, &mut auth).unwrap();
        assert_eq!(combined.predicate_reads, [read]);
        assert!(!auth.validates(&combined));
    });
}
#[test]
fn pointwise_recovery_tracks_rule_failure_not_original_outcome() {
    let mut ty = model(&[]);
    ty.invariants = j(
        r#"[{"id":"nonnegative","classification":"integrity","message":"nonnegative amount","rule":{"ruleId":"nonnegative","ruleVersion":"3","params":{},"output":{"kind":"bool"},"program":{"params":[],"body":{"lets":[{"id":0,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"read","path":{"alias":"self","property":"amount"}}},{"id":1,"ty":{"kind":"int","lo":"-9223372036854775808","hi":"9223372036854775807"},"op":{"kind":"const","value":{"kind":"int","value":0}}},{"id":2,"ty":{"kind":"bool"},"op":{"kind":"bin","fun":"ge","lhs":0,"rhs":1}}],"result":2}}}}]"#,
    );
    let catalog = TypeCatalog::new([&ty]);
    let key = fk(ORDER, "SO-1");
    let prov = provenance("amount");
    let mut cell = cell().with_types(vec![ty.clone()]);
    let turn = turn(&mut cell, "original");
    capture(
        &mut cell,
        &catalog,
        &turn,
        observed_snapshot(&key, &rec(json!({"amount":-1})), &[], &prov),
    );
    let finding = cell.ledger()[0]
        .events
        .iter()
        .find_map(|event| {
            if let ObservationEvent::DataQualityFinding { fact } = event {
                Some(fact.clone())
            } else {
                None
            }
        })
        .unwrap();
    hegel::Hegel::new(move |tc| {
        let catalog = TypeCatalog::new([&ty]);
        let amount = tc.draw(gs::integers::<i64>().min_value(-1000).max_value(-2));
        let changed = rec(json!({"amount":amount}));
        let corrected = rec(json!({"amount":0}));
        assert!(
            finding_rule_is_violated(&catalog, &key, &changed, &finding, &mut NoLinkTargets)
                .unwrap()
        );
        assert!(
            !verify_finding_values(&catalog, &key, &changed, &finding, &mut NoLinkTargets).unwrap()
        );
        assert!(
            !finding_rule_is_violated(&catalog, &key, &corrected, &finding, &mut NoLinkTargets)
                .unwrap()
        );
    })
    .run();
}
