#![allow(
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unwrap_used,
    reason = "integration test fixtures and assertions"
)]

use crate::support::{
    add_link, fk, j, jv, main_turn, observed_snapshot, put_commit, put_fact, rec,
};
use norn_ir::mapping::{ObservedLifecycleSnapshot, SnapshotDeviationReason};
use norn_ir::provenance::InstanceProvenance;
use norn_ir::{
    DataQualityFindingStatus, DataQualityLineage, DataQualityOutcome, DataQualityRuleRef,
    DataQualitySeverity, DataQualitySubject, PropertyId,
};
use norn_ir::{InterfaceDef, ObjectTypeDef, PropertyTypeDef, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::governing_laws::NoLinkTargets;
use norn_kernel::snapshot_observe::{
    ObservationCommitRefusal, ObservationRefusal, ObservationSynthesis, ObservedDelete,
    ObservedSnapshot, ObservedSourceOwner, SOURCE_OWNERSHIP_TYPE, commit_observed_snapshot,
    finding_rule_is_violated, prepare_observed_delete, prepare_observed_snapshot, tombstone_key,
    verify_finding_values,
};
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitReceipt, DecisionRefusal, DecisionTurn, FactEvent,
    FactExpectation, FactKey, FactSlice, FactVersion, LinkKey, LogicalTime,
    ObservationAuthorization, ObservationEvent, ObservationId, Observed, PredicateQuery,
    PredicateReadExpectation, Provenance, TypeCatalog, load_slice, prepare_decision,
};
use norn_testkit::{
    cell_host::MemoryCell,
    expect_test::expect,
    hegel::{self, generators as gs},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::convert::Infallible;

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

#[test]
fn mapped_core_order_snapshot_import_replay_and_stale_delivery() {
    let entity = j::<Value>(include_str!(
        "../../../fixtures/ir/legacy-core/commerce.SalesOrder.entity.json"
    ));
    let interface = j::<Value>(include_str!(
        "../../../fixtures/ir/legacy-core/core.Order.interface.json"
    ));
    let interface: InterfaceDef = jv(interface["payload"]["interface"].clone());
    let owner_type = jv(
        json!({"name":SOURCE_OWNERSHIP_TYPE,"properties":[{"id":"owner","type":{"kind":"json-ext"}}]}),
    );
    let types = [
        jv(entity["payload"]["objectType"].clone()),
        j(r#"{"name":"party.Customer"}"#),
        owner_type,
    ];
    let props: Vec<PropertyTypeDef> = [
        include_str!("../../../registry/core/artifacts/core.value_types.entity.json"),
        include_str!("../../../registry/core/artifacts/std.value_types.entity.json"),
    ]
    .into_iter()
    .flat_map(|src| jv::<Vec<PropertyTypeDef>>(j::<Value>(src)["payload"]["propertyTypes"].clone()))
    .filter(|prop| {
        [
            "core.document_number",
            "core.money_amount",
            "iso4217.currency_code",
            "iso8601.date",
        ]
        .contains(&prop.name.as_str())
    })
    .collect();
    assert_eq!(props.len(), 4);
    let catalog = TypeCatalog::new([&types[0]])
        .with_interfaces([&interface])
        .with_property_types(&props);
    let key = fk("commerce.SalesOrder", "TOY-ORDER-1");
    let values = rec(
        json!({"order_number":"TOY-ORDER-1","order_date":"2026-10-01","currency":"EGP","total_amount":42}),
    );
    let prov = provenance("sales_order.subject");
    let states = status(Some("approved"), &provenance("sales_order.status"));
    let snapshot = observed_snapshot(&key, &values, &states, &prov);
    for stale in [false, true] {
        let mut cell = cell()
            .with_types(types.to_vec())
            .with_interfaces(vec![interface.clone()])
            .with_property_types(props.clone());
        let initial = turn(&mut cell, "initial");
        let initial_snapshot =
            observed_snapshot(&key, &values, if stale { &[] } else { &states }, &prov);
        let (mut commit, mut auth) =
            prepare_observed_snapshot(&catalog, &slice(&cell, &key), &initial, initial_snapshot)
                .unwrap()
                .into_parts();
        let customer = fk("party.Customer", "customer-1");
        let witness = fk(SOURCE_OWNERSHIP_TYPE, "commerce.SalesOrder/TOY-ORDER-1");
        let owner = norn_ir::runtime::encode(&ObservedSourceOwner::from_provenance(&prov)).unwrap();
        commit.writes.extend([
            put_fact(customer.clone(), ABSENT, JsonObject::new()),
            put_fact(witness, ABSENT, JsonObject::from([("owner".into(), owner)])),
        ]);
        commit.links.push(add_link(
            LinkKey::new(key.clone(), "counterparty", customer.clone()),
            ABSENT,
            JsonObject::new(),
        ));
        auth.seal_link_intent(
            &catalog,
            &key,
            "counterparty",
            Some(&customer),
            &commit.links,
        )
        .unwrap();
        let receipt = cell.commit_observed(commit, auth).unwrap();
        if stale {
            let old = slice(&cell, &key);
            let mut changed = values.clone();
            changed.insert("order_number".into(), RuntimeValue::from("SO-CHANGED"));
            let edit = turn(&mut cell, "concurrent-update");
            capture(
                &mut cell,
                &catalog,
                &edit,
                observed_snapshot(&key, &changed, &[], &prov),
            );
            let before = cell.load(&key).unwrap();
            let delivery = turn(&mut cell, "stale-snapshot");
            let refusal = commit_observed_snapshot(&mut cell, &catalog, &old, &delivery, snapshot)
                .unwrap_err();
            assert!(matches!(
                refusal,
                ObservationCommitRefusal::Commit(CommitError::Conflict { .. })
            ));
            assert_eq!(cell.load(&key).unwrap(), before);
            assert_eq!(cell.ledger().len(), 2);
            assert_eq!(
                cell.observe().unwrap().unwrap().id,
                ObservationId("stale-snapshot".into())
            );
        } else {
            assert_eq!(value(&cell, &key, "status"), RuntimeValue::from("approved"));
            assert_eq!(receipt.written.len(), 3);
            let path: Vec<_> = cell.ledger()[0]
                .events
                .iter()
                .filter_map(|event| {
                    let ObservationEvent::ObservedTransition {
                        transition,
                        from,
                        to,
                        synthesized,
                        provenance,
                        ..
                    } = event
                    else {
                        return None;
                    };
                    assert_eq!(*synthesized, ObservationSynthesis::SnapshotCatchUp);
                    assert_eq!(provenance, &states[0].provenance);
                    Some(format!("{}: {from} -> {to}", transition.as_str()))
                })
                .collect();
            expect!["submit: draft -> submitted\napprove: submitted -> approved"]
                .assert_eq(&path.join("\n"));
            assert!(cell.observe().unwrap().is_none());
            let before = cell.load(&key).unwrap();
            let replay = turn(&mut cell, "same-state-reimport");
            let receipt = capture(&mut cell, &catalog, &replay, snapshot);
            assert_eq!(receipt.written, []);
            assert_eq!(cell.load(&key).unwrap(), before);
            assert!(cell.ledger()[1].events.is_empty() && cell.ledger()[1].written.is_empty());
            assert!(cell.observe().unwrap().is_none());
        }
    }
}

#[test]
fn observed_snapshots_cross_guards_and_immutable_states() {
    for guarded in [false, true] {
        let mut submit = transition("submit", "draft", "submitted");
        let target = if guarded { "approved" } else { "cancelled" };
        let mut next = transition(
            if guarded { "approve" } else { "cancel" },
            "submitted",
            target,
        );
        if guarded {
            submit["guards"] = json!(["self.amount > 1"]);
            next["guards"] = submit["guards"].clone();
        }
        let mut ty = model(&[submit, next]);
        if !guarded {
            ty.lifecycles[0].immutable = vec!["submitted".into()];
        }
        let catalog = TypeCatalog::new([&ty]);
        let key = fk(ORDER, "SO-2");
        let prov = provenance(if guarded {
            "guarded.status"
        } else {
            "immutable.source"
        });
        let mut cell = cell();
        let amount = if guarded { 0 } else { 5_i64 };
        let first = turn(&mut cell, "seed");
        let states = status((!guarded).then_some("submitted"), &prov);
        let values = rec(json!({"amount":amount}));
        capture(
            &mut cell,
            &catalog,
            &first,
            observed_snapshot(&key, &values, &states, &prov),
        );
        let authored = if guarded {
            json!({"op":"transition","lifecycle":"status","transition":"submit"})
        } else {
            json!({"op":"set","property":"amount","value":9})
        };
        let mut fact = authored;
        fact["objectType"] = json!(ORDER);
        fact["key"] = json!(key.key);
        let output = jv(json!({"facts":[fact],"commands":[],"timers":[]}));
        let error = prepare_decision::<Infallible>(
            &catalog,
            &slice(&cell, &key),
            &main_turn("authored", 1000),
            &output,
        )
        .unwrap_err();
        assert_eq!(
            error.code(),
            if guarded {
                "decision.guard_false"
            } else {
                "lifecycle.validation.immutable_state_write"
            }
        );
        assert_eq!(value(&cell, &key, "amount"), RuntimeValue::from(amount));
        let values = rec(json!({"amount":if guarded { 0 } else { 9 }}));
        let states = status(Some(target), &prov);
        let delivery = turn(&mut cell, "next");
        capture(
            &mut cell,
            &catalog,
            &delivery,
            observed_snapshot(&key, &values, &states, &prov),
        );
        assert_eq!(value(&cell, &key, "status"), RuntimeValue::from(target));
        let events = &cell.ledger()[1].events;
        if guarded {
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, ObservationEvent::ObservedTransition { .. }))
                    .count(),
                2
            );
        } else {
            assert_eq!(value(&cell, &key, "amount"), RuntimeValue::from(9));
            assert!(events.iter().any(|e| matches!(e, ObservationEvent::ObservedFact { event: FactEvent::Set { property, .. }, provenance, .. } if property.as_str() == "amount" && provenance == &prov)));
            assert!(events.iter().any(|e| matches!(e, ObservationEvent::ObservedTransition { transition, from, to, provenance, .. } if transition.as_str() == "cancel" && from == "submitted" && to == "cancelled" && provenance == &prov)));
            let modified: Vec<_> = events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        ObservationEvent::ObservedFact {
                            event: FactEvent::Modified { .. },
                            ..
                        }
                    )
                })
                .collect();
            assert!(
                matches!(modified.as_slice(), [ObservationEvent::ObservedFact {
                event: FactEvent::Modified { before_version, after_version, before, after, changed_properties, .. }, provenance, ..
            }] if provenance == &prov && Some(*after_version) == before_version.checked_next()
                && before.get("status") == Some(&RuntimeValue::from("submitted"))
                && after.get("status") == Some(&RuntimeValue::from(target))
                && after.get("amount") == Some(&RuntimeValue::from(9))
                && changed_properties.iter().map(PropertyId::as_str).eq(["amount","status"]))
            );
        }
    }
}

