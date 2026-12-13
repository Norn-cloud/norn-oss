//! ID-COLLISION / ID-UNIQUE-1: original values stay stored; normalized tuples are unique.
#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    missing_docs,
    reason = "native identity conformance fixtures"
)]
use super::builders::put_row;
use super::common;
use crate::hegel_support::{assert_hegel, draw};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CommitBatch, FactWriteRow, HostStore, Model, SqliteCell, StoreOptions};
use norn_ir::{
    ComponentNormalization, IdentityRule, KeyName, KeySpec, Normalization, ObjectTypeDef,
    ObjectTypeName, PropertyId, PropertyType, RuntimeValue,
};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, FactKey, FactMutation, FactVersion, FactWrite, ObservationEvent,
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Barrier},
};

fn definitions() -> Vec<ObjectTypeDef> {
    let mut root = common::object_types()
        .into_iter()
        .find(|d| d.name.as_str() == "projects.Project")
        .expect("typed fixture");
    root.name = ObjectTypeName("identity.Root".into());
    root.links.clear();
    root.description = None;
    root.properties.retain(|p| p.id.as_str() == "code");
    root.properties[0].property_type = PropertyType::Text { format: None };
    root.properties[0].constraints = norn_ir::PropertyConstraints::default();
    root.identity = vec![KeySpec {
        name: KeyName("primary".into()),
        properties: vec![PropertyId("code".into())],
        naming_series: None,
        rule: Some(IdentityRule {
            normalize: vec![ComponentNormalization {
                property: PropertyId("code".into()),
                steps: vec![
                    Normalization::Trim,
                    Normalization::Nfkc,
                    Normalization::Uppercase,
                ],
            }],
            match_policy: None,
        }),
    }];
    let mut child = root.clone();
    child.name = ObjectTypeName("identity.Child".into());
    child.extends = Some(root.name.clone());
    child.properties.clear();
    child.identity.clear();
    let mut sibling = child.clone();
    sibling.name = ObjectTypeName("identity.Sibling".into());
    vec![root, child, sibling]
}
fn model() -> Model {
    Model::from_definitions(&definitions(), &[]).expect("identity model")
}
fn put(ty: &str, id: &str, code: &str) -> FactWriteRow {
    put_row(
        ty,
        id,
        BTreeMap::from([("code".into(), RuntimeValue::from(code))]),
    )
}
fn batch(scope: &str, world: &str, writes: Vec<FactWriteRow>) -> CommitBatch {
    CommitBatch {
        scope: scope.into(),
        world: world.into(),
        writes,
        ..CommitBatch::default()
    }
}

type IdentityCell = SqliteCell<ObservationEvent, JsonObject, JsonObject>;
fn identity_cell(path: &std::path::Path) -> IdentityCell {
    IdentityCell::open(path, model(), StoreOptions::default(), "org_a", |_| {
        JsonObject::new()
    })
    .expect("identity cell")
}
fn identity_proposal(
    cell: &IdentityCell,
    code: Option<&str>,
) -> CellCommit<ObservationEvent, JsonObject, JsonObject> {
    let key = FactKey::new("identity.Child", "stable");
    let mut commit = CellCommit::empty();
    commit.writes.push(FactWrite {
        expected: cell.load(&key).expect("current identity").version,
        key,
        mutation: code.map_or(FactMutation::Delete, |code| FactMutation::Put {
            values: BTreeMap::from([("code".into(), RuntimeValue::from(code))]),
        }),
    });
    commit
}

