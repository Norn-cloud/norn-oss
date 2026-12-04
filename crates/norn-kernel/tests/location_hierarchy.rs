#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test fixtures"
)]

//! Registry-declared hierarchy roles obey final-graph and cell-scope admission.

use crate::support::{
    add_link, commit_links, commit_writes, commit_writes_and_links, delete_fact, main_turn,
    put_fact, remove_link,
};
use norn_ir::ObjectTypeDef;
use norn_kernel::cell_host::JsonObject;
use norn_kernel::{
    CellCommit, CellHost, Command, FactKey, FactVersion, FactWrite, LinkKey, LinkMutation,
    LinkWrite,
};
use norn_testkit::cell_host::MemoryCell;
use norn_testkit::hegel::{self, generators as gs};
use serde_json::Value;

type Cell = MemoryCell<String, JsonObject, JsonObject>;

fn cell() -> Cell {
    let types = [
        include_str!("../../../registry/packs/place/artifacts/location.Region.entity.json"),
        include_str!("../../../registry/packs/place/artifacts/location.Space.entity.json"),
        include_str!("../../../registry/core/artifacts/identity.BusinessUnit.entity.json"),
    ]
    .into_iter()
    .map(|raw| {
        let envelope: Value = serde_json::from_str(raw).expect("registry JSON");
        let mut ty: ObjectTypeDef =
            serde_json::from_value(envelope["payload"]["objectType"].clone())
                .expect("registry type");
        // Isolate topology here. Full scalar/interface admission is exercised
        // by norn-ontology's registry_tree and location_hierarchy suites.
        ty.properties.clear();
        ty.identity.clear();
        ty.implements.clear();
        ty.links.retain(|link| link.id.as_str() == "parent");
        ty
    })
    .collect();
    MemoryCell::new(|command: &Command<JsonObject>| command.payload.clone()).with_types(types)
}

fn create(ty: &str, id: &str) -> FactWrite {
    put_fact(FactKey::new(ty, id), FactVersion::ABSENT, JsonObject::new())
}

fn edge(ty: &str, source: &str, target: &str) -> LinkWrite {
    add_link(
        LinkKey::new(FactKey::new(ty, source), "parent", FactKey::new(ty, target)),
        FactVersion::ABSENT,
        JsonObject::new(),
    )
}

/// A commit whose only changes are `writes`.
fn writes_commit<E, C, T>(writes: Vec<FactWrite>) -> CellCommit<E, C, T> {
    commit_writes(writes)
}

/// A commit whose only changes are `links`.
fn links_commit<E, C, T>(links: Vec<LinkWrite>) -> CellCommit<E, C, T> {
    commit_links(links)
}

/// Whether a commit was refused for lacking observation authority.
fn unauthorized<R, E>(result: &Result<R, norn_kernel::CommitError<E>>) -> bool {
    matches!(
        result,
        Err(norn_kernel::CommitError::ObservationAuthorization)
    )
}

/// A parent index of 3 denotes a root. Following three edges in this
/// three-node graph either reaches a root or revisits a node.
fn cyclic(parents: [usize; 3]) -> bool {
    (0..3).any(|start| {
        let mut current = start;
        let mut seen = [false; 3];
        while let Some(&next) = parents.get(current) {
            if seen[current] {
                return true;
            }
            seen[current] = true;
            current = next;
        }
        false
    })
}

fn assert_hierarchy_history(ty: &str, proposals: &[[usize; 3]]) {
    let ids = ["a", "b", "c"];
    let mut cell = cell();
    let mut current = [3; 3];
    let mut seeded = false;
    for &parents in proposals {
        let before = cell.ledger().len();
        let mut links = Vec::new();
        for (index, (&old, &new)) in current.iter().zip(&parents).enumerate() {
            if old == new {
                continue;
            }
            let source = ids[index];
            if let Some(target) = ids.get(old) {
                let key = edge(ty, source, target).key;
                let expected = cell.load_link(&key).expect("old edge").version;
                links.push(remove_link(key, expected));
            }
            if let Some(target) = ids.get(new) {
                let mut addition = edge(ty, source, target);
                addition.expected = cell.load_link(&addition.key).expect("new edge").version;
                links.push(addition);
            }
        }
        let writes = if seeded {
            vec![]
        } else {
            ids.map(|id| create(ty, id)).to_vec()
        };
        let result = cell.commit(commit_writes_and_links(writes, links));
        if cyclic(parents) {
            assert!(
                result
                    .expect_err("the proposed final graph has a cycle")
                    .to_string()
                    .contains("cycle")
            );
            assert_eq!(cell.ledger().len(), before);
        } else {
            assert!(
                result.is_ok(),
                "{ty}: {current:?} -> {parents:?}: {result:?}"
            );
            assert_eq!(cell.ledger().len(), before.saturating_add(1));
            current = parents;
            seeded = true;
        }
        for (index, source) in ids.into_iter().enumerate() {
            assert_eq!(
                cell.load(&FactKey::new(ty, source))
                    .expect("source")
                    .exists(),
                seeded
            );
            for (target_index, target) in ids.into_iter().enumerate() {
                let key = edge(ty, source, target).key;
                assert_eq!(
                    cell.load_link(&key).expect("edge state").exists(),
                    current[index] == target_index
                );
            }
        }
    }
}

#[test]
fn hierarchy_admits_exactly_the_acyclic_final_parent_graphs() {
    for ty in ["location.Region", "location.Space", "identity.BusinessUnit"] {
        for a in 0..=3 {
            for b in 0..=3 {
                for c in 0..=3 {
                    assert_hierarchy_history(ty, &[[a, b, c]]);
                }
            }
        }
        // Commit a chain, refuse a cycle, then accept the same back edge
        // once an old edge is removed in the same commit.
        assert_hierarchy_history(ty, &[[1, 2, 3], [1, 2, 0], [3, 2, 0]]);
    }
    hegel::Hegel::new(|tc| {
        let ty = tc.draw(gs::sampled_from(vec![
            "location.Region",
            "location.Space",
            "identity.BusinessUnit",
        ]));
        let count = tc.draw(gs::integers::<usize>().min_value(1).max_value(14));
        let proposals: Vec<_> = (0..count)
            .map(|_| std::array::from_fn(|_| tc.draw(gs::integers::<usize>().max_value(3))))
            .collect();
        assert_hierarchy_history(ty, &proposals);
    })
    .run();
}

#[test]
fn hierarchy_remote_cell_target_cannot_be_linked_and_missing_parents_admit() {
    let ty = "location.Region";
    let mut local = cell();
    let mut remote = cell();
    local
        .commit(writes_commit(vec![create(ty, "local")]))
        .expect("missing parent is allowed");
    remote
        .commit(writes_commit(vec![create(ty, "remote")]))
        .expect("remote scope has its own parent");
    let before = local.ledger().len();
    let refusal = local
        .commit(links_commit(vec![edge(ty, "local", "remote")]))
        .expect_err("another cell's target is not a local endpoint");
    assert_eq!(refusal.code(), "commit.dangling_link");
    assert_eq!(local.ledger().len(), before);
}

