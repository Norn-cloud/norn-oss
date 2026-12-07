//! Boundary schedules for the live authority cache and definition epoch.
//! Every schedule has explicit synchronization and a bounded progress check.

use std::collections::BTreeMap;
use std::sync::{Arc, Barrier, mpsc};
use std::time::Duration;

use norn_api::{
    authz::{AccessRequest, Authorizer, Operation, read_denied},
    cell_definitions::{ApplyOutcome, apply_definitions},
    definition_routes::DefinitionKinds,
    host::DevHost,
    live::{LiveAuthority, LiveBatch, LiveReply},
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_cell::{CellStore, InstalledDefinitionInput, Model, compute::mapping_binding_key};
use norn_ir::ArtifactEnvelope;
use serde_json::json;

const WAIT: Duration = Duration::from_secs(5);

fn authority(marked: bool, policy: u64) -> LiveAuthority {
    LiveAuthority {
        scope: "protocol/test".into(),
        roles: vec!["reader".into()],
        markings: if marked {
            vec!["internal".into()]
        } else {
            vec![]
        },
        policy: Some(policy),
        role_table: "roles",
        actor_kind: "user",
        subject: None,
    }
}

fn live_reply(body: &str) -> LiveReply {
    LiveReply {
        status: 200,
        body: body.to_owned(),
    }
}

#[allow(
    clippy::expect_used,
    reason = "the fixture principal always has a live context"
)]
fn read_live(batch: &LiveBatch, actor: usize, before_evaluate: impl FnOnce()) -> Arc<LiveReply> {
    let marked = actor == 1;
    batch
        .read(
            Some(authority(marked, 1)),
            4,
            ("/v1/objects/demo.Item/one", ""),
            || {
                before_evaluate();
                live_reply(if marked { "internal" } else { "public" })
            },
        )
        .expect("authorized GET")
}

#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "bounded schedule fixtures"
)]
fn live_order(batch: &LiveBatch, order: [usize; 3]) {
    let (entered, first_entered) = mpsc::channel();
    let (release, first_release) = mpsc::channel();
    let (attempting, second_attempting) = mpsc::channel();
    let (ready, results) = mpsc::channel();
    std::thread::scope(|scope| {
        let [first, second, third] = order;
        let first_ready = ready.clone();
        scope.spawn(move || {
            let reply = read_live(batch, first, || {
                entered.send(()).expect("first GET entered evaluation");
                first_release.recv_timeout(WAIT).expect("release first GET");
            });
            first_ready
                .send((first, reply))
                .expect("first GET completed");
        });
        first_entered
            .recv_timeout(WAIT)
            .expect("first GET acquired cache");
        scope.spawn(move || {
            attempting.send(()).expect("begin contending GET");
            let reply = read_live(batch, second, || {});
            ready.send((second, reply)).expect("second GET completed");
        });
        second_attempting
            .recv_timeout(WAIT)
            .expect("contending GET started");
        release.send(()).expect("unblock cache");
        let mut replies = BTreeMap::new();
        for _ in 0..2 {
            let (actor, reply) = results.recv_timeout(WAIT).expect("cache made progress");
            replies.insert(actor, reply);
        }
        replies.insert(third, read_live(batch, third, || {}));
        assert!(
            Arc::ptr_eq(&replies[&0], &replies[&2]),
            "same authority and epoch coalesce"
        );
        assert_eq!(replies[&0].body, "public");
        assert_eq!(replies[&1].body, "internal");
    });
}

const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

#[test]
#[allow(
    clippy::expect_used,
    clippy::panic,
    reason = "bounded schedule fixtures"
)]
fn live_cache_coalesces_only_same_epoch_and_authority_under_contention() {
    for order in ORDERS {
        let batch = LiveBatch::default();
        live_order(&batch, order);
        let path = ("/v1/objects/demo.Item/one", "");
        assert_eq!(
            batch
                .read(Some(authority(false, 1)), 5, path, || live_reply(
                    "new commit"
                ))
                .expect("new epoch")
                .body,
            "new commit"
        );
        assert_eq!(
            batch
                .read(Some(authority(false, 2)), 4, path, || live_reply(
                    "new policy"
                ))
                .expect("new policy")
                .body,
            "new policy"
        );
        assert!(
            batch
                .read(None, 4, path, || panic!(
                    "invalid principal evaluated a GET"
                ))
                .is_none()
        );
    }
}

struct DefinitionWriter;

impl Authorizer for DefinitionWriter {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        if request.actor == Some("writer")
            && matches!(request.operation, Operation::WriteDefinitions)
        {
            Ok(())
        } else {
            Err(read_denied())
        }
    }
}