/// ID-AUTHORED-RECREATE / ID-TOMBSTONE-REPLAY: native and canonical Creates refuse atomically.
#[test]
fn authored_identity_reuse_refuses_before_writes_and_after_reopen() {
    assert_hegel(5, |tc| {
        let value = draw(&tc, "alt-[a-z]{1,20}");
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("authored.sqlite");
        let mut cell = identity_cell(&path);
        cell.commit(identity_proposal(&cell, Some(value.as_str())))
            .expect("create");
        cell.commit(identity_proposal(&cell, None)).expect("delete");
        let proposal = identity_proposal(&cell, Some("changed business key"));
        let before = cell.owner().read().dump().expect("before");
        for _ in 0..2 {
            let refusal = cell.commit(proposal.clone()).expect_err("restore required");
            assert_eq!(refusal.code(), norn_checker::IDENTITY_REUSE);
            assert_eq!(refusal.to_string(), norn_checker::IDENTITY_REUSE_MESSAGE);
            assert_eq!(cell.owner().read().dump().expect("unchanged"), before);
            drop(cell);
            cell = identity_cell(&path);
        }
        drop(cell);
        let mut store =
            HostStore::open(&path, model(), StoreOptions::default()).expect("raw store");
        let mut canonical = batch("org_a", "main", Vec::new());
        canonical.facts = ["fresh", "stable"]
            .into_iter()
            .map(|key| norn_ir::FactChange::Create {
                object_type: ObjectTypeName("identity.Child".into()),
                key: key.into(),
                values: BTreeMap::from([("code".into(), RuntimeValue::from(key))]),
            })
            .collect();
        let refusal = store.commit(&canonical).expect_err("canonical recreation");
        assert!(matches!(refusal, CellError::IdentityReuse));
        assert_eq!(store.read().dump().expect("canonical refusal"), before);
        let embedding = put("identity.Child", "stable", "embedding");
        store
            .commit(&batch("org_a", "main", vec![embedding]))
            .expect("embedding");
        let committed = store.read().dump().expect("raw committed");
        let records = (1..=3)
            .map(|seq| store.export_record(seq).expect("export").expect("record"))
            .collect::<Vec<_>>();
        let engine = norn_cell::engine::NativeEngine::open_in_memory().expect("engine");
        let head = records[2].hash().expect("retained head");
        let rebuilt = HostStore::rebuild_export_history(engine, &records, &head).expect("rebuild");
        assert_eq!(rebuilt.read().dump().expect("replayed"), committed);
        let mut rebuilt = IdentityCell::new(rebuilt, "org_a", |_| JsonObject::new()).expect("host");
        rebuilt
            .commit(identity_proposal(&rebuilt, None))
            .expect("new authored delete");
        let replayed = rebuilt.owner().read().dump().expect("after delete");
        let refusal = rebuilt
            .commit(identity_proposal(&rebuilt, Some("new")))
            .expect_err("reuse");
        assert_eq!(refusal.code(), norn_checker::IDENTITY_REUSE);
        assert_eq!(rebuilt.owner().read().dump().expect("unchanged"), replayed);
        drop(store);
        let store = HostStore::open(&path, model(), StoreOptions::default()).expect("reopen raw");
        assert_eq!(store.read().dump().expect("raw semantics"), committed);
    });
}

fn identity_observation(
    cell: &IdentityCell,
    delivery: &str,
) -> norn_kernel::snapshot_observe::PreparedObservation {
    use norn_kernel::snapshot_observe::{ObservedSnapshot, prepare_observed_snapshot};
    use norn_kernel::{DecisionTurn, LogicalTime, TypeCatalog, World, load_slice};
    let definitions = definitions();
    let catalog = TypeCatalog::new(&definitions);
    let key = FactKey::new("identity.Child", "stable");
    let slice = load_slice(cell, [key.clone()]).expect("observation slice");
    let values = BTreeMap::from([("code".into(), RuntimeValue::from("observed"))]);
    let provenance = serde_json::from_value(serde_json::json!({
        "source":{"system":"synthetic", "record":"identity/stable"},
        "mappingVersion":"fixture.identity@1", "recordedAt":"2026-11-01T00:00:00Z", "sourceFields":["code"]
    })).expect("source provenance");
    prepare_observed_snapshot(
        &catalog,
        &slice,
        &DecisionTurn {
            id: delivery.into(),
            now: LogicalTime::from_millis(0),
            world: World::Main,
            consumes: None,
        },
        ObservedSnapshot {
            key: &key,
            values: &values,
            lifecycles: &[],
            provenance: &provenance,
        },
    )
    .expect("sealed observed write")
}