#[test]
fn hierarchy_traversal_budget_refuses_before_mutation() {
    let ty = "location.Region";
    let mut cell = cell();
    // Build a long, valid chain in independent commits; the final insertion
    // traverses more than the cumulative 1,000-record budget.
    cell.commit(writes_commit(
        (0..=1001).map(|i| create(ty, &i.to_string())).collect(),
    ))
    .expect("objects admit");
    for i in 0..1000 {
        cell.commit(links_commit(vec![edge(
            ty,
            &i.to_string(),
            &(i + 1).to_string(),
        )]))
        .expect("each forward append has a short traversal");
    }
    let before = cell.ledger().len();
    let refusal = cell
        .commit(links_commit(vec![edge(ty, "1001", "0")]))
        .expect_err("long traversal fails closed");
    assert!(refusal.to_string().contains("budget"));
    assert_eq!(refusal.code(), "commit.traversal_limit_exceeded");
    assert_eq!(refusal.category(), norn_kernel::RefusalCategory::Limit);
    assert_eq!(cell.ledger().len(), before);
}

#[test]
fn required_owner_checks_final_graph_and_inherited_concrete_contract() {
    let envelope: Value = serde_json::from_str(include_str!(
        "../../../registry/core/artifacts/party.Brand.entity.json"
    ))
    .expect("Brand");
    let mut brand: ObjectTypeDef =
        serde_json::from_value(envelope["payload"]["objectType"].clone()).expect("type");
    brand.properties.clear();
    brand.identity.clear();
    brand.implements.clear();
    let organization = serde_json::from_value(serde_json::json!({"name":"party.Organization"}))
        .expect("owner type");
    let subtype =
        serde_json::from_value(serde_json::json!({"name":"acme.Brand", "extends":"party.Brand"}))
            .expect("subtype");
    let mut cell: Cell = MemoryCell::new(|command: &Command<JsonObject>| command.payload.clone())
        .with_types(vec![brand, organization, subtype]);
    let refusal = cell
        .commit(writes_commit(vec![create("acme.Brand", "brand")]))
        .expect_err("ownerless inherited Brand refuses");
    assert!(refusal.to_string().contains("required link `legal_entity`"));
    assert_eq!(cell.ledger(), []);
    let owner = |id| LinkWrite {
        // A base-type spelling still uses the concrete subtype's contract.
        key: LinkKey::new(
            FactKey::new("party.Brand", "brand"),
            "legal_entity",
            FactKey::new("party.Organization", id),
        ),
        expected: FactVersion::ABSENT,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    };
    cell.commit(commit_writes_and_links(
        vec![
            create("acme.Brand", "brand"),
            create("party.Organization", "one"),
            create("party.Organization", "two"),
        ],
        vec![owner("one")],
    ))
    .expect("atomic owned create admits");
    let before = cell.ledger().len();
    let mut remove = owner("one");
    remove.expected = cell.load_link(&remove.key).expect("owner").version;
    remove.mutation = LinkMutation::Remove;
    let refusal = cell
        .commit(links_commit(vec![remove.clone()]))
        .expect_err("last owner removal refuses");
    assert!(refusal.to_string().contains("required link `legal_entity`"));
    assert_eq!(cell.ledger().len(), before);
    assert!(
        cell.load_link(&remove.key)
            .expect("unchanged owner")
            .exists()
    );
    cell.commit(links_commit(vec![remove, owner("two")]))
        .expect("atomic replacement admits");
}

#[test]
fn hierarchy_high_fan_in_ancestor_uses_only_outgoing_role() {
    let ty = "location.Region";
    let mut cell = cell();
    cell.commit(writes_commit(
        (0..1100)
            .map(|i| create(ty, &format!("child-{i}")))
            .chain([
                create(ty, "ancestor"),
                create(ty, "middle"),
                create(ty, "leaf"),
            ])
            .collect(),
    ))
    .expect("objects");
    // Separate commits keep the per-turn topology proof within its budget.
    for i in 0..1100 {
        cell.commit(links_commit(vec![edge(
            ty,
            &format!("child-{i}"),
            "ancestor",
        )]))
        .expect("fan-in");
    }
    cell.commit(links_commit(vec![edge(ty, "middle", "ancestor")]))
        .expect("middle");
    cell.commit(links_commit(vec![edge(ty, "leaf", "middle")]))
        .expect("ancestor's unrelated incoming children consume no outgoing budget");
}

#[test]
fn hierarchy_same_commit_target_keys_spend_the_traversal_byte_budget() {
    let ty = "location.Region";
    let keys: Vec<_> = (0..80)
        .map(|i| format!("{i:04}{}", "x".repeat(4092)))
        .collect();
    let mut cell = cell();
    let refusal = cell
        .commit(commit_writes_and_links(
            keys.iter().map(|id| create(ty, id)).collect(),
            keys.windows(2)
                .map(|pair| edge(ty, &pair[0], &pair[1]))
                .collect(),
        ))
        .expect_err("new-node adjacency also spends the byte budget");
    assert!(refusal.to_string().contains("byte budget"));
    assert_eq!(refusal.code(), "commit.traversal_limit_exceeded");
    assert_eq!(refusal.category(), norn_kernel::RefusalCategory::Limit);
    assert_eq!(cell.ledger(), []);
}

