#![cfg(all(feature = "native", not(target_arch = "wasm32")))]

use std::error::Error;
use std::path::Path;

use hegel::generators as gs;
use norn_api::actions::ActionQuery;
use norn_api::cell_definitions::ApplyOutcome;
use norn_api::fork_promotion::{ForkPromotionReconciliation, ForkPromotionRequest};
use norn_api::object_query::ObjectQueryParams;
use norn_api::policy::LocalActor;
use norn_api::refusal::Refusal;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, LocalCellPacks};
use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::engine::NativeEngine;
use norn_cell::{ForkPromotionHead, ForkPromotionStage, ForkState, verify_main_export_record};
use serde_json::{Value, json, value::RawValue};

type Cell = CellRuntime<NativeEngine>;
type Test<T = ()> = Result<T, Box<dyn Error>>;

const ORG_DEMO: &str = "org_demo";
const ORG_PEER: &str = "org_peer";
const ENV_DEV: &str = "dev";
const SECRET_MARKING: &str = "demo.secret";

fn said<T>(outcome: Result<T, Refusal>) -> Test<T> {
    outcome.map_err(|refusal| {
        format!(
            "{} {}: {} ({})",
            refusal.status, refusal.code, refusal.message, refusal.explanation
        )
        .into()
    })
}

fn scope_of(org: &str, env: &str) -> CellScope {
    CellScope {
        org_id: org.to_owned(),
        environment_id: env.to_owned(),
    }
}

fn query_of(org: &str, env: &str) -> ScopeQuery {
    ScopeQuery {
        org_id: Some(org.to_owned()),
        environment_id: Some(env.to_owned()),
    }
}

fn action_query(org: &str, env: &str) -> ActionQuery {
    ActionQuery {
        org_id: Some(org.to_owned()),
        environment_id: Some(env.to_owned()),
        version: None,
    }
}

fn owner_actor() -> LocalActor {
    LocalActor::owner("casey").attested()
}

fn member_actor() -> LocalActor {
    LocalActor::new("dana", vec!["member".to_owned()]).attested()
}

fn raw_artifacts(docs: &[Value]) -> Test<Vec<Box<RawValue>>> {
    docs.iter()
        .map(|doc| Ok(serde_json::value::to_raw_value(doc)?))
        .collect()
}

fn open_durable(path: &Path, scope: CellScope, docs: &[Value]) -> Test<Cell> {
    let app = raw_artifacts(docs)?;
    let packs = LocalCellPacks {
        app_artifacts: &app,
        ..LocalCellPacks::default()
    };
    said(Cell::open_file(path, scope, DEFAULT_LOCAL_CLOCK_MS, &packs))
}

fn artifact(
    scope: (&str, &str),
    id: &str,
    kind: &str,
    name: &str,
    version: &str,
    payload: &Value,
) -> Value {
    json!({
        "irVersion": "0.1",
        "artifactId": id,
        "kind": kind,
        "name": name,
        "namespace": "demo",
        "scope": {"orgId": scope.0, "environmentId": scope.1},
        "version": version,
        "lifecycle": "draft",
        "provenance": {"source": "authoring_sdk"},
        "dependencies": [],
        "payload": payload,
    })
}

fn markings_entity(scope: (&str, &str)) -> Value {
    artifact(
        scope,
        "demo.markings.entity",
        "entity",
        "markings",
        "1.0.0",
        &json!({
            "entityVersion": "2.0",
            "markings": [{
                "id": SECRET_MARKING,
                "label": "Secret",
                "severity": "high",
                "category": "demo",
                "mask": {"kind": "redacted"},
            }],
        }),
    )
}

fn item_entity(scope: (&str, &str), version: &str, with_non_negative_law: bool) -> Value {
    let mut v2 = json!({
        "object": {
            "name": "demo.Item",
            "version": version,
            "scope": ["org", "environment"],
            "properties": {
                "amount": {"type": {"kind": "int", "lo": -1000, "hi": 1000}},
                "note": {"type": {"kind": "text", "maxBytes": 64}, "markings": [SECRET_MARKING]},
            },
        },
    });
    if with_non_negative_law && let Some(ext) = v2.as_object_mut() {
        ext.insert(
            "laws".to_owned(),
            json!([{
                "ruleId": "demo.Item.non_negative",
                "ruleVersion": "3",
                "params": {},
                "output": {"kind": "bool"},
                "slice": [{"name": "self", "objectType": "demo.Item", "key": "triggerObject"}],
                "program": {
                    "params": [],
                    "body": {
                        "lets": [
                            {
                                "id": 0,
                                "ty": {"kind": "int", "lo": -1000, "hi": 1000},
                                "op": {"kind": "read", "path": {"alias": "self", "property": "amount"}},
                            },
                            {
                                "id": 1,
                                "ty": {"kind": "int", "lo": 0, "hi": 0},
                                "op": {"kind": "const", "value": {"kind": "int", "value": 0}},
                            },
                            {
                                "id": 2,
                                "ty": {"kind": "bool"},
                                "op": {"kind": "bin", "fun": "ge", "lhs": 0, "rhs": 1},
                            },
                        ],
                        "result": 2,
                    },
                },
            }]),
        );
    }
    artifact(
        scope,
        "demo.Item.entity",
        "entity",
        "Item",
        version,
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": "demo.Item",
                "properties": [
                    {"id": "amount", "type": {"kind": "integer"}, "constraints": {"min": "-1000", "max": "1000"}},
                    {"id": "note", "type": {"kind": "text"}, "markings": [SECRET_MARKING]},
                ],
            },
            "extensions": {"norn.v2/1.0.0": v2},
        }),
    )
}

fn extra_entity(scope: (&str, &str), name: &str) -> Value {
    let full = format!("demo.{name}");
    artifact(
        scope,
        &format!("{full}.entity"),
        "entity",
        name,
        "1.0.0",
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": full,
                "properties": [
                    {"id": "label", "type": {"kind": "text"}},
                ],
            },
            "extensions": {
                "norn.v2/1.0.0": {
                    "object": {
                        "name": full,
                        "version": "1.0.0",
                        "scope": ["org", "environment"],
                        "properties": {
                            "label": {"type": {"kind": "text", "maxBytes": 64}},
                        },
                    },
                },
            },
        }),
    )
}