fn identity_history_model() -> Model {
    let mut definitions = definitions();
    let mut event = definitions[0].clone();
    event.name = ObjectTypeName("identity.Event".into());
    event.role = Some(norn_ir::ConceptRole::Happening);
    event.properties.clear();
    event.identity.clear();
    event.links = vec![norn_ir::Link {
        id: norn_ir::LinkId("subject".into()),
        description: None,
        target: definitions[0].name.clone(),
        cardinality: norn_ir::LinkCardinality {
            to: norn_ir::Multiplicity::One,
            from: norn_ir::Multiplicity::Many,
            required: false,
        },
        acyclic: false,
        inverse: None,
        properties: Vec::new(),
    }];
    definitions.push(event);
    Model::from_definitions(&definitions, &[]).expect("history model")
}

fn identity_history_cell(path: &std::path::Path) -> IdentityCell {
    IdentityCell::open(
        path,
        identity_history_model(),
        StoreOptions::default(),
        "org_a",
        |_| JsonObject::new(),
    )
    .expect("history cell")
}

fn post_identity_reference(cell: &mut IdentityCell) -> norn_cell::export::ExportRecord {
    use norn_kernel::{FactExpectation, LinkKey, LinkMutation, LinkWrite};
    let target = FactKey::new("identity.Child", "stable");
    let event = FactKey::new("identity.Event", "posted");
    let mut commit = CellCommit::empty();
    commit.reads.push(FactExpectation {
        expected: cell.load(&target).expect("target version").version,
        key: target.clone(),
    });
    commit.writes.push(FactWrite {
        key: event.clone(),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: JsonObject::new(),
        },
    });
    let link = LinkKey::new(event, "subject", target);
    commit.links.push(LinkWrite {
        key: link.clone(),
        expected: FactVersion::ABSENT,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    });
    cell.commit(commit).expect("post typed reference");
    assert!(
        cell.load_link(&link)
            .expect("committed typed link")
            .exists()
    );
    cell.owner()
        .export_record(2)
        .expect("export")
        .expect("posted record")
}

fn assert_original_identity_reference(store: &HostStore, posted: &norn_cell::export::ExportRecord) {
    use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
    let retained = store
        .export_record(2)
        .expect("retained export")
        .expect("posted record");
    assert_eq!(
        retained.hash().expect("retained hash"),
        posted.hash().expect("original hash")
    );
    let posted = &retained;
    assert_eq!(
        posted.bindings.get("scope").map(String::as_str),
        Some("org_a")
    );
    assert_eq!(posted.batch.scope, "org_a");
    assert_eq!(posted.batch.world, "main");
    assert_eq!(posted.receipt.body.linked.len(), 1);
    let reference = &posted.receipt.body.linked[0];
    assert_eq!(
        (
            reference.object_type.as_str(),
            reference.source.as_str(),
            reference.link.as_str()
        ),
        ("identity.Event", "posted", "subject")
    );
    assert_eq!(
        (reference.target_type.as_str(), reference.target.as_str()),
        ("identity.Child", "stable")
    );
    let pin = posted
        .batch
        .marking_reads
        .iter()
        .find(|read| read.key == FactKey::new("identity.Child", "stable"))
        .expect("retained target version");
    assert_eq!(pin.expected, FactVersion(1));
    let limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    let mut budget = DecodeBudget::new(&limits);
    let proof = store
        .read()
        .fact_version_evidence_with_budget(
            "main",
            &reference.target_type,
            &reference.target,
            pin.expected.0,
            &mut budget,
        )
        .expect("authenticated historical target")
        .expect("proof fits");
    let snapshot = proof.snapshot();
    assert_eq!(
        (
            snapshot.root_type.as_str(),
            snapshot.object_type.as_str(),
            snapshot.key.as_str(),
            snapshot.scope.as_str(),
            snapshot.world.as_str()
        ),
        ("identity.Root", "identity.Child", "stable", "org_a", "main")
    );
    assert_eq!(snapshot.version, 1);
    assert_eq!(snapshot.model_hash, posted.model_hash);
    assert_eq!(
        snapshot
            .values
            .as_ref()
            .expect("original live values")
            .get("code"),
        Some(&RuntimeValue::from("original"))
    );
    assert_eq!(
        store
            .read()
            .receipt_at(2)
            .expect("receipt")
            .expect("posted"),
        posted.receipt
    );
}