#[test]
fn unrelated_same_name_relations_do_not_form_a_commit_cycle() {
    let types = serde_json::from_value::<Vec<ObjectTypeDef>>(serde_json::json!([
        {"name":"test.A", "links":[{"id":"parent","target":"test.B","acyclic":true,"cardinality":{"to":"one","from":"many"}}]},
        {"name":"test.B", "links":[{"id":"parent","target":"test.A","acyclic":true,"cardinality":{"to":"one","from":"many"}}]}
    ])).expect("independent relations");
    let mut cell: Cell =
        MemoryCell::new(|command: &Command<JsonObject>| command.payload.clone()).with_types(types);
    let mut ab = edge("test.A", "a", "b");
    ab.key.target.object_type = norn_ir::ObjectTypeName("test.B".to_owned());
    let mut ba = edge("test.B", "b", "a");
    ba.key.target.object_type = norn_ir::ObjectTypeName("test.A".to_owned());
    cell.commit(commit_writes_and_links(
        vec![create("test.A", "a"), create("test.B", "b")],
        vec![ab, ba],
    ))
    .expect("each declaring relation has one edge and no cycle");
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one atomic authority matrix checks both directions and unchanged reads"
)]
fn observed_link_authority_seals_changed_and_unchanged_sources_and_both_ownership_directions() {
    use norn_ir::provenance::{InstanceProvenance, MappingVersion, SourceRecordRef, UtcTimestamp};
    use norn_kernel::snapshot_observe::{
        ObservedSourceOwner, SOURCE_OWNERSHIP_TYPE, prepare_observed_snapshot, tombstone_key,
    };
    use norn_kernel::{TypeCatalog, load_slice};
    let types: Vec<ObjectTypeDef> = serde_json::from_value(serde_json::json!([
        {"name":"party.Brand", "properties":[{"id":"name","type":{"kind":"text"}}],
         "links":[{"id":"legal_entity","target":"party.Organization","cardinality":{"to":"one","from":"many","required":true}}]},
        {"name":"party.Organization"},
        {"name":SOURCE_OWNERSHIP_TYPE, "properties":[{"id":"owner","type":{"kind":"json-ext"}}]},
        {"name":"norn.PendingLinks", "properties":[{"id":"links","type":{"kind":"json-ext"}}]}
    ])).expect("types");
    let catalog = TypeCatalog::new(types.iter());
    let make_cell = || {
        ClaimCell::new(|command: &Command<JsonObject>| command.payload.clone())
            .with_types(types.clone())
    };
    let mut cell = make_cell();
    let source = FactKey::new("party.Brand", "brand");
    let marker = FactKey::new(SOURCE_OWNERSHIP_TYPE, "party.Brand/brand");
    let one = FactKey::new("party.Organization", "one");
    let two = FactKey::new("party.Organization", "two");
    let provenance = InstanceProvenance {
        source_fields: Vec::new(),
        markings: Vec::new(),
        source: SourceRecordRef::new("erpnext", "Brand/brand"),
        mapping_version: MappingVersion("erpnext.brand@1".to_owned()),
        transform: None,
        observed_at: None,
        recorded_at: UtcTimestamp("2026-10-14T00:00:00Z".to_owned()),
        upstream: Vec::new(),
    };
    let turn = main_turn("observe/brand".to_owned(), 1_000);
    let values = JsonObject::from([("name".to_owned(), "Original".into())]);
    let prepare = |cell: &ClaimCell, values: &JsonObject, provenance: &InstanceProvenance| {
        let slice = load_slice(cell, [source.clone(), tombstone_key(&source)]).expect("slice");
        prepare_observed_snapshot(
            &catalog,
            &slice,
            &turn,
            crate::support::observed_snapshot(&source, values, &[], provenance),
        )
        .expect("snapshot")
        .into_parts()
    };
    let link = |target: FactKey| {
        add_link(
            LinkKey::new(source.clone(), "legal_entity", target),
            FactVersion::ABSENT,
            JsonObject::new(),
        )
    };
    let owner_witness = put_fact(
        marker.clone(),
        FactVersion::ABSENT,
        JsonObject::from([(
            "owner".to_owned(),
            norn_ir::runtime::encode(&ObservedSourceOwner::from_provenance(&provenance))
                .expect("owner"),
        )]),
    );
    let (mut commit, mut authorization) = prepare(&cell, &values, &provenance);
    commit.writes.extend([
        create("party.Organization", "one"),
        create("party.Organization", "two"),
        owner_witness.clone(),
    ]);
    commit.links.push(link(one.clone()));
    authorization
        .seal_link_intent(&catalog, &source, "legal_entity", Some(&one), &commit.links)
        .expect("mapped intent");
    let mut no_marker = commit.clone();
    no_marker.writes.retain(|write| write.key != marker);
    assert!(
        unauthorized(&cell.commit_observed(no_marker, authorization.clone())),
        "an observed edge must durably retain its authority witness"
    );
    cell.commit_observed(commit, authorization)
        .expect("mapped source and owner");
    let remove = removal(&cell, &link(one.clone()).key);
    let before = cell.ledger().len();
    for name in ["Original", "Changed"] {
        let values = JsonObject::from([("name".to_owned(), name.into())]);
        let (mut commit, authority) = prepare(&cell, &values, &provenance);
        commit.links.push(remove.clone());
        assert!(unauthorized(&cell.commit_observed(commit, authority)));
        assert_eq!(cell.ledger().len(), before);
        assert!(cell.load_link(&remove.key).expect("owner remains").exists());
    }
    // Ownership cannot be erased first to launder a later authored edge.
    assert!(unauthorized(&cell.commit(writes_commit(vec![
        delete_fact(marker.clone(), cell.load(&marker).expect("marker").version)
    ]))));
    // Even an atomic authored replacement is forbidden on a source-owned role.
    assert!(unauthorized(
        &cell.commit(links_commit(vec![remove, link(two.clone())]))
    ));
    let replacement = |cell: &ClaimCell, provenance: &InstanceProvenance| {
        let (mut commit, mut authority) = prepare(cell, &values, provenance);
        commit
            .links
            .extend([removal(cell, &link(one.clone()).key), link(two.clone())]);
        authority
            .seal_link_intent(&catalog, &source, "legal_entity", Some(&two), &commit.links)
            .expect("sealed replacement");
        (commit, authority)
    };
    // A different source or mapping cannot borrow the observed owner's scope.
    for foreign_mapping in [false, true] {
        let mut foreign = provenance.clone();
        if foreign_mapping {
            foreign.mapping_version = MappingVersion("foreign.brand@1".to_owned());
        } else {
            foreign.source.system = "foreign-source".to_owned();
        }
        let (commit, authority) = replacement(&cell, &foreign);
        assert!(unauthorized(&cell.commit_observed(commit, authority)));
        assert_eq!(cell.ledger().len(), before);
    }
    // Legitimate mapped replacement retains the exact removal/addition proof.
    let (commit, authority) = replacement(&cell, &provenance);
    let mut altered = commit.clone();
    altered.links[1].mutation = LinkMutation::Remove;
    assert!(unauthorized(
        &cell.commit_observed(altered, authority.clone())
    ));
    cell.commit_observed(commit, authority)
        .expect("mapped replacement");

    let missing = FactKey::new("party.Organization", "missing");
    let pending_key = FactKey::new("norn.PendingLinks", "party.Organization/missing");
    let pending = |provenance: &InstanceProvenance| {
        let entry = norn_ir::runtime_object! {
        "status" => "PENDING", "required" => true,
        "sourceType" => source.object_type.as_str(), "sourceKey" => source.key.as_str(),
        "link" => "legal_entity", "targetType" => missing.object_type.as_str(), "targetKey" => missing.key.as_str(),
        "provenance" => norn_ir::runtime::encode(provenance).expect("provenance"),
        };
        put_fact(
            pending_key.clone(),
            FactVersion::ABSENT,
            JsonObject::from([(
                "links".to_owned(),
                norn_ir::RuntimeValue::Array(vec![entry]),
            )]),
        )
    };
    let pending_write = pending(&provenance);
    assert!(
        unauthorized(&cell.commit(writes_commit(vec![pending_write.clone()]))),
        "authored pending JSON cannot create a source-owned resolution intent"
    );
    let mut foreign = provenance.clone();
    foreign.source.system = "foreign-source".to_owned();
    let (mut forged, mut authority) = prepare(&cell, &values, &foreign);
    forged.writes.push(pending(&foreign));
    let original = load_slice(&cell, [pending_key.clone()]).expect("original pending state");
    authority
        .seal_pending_link_changes(&original, &forged.writes)
        .expect("seals its own foreign claim");
    assert!(
        unauthorized(&cell.commit_observed(forged, authority)),
        "retained ownership also seals pending changes before target resolution"
    );
    let (mut unsealed, authority) = prepare(&cell, &values, &provenance);
    unsealed.writes.push(pending_write.clone());
    assert!(
        unauthorized(&cell.commit_observed(unsealed, authority)),
        "appended pending JSON must also carry exact opaque authority"
    );
    let (mut commit, mut authority) = prepare(&cell, &values, &provenance);
    commit.links.push(removal(&cell, &link(two.clone()).key));
    commit.writes.push(pending_write);
    let before = load_slice(&cell, [pending_key.clone()]).expect("pending original");
    authority
        .seal_link_intent(
            &catalog,
            &source,
            "legal_entity",
            Some(&missing),
            &commit.links,
        )
        .expect("mapped missing replacement");
    authority
        .seal_pending_link_changes(&before, &commit.writes)
        .expect("mapped pending evidence");
    cell.commit_observed(commit, authority)
        .expect("required mapped role may wait for its target");
    let (mut commit, mut authority) = prepare(&cell, &values, &provenance);
    commit.writes.push(create("party.Organization", "missing"));
    commit.writes.push(delete_fact(
        pending_key.clone(),
        cell.load(&pending_key).expect("pending version").version,
    ));
    commit.links.push(link(missing.clone()));
    let before = load_slice(&cell, [pending_key.clone()]).expect("pending original");
    authority
        .seal_link_intent(
            &catalog,
            &source,
            "legal_entity",
            Some(&missing),
            &commit.links,
        )
        .expect("resolution intent");
    authority
        .seal_pending_link_changes(&before, &commit.writes)
        .expect("resolution consumes pending evidence");
    cell.commit_observed(commit, authority)
        .expect("target publication, link and pending deletion are atomic");
    assert!(!cell.load(&pending_key).expect("pending consumed").exists());
    assert!(
        cell.load_link(&link(missing).key)
            .expect("resolved link")
            .exists()
    );

    let mut authored = make_cell();
    authored
        .commit(commit_writes_and_links(
            vec![
                put_fact(source.clone(), FactVersion::ABSENT, values.clone()),
                create("party.Organization", "one"),
                create("party.Organization", "two"),
            ],
            vec![link(one.clone())],
        ))
        .expect("authored source");
    let adoption = owner_witness;
    let before = authored.ledger().len();
    // Marker-only and scalar-changing observation scopes cannot adopt an
    // independently authored source. Nor can an authored marker write.
    for name in ["Original", "Foreign changed"] {
        let observed_values = JsonObject::from([("name".to_owned(), name.into())]);
        let (mut commit, authority) = prepare(&authored, &observed_values, &provenance);
        commit.writes.push(adoption.clone());
        assert!(unauthorized(&authored.commit_observed(commit, authority)));
        assert_eq!(authored.ledger().len(), before);
        assert!(!authored.load(&marker).expect("no adoption").exists());
    }
    assert!(unauthorized(
        &authored.commit(writes_commit(vec![adoption.clone()]))
    ));
    // A forged marker on a never-materialized object also refuses.
    let mut absent = make_cell();
    let (mut commit, authority) = prepare(&absent, &values, &provenance);
    commit.writes.retain(|write| write.key != source);
    commit.reads.push(norn_kernel::FactExpectation {
        key: source.clone(),
        expected: FactVersion::ABSENT,
    });
    commit.writes.push(adoption);
    assert!(unauthorized(&absent.commit_observed(commit, authority)));
    let (commit, authority) = replacement(&authored, &provenance);
    assert!(unauthorized(&authored.commit_observed(commit, authority)));
    authored
        .commit(links_commit(vec![
            removal(&authored, &link(one).key),
            link(two),
        ]))
        .expect("authored replacement remains authorized");
}