fn item_write_rule(property: &str, ty: &Value, param_index: usize) -> Value {
    json!({
        "binding": "item",
        "objectType": "demo.Item",
        "property": property,
        "rule": {
            "ruleId": format!("demo.create_item.write.item.{property}"),
            "ruleVersion": "3",
            "params": {
                "amount": {"kind": "int", "lo": -1000, "hi": 1000},
                "note": {"kind": "text", "maxBytes": 64},
            },
            "output": ty,
            "slice": [],
            "program": {
                "params": [
                    {"name": "amount", "ty": {"kind": "int", "lo": -1000, "hi": 1000}},
                    {"name": "note", "ty": {"kind": "text", "maxBytes": 64}},
                ],
                "body": {
                    "lets": [{
                        "id": 0,
                        "ty": ty,
                        "op": {"kind": "param", "param": param_index},
                    }],
                    "result": 0,
                },
            },
        },
    })
}

fn create_item_action(scope: (&str, &str)) -> Value {
    let amount_ty = json!({"kind": "int", "lo": -1000, "hi": 1000});
    let note_ty = json!({"kind": "text", "maxBytes": 64});
    artifact(
        scope,
        "demo.create_item.action",
        "action",
        "create_item",
        "1.0.0",
        &json!({
            "access": {"artifactId": "demo.desk.policy", "version": "1.0.0"},
            "actionId": "demo.create_item",
            "idempotent": true,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["item"],
                        "properties": {"item": {"type": "string"}},
                    },
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["amount", "note"],
                        "properties": {
                            "amount": {"type": "integer"},
                            "note": {"type": "string"},
                        },
                    },
                },
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [{"change": "created", "entityKind": "demo.Item"}],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "demo.desk",
                        "contract": {
                            "actionId": "demo.create_item",
                            "actionVersion": "2",
                            "bindings": [{"mode": "produce", "name": "item", "objectType": "demo.Item"}],
                        },
                        "inputSchema": {
                            "amount": amount_ty,
                            "note": note_ty,
                        },
                        "scope": ["org", "environment"],
                        "writes": [
                            item_write_rule("amount", &amount_ty, 0),
                            item_write_rule("note", &note_ty, 1),
                        ],
                    },
                },
            },
        }),
    )
}

fn create_note_action(scope: (&str, &str), entity_name: &str) -> Value {
    let full = format!("demo.{entity_name}");
    let action_name = format!("create_{}", entity_name.to_ascii_lowercase());
    let action_id = format!("demo.{action_name}");
    artifact(
        scope,
        &format!("{action_id}.action"),
        "action",
        &action_name,
        "1.0.0",
        &json!({
            "access": {"artifactId": "demo.desk.policy", "version": "1.0.0"},
            "actionId": action_id,
            "idempotent": true,
            "ledgered": true,
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["ids", "input"],
                "properties": {
                    "ids": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["entry"],
                        "properties": {"entry": {"type": "string"}},
                    },
                    "input": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["label"],
                        "properties": {"label": {"type": "string"}},
                    },
                },
            },
            "outputSchema": {"type": "object", "additionalProperties": false, "properties": {}},
            "writes": [{"change": "created", "entityKind": full}],
            "extensions": {
                "norn.v2/1.0.0": {
                    "action": {
                        "access": "demo.desk",
                        "contract": {
                            "actionId": action_id,
                            "actionVersion": "2",
                            "bindings": [{"mode": "produce", "name": "entry", "objectType": full}],
                        },
                        "inputSchema": {
                            "label": {"kind": "text", "maxBytes": 64},
                        },
                        "scope": ["org", "environment"],
                        "writes": [{
                            "binding": "entry",
                            "objectType": full,
                            "property": "label",
                            "rule": {
                                "ruleId": format!("{action_id}.write.entry.label"),
                                "ruleVersion": "3",
                                "params": {"label": {"kind": "text", "maxBytes": 64}},
                                "output": {"kind": "text", "maxBytes": 64},
                                "slice": [],
                                "program": {
                                    "params": [{"name": "label", "ty": {"kind": "text", "maxBytes": 64}}],
                                    "body": {
                                        "lets": [{
                                            "id": 0,
                                            "ty": {"kind": "text", "maxBytes": 64},
                                            "op": {"kind": "param", "param": 0},
                                        }],
                                        "result": 0,
                                    },
                                },
                            },
                        }],
                    },
                },
            },
        }),
    )
}

fn desk_policy(
    scope: (&str, &str),
    version: &str,
    extra_entities: &[&str],
    reveal_roles: &[&str],
) -> Value {
    let mut rules = vec![
        json!({
            "ruleId": "create_item",
            "actions": ["demo.create_item"],
            "resourceType": "demo.Item",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": ["owner", "auditor"]}}],
        }),
        json!({
            "ruleId": "read_item",
            "actions": ["norn.read"],
            "resourceType": "demo.Item",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": ["owner", "auditor"]}}],
        }),
    ];
    for name in extra_entities {
        let full = format!("demo.{name}");
        let action_id = format!("demo.create_{}", name.to_ascii_lowercase());
        rules.push(json!({
            "ruleId": format!("create_{}", name.to_ascii_lowercase()),
            "actions": [action_id],
            "resourceType": full,
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": ["owner", "auditor"]}}],
        }));
        rules.push(json!({
            "ruleId": format!("read_{name}"),
            "actions": ["norn.read"],
            "resourceType": full,
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"role": {"anyOf": ["owner", "auditor"]}}],
        }));
    }
    if !reveal_roles.is_empty() {
        rules.push(json!({
            "ruleId": "reveal_secret",
            "actions": ["norn.reveal"],
            "resourceType": "norn.Marking",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [
                {"role": {"anyOf": reveal_roles}},
                {"marking": {"anyOf": [SECRET_MARKING]}},
            ],
        }));
    }
    let mut reveal_map = serde_json::Map::new();
    for role in reveal_roles {
        reveal_map.insert((*role).to_owned(), json!([SECRET_MARKING]));
    }
    artifact(
        scope,
        "demo.desk.policy",
        "policy",
        "desk",
        version,
        &json!({
            "accessVersion": "0.1",
            "policyId": "demo.desk",
            "rules": rules,
            "extensions": {
                "norn.v2/1.0.0": {
                    "declared": true,
                    "domain": {
                        "access": "demo.desk",
                        "namespace": "demo",
                        "scope": ["org", "environment"],
                        "version": version,
                    },
                    "access": {
                        "policyId": "demo.desk",
                        "roles": ["owner", "auditor"],
                        "reveal": reveal_map,
                        "version": version,
                    },
                },
            },
        }),
    )
}

