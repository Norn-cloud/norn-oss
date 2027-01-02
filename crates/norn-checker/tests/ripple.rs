use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{
    DEFAULT_RIPPLE_BUDGET, ImpactKind, RIPPLE_FORMAT, RippleReport, RippleStatus,
    compute_pack_ripple, compute_pack_ripple_with_budget, compute_ripple_effects,
    compute_ripple_effects_with_budget, diff_changed_artifact_ids,
};
use norn_datalog::graph::Budget;
use norn_ir::{ArtifactEnvelope, JsonValue};
use norn_testkit::finite::check_property;
use norn_testkit::hegel::generators as gs;
use serde_json::{Value, json};

use crate::checker_fixture::{envelope, hegel};
use crate::ir_fixture::{
    Envelope, demo_scope, dependency, entity, entity_extension, enum_type, interface, lifecycle,
    link, object_type, primitive, primitive_property, property, transition,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn decode_envelope(value: Value) -> TestResult<ArtifactEnvelope> {
    Ok(serde_json::from_value(value)?)
}

fn impact_map(report: &RippleReport) -> BTreeMap<&str, ImpactKind> {
    report
        .ripples
        .iter()
        .map(|entry| (entry.artifact_id.as_str(), entry.impact_kind))
        .collect()
}

fn action_base_payload(action_id: &str) -> Value {
    json!({
        "actionId": action_id,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": false,
        "ledgered": true,
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
    })
}

fn action_with_write(action_id: &str, entity_kind: &str) -> Value {
    json!({
        "actionId": action_id,
        "scopeRequired": ["orgId", "environmentId"],
        "idempotent": false,
        "ledgered": true,
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "writes": [{ "entityKind": entity_kind, "change": "modified" }]
    })
}

fn core_read_setting_program(key: &str) -> Value {
    json!({
        "params": [],
        "body": {
            "lets": [{
                "id": 0,
                "ty": { "kind": "int", "lo": 0, "hi": 100 },
                "op": { "kind": "read-setting", "key": key }
            }],
            "result": 0
        }
    })
}

fn core_declassify_program(marking: &str) -> Value {
    json!({
        "params": [],
        "body": {
            "lets": [
                { "id": 0, "ty": { "kind": "enum", "values": ["ok"] }, "op": { "kind": "const", "value": { "kind": "enum", "value": "ok" } } },
                { "id": 1, "ty": { "kind": "enum", "values": ["ok"] }, "op": { "kind": "declassify", "rule": format!("{marking}/review"), "value": 0 } }
            ],
            "result": 1
        }
    })
}

fn semantic_v2_entities() -> TestResult<Vec<ArtifactEnvelope>> {
    let markings = decode_envelope(
        Envelope::draft(
            "sample.markings.entity",
            "entity",
            "sample",
            "markings",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "entityVersion": "2.0",
            "markings": [{
                "id": "sample.secret",
                "category": "sample",
                "label": "Secret",
                "severity": "high",
                "mask": { "kind": "redacted" }
            }]
        })),
    )?;
    let property_types = decode_envelope(
        Envelope::draft("sample.types.entity", "entity", "sample", "types", "1.0.0")
            .scoped(demo_scope())
            .payload(json!({
                "entityVersion": "2.0",
                "propertyTypes": [{
                    "name": "sample.code_ref",
                    "type": { "kind": "text" },
                    "markings": ["sample.secret"]
                }]
            })),
    )?;
    let iface = decode_envelope(
        Envelope::draft(
            "sample.Trackable.entity",
            "entity",
            "sample",
            "Trackable",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(interface(json!({
            "name": "sample.Trackable",
            "properties": [primitive_property("tag", "text")]
        }))),
    )?;
    let item = decode_envelope(
        Envelope::draft("sample.Item.entity", "entity", "sample", "Item", "1.0.0")
            .scoped(demo_scope())
            .payload(entity(json!({
                "name": "sample.Item",
                "implements": ["sample.Trackable"],
                "markings": ["sample.secret"],
                "properties": [
                    primitive_property("tag", "text"),
                    property("code", json!({ "kind": "ref", "name": "sample.code_ref" })),
                    property("status", enum_type(&["open", "closed"]))
                ],
                "lifecycles": [lifecycle(
                    "status",
                    &["open"],
                    &["closed"],
                    json!([transition("close", &["open"], "closed")])
                )]
            }))),
    )?;
    let special_item = decode_envelope(
        Envelope::draft(
            "sample.SpecialItem.entity",
            "entity",
            "sample",
            "SpecialItem",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(entity(json!({
            "name": "sample.SpecialItem",
            "extends": "sample.Item",
            "properties": [primitive_property("notes", "text")]
        }))),
    )?;
    let container = decode_envelope(
        Envelope::draft(
            "sample.Container.entity",
            "entity",
            "sample",
            "Container",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(entity(json!({
            "name": "sample.Container",
            "properties": [primitive_property("title", "text")],
            "links": [link("items", "sample.Item", "many", "one")]
        }))),
    )?;
    let extension = decode_envelope(
        Envelope::draft(
            "sample.ItemExt.entity",
            "entity",
            "sample",
            "ItemExt",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(entity_extension(json!({
            "namespace": "ext",
            "target": "sample.Item",
            "properties": [primitive_property("ext__flag", "boolean")]
        }))),
    )?;
    Ok(vec![
        markings,
        property_types,
        iface,
        item,
        special_item,
        container,
        extension,
    ])
}

fn semantic_v2_behavioral_artifacts() -> TestResult<Vec<ArtifactEnvelope>> {
    let setting = decode_envelope(
        Envelope::draft(
            "sample.max_limit.setting",
            "setting",
            "sample",
            "max_limit",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "settingVersion": "0.1",
            "settingKey": "sample.max_limit",
            "valueType": "number",
            "value": "10",
            "effectiveFrom": "2026-01-01T00:00:00Z",
            "review": { "state": "draft" },
            "scopeRequired": ["orgId", "environmentId"]
        })),
    )?;
    let action = decode_envelope(
        Envelope::draft(
            "sample.update_item.action",
            "action",
            "sample",
            "update_item",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "actionId": "sample.update_item",
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": false,
            "ledgered": true,
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "sample.ops_policy",
                        "contract": {
                            "actionId": "sample.update_item",
                            "actionVersion": "2",
                            "bindings": [{ "name": "item", "objectType": "sample.Item", "mode": "pin" }]
                        },
                        "writes": [{
                            "binding": "item",
                            "objectType": "sample.Item",
                            "property": "status",
                            "rule": {
                                "ruleId": "sample.update_item.write_status",
                                "ruleVersion": "3",
                                "params": {},
                                "output": { "kind": "enum", "values": ["open", "closed"] },
                                "slice": [{ "name": "item", "objectType": "sample.Item", "key": "triggerObject" }],
                                "program": {
                                    "params": [],
                                    "body": {
                                        "lets": [
                                            { "id": 0, "ty": { "kind": "int", "lo": 0, "hi": 100 }, "op": { "kind": "read-setting", "key": "sample.max_limit" } },
                                            { "id": 1, "ty": { "kind": "enum", "values": ["closed"] }, "op": { "kind": "const", "value": { "kind": "enum", "value": "closed" } } },
                                            { "id": 2, "ty": { "kind": "enum", "values": ["closed"] }, "op": { "kind": "declassify", "rule": "sample.secret/review", "value": 1 } }
                                        ],
                                        "result": 2
                                    }
                                }
                            }
                        }]
                    }
                }
            }
        })),
    )?;
    let law = decode_envelope(
        Envelope::draft(
            "sample.item_check.law",
            "law",
            "sample",
            "item_check",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "id": "sample.item_check",
            "lawVersion": "0.1",
            "subject": "sample.Item",
            "scope": {
                "objectTypes": ["sample.Item"],
                "root": { "id": "sample.Item", "kind": "entity" }
            }
        })),
    )?;
    let derived = decode_envelope(
        Envelope::draft(
            "sample.item_summary.derived",
            "derived",
            "sample",
            "item_summary",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "viewId": "sample.item_summary",
            "from": "sample.Item",
            "joins": [{ "hops": ["holder"], "target": "sample.Container" }],
            "select": [{
                "name": "tag",
                "ty": { "kind": "text", "maxBytes": 64 },
                "value": { "kind": "field", "path": { "property": "tag" } }
            }],
            "defaultLimit": 10,
            "maxLimit": 100,
            "access": "sample.ops_policy"
        })),
    )?;
    let policy = decode_envelope(
        Envelope::draft(
            "sample.ops_policy.policy",
            "policy",
            "sample",
            "ops_policy",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "accessVersion": "0.1",
            "policyId": "sample.ops_policy",
            "rules": [
                {
                    "ruleId": "allow_update",
                    "actions": ["sample.update_item"],
                    "resourceType": "sample.Item",
                    "scope": { "dimensions": ["org", "environment"] },
                    "allOf": [{ "role": { "anyOf": ["operator"] } }]
                },
                {
                    "ruleId": "reveal_secret",
                    "actions": ["norn.reveal"],
                    "resourceType": "norn.Marking",
                    "scope": { "dimensions": ["org", "environment"] },
                    "allOf": [
                        { "role": { "anyOf": ["auditor"] } },
                        { "marking": { "anyOf": ["sample.secret"] } }
                    ]
                }
            ],
            "extensions": {
                "norn.v2/1.0.0": {
                    "goals": [{
                        "goalId": "sample.balance",
                        "access": "sample.ops_policy",
                        "constraints": [{ "on": "sample.Item", "law": "sample.item_check" }],
                        "objectives": [{
                            "id": "count",
                            "view": "sample.item_summary",
                            "column": "tag",
                            "unit": "item",
                            "per": "1",
                            "direction": "max",
                            "weight": 1,
                            "minWeight": 0,
                            "maxWeight": 10
                        }]
                    }]
                }
            }
        })),
    )?;
    let pack = decode_envelope(
        Envelope::draft(
            "sample.bundle.pack",
            "business_pack",
            "sample",
            "bundle",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "packId": "sample.bundle",
            "packVersion": "1.0.0",
            "artifacts": [{ "artifactId": "sample.Item.entity", "kind": "entity", "version": "1.0.0" }]
        })),
    )?;
    Ok(vec![setting, action, law, derived, policy, pack])
}