type ClaimCell = MemoryCell<norn_kernel::ObservationEvent, JsonObject, JsonObject>;
/// Canonical endpoints and the registry claim type, including an inherited alias.
fn claim_fixture() -> (
    Vec<ObjectTypeDef>,
    ClaimCell,
    norn_ir::mapping::ObservedLinkClaim,
) {
    let mut types: Vec<ObjectTypeDef> = serde_json::from_value(serde_json::json!([
        {"name":"test.Source", "links":[{"id":"target","target":"test.Target","cardinality":{"to":"one","from":"many"}}]},
        {"name":"test.Target"}
    ])).expect("types");
    let declaration: Value = serde_json::from_str(include_str!(
        "../../../registry/core/artifacts/norn.ObservedLinkClaim.entity.json"
    ))
    .expect("claim declaration");
    types.push(
        serde_json::from_value(declaration["payload"]["objectType"].clone()).expect("claim type"),
    );
    types.push(
        serde_json::from_value(
            serde_json::json!({"name":"test.ClaimAlias", "extends":"norn.ObservedLinkClaim"}),
        )
        .expect("claim subtype"),
    );
    let mut cell = ClaimCell::new(|command: &Command<JsonObject>| command.payload.clone())
        .with_types(types.clone());
    cell.commit(writes_commit(vec![
        create("test.Source", "one"),
        create("test.Target", "two"),
        create("test.Target", "other"),
    ]))
    .expect("initial objects");
    let provenance = serde_json::from_value(serde_json::json!({
        "source":{"system":"synthetic-a","record":"rows/one"},
        "mappingVersion":"synthetic.mapping@1", "transform":"row.target", "recordedAt":"2026-11-03T00:00:00Z"
    })).expect("provenance");
    let claim = norn_ir::mapping::ObservedLinkClaim {
        observation_id: "bundle:first".into(),
        source_scope: "synthetic".into(),
        source_type: norn_ir::ObjectTypeName("test.Source".into()),
        source_key: "one".into(),
        role: norn_ir::LinkId("target".into()),
        target: Some(norn_ir::mapping::ObservedLinkTarget {
            object_type: norn_ir::ObjectTypeName("test.Target".into()),
            key: "two".into(),
        }),
        provenance,
        supersedes: std::collections::BTreeSet::new(),
    };
    (types, cell, claim)
}
/// Bind the immutable claim snapshot or read to its exact proposed edge.
fn claimed_commit(
    catalog: &norn_kernel::TypeCatalog<'_>,
    cell: &ClaimCell,
    claim: &norn_ir::mapping::ObservedLinkClaim,
) -> (
    CellCommit<norn_kernel::ObservationEvent, JsonObject, JsonObject>,
    norn_kernel::ObservationAuthorization,
) {
    claimed_commit_with(catalog, cell, claim, JsonObject::new())
}
/// [`claimed_commit`] proposing explicit link property values for a new edge.
fn claimed_commit_with(
    catalog: &norn_kernel::TypeCatalog<'_>,
    cell: &ClaimCell,
    claim: &norn_ir::mapping::ObservedLinkClaim,
    values: JsonObject,
) -> (
    CellCommit<norn_kernel::ObservationEvent, JsonObject, JsonObject>,
    norn_kernel::ObservationAuthorization,
) {
    let source = FactKey::new(claim.source_type.as_str(), &claim.source_key);
    let read = norn_kernel::FactExpectation {
        key: source.clone(),
        expected: cell.load(&source).expect("source").version,
    };
    let target = claim.target.as_ref().expect("explicit target fixture");
    let key = LinkKey::new(
        source,
        claim.role.as_str(),
        FactKey::new(target.object_type.as_str(), &target.key),
    );
    let state = cell.load_link(&key).expect("link state");
    let links = if state.values.is_none() {
        vec![add_link(key, state.version, values)]
    } else {
        vec![]
    };
    let mut commit = CellCommit {
        reads: vec![read.clone()],
        links,
        ..CellCommit::empty()
    };
    let mut authority = norn_kernel::ObservationAuthorization::empty();
    assert!(
        authority
            .seal_observed_link_claim(catalog, claim, read.clone(), &commit)
            .is_err(),
        "unprepared claim bytes confer no authority"
    );
    let slice = norn_kernel::load_slice(cell, [claim_key(claim)]).expect("claim slice");
    norn_kernel::snapshot_observe::prepare_observed_link_claim_snapshot(
        catalog,
        &slice,
        &claim_turn(claim),
        claim,
    )
    .expect("claim snapshot")
    .append_to(&mut commit, &mut authority)
    .expect("same atomic turn");
    authority
        .seal_observed_link_claim(catalog, claim, read, &commit)
        .expect("exact claim authority");
    (commit, authority)
}
/// The content-addressed fact that retains `claim`.
fn claim_key(claim: &norn_ir::mapping::ObservedLinkClaim) -> FactKey {
    FactKey::new(
        norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE,
        claim.id().expect("claim id"),
    )
}
/// The observation turn that delivers `claim`.
fn claim_turn(claim: &norn_ir::mapping::ObservedLinkClaim) -> norn_kernel::DecisionTurn {
    norn_kernel::DecisionTurn {
        id: claim.observation_id.clone(),
        now: norn_kernel::LogicalTime::EPOCH,
        world: norn_kernel::World::Main,
        consumes: None,
    }
}
#[test]
fn obs_link_convergence_seals_exact_claims_without_mapping_namespace_ownership() {
    let (types, mut cell, claim) = claim_fixture();
    let catalog = norn_kernel::TypeCatalog::new(types.iter());
    let (commit, authority) = claimed_commit(&catalog, &cell, &claim);
    assert!(
        unauthorized(&cell.commit(commit.clone())),
        "authored claim writes refuse"
    );
    let mut forged = commit.clone();
    forged.links[0].key.target = FactKey::new("test.Target", "other");
    assert!(unauthorized(
        &cell.commit_observed(forged, authority.clone())
    ));
    let key = claim_key(&claim);
    assert!(cell.load(&key).expect("absent claim").values.is_none());
    cell.commit_observed(commit, authority)
        .expect("one convergent edge plus claim");
    assert_eq!(
        cell.load(&key).expect("claim").values,
        Some(claim.values().expect("projection"))
    );
    let (commit, authority) = claimed_commit(&catalog, &cell, &claim);
    assert_eq!(
        commit.writes,
        [],
        "retained claim supplies read-bound evidence"
    );
    cell.commit_observed(commit, authority)
        .expect("retained immutable claim");
    let mut second = claim;
    second.provenance.source.system = "synthetic-b".into();
    second.observation_id = "bundle:second".into();
    let (commit, authority) = claimed_commit(&catalog, &cell, &second);
    assert_eq!(
        commit.links,
        [],
        "corroboration adds provenance, not another edge"
    );
    cell.commit_observed(commit, authority)
        .expect("second source");
    assert!(
        cell.load(&claim_key(&second))
            .expect("second provenance")
            .values
            .is_some()
    );
}
#[test]
fn observed_claim_requires_a_local_endpoint_of_the_declared_type() {
    let (types, mut cell, claim) = claim_fixture();
    let catalog = norn_kernel::TypeCatalog::new(&types);
    let ledger = cell.ledger().len();
    for (ty, key, wrong_type) in [
        ("test.Source", "one", true),
        ("test.Target", "missing", false),
    ] {
        let mut claim = claim.clone();
        let target = claim.target.as_mut().expect("target");
        target.object_type = norn_ir::ObjectTypeName(ty.into());
        key.clone_into(&mut target.key);
        let (commit, authority) = claimed_commit(&catalog, &cell, &claim);
        let edge = commit.links[0].key.clone();
        let refusal = cell.commit_observed(commit, authority);
        if wrong_type {
            assert!(matches!(
                refusal,
                Err(norn_kernel::CommitError::LinkTarget { .. })
            ));
        } else {
            assert!(matches!(
                refusal,
                Err(norn_kernel::CommitError::DanglingLink { .. })
            ));
        }
        assert!(
            !cell
                .load(&claim_key(&claim))
                .expect("absent claim")
                .exists()
        );
        assert!(!cell.load_link(&edge).expect("absent edge").exists());
        assert_eq!(cell.ledger().len(), ledger);
    }
}

