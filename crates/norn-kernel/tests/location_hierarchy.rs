#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "integration test fixtures and assertions"
)]

use crate::support::{
    add_link, commit_links, commit_writes, commit_writes_and_links, delete_fact, fk, j, jv,
    main_turn, observed_snapshot, put_fact, rec, remove_link,
};
use norn_ir::mapping::{OBSERVED_LINK_CLAIM_TYPE, ObservedLinkClaim, ObservedLinkTarget};
use norn_ir::provenance::InstanceProvenance;
use norn_ir::{Multiplicity, ObjectTypeDef, ObjectTypeExtension, ObjectTypeName, RuntimeValue};
use norn_kernel::cell_host::JsonObject;
use norn_kernel::snapshot_observe::{
    ObservedSourceOwner, SOURCE_OWNERSHIP_TYPE, prepare_observed_link_claim_snapshot,
    prepare_observed_snapshot, tombstone_key,
};
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitReceipt, FactExpectation, FactKey, FactVersion,
    FactWrite, LinkKey, LinkMutation, LinkWrite, ObservationAuthorization, ObservationEvent,
    RefusalCategory, TypeCatalog, load_slice,
};
use norn_testkit::{
    cell_host::MemoryCell,
    expect_test::expect,
    hegel::{self, generators as gs},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::convert::Infallible;

type Cell = MemoryCell<ObservationEvent, JsonObject, JsonObject>;
type Commit = CellCommit<ObservationEvent, JsonObject, JsonObject>;
type Sealed = (Commit, ObservationAuthorization);

const ABSENT: FactVersion = FactVersion::ABSENT;
const HIERARCHIES: [&str; 3] = ["location.Region", "location.Space", "identity.BusinessUnit"];

fn entity(raw: &str) -> ObjectTypeDef {
    jv(j::<Value>(raw)["payload"]["objectType"].clone())
}

fn bare(mut ty: ObjectTypeDef) -> ObjectTypeDef {
    ty.properties.clear();
    ty.identity.clear();
    ty.implements.clear();
    ty
}

fn new_cell(types: Vec<ObjectTypeDef>) -> Cell {
    MemoryCell::new(|command: &norn_kernel::Command<JsonObject>| command.payload.clone())
        .with_types(types)
}

fn hierarchy() -> Cell {
    let mut types = [
        entity(include_str!(
            "../../../registry/packs/place/artifacts/location.Region.entity.json"
        )),
        entity(include_str!(
            "../../../registry/packs/place/artifacts/location.Space.entity.json"
        )),
        entity(include_str!(
            "../../../registry/core/artifacts/identity.BusinessUnit.entity.json"
        )),
    ]
    .map(bare);
    for ty in &mut types {
        ty.links.retain(|role| role.id.as_str() == "parent");
    }
    new_cell(types.to_vec())
}

fn create(ty: &str, id: &str) -> FactWrite {
    put_fact(fk(ty, id), ABSENT, JsonObject::new())
}

fn edge(ty: &str, source: &str, target: &str) -> LinkKey {
    LinkKey::new(fk(ty, source), "parent", fk(ty, target))
}

fn add(key: LinkKey) -> LinkWrite {
    add_link(key, ABSENT, JsonObject::new())
}

fn remove(cell: &Cell, key: &LinkKey) -> LinkWrite {
    remove_link(key.clone(), cell.load_link(key).unwrap().version)
}

fn linked(cell: &Cell, key: &LinkKey) -> bool {
    cell.load_link(key).unwrap().exists()
}

fn read(cell: &Cell, key: FactKey) -> FactExpectation {
    FactExpectation {
        expected: cell.load(&key).unwrap().version,
        key,
    }
}

fn unauthorized(result: Result<CommitReceipt, CommitError<Infallible>>) {
    assert_eq!(result.unwrap_err(), CommitError::ObservationAuthorization);
}

fn cyclic(parents: [usize; 3]) -> bool {
    (0..3).any(|start| {
        let mut current = start;
        for _ in 0..3 {
            current = parents.get(current).copied().unwrap_or(3);
        }
        current < 3
    })
}

fn assert_hierarchy_history(ty: &str, proposals: &[[usize; 3]]) {
    let ids = ["a", "b", "c"];
    let mut cell = hierarchy();
    let mut current = [3; 3];
    let mut seeded = false;
    for &parents in proposals {
        let mut links = Vec::new();
        for (i, source) in ids.into_iter().enumerate() {
            if current[i] == parents[i] {
                continue;
            }
            if let Some(target) = ids.get(current[i]) {
                links.push(remove(&cell, &edge(ty, source, target)));
            }
            if let Some(target) = ids.get(parents[i]) {
                let key = edge(ty, source, target);
                links.push(add_link(
                    key.clone(),
                    cell.load_link(&key).unwrap().version,
                    JsonObject::new(),
                ));
            }
        }
        let writes = if seeded {
            vec![]
        } else {
            ids.map(|id| create(ty, id)).to_vec()
        };
        let before = cell.ledger().len();
        let result = cell.commit(commit_writes_and_links(writes, links));
        let admits = !cyclic(parents);
        if admits {
            assert!(
                result.is_ok(),
                "{ty}: {current:?} -> {parents:?}: {result:?}"
            );
            current = parents;
            seeded = true;
        } else {
            assert!(result.unwrap_err().to_string().contains("cycle"));
        }
        assert_eq!(
            cell.ledger().len(),
            before.saturating_add(usize::from(admits))
        );
        for (i, source) in ids.into_iter().enumerate() {
            assert_eq!(cell.load(&fk(ty, source)).unwrap().exists(), seeded);
            for (j, target) in ids.into_iter().enumerate() {
                assert_eq!(linked(&cell, &edge(ty, source, target)), current[i] == j);
            }
        }
    }
}

#[test]
fn hierarchy_admits_exactly_the_acyclic_final_parent_graphs() {
    for ty in HIERARCHIES {
        for mask in 0..64 {
            assert_hierarchy_history(ty, &[[mask & 3, (mask >> 2) & 3, mask >> 4]]);
        }
        assert_hierarchy_history(ty, &[[1, 2, 3], [1, 2, 0], [3, 2, 0]]);
    }
    hegel::Hegel::new(|tc| {
        let ty = tc.draw(gs::sampled_from(HIERARCHIES.to_vec()));
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(14));
        let steps: Vec<_> = (0..count)
            .map(|_| std::array::from_fn(|_| tc.draw(gs::integers::<usize>().max_value(3))))
            .collect();
        assert_hierarchy_history(ty, &steps);
    })
    .run();
}