fn semantic_v2_pack() -> TestResult<Vec<ArtifactEnvelope>> {
    let mut all = semantic_v2_entities()?;
    all.extend(semantic_v2_behavioral_artifacts()?);
    Ok(all)
}

#[test]
fn semantic_v2_ripple_traces_all_relations_without_explicit_dependencies() {
    let pack = semantic_v2_pack();
    assert!(pack.is_ok(), "{pack:?}");
    let Ok(pack) = pack else { return };
    assert!(pack.iter().all(|artifact| artifact.dependencies.is_empty()));

    let cases: [(&str, &[(&str, ImpactKind)]); 6] = [
        (
            "sample.Item.entity",
            &[
                ("sample.Item.entity", ImpactKind::DirectChange),
                (
                    "sample.SpecialItem.entity",
                    ImpactKind::SpecializationAffected,
                ),
                (
                    "sample.Container.entity",
                    ImpactKind::SpecializationAffected,
                ),
                ("sample.ItemExt.entity", ImpactKind::SpecializationAffected),
                ("sample.update_item.action", ImpactKind::WriterAffected),
                ("sample.item_check.law", ImpactKind::LawAffected),
                (
                    "sample.item_summary.derived",
                    ImpactKind::ProjectionOrUiAffected,
                ),
                ("sample.ops_policy.policy", ImpactKind::PolicyAffected),
                ("sample.bundle.pack", ImpactKind::SpecializationAffected),
            ],
        ),
        (
            "sample.Trackable.entity",
            &[
                ("sample.Trackable.entity", ImpactKind::DirectChange),
                ("sample.Item.entity", ImpactKind::SpecializationAffected),
                (
                    "sample.SpecialItem.entity",
                    ImpactKind::SpecializationAffected,
                ),
                ("sample.update_item.action", ImpactKind::WriterAffected),
                ("sample.item_check.law", ImpactKind::LawAffected),
                (
                    "sample.item_summary.derived",
                    ImpactKind::ProjectionOrUiAffected,
                ),
                ("sample.ops_policy.policy", ImpactKind::PolicyAffected),
            ],
        ),
        (
            "sample.markings.entity",
            &[
                ("sample.markings.entity", ImpactKind::DirectChange),
                ("sample.types.entity", ImpactKind::SpecializationAffected),
                ("sample.Item.entity", ImpactKind::SpecializationAffected),
                ("sample.update_item.action", ImpactKind::WriterAffected),
                ("sample.ops_policy.policy", ImpactKind::PolicyAffected),
            ],
        ),
        (
            "sample.types.entity",
            &[
                ("sample.types.entity", ImpactKind::DirectChange),
                ("sample.Item.entity", ImpactKind::SpecializationAffected),
                ("sample.update_item.action", ImpactKind::WriterAffected),
            ],
        ),
        (
            "sample.max_limit.setting",
            &[
                ("sample.max_limit.setting", ImpactKind::DirectChange),
                ("sample.update_item.action", ImpactKind::WriterAffected),
                ("sample.ops_policy.policy", ImpactKind::PolicyAffected),
            ],
        ),
        (
            "sample.item_summary.derived",
            &[
                ("sample.item_summary.derived", ImpactKind::DirectChange),
                ("sample.ops_policy.policy", ImpactKind::PolicyAffected),
            ],
        ),
    ];

    check_property(0..cases.len(), |idx| {
        let Some((root, expected)) = cases.get(idx) else {
            return;
        };
        let report = compute_ripple_effects(&pack, &pack, &[(*root).to_owned()]);
        assert_eq!(report.status, RippleStatus::Exact);
        let impacts = impact_map(&report);
        for &(artifact_id, expected_kind) in *expected {
            assert_eq!(
                impacts.get(artifact_id),
                Some(&expected_kind),
                "root={root} artifact={artifact_id} impacts={impacts:?}"
            );
        }
    });
}

fn broken_dep_consumer(semantic_mode: bool, version: &str, keep_ref: bool) -> Value {
    let mut builder = Envelope::draft(
        "sample.Consumer.action",
        "action",
        "sample",
        "Consumer",
        version,
    );
    if !semantic_mode && keep_ref {
        builder =
            builder.depending_on(json!([dependency("sample.Base.entity", "entity", "1.0.0")]));
    }
    let payload = if semantic_mode && keep_ref {
        action_with_write("sample.consume", "sample.Base")
    } else {
        action_base_payload("sample.consume")
    };
    builder.payload(payload)
}