fn base_pack(scope: (&str, &str), reveal_roles: &[&str]) -> Vec<Value> {
    vec![
        markings_entity(scope),
        item_entity(scope, "1.0.0", false),
        create_item_action(scope),
        desk_policy(scope, "1.0.0", &[], reveal_roles),
    ]
}

fn create_item(
    cell: &Cell,
    org: &str,
    id: &str,
    amount: i64,
    note: &str,
    key: &str,
) -> Result<(), Refusal> {
    let owner = owner_actor();
    let body = json!({
        "ids": {"item": id},
        "input": {"amount": amount, "note": note},
        "idempotencyKey": key,
    })
    .to_string();
    cell.call_action(
        &action_query(org, ENV_DEV),
        Some(&owner),
        "demo.create_item",
        &body,
    )
    .map(drop)
}

fn create_extra(
    cell: &Cell,
    org: &str,
    entity_name: &str,
    id: &str,
    label: &str,
    key: &str,
) -> Result<(), Refusal> {
    let owner = owner_actor();
    let action_id = format!("demo.create_{}", entity_name.to_ascii_lowercase());
    let body = json!({
        "ids": {"entry": id},
        "input": {"label": label},
        "idempotencyKey": key,
    })
    .to_string();
    cell.call_action(&action_query(org, ENV_DEV), Some(&owner), &action_id, &body)
        .map(drop)
}

fn apply_change(cell: &Cell, org: &str, artifacts: &[Value]) -> Test<u64> {
    let owner = owner_actor();
    let scope = query_of(org, ENV_DEV);
    let version = said(cell.active_definitions_version())?.ok_or("no definitions version")?;
    let body = json!({"artifacts": artifacts, "expectedVersion": version}).to_string();
    let applied = said(cell.apply_definitions(&scope, Some(&owner), &body))?;
    Ok(applied.definitions_version)
}

fn verify_promoted_main_durability(
    main_path: &Path,
    entity_name: &str,
    expected_version: u64,
    main_commit: u64,
) -> Test {
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();
    let reopened_main = open_durable(main_path, scope_of(ORG_DEMO, ENV_DEV), &[])?;
    assert_eq!(
        said(reopened_main.active_definitions_version())?,
        Some(expected_version)
    );
    let reopened_notes = said(reopened_main.query_objects(
        &scope,
        Some(&owner),
        &format!("demo.{entity_name}"),
        &ObjectQueryParams::default(),
    ))?;
    let note_ids: Vec<&str> = reopened_notes
        .records
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(note_ids, vec!["main-entry-1"]);
    drop(reopened_main);

    let main_engine = NativeEngine::open(main_path, norn_cell::StoreOptions::default())?;
    let main_defs = norn_cell::HostStore::read_active_definitions(&main_engine)?
        .ok_or("missing main definitions on disk")?;
    let main_artifacts = norn_api::kernel_set::retained_artifacts(&main_defs.canonical_set)?;
    let main_model =
        norn_api::kernel_set::serving_model_installed(&main_artifacts, &main_defs.model_hash)?;
    let raw_main =
        norn_cell::HostStore::from_engine_for_install(main_engine, main_model, &main_defs)?;
    let main_export = raw_main
        .export_record(main_commit)?
        .ok_or("missing promoted definition install export record")?;
    verify_main_export_record(&main_export)?;
    Ok(())
}

fn assert_dry_run_leaves_cells_unchanged(
    main: &Cell,
    fork: &Cell,
    entity_name: &str,
    main_version: u64,
    fork_version: u64,
) -> Test<norn_api::fork_promotion::ForkPromotionPlan> {
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();
    let plan_req = ForkPromotionRequest {
        expected_version: Some(main_version),
        expected_fork_version: Some(fork_version),
        ..ForkPromotionRequest::default()
    };
    let dry = said(main.plan_fork_promotion(fork, &scope, Some(&owner), &plan_req))?;
    assert_eq!(dry.fork_world, "sandbox");
    assert_eq!(dry.fork_definitions_version, fork_version);
    assert!(!dry.plan.unchanged);
    assert_eq!(dry.plan.base_version, main_version);
    assert_eq!(dry.plan.next_version, main_version.saturating_add(1));
    assert!(
        dry.plan
            .new_object_types
            .contains(&format!("demo.{entity_name}"))
    );
    assert_eq!(said(main.active_definitions_version())?, Some(main_version));
    assert_eq!(said(fork.fork_state())?, Some(ForkState::Open));
    assert_eq!(said(fork.promoting_head())?, None);
    said(create_extra(
        fork,
        ORG_DEMO,
        entity_name,
        "fork-entry-2",
        "still-open",
        "k-fork-3",
    ))?;
    Ok(dry)
}

fn assert_promoted_main_isolation(
    main: &Cell,
    entity_name: &str,
    promoted: &norn_api::fork_promotion::ForkPromotionApplied,
) -> Test {
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();
    let export = main
        .host()
        .active_definitions()
        .map_err(|r| r.explanation)?
        .ok_or("no active definitions")?;
    assert_eq!(export.version, promoted.applied.definitions_version);

    let main_items = said(main.query_objects(
        &scope,
        Some(&owner),
        "demo.Item",
        &ObjectQueryParams::default(),
    ))?;
    let item_ids: Vec<&str> = main_items
        .records
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(item_ids, vec!["main-1"]);

    let main_notes = said(main.query_objects(
        &scope,
        Some(&owner),
        &format!("demo.{entity_name}"),
        &ObjectQueryParams::default(),
    ))?;
    let note_ids: Vec<&str> = main_notes
        .records
        .iter()
        .map(|row| row.id.as_str())
        .collect();
    assert_eq!(note_ids, Vec::<&str>::new());

    said(create_extra(
        main,
        ORG_DEMO,
        entity_name,
        "main-entry-1",
        "live-after-promote",
        "k-main-2",
    ))?;
    Ok(())
}

