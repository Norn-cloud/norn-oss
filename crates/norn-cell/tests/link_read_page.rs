#![cfg(feature = "native")]
#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    missing_docs,
    reason = "integration-test crate"
)]

use super::common;
use crate::hegel_support::{assert_hegel, draw};

use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
use norn_cell::read::{LinkDirection, LinkPagePosition, LinkReadPage};
use norn_cell::test_door::TestCommit as _;
use norn_cell::{CellError, CommitBatch, HostStore, LinkChange, MAIN_WORLD};
use norn_ir::FactChange;
use serde_json::json;

fn node_model() -> norn_cell::Model {
    let node = serde_json::from_value(json!({
        "name": "test.Node",
        "properties": [],
        "links": [{
            "id": "related",
            "target": "test.Node",
            "cardinality": { "to": "many", "from": "many" }
        }, {
            "id": "mentions",
            "target": "test.Node",
            "cardinality": { "to": "many", "from": "many" }
        }]
    }))
    .expect("decodes node type");
    common::model_of(&[node])
}

fn create(key: &str) -> FactChange {
    typed("test.Node", key)
}

fn typed(object_type: &str, key: &str) -> FactChange {
    serde_json::from_value(json!({
        "op": "create", "objectType": object_type, "key": key, "values": {}
    }))
    .expect("decodes fact")
}

fn batch() -> CommitBatch {
    CommitBatch {
        world: MAIN_WORLD.to_owned(),
        scope: "org_demo/dev".to_owned(),
        ..CommitBatch::default()
    }
}

fn links(
    store: &HostStore,
    key: &str,
    dir: LinkDirection,
    link: &str,
    at: Option<&LinkPagePosition>,
    max: usize,
) -> LinkReadPage {
    store
        .read()
        .links_touching_page(MAIN_WORLD, "test.Node", key, dir, Some(link), at, max)
        .expect("reads link page")
}

#[test]
fn link_pages_use_stable_keyset_positions_and_report_creation_commit() {
    assert_hegel(5, |tc| {
        let source = draw(&tc, "source-[a-z]{1,30}");
        let mut store = HostStore::open_in_memory(node_model()).expect("opens store");
        store
            .commit(&CommitBatch {
                logical_time: 1,
                facts: [source.as_str(), "a", "b", "c"]
                    .into_iter()
                    .map(create)
                    .collect(),
                links: ["a", "b", "c"]
                    .into_iter()
                    .map(|target| named_link("related", source.as_str(), target))
                    .collect(),
                ..batch()
            })
            .expect("commits nodes and links");
        let (out, mut at) = (LinkDirection::Out, None);
        for target in ["a", "b", "c"] {
            let page = links(&store, source.as_str(), out, "related", at.as_ref(), 1);
            assert_eq!((page.items.len(), page.candidate_count), (1, 1));
            assert!(page.candidate_bytes > 0);
            assert_eq!(page.items[0].edge.target, target);
            assert_eq!(
                store
                    .read()
                    .link_creation_commits(MAIN_WORLD, &page.items)
                    .expect("reads creation commit"),
                vec![1]
            );
            let more = target != "c";
            let next = more.then(|| page.items[0].position.clone());
            assert_eq!(page.has_more_candidates, more);
            assert_eq!(page.next_after, next);
            at = page.next_after;
        }
    });
}

fn related(add: bool) -> LinkChange {
    related_from("source", add)
}
fn related_from(source: &str, add: bool) -> LinkChange {
    if add {
        return named_link("related", source, "target");
    }
    LinkChange::Remove {
        object_type: "test.Node".to_owned(),
        link: "related".to_owned(),
        source: source.to_owned(),
        target: "target".to_owned(),
        target_type: None,
    }
}

fn named_link(link: &str, source: &str, target: &str) -> LinkChange {
    LinkChange::Add {
        object_type: "test.Node".to_owned(),
        link: link.to_owned(),
        source: source.to_owned(),
        target: target.to_owned(),
        values: std::collections::BTreeMap::default(),
        target_type: None,
    }
}