#[test]
fn removed_dependency_broken_covers_removal_editing_migration_and_rehoming() {
    check_property(0_u8..32, |mask| {
        let semantic_mode = (mask & 1) != 0;
        let migrated = (mask & 2) != 0;
        let rehomed = (mask & 4) != 0;
        let include_removed_child = (mask & 8) != 0;
        let edited_consumer = (mask & 16) != 0;

        let provider = envelope(
            "sample.Base.entity",
            "entity",
            &entity(object_type(
                "sample.Base",
                json!([primitive_property("code", "text")]),
            )),
        );
        let before_consumer = decode_envelope(broken_dep_consumer(semantic_mode, "1.0.0", true));
        let after_ver = if edited_consumer { "1.1.0" } else { "1.0.0" };
        let after_consumer =
            decode_envelope(broken_dep_consumer(semantic_mode, after_ver, !migrated));
        assert!(before_consumer.is_ok() && after_consumer.is_ok());
        let (Ok(before_consumer), Ok(after_consumer)) = (before_consumer, after_consumer) else {
            return;
        };

        let mut before = vec![provider, before_consumer];
        let mut after = vec![after_consumer];
        if include_removed_child {
            before.push(envelope(
                "sample.AlsoRemoved.entity",
                "entity",
                &entity(json!({ "name": "sample.AlsoRemoved", "extends": "sample.Base", "properties": [] })),
            ));
        }
        if rehomed {
            after.push(envelope(
                "sample.BaseMoved.entity",
                "entity",
                &entity(object_type(
                    "sample.Base",
                    json!([primitive_property("code", "text")]),
                )),
            ));
        }

        let report = compute_pack_ripple(&before, &after);
        assert_eq!(report.status, RippleStatus::Exact);
        let impacts = impact_map(&report);
        assert_eq!(
            impacts.get("sample.Base.entity"),
            Some(&ImpactKind::DirectChange)
        );
        if include_removed_child {
            assert_eq!(
                impacts.get("sample.AlsoRemoved.entity"),
                Some(&ImpactKind::DirectChange)
            );
        }

        let expect_broken = !migrated && (!semantic_mode || !rehomed);
        let consumer_edited = migrated || edited_consumer;
        let expected_consumer = if expect_broken {
            ImpactKind::RemovedDependencyBroken
        } else if consumer_edited {
            ImpactKind::DirectChange
        } else {
            ImpactKind::WriterAffected
        };
        assert_eq!(
            impacts.get("sample.Consumer.action"),
            Some(&expected_consumer),
            "mask={mask} impacts={impacts:?}"
        );
    });
}

#[test]
fn in_place_symbol_deletion_or_rename_on_surviving_artifact_flags_broken_dependents() {
    check_property(0_u8..6, |case| {
        let migrated = (case & 1) != 0;
        let mode = case >> 1;
        let (before, after, consumer_id) = match mode {
            0 => {
                let m_before = envelope(
                    "sample.markings.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "markings": [{ "id": "sample.secret", "category": "sample", "label": "Secret", "severity": "high", "mask": { "kind": "redacted" } }]
                    }),
                );
                let m_after = envelope(
                    "sample.markings.entity",
                    "entity",
                    &json!({ "entityVersion": "2.0", "markings": [] }),
                );
                let c_before = envelope(
                    "sample.Holder.entity",
                    "entity",
                    &entity(
                        json!({ "name": "sample.Holder", "markings": ["sample.secret"], "properties": [] }),
                    ),
                );
                let c_after = envelope(
                    "sample.Holder.entity",
                    "entity",
                    &entity(json!({
                        "name": "sample.Holder",
                        "markings": if migrated { json!([]) } else { json!(["sample.secret"]) },
                        "properties": []
                    })),
                );
                (
                    vec![m_before, c_before],
                    vec![m_after, c_after],
                    "sample.Holder.entity",
                )
            }
            1 => {
                let pt_before = envelope(
                    "sample.types.entity",
                    "entity",
                    &json!({ "entityVersion": "2.0", "propertyTypes": [{ "name": "sample.code_ref", "type": { "kind": "text" } }] }),
                );
                let pt_after = envelope(
                    "sample.types.entity",
                    "entity",
                    &json!({ "entityVersion": "2.0", "propertyTypes": [] }),
                );
                let c_before = envelope(
                    "sample.Holder.entity",
                    "entity",
                    &entity(
                        json!({ "name": "sample.Holder", "properties": [property("code", json!({ "kind": "ref", "name": "sample.code_ref" }))] }),
                    ),
                );
                let c_after = envelope(
                    "sample.Holder.entity",
                    "entity",
                    &entity(json!({
                        "name": "sample.Holder",
                        "properties": if migrated { json!([primitive_property("code", "text")]) } else { json!([property("code", json!({ "kind": "ref", "name": "sample.code_ref" }))]) }
                    })),
                );
                (
                    vec![pt_before, c_before],
                    vec![pt_after, c_after],
                    "sample.Holder.entity",
                )
            }
            _ => {
                let e_before = envelope(
                    "sample.Item.entity",
                    "entity",
                    &entity(object_type(
                        "sample.OldItem",
                        json!([primitive_property("tag", "text")]),
                    )),
                );
                let e_after = envelope(
                    "sample.Item.entity",
                    "entity",
                    &entity(object_type(
                        "sample.NewItem",
                        json!([primitive_property("tag", "text")]),
                    )),
                );
                let p_before = action_with_write("sample.touch", "sample.OldItem");
                let p_after = action_with_write(
                    "sample.touch",
                    if migrated {
                        "sample.NewItem"
                    } else {
                        "sample.OldItem"
                    },
                );
                let c_before = envelope("sample.touch.action", "action", &p_before);
                let c_after = envelope("sample.touch.action", "action", &p_after);
                (
                    vec![e_before, c_before],
                    vec![e_after, c_after],
                    "sample.touch.action",
                )
            }
        };

        let report = compute_pack_ripple(&before, &after);
        assert_eq!(report.status, RippleStatus::Exact);
        let impacts = impact_map(&report);
        let expected = if migrated {
            ImpactKind::DirectChange
        } else {
            ImpactKind::RemovedDependencyBroken
        };
        assert_eq!(
            impacts.get(consumer_id),
            Some(&expected),
            "case={case} impacts={impacts:?}"
        );
    });
}