#[test]
fn unreachable_or_ambiguous_lifecycle_paths_emit_out_of_band_findings() {
    for (target, transitions, reason) in [
        (
            "cancelled",
            vec![transition("approve", "draft", "approved")],
            SnapshotDeviationReason::NoDeclaredPath,
        ),
        (
            "approved",
            vec![
                transition("submit", "draft", "pending"),
                transition("review", "draft", "review"),
                transition("approve_pending", "pending", "approved"),
                transition("approve_review", "review", "approved"),
            ],
            SnapshotDeviationReason::AmbiguousShortestPath,
        ),
    ] {
        let ty = model(&transitions);
        let catalog = TypeCatalog::new([&ty]);
        let (key, values, prov) = (
            fk(ORDER, "SO-1"),
            rec(json!({"amount":0})),
            provenance("snapshot.status"),
        );
        let states = status(Some(target), &prov);
        let mut cell = cell();
        let turn = turn(&mut cell, "observe-1");
        capture(
            &mut cell,
            &catalog,
            &turn,
            observed_snapshot(&key, &values, &states, &prov),
        );
        assert_eq!(value(&cell, &key, "status"), RuntimeValue::from(target));
        let fact = cell.ledger()[0]
            .events
            .iter()
            .find_map(|e| match e {
                ObservationEvent::DataQualityFinding { fact } => Some(fact),
                _ => None,
            })
            .unwrap();
        assert!(
            matches!(&fact.rule_ref, DataQualityRuleRef::Builtin { id, version } if id == "norn.lifecycle.observed_out_of_band" && version == "1")
        );
        assert_eq!(
            fact.subjects,
            [DataQualitySubject::new(
                key.object_type.clone(),
                key.key.clone()
            )]
        );
        assert_eq!(fact.severity, DataQualitySeverity::Warning);
        assert_eq!(fact.status, DataQualityFindingStatus::Open);
        assert!(
            matches!(&fact.outcome, DataQualityOutcome::ObservedOutOfBand { property, from, state, reason: why }
            if property.as_str() == "status" && from.as_deref() == Some("draft") && state == target && *why == reason)
        );
        assert!(matches!(
            finding_rule_is_violated(&catalog, &key, &values, fact, &mut NoLinkTargets),
            Err(ObservationRefusal::InvalidLifecycle { .. })
        ));
        assert_eq!(
            fact.provenance,
            [DataQualityLineage::new(prov, vec!["observe-1".into()])]
        );
    }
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
fn snapshots_reserve_recorded_events_at_both_synthesis_boundaries() {
    let fields = |count, value| -> JsonObject {
        (0..count)
            .map(|i| (format!("property_{i}"), RuntimeValue::from(value)))
            .collect()
    };
    let props: Vec<_> = (0..31)
        .map(|i| json!({"id":format!("property_{i}"),"type":{"kind":"integer"}}))
        .collect();
    let ty: ObjectTypeDef = jv(json!({"name":ORDER,"properties":props}));
    let key = fk(ORDER, "budget");
    let prov = provenance("snapshot.event_budget");
    let turn = main_turn("seed", 1000);
    let catalog = TypeCatalog::new([&ty]);
    let mut cell_state = cell();
    capture(
        &mut cell_state,
        &catalog,
        &turn,
        observed_snapshot(&key, &fields(31, 1_i64), &[], &prov),
    );
    let before = slice(&cell_state, &key);
    for count in [30, 31] {
        let result = prepare_observed_snapshot(
            &catalog,
            &before,
            &turn,
            observed_snapshot(&key, &fields(count, 2), &[], &prov),
        );
        if count == 30 {
            assert_eq!(result.unwrap().events.len(), 31);
        } else {
            assert!(matches!(
                result,
                Err(ObservationRefusal::EventLimit {
                    limit: 32,
                    actual: 33
                })
            ));
        }
    }
    for steps in [29, 30] {
        let ty = chain(steps);
        let catalog = TypeCatalog::new([&ty]);
        let mut cell = cell();
        capture(
            &mut cell,
            &catalog,
            &turn,
            observed_snapshot(&key, &JsonObject::new(), &[], &prov),
        );
        let status = status(Some(&format!("state_{steps}")), &prov);
        let result = prepare_observed_delete(
            &catalog,
            &slice(&cell, &key),
            &turn,
            ObservedDelete {
                key: &key,
                lifecycles: &status,
                provenance: &prov,
            },
        );
        if steps == 29 {
            assert_eq!(result.unwrap().events.len(), 31);
        } else {
            assert!(matches!(
                result,
                Err(ObservationRefusal::EventLimit {
                    limit: 32,
                    actual: 33
                })
            ));
        }
    }
}

#[test]
fn protected_delete_and_defaultless_initialization() {
    for protected_status in [false, true] {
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
    }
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

#[test]
fn source_delete_records_reachable_and_already_reached_terminal_states() {
    let ty = model(&[transition("cancel", "draft", "cancelled")]);
    let key = fk(ORDER, "SO-1");
    let catalog = TypeCatalog::new([&ty]);
    for already_cancelled in [false, true] {
        let mut cell = cell();
        capture(
            &mut cell,
            &catalog,
            &main_turn("create", 1000),
            observed_snapshot(
                &key,
                &rec(json!({"amount":5})),
                &[],
                &provenance("snapshot.subject"),
            ),
        );
        if already_cancelled {
            let before = cell.load(&key).unwrap();
            let mut values = before.values.unwrap();
            values.insert("status".into(), RuntimeValue::from("cancelled"));
            cell.commit(put_commit(key.clone(), before.version, values))
                .unwrap();
        }
        let version = cell.load(&key).unwrap().version;
        let events = delete(&mut cell, &catalog, &key, Some("cancelled"));
        let (last, changes) = events.split_last().unwrap();
        assert!(
            matches!(last, ObservationEvent::ObservedDeleted { tombstoned: false, provenance, .. }
            if provenance.transform.as_deref() == Some("snapshot.delete"))
        );
        let after = cell.load(&key).unwrap().version;
        if already_cancelled {
            assert_eq!(changes, []);
            assert_eq!(after, version);
        } else {
            assert_eq!(after, version.checked_next().unwrap());
            assert!(
                matches!(changes, [ObservationEvent::ObservedTransition { transition, .. },
                ObservationEvent::ObservedFact { event: FactEvent::Modified { before_version, after_version, changed_properties, .. }, .. }]
                if transition.as_str() == "cancel" && *before_version == version && *after_version == after
                && changed_properties.as_slice() == [PropertyId("status".into())])
            );
        }
        assert_eq!(
            value(&cell, &key, "status"),
            RuntimeValue::from("cancelled")
        );
        assert!(!cell.load(&tombstone_key(&key)).unwrap().exists());
    }
}

#[derive(Clone, Copy, Debug)]
enum Edit {
    Capture(i64),
    Delete(Option<&'static str>),
}

fn history(steps: &[Edit]) {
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
    history(&[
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
        history(&edits);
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
    for key in &keys {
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
    }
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
    let mut order = model(&[]);
    order.links = j(
        r#"[{"id":"customer","target":"test.Customer","cardinality":{"from":"many","to":"one"}}]"#,
    );
    let customer: ObjectTypeDef =
        j(r#"{"name":"test.Customer","properties":[{"id":"name","type":{"kind":"text"}}]}"#);
    let catalog = TypeCatalog::new([&order, &customer]);
    let (key, target) = (fk(ORDER, "SO-PRED-1"), fk("test.Customer", "CUST-1"));
    let values = rec(json!({"amount":10}));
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
}

#[test]
fn pointwise_recovery_tracks_rule_failure_not_original_outcome() {
    let mut ty = model(&[]);
    ty.invariants = j(
        r#"[{"id":"nonnegative","expression":"self.amount >= 0","message":"nonnegative amount"}]"#,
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
        .find_map(|event| match event {
            ObservationEvent::DataQualityFinding { fact } => Some(fact.clone()),
            _ => None,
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