#[test]
fn obs_link_authored_subtype_claims_refuse_at_identity_root() {
    let (_, mut cell, claim) = claim_fixture();
    let forged = writes_commit(vec![put_fact(
        FactKey::new("test.ClaimAlias", "forged"),
        FactVersion::ABSENT,
        claim.values().expect("claim fields"),
    )]);
    assert!(unauthorized(&cell.commit(forged)));
}

/// Generic observations confer no content-addressed claim authority.
fn generic_claim_attempt(
    catalog: &norn_kernel::TypeCatalog<'_>,
    cell: &ClaimCell,
    key: &FactKey,
    claim: &norn_ir::mapping::ObservedLinkClaim,
) -> (
    CellCommit<norn_kernel::ObservationEvent, JsonObject, JsonObject>,
    norn_kernel::ObservationAuthorization,
) {
    let slice = norn_kernel::load_slice(cell, [key.clone()]).expect("claim state");
    norn_kernel::snapshot_observe::prepare_observed_snapshot(
        catalog,
        &slice,
        &claim_turn(claim),
        norn_kernel::snapshot_observe::ObservedSnapshot {
            key,
            values: &claim.values().expect("values"),
            lifecycles: &[],
            provenance: &claim.provenance,
        },
    )
    .expect("generic snapshot")
    .into_parts()
}

#[test]
fn obs_link_generic_claim_creation_and_existing_claim_rewrite_refuse() {
    let (types, mut cell, claim) = claim_fixture();
    let catalog = norn_kernel::TypeCatalog::new(types.iter());
    let actual = claim.id().expect("id");
    for identity in ["forged-identity".to_owned(), actual.clone()] {
        let key = FactKey::new(norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE, identity);
        let (commit, authority) = generic_claim_attempt(&catalog, &cell, &key, &claim);
        assert!(unauthorized(&cell.commit_observed(commit, authority)));
        assert!(cell.load(&key).expect("unchanged").values.is_none());
    }
    let (commit, authority) = claimed_commit(&catalog, &cell, &claim);
    cell.commit_observed(commit, authority)
        .expect("sealed claim");
    let key = FactKey::new(norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE, actual);
    let original = cell.load(&key).expect("original");
    let mut changed = claim;
    changed.observation_id = "different-evidence".into();
    let (commit, authority) = generic_claim_attempt(&catalog, &cell, &key, &changed);
    assert!(unauthorized(&cell.commit_observed(commit, authority)));
    assert_eq!(cell.load(&key).expect("retained"), original);
}

#[test]
fn obs_link_extension_defaults_seal_and_redeliver_but_changed_defaults_require_migration() {
    let (types, cell, claim) = claim_fixture();
    let extension: norn_ir::ObjectTypeExtension = serde_json::from_value(serde_json::json!({
        "namespace":"demo", "target":"norn.ObservedLinkClaim",
        "properties":[{"id":"demo__note", "type":{"kind":"text"}, "default":"reviewed"}]
    }))
    .expect("extension");
    let diagnostics = norn_checker::check_entity_model(
        &norn_checker::EntityModel {
            interfaces: &[],
            object_types: &[],
            extensions: std::slice::from_ref(&extension),
        },
        &norn_checker::EntityContext {
            catalog: &[],
            registry: &std::collections::BTreeSet::new(),
            tenant: None,
            base: norn_checker::EntityModel {
                interfaces: &[],
                object_types: &types,
                extensions: &[],
            },
        },
    );
    assert_eq!(diagnostics, [], "{diagnostics:#?}");
    let catalog = norn_kernel::TypeCatalog::new(&types).with_extensions([&extension]);
    let mut resolved = types.clone();
    resolved
        .iter_mut()
        .find(|t| t.name.as_str() == norn_ir::mapping::OBSERVED_LINK_CLAIM_TYPE)
        .expect("claim type")
        .properties
        .extend(extension.properties.clone());
    let mut cell = cell.with_types(resolved);
    let (commit, authority) = claimed_commit(&catalog, &cell, &claim);
    cell.commit_observed(commit, authority)
        .expect("extended claim");
    let key = claim_key(&claim);
    let retained = cell.load(&key).expect("retained");
    assert_eq!(
        retained.values.as_ref().expect("values")["demo__note"],
        norn_ir::RuntimeValue::from("reviewed")
    );
    let (commit, authority) = claimed_commit(&catalog, &cell, &claim);
    assert_eq!(commit.writes, []);
    cell.commit_observed(commit, authority)
        .expect("retained extended claim");
    let mut evolved = extension;
    evolved.properties[0].default =
        Some(serde_json::from_value(serde_json::json!("changed")).expect("default"));
    let evolved_catalog = norn_kernel::TypeCatalog::new(&types).with_extensions([&evolved]);
    let slice = norn_kernel::load_slice(&cell, [key.clone()]).expect("slice");
    assert!(
        norn_kernel::snapshot_observe::prepare_observed_link_claim_snapshot(
            &evolved_catalog,
            &slice,
            &claim_turn(&claim),
            &claim
        )
        .is_err()
    );
    assert_eq!(cell.load(&key).expect("unchanged"), retained);
}