fn lifecycle_fixture(object_payload: Value) -> TestResult<Vec<ArtifactEnvelope>> {
    let base = decode_envelope(
        Envelope::draft(
            "sample.Ticket.entity",
            "entity",
            "sample",
            "Ticket",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(entity(object_payload)),
    )?;
    let subtype = decode_envelope(
        Envelope::draft(
            "sample.PriorityTicket.entity",
            "entity",
            "sample",
            "PriorityTicket",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(entity(json!({
            "name": "sample.PriorityTicket",
            "extends": "sample.Ticket",
            "properties": [primitive_property("rank", "integer")]
        }))),
    )?;
    let holder = decode_envelope(
        Envelope::draft("sample.Board.entity", "entity", "sample", "Board", "1.0.0")
            .scoped(demo_scope())
            .payload(entity(json!({
                "name": "sample.Board",
                "properties": [primitive_property("title", "text")],
                "links": [link("tickets", "sample.Ticket", "many", "one")]
            }))),
    )?;
    let direct_action = decode_envelope(
        Envelope::draft(
            "sample.advance_ticket.action",
            "action",
            "sample",
            "advance_ticket",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(action_with_write("sample.advance_ticket", "sample.Ticket")),
    )?;
    let subtype_action = decode_envelope(
        Envelope::draft(
            "sample.escalate_priority.action",
            "action",
            "sample",
            "escalate_priority",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(action_with_write(
            "sample.escalate_priority",
            "sample.PriorityTicket",
        )),
    )?;
    let law = decode_envelope(
        Envelope::draft(
            "sample.ticket_valid.law",
            "law",
            "sample",
            "ticket_valid",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(
            json!({ "id": "sample.ticket_valid", "lawVersion": "0.1", "subject": "sample.Ticket" }),
        ),
    )?;
    let view = decode_envelope(
        Envelope::draft("sample.ticket_view.derived", "derived", "sample", "ticket_view", "1.0.0")
            .scoped(demo_scope())
            .payload(json!({
                "viewId": "sample.ticket_view",
                "from": "sample.Ticket",
                "select": [{ "name": "status", "ty": { "kind": "enum", "values": ["draft", "open", "closed"] }, "value": { "kind": "field", "path": { "property": "status" } } }],
                "defaultLimit": 10,
                "maxLimit": 100
            })),
    )?;
    let policy = decode_envelope(
        Envelope::draft(
            "sample.ticket_access.policy",
            "policy",
            "sample",
            "ticket_access",
            "1.0.0",
        )
        .scoped(demo_scope())
        .payload(json!({
            "accessVersion": "0.1",
            "policyId": "sample.ticket_access",
            "rules": [{
                "ruleId": "read_ticket",
                "actions": ["norn.read"],
                "resourceType": "sample.Ticket",
                "scope": { "dimensions": ["org", "environment"] },
                "allOf": [{ "role": { "anyOf": ["viewer"] } }]
            }]
        })),
    )?;
    Ok(vec![
        base,
        subtype,
        holder,
        direct_action,
        subtype_action,
        law,
        view,
        policy,
    ])
}

fn ticket_object(states: &[&str], lc_override: Option<Value>, extra_prop: Option<Value>) -> Value {
    let mut props = vec![
        property("status", enum_type(states)),
        primitive_property("label", "text"),
    ];
    if let Some(extra) = extra_prop {
        props.push(extra);
    }
    let mut obj = serde_json::Map::new();
    obj.insert("name".to_owned(), json!("sample.Ticket"));
    obj.insert("properties".to_owned(), Value::Array(props));
    if let Some(lc) = lc_override {
        obj.insert("lifecycles".to_owned(), lc);
    }
    Value::Object(obj)
}

fn ticket_lifecycle(
    initial: &[&str],
    terminal: &[&str],
    immutable: &[&str],
    transitions: Value,
    description: Option<&str>,
) -> Value {
    let mut lc = serde_json::Map::new();
    lc.insert("property".to_owned(), json!("status"));
    if let Some(desc) = description {
        lc.insert("description".to_owned(), json!(desc));
    }
    lc.insert("initial".to_owned(), json!(initial));
    lc.insert("terminal".to_owned(), json!(terminal));
    lc.insert("immutable".to_owned(), json!(immutable));
    lc.insert("transitions".to_owned(), transitions);
    Value::Array(vec![Value::Object(lc)])
}

fn base_ticket_lifecycle() -> Value {
    ticket_lifecycle(
        &["draft"],
        &["closed"],
        &["closed"],
        json!([
            transition("open_up", &["draft"], "open"),
            transition("finish", &["open"], "closed")
        ]),
        None,
    )
}

#[test]
fn lifecycle_change_triggers_lifecycle_affected_while_non_lifecycle_change_does_not() {
    let base_states = &["draft", "open", "closed"];
    let desc_only_lc = ticket_lifecycle(
        &["draft"],
        &["closed"],
        &["closed"],
        json!([
            { "id": "open_up", "description": "Transition prose only", "from": ["draft"], "to": "open" },
            transition("finish", &["open"], "closed")
        ]),
        Some("Lifecycle prose only"),
    );
    let initial_changed = ticket_lifecycle(
        &["draft", "open"],
        &["closed"],
        &["closed"],
        json!([
            transition("open_up", &["draft"], "open"),
            transition("finish", &["open"], "closed")
        ]),
        None,
    );
    let terminal_changed = ticket_lifecycle(
        &["draft"],
        &[],
        &["closed"],
        json!([
            transition("open_up", &["draft"], "open"),
            transition("finish", &["open"], "closed")
        ]),
        None,
    );
    let immutable_changed = ticket_lifecycle(
        &["draft"],
        &["closed"],
        &["open", "closed"],
        json!([
            transition("open_up", &["draft"], "open"),
            transition("finish", &["open"], "closed")
        ]),
        None,
    );
    let transition_removed = ticket_lifecycle(
        &["draft"],
        &["closed"],
        &["closed"],
        json!([transition("open_up", &["draft"], "open")]),
        None,
    );

    let variants: [(bool, Value); 9] = [
        (
            true,
            ticket_object(
                &["draft", "open", "paused", "closed"],
                Some(base_ticket_lifecycle()),
                None,
            ),
        ),
        (
            true,
            ticket_object(base_states, Some(initial_changed), None),
        ),
        (
            true,
            ticket_object(base_states, Some(terminal_changed), None),
        ),
        (
            true,
            ticket_object(base_states, Some(immutable_changed), None),
        ),
        (
            true,
            ticket_object(base_states, Some(transition_removed), None),
        ),
        (true, ticket_object(base_states, None, None)),
        (false, ticket_object(base_states, Some(desc_only_lc), None)),
        (
            false,
            ticket_object(
                base_states,
                Some(base_ticket_lifecycle()),
                Some(property("notes", primitive("text"))),
            ),
        ),
        (
            false,
            ticket_object(
                base_states,
                Some(base_ticket_lifecycle()),
                Some(primitive_property("count", "integer")),
            ),
        ),
    ];

    check_property(0..variants.len(), |idx| {
        let Some((is_lc_change, mutated)) = variants.get(idx) else {
            return;
        };
        let base_obj = ticket_object(base_states, Some(base_ticket_lifecycle()), None);
        let before_res = lifecycle_fixture(base_obj);
        let after_res = lifecycle_fixture(mutated.clone());
        assert!(before_res.is_ok() && after_res.is_ok());
        let (Ok(before), Ok(after)) = (before_res, after_res) else {
            return;
        };
        let report = compute_pack_ripple(&before, &after);
        assert_eq!(report.status, RippleStatus::Exact);
        let impacts = impact_map(&report);
        assert_eq!(
            impacts.get("sample.Board.entity"),
            Some(&ImpactKind::SpecializationAffected)
        );
        assert_eq!(
            impacts.get("sample.ticket_access.policy"),
            Some(&ImpactKind::PolicyAffected)
        );
        let want_action = if *is_lc_change {
            ImpactKind::LifecycleAffected
        } else {
            ImpactKind::WriterAffected
        };
        let want_subtype = if *is_lc_change {
            ImpactKind::LifecycleAffected
        } else {
            ImpactKind::SpecializationAffected
        };
        let want_law = if *is_lc_change {
            ImpactKind::LifecycleAffected
        } else {
            ImpactKind::LawAffected
        };
        let want_view = if *is_lc_change {
            ImpactKind::LifecycleAffected
        } else {
            ImpactKind::ProjectionOrUiAffected
        };
        assert_eq!(
            impacts.get("sample.PriorityTicket.entity"),
            Some(&want_subtype),
            "variant={idx}"
        );
        assert_eq!(
            impacts.get("sample.advance_ticket.action"),
            Some(&want_action),
            "variant={idx}"
        );
        assert_eq!(
            impacts.get("sample.escalate_priority.action"),
            Some(&want_action),
            "variant={idx}"
        );
        assert_eq!(
            impacts.get("sample.ticket_valid.law"),
            Some(&want_law),
            "variant={idx}"
        );
        assert_eq!(
            impacts.get("sample.ticket_view.derived"),
            Some(&want_view),
            "variant={idx}"
        );
    });
}

#[test]
fn lifecycle_v2_forms_nulls_shared_enums_rehoming_migration_and_nan_fail_closed() {
    let cases = 0_u8..7;
    check_property(cases, |case| {
        let action = envelope(
            "sample.act.action",
            "action",
            &action_with_write("sample.act", "sample.Ticket"),
        );

        match case {
            0 => {
                let b = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "objectType": { "name": "sample.Ticket", "properties": [] },
                        "extensions": { "norn.v2/1.0.0": { "object": { "name": "sample.Ticket", "lifecycle": { "initial": "open", "states": ["open", "closed"] }, "properties": { "status": { "type": { "kind": "enum", "values": ["open", "closed"] } } } } } }
                    }),
                );
                let a = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "objectType": { "name": "sample.Ticket", "properties": [] },
                        "extensions": { "norn.v2/1.0.0": { "object": { "name": "sample.Ticket", "lifecycle": { "initial": "open", "states": ["open", "paused", "closed"] }, "properties": { "status": { "type": { "kind": "enum", "values": ["open", "paused", "closed"] } } } } } }
                    }),
                );
                let r = compute_pack_ripple(&[b, action.clone()], &[a, action]);
                assert_eq!(
                    impact_map(&r).get("sample.act.action"),
                    Some(&ImpactKind::LifecycleAffected)
                );
            }
            1 => {
                let b = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "objectType": { "name": "sample.Ticket", "properties": [] },
                        "extensions": { "norn.v2/1.0.0": { "object": { "name": "sample.Ticket", "lifecycles": [{ "property": "phase", "initial": ["a"], "transitions": [] }], "properties": { "phase": { "type": { "kind": "enum", "values": ["a", "b"] } } } } } }
                    }),
                );
                let a = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "objectType": { "name": "sample.Ticket", "properties": [] },
                        "extensions": { "norn.v2/1.0.0": { "object": { "name": "sample.Ticket", "lifecycles": [{ "property": "phase", "initial": ["a"], "transitions": [] }], "properties": { "phase": { "type": { "kind": "enum", "values": ["a", "b", "c"] } } } } } }
                    }),
                );
                let r = compute_pack_ripple(&[b, action.clone()], &[a, action]);
                assert_eq!(
                    impact_map(&r).get("sample.act.action"),
                    Some(&ImpactKind::LifecycleAffected)
                );
            }
            2 => {
                let pt_b = envelope(
                    "sample.types.entity",
                    "entity",
                    &json!({ "entityVersion": "2.0", "propertyTypes": [{ "name": "sample.ticket_status", "type": enum_type(&["open", "closed"]) }] }),
                );
                let pt_a = envelope(
                    "sample.types.entity",
                    "entity",
                    &json!({ "entityVersion": "2.0", "propertyTypes": [{ "name": "sample.ticket_status", "type": enum_type(&["open", "paused", "closed"]) }] }),
                );
                let ent = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &entity(json!({
                        "name": "sample.Ticket",
                        "properties": [property("status", json!({ "kind": "ref", "name": "sample.ticket_status" }))],
                        "lifecycles": [lifecycle("status", &["open"], &["closed"], json!([transition("close", &["open"], "closed")]))]
                    })),
                );
                let r =
                    compute_pack_ripple(&[pt_b, ent.clone(), action.clone()], &[pt_a, ent, action]);
                let impacts = impact_map(&r);
                assert_eq!(
                    impacts.get("sample.Ticket.entity"),
                    Some(&ImpactKind::LifecycleAffected)
                );
                assert_eq!(
                    impacts.get("sample.act.action"),
                    Some(&ImpactKind::LifecycleAffected)
                );
            }
            3 => {
                let b = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "objectType": { "name": "sample.Ticket", "properties": [] },
                        "extensions": { "norn.v2/1.0.0": { "object": { "name": "sample.Ticket" } } }
                    }),
                );
                let a = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "objectType": { "name": "sample.Ticket", "properties": [] },
                        "extensions": { "norn.v2/1.0.0": { "object": { "name": "sample.Ticket", "lifecycle": null, "lifecycles": null } } }
                    }),
                );
                let r = compute_pack_ripple(&[b, action.clone()], &[a, action]);
                assert_eq!(
                    impact_map(&r).get("sample.act.action"),
                    Some(&ImpactKind::WriterAffected)
                );
            }
            4 => {
                let payload = entity(ticket_object(
                    &["draft", "open", "closed"],
                    Some(base_ticket_lifecycle()),
                    None,
                ));
                let b = envelope("sample.Ticket.v1.entity", "entity", &payload);
                let a = envelope("sample.Ticket.v2.entity", "entity", &payload);
                let r = compute_pack_ripple(&[b, action.clone()], &[a, action]);
                assert_eq!(
                    impact_map(&r).get("sample.act.action"),
                    Some(&ImpactKind::WriterAffected)
                );
            }
            5 => {
                let b = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &entity(ticket_object(
                        &["draft", "open", "closed"],
                        Some(base_ticket_lifecycle()),
                        None,
                    )),
                );
                let a = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &entity(ticket_object(
                        &["draft", "open", "paused", "closed"],
                        Some(base_ticket_lifecycle()),
                        None,
                    )),
                );
                let migrated_action = envelope(
                    "sample.act.action",
                    "action",
                    &action_base_payload("sample.act"),
                );
                let r = compute_ripple_effects(
                    &[b, action],
                    &[a, migrated_action],
                    &["sample.Ticket.entity".to_owned()],
                );
                assert_eq!(
                    impact_map(&r).get("sample.act.action"),
                    Some(&ImpactKind::WriterAffected)
                );
            }
            _ => {
                let mut nan_ent = envelope(
                    "sample.Ticket.entity",
                    "entity",
                    &json!({
                        "entityVersion": "2.0",
                        "objectType": { "name": "sample.Ticket", "properties": [] },
                        "extensions": { "norn.v2/1.0.0": { "object": { "name": "sample.Ticket", "lifecycle": { "initial": "open", "bad": 1 } } } }
                    }),
                );
                let mut lc_map = BTreeMap::new();
                lc_map.insert("initial".to_owned(), JsonValue::String("open".to_owned()));
                lc_map.insert("bad".to_owned(), JsonValue::Number(f64::NAN));
                let mut obj_map = BTreeMap::new();
                obj_map.insert(
                    "name".to_owned(),
                    JsonValue::String("sample.Ticket".to_owned()),
                );
                obj_map.insert("lifecycle".to_owned(), JsonValue::Object(lc_map));
                let mut v2_map = BTreeMap::new();
                v2_map.insert("object".to_owned(), JsonValue::Object(obj_map));
                let mut exts = BTreeMap::new();
                exts.insert("norn.v2/1.0.0".to_owned(), JsonValue::Object(v2_map));
                if let norn_ir::ArtifactPayload::Entity(ref mut p) = nan_ent.payload {
                    p.0.insert("extensions".to_owned(), JsonValue::Object(exts));
                }
                let r = compute_ripple_effects(
                    std::slice::from_ref(&nan_ent),
                    std::slice::from_ref(&nan_ent),
                    &["sample.Ticket.entity".to_owned()],
                );
                assert_eq!(r.status, RippleStatus::Unknown);
                assert_eq!(r.ripples, Vec::new());
            }
        }
    });
}