fn object_artifact(name: &str) -> serde_json::Value {
    json!({
        "irVersion": "0.1", "artifactId": format!("schedule.{name}.entity"),
        "kind": "entity", "namespace": "schedule", "name": name, "version": "0.1.0",
        "scope": {"orgId": "protocol", "environmentId": "test"},
        "lifecycle": "draft", "dependencies": [], "provenance": {"source": "authoring_sdk"},
        "payload": {"entityVersion": "2.0", "objectType": {
            "name": format!("schedule.{name}"),
            "properties": [{"id": "label", "type": {"kind": "text"}}]
        }}
    })
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "bounded schedule fixtures"
)]
fn definitions_apply_all_orders_of_two_writers_and_a_reader() {
    for order in ORDERS {
        let cell_scope = CellScope {
            org_id: "protocol".into(),
            environment_id: "test".into(),
        };
        let request_scope = ScopeQuery {
            org_id: Some(cell_scope.org_id.clone()),
            environment_id: Some(cell_scope.environment_id.clone()),
        };
        let model = Model::from_definitions(&[], &[]).expect("empty model");
        let input = super::rest::admitted_input(&[]).expect("checker receipt");
        let mut store = CellStore::open_in_memory(model.clone()).expect("store");
        store
            .install_definitions(model, input, Some(0), &cell_scope.key())
            .expect("initial definitions");
        let host = DevHost::from_store(store, cell_scope, |_| BTreeMap::new())
            .expect("host")
            .with_authorizer(DefinitionWriter);
        let before = host.verified_head().expect("initial head");
        let kinds = DefinitionKinds::default();
        let names = ["Left", "Right"];
        let ready = Barrier::new(4);
        std::thread::scope(|scope| {
            let (done, results) = mpsc::channel();
            let gates: Vec<_> = (0..3)
                .map(|who| {
                    let (go, wait) = mpsc::channel();
                    let done = done.clone();
                    let (ready, host, request_scope, kinds) =
                        (&ready, &host, &request_scope, &kinds);
                    scope.spawn(move || {
                        ready.wait();
                        wait.recv_timeout(WAIT).expect("scheduled operation");
                        if who < 2 {
                            let art = object_artifact(names[who]);
                            let body =
                                json!({"expectedVersion": 1, "artifacts": [art]}).to_string();
                            let result = apply_definitions(
                                host,
                                request_scope,
                                Some("writer"),
                                kinds,
                                &body,
                                10,
                            );
                            done.send((who, Some(result), None))
                                .expect("writer completed");
                        } else {
                            let _epoch = host.definition_read().expect("pinned definition epoch");
                            let revision =
                                host.active_definitions_version().expect("active revision");
                            done.send((who, None, revision)).expect("reader completed");
                        }
                    });
                    go
                })
                .collect();
            ready.wait();
            let mut winner = None;
            for who in order {
                gates[who].send(()).expect("advance operation");
                let (actor, apply, revision) = results
                    .recv_timeout(WAIT)
                    .expect("definition epoch made progress");
                assert_eq!(who, actor);
                match (apply, winner) {
                    (Some(result), None) => {
                        let installed = result.expect("first writer installed candidate");
                        assert_eq!(installed.outcome, ApplyOutcome::Installed);
                        assert_eq!(installed.definitions_version, 2);
                        winner = Some(who);
                    }
                    (Some(result), Some(_)) => {
                        assert_eq!(result.expect_err("stale writer").code, "defs.stale");
                    }
                    (None, _) => assert_eq!(revision, Some(if winner.is_some() { 2 } else { 1 })),
                }
            }
            let winner = winner.expect("one successful writer");
            for (who, name) in names.iter().enumerate() {
                assert_eq!(
                    host.serves_object_type(&format!("schedule.{name}"))
                        .expect("active schema"),
                    winner == who
                );
            }
        });
        assert_eq!(
            host.verified_head().expect("final head").commits,
            before.commits.saturating_add(1)
        );
    }
}

#[test]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "bounded schedule fixtures"
)]
fn mapping_binding_cache_isolates_equal_versions_under_parallel_install() {
    const MAPPING: &str =
        include_str!("../../../fixtures/packs/erpnext-rest/artifacts/erpnext.rest.mapping.json");
    let ready = Barrier::new(2);
    std::thread::scope(|scope| {
        for node in 0..2 {
            let ready = &ready;
            scope.spawn(move || {
                let model = Model::from_definitions(&[], &[]).expect("empty model");
                let mut store = CellStore::open_in_memory(model.clone()).expect("store");
                ready.wait();
                for version in 1_u64..=16 {
                    let mut raw: serde_json::Value =
                        serde_json::from_str(MAPPING).expect("mapping fixture");
                    raw["version"] = json!(format!("1.{node}.{version}"));
                    let artifact: ArtifactEnvelope =
                        serde_json::from_value(raw.clone()).expect("mapping revision");
                    let expected = mapping_binding_key(&artifact).expect("mapping pin");
                    let input = InstalledDefinitionInput {
                        canonical_set: json!([raw]).to_string(),
                        registry: vec![],
                        receipt_sha256: format!("schedule-{node}-{version}"),
                        admission_receipt: None,
                        readmission: None,
                        diff: json!({}),
                        installed_at: version,
                        layout: None,
                    };
                    store
                        .install_definitions(
                            model.clone(),
                            input,
                            Some(version.saturating_sub(1)),
                            "protocol/test",
                        )
                        .expect("install mapping revision");
                    std::thread::yield_now();
                    assert_eq!(
                        store
                            .read()
                            .active_mapping_binding(&artifact.artifact_id)
                            .expect("resolve indexed binding")
                            .as_deref(),
                        Some(expected.as_str())
                    );
                }
            });
        }
    });
}