fn check_isolation_and_dry_run(entity_name: &str, main_amount: i64, fork_amount: i64) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let main = open_durable(
        &main_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner"]),
    )?;
    said(create_item(
        &main,
        ORG_DEMO,
        "main-1",
        main_amount,
        "live",
        "k-main-1",
    ))?;
    let main_version = said(main.active_definitions_version())?.ok_or("missing main version")?;

    let fork = said(main.fork_to_file("sandbox", &fork_path))?;
    said(create_item(
        &fork,
        ORG_DEMO,
        "fork-only-1",
        fork_amount,
        "draft",
        "k-fork-1",
    ))?;

    let upgrade = vec![
        extra_entity((ORG_DEMO, ENV_DEV), entity_name),
        create_note_action((ORG_DEMO, ENV_DEV), entity_name),
        desk_policy((ORG_DEMO, ENV_DEV), "1.0.1", &[entity_name], &["owner"]),
    ];
    let fork_version = apply_change(&fork, ORG_DEMO, &upgrade)?;
    said(create_extra(
        &fork,
        ORG_DEMO,
        entity_name,
        "fork-entry-1",
        "test-row",
        "k-fork-2",
    ))?;

    let dry = assert_dry_run_leaves_cells_unchanged(
        &main,
        &fork,
        entity_name,
        main_version,
        fork_version,
    )?;

    let promote_req = ForkPromotionRequest {
        expected_version: Some(main_version),
        expected_fork_version: Some(fork_version),
        expected_fork_receipt_sha256: Some(dry.fork_receipt_sha256),
        ..ForkPromotionRequest::default()
    };
    let promoted = said(main.promote_fork_definitions(&fork, &scope, Some(&owner), &promote_req))?;
    assert_eq!(promoted.fork_world, "sandbox");
    assert_eq!(promoted.fork_state, ForkState::Promoted);
    assert_eq!(promoted.applied.outcome, ApplyOutcome::Installed);
    assert_eq!(
        promoted.applied.definitions_version,
        main_version.saturating_add(1)
    );
    assert_eq!(promoted.applied.receipt_sha256, dry.plan.receipt_sha256);
    assert!(promoted.applied.plan.checked_objects.is_some());

    assert_promoted_main_isolation(&main, entity_name, &promoted)?;
    drop(main);

    verify_promoted_main_durability(
        &main_path,
        entity_name,
        promoted.applied.definitions_version,
        promoted.applied.commit_seq,
    )?;

    assert_eq!(said(fork.fork_state())?, Some(ForkState::Promoted));
    assert_eq!(said(fork.promoting_head())?, None);
    drop(fork);
    assert!(
        Cell::open_file(
            &fork_path,
            scope_of(ORG_DEMO, ENV_DEV),
            DEFAULT_LOCAL_CLOCK_MS,
            &LocalCellPacks::default(),
        )
        .is_err()
    );
    Ok(())
}

fn check_stale_main_refusal(concurrent_entity: &str) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let main = open_durable(
        &main_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner"]),
    )?;
    let stale_version = said(main.active_definitions_version())?.ok_or("missing version")?;
    let fork = said(main.fork_to_file("stale-check", &fork_path))?;
    let fork_upgrade = vec![
        extra_entity((ORG_DEMO, ENV_DEV), "Draft"),
        create_note_action((ORG_DEMO, ENV_DEV), "Draft"),
        desk_policy((ORG_DEMO, ENV_DEV), "1.0.1", &["Draft"], &["owner"]),
    ];
    let _ = apply_change(&fork, ORG_DEMO, &fork_upgrade)?;

    let main_new_version = apply_change(
        &main,
        ORG_DEMO,
        &[extra_entity((ORG_DEMO, ENV_DEV), concurrent_entity)],
    )?;
    assert_eq!(main_new_version, stale_version.saturating_add(1));

    let stale_req = ForkPromotionRequest {
        expected_version: Some(stale_version),
        ..ForkPromotionRequest::default()
    };
    let refused = main
        .promote_fork_definitions(&fork, &scope, Some(&owner), &stale_req)
        .err()
        .ok_or("stale promotion unexpectedly succeeded")?;
    assert_eq!(refused.status, 409);
    assert_eq!(refused.code, "defs.stale");
    assert_eq!(said(fork.fork_state())?, Some(ForkState::Open));
    assert_eq!(said(fork.promoting_head())?, None);
    said(create_item(
        &fork,
        ORG_DEMO,
        "still-writable",
        5,
        "ok",
        "k-stale",
    ))?;

    let fresh_req = ForkPromotionRequest {
        expected_version: Some(main_new_version),
        ..ForkPromotionRequest::default()
    };
    let promoted = said(main.promote_fork_definitions(&fork, &scope, Some(&owner), &fresh_req))?;
    assert_eq!(promoted.fork_state, ForkState::Promoted);
    assert_eq!(
        promoted.applied.definitions_version,
        main_new_version.saturating_add(1)
    );
    Ok(())
}

fn check_incompatible_live_data(bad_amount: i64, good_amount: i64) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let main = open_durable(
        &main_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner"]),
    )?;
    let main_version = said(main.active_definitions_version())?.ok_or("missing version")?;
    let fork = said(main.fork_to_file("law-test", &fork_path))?;

    said(create_item(
        &main, ORG_DEMO, "bad-live", bad_amount, "negative", "k-bad",
    ))?;
    said(create_item(
        &fork,
        ORG_DEMO,
        "good-fork",
        good_amount,
        "positive",
        "k-good",
    ))?;
    let _ = apply_change(
        &fork,
        ORG_DEMO,
        &[item_entity((ORG_DEMO, ENV_DEV), "1.0.1", true)],
    )?;

    let req = ForkPromotionRequest {
        expected_version: Some(main_version),
        ..ForkPromotionRequest::default()
    };
    let plan_refusal = main
        .plan_fork_promotion(&fork, &scope, Some(&owner), &req)
        .err()
        .ok_or("plan unexpectedly accepted violating live data")?;
    assert_eq!(plan_refusal.status, 409);
    assert_eq!(plan_refusal.code, "defs.live_data_refused");

    let promote_refusal = main
        .promote_fork_definitions(&fork, &scope, Some(&owner), &req)
        .err()
        .ok_or("promote unexpectedly accepted violating live data")?;
    assert_eq!(promote_refusal.status, 409);
    assert_eq!(promote_refusal.code, "defs.live_data_refused");
    assert_eq!(said(main.active_definitions_version())?, Some(main_version));
    assert_eq!(said(fork.fork_state())?, Some(ForkState::Open));
    assert_eq!(said(fork.promoting_head())?, None);
    said(create_item(
        &fork,
        ORG_DEMO,
        "after-refusal",
        good_amount,
        "ok",
        "k-after",
    ))?;
    Ok(())
}