#[test]
fn duplicates_unreadable_digests_and_incremental_edge_budget_fail_closed() {
    check_property(0_u8..5, |case| {
        let e1 = envelope(
            "sample.A.entity",
            "entity",
            &entity(object_type("sample.A", json!([]))),
        );
        match case {
            0 => {
                let pair = [e1.clone(), e1.clone()];
                let r = compute_ripple_effects(&pair, std::slice::from_ref(&e1), &[]);
                assert_eq!(r.status, RippleStatus::Unknown);
                assert_eq!(r.ripples, Vec::new());
            }
            1 => {
                let pair = [e1.clone(), e1.clone()];
                let r = compute_pack_ripple(std::slice::from_ref(&e1), &pair);
                assert_eq!(r.status, RippleStatus::Unknown);
                assert_eq!(r.ripples, Vec::new());
            }
            2 => {
                let mut nan_art = e1;
                if let norn_ir::ArtifactPayload::Entity(ref mut p) = nan_art.payload {
                    p.0.insert("badNum".to_owned(), JsonValue::Number(f64::NAN));
                }
                let r = compute_pack_ripple(
                    std::slice::from_ref(&nan_art),
                    std::slice::from_ref(&nan_art),
                );
                assert_eq!(r.status, RippleStatus::Unknown);
            }
            3 => {
                let mut deep = JsonValue::Bool(true);
                for _ in 0..270 {
                    let mut m = BTreeMap::new();
                    m.insert("n".to_owned(), deep);
                    deep = JsonValue::Object(m);
                }
                let mut deep_art = e1;
                if let norn_ir::ArtifactPayload::Entity(ref mut p) = deep_art.payload {
                    p.0.insert("deep".to_owned(), deep);
                }
                let r = compute_pack_ripple(
                    std::slice::from_ref(&deep_art),
                    std::slice::from_ref(&deep_art),
                );
                assert_eq!(r.status, RippleStatus::Unknown);
            }
            _ => {
                let mut arts = Vec::new();
                for i in 0..20 {
                    arts.push(envelope(
                        &format!("sample.M{i}.entity"),
                        "entity",
                        &json!({ "entityVersion": "2.0", "markings": [{ "id": "sample.shared", "category": "sample", "label": "S", "severity": "low", "mask": { "kind": "redacted" } }] }),
                    ));
                    arts.push(envelope(
                        &format!("sample.C{i}.entity"),
                        "entity",
                        &entity(json!({ "name": format!("sample.C{i}"), "markings": ["sample.shared"], "properties": [] })),
                    ));
                }
                let r = compute_ripple_effects_with_budget(
                    &arts,
                    &arts,
                    &["sample.M0.entity".to_owned()],
                    Budget {
                        max_nodes: 100,
                        max_edges: 15,
                        max_steps: 10_000,
                    },
                );
                assert_eq!(r.status, RippleStatus::Unknown);
                assert_eq!(
                    r.budget_exceeded.as_ref().map(|b| b.resource.as_str()),
                    Some("edges")
                );
                assert_eq!(r.budget_exceeded.as_ref().map(|b| b.limit), Some(15));
            }
        }
    });
}