#[test]
fn both_direction_pages_merge_ordered_indexes_dedupe_self_links_and_filter_link_type() {
    assert_hegel(5, |tc| {
        let anchor = draw(&tc, "anchor-[a-z]{1,30}");
        let mut store = HostStore::open_in_memory(node_model()).expect("opens store");
        store
            .commit(&CommitBatch {
                facts: ["a", anchor.as_str(), "b"]
                    .into_iter()
                    .map(create)
                    .collect(),
                links: vec![
                    named_link("related", "a", anchor.as_str()),
                    named_link("related", anchor.as_str(), anchor.as_str()),
                    named_link("related", anchor.as_str(), "b"),
                    named_link("mentions", anchor.as_str(), "a"),
                ],
                ..batch()
            })
            .expect("commits nodes and links");
        let both = LinkDirection::Both;
        let all = links(&store, anchor.as_str(), both, "related", None, 8);
        assert_eq!(all.candidate_count, 3);
        assert!(!all.has_more_candidates);
        assert_eq!(
            all.items
                .iter()
                .filter(|item| item.edge.source == anchor.as_str()
                    && item.edge.target == anchor.as_str())
                .count(),
            1
        );
        let (mut at, mut paged) = (None, Vec::new());
        for _ in 0..4 {
            let page = links(&store, anchor.as_str(), both, "related", at.as_ref(), 1);
            assert_eq!(page.candidate_count, 1);
            paged.extend(page.items);
            if !page.has_more_candidates {
                break;
            }
            at = page.next_after;
            assert!(at.is_some());
        }
        assert_eq!(paged, all.items);
        let mentions = links(&store, anchor.as_str(), both, "mentions", None, 8);
        assert_eq!(mentions.items.len(), 1);
        assert_eq!(mentions.items[0].edge.link, "mentions");
        assert_eq!(mentions.items[0].edge.target, "a");
    });
}

fn link_commit(store: &mut HostStore, change: LinkChange) -> u64 {
    store
        .commit(&CommitBatch {
            links: vec![change],
            ..batch()
        })
        .expect("link commit")
        .receipt()
        .body
        .commit_seq
}

fn creation(store: &HostStore) -> Result<Vec<u64>, CellError> {
    let page = store.read().links_touching_page(
        MAIN_WORLD,
        "test.Node",
        "source",
        LinkDirection::Out,
        None,
        None,
        10,
    )?;
    store.read().link_creation_commits(MAIN_WORLD, &page.items)
}

fn open(path: &std::path::Path, what: &str) -> HostStore {
    HostStore::open(path, node_model(), norn_cell::StoreOptions::default()).expect(what)
}

fn seeded(path: &std::path::Path) -> HostStore {
    let mut store = open(path, "store");
    store
        .commit(&CommitBatch {
            facts: ["source", "target"].into_iter().map(create).collect(),
            ..batch()
        })
        .expect("nodes");
    store
}

#[test]
fn creation_survives_replacement_reopen_and_resets_after_removal_or_cascade() {
    assert_hegel(5, |tc| {
        let repeats = draw(&tc, 1usize..8);
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let mut store = seeded(&path);
        let first = link_commit(&mut store, related(true));
        for _ in 0..repeats {
            assert!(link_commit(&mut store, related(true)) > first);
        }
        assert_eq!(creation(&store).expect("original creation"), vec![first]);
        drop(store);
        let mut store = open(&path, "reopen");
        assert_eq!(creation(&store).expect("durable creation"), vec![first]);
        link_commit(&mut store, related(false));
        assert_eq!(creation(&store).expect("removed").len(), 0);
        link_commit(&mut store, related(false));
        let recreated = link_commit(&mut store, related(true));
        assert_eq!(creation(&store).expect("recreated"), vec![recreated]);
        let delete = json!({"op": "delete", "objectType": "test.Node", "key": "source"});
        store
            .commit(&CommitBatch {
                facts: vec![serde_json::from_value(delete).expect("delete")],
                ..batch()
            })
            .expect("cascade");
        let recreate = CommitBatch {
            facts: vec![create("source")],
            ..batch()
        };
        let deleted = store.read().dump().expect("deleted state");
        assert!(matches!(
            store.commit(&recreate),
            Err(CellError::IdentityReuse)
        ));
        assert_eq!(store.read().dump().expect("authored refusal"), deleted);
        store
            .commit(&CommitBatch {
                facts: Vec::new(),
                writes: vec![norn_cell::FactWriteRow::Put {
                    object_type: "test.Node".to_owned(),
                    key: "source".to_owned(),
                    values: std::collections::BTreeMap::new(),
                }],
                ..recreate
            })
            .expect("embedding recreation");
        assert_eq!(creation(&store).expect("cascaded link").len(), 0);
        let after_cascade = link_commit(&mut store, related(true));
        assert_eq!(creation(&store).expect("new life"), vec![after_cascade]);
    });
}