fn check_authz_and_reveal_widening(extra_entity_name: &str) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let wrong_scope = query_of(ORG_PEER, ENV_DEV);
    let owner = owner_actor();
    let member = member_actor();

    let main = open_durable(
        &main_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner", "auditor"]),
    )?;
    let initial_version = said(main.active_definitions_version())?.ok_or("missing version")?;
    let fork = said(main.fork_to_file("reveal-check", &fork_path))?;
    let fork_upgrade = vec![
        extra_entity((ORG_DEMO, ENV_DEV), extra_entity_name),
        create_note_action((ORG_DEMO, ENV_DEV), extra_entity_name),
        desk_policy(
            (ORG_DEMO, ENV_DEV),
            "1.0.1",
            &[extra_entity_name],
            &["owner", "auditor"],
        ),
    ];
    let _ = apply_change(&fork, ORG_DEMO, &fork_upgrade)?;

    let req = ForkPromotionRequest {
        expected_version: Some(initial_version),
        ..ForkPromotionRequest::default()
    };
    for (actor, query) in [
        (Some(&member), &scope),
        (None, &scope),
        (Some(&owner), &wrong_scope),
    ] {
        let plan_err = main
            .plan_fork_promotion(&fork, query, actor, &req)
            .err()
            .ok_or("unauthorized plan succeeded")?;
        assert_eq!(plan_err.status, 403);
        let promote_err = main
            .promote_fork_definitions(&fork, query, actor, &req)
            .err()
            .ok_or("unauthorized promote succeeded")?;
        assert_eq!(promote_err.status, 403);
    }
    assert_eq!(said(fork.fork_state())?, Some(ForkState::Open));
    assert_eq!(said(fork.promoting_head())?, None);

    let narrowed_version = apply_change(
        &main,
        ORG_DEMO,
        &[desk_policy((ORG_DEMO, ENV_DEV), "1.0.2", &[], &["owner"])],
    )?;
    let widen_req = ForkPromotionRequest {
        expected_version: Some(narrowed_version),
        ..ForkPromotionRequest::default()
    };
    let plan_err = main
        .plan_fork_promotion(&fork, &scope, Some(&owner), &widen_req)
        .err()
        .ok_or("reveal-widening plan succeeded")?;
    assert_eq!(plan_err.status, 409);
    assert_eq!(plan_err.code, "defs.migration_refused");
    assert!(plan_err.explanation.contains("widens reveal roles"));

    let promote_err = main
        .promote_fork_definitions(&fork, &scope, Some(&owner), &widen_req)
        .err()
        .ok_or("reveal-widening promote succeeded")?;
    assert_eq!(promote_err.status, 409);
    assert_eq!(promote_err.code, "defs.migration_refused");
    assert!(promote_err.explanation.contains("widens reveal roles"));
    assert_eq!(
        said(main.active_definitions_version())?,
        Some(narrowed_version)
    );
    assert_eq!(said(fork.fork_state())?, Some(ForkState::Open));
    assert_eq!(said(fork.promoting_head())?, None);
    said(create_item(
        &fork,
        ORG_DEMO,
        "unfrozen",
        7,
        "ok",
        "k-unfrozen",
    ))?;
    Ok(())
}

fn check_double_promotion_and_post_writes(world: &str) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let main = open_durable(
        &main_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner"]),
    )?;
    let main_version = said(main.active_definitions_version())?.ok_or("missing version")?;
    let fork = said(main.fork_to_file(world, &fork_path))?;
    let _ = apply_change(
        &fork,
        ORG_DEMO,
        &[extra_entity((ORG_DEMO, ENV_DEV), "Ledger")],
    )?;

    let req = ForkPromotionRequest {
        expected_version: Some(main_version),
        ..ForkPromotionRequest::default()
    };
    let promoted = said(main.promote_fork_definitions(&fork, &scope, Some(&owner), &req))?;
    assert_eq!(promoted.fork_state, ForkState::Promoted);

    let second_req = ForkPromotionRequest {
        expected_version: Some(promoted.applied.definitions_version),
        ..ForkPromotionRequest::default()
    };
    let double_promote = main
        .promote_fork_definitions(&fork, &scope, Some(&owner), &second_req)
        .err()
        .ok_or("double promotion succeeded")?;
    assert_eq!(double_promote.status, 409);
    assert_eq!(double_promote.code, "core.world.fork_closed");

    let post_plan = main
        .plan_fork_promotion(&fork, &scope, Some(&owner), &second_req)
        .err()
        .ok_or("plan on promoted fork succeeded")?;
    assert_eq!(post_plan.status, 409);
    assert_eq!(post_plan.code, "core.world.fork_closed");

    let post_reconcile = main
        .reconcile_fork_promotion(&fork, &scope, Some(&owner))
        .err()
        .ok_or("reconcile on promoted fork succeeded")?;
    assert_eq!(post_reconcile.status, 409);
    assert_eq!(post_reconcile.code, "core.world.fork_closed");

    assert!(create_item(&fork, ORG_DEMO, "post-write", 1, "no", "k-post").is_err());
    let apply_body = json!({
        "artifacts": [extra_entity((ORG_DEMO, ENV_DEV), "Blocked")],
        "expectedVersion": promoted.fork_definitions_version,
    })
    .to_string();
    assert!(
        fork.apply_definitions(&scope, Some(&owner), &apply_body)
            .is_err()
    );
    assert!(fork.discard_fork().is_err());
    assert!(fork.expire_fork().is_err());
    assert!(fork.fork("nested").is_err());
    Ok(())
}