/// A claim of `old`'s contribution, recording that it replaces `old`.
fn replacement_of(
    old: &norn_ir::mapping::ObservedLinkClaim,
    observation: &str,
    target: &str,
) -> norn_ir::mapping::ObservedLinkClaim {
    let mut claim = old.clone();
    claim.observation_id = observation.into();
    claim.target.as_mut().expect("target").key = target.into();
    claim.supersedes = std::collections::BTreeSet::from([old.id().expect("id")]);
    claim
}

/// Load immutable evidence into the same turn as a relationship replacement.
fn append_retained_claim(
    catalog: &norn_kernel::TypeCatalog<'_>,
    cell: &ClaimCell,
    claim: &norn_ir::mapping::ObservedLinkClaim,
    commit: &mut CellCommit<norn_kernel::ObservationEvent, JsonObject, JsonObject>,
    authority: &mut norn_kernel::ObservationAuthorization,
) {
    let slice = norn_kernel::load_slice(cell, [claim_key(claim)]).expect("slice");
    norn_kernel::snapshot_observe::prepare_observed_link_claim_snapshot(
        catalog,
        &slice,
        &claim_turn(claim),
        claim,
    )
    .expect("claim evidence")
    .append_to(commit, authority)
    .expect("same turn");
}

#[test]
fn observed_claim_withdrawal_requires_a_prepared_successor_in_the_same_scope() {
    for multiplicity in [norn_ir::Multiplicity::One, norn_ir::Multiplicity::Many] {
        let (mut types, cell, old) = claim_fixture();
        types[0].links[0].cardinality.to = multiplicity;
        let mut cell = cell.with_types(types.clone());
        let catalog = norn_kernel::TypeCatalog::new(&types);
        let (commit, authority) = claimed_commit(&catalog, &cell, &old);
        cell.commit_observed(commit, authority)
            .expect("original claim");
        let (prior, next) = (claim_edge(&old, "two"), claim_edge(&old, "other"));
        let evidence = cell.load(&claim_key(&old)).expect("old evidence");
        assert_eq!(evidence.values, Some(old.values().expect("values")));

        let before = cell.ledger().len();
        let (mut commit, authority) = claimed_commit(&catalog, &cell, &old);
        commit.links.push(removal(&cell, &prior));
        assert!(unauthorized(&cell.commit_observed(commit, authority)));
        let mut foreign = replacement_of(&old, "foreign observation", "other");
        foreign.source_scope = "another connector".into();
        let (commit, authority) = prepare_claim_replacement(&catalog, &cell, &old, &foreign);
        assert!(unauthorized(&cell.commit_observed(commit, authority)));
        assert_eq!(cell.ledger().len(), before);
        assert!(cell.load_link(&prior).expect("old edge kept").exists());
        assert!(!cell.load_link(&next).expect("no foreign edge").exists());
        assert!(
            !cell
                .load(&claim_key(&foreign))
                .expect("no foreign claim")
                .exists()
        );

        let successor = replacement_of(&old, "bundle:successor", "other");
        let (commit, authority) = prepare_claim_replacement(&catalog, &cell, &old, &successor);
        cell.commit_observed(commit, authority)
            .expect("backed replacement");
        assert!(!cell.load_link(&prior).expect("old edge withdrawn").exists());
        assert!(cell.load_link(&next).expect("new edge").exists());
        assert_eq!(
            cell.load(&claim_key(&old)).expect("retained evidence"),
            evidence
        );
    }
}

#[test]
fn obs_link_clear_requires_old_claim_backing_and_preserves_authored_edges() {
    for backed in [false, true] {
        let (types, mut cell, old) = claim_fixture();
        let catalog = norn_kernel::TypeCatalog::new(&types);
        let key = claim_edge(&old, "two");
        if backed {
            let (commit, authority) = claimed_commit(&catalog, &cell, &old);
            cell.commit_observed(commit, authority).expect("old claim");
        } else {
            cell.commit(links_commit(vec![add_link(
                key.clone(),
                norn_kernel::FactVersion(0),
                JsonObject::new(),
            )]))
            .expect("authored edge");
        }
        let mut clear = old.clone();
        clear.observation_id = "bundle:clear".into();
        clear.target = None;
        clear.supersedes.insert(old.id().expect("id"));
        let read = source_read(&cell, &old);
        let mut commit = CellCommit {
            reads: vec![read.clone()],
            links: vec![removal(&cell, &key)],
            ..CellCommit::empty()
        };
        let mut authority = norn_kernel::ObservationAuthorization::empty();
        append_retained_claim(&catalog, &cell, &clear, &mut commit, &mut authority);
        if backed {
            append_retained_claim(&catalog, &cell, &old, &mut commit, &mut authority);
            authority
                .seal_observed_link_claim(&catalog, &old, read.clone(), &commit)
                .expect("old and successor evidence");
        }
        authority
            .seal_observed_link_claim(&catalog, &clear, read, &commit)
            .expect("clear evidence");
        let result = cell.commit_observed(commit, authority);
        if backed {
            result.expect("backed clear");
        } else {
            assert!(unauthorized(&result));
        }
        assert_eq!(cell.load_link(&key).expect("edge").values.is_none(), backed);
    }
}

/// Bind the proposed successor to the prior claim as withdrawal evidence.
fn prepare_claim_replacement(
    catalog: &norn_kernel::TypeCatalog<'_>,
    cell: &ClaimCell,
    old: &norn_ir::mapping::ObservedLinkClaim,
    successor: &norn_ir::mapping::ObservedLinkClaim,
) -> (
    CellCommit<norn_kernel::ObservationEvent, JsonObject, JsonObject>,
    norn_kernel::ObservationAuthorization,
) {
    let withdrawal = removal(cell, &claim_edge(old, "two"));
    let (mut commit, mut authority) = claimed_commit(catalog, cell, successor);
    commit.links.push(withdrawal);
    append_retained_claim(catalog, cell, old, &mut commit, &mut authority);
    authority
        .seal_observed_link_claim(catalog, old, source_read(cell, old), &commit)
        .expect("backed withdrawal");
    (commit, authority)
}