fn rename_identity_and_reuse_business_key(cell: &mut IdentityCell) {
    let mut rename = identity_proposal(cell, Some("renamed"));
    rename.writes.push(FactWrite {
        key: FactKey::new("identity.Sibling", "replacement"),
        expected: FactVersion::ABSENT,
        mutation: FactMutation::Put {
            values: BTreeMap::from([("code".into(), RuntimeValue::from("original"))]),
        },
    });
    cell.commit(rename)
        .expect("rename A and release its business key to B");
    let replacement = cell
        .owner()
        .read()
        .object("main", "identity.Sibling", "replacement")
        .expect("read B")
        .expect("B exists");
    assert_eq!(replacement.id, "replacement");
    assert_eq!(replacement.scope, "org_a");
    assert_eq!(
        replacement.values.get("code"),
        Some(&RuntimeValue::from("original"))
    );
    let key = FactKey::new("identity.Child", "stable");
    assert_eq!(
        cell.load(&key)
            .expect("renamed A")
            .values
            .expect("live")
            .get("code"),
        Some(&RuntimeValue::from("renamed"))
    );
}

fn delete_identity_retaining_reference(cell: &mut IdentityCell) {
    use norn_kernel::{LinkKey, LinkMutation, LinkWrite};
    let mut delete = identity_proposal(cell, None);
    let before = cell.owner().read().dump().expect("before dangling refusal");
    let refusal = cell
        .commit(delete.clone())
        .expect_err("live reference cannot dangle");
    assert_eq!(refusal.code(), "commit.dangling_link");
    assert_eq!(
        cell.owner().read().dump().expect("atomic dangling refusal"),
        before
    );
    let link = LinkKey::new(
        FactKey::new("identity.Event", "posted"),
        "subject",
        FactKey::new("identity.Child", "stable"),
    );
    delete.links.push(LinkWrite {
        expected: cell.load_link(&link).expect("live link version").version,
        key: link.clone(),
        mutation: LinkMutation::Remove,
    });
    cell.commit(delete)
        .expect("retire the live edge and delete A atomically");
    assert!(!cell.load_link(&link).expect("retired edge").exists());
}

/// ID-RENAME / ID-REF-1: recorded typed references retain A, even when B reuses A's old business key.
#[test]
fn id_rename_retains_scoped_reference_after_tombstone_reopen_and_replay() {
    assert_hegel(5, |tc| {
        let value = draw(&tc, "alt-[a-z]{1,20}");
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("history.sqlite");
        let mut cell = identity_history_cell(&path);
        cell.commit(identity_proposal(&cell, Some("original")))
            .expect("create A");
        let posted = post_identity_reference(&mut cell);
        let posted_hash = posted.hash().expect("posted hash");
        rename_identity_and_reuse_business_key(&mut cell);
        let key = FactKey::new("identity.Child", "stable");
        delete_identity_retaining_reference(&mut cell);
        let deleted = cell.load(&key).expect("deleted identity");
        assert!(!deleted.exists());
        for _ in 0..2 {
            assert_original_identity_reference(cell.owner(), &posted);
            let before = cell.owner().read().dump().expect("before refusal");
            let refusal = cell
                .commit(identity_proposal(&cell, Some(value.as_str())))
                .expect_err("authored reuse");
            assert_eq!(refusal.code(), norn_checker::IDENTITY_REUSE);
            assert_eq!(cell.owner().read().dump().expect("atomic refusal"), before);
            drop(cell);
            let foreign = IdentityCell::open(
                &path,
                identity_history_model(),
                StoreOptions::default(),
                "org_b",
                |_| JsonObject::new(),
            );
            assert!(matches!(foreign, Err(CellError::BindingMismatch { .. })));
            cell = identity_history_cell(&path);
            assert_eq!(
                cell.owner().read().dump().expect("unchanged scope binding"),
                before
            );
        }
        assert!(matches!(
            cell.owner()
                .read()
                .object_at_version("main", "identity.Sibling", "stable", 1),
            Err(CellError::HistoricalValueUnproven(_))
        ));
        assert!(matches!(
            cell.owner()
                .read()
                .object_at_version("foreign", "identity.Child", "stable", 1),
            Err(CellError::HistoricalValueUnproven(_))
        ));
        let (commit, authority) = identity_observation(&cell, "history-reappearance").into_parts();
        let before = cell.owner().read().dump().expect("before unsealed write");
        let refusal = cell
            .commit(commit.clone())
            .expect_err("unsealed reappearance");
        assert_eq!(refusal.code(), norn_checker::IDENTITY_REUSE);
        assert_eq!(
            cell.owner().read().dump().expect("unsealed refusal"),
            before
        );
        cell.commit_observed(commit, authority)
            .expect("sealed reappearance");
        let live = cell.load(&key).expect("same stable identity");
        assert!(live.exists());
        assert!(live.version > deleted.version);
        assert_original_identity_reference(cell.owner(), &posted);
        assert_eq!(posted.hash().expect("unchanged reference"), posted_hash);
        assert_replayed_identity_reference(&cell, &posted);
    });
}