#[test]
fn additive_legacy_schema_preserves_unambiguous_evidence_and_refuses_ambiguous_creation() {
    assert_hegel(5, |tc| {
        use norn_cell::engine::{NativeEngine, SqlEngine};
        let repeats = draw(&tc, 1usize..8);

        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("cell.sqlite");
        let drop_creation = || {
            NativeEngine::open(&path, norn_cell::StoreOptions::default())
                .expect("engine")
                .execute_batch("DROP TABLE _norn_link_creation")
                .expect("legacy schema");
        };
        let mut store = seeded(&path);
        let first = link_commit(&mut store, related(true));
        drop(store);
        drop_creation();
        let mut store = open(&path, "additive migration");
        assert_eq!(creation(&store).expect("legacy first add"), vec![first]);
        for _ in 0..repeats {
            link_commit(&mut store, related(true));
        }
        assert_eq!(creation(&store).expect("kept legacy add"), vec![first]);
        drop(store);
        drop_creation();
        let mut store = open(&path, "legacy reopen");
        assert!(matches!(
            creation(&store),
            Err(CellError::OutOfRange("link creation unavailable"))
        ));
        link_commit(&mut store, related(true));
        assert!(matches!(
            creation(&store),
            Err(CellError::OutOfRange("link creation unavailable"))
        ));
        link_commit(&mut store, related(false));
        let recreated = link_commit(&mut store, related(true));
        assert_eq!(creation(&store).expect("recorded anew"), vec![recreated]);
    });
}

#[test]
fn interface_target_type_change_with_the_same_key_starts_new_creation() {
    assert_hegel(5, |tc| {
        let key = draw(&tc, "target-[a-z]{1,20}");
        let definitions = [
            json!({
                "name": "test.Node", "properties": [],
                "links": [{"id": "related", "target": "test.Target",
                    "cardinality": {"to": "many", "from": "many"}}]
            }),
            json!({"name": "test.TargetA", "implements": ["test.Target"], "properties": []}),
            json!({"name": "test.TargetChild", "extends": "test.TargetA", "properties": []}),
            json!({"name": "test.TargetB", "implements": ["test.Target"], "properties": []}),
        ]
        .into_iter()
        .map(|definition| serde_json::from_value(definition).expect("definition"))
        .collect::<Vec<_>>();
        let interface = serde_json::from_value(json!({"name": "test.Target", "properties": []}))
            .expect("interface");
        let model =
            norn_cell::Model::from_definitions_with_interfaces(&definitions, &[], &[interface])
                .expect("model");
        let mut store = HostStore::open_in_memory(model).expect("store");
        store
            .commit(&CommitBatch {
                facts: vec![
                    typed("test.Node", "source"),
                    typed("test.TargetChild", &key),
                    typed("test.TargetB", &key),
                ],
                ..batch()
            })
            .expect("typed nodes sharing a raw key");
        let add = |target_type: &str| LinkChange::Add {
            object_type: "test.Node".to_owned(),
            link: "related".to_owned(),
            source: "source".to_owned(),
            target: key.clone(),
            values: std::collections::BTreeMap::default(),
            target_type: Some(target_type.to_owned()),
        };
        let first = link_commit(&mut store, add("test.TargetA"));
        link_commit(&mut store, add("test.TargetChild"));
        assert_eq!(creation(&store).expect("replacement"), vec![first]);
        let changed = link_commit(&mut store, add("test.TargetB"));
        assert_eq!(creation(&store).expect("other target"), vec![changed]);
        link_commit(&mut store, add("test.TargetB"));
        assert_eq!(creation(&store).expect("same new target"), vec![changed]);
    });
}