fn extended_extractions_pack() -> Vec<ArtifactEnvelope> {
    let setting_a = envelope(
        "sample.s1.setting",
        "setting",
        &json!({ "settingVersion": "0.1", "settingKey": "sample.s1", "valueType": "number", "value": "1", "effectiveFrom": "2026-01-01T00:00:00Z", "review": { "state": "draft" }, "scopeRequired": ["orgId"] }),
    );
    let marking = envelope(
        "sample.m1.entity",
        "entity",
        &json!({ "entityVersion": "2.0", "markings": [{ "id": "sample.m1", "category": "sample", "label": "M1", "severity": "high", "mask": { "kind": "redacted" } }] }),
    );
    let target = envelope(
        "sample.Target.entity",
        "entity",
        &entity(object_type(
            "sample.Target",
            json!([primitive_property("tag", "text")]),
        )),
    );
    let deprecated_obj = envelope(
        "sample.OldObj.entity",
        "entity",
        &entity(
            json!({ "name": "sample.OldObj", "status": { "state": "deprecated", "since": "2026-01-01", "replacedBy": "sample.Target" }, "properties": [] }),
        ),
    );
    let deprecated_iface = envelope(
        "sample.OldIface.entity",
        "entity",
        &interface(
            json!({ "name": "sample.OldIface", "status": { "state": "deprecated", "since": "2026-01-01", "replacedBy": "sample.Target" }, "properties": [] }),
        ),
    );
    let review_action = envelope(
        "sample.review_act.action",
        "action",
        &json!({
            "actionId": "sample.review_act", "scopeRequired": ["orgId"], "idempotent": false, "ledgered": false,
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "extensions": { "norn.v2/1.0.0": { "action": { "review": { "subjectType": "sample.Target" } } } }
        }),
    );
    let connector = envelope(
        "sample.erp.connector",
        "connector",
        &json!({ "connectorId": "sample.erp", "mappings": [{ "targetObjectKind": "sample.Target" }] }),
    );
    let cmd_action = envelope(
        "sample.cmd_act.action",
        "action",
        &json!({
            "actionId": "sample.cmd_act", "scopeRequired": ["orgId"], "idempotent": false, "ledgered": false,
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "commands": [{
                "connector": "sample.erp", "operation": "update", "doctype": "Doc",
                "expectedModified": core_read_setting_program("sample.s1"),
                "childMerges": [{ "field": "lines", "ownershipField": "owner", "ownershipValue": core_declassify_program("sample.m1"), "rowKeyField": "id", "rows": core_read_setting_program("sample.s1") }]
            }]
        }),
    );
    let imported_pack = envelope(
        "sample.sub.pack",
        "business_pack",
        &json!({ "packId": "sample.sub", "packVersion": "1.0.0", "artifacts": [] }),
    );
    let nested_pack = envelope(
        "sample.nested.pack",
        "business_pack",
        &json!({ "packId": "sample.nested", "packVersion": "1.0.0", "artifacts": [] }),
    );
    let root_pack = envelope(
        "sample.root.pack",
        "business_pack",
        &json!({
            "packId": "sample.root", "packVersion": "1.0.0", "artifacts": [],
            "instances": [{
                "instanceId": "inst1", "pack": { "artifactId": "sample.Target.entity" },
                "imports": { "dep": { "instanceId": "sub1", "pack": { "artifactId": "sample.sub.pack" } } },
                "instances": [{ "instanceId": "nest1", "pack": { "artifactId": "sample.nested.pack" } }]
            }]
        }),
    );
    let obligation_policy = envelope(
        "sample.oblig.policy",
        "policy",
        &json!({
            "policyVersion": "0.1", "policyId": "sample.oblig", "scopeRequired": ["orgId"],
            "obligations": [{ "obligationId": "ob1", "appliesTo": "sample.review_act", "evidenceRequired": ["doc"], "reviewRoles": ["auditor"] }],
            "appliesTo": "sample.cmd_act"
        }),
    );
    let approval_policy = envelope(
        "sample.approval.policy",
        "policy",
        &json!({
            "policyId": "sample.approval", "appliesTo": "sample.review_act", "reviewRequiredWhen": "always", "approvalRoles": ["manager"]
        }),
    );
    let agg_holder = envelope(
        "sample.AggParent.entity",
        "entity",
        &json!({
            "entityVersion": "2.0", "objectType": { "name": "sample.AggParent", "properties": [] },
            "extensions": { "norn.v2/1.0.0": {
                "derivedAggregates": [{ "parent": "sample.AggParent", "property": "cnt", "from": "sample.Target", "via": "parent", "op": { "kind": "sum", "field": "x", "negateWhen": core_declassify_program("sample.m1") }, "filter": core_read_setting_program("sample.s1") }],
                "reversal": { "event": "sample.Target", "link": "reverses", "reversedProperty": "reversed", "isReversalProperty": "is_reversal", "chain": { "parent": "sample.AggParent", "parentLink": "p", "previousLink": "prev", "latestLink": "lat", "revisionProperty": "rev" } }
            } }
        }),
    );
    let reverse_action = envelope(
        "sample.undo.action",
        "action",
        &json!({
            "actionId": "sample.undo", "scopeRequired": ["orgId"], "idempotent": false, "ledgered": false,
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "outputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
            "extensions": { "norn.v2/1.0.0": { "action": { "reverses": { "target": "sample.Target", "produced": "sample.AggParent" } } } }
        }),
    );
    vec![
        setting_a,
        marking,
        target,
        deprecated_obj,
        deprecated_iface,
        review_action,
        connector,
        cmd_action,
        imported_pack,
        nested_pack,
        root_pack,
        obligation_policy,
        approval_policy,
        agg_holder,
        reverse_action,
    ]
}