#[test]
fn hierarchy_scope_traversal_and_fan_in() {
    let ty = HIERARCHIES[0];
    let mut remote = hierarchy();
    remote
        .commit(commit_writes(vec![create(ty, "remote")]))
        .unwrap();
    let mut cell = hierarchy();
    cell.commit(commit_writes(
        (0..=1102).map(|i| create(ty, &i.to_string())).collect(),
    ))
    .unwrap();
    let before = cell.ledger().len();
    let refusal = cell
        .commit(commit_links(vec![add(edge(ty, "0", "remote"))]))
        .unwrap_err();
    expect!["commit.dangling_link"].assert_eq(refusal.code());
    assert_eq!(cell.ledger().len(), before);
    for (fan_in, count) in [(false, 1000), (true, 1100)] {
        let mut cell = hierarchy();
        cell.commit(commit_writes(
            (0..=1102).map(|i| create(ty, &i.to_string())).collect(),
        ))
        .unwrap();
        for i in 0_i32..count {
            let target = if fan_in { 1100 } else { i.saturating_add(1) };
            cell.commit(commit_links(vec![add(edge(
                ty,
                &i.to_string(),
                &target.to_string(),
            ))]))
            .unwrap();
        }
        if fan_in {
            for (source, target) in [("1101", "1100"), ("1102", "1101")] {
                cell.commit(commit_links(vec![add(edge(ty, source, target))]))
                    .unwrap();
            }
        } else {
            assert_traversal_refusal(
                &mut cell,
                vec![],
                vec![add(edge(ty, "1001", "0"))],
                "budget",
            );
        }
    }
    let keys: Vec<_> = (0..80)
        .map(|i| format!("{i:04}{}", "x".repeat(4092)))
        .collect();
    assert_traversal_refusal(
        &mut hierarchy(),
        keys.iter().map(|id| create(ty, id)).collect(),
        keys.windows(2)
            .map(|pair| add(edge(ty, &pair[0], &pair[1])))
            .collect(),
        "byte budget",
    );
}

fn assert_traversal_refusal(
    cell: &mut Cell,
    writes: Vec<FactWrite>,
    links: Vec<LinkWrite>,
    detail: &str,
) {
    let before = cell.ledger().len();
    let error = cell
        .commit(commit_writes_and_links(writes, links))
        .unwrap_err();
    assert!(error.to_string().contains(detail));
    assert_eq!(error.code(), "commit.traversal_limit_exceeded");
    assert_eq!(error.category(), RefusalCategory::Limit);
    assert_eq!(cell.ledger().len(), before);
}