fn assert_replayed_identity_reference(
    cell: &IdentityCell,
    posted: &norn_cell::export::ExportRecord,
) {
    let head = cell.owner().read().verify_ledger().expect("ledger");
    let records = (1..=head.commits)
        .map(|seq| {
            cell.owner()
                .export_record(seq)
                .expect("export")
                .expect("record")
        })
        .collect::<Vec<_>>();
    let final_hash = records
        .last()
        .expect("retained prefix")
        .hash()
        .expect("head");
    let engine = norn_cell::engine::NativeEngine::open_in_memory().expect("engine");
    let rebuilt =
        HostStore::rebuild_export_history(engine, &records, &final_hash).expect("verified rebuild");
    assert_eq!(
        rebuilt.read().dump().expect("replay"),
        cell.owner().read().dump().expect("live")
    );
    assert_original_identity_reference(&rebuilt, posted);
}

#[test]
fn observed_version_successor_lifts_retained_deletion() {
    assert_hegel(256, |tc| {
        let version = draw(&tc, 1_u64..u64::MAX);
        let deleted = FactVersion(version);
        assert!(deleted.has_committed_deletion(false));
        let appeared = deleted.checked_next().expect("bounded successor");
        assert!(appeared > deleted);
        assert!(!appeared.has_committed_deletion(true));
        assert!(!FactVersion::ABSENT.has_committed_deletion(false));
    });
}
#[test]
fn id_collision_between_sibling_types_rolls_back_the_complete_commit() {
    assert_hegel(5, |tc| {
        let value = draw(&tc, "alt-[a-z]{1,20}");
        let mut store = HostStore::open_in_memory(model()).expect("store");
        store
            .commit(&batch(
                "org_a",
                "main",
                vec![put("identity.Child", value.as_str(), " abC ")],
            ))
            .expect("first identity");
        let before = store.read().dump().expect("before");
        let mut same_identity = batch("org_a", "main", Vec::new());
        same_identity.facts.push(norn_ir::FactChange::Create {
            object_type: ObjectTypeName("identity.Sibling".into()),
            key: value.as_str().into(),
            values: BTreeMap::from([("code".into(), RuntimeValue::from("other"))]),
        });
        let collision = store.commit(&same_identity).expect_err("live sibling");
        assert!(matches!(collision, CellError::Sqlite(_)));
        assert_eq!(store.read().dump().expect("live sibling refusal"), before);
        let error = store
            .commit(&batch(
                "org_a",
                "main",
                vec![
                    put("identity.Sibling", "other", "other"),
                    put("identity.Sibling", "second", "ＡＢＣ"),
                ],
            ))
            .expect_err("normalized collision");
        assert!(
            matches!(error, CellError::IdentityCollision { ref owner, ref key, .. } if owner == "identity.Root" && key == "primary")
        );
        assert_eq!(store.read().dump().expect("after"), before);
        let value = store
            .read()
            .object("main", "identity.Root", value.as_str())
            .expect("read")
            .expect("object");
        assert_eq!(value.values.get("code"), Some(&RuntimeValue::from(" abC ")));
    });
}
#[test]
fn identity_key_changes_keep_ids_and_remain_scoped_and_world_bound() {
    assert_hegel(5, |tc| {
        let value = draw(&tc, "alt-[a-z]{1,20}");
        let mut store = HostStore::open_in_memory(model()).expect("store");
        for (scope, world, id) in [
            ("org_a", "main", "a"),
            (value.as_str(), "main", "b"),
            ("org_a", "fork", "c"),
        ] {
            store
                .commit(&batch(
                    scope,
                    world,
                    vec![put("identity.Child", id, " abc ")],
                ))
                .expect("separate domain");
        }
        let before = store
            .read()
            .object("main", "identity.Child", "a")
            .expect("read")
            .expect("object");
        store
            .commit(&batch(
                "org_a",
                "main",
                vec![put("identity.Child", "a", "renamed")],
            ))
            .expect("rename");
        let after = store
            .read()
            .object("main", "identity.Child", "a")
            .expect("read")
            .expect("object");
        assert_eq!(before.id, after.id);
        assert_eq!(
            after.values.get("code"),
            Some(&RuntimeValue::from("renamed"))
        );
        store
            .commit(&batch(
                "org_a",
                "main",
                vec![put("identity.Sibling", "d", "ABC")],
            ))
            .expect("old business key released");
    });
}
#[test]
fn concurrent_normalized_creates_have_one_winner_and_reopen_keeps_it() {
    assert_hegel(5, |tc| {
        let word = draw(&tc, "[a-z]{1,20}");
        let directory = tempfile::tempdir().expect("tempdir");
        let path = directory.path().join("identity.sqlite");
        drop(HostStore::open(&path, model(), StoreOptions::default()).expect("initialize"));
        let barrier = Arc::new(Barrier::new(2));
        let workers = [("a", format!(" {word} ")), ("b", word.to_uppercase())].map(|(id, code)| {
            let path = path.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                let mut store =
                    HostStore::open(&path, model(), StoreOptions::default()).expect("open writer");
                barrier.wait();
                store.commit(&batch(
                    "org_a",
                    "main",
                    vec![put("identity.Child", id, &code)],
                ))
            })
        });
        let outcomes: Vec<_> = workers
            .into_iter()
            .map(|worker| worker.join().expect("join"))
            .collect();
        assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
        assert!(
            outcomes
                .iter()
                .filter_map(|outcome| outcome.as_ref().err())
                .all(|error| matches!(error, CellError::IdentityCollision { .. }))
        );
        let store = HostStore::open(&path, model(), StoreOptions::default()).expect("reopen");
        let (rows, complete) = store
            .read()
            .root_rows("main", "identity.Root", 10)
            .expect("rows");
        assert!(complete);
        assert_eq!(rows.len(), 1);
    });
}
#[test]
fn normalized_scan_row_limit_refuses_atomically() {
    assert_hegel(3, |tc| {
        let rows = draw(&tc, 4097usize..4160);
        let mut store = HostStore::open_in_memory(model()).expect("store");
        let before = store.read().dump().expect("before");
        let writes = (0..rows)
            .map(|n| put("identity.Child", &format!("id{n}"), &format!("code{n}")))
            .collect();
        let error = store
            .commit(&batch("org_a", "main", writes))
            .expect_err("row limit");
        assert!(matches!(
            error,
            CellError::OutOfRange("normalized identity scan rows")
        ));
        assert_eq!(store.read().dump().expect("after"), before);
    });
}

