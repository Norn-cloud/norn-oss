use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::Path;

use norn_cell::engine::NativeEngine;
use norn_cell::{
    CellError, ForkPromotionHead, ForkPromotionStage, ForkState, HostStore,
    InstalledDefinitionInput, Model, StoreOptions, adopt_fork,
};
use norn_checker::{EntityArtifactSetContext, ReceiptSources, check_artifact_set_with_receipt};
use norn_ir::{ArtifactEnvelope, ObjectTypeDef, ResourceLimitProfile, RuntimeValue};
use serde_json::{Value, json};

use crate::governed::{Governed, commit_on};
use crate::hegel_support::{TestCase, assert_hegel, gs};

use super::builders::{put_row, writes_batch};

const SCOPE: &str = "org_demo/dev";
const OTHER_SCOPE: &str = "org_peer/dev";
const ITEM_TYPE: &str = "demo.Item";
const SECRET_MARKING: &str = "demo.secret";

type Run<T = ()> = Result<T, Box<dyn Error>>;

fn artifact(scope: (&str, &str), id: &str, kind: &str, name: &str, payload: &Value) -> Value {
    json!({
        "irVersion": "0.1",
        "artifactId": id,
        "kind": kind,
        "namespace": "demo",
        "name": name,
        "version": "1.0.0",
        "lifecycle": "draft",
        "scope": {"orgId": scope.0, "environmentId": scope.1},
        "dependencies": [],
        "provenance": {"source": "authoring_sdk"},
        "payload": payload,
    })
}

fn item_entity(scope: (&str, &str), marked: bool) -> Value {
    let secret = if marked {
        json!({"id": "secret", "type": {"kind": "text"}, "markings": [SECRET_MARKING]})
    } else {
        json!({"id": "secret", "type": {"kind": "text"}})
    };
    artifact(
        scope,
        "demo.Item.entity",
        "entity",
        "Item",
        &json!({
            "entityVersion": "2.0",
            "objectType": {
                "name": ITEM_TYPE,
                "properties": [
                    {"id": "label", "type": {"kind": "text"}},
                    secret,
                ],
            },
        }),
    )
}