#[test]
fn required_owner_checks_final_graph_and_inherited_concrete_contract() {
    let brand = bare(entity(include_str!(
        "../../../registry/core/artifacts/party.Brand.entity.json"
    )));
    let mut cell = new_cell(vec![
        brand,
        j(r#"{"name":"party.Organization"}"#),
        j(r#"{"name":"acme.Brand","extends":"party.Brand"}"#),
    ]);
    let owner = |id| {
        LinkKey::new(
            fk("party.Brand", "brand"),
            "legal_entity",
            fk("party.Organization", id),
        )
    };
    let refusal = cell
        .commit(commit_writes(vec![create("acme.Brand", "brand")]))
        .unwrap_err();
    assert!(refusal.to_string().contains("required link `legal_entity`"));
    assert_eq!(cell.ledger(), []);
    let writes = vec![
        create("acme.Brand", "brand"),
        create("party.Organization", "one"),
        create("party.Organization", "two"),
    ];
    cell.commit(commit_writes_and_links(writes, vec![add(owner("one"))]))
        .unwrap();
    let removal = remove(&cell, &owner("one"));
    let refusal = cell
        .commit(commit_links(vec![removal.clone()]))
        .unwrap_err();
    assert!(refusal.to_string().contains("required link `legal_entity`"));
    assert_eq!(cell.ledger().len(), 1);
    assert!(linked(&cell, &owner("one")));
    cell.commit(commit_links(vec![removal, add(owner("two"))]))
        .unwrap();
}

#[test]
fn unrelated_same_name_relations_do_not_form_a_commit_cycle() {
    let mut cell = new_cell(j(r#"[
        {"name":"test.A","links":[{"id":"parent","target":"test.B","acyclic":true,"cardinality":{"to":"one","from":"many"}}]},
        {"name":"test.B","links":[{"id":"parent","target":"test.A","acyclic":true,"cardinality":{"to":"one","from":"many"}}]}
    ]"#));
    let a = fk("test.A", "a");
    let b = fk("test.B", "b");
    let links = vec![
        add(LinkKey::new(a.clone(), "parent", b.clone())),
        add(LinkKey::new(b, "parent", a)),
    ];
    cell.commit(commit_writes_and_links(
        vec![create("test.A", "a"), create("test.B", "b")],
        links,
    ))
    .unwrap();
}

fn commit_sealed(
    cell: &mut Cell,
    (commit, authority): Sealed,
) -> Result<CommitReceipt, CommitError<Infallible>> {
    cell.commit_observed(commit, authority)
}

#[test]
fn source_ownership_seals_edges_pending_resolution_and_adoption() {
    let types = jv::<Vec<ObjectTypeDef>>(json!([
        {"name":"party.Brand","properties":[{"id":"name","type":{"kind":"text"}}],
         "links":[{"id":"legal_entity","target":"party.Organization","cardinality":{"to":"one","from":"many","required":true}}]},
        {"name":"party.Organization"},
        {"name":SOURCE_OWNERSHIP_TYPE,"properties":[{"id":"owner","type":{"kind":"json-ext"}}]},
        {"name":"norn.PendingLinks","properties":[{"id":"links","type":{"kind":"json-ext"}}]}
    ]));
    let catalog = TypeCatalog::new(&types);
    let source = fk("party.Brand", "brand");
    let marker = fk(SOURCE_OWNERSHIP_TYPE, "party.Brand/brand");
    let pending = fk("norn.PendingLinks", "party.Organization/missing");
    let org = |id| fk("party.Organization", id);
    let edge = |id| LinkKey::new(source.clone(), "legal_entity", org(id));
    let values = |name| rec(json!({"name":name}));
    let provenance: InstanceProvenance =
        j(r#"{"source":{"system":"erpnext","record":"Brand/brand"},
        "mappingVersion":"erpnext.brand@1","recordedAt":"2026-10-14T00:00:00Z"}"#);
    let turn = main_turn("observe/brand", 1000);
    let prepare = |cell: &Cell, name, provenance| {
        let slice = load_slice(cell, [source.clone(), tombstone_key(&source)]).unwrap();
        prepare_observed_snapshot(
            &catalog,
            &slice,
            &turn,
            observed_snapshot(&source, &values(name), &[], provenance),
        )
        .unwrap()
        .into_parts()
    };
    let seal = |(commit, mut authority): Sealed, id| {
        authority
            .seal_link_intent(
                &catalog,
                &source,
                "legal_entity",
                Some(&org(id)),
                &commit.links,
            )
            .unwrap();
        (commit, authority)
    };
    let owner =
        norn_ir::runtime::encode(&ObservedSourceOwner::from_provenance(&provenance)).unwrap();
    let witness = put_fact(
        marker.clone(),
        ABSENT,
        JsonObject::from([("owner".into(), owner)]),
    );
    let orgs = ["one", "two"].map(|id| create("party.Organization", id));
    let mut cell = new_cell(types.clone());
    let (mut commit, authority) = prepare(&cell, "Original", &provenance);
    commit.writes.extend(orgs.clone());
    commit.links.push(add(edge("one")));
    commit.writes.push(witness.clone());
    let (commit, authority) = seal((commit, authority), "one");
    let mut unbacked = commit.clone();
    unbacked.writes.retain(|write| write.key != marker);
    unauthorized(cell.commit_observed(unbacked, authority.clone()));
    cell.commit_observed(commit, authority).unwrap();
    for name in ["Original", "Changed"] {
        let (mut commit, authority) = prepare(&cell, name, &provenance);
        commit.links.push(remove(&cell, &edge("one")));
        unauthorized(cell.commit_observed(commit, authority));
        assert_eq!(cell.ledger().len(), 1);
        assert!(linked(&cell, &edge("one")));
    }
    let delete =
        |cell: &Cell, key: &FactKey| delete_fact(key.clone(), cell.load(key).unwrap().version);
    let replace = |cell: &Cell, provenance| {
        let (mut commit, authority) = prepare(cell, "Original", provenance);
        commit
            .links
            .extend([remove(cell, &edge("one")), add(edge("two"))]);
        seal((commit, authority), "two")
    };
    unauthorized(cell.commit(commit_writes(vec![delete(&cell, &marker)])));
    unauthorized(cell.commit(commit_links(vec![
        remove(&cell, &edge("one")),
        add(edge("two")),
    ])));
    let mut foreign_source = provenance.clone();
    foreign_source.source.system = "foreign-source".into();
    let mut foreign_mapping = provenance.clone();
    foreign_mapping.mapping_version = norn_ir::provenance::MappingVersion("foreign.brand@1".into());
    for foreign in [&foreign_source, &foreign_mapping] {
        let sealed = replace(&cell, foreign);
        unauthorized(commit_sealed(&mut cell, sealed));
        assert_eq!(cell.ledger().len(), 1);
    }
    let (commit, authority) = replace(&cell, &provenance);
    let mut altered = commit.clone();
    altered.links[1].mutation = LinkMutation::Remove;
    unauthorized(cell.commit_observed(altered, authority.clone()));
    cell.commit_observed(commit, authority).unwrap();

    let pending_write = |provenance| {
        let entry = norn_ir::runtime_object! {
            "status" => "PENDING", "required" => true, "sourceType" => "party.Brand", "sourceKey" => "brand",
            "link" => "legal_entity", "targetType" => "party.Organization", "targetKey" => "missing",
            "provenance" => norn_ir::runtime::encode(provenance).unwrap(),
        };
        put_fact(
            pending.clone(),
            ABSENT,
            JsonObject::from([("links".into(), RuntimeValue::Array(vec![entry]))]),
        )
    };
    let seal_pending = |cell: &Cell, (commit, mut authority): Sealed| {
        let old = load_slice(cell, [pending.clone()]).unwrap();
        authority
            .seal_pending_link_changes(&old, &commit.writes)
            .unwrap();
        (commit, authority)
    };
    unauthorized(cell.commit(commit_writes(vec![pending_write(&provenance)])));
    for (prov, sealed) in [(&provenance, false), (&foreign_source, true)] {
        let (mut commit, authority) = prepare(&cell, "Original", prov);
        commit.writes.push(pending_write(prov));
        let pair = if sealed {
            seal_pending(&cell, (commit, authority))
        } else {
            (commit, authority)
        };
        unauthorized(commit_sealed(&mut cell, pair));
    }
    for resolving in [false, true] {
        let (mut commit, authority) = prepare(&cell, "Original", &provenance);
        if resolving {
            commit.writes.extend([
                create("party.Organization", "missing"),
                delete(&cell, &pending),
            ]);
            commit.links.push(add(edge("missing")));
        } else {
            commit.writes.push(pending_write(&provenance));
            commit.links.push(remove(&cell, &edge("two")));
        }
        let sealed = seal_pending(&cell, seal((commit, authority), "missing"));
        commit_sealed(&mut cell, sealed).unwrap();
    }
    assert!(!cell.load(&pending).unwrap().exists());
    assert!(linked(&cell, &edge("missing")));

    let mut authored = new_cell(types.clone());
    let mut writes = orgs.to_vec();
    writes.push(put_fact(source.clone(), ABSENT, values("Original")));
    authored
        .commit(commit_writes_and_links(writes, vec![add(edge("one"))]))
        .unwrap();
    for name in ["Original", "Foreign changed"] {
        let (mut commit, authority) = prepare(&authored, name, &provenance);
        commit.writes.push(witness.clone());
        unauthorized(authored.commit_observed(commit, authority));
        assert_eq!(authored.ledger().len(), 1);
        assert!(!authored.load(&marker).unwrap().exists());
    }
    unauthorized(authored.commit(commit_writes(vec![witness.clone()])));
    let mut absent = new_cell(types.clone());
    let (mut commit, authority) = prepare(&absent, "Original", &provenance);
    commit.writes.retain(|write| write.key != source);
    commit.reads.push(read(&absent, source.clone()));
    commit.writes.push(witness);
    unauthorized(absent.commit_observed(commit, authority));
    let sealed = replace(&authored, &provenance);
    unauthorized(commit_sealed(&mut authored, sealed));
    authored
        .commit(commit_links(vec![
            remove(&authored, &edge("one")),
            add(edge("two")),
        ]))
        .unwrap();
}

const SOURCE: &str = "test.Source";
const TARGET: &str = "test.Target";

fn claim_fixture(many: bool) -> (Vec<ObjectTypeDef>, Cell, ObservedLinkClaim) {
    let mut types: Vec<ObjectTypeDef> = j(r#"[
        {"name":"test.Source","links":[{"id":"target","target":"test.Target","cardinality":{"to":"one","from":"many"}}]},
        {"name":"test.Target"},{"name":"test.ClaimAlias","extends":"norn.ObservedLinkClaim"}
    ]"#);
    if many {
        types[0].links[0].cardinality.to = Multiplicity::Many;
    }
    types.push(entity(include_str!(
        "../../../registry/core/artifacts/norn.ObservedLinkClaim.entity.json"
    )));
    let mut cell = new_cell(types.clone());
    cell.commit(commit_writes(vec![
        create(SOURCE, "one"),
        create(TARGET, "two"),
        create(TARGET, "other"),
    ]))
    .unwrap();
    let claim = ObservedLinkClaim {
        observation_id: "bundle:first".into(),
        source_scope: "synthetic".into(),
        source_type: ObjectTypeName(SOURCE.into()),
        source_key: "one".into(),
        role: norn_ir::LinkId("target".into()),
        target: Some(ObservedLinkTarget {
            object_type: ObjectTypeName(TARGET.into()),
            key: "two".into(),
        }),
        provenance: j(r#"{"source":{"system":"synthetic-a","record":"rows/one"},
            "mappingVersion":"synthetic.mapping@1","transform":"row.target","recordedAt":"2026-11-03T00:00:00Z"}"#),
        supersedes: BTreeSet::new(),
    };
    (types, cell, claim)
}

fn claim_key(claim: &ObservedLinkClaim) -> FactKey {
    fk(OBSERVED_LINK_CLAIM_TYPE, &claim.id().unwrap())
}
fn claim_edge(target: &str) -> LinkKey {
    LinkKey::new(fk(SOURCE, "one"), "target", fk(TARGET, target))
}

fn evidence(
    catalog: &TypeCatalog<'_>,
    cell: &Cell,
    claim: &ObservedLinkClaim,
    sealed: &mut Sealed,
    seal: bool,
) {
    let slice = load_slice(cell, [claim_key(claim)]).unwrap();
    let turn = main_turn(&claim.observation_id, 0);
    prepare_observed_link_claim_snapshot(catalog, &slice, &turn, claim)
        .unwrap()
        .append_to(&mut sealed.0, &mut sealed.1)
        .unwrap();
    if seal {
        seal_claim(catalog, cell, claim, sealed);
    }
}

fn seal_claim(
    catalog: &TypeCatalog<'_>,
    cell: &Cell,
    claim: &ObservedLinkClaim,
    sealed: &mut Sealed,
) {
    sealed
        .1
        .seal_observed_link_claim(catalog, claim, read(cell, fk(SOURCE, "one")), &sealed.0)
        .unwrap();
}

fn propose(cell: &Cell, links: Vec<LinkWrite>) -> Sealed {
    (
        CellCommit {
            reads: vec![read(cell, fk(SOURCE, "one"))],
            links,
            ..CellCommit::empty()
        },
        ObservationAuthorization::empty(),
    )
}

fn claim_commit(
    catalog: &TypeCatalog<'_>,
    cell: &Cell,
    claim: &ObservedLinkClaim,
    values: JsonObject,
) -> Sealed {
    let target = claim.target.as_ref().unwrap();
    let mut key = claim_edge(&target.key);
    key.target.object_type = target.object_type.clone();
    let state = cell.load_link(&key).unwrap();
    let links = if state.exists() {
        vec![]
    } else {
        vec![add_link(key, state.version, values)]
    };
    let mut sealed = propose(cell, links);
    let read = sealed.0.reads[0].clone();
    assert!(
        sealed
            .1
            .seal_observed_link_claim(catalog, claim, read, &sealed.0)
            .is_err()
    );
    evidence(catalog, cell, claim, &mut sealed, true);
    sealed
}

fn publish(catalog: &TypeCatalog<'_>, cell: &mut Cell, claim: &ObservedLinkClaim) {
    let sealed = claim_commit(catalog, cell, claim, JsonObject::new());
    commit_sealed(cell, sealed).unwrap();
}

fn successor(old: &ObservedLinkClaim, id: &str, target: Option<&str>) -> ObservedLinkClaim {
    let mut claim = old.clone();
    claim.observation_id = id.into();
    claim.target = target.map(|key| ObservedLinkTarget {
        object_type: ObjectTypeName(TARGET.into()),
        key: key.into(),
    });
    claim.supersedes = [old.id().unwrap()].into();
    claim
}

fn replace_claim(
    catalog: &TypeCatalog<'_>,
    cell: &Cell,
    next: &ObservedLinkClaim,
    target: &str,
    previous: &[&ObservedLinkClaim],
) -> Sealed {
    let mut sealed = claim_commit(catalog, cell, next, JsonObject::new());
    sealed.0.links.push(remove(cell, &claim_edge(target)));
    for claim in previous {
        evidence(catalog, cell, claim, &mut sealed, false);
    }
    for claim in previous {
        seal_claim(catalog, cell, claim, &mut sealed);
    }
    sealed
}

#[test]
fn claim_convergence_endpoint_validation_and_forgery() {
    let (types, mut cell, claim) = claim_fixture(false);
    let catalog = TypeCatalog::new(&types);
    for (ty, key, wrong_type) in [(SOURCE, "one", true), (TARGET, "missing", false)] {
        let mut claim = claim.clone();
        claim.target = Some(ObservedLinkTarget {
            object_type: ObjectTypeName(ty.into()),
            key: key.into(),
        });
        let (commit, authority) = claim_commit(&catalog, &cell, &claim, JsonObject::new());
        let edge = commit.links[0].key.clone();
        let error = cell.commit_observed(commit, authority).unwrap_err();
        if wrong_type {
            assert!(matches!(error, CommitError::LinkTarget { .. }));
        } else {
            assert!(matches!(error, CommitError::DanglingLink { .. }));
        }
        assert!(!cell.load(&claim_key(&claim)).unwrap().exists() && !linked(&cell, &edge));
        assert_eq!(cell.ledger().len(), 1);
    }
    let (commit, authority) = claim_commit(&catalog, &cell, &claim, JsonObject::new());
    unauthorized(cell.commit(commit.clone()));
    unauthorized(cell.commit(commit_writes(vec![put_fact(
        fk("test.ClaimAlias", "forged"),
        ABSENT,
        claim.values().unwrap(),
    )])));
    let mut forged = commit.clone();
    forged.links[0].key.target = fk(TARGET, "other");
    unauthorized(cell.commit_observed(forged, authority.clone()));

    let key = claim_key(&claim);
    let generic = |cell: &Cell, key: &FactKey, claim: &ObservedLinkClaim| {
        let slice = load_slice(cell, [key.clone()]).unwrap();
        let values = claim.values().unwrap();
        let snapshot = observed_snapshot(key, &values, &[], &claim.provenance);
        prepare_observed_snapshot(
            &catalog,
            &slice,
            &main_turn(&claim.observation_id, 0),
            snapshot,
        )
        .unwrap()
        .into_parts()
    };
    for key in [fk(OBSERVED_LINK_CLAIM_TYPE, "forged-identity"), key.clone()] {
        let sealed = generic(&cell, &key, &claim);
        unauthorized(commit_sealed(&mut cell, sealed));
        assert!(!cell.load(&key).unwrap().exists());
    }
    cell.commit_observed(commit, authority).unwrap();
    let original = cell.load(&key).unwrap();
    assert_eq!(original.values, Some(claim.values().unwrap()));
    let mut second = claim.clone();
    second.observation_id = "different-evidence".into();
    let sealed = generic(&cell, &key, &second);
    unauthorized(commit_sealed(&mut cell, sealed));
    assert_eq!(cell.load(&key).unwrap(), original);
    let replay = claim_commit(&catalog, &cell, &claim, JsonObject::new());
    assert_eq!(replay.0.writes, []);
    commit_sealed(&mut cell, replay).unwrap();
    second.provenance.source.system = "synthetic-b".into();
    let corroboration = claim_commit(&catalog, &cell, &second, JsonObject::new());
    assert_eq!(corroboration.0.links, []);
    commit_sealed(&mut cell, corroboration).unwrap();
    assert!(cell.load(&claim_key(&second)).unwrap().exists());
}

#[test]
fn claim_extension_defaults_are_sealed_and_require_migration_when_changed() {
    use norn_checker::{EntityContext, EntityModel, check_entity_model};
    let (types, cell, claim) = claim_fixture(false);
    let mut extension: ObjectTypeExtension =
        j(r#"{"namespace":"demo","target":"norn.ObservedLinkClaim",
        "properties":[{"id":"demo__note","type":{"kind":"text"},"default":"reviewed"}]}"#);
    let diagnostics = check_entity_model(
        &EntityModel {
            interfaces: &[],
            object_types: &[],
            extensions: std::slice::from_ref(&extension),
        },
        &EntityContext {
            catalog: &[],
            registry: &BTreeSet::new(),
            tenant: None,
            base: EntityModel {
                interfaces: &[],
                object_types: &types,
                extensions: &[],
            },
        },
    );
    assert!(diagnostics.is_empty(), "{diagnostics:#?}");
    let catalog = TypeCatalog::new(&types).with_extensions([&extension]);
    let mut resolved = types.clone();
    resolved
        .last_mut()
        .unwrap()
        .properties
        .extend(extension.properties.clone());
    let mut cell = cell.with_types(resolved);
    publish(&catalog, &mut cell, &claim);
    let key = claim_key(&claim);
    let original = cell.load(&key).unwrap();
    assert_eq!(
        original.values.as_ref().unwrap()["demo__note"],
        RuntimeValue::from("reviewed")
    );
    let sealed = claim_commit(&catalog, &cell, &claim, JsonObject::new());
    assert_eq!(sealed.0.writes, []);
    commit_sealed(&mut cell, sealed).unwrap();
    extension.properties[0].default = Some(j(r#""changed""#));
    let evolved = TypeCatalog::new(&types).with_extensions([&extension]);
    let slice = load_slice(&cell, [key.clone()]).unwrap();
    assert!(
        prepare_observed_link_claim_snapshot(
            &evolved,
            &slice,
            &main_turn(&claim.observation_id, 0),
            &claim
        )
        .is_err()
    );
    assert_eq!(cell.load(&key).unwrap(), original);
}

#[test]
fn claim_withdrawal_checks_standing_and_scope() {
    for many in [false, true] {
        let (types, mut cell, old) = claim_fixture(many);
        let catalog = TypeCatalog::new(&types);
        publish(&catalog, &mut cell, &old);
        let before = cell.ledger().len();
        let original = cell.load(&claim_key(&old)).unwrap();
        assert_eq!(original.values, Some(old.values().unwrap()));
        let mut unsealed = claim_commit(&catalog, &cell, &old, JsonObject::new());
        unsealed.0.links.push(remove(&cell, &claim_edge("two")));
        unauthorized(commit_sealed(&mut cell, unsealed));
        let next = successor(&old, "bundle:successor", Some("other"));
        let mut foreign = next.clone();
        foreign.source_scope = "another connector".into();
        let sealed = replace_claim(&catalog, &cell, &foreign, "two", &[&old]);
        unauthorized(commit_sealed(&mut cell, sealed));
        assert_eq!(cell.ledger().len(), before);
        assert!(linked(&cell, &claim_edge("two")) && !linked(&cell, &claim_edge("other")));
        assert!(!cell.load(&claim_key(&foreign)).unwrap().exists());
        let sealed = replace_claim(&catalog, &cell, &next, "two", &[&old]);
        commit_sealed(&mut cell, sealed).unwrap();
        assert!(!linked(&cell, &claim_edge("two")) && linked(&cell, &claim_edge("other")));
        assert_eq!(cell.load(&claim_key(&old)).unwrap(), original);
    }
    let (types, mut cell, first) = claim_fixture(true);
    let catalog = TypeCatalog::new(&types);
    let mut corroboration = first.clone();
    corroboration.source_scope = "another connector".into();
    corroboration.observation_id = "bundle:corroboration".into();
    for claim in [&first, &corroboration] {
        publish(&catalog, &mut cell, claim);
    }
    let moved = successor(&first, "bundle:moved", Some("other"));
    let refused = replace_claim(&catalog, &cell, &moved, "two", &[&first, &corroboration]);
    unauthorized(commit_sealed(&mut cell, refused));
    assert!(linked(&cell, &claim_edge("two")));
    publish(&catalog, &mut cell, &moved);
    let withdrawn = successor(&corroboration, "bundle:withdrawn", Some("other"));
    let mut sealed = claim_commit(&catalog, &cell, &withdrawn, JsonObject::new());
    sealed.0.links.push(remove(&cell, &claim_edge("two")));
    for claim in [&first, &moved, &corroboration] {
        evidence(&catalog, &cell, claim, &mut sealed, false);
    }
    for claim in [&first, &corroboration] {
        seal_claim(&catalog, &cell, claim, &mut sealed);
    }
    commit_sealed(&mut cell, sealed).unwrap();
    assert!(!linked(&cell, &claim_edge("two")) && linked(&cell, &claim_edge("other")));
}

#[test]
fn clearing_claims_requires_backing_even_on_links_without_defaults() {
    for (backed, no_default) in [(false, false), (true, false), (true, true)] {
        let (mut types, cell, old) = claim_fixture(false);
        if no_default {
            types[0].links[0].properties = j(r#"[{"id":"note","type":{"kind":"date"}}]"#);
        }
        let catalog = TypeCatalog::new(&types);
        let mut cell = cell.with_types(types.clone());
        let key = claim_edge("two");
        if !backed || no_default {
            let values = if no_default {
                rec(json!({"note":"2026-11-05"}))
            } else {
                JsonObject::new()
            };
            cell.commit(commit_links(vec![add_link(key.clone(), ABSENT, values)]))
                .unwrap();
        }
        if no_default {
            assert!(
                catalog
                    .effective_link_values(&old.source_type, old.role.as_str(), &JsonObject::new())
                    .is_err()
            );
        }
        if backed {
            publish(&catalog, &mut cell, &old);
        }
        let clear = successor(&old, "bundle:clear", None);
        let mut sealed = propose(&cell, vec![remove(&cell, &key)]);
        evidence(&catalog, &cell, &clear, &mut sealed, false);
        if backed {
            evidence(&catalog, &cell, &old, &mut sealed, true);
        }
        if !no_default {
            seal_claim(&catalog, &cell, &clear, &mut sealed);
        }
        let result = commit_sealed(&mut cell, sealed);
        if backed {
            result.unwrap();
        } else {
            unauthorized(result);
        }
        assert_eq!(linked(&cell, &key), !backed);
    }
    let (mut types, cell, claim) = claim_fixture(false);
    types[0].links[0].properties = j(r#"[{"id":"note","type":{"kind":"text"},"default":"plain"}]"#);
    let catalog = TypeCatalog::new(&types);
    let mut cell = cell.with_types(types.clone());
    for value in ["forged", "plain"] {
        let sealed = claim_commit(&catalog, &cell, &claim, rec(json!({"note":value})));
        let result = commit_sealed(&mut cell, sealed);
        if value == "plain" {
            result.unwrap();
        } else {
            unauthorized(result);
        }
    }
}

#[test]
fn retained_evidence_cannot_reverse_a_newer_claim() {
    for mode in [
        "reverse",
        "merge",
        "append",
        "unordered",
        "ordered",
        "fresh",
    ] {
        let (types, mut cell, mut old) = claim_fixture(true);
        let catalog = TypeCatalog::new(&types);
        let stale = claim_edge("two");
        let current = claim_edge("other");
        if mode == "fresh" {
            cell.commit(commit_links(vec![add(current.clone())]))
                .unwrap();
            old.observation_id = "bundle:fresh".into();
            old.target.as_mut().unwrap().key = "other".into();
            let retained = successor(&old, "bundle:retained", Some("two"));
            publish(&catalog, &mut cell, &retained);
            let mut sealed = claim_commit(&catalog, &cell, &old, JsonObject::new());
            sealed.0.links.push(remove(&cell, &current));
            evidence(&catalog, &cell, &retained, &mut sealed, false);
            seal_claim(&catalog, &cell, &old, &mut sealed);
            assert!(!sealed.1.validates(&sealed.0));
            unauthorized(commit_sealed(&mut cell, sealed));
            assert!(linked(&cell, &current));
            continue;
        }
        publish(&catalog, &mut cell, &old);
        let next = successor(&old, "bundle:successor", Some("other"));
        let sealed = replace_claim(&catalog, &cell, &next, "two", &[&old]);
        commit_sealed(&mut cell, sealed).unwrap();
        let before = cell.ledger().len();
        let ordered = mode == "ordered";
        let sealed = match mode {
            "ordered" | "unordered" => {
                let mut latest = successor(&next, "bundle:latest", Some("two"));
                if !ordered {
                    latest.supersedes.clear();
                }
                let previous = if ordered {
                    vec![&old, &next]
                } else {
                    vec![&next]
                };
                replace_claim(&catalog, &cell, &latest, "other", &previous)
            }
            _ => {
                let mut links = vec![add_link(
                    stale.clone(),
                    cell.load_link(&stale).unwrap().version,
                    JsonObject::new(),
                )];
                if mode == "reverse" {
                    links.push(remove(&cell, &current));
                }
                let mut sealed = propose(&cell, links);
                evidence(&catalog, &cell, &old, &mut sealed, true);
                if mode == "reverse" {
                    evidence(&catalog, &cell, &next, &mut sealed, true);
                } else {
                    assert!(sealed.1.validates(&sealed.0));
                    if mode == "merge" {
                        let mut part = propose(&cell, vec![]);
                        evidence(&catalog, &cell, &next, &mut part, true);
                        sealed.0.reads.extend(part.0.reads.into_iter().skip(1));
                        sealed.1.merge(part.1);
                        assert!(!sealed.1.validates(&sealed.0));
                    } else {
                        evidence(&catalog, &cell, &next, &mut sealed, false);
                    }
                }
                sealed
            }
        };
        let result = commit_sealed(&mut cell, sealed);
        if ordered {
            result.unwrap();
        } else {
            unauthorized(result);
            assert_eq!(cell.ledger().len(), before);
        }
        assert_eq!(linked(&cell, &stale), ordered, "{mode}");
        assert_eq!(linked(&cell, &current), !ordered, "{mode}");
    }
}