#[test]
fn unrelated_key_domains_cannot_commit_beyond_the_reopen_budget() {
    assert_hegel(3, |tc| {
        let rows = draw(&tc, 33usize..60);
        let mut defs = definitions();
        let key = defs[0].identity[0].clone();
        defs[0].identity = (0..64)
            .map(|n| norn_ir::KeySpec {
                name: KeyName(format!("key{n}")),
                ..key.clone()
            })
            .collect();
        let mut other = defs[0].clone();
        other.name = ObjectTypeName("identity.Other".into());
        defs.push(other);
        let model = Model::from_definitions(&defs, &[]).expect("two identity domains");
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("budget.sqlite");
        let mut store =
            HostStore::open(&path, model.clone(), StoreOptions::default()).expect("store");
        let writes = (0..rows)
            .map(|n| put("identity.Root", &format!("a{n}"), &format!("A{n}")))
            .collect();
        store
            .commit(&batch("org_a", "main", writes))
            .expect("first domain");
        let before = store.read().dump().expect("before");
        let writes = (0..rows)
            .map(|n| put("identity.Other", &format!("b{n}"), &format!("B{n}")))
            .collect();
        assert!(matches!(
            store.commit(&batch("org_a", "main", writes)),
            Err(CellError::OutOfRange("normalized identity scan rows"))
        ));
        assert_eq!(store.read().dump().expect("after"), before);
        drop(store);
        let store = HostStore::open(&path, model, StoreOptions::default())
            .expect("accepted commits always reopen");
        assert_eq!(store.read().dump().expect("reopen"), before);
    });
}
#[test]
fn normalized_composite_keys_keep_typed_tuple_boundaries() {
    assert_hegel(5, |tc| {
        let suffix = draw(&tc, "c[a-z]{0,20}");
        let mut defs = definitions();
        let mut field = defs[0].properties[0].clone();
        field.id = PropertyId("suffix".into());
        defs[0].properties.push(field);
        defs[0].identity[0]
            .properties
            .push(PropertyId("suffix".into()));
        let mut store = HostStore::open_in_memory(
            Model::from_definitions(&defs, &[]).expect("composite model"),
        )
        .expect("store");
        let composite = |id: &str, code: &str, suffix: &str| {
            let mut row = put("identity.Child", id, code);
            if let FactWriteRow::Put { values, .. } = &mut row {
                values.insert("suffix".into(), RuntimeValue::from(suffix));
            }
            row
        };
        store
            .commit(&batch(
                "org_a",
                "main",
                vec![
                    composite("a", " ab ", &suffix),
                    composite("b", " a ", &format!("b{suffix}")),
                ],
            ))
            .expect("different tuples");
        assert!(matches!(
            store.commit(&batch(
                "org_a",
                "main",
                vec![composite("c", "ＡＢ", &suffix)]
            )),
            Err(CellError::IdentityCollision { .. })
        ));
    });
}
#[test]
fn generated_normalized_variants_never_commit_a_duplicate() {
    assert_hegel(24, |tc| {
        let word = draw(&tc, "[a-z]{1,24}");
        let padding = draw(&tc, 0usize..8);
        let mut store = HostStore::open_in_memory(model()).expect("store");
        let padded = format!("{}{}{}", " ".repeat(padding), word, " ".repeat(padding));
        assert_eq!(
            norn_checker::normalize_text(&padded, &[Normalization::Trim, Normalization::Uppercase]),
            word.to_ascii_uppercase()
        );
        store
            .commit(&batch(
                "org_a",
                "main",
                vec![put("identity.Child", "a", &padded)],
            ))
            .expect("first");
        let before = store.read().dump().expect("before");
        let refusal = store.commit(&batch(
            "org_a",
            "main",
            vec![put("identity.Sibling", "b", &word.to_uppercase())],
        ));
        assert!(
            matches!(refusal, Err(CellError::IdentityCollision { .. })),
            "normalized duplicate must refuse"
        );
        assert_eq!(store.read().dump().expect("after"), before);
    });
}