fn markings_entity(scope: (&str, &str)) -> Value {
    artifact(
        scope,
        "demo.markings.entity",
        "entity",
        "markings",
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

fn reveal_policy_rules(scope: (&str, &str), extra_rules: Vec<Value>) -> Value {
    let mut entries = vec![json!({
        "ruleId": "read_item",
        "actions": ["norn.read"],
        "resourceType": ITEM_TYPE,
        "scope": {"dimensions": ["org", "environment"]},
        "allOf": [{"role": {"anyOf": ["owner", "auditor", "guest", "member"]}}],
    })];
    entries.extend(extra_rules);
    artifact(
        scope,
        "demo.desk.policy",
        "policy",
        "desk",
        &json!({
            "accessVersion": "0.1",
            "policyId": "demo.desk",
            "rules": entries,
        }),
    )
}

fn reveal_access_policy(scope: (&str, &str), roles: &[&str]) -> Value {
    let extra = if roles.is_empty() {
        Vec::new()
    } else {
        vec![json!({
            "ruleId": "reveal_secret",
            "actions": ["norn.reveal"],
            "resourceType": "norn.Marking",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [
                {"role": {"anyOf": roles}},
                {"marking": {"anyOf": [SECRET_MARKING]}},
            ],
        })]
    };
    reveal_policy_rules(scope, extra)
}

fn raw_install_input(docs: &[Value], installed_at: u64) -> Run<(Model, InstalledDefinitionInput)> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(Value::Array(docs.to_vec()))?;
    let canonical_bytes = RuntimeValue::from_json(Value::Array(docs.to_vec()))?.canonical_json()?;
    let mut object_types: Vec<ObjectTypeDef> = Vec::new();
    for doc in docs {
        if let Some(obj) = doc.pointer("/payload/objectType") {
            object_types.push(serde_json::from_value(obj.clone())?);
        }
    }
    let stated = norn_cell::model::StatedMarkings::of_artifacts(&artifacts)?;
    let snapshot = norn_cell::ModelDefinitionSnapshot {
        object_types,
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: None,
    };
    let model = Model::from_snapshot(&snapshot, &stated)?;
    let input = InstalledDefinitionInput {
        canonical_set: String::from_utf8(canonical_bytes)?,
        registry: Vec::new(),
        receipt_sha256: format!("raw-receipt-{installed_at}"),
        admission_receipt: None,
        readmission: None,
        diff: json!({}),
        installed_at,
        layout: None,
    };
    Ok((model, input))
}

fn model_and_input(docs: &[Value], installed_at: u64) -> Run<(Model, InstalledDefinitionInput)> {
    let artifacts: Vec<ArtifactEnvelope> = serde_json::from_value(Value::Array(docs.to_vec()))?;
    let sources = ReceiptSources::from_decoded(artifacts.clone(), Vec::new(), BTreeMap::new())
        .map_err(|err| format!("receipt sources: {err}"))?;
    let checked = check_artifact_set_with_receipt(
        &sources,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: sources.base(),
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .map_err(|err| format!("admission check: {err}"))?;
    if !checked.receipt.admitted {
        return Err(format!("fixture refused: {:?}", checked.diagnostics).into());
    }
    let (receipt_bytes, receipt_sha256) = checked
        .receipt
        .canonical_json_and_sha256()
        .map_err(|err| format!("receipt digest: {err}"))?;
    let canonical_bytes = RuntimeValue::from_json(Value::Array(docs.to_vec()))?.canonical_json()?;
    let mut object_types: Vec<ObjectTypeDef> = Vec::new();
    for doc in docs {
        if let Some(obj) = doc.pointer("/payload/objectType") {
            object_types.push(serde_json::from_value(obj.clone())?);
        }
    }
    let stated = norn_cell::model::StatedMarkings::of_artifacts(&artifacts)?;
    let snapshot = norn_cell::ModelDefinitionSnapshot {
        object_types,
        property_types: Vec::new(),
        interfaces: Vec::new(),
        binding_indexes: Vec::new(),
        law_artifacts: Vec::new(),
        setting_artifacts: Vec::new(),
        membership: None,
    };
    let model = Model::from_snapshot(&snapshot, &stated)?;
    let input = InstalledDefinitionInput {
        canonical_set: String::from_utf8(canonical_bytes)?,
        registry: Vec::new(),
        receipt_sha256,
        admission_receipt: Some(String::from_utf8(receipt_bytes)?),
        readmission: None,
        diff: json!({}),
        installed_at,
        layout: None,
    };
    Ok((model, input))
}

fn provision_file(path: &Path, scope_key: &str, docs: &[Value]) -> Run<(HostStore, Model)> {
    let (model, input) = model_and_input(docs, 1)?;
    let engine = NativeEngine::open(path, StoreOptions::default())?;
    let store = HostStore::provision_definitions(engine, model.clone(), &input, scope_key)?;
    Ok((store, model))
}

fn as_cell(store: HostStore, scope_key: &str) -> Run<Governed> {
    Ok(Governed::new(store, scope_key.to_owned(), |command| {
        command.payload.clone()
    })?)
}

fn create_file_fork(
    main: &Governed,
    model: &Model,
    world: &str,
    dest: &Path,
    scope_key: &str,
) -> Run<Governed> {
    let head = main.owner().verified_head()?;
    let pin = main.owner().fork_pin_for(world, &head)?;
    main.owner().backup_to_file(dest)?;
    let engine = NativeEngine::open(dest, StoreOptions::default())?;
    adopt_fork(&engine, &pin)?;
    drop(engine);
    let store = HostStore::open(dest, model.clone(), StoreOptions::default())?;
    as_cell(store, scope_key)
}

fn put_item(cell: &mut Governed, key: &str, label: &str, time: u64) -> Result<(), CellError> {
    let values = BTreeMap::from([
        ("label".to_owned(), RuntimeValue::from(label)),
        ("secret".to_owned(), RuntimeValue::from("hidden")),
    ]);
    let batch = writes_batch(SCOPE, time, vec![put_row(ITEM_TYPE, key, values)]);
    commit_on(cell, &batch)
}

fn assert_lineage_boundaries(
    dir: &Path,
    world: &str,
    base_docs: &[Value],
    main: &Governed,
    fork: &Governed,
) -> Run {
    let twin_path = dir.join("twin.sqlite");
    let twin_fork_path = dir.join("twin_fork.sqlite");
    let other_path = dir.join("other.sqlite");
    let other_fork_path = dir.join("other_fork.sqlite");

    let (twin_store, twin_model) = provision_file(&twin_path, SCOPE, base_docs)?;
    let twin_main = as_cell(twin_store, SCOPE)?;
    let twin_fork = create_file_fork(&twin_main, &twin_model, world, &twin_fork_path, SCOPE)?;

    let other_docs = vec![
        markings_entity(("org_peer", "dev")),
        item_entity(("org_peer", "dev"), true),
        reveal_access_policy(("org_peer", "dev"), &["owner", "auditor"]),
    ];
    let (other_store, other_model) = provision_file(&other_path, OTHER_SCOPE, &other_docs)?;
    let other_main = as_cell(other_store, OTHER_SCOPE)?;
    let other_fork = create_file_fork(
        &other_main,
        &other_model,
        world,
        &other_fork_path,
        OTHER_SCOPE,
    )?;

    assert!(matches!(
        main.active_definitions_for_promotion(),
        Err(CellError::WorldSimulationForbidden)
    ));
    assert!(matches!(
        main.verify_fork_lineage_for(main),
        Err(CellError::WorldSimulationForbidden)
    ));
    assert!(matches!(
        fork.verify_fork_lineage_for(fork),
        Err(CellError::WorldSimulationForbidden)
    ));
    assert!(matches!(
        main.verify_fork_lineage_for(&twin_fork),
        Err(CellError::ForkMergeRefused { .. })
    ));
    assert!(matches!(
        main.verify_fork_lineage_for(&other_fork),
        Err(CellError::ForkMergeRefused { .. })
    ));
    Ok(())
}

fn assert_reopened_abort_and_complete(
    fork_path: &Path,
    model: Model,
    checking_head: &ForkPromotionHead,
    target_version: u64,
) -> Run {
    let reopened_store = HostStore::open(fork_path, model.clone(), StoreOptions::default())?;
    let mut reopened = as_cell(reopened_store, SCOPE)?;
    assert_eq!(reopened.promoting_head()?, Some(checking_head.clone()));
    let blocked_after_reopen = put_item(&mut reopened, "blocked-2", "x", 11);
    assert!(
        matches!(blocked_after_reopen, Err(ref err) if err.to_string().contains("promoting")),
        "unexpected write outcome: {blocked_after_reopen:?}"
    );

    let wrong_head = ForkPromotionHead {
        fork_version: checking_head.fork_version.saturating_add(1),
        ..checking_head.clone()
    };
    assert!(matches!(
        reopened.abort_fork_promotion(&wrong_head),
        Err(CellError::ForkMergeRefused { .. })
    ));

    reopened.abort_fork_promotion(checking_head)?;
    assert_eq!(reopened.promoting_head()?, None);
    assert_eq!(reopened.fork_state()?, Some(ForkState::Open));
    put_item(&mut reopened, "after-abort", "ok", 12)?;

    reopened.begin_fork_promotion(checking_head)?;
    let target_digest = "a".repeat(64);
    let committing_head =
        reopened.mark_fork_promotion_committing(checking_head, target_version, &target_digest)?;
    assert_eq!(
        committing_head.stage,
        ForkPromotionStage::Committing {
            target_version,
            target_receipt_sha256: target_digest,
        }
    );
    assert!(matches!(
        reopened.complete_fork_promotion(checking_head),
        Err(CellError::ForkMergeRefused { .. })
    ));
    reopened.complete_fork_promotion(&committing_head)?;
    assert_eq!(reopened.fork_state()?, Some(ForkState::Promoted));
    assert_eq!(reopened.promoting_head()?, None);
    let post_promote_write = put_item(&mut reopened, "after-promote", "no", 13);
    assert!(
        matches!(post_promote_write, Err(ref err) if err.to_string().contains("promoted")),
        "unexpected write outcome: {post_promote_write:?}"
    );
    assert!(matches!(
        reopened.active_definitions_for_promotion(),
        Err(CellError::ForkClosed { ref state, .. }) if state == "promoted"
    ));
    assert!(matches!(
        reopened.begin_fork_promotion(checking_head),
        Err(CellError::ForkClosed { ref state, .. }) if state == "promoted"
    ));
    drop(reopened);

    assert!(matches!(
        HostStore::open(fork_path, model, StoreOptions::default()),
        Err(CellError::ForkClosed { ref state, .. }) if state == "promoted"
    ));
    Ok(())
}

fn check_promotion_state_machine(tc: &TestCase) -> Run {
    let world = tc.draw(gs::sampled_from(vec!["sandbox", "preview", "trial"]));
    let dir = tempfile::tempdir()?;
    let main_path = dir.path().join("main.sqlite");
    let fork_path = dir.path().join("fork.sqlite");

    let base_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_access_policy(("org_demo", "dev"), &["owner", "auditor"]),
    ];
    let (main_store, model) = provision_file(&main_path, SCOPE, &base_docs)?;
    let main = as_cell(main_store, SCOPE)?;
    let mut fork = create_file_fork(&main, &model, world, &fork_path, SCOPE)?;

    assert_lineage_boundaries(dir.path(), world, &base_docs, &main, &fork)?;

    main.verify_fork_lineage_for(&fork)?;
    let extracted = fork.active_definitions_for_promotion()?;
    assert_eq!(extracted.pin.world, world);
    assert_eq!(extracted.scope, SCOPE);
    assert_eq!(Some(extracted.cell_id), main.owner().cell_id()?);
    assert_eq!(fork.promoting_head()?, None);

    let main_active = main
        .owner()
        .read()
        .installed_definitions(None)?
        .ok_or("missing main definitions")?;
    let checking_head = ForkPromotionHead {
        main_version: main_active.version,
        main_receipt_sha256: main_active.receipt_sha256,
        fork_version: extracted.definitions.version,
        fork_receipt_sha256: extracted.definitions.receipt_sha256,
        stage: ForkPromotionStage::Checking,
    };

    fork.begin_fork_promotion(&checking_head)?;
    assert_eq!(fork.promoting_head()?, Some(checking_head.clone()));
    let blocked_write = put_item(&mut fork, "blocked-1", "x", 10);
    assert!(
        matches!(blocked_write, Err(ref err) if err.to_string().contains("promoting")),
        "unexpected write outcome: {blocked_write:?}"
    );
    assert!(matches!(
        fork.discard_fork(),
        Err(CellError::ForkClosed { ref state, .. }) if state == "promoting"
    ));
    assert!(matches!(
        fork.begin_fork_promotion(&checking_head),
        Err(CellError::ForkClosed { ref state, .. }) if state == "promoting"
    ));
    drop(fork);

    assert_reopened_abort_and_complete(
        &fork_path,
        model,
        &checking_head,
        main_active.version.saturating_add(1),
    )
}

fn assert_widening_refused(
    store: &mut HostStore,
    model: Model,
    input: InstalledDefinitionInput,
    expected_version: u64,
    expected_marking: &str,
) {
    let refused = store.install_definitions(model, input, Some(expected_version), SCOPE);
    assert!(
        matches!(
            refused,
            Err(CellError::DefinitionMigrationRefused(ref reason))
                if reason.contains("widens reveal roles") && reason.contains(expected_marking)
        ),
        "unexpected outcome: {refused:?}"
    );
}

fn check_access_reveal_narrow_and_widen(extra_role: &str) -> Run {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("reveal.sqlite");
    let initial_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_access_policy(("org_demo", "dev"), &["owner", "auditor"]),
    ];
    let (mut store, _) = provision_file(&path, SCOPE, &initial_docs)?;

    let narrowed_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_access_policy(("org_demo", "dev"), &["owner"]),
    ];
    let (narrow_model, narrow_input) = model_and_input(&narrowed_docs, 2)?;
    store.install_definitions(narrow_model, narrow_input, Some(1), SCOPE)?;

    let widened_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_access_policy(("org_demo", "dev"), &["owner", extra_role]),
    ];
    let (wide_model, wide_input) = model_and_input(&widened_docs, 3)?;
    assert_widening_refused(&mut store, wide_model, wide_input, 2, SECRET_MARKING);

    let multi_conjunct_widen = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_policy_rules(
            ("org_demo", "dev"),
            vec![json!({
                "ruleId": "reveal_multi_widen",
                "actions": ["norn.reveal"],
                "resourceType": "norn.Marking",
                "scope": {"dimensions": ["org", "environment"]},
                "allOf": [
                    {"role": {"anyOf": [extra_role]}},
                    {"role": {"anyOf": ["member"]}},
                    {"marking": {"anyOf": [SECRET_MARKING]}},
                ],
            })],
        ),
    ];
    let (multi_model, multi_input) = model_and_input(&multi_conjunct_widen, 4)?;
    assert_widening_refused(&mut store, multi_model, multi_input, 2, SECRET_MARKING);

    let multi_conjunct_narrow = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_policy_rules(
            ("org_demo", "dev"),
            vec![json!({
                "ruleId": "reveal_owner_and_member",
                "actions": ["norn.reveal"],
                "resourceType": "norn.Marking",
                "scope": {"dimensions": ["org", "environment"]},
                "allOf": [
                    {"role": {"anyOf": ["owner"]}},
                    {"role": {"anyOf": ["member"]}},
                    {"marking": {"anyOf": [SECRET_MARKING]}},
                ],
            })],
        ),
    ];
    let (conj_model, conj_input) = model_and_input(&multi_conjunct_narrow, 5)?;
    store.install_definitions(conj_model, conj_input, Some(2), SCOPE)?;

    let (drop_conj_model, drop_conj_input) = model_and_input(&narrowed_docs, 6)?;
    assert_widening_refused(
        &mut store,
        drop_conj_model,
        drop_conj_input,
        3,
        SECRET_MARKING,
    );
    Ok(())
}