#[test]
fn obs_link_stale_claim_cannot_reverse_its_retained_replacement() {
    let (types, mut cell, old, successor) = replaced_claims();
    let catalog = norn_kernel::TypeCatalog::new(&types);
    let (stale, current) = (claim_edge(&old, "two"), claim_edge(&old, "other"));
    let read = source_read(&cell, &old);
    let mut commit = CellCommit {
        reads: vec![read.clone()],
        links: vec![
            removal(&cell, &current),
            add_link(
                stale.clone(),
                cell.load_link(&stale).expect("stale").version,
                JsonObject::new(),
            ),
        ],
        ..CellCommit::empty()
    };
    let mut authority = norn_kernel::ObservationAuthorization::empty();
    append_retained_claim(&catalog, &cell, &old, &mut commit, &mut authority);
    append_retained_claim(&catalog, &cell, &successor, &mut commit, &mut authority);
    for claim in [&old, &successor] {
        authority
            .seal_observed_link_claim(&catalog, claim, read.clone(), &commit)
            .expect("retained evidence");
    }
    assert!(unauthorized(&cell.commit_observed(commit, authority)));
    assert!(cell.load_link(&stale).expect("stale").values.is_none());
    assert!(cell.load_link(&current).expect("current").values.is_some());
}

#[test]
fn obs_link_withdrawal_refuses_while_another_connector_supports_the_edge() {
    let (mut types, cell, old) = claim_fixture();
    types[0].links[0].cardinality.to = norn_ir::Multiplicity::Many;
    let mut cell = cell.with_types(types.clone());
    let catalog = norn_kernel::TypeCatalog::new(&types);
    let (commit, authority) = claimed_commit(&catalog, &cell, &old);
    cell.commit_observed(commit, authority).expect("original");
    let mut corroboration = old.clone();
    corroboration.source_scope = "another connector".into();
    corroboration.observation_id = "bundle:corroboration".into();
    let (commit, authority) = claimed_commit(&catalog, &cell, &corroboration);
    cell.commit_observed(commit, authority)
        .expect("corroboration");
    let successor = replacement_of(&old, "bundle:successor", "other");
    let key = claim_edge(&old, "two");
    let (mut commit, mut authority) = claimed_commit(&catalog, &cell, &successor);
    commit.links.push(removal(&cell, &key));
    append_retained_claim(&catalog, &cell, &old, &mut commit, &mut authority);
    append_retained_claim(&catalog, &cell, &corroboration, &mut commit, &mut authority);
    let read = source_read(&cell, &old);
    for claim in [&old, &corroboration] {
        authority
            .seal_observed_link_claim(&catalog, claim, read.clone(), &commit)
            .expect("retained evidence");
    }
    assert!(unauthorized(&cell.commit_observed(commit, authority)));
    assert!(cell.load_link(&key).expect("supported").values.is_some());
}

#[test]
fn obs_link_convergent_add_refuses_non_default_link_values() {
    let (mut types, cell, claim) = claim_fixture();
    types[0].links[0].properties = serde_json::from_value(serde_json::json!([
        {"id":"note", "type":{"kind":"text"}, "default":"plain"}
    ]))
    .expect("link property");
    let mut cell = cell.with_types(types.clone());
    let catalog = norn_kernel::TypeCatalog::new(&types);
    let note =
        |value: &str| JsonObject::from([("note".into(), norn_ir::RuntimeValue::from(value))]);
    let (commit, authority) = claimed_commit_with(&catalog, &cell, &claim, note("forged"));
    assert!(unauthorized(&cell.commit_observed(commit, authority)));
    let (commit, authority) = claimed_commit_with(&catalog, &cell, &claim, note("plain"));
    cell.commit_observed(commit, authority)
        .expect("default link values");
}

/// A to-many relation whose `two` edge was replaced: A(two) by B(other).
fn replaced_claims() -> (
    Vec<ObjectTypeDef>,
    ClaimCell,
    norn_ir::mapping::ObservedLinkClaim,
    norn_ir::mapping::ObservedLinkClaim,
) {
    let (mut types, cell, old) = claim_fixture();
    types[0].links[0].cardinality.to = norn_ir::Multiplicity::Many;
    let mut cell = cell.with_types(types.clone());
    let catalog = norn_kernel::TypeCatalog::new(&types);
    let (commit, authority) = claimed_commit(&catalog, &cell, &old);
    cell.commit_observed(commit, authority).expect("original");
    let successor = replacement_of(&old, "bundle:successor", "other");
    let (commit, authority) = prepare_claim_replacement(&catalog, &cell, &old, &successor);
    cell.commit_observed(commit, authority)
        .expect("replacement");
    (types, cell, old, successor)
}

fn source_read(
    cell: &ClaimCell,
    claim: &norn_ir::mapping::ObservedLinkClaim,
) -> norn_kernel::FactExpectation {
    let key = FactKey::new(claim.source_type.as_str(), &claim.source_key);
    norn_kernel::FactExpectation {
        expected: cell.load(&key).expect("source").version,
        key,
    }
}

fn claim_edge(claim: &norn_ir::mapping::ObservedLinkClaim, target: &str) -> LinkKey {
    LinkKey::new(
        FactKey::new(claim.source_type.as_str(), &claim.source_key),
        claim.role.as_str(),
        FactKey::new("test.Target", target),
    )
}

fn removal(cell: &ClaimCell, key: &LinkKey) -> LinkWrite {
    remove_link(key.clone(), cell.load_link(key).expect("link").version)
}

/// A turn holding only retained `claim`, sealed to re-add its withdrawn edge.
fn sealed_stale_addition(
    catalog: &norn_kernel::TypeCatalog<'_>,
    cell: &ClaimCell,
    claim: &norn_ir::mapping::ObservedLinkClaim,
) -> (
    CellCommit<norn_kernel::ObservationEvent, JsonObject, JsonObject>,
    norn_kernel::ObservationAuthorization,
) {
    let read = source_read(cell, claim);
    let stale = claim_edge(claim, "two");
    let stale_version = cell.load_link(&stale).expect("stale").version;
    let mut commit = CellCommit {
        reads: vec![read.clone()],
        links: vec![add_link(stale, stale_version, JsonObject::new())],
        ..CellCommit::empty()
    };
    let mut authority = norn_kernel::ObservationAuthorization::empty();
    append_retained_claim(catalog, cell, claim, &mut commit, &mut authority);
    authority
        .seal_observed_link_claim(catalog, claim, read, &commit)
        .expect("retained evidence");
    assert!(
        authority.validates(&commit),
        "alone, the stale claim is current"
    );
    (commit, authority)
}

#[test]
fn stale_observed_claim_cannot_regain_standing_after_seal() {
    for merged in [true, false] {
        let (types, mut cell, old, successor) = replaced_claims();
        let catalog = norn_kernel::TypeCatalog::new(&types);
        let (mut commit, mut authority) = sealed_stale_addition(&catalog, &cell, &old);
        if merged {
            let read = source_read(&cell, &successor);
            let mut part = CellCommit {
                reads: vec![read.clone()],
                ..CellCommit::empty()
            };
            let mut other = norn_kernel::ObservationAuthorization::empty();
            append_retained_claim(&catalog, &cell, &successor, &mut part, &mut other);
            other
                .seal_observed_link_claim(&catalog, &successor, read.clone(), &part)
                .expect("retained successor");
            commit
                .reads
                .extend(part.reads.into_iter().filter(|r| *r != read));
            authority.merge(other);
            assert!(!authority.validates(&commit));
        } else {
            append_retained_claim(&catalog, &cell, &successor, &mut commit, &mut authority);
        }
        let ledger = cell.ledger().len();
        assert!(unauthorized(&cell.commit_observed(commit, authority)));
        assert_eq!(cell.ledger().len(), ledger);
        assert!(
            !cell
                .load_link(&claim_edge(&old, "two"))
                .expect("stale edge")
                .exists()
        );
        assert!(
            cell.load_link(&claim_edge(&successor, "other"))
                .expect("current edge")
                .exists()
        );
    }
}