fn assert_cross_boundary_and_pin_refusals(
    dir: &Path,
    main: &Cell,
    fork: &Cell,
    main_version: u64,
    fork_version: u64,
) -> Test {
    let second_fork_path = dir.join("fork2.sqlite");
    let twin_path = dir.join("twin.sqlite");
    let twin_fork_path = dir.join("twin_fork.sqlite");
    let other_path = dir.join("other.sqlite");
    let other_fork_path = dir.join("other_fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let fork_b = said(main.fork_to_file("sibling", &second_fork_path))?;
    let _ = apply_change(
        &fork_b,
        ORG_DEMO,
        &[extra_entity((ORG_DEMO, ENV_DEV), "Side")],
    )?;

    let twin_main = open_durable(
        &twin_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner"]),
    )?;
    let twin_fork = said(twin_main.fork_to_file("twin", &twin_fork_path))?;

    let other_main = open_durable(
        &other_path,
        scope_of(ORG_PEER, ENV_DEV),
        &base_pack((ORG_PEER, ENV_DEV), &["owner"]),
    )?;
    let other_fork = said(other_main.fork_to_file("other", &other_fork_path))?;

    let req = ForkPromotionRequest {
        expected_version: Some(main_version),
        ..ForkPromotionRequest::default()
    };

    let cross_tenant = main
        .promote_fork_definitions(&other_fork, &scope, Some(&owner), &req)
        .err()
        .ok_or("cross-tenant promotion succeeded")?;
    assert_eq!(cross_tenant.status, 403);

    let cross_cell = main
        .promote_fork_definitions(&twin_fork, &scope, Some(&owner), &req)
        .err()
        .ok_or("cross-cell promotion succeeded")?;
    assert_eq!(cross_cell.status, 409);
    assert_eq!(cross_cell.code, "core.world.merge_refused");

    let self_promote = main
        .promote_fork_definitions(main, &scope, Some(&owner), &req)
        .err()
        .ok_or("self promotion succeeded")?;
    assert_eq!(self_promote.status, 422);
    assert_eq!(self_promote.code, "core.world.simulation_forbidden");

    let fork_target = fork_b
        .promote_fork_definitions(fork, &scope, Some(&owner), &req)
        .err()
        .ok_or("fork-target promotion succeeded")?;
    assert_eq!(fork_target.status, 422);
    assert_eq!(fork_target.code, "core.world.simulation_forbidden");

    let bad_version_pin = main
        .promote_fork_definitions(
            fork,
            &scope,
            Some(&owner),
            &ForkPromotionRequest {
                expected_version: Some(main_version),
                expected_fork_version: Some(fork_version.saturating_add(9)),
                ..ForkPromotionRequest::default()
            },
        )
        .err()
        .ok_or("wrong fork version pin succeeded")?;
    assert_eq!(bad_version_pin.status, 409);
    assert_eq!(bad_version_pin.code, "defs.stale");

    let bad_digest_pin = main
        .promote_fork_definitions(
            fork,
            &scope,
            Some(&owner),
            &ForkPromotionRequest {
                expected_version: Some(main_version),
                expected_fork_receipt_sha256: Some("0".repeat(64)),
                ..ForkPromotionRequest::default()
            },
        )
        .err()
        .ok_or("wrong fork digest pin succeeded")?;
    assert_eq!(bad_digest_pin.status, 409);
    assert_eq!(bad_digest_pin.code, "defs.stale");
    Ok(())
}

fn freeze_fork_in_committing_stage(
    fork_path: &Path,
    checking_head: &ForkPromotionHead,
    next_version: u64,
    next_receipt: &str,
) -> Test {
    let reopened_defs = norn_cell::HostStore::read_active_definitions(&NativeEngine::open(
        fork_path,
        norn_cell::StoreOptions::default(),
    )?)?
    .ok_or("missing fork active on disk")?;
    let artifacts = norn_api::kernel_set::retained_artifacts(&reopened_defs.canonical_set)?;
    let model =
        norn_api::kernel_set::serving_model_installed(&artifacts, &reopened_defs.model_hash)?;
    let engine = NativeEngine::open(fork_path, norn_cell::StoreOptions::default())?;
    let mut raw_fork =
        norn_cell::HostStore::from_engine_for_install(engine, model, &reopened_defs)?;
    raw_fork.begin_fork_promotion(checking_head)?;
    let _committing =
        raw_fork.mark_fork_promotion_committing(checking_head, next_version, next_receipt)?;
    Ok(())
}

fn assert_reconcile_outcome(
    main: &Cell,
    fork_path: &Path,
    req: &ForkPromotionRequest,
    planned: &norn_api::fork_promotion::ForkPromotionPlan,
    crash_after_main_commit: bool,
) -> Test {
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();
    let member = member_actor();
    let stuck_fork = open_durable(fork_path, scope_of(ORG_DEMO, ENV_DEV), &[])?;
    assert!(said(stuck_fork.promoting_head())?.is_some());
    assert!(create_item(&stuck_fork, ORG_DEMO, "stuck-write", 2, "no", "k-stuck").is_err());
    assert!(stuck_fork.discard_fork().is_err());
    let blocked_promote = main
        .promote_fork_definitions(&stuck_fork, &scope, Some(&owner), req)
        .err()
        .ok_or("promote on stuck fork succeeded")?;
    assert_eq!(blocked_promote.status, 409);
    assert_eq!(blocked_promote.code, "core.world.fork_closed");

    let unauth_reconcile = main
        .reconcile_fork_promotion(&stuck_fork, &scope, Some(&member))
        .err()
        .ok_or("unauthorized reconcile succeeded")?;
    assert_eq!(unauth_reconcile.status, 403);
    assert!(said(stuck_fork.promoting_head())?.is_some());

    let reconciled = said(main.reconcile_fork_promotion(&stuck_fork, &scope, Some(&owner)))?;
    if crash_after_main_commit {
        assert_eq!(
            reconciled,
            ForkPromotionReconciliation::Completed {
                fork_world: "recover".to_owned(),
                fork_state: ForkState::Promoted,
                main_version: planned.plan.next_version,
                receipt_sha256: planned.plan.receipt_sha256.clone(),
            }
        );
        assert_eq!(said(stuck_fork.fork_state())?, Some(ForkState::Promoted));
        assert_eq!(said(stuck_fork.promoting_head())?, None);
        assert!(create_item(&stuck_fork, ORG_DEMO, "after-complete", 3, "no", "k-done").is_err());
        drop(stuck_fork);
        assert!(
            Cell::open_file(
                fork_path,
                scope_of(ORG_DEMO, ENV_DEV),
                DEFAULT_LOCAL_CLOCK_MS,
                &LocalCellPacks::default(),
            )
            .is_err()
        );
    } else {
        assert_eq!(
            reconciled,
            ForkPromotionReconciliation::Aborted {
                fork_world: "recover".to_owned(),
                fork_state: ForkState::Open,
            }
        );
        assert_eq!(said(stuck_fork.fork_state())?, Some(ForkState::Open));
        assert_eq!(said(stuck_fork.promoting_head())?, None);
        said(create_item(
            &stuck_fork,
            ORG_DEMO,
            "after-abort",
            3,
            "ok",
            "k-abort",
        ))?;
        let promoted = said(main.promote_fork_definitions(&stuck_fork, &scope, Some(&owner), req))?;
        assert_eq!(promoted.fork_state, ForkState::Promoted);
    }
    Ok(())
}

fn check_boundaries_and_crash_recovery(crash_after_main_commit: bool) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let main = open_durable(
        &main_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner"]),
    )?;
    let main_version = said(main.active_definitions_version())?.ok_or("missing version")?;
    let fork = said(main.fork_to_file("recover", &fork_path))?;
    let fork_upgrade = vec![extra_entity((ORG_DEMO, ENV_DEV), "Memo")];
    let fork_version = apply_change(&fork, ORG_DEMO, &fork_upgrade)?;

    assert_cross_boundary_and_pin_refusals(dir.path(), &main, &fork, main_version, fork_version)?;

    let req = ForkPromotionRequest {
        expected_version: Some(main_version),
        ..ForkPromotionRequest::default()
    };
    let planned = said(main.plan_fork_promotion(&fork, &scope, Some(&owner), &req))?;
    let main_active = said(main.host().active_definitions())?.ok_or("missing main active")?;
    let fork_active = said(fork.host().active_definitions())?.ok_or("missing fork active")?;
    let checking_head = ForkPromotionHead {
        main_version: main_active.version,
        main_receipt_sha256: main_active.receipt_sha256,
        fork_version: fork_active.version,
        fork_receipt_sha256: fork_active.receipt_sha256,
        stage: ForkPromotionStage::Checking,
    };
    drop(fork);

    freeze_fork_in_committing_stage(
        &fork_path,
        &checking_head,
        planned.plan.next_version,
        &planned.plan.receipt_sha256,
    )?;

    if crash_after_main_commit {
        let applied = apply_change(&main, ORG_DEMO, &fork_upgrade)?;
        assert_eq!(applied, planned.plan.next_version);
        let export_engine = NativeEngine::open(&main_path, norn_cell::StoreOptions::default())?;
        let active = norn_cell::HostStore::read_active_definitions(&export_engine)?
            .ok_or("missing active on main")?;
        let artifacts = norn_api::kernel_set::retained_artifacts(&active.canonical_set)?;
        let model = norn_api::kernel_set::serving_model_installed(&artifacts, &active.model_hash)?;
        let raw_main =
            norn_cell::HostStore::from_engine_for_install(export_engine, model, &active)?;
        let record = raw_main
            .export_record(active.commit_seq)?
            .ok_or("missing main export record")?;
        verify_main_export_record(&record)?;
    }

    assert_reconcile_outcome(&main, &fork_path, &req, &planned, crash_after_main_commit)
}