fn direct_reveal_docs(rule_id: &str, resource_type: &str, all_of: &Value) -> Vec<Value> {
    vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_policy_rules(
            ("org_demo", "dev"),
            vec![json!({
                "ruleId": rule_id,
                "actions": ["norn.reveal"],
                "resourceType": resource_type,
                "scope": {"dimensions": ["org", "environment"]},
                "allOf": all_of,
            })],
        ),
    ]
}

fn check_direct_resource_and_inert_reveal_rules(extra_role: &str) -> Run {
    let dir = tempfile::tempdir()?;
    let direct_path = dir.path().join("direct.sqlite");
    let wildcard_docs = direct_reveal_docs(
        "reveal_star",
        "*",
        &json!([{"role": {"anyOf": ["owner", "auditor"]}}]),
    );
    let (wild_model, wild_input) = raw_install_input(&wildcard_docs, 1)?;
    let engine = NativeEngine::open(&direct_path, StoreOptions::default())?;
    let mut store = HostStore::provision_definitions(engine, wild_model, &wild_input, SCOPE)?;

    let direct_owner_docs = direct_reveal_docs(
        "reveal_direct",
        SECRET_MARKING,
        &json!([{"role": {"anyOf": ["owner"]}}]),
    );
    let (direct_model, direct_input) = raw_install_input(&direct_owner_docs, 2)?;
    store.install_definitions(direct_model, direct_input, Some(1), SCOPE)?;

    let direct_widen_docs = direct_reveal_docs(
        "reveal_direct_widen",
        SECRET_MARKING,
        &json!([{"role": {"anyOf": ["owner", extra_role]}}]),
    );
    let (widen_model, widen_input) = raw_install_input(&direct_widen_docs, 3)?;
    assert_widening_refused(&mut store, widen_model, widen_input, 2, SECRET_MARKING);

    let direct_uncond_docs = direct_reveal_docs("reveal_direct_any", SECRET_MARKING, &json!([]));
    let (uncond_model, uncond_input) = raw_install_input(&direct_uncond_docs, 4)?;
    assert_widening_refused(&mut store, uncond_model, uncond_input, 2, SECRET_MARKING);

    let widen_to_star_docs = direct_reveal_docs(
        "reveal_star_again",
        "*",
        &json!([{"role": {"anyOf": ["owner"]}}]),
    );
    let (star_model, star_input) = raw_install_input(&widen_to_star_docs, 5)?;
    assert_widening_refused(&mut store, star_model, star_input, 2, "*");

    let migrated_marking_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_access_policy(("org_demo", "dev"), &["owner"]),
    ];
    let (mig_model, mig_input) = model_and_input(&migrated_marking_docs, 6)?;
    store.install_definitions(mig_model, mig_input, Some(2), SCOPE)?;

    let v1_path = dir.path().join("v1_to_v2.sqlite");
    let v1_policy = artifact(
        ("org_demo", "dev"),
        "demo.legacy.policy",
        "policy",
        "legacy",
        &json!({"markingReveals": [{"marking": SECRET_MARKING, "roles": ["owner"]}]}),
    );
    let v1_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        v1_policy,
    ];
    let (legacy_model, legacy_input) = raw_install_input(&v1_docs, 1)?;
    let v1_engine = NativeEngine::open(&v1_path, StoreOptions::default())?;
    let mut v1_store =
        HostStore::provision_definitions(v1_engine, legacy_model, &legacy_input, SCOPE)?;
    let v2_wide_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_access_policy(("org_demo", "dev"), &["owner", extra_role]),
    ];
    let (broader_model, broader_input) = model_and_input(&v2_wide_docs, 2)?;
    assert_widening_refused(
        &mut v1_store,
        broader_model,
        broader_input,
        1,
        SECRET_MARKING,
    );
    let (same_model, same_input) = model_and_input(&migrated_marking_docs, 3)?;
    v1_store.install_definitions(same_model, same_input, Some(1), SCOPE)?;
    Ok(())
}