#[test]
fn extended_v2_extractions_and_fallback_paths_trace_all_symbols() {
    let pack = extended_extractions_pack();
    let cases: [(&str, &[&str]); 6] = [
        (
            "sample.Target.entity",
            &[
                "sample.OldObj.entity",
                "sample.OldIface.entity",
                "sample.review_act.action",
                "sample.erp.connector",
                "sample.AggParent.entity",
                "sample.undo.action",
                "sample.root.pack",
            ],
        ),
        (
            "sample.s1.setting",
            &["sample.cmd_act.action", "sample.AggParent.entity"],
        ),
        (
            "sample.m1.entity",
            &["sample.cmd_act.action", "sample.AggParent.entity"],
        ),
        ("sample.sub.pack", &["sample.root.pack"]),
        ("sample.nested.pack", &["sample.root.pack"]),
        (
            "sample.review_act.action",
            &["sample.oblig.policy", "sample.approval.policy"],
        ),
    ];
    check_property(0..cases.len(), |idx| {
        let Some((root, expected_ids)) = cases.get(idx) else {
            return;
        };
        let report = compute_ripple_effects(&pack, &pack, &[(*root).to_owned()]);
        assert_eq!(report.status, RippleStatus::Exact);
        let reached: BTreeSet<&str> = report
            .ripples
            .iter()
            .map(|e| e.artifact_id.as_str())
            .collect();
        for id in *expected_ids {
            assert!(
                reached.contains(id),
                "root={root} missing {id} in {reached:?}"
            );
        }
    });

    let child = envelope(
        "sample.Child.entity",
        "entity",
        &entity(object_type("sample.Child", json!([]))),
    );
    let concept = envelope(
        "sample.Concept.def",
        "defined_concept",
        &json!({ "conceptId": "sample.concept_x" }),
    );
    let bad_entity = envelope(
        "sample.Malformed.entity",
        "entity",
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "sample.Malformed", "unknownStrictField": true,
                "conceptId": "sample.concept_x",
                "ownedCollections": [{ "childType": "sample.Child" }],
                "distinctFrom": [{ "target": "sample.Child" }]
            }
        }),
    );
    let bad_action = envelope(
        "sample.Malformed.action",
        "action",
        &json!({
            "actionId": "sample.malformed_act", "unknownStrictField": true,
            "aggregates": [{ "objectType": "sample.Child" }],
            "compensation": { "actionId": "sample.review_act" }
        }),
    );
    let bad_policy = envelope(
        "sample.Malformed.policy",
        "policy",
        &json!({
            "accessVersion": "0.1", "policyId": "sample.malformed_pol", "unknownStrictField": true,
            "separationOfDuties": [{ "action": "sample.malformed_act", "resourceType": "sample.Child" }]
        }),
    );
    let fallback_pack = vec![child, concept, bad_entity, bad_action, bad_policy];
    check_property(0_u8..2, |idx| {
        let (root, want) = if idx == 0 {
            (
                "sample.Child.entity",
                &[
                    "sample.Malformed.entity",
                    "sample.Malformed.action",
                    "sample.Malformed.policy",
                ][..],
            )
        } else {
            ("sample.Concept.def", &["sample.Malformed.entity"][..])
        };
        let report = compute_ripple_effects(&fallback_pack, &fallback_pack, &[root.to_owned()]);
        let reached: BTreeSet<&str> = report
            .ripples
            .iter()
            .map(|e| e.artifact_id.as_str())
            .collect();
        for id in want {
            assert!(
                reached.contains(id),
                "fallback root={root} missing {id} in {reached:?}"
            );
        }
    });
}

#[test]
fn pack_ripple_diff_is_reflexive_order_invariant_and_fails_closed_on_budget() {
    let base_pack = semantic_v2_pack();
    assert!(base_pack.is_ok(), "{base_pack:?}");
    let Ok(base_pack) = base_pack else { return };

    hegel(64, |tc| {
        let keep_before = tc.draw(
            gs::vecs(gs::booleans())
                .min_size(base_pack.len())
                .max_size(base_pack.len()),
        );
        let keep_after = tc.draw(
            gs::vecs(gs::booleans())
                .min_size(base_pack.len())
                .max_size(base_pack.len()),
        );
        let mutate_after = tc.draw(
            gs::vecs(gs::booleans())
                .min_size(base_pack.len())
                .max_size(base_pack.len()),
        );
        let reverse_before = tc.draw(gs::booleans());
        let reverse_after = tc.draw(gs::booleans());

        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut expected_changed = BTreeSet::new();
        for (idx, artifact) in base_pack.iter().enumerate() {
            let in_before = keep_before.get(idx).copied().unwrap_or(false);
            let in_after = keep_after.get(idx).copied().unwrap_or(false);
            let mutated = mutate_after.get(idx).copied().unwrap_or(false);
            if in_before {
                before.push(artifact.clone());
            }
            if in_after {
                let mut item = artifact.clone();
                if mutated {
                    item.version = "2.0.0".to_owned();
                }
                after.push(item);
            }
            if in_before != in_after || (in_before && in_after && mutated) {
                expected_changed.insert(artifact.artifact_id.clone());
            }
        }

        assert_eq!(
            diff_changed_artifact_ids(&before, &before),
            Vec::<String>::new()
        );
        let reflexive = compute_pack_ripple(&before, &before);
        assert_eq!(reflexive.status, RippleStatus::Exact);
        assert_eq!(reflexive.roots, Vec::<String>::new());
        assert_eq!(reflexive.ripples, Vec::new());

        let diff_canonical = diff_changed_artifact_ids(&before, &after);
        let expected_vec: Vec<String> = expected_changed.into_iter().collect();
        assert_eq!(diff_canonical, expected_vec);

        let report_canonical = compute_pack_ripple(&before, &after);
        assert_eq!(report_canonical.status, RippleStatus::Exact);
        assert_eq!(report_canonical.roots, expected_vec);
        let json_canonical = report_canonical.to_json_value();
        assert_eq!(
            json_canonical.get("format").and_then(Value::as_str),
            Some(RIPPLE_FORMAT)
        );

        let mut before_perm = before.clone();
        let mut after_perm = after.clone();
        if reverse_before {
            before_perm.reverse();
        }
        if reverse_after {
            after_perm.reverse();
        }
        assert_eq!(
            diff_changed_artifact_ids(&before_perm, &after_perm),
            diff_canonical
        );
        let report_perm = compute_pack_ripple(&before_perm, &after_perm);
        assert_eq!(report_perm, report_canonical);
        assert_eq!(report_perm.to_json_value(), json_canonical);

        if !expected_vec.is_empty() {
            let tight_nodes = compute_pack_ripple_with_budget(
                &before,
                &after,
                Budget {
                    max_nodes: 0,
                    ..DEFAULT_RIPPLE_BUDGET
                },
            );
            assert_eq!(tight_nodes.status, RippleStatus::Unknown);
            assert_eq!(
                tight_nodes
                    .budget_exceeded
                    .as_ref()
                    .map(|b| b.resource.as_str()),
                Some("nodes")
            );
            let tight_steps = compute_pack_ripple_with_budget(
                &before,
                &after,
                Budget {
                    max_steps: 0,
                    ..DEFAULT_RIPPLE_BUDGET
                },
            );
            assert_eq!(tight_steps.status, RippleStatus::Unknown);
            assert_eq!(
                tight_steps
                    .budget_exceeded
                    .as_ref()
                    .map(|b| b.resource.as_str()),
                Some("steps")
            );
        }
    });
}

fn nan_entity(id: &str, name: &str) -> ArtifactEnvelope {
    let mut art = envelope(id, "entity", &entity(object_type(name, json!([]))));
    if let norn_ir::ArtifactPayload::Entity(ref mut p) = art.payload {
        p.0.insert("badNum".to_owned(), JsonValue::Number(f64::NAN));
    }
    art
}

fn deep_entity(id: &str, name: &str, depth: usize) -> ArtifactEnvelope {
    let mut deep = JsonValue::Bool(true);
    for _ in 0..depth {
        let mut m = BTreeMap::new();
        m.insert("n".to_owned(), deep);
        deep = JsonValue::Object(m);
    }
    let mut art = envelope(id, "entity", &entity(object_type(name, json!([]))));
    if let norn_ir::ArtifactPayload::Entity(ref mut p) = art.payload {
        p.0.insert("deep".to_owned(), deep);
    }
    art
}