#[hegel::test(crate::hegel_cases(4))]
fn fork_promotion_isolates_fork_data_and_plans_without_mutating(tc: hegel::TestCase) {
    let entity_name = tc.draw(gs::sampled_from(vec!["Note", "Memo", "Brief"]));
    let main_amount = tc.draw(crate::ints(1_i64, 500));
    let fork_amount = tc.draw(crate::ints(501_i64, 999));
    let outcome = check_isolation_and_dry_run(entity_name, main_amount, fork_amount);
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[test]
fn stale_main_version_refuses_promotion_and_unfreezes_fork() -> Test {
    norn_testkit::finite::check_oracle(["Alpha", "Beta"], check_stale_main_refusal)
}

#[hegel::test(crate::hegel_cases(4))]
fn incompatible_main_live_data_refuses_promotion_and_unfreezes_fork(tc: hegel::TestCase) {
    let bad_amount = tc.draw(crate::ints(-500_i64, -1));
    let good_amount = tc.draw(crate::ints(0_i64, 500));
    let outcome = check_incompatible_live_data(bad_amount, good_amount);
    assert!(outcome.is_ok(), "{outcome:?}");
}

#[test]
fn unauthorized_actor_and_reveal_role_widening_refuse_and_unfreeze_fork() -> Test {
    norn_testkit::finite::check_oracle(["Journal", "Ticket"], check_authz_and_reveal_widening)
}

#[test]
fn promoted_fork_refuses_double_promotion_and_all_writes() -> Test {
    norn_testkit::finite::check_oracle(
        ["sandbox", "staging"],
        check_double_promotion_and_post_writes,
    )
}

fn desk_policy_multi_conjunct_reveal(
    scope: (&str, &str),
    version: &str,
    extra_role: &str,
) -> Value {
    let mut policy = desk_policy(scope, version, &[], &["owner"]);
    let rules = policy
        .pointer_mut("/payload/rules")
        .and_then(Value::as_array_mut);
    if let Some(rules) = rules {
        rules.push(json!({
            "ruleId": "reveal_multi_conjunct",
            "actions": ["norn.reveal"],
            "resourceType": "norn.Marking",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [
                {"role": {"anyOf": [extra_role]}},
                {"role": {"anyOf": ["member"]}},
                {"marking": {"anyOf": [SECRET_MARKING]}},
            ],
        }));
    }
    policy
}

fn check_multi_conjunct_reveal_widening(extra_role: &str) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let initial_pack = vec![
        markings_entity((ORG_DEMO, ENV_DEV)),
        item_entity((ORG_DEMO, ENV_DEV), "1.0.0", false),
        create_item_action((ORG_DEMO, ENV_DEV)),
        desk_policy_multi_conjunct_reveal((ORG_DEMO, ENV_DEV), "1.0.0", extra_role),
    ];
    let main = open_durable(&main_path, scope_of(ORG_DEMO, ENV_DEV), &initial_pack)?;
    let fork = said(main.fork_to_file("multi-reveal", &fork_path))?;
    let _ = apply_change(
        &fork,
        ORG_DEMO,
        &[extra_entity((ORG_DEMO, ENV_DEV), "Ledger")],
    )?;

    let narrowed_v = apply_change(
        &main,
        ORG_DEMO,
        &[desk_policy((ORG_DEMO, ENV_DEV), "1.0.1", &[], &["owner"])],
    )?;
    let req = ForkPromotionRequest {
        expected_version: Some(narrowed_v),
        ..ForkPromotionRequest::default()
    };
    let plan_err = main
        .plan_fork_promotion(&fork, &scope, Some(&owner), &req)
        .err()
        .ok_or("multi-conjunct reveal widening plan succeeded")?;
    assert_eq!(plan_err.status, 409);
    assert_eq!(plan_err.code, "defs.migration_refused");
    assert!(plan_err.explanation.contains("widens reveal roles"));

    let promote_err = main
        .promote_fork_definitions(&fork, &scope, Some(&owner), &req)
        .err()
        .ok_or("multi-conjunct reveal widening promote succeeded")?;
    assert_eq!(promote_err.status, 409);
    assert_eq!(promote_err.code, "defs.migration_refused");
    assert!(promote_err.explanation.contains("widens reveal roles"));
    assert_eq!(said(main.active_definitions_version())?, Some(narrowed_v));
    assert_eq!(said(fork.fork_state())?, Some(ForkState::Open));
    assert_eq!(said(fork.promoting_head())?, None);
    said(create_item(
        &fork,
        ORG_DEMO,
        "after-multi-refusal",
        9,
        "ok",
        "k-multi",
    ))?;
    Ok(())
}