#[test]
fn fresh_claim_replaces_a_retained_claim_only_with_a_recorded_order() {
    for ordered in [false, true] {
        let (types, mut cell, old, successor) = replaced_claims();
        let catalog = norn_kernel::TypeCatalog::new(&types);
        let (current, stale) = (claim_edge(&old, "other"), claim_edge(&old, "two"));
        let mut latest = replacement_of(&successor, "bundle:latest", "two");
        if !ordered {
            latest.supersedes.clear();
        }
        let (mut commit, mut authority) = claimed_commit(&catalog, &cell, &latest);
        commit.links.push(removal(&cell, &current));
        let read = source_read(&cell, &old);
        for claim in [ordered.then_some(&old), Some(&successor)]
            .into_iter()
            .flatten()
        {
            append_retained_claim(&catalog, &cell, claim, &mut commit, &mut authority);
            authority
                .seal_observed_link_claim(&catalog, claim, read.clone(), &commit)
                .expect("retained evidence");
        }
        let result = cell.commit_observed(commit, authority);
        if ordered {
            result.expect("latest wins");
        } else {
            assert!(unauthorized(&result));
        }
        assert_eq!(
            cell.load_link(&current).expect("current").exists(),
            !ordered
        );
        assert_eq!(cell.load_link(&stale).expect("proposed").exists(), ordered);
    }
}

#[test]
fn obs_link_withdrawn_corroboration_releases_an_edge_after_persisted_supersession() {
    let (mut types, cell, first) = claim_fixture();
    types[0].links[0].cardinality.to = norn_ir::Multiplicity::Many;
    let mut cell = cell.with_types(types.clone());
    let catalog = norn_kernel::TypeCatalog::new(&types);
    let mut corroboration = first.clone();
    corroboration.source_scope = "another connector".into();
    corroboration.observation_id = "bundle:corroboration".into();
    for claim in [&first, &corroboration] {
        let (commit, authority) = claimed_commit(&catalog, &cell, claim);
        cell.commit_observed(commit, authority).expect("claim");
    }
    // Turn 1: the first connector moves on, but the corroborator holds the edge.
    let moved = replacement_of(&first, "bundle:moved", "other");
    let (commit, authority) = claimed_commit(&catalog, &cell, &moved);
    cell.commit_observed(commit, authority).expect("moved");
    // Turn 2: the corroborator moves on. Both orders were persisted by then.
    let withdrawn = replacement_of(&corroboration, "bundle:withdrawn", "other");
    let stale = claim_edge(&first, "two");
    let read = source_read(&cell, &first);
    let (mut commit, mut authority) = claimed_commit(&catalog, &cell, &withdrawn);
    commit.links.push(removal(&cell, &stale));
    for claim in [&first, &moved, &corroboration] {
        append_retained_claim(&catalog, &cell, claim, &mut commit, &mut authority);
    }
    for claim in [&first, &corroboration] {
        authority
            .seal_observed_link_claim(&catalog, claim, read.clone(), &commit)
            .expect("retained evidence");
    }
    cell.commit_observed(commit, authority)
        .expect("no standing support remains");
    assert!(cell.load_link(&stale).expect("released").values.is_none());
    assert!(
        cell.load_link(&claim_edge(&first, "other"))
            .expect("kept")
            .values
            .is_some()
    );
}

#[test]
fn obs_link_removal_only_seal_needs_no_link_defaults() {
    let (mut types, cell, old) = claim_fixture();
    types[0].links[0].properties = serde_json::from_value(serde_json::json!([
        {"id":"note", "type":{"kind":"date"}}
    ]))
    .expect("link property without a default");
    let mut cell = cell.with_types(types.clone());
    let catalog = norn_kernel::TypeCatalog::new(&types);
    assert!(
        catalog
            .effective_link_values(&old.source_type, old.role.as_str(), &JsonObject::new())
            .is_err(),
        "this relation has no default link values"
    );
    let key = claim_edge(&old, "two");
    cell.commit(links_commit(vec![add_link(
        key.clone(),
        norn_kernel::FactVersion(0),
        JsonObject::from([("note".into(), norn_ir::RuntimeValue::from("2026-11-05"))]),
    )]))
    .expect("authored edge");
    let (commit, authority) = claimed_commit(&catalog, &cell, &old);
    cell.commit_observed(commit, authority).expect("claim");
    let mut clear = old.clone();
    clear.observation_id = "bundle:clear".into();
    clear.target = None;
    clear.supersedes.insert(old.id().expect("id"));
    let read = source_read(&cell, &old);
    let mut commit = CellCommit {
        reads: vec![read.clone()],
        links: vec![removal(&cell, &key)],
        ..CellCommit::empty()
    };
    let mut authority = norn_kernel::ObservationAuthorization::empty();
    append_retained_claim(&catalog, &cell, &clear, &mut commit, &mut authority);
    append_retained_claim(&catalog, &cell, &old, &mut commit, &mut authority);
    authority
        .seal_observed_link_claim(&catalog, &old, read, &commit)
        .expect("removal needs no default");
    cell.commit_observed(commit, authority).expect("withdrawal");
    assert!(cell.load_link(&key).expect("edge").values.is_none());
}

#[test]
fn obs_link_retained_claim_cannot_supersede_a_fresh_claim() {
    let (mut types, cell, mut fresh) = claim_fixture();
    types[0].links[0].cardinality.to = norn_ir::Multiplicity::Many;
    let mut cell = cell.with_types(types.clone());
    let catalog = norn_kernel::TypeCatalog::new(&types);
    let held = claim_edge(&fresh, "other");
    cell.commit(links_commit(vec![add_link(
        held.clone(),
        norn_kernel::FactVersion(0),
        JsonObject::new(),
    )]))
    .expect("edge the fresh claim keeps");
    fresh.observation_id = "bundle:fresh".into();
    fresh.target.as_mut().expect("target").key = "other".into();
    // Retained first, naming the identity of a claim that does not exist yet.
    let retained = replacement_of(&fresh, "bundle:retained", "two");
    let (commit, authority) = claimed_commit(&catalog, &cell, &retained);
    cell.commit_observed(commit, authority).expect("retained");
    let read = source_read(&cell, &fresh);
    let (mut commit, mut authority) = claimed_commit(&catalog, &cell, &fresh);
    commit.links.push(removal(&cell, &held));
    append_retained_claim(&catalog, &cell, &retained, &mut commit, &mut authority);
    // Honoring the record would make `fresh` superseded and free its edge.
    authority
        .seal_observed_link_claim(&catalog, &fresh, read, &commit)
        .expect("fresh evidence");
    assert!(!authority.validates(&commit));
    assert!(unauthorized(&cell.commit_observed(commit, authority)));
    assert!(cell.load_link(&held).expect("kept").values.is_some());
}