#[test]
fn chained_property_type_ref_lifecycle_tracks_leaf_enum_mutations() {
    check_property(0_u8..2, |via_v2_ext| {
        let base_before = envelope(
            "sample.base_types.entity",
            "entity",
            &json!({
                "entityVersion": "2.0",
                "propertyTypes": [{ "name": "sample.base_status", "type": enum_type(&["open", "closed"]) }]
            }),
        );
        let base_after = envelope(
            "sample.base_types.entity",
            "entity",
            &json!({
                "entityVersion": "2.0",
                "propertyTypes": [{ "name": "sample.base_status", "type": enum_type(&["open", "paused", "closed"]) }]
            }),
        );
        let alias = envelope(
            "sample.alias_types.entity",
            "entity",
            &json!({
                "entityVersion": "2.0",
                "propertyTypes": [{ "name": "sample.ticket_status", "type": { "kind": "ref", "name": "sample.base_status" } }]
            }),
        );
        let ticket = if via_v2_ext == 0 {
            envelope(
                "sample.Ticket.entity",
                "entity",
                &entity(json!({
                    "name": "sample.Ticket",
                    "properties": [property("status", json!({ "kind": "ref", "name": "sample.ticket_status" }))],
                    "lifecycles": [lifecycle("status", &["open"], &["closed"], json!([transition("close", &["open"], "closed")]))]
                })),
            )
        } else {
            envelope(
                "sample.Ticket.entity",
                "entity",
                &json!({
                    "entityVersion": "2.0",
                    "objectType": { "name": "sample.Ticket", "properties": [] },
                    "extensions": {
                        "norn.v2/1.0.0": {
                            "object": {
                                "name": "sample.Ticket",
                                "lifecycle": { "property": "status", "initial": "open" },
                                "properties": { "status": { "type": { "kind": "ref", "name": "sample.ticket_status" } } }
                            }
                        }
                    }
                }),
            )
        };
        let action = envelope(
            "sample.act.action",
            "action",
            &action_with_write("sample.act", "sample.Ticket"),
        );
        let report = compute_pack_ripple(
            &[base_before, alias.clone(), ticket.clone(), action.clone()],
            &[base_after, alias, ticket, action],
        );
        assert_eq!(report.status, RippleStatus::Exact);
        let impacts = impact_map(&report);
        assert_eq!(
            impacts.get("sample.base_types.entity"),
            Some(&ImpactKind::DirectChange)
        );
        assert_eq!(
            impacts.get("sample.Ticket.entity"),
            Some(&ImpactKind::LifecycleAffected),
            "via_v2_ext={via_v2_ext} impacts={impacts:?}"
        );
        assert_eq!(
            impacts.get("sample.act.action"),
            Some(&ImpactKind::LifecycleAffected),
            "via_v2_ext={via_v2_ext} impacts={impacts:?}"
        );
    });
}

#[test]
fn graph_builder_meters_duplicate_edge_fanout_and_readability_is_order_independent() {
    check_property(0_u8..4, |case| match case {
        0 => {
            let markings: Vec<Value> = (0..120)
                .map(|i| {
                    json!({
                        "id": format!("sample.m{i}"),
                        "category": "sample",
                        "label": format!("M{i}"),
                        "severity": "low",
                        "mask": { "kind": "redacted" }
                    })
                })
                .collect();
            let refs: Vec<String> = (0..120).map(|i| format!("sample.m{i}")).collect();
            let catalog = envelope(
                "sample.catalog.entity",
                "entity",
                &json!({ "entityVersion": "2.0", "markings": markings }),
            );
            let consumer = envelope(
                "sample.consumer.entity",
                "entity",
                &entity(json!({ "name": "sample.consumer", "markings": refs, "properties": [] })),
            );
            let arts = [catalog, consumer];
            let refused = compute_ripple_effects_with_budget(
                &arts,
                &arts,
                &["sample.catalog.entity".to_owned()],
                Budget {
                    max_nodes: 100,
                    max_edges: 100,
                    max_steps: 50,
                },
            );
            assert_eq!(refused.status, RippleStatus::Unknown);
            assert_eq!(
                refused
                    .budget_exceeded
                    .as_ref()
                    .map(|b| (b.resource.as_str(), b.limit)),
                Some(("steps", 50))
            );
            let ok = compute_ripple_effects_with_budget(
                &arts,
                &arts,
                &["sample.catalog.entity".to_owned()],
                Budget {
                    max_nodes: 100,
                    max_edges: 100,
                    max_steps: 1_000,
                },
            );
            assert_eq!(ok.status, RippleStatus::Exact);
        }
        1 => {
            let a = nan_entity("sample.A.entity", "sample.A");
            let b = nan_entity("sample.B.entity", "sample.B");
            let ab = compute_pack_ripple(&[a.clone(), b.clone()], &[a.clone(), b.clone()]);
            let ba = compute_pack_ripple(&[b.clone(), a.clone()], &[b.clone(), a.clone()]);
            assert_eq!(ab.status, RippleStatus::Unknown);
            assert_eq!(ba.status, RippleStatus::Unknown);
            assert_eq!(ab.reason, ba.reason);
            assert!(
                ab.reason
                    .as_deref()
                    .is_some_and(|text| text.contains("sample.A.entity")),
                "{:?}",
                ab.reason
            );
            let direct_ab =
                compute_ripple_effects(&[a.clone(), b.clone()], &[a.clone(), b.clone()], &[]);
            let direct_ba = compute_ripple_effects(&[b.clone(), a.clone()], &[b, a], &[]);
            assert_eq!(direct_ab.status, RippleStatus::Unknown);
            assert_eq!(direct_ab.reason, direct_ba.reason);
            assert_eq!(direct_ab.reason, ab.reason);
        }
        2 => {
            let deep = deep_entity("sample.Deep.entity", "sample.Deep", 270);
            let r = compute_ripple_effects(
                std::slice::from_ref(&deep),
                std::slice::from_ref(&deep),
                &["sample.Deep.entity".to_owned()],
            );
            assert_eq!(r.status, RippleStatus::Unknown);
            assert_eq!(r.ripples, Vec::new());
        }
        _ => {
            let setting = envelope(
                "sample.agg_s.setting",
                "setting",
                &json!({
                    "settingVersion": "0.1",
                    "settingKey": "sample.agg_s",
                    "valueType": "number",
                    "value": "5",
                    "effectiveFrom": "2026-01-01T00:00:00Z",
                    "review": { "state": "draft" },
                    "scopeRequired": ["orgId"]
                }),
            );
            let slice_target = envelope(
                "sample.SliceTarget.entity",
                "entity",
                &entity(object_type("sample.SliceTarget", json!([]))),
            );
            let rule_v3 = json!({
                "ruleId": "sample.agg.filter",
                "ruleVersion": "3",
                "params": {},
                "output": { "kind": "bool" },
                "slice": [{ "name": "row", "objectType": "sample.SliceTarget", "key": "triggerObject" }],
                "program": core_read_setting_program("sample.agg_s")
            });
            let holder = envelope(
                "sample.RuleAgg.entity",
                "entity",
                &json!({
                    "entityVersion": "2.0",
                    "objectType": { "name": "sample.RuleAgg", "properties": [] },
                    "extensions": {
                        "norn.v2/1.0.0": {
                            "derivedAggregates": [{
                                "parent": "sample.RuleAgg",
                                "property": "cnt",
                                "from": "sample.SliceTarget",
                                "via": "parent",
                                "op": { "kind": "sum", "field": "x", "negateWhen": rule_v3 },
                                "filter": rule_v3
                            }]
                        }
                    }
                }),
            );
            let arts = [setting, slice_target, holder];
            for root in ["sample.agg_s.setting", "sample.SliceTarget.entity"] {
                let r = compute_ripple_effects(&arts, &arts, &[root.to_owned()]);
                assert_eq!(r.status, RippleStatus::Exact);
                let reached: BTreeSet<&str> =
                    r.ripples.iter().map(|e| e.artifact_id.as_str()).collect();
                assert!(
                    reached.contains("sample.RuleAgg.entity"),
                    "root={root} reached={reached:?}"
                );
            }
        }
    });
}