fn check_reconcile_advanced_or_diverged(advance_after_match: bool) -> Test {
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");
    let scope = query_of(ORG_DEMO, ENV_DEV);
    let owner = owner_actor();

    let main = open_durable(
        &main_path,
        scope_of(ORG_DEMO, ENV_DEV),
        &base_pack((ORG_DEMO, ENV_DEV), &["owner"]),
    )?;
    let main_v1 = said(main.active_definitions_version())?.ok_or("missing main v1")?;
    let fork = said(main.fork_to_file("reconcile-history", &fork_path))?;
    let fork_upgrade = vec![extra_entity((ORG_DEMO, ENV_DEV), "Memo")];
    let _ = apply_change(&fork, ORG_DEMO, &fork_upgrade)?;

    let req = ForkPromotionRequest {
        expected_version: Some(main_v1),
        ..ForkPromotionRequest::default()
    };
    let planned = said(main.plan_fork_promotion(&fork, &scope, Some(&owner), &req))?;
    let main_active = said(main.host().active_definitions())?.ok_or("missing main active")?;
    let fork_active = said(fork.host().active_definitions())?.ok_or("missing fork active")?;
    let checking_head = ForkPromotionHead {
        main_version: main_active.version,
        main_receipt_sha256: main_active.receipt_sha256,
        fork_version: fork_active.version,
        fork_receipt_sha256: fork_active.receipt_sha256,
        stage: ForkPromotionStage::Checking,
    };
    drop(fork);

    freeze_fork_in_committing_stage(
        &fork_path,
        &checking_head,
        planned.plan.next_version,
        &planned.plan.receipt_sha256,
    )?;

    if advance_after_match {
        let target_v = apply_change(&main, ORG_DEMO, &fork_upgrade)?;
        assert_eq!(target_v, planned.plan.next_version);
        let later_v = apply_change(
            &main,
            ORG_DEMO,
            &[extra_entity((ORG_DEMO, ENV_DEV), "Later")],
        )?;
        assert_eq!(later_v, target_v.saturating_add(1));

        let stuck_fork = open_durable(&fork_path, scope_of(ORG_DEMO, ENV_DEV), &[])?;
        let reconciled = said(main.reconcile_fork_promotion(&stuck_fork, &scope, Some(&owner)))?;
        assert_eq!(
            reconciled,
            ForkPromotionReconciliation::Completed {
                fork_world: "reconcile-history".to_owned(),
                fork_state: ForkState::Promoted,
                main_version: target_v,
                receipt_sha256: planned.plan.receipt_sha256,
            }
        );
        assert_eq!(said(stuck_fork.fork_state())?, Some(ForkState::Promoted));
        assert_eq!(said(stuck_fork.promoting_head())?, None);
        assert!(create_item(&stuck_fork, ORG_DEMO, "blocked-v3", 1, "no", "k-v3").is_err());
    } else {
        let diverged_v2 = apply_change(
            &main,
            ORG_DEMO,
            &[extra_entity((ORG_DEMO, ENV_DEV), "Different")],
        )?;
        assert_eq!(diverged_v2, planned.plan.next_version);

        let stuck_fork = open_durable(&fork_path, scope_of(ORG_DEMO, ENV_DEV), &[])?;
        let reconciled = said(main.reconcile_fork_promotion(&stuck_fork, &scope, Some(&owner)))?;
        assert_eq!(
            reconciled,
            ForkPromotionReconciliation::Aborted {
                fork_world: "reconcile-history".to_owned(),
                fork_state: ForkState::Open,
            }
        );
        assert_eq!(said(stuck_fork.fork_state())?, Some(ForkState::Open));
        assert_eq!(said(stuck_fork.promoting_head())?, None);
        said(create_item(
            &stuck_fork,
            ORG_DEMO,
            "unfrozen-diverged",
            2,
            "ok",
            "k-div",
        ))?;
    }
    Ok(())
}

#[test]
fn cross_tenant_cross_cell_wrong_pin_and_crash_recovery_fail_closed() -> Test {
    norn_testkit::finite::check_oracle([false, true], check_boundaries_and_crash_recovery)
}

#[test]
fn crash_recovery_reconciles_advanced_main_and_diverged_target() -> Test {
    norn_testkit::finite::check_oracle([true, false], check_reconcile_advanced_or_diverged)?;
    norn_testkit::finite::check_oracle(["auditor", "guest"], check_multi_conjunct_reveal_widening)
}