fn check_inert_previous_rules_cannot_authorize_widening(inert_kind: &str) -> Run {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("inert.sqlite");
    let inert_rule = match inert_kind {
        "role_less" => json!({
            "ruleId": "reveal_role_less",
            "actions": ["norn.reveal"],
            "resourceType": "norn.Marking",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [{"marking": {"anyOf": [SECRET_MARKING]}}],
        }),
        "extra_scope" => json!({
            "ruleId": "reveal_extra_scope",
            "actions": ["norn.reveal"],
            "resourceType": "norn.Marking",
            "scope": {"dimensions": ["org", "tenant"]},
            "allOf": [
                {"role": {"anyOf": ["owner"]}},
                {"marking": {"anyOf": [SECRET_MARKING]}},
            ],
        }),
        _ => json!({
            "ruleId": "reveal_with_context",
            "actions": ["norn.reveal"],
            "resourceType": "norn.Marking",
            "scope": {"dimensions": ["org", "environment"]},
            "allOf": [
                {"role": {"anyOf": ["owner"]}},
                {"marking": {"anyOf": [SECRET_MARKING]}},
                {"context": {"name": "channel", "op": "eq", "value": "web"}},
            ],
        }),
    };
    let initial_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_policy_rules(("org_demo", "dev"), vec![inert_rule]),
    ];
    let (mut store, _) = provision_file(&path, SCOPE, &initial_docs)?;

    let active_docs = vec![
        markings_entity(("org_demo", "dev")),
        item_entity(("org_demo", "dev"), true),
        reveal_access_policy(("org_demo", "dev"), &["owner"]),
    ];
    let (active_model, active_input) = model_and_input(&active_docs, 2)?;
    assert_widening_refused(&mut store, active_model, active_input, 1, SECRET_MARKING);
    Ok(())
}

#[test]
fn fork_promotion_lifecycle_freezes_aborts_completes_and_enforces_lineage() {
    assert_hegel(6, |tc| {
        let outcome = check_promotion_state_machine(&tc);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

#[test]
fn access_ir_reveal_roles_can_narrow_and_never_widen_on_reinstall() -> Run {
    norn_testkit::finite::check_oracle(["auditor", "guest"], check_access_reveal_narrow_and_widen)
}

#[test]
fn direct_marking_resource_and_inert_rules_enforce_reveal_monotonicity() -> Run {
    norn_testkit::finite::check_oracle(
        ["auditor", "guest"],
        check_direct_resource_and_inert_reveal_rules,
    )?;
    norn_testkit::finite::check_oracle(
        ["role_less", "extra_scope", "context_cond"],
        check_inert_previous_rules_cannot_authorize_widening,
    )
}