#[test]
fn normalized_composite_integer_key_keeps_values_beyond_binary64_precision() {
    assert_hegel(5, |tc| {
        let number = draw(&tc, 9_007_199_254_740_994i64..=i64::MAX);
        let mut defs = definitions();
        let mut ordinal = defs[0].properties[0].clone();
        ordinal.id = PropertyId("ordinal".into());
        ordinal.property_type = PropertyType::Integer {
            additivity: norn_ir::PropertyAdditivity::Undeclared {},
        };
        defs[0].properties.push(ordinal);
        defs[0].identity[0]
            .properties
            .push(PropertyId("ordinal".into()));
        let mut store =
            HostStore::open_in_memory(Model::from_definitions(&defs, &[]).expect("model"))
                .expect("store");
        let row = |id: &str, code: &str, ordinal: i64| {
            let mut row = put("identity.Child", id, code);
            if let FactWriteRow::Put { values, .. } = &mut row {
                values.insert(
                    "ordinal".into(),
                    RuntimeValue::from_json_text(ordinal.to_string()).expect("exact integer"),
                );
            }
            row
        };
        store
            .commit(&batch("org_a", "main", vec![row("a", " abc ", number)]))
            .expect("first");
        store
            .commit(&batch(
                "org_a",
                "main",
                vec![row("b", "ABC", number.saturating_sub(1))],
            ))
            .expect("adjacent full-range integers stay distinct");
        assert!(matches!(
            store.commit(&batch("org_a", "main", vec![row("c", "ABC", number)])),
            Err(CellError::IdentityCollision { .. })
        ));
    });
}