#[test]
fn oversized_raw_candidates_and_lookahead_do_not_block_readable_edges() {
    assert_hegel(3, |tc| {
        use norn_cell::engine::{NativeEngine, SqlEngine, SqlValue};
        let width = draw(&tc, 16_777_217usize..18_000_000);
        let directory = tempfile::tempdir().expect("cell directory");
        let path = directory.path().join("cell.sqlite");
        let mut store = open(&path, "cell");
        store
            .commit(&CommitBatch {
                logical_time: 1,
                facts: ["anchor", "a", "b", "z"].into_iter().map(create).collect(),
                links: ["a", "b", "z"]
                    .into_iter()
                    .map(|target| named_link("related", "anchor", target))
                    .collect(),
                ..batch()
            })
            .expect("seed links");
        drop(store);
        let engine = NativeEngine::open(&path, norn_cell::StoreOptions::default()).expect("engine");
        engine
            .execute(
                "UPDATE _norn_link_version SET target = ?1 WHERE source = ?2 AND target = ?3",
                &[
                    SqlValue::from("b".repeat(width)),
                    SqlValue::from("anchor"),
                    SqlValue::from("b"),
                ],
            )
            .expect("legacy candidate");
        drop(engine);
        let store = open(&path, "reopen cell");
        let mut after = None;
        let mut targets = Vec::new();
        let mut saw_internal_skip = false;
        loop {
            let page = store
                .read()
                .links_touching_page(
                    MAIN_WORLD,
                    "test.Node",
                    "anchor",
                    LinkDirection::Out,
                    None,
                    after.as_ref(),
                    128,
                )
                .expect("bounded candidate page");
            targets.extend(page.items.into_iter().map(|item| item.edge.target));
            saw_internal_skip |= page
                .next_after
                .as_ref()
                .is_some_and(|position| position.row_locator.is_some());
            if !page.has_more_candidates {
                break;
            }
            after = page.next_after;
        }
        assert_eq!(targets, ["a", "z"]);
        assert!(saw_internal_skip);
    });
}

fn inherited_interface_target_model() -> norn_cell::Model {
    let definitions = [
        json!({"name":"test.Node","properties":[],"links":[{"id":"related","target":"test.Target","cardinality":{"to":"many","from":"many"}}]}),
        json!({"name":"test.TargetA","implements":["test.SubTarget"],"properties":[]}),
        json!({"name":"test.TargetChild","extends":"test.TargetA","properties":[]}),
    ].into_iter().map(|value| serde_json::from_value(value).expect("definition")).collect::<Vec<_>>();
    let interface =
        serde_json::from_value(json!({"name":"test.Target","properties":[]})).expect("interface");
    let child = serde_json::from_value(json!({"name":"test.SubTarget","extends":["test.Target"]}))
        .expect("child interface");
    norn_cell::Model::from_definitions_with_interfaces(&definitions, &[], &[interface, child])
        .expect("model")
}

#[test]
fn incoming_interface_dependencies_cover_empty_add_remove_and_inherited_target_reads() {
    assert_hegel(5, |tc| {
        let source = draw(&tc, "source-[a-z]{1,20}");
        let mut store =
            HostStore::open_in_memory(inherited_interface_target_model()).expect("store");
        store
            .commit(&CommitBatch {
                facts: vec![
                    typed("test.Node", source.as_str()),
                    typed("test.TargetChild", "target"),
                ],
                ..batch()
            })
            .expect("endpoints");
        let mut limits =
            ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        limits.max_scan = 10;
        limits.max_candidate_bytes_per_commit = 4096;
        for stage in 0..3 {
            if stage > 0 {
                link_commit(&mut store, related_from(&source, stage == 1));
            }
            let mut decode = DecodeBudget::new(&limits);
            decode.capture();
            let page = store
                .read()
                .links_touching_page_with_budget(
                    MAIN_WORLD,
                    "test.TargetChild",
                    "target",
                    LinkDirection::In,
                    Some("related"),
                    None,
                    10,
                    &mut decode,
                    4096,
                )
                .expect("read")
                .expect("bounded");
            assert_eq!(page.items.len(), usize::from(stage == 1));
            assert_eq!(
                store
                    .read()
                    .links_touching(MAIN_WORLD, "test.TargetChild", "target")
                    .expect("unpaged read")
                    .len(),
                usize::from(stage == 1)
            );
            if stage == 1 {
                assert_eq!(page.items[0].edge.target_type, "test.Target");
            }
            let dependencies = decode.take_dependencies().expect("complete capture");
            for object_type in [
                "test.TargetChild",
                "test.TargetA",
                "test.SubTarget",
                "test.Target",
            ] {
                assert!(
                    dependencies
                        .entries
                        .contains(&norn_cell::reactive::Dependency::Links {
                            object_type: object_type.to_owned(),
                            key: "target".to_owned(),
                            link: Some("related".to_owned()),
                            outgoing: false,
                            incoming: true,
                        }),
                    "stage {stage}: stored interface/ancestor aliases must intersect the captured range"
                );
            }
        }
    });
}
