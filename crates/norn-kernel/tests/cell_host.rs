//! `CellHost` laws and targeted link admission regressions.

use crate::support::{
    add_link, commit_writes, commit_writes_and_links, fk, j, jv, put_fact, remove_link,
};
use std::collections::BTreeSet;
use std::convert::Infallible;

use norn_ir::{ObjectTypeDef, ObjectTypeName};
use norn_kernel::cell_host::{JsonObject, LinkReadTarget};
use norn_kernel::{
    CellCommit, CellHost, CommitError, CommitModel, CommitView, Consumed, FactKey, FactVersion,
    FactWrite, LinkKey, LinkMutation, LinkReadExpectation, LinkWrite, TypeCatalog, check_commit,
};
use norn_testkit::Settings;
use norn_testkit::cell_host::{
    CELL_HOST_LABELS, LAW_CHILD, LAW_LINK, LAW_STRAY, LAW_THING, LawCommand, LawEvent, LawInput,
    MemoryCell, SimulatedCell, check_cell_host, law_key, law_link_key, law_object_types,
    law_values,
};
use serde_json::json;

type LawCell = MemoryCell<LawEvent, LawCommand, LawInput>;
const ABSENT: FactVersion = FactVersion::ABSENT;
const LIVE: FactVersion = FactVersion(1);

#[test]
fn cell_host_laws_hold_for_memory_cell() {
    let coverage = check_cell_host::<LawCell>(&Settings::new(file!()).cases(128));
    coverage.assert_covered(CELL_HOST_LABELS);
}

fn put(n: u8, expected: u64, value: u8) -> FactWrite {
    put_fact(law_key(n), FactVersion(expected), law_values(value))
}

struct LinkView {
    concrete: Option<&'static str>,
    edges: Option<Vec<LinkKey>>,
}

impl LinkView {
    const fn without_adjacency() -> Self {
        Self {
            concrete: None,
            edges: None,
        }
    }

    const fn empty() -> Self {
        Self {
            concrete: None,
            edges: Some(Vec::new()),
        }
    }
}

impl CommitView for LinkView {
    type Error = Infallible;

    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        Ok(false)
    }
    fn version(&self, _: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(if self.concrete.is_some() {
            LIVE
        } else {
            ABSENT
        })
    }
    fn concrete(&self, key: &FactKey) -> Result<Option<ObjectTypeName>, Infallible> {
        Ok(self.concrete.map(|ty| {
            if ty == "test.Child" && key.object_type.as_str() != "test.Base" {
                key.object_type.clone()
            } else {
                ObjectTypeName(ty.into())
            }
        }))
    }
    fn link_version(&self, key: &LinkKey) -> Result<FactVersion, Infallible> {
        self.version(&key.source)
    }
    #[expect(
        clippy::panic,
        reason = "unexpected adjacency reads must fail the fixture"
    )]
    fn links_of(&self, key: &FactKey) -> Result<Vec<LinkKey>, Infallible> {
        let Some(edges) = &self.edges else {
            panic!("adjacency must not be loaded");
        };
        Ok(edges
            .iter()
            .filter(|edge| edge.source == *key || edge.target == *key)
            .cloned()
            .collect())
    }

    fn has_link_target(
        &self,
        source: &FactKey,
        link: &str,
        excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        Ok(Some(self.links_of(source)?.iter().any(|key| {
            key.source == *source && key.link == link && !excluded.contains(&key.target)
        })))
    }
    fn has_link_source(
        &self,
        source_type: &ObjectTypeName,
        target: &FactKey,
        link: &str,
        excluded: &BTreeSet<FactKey>,
    ) -> Result<Option<bool>, Infallible> {
        Ok(Some(self.links_of(target)?.iter().any(|key| {
            key.source.object_type == *source_type
                && key.target == *target
                && key.link == link
                && !excluded.contains(&key.source)
        })))
    }
    fn link_targets(
        &self,
        source: &FactKey,
        link: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, Infallible> {
        Ok(Some(
            self.links_of(source)?
                .into_iter()
                .filter(|edge| edge.source == *source && edge.link == link)
                .map(|key| LinkReadTarget { key, version: LIVE })
                .collect(),
        ))
    }
}

#[test]
fn memory_cell_rejects_undeclared_empty_link_read() {
    let mut cell = LawCell::sim_new();
    let source = law_key(0);
    let error = cell
        .commit(CellCommit {
            link_reads: vec![LinkReadExpectation {
                source: source.clone(),
                link: LAW_STRAY.to_owned(),
                targets: Vec::new(),
            }],
            ..CellCommit::empty()
        })
        .expect_err("an empty read set must still name a declared link");

    assert_eq!(
        error,
        CommitError::InvalidLinkRead {
            source_key: source,
            link: LAW_STRAY.to_owned(),
        }
    );
}

#[test]
fn memory_cell_link_read_preserves_concrete_subtype_source_and_cas() {
    let mut cell = LawCell::sim_new();
    cell.commit(commit_writes_and_links(
        vec![put(0, 0, 0), put(2, 0, 0)],
        vec![add_link(law_link_key(2), ABSENT, JsonObject::new())],
    ))
    .expect("creates a child source and its declared relation");

    let source = law_key(2);
    let targets = cell
        .read_link_targets(&source, LAW_LINK, 4, 1024)
        .expect("reads link targets")
        .expect("the bounded link set is available");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0].key.source, source);
    assert_eq!(targets[0].key.link, LAW_LINK);
    assert_eq!(targets[0].key.target, law_key(0));
    assert_eq!(targets[0].version, FactVersion(1));

    cell.commit(CellCommit {
        link_reads: vec![LinkReadExpectation {
            source,
            link: LAW_LINK.to_owned(),
            targets,
        }],
        ..CellCommit::empty()
    })
    .expect("the returned concrete source identity canonicalizes for CAS");
}

/// Live subtype identities must retain owned-row protection through ancestor keys.
#[test]
fn raw_links_cannot_address_owned_children_through_ancestors() {
    let types: Vec<norn_ir::ObjectTypeDef> = jv(json!([
        {"name": "test.Base"},
        {"name": "test.Child", "extends": "test.Base"},
        {"name": "test.Parent", "links": [
            {"id": "rows", "target": "test.Child", "cardinality": {"to": "many", "from": "one"}}
        ], "ownedCollections": [
            {"id": "rows", "childType": "test.Child", "rowIdProperty": "id",
             "orderingKey": "idx", "maxRows": 2, "cascadeOnParentDelete": true}
        ]},
        {"name": "test.Other", "links": [
            {"id": "external", "target": "test.Base", "cardinality": {"to": "many", "from": "many"}}
        ]}
    ]));
    let catalog = TypeCatalog::new(&types);
    for mutation in [
        LinkMutation::Add {
            values: norn_kernel::cell_host::JsonObject::new(),
        },
        LinkMutation::Remove,
    ] {
        let commit = CellCommit::<(), (), ()> {
            links: vec![LinkWrite {
                key: LinkKey::new(
                    FactKey::new("test.Other", "other"),
                    "external",
                    FactKey::new("test.Base", "row"),
                ),
                expected: FactVersion(1),
                mutation,
            }],
            ..CellCommit::empty()
        };
        assert!(matches!(
            check_commit(
                &commit,
                &CommitModel::new(&catalog),
                &LinkView {
                    concrete: Some("test.Child"),
                    ..LinkView::without_adjacency()
                }
            ),
            Err(CommitError::OwnedRowsProtected { .. })
        ));
    }
}

#[test]
fn scalar_put_still_checks_required_inherited_owned_links() {
    let mut types = law_object_types();
    let parent = types
        .iter_mut()
        .find(|ty| ty.name.as_str() == LAW_THING)
        .unwrap();
    parent.owned_collections.push(
        serde_json::from_value(serde_json::json!({
            "id": LAW_LINK, "childType": LAW_CHILD, "rowIdProperty": "id", "orderingKey": "idx",
            "maxRows": 2, "cascadeOnParentDelete": true
        }))
        .unwrap(),
    );
    parent
        .links
        .iter_mut()
        .find(|link| link.id.as_str() == LAW_LINK)
        .unwrap()
        .cardinality
        .required = true;
    types.push(
        serde_json::from_value(serde_json::json!({
            "name": "law.ParentSubtype", "extends": LAW_THING
        }))
        .unwrap(),
    );
    let catalog = TypeCatalog::new(&types);
    let view = LinkView {
        concrete: Some("law.ParentSubtype"),
        edges: Some(vec![law_link_key(4)]),
    };
    let commit = |key: &str| CellCommit::<(), (), ()> {
        writes: vec![put_fact(
            FactKey::new("law.ParentSubtype", key),
            FactVersion(1),
            law_values(7),
        )],
        ..CellCommit::empty()
    };
    for (key, required) in [("k0", true), ("k1", false)] {
        let result = check_commit(&commit(key), &CommitModel::new(&catalog), &view);
        if required {
            assert!(matches!(result, Err(CommitError::LinkRequired { .. })));
        } else {
            assert!(result.is_ok());
        }
    }
    let plain = law_object_types();
    let catalog = TypeCatalog::new(&plain);
    let model = CommitModel::new(&catalog);
    let scalar = commit_writes::<(), (), ()>(vec![put(1, 1, 7)]);
    assert!(
        check_commit(
            &scalar,
            &model,
            &LinkView {
                concrete: Some(LAW_THING),
                ..LinkView::without_adjacency()
            }
        )
        .is_ok()
    );
}

fn extension_link(required: bool) -> Result<norn_ir::ObjectTypeExtension, serde_json::Error> {
    serde_json::from_value(serde_json::json!({
        "namespace": "demo", "target": LAW_THING,
        "links": [{"id": "demo__peer", "target": LAW_THING,
            "cardinality": {"to": "one", "from": "many", "required": required}}]
    }))
}

#[test]
fn extension_links_share_declaration_owner_and_empty_fence_admission()
-> Result<(), Box<dyn std::error::Error>> {
    let types = law_object_types();
    let extension = extension_link(false)?;
    let catalog = TypeCatalog::new(&types).with_extensions([&extension]);
    let model = CommitModel::new(&catalog);
    for source_type in [LAW_THING, LAW_CHILD] {
        let source = FactKey::new(source_type, "source");
        assert_eq!(
            model
                .link(&source.object_type, "demo__peer")
                .map(|link| link.target.as_str()),
            Some(LAW_THING)
        );
        assert_eq!(
            model.link_owner(&source.object_type, "demo__peer"),
            Some(ObjectTypeName(LAW_THING.into()))
        );
        let mut commit = CellCommit::<(), (), ()> {
            link_reads: vec![LinkReadExpectation {
                source: source.clone(),
                link: "demo__peer".into(),
                targets: vec![],
            }],
            ..CellCommit::empty()
        };
        assert!(check_commit(&commit, &model, &LinkView::empty()).is_ok());
        commit.link_reads = vec![LinkReadExpectation {
            source,
            link: "demo__missing".into(),
            targets: vec![],
        }];
        assert!(matches!(
            check_commit(&commit, &model, &LinkView::empty()),
            Err(CommitError::InvalidLinkRead { .. })
        ));
    }
    Ok(())
}

#[test]
fn required_extension_links_refuse_missing_or_removed_last_targets()
-> Result<(), Box<dyn std::error::Error>> {
    let types = law_object_types();
    let required = extension_link(true)?;
    let required_catalog = TypeCatalog::new(&types).with_extensions([&required]);
    let required_model = CommitModel::new(&required_catalog);
    for source_type in [LAW_THING, LAW_CHILD] {
        let source = FactKey::new(source_type, "source");
        let missing = CellCommit::<(), (), ()> {
            writes: vec![put_fact(source.clone(), FactVersion::ABSENT, law_values(7))],
            ..CellCommit::empty()
        };
        let checked = check_commit(&missing, &required_model, &LinkView::empty());
        assert!(
            matches!(&checked, Err(CommitError::EffectiveValues { reason, .. }) if reason.contains("required link `demo__peer`") && reason.contains("no target")),
            "POST-LINK-REQUIRED: missing on create: {checked:?}"
        );
        let edge = LinkKey::new(source, "demo__peer", fk(LAW_THING, "target"));
        let remove = CellCommit::<(), (), ()> {
            links: vec![remove_link(edge.clone(), FactVersion(1))],
            ..CellCommit::empty()
        };
        assert!(
            matches!(
                check_commit(
                    &remove,
                    &required_model,
                    &LinkView { concrete:Some(source_type),edges:Some(vec![edge]) }
                ),
                Err(CommitError::EffectiveValues { reason, .. }) if reason.contains("required link `demo__peer`") && reason.contains("no target")
            ),
            "POST-LINK-REQUIRED: last target removal"
        );
    }
    Ok(())
}

#[test]
fn incoming_cardinality_probe_scopes_by_declaring_source_type()
-> Result<(), Box<dyn std::error::Error>> {
    let put = |key: &FactKey| put_fact(key.clone(), FactVersion::ABSENT, JsonObject::new());
    let add_sku = |src: &FactKey, dst: &FactKey| {
        add_link(
            LinkKey::new(src.clone(), "sku", dst.clone()),
            FactVersion::ABSENT,
            JsonObject::new(),
        )
    };
    let types: Vec<ObjectTypeDef> = j(r#"[
        {"name":"supply.Sku"},
        {"name":"supply.OrderLine","links":[{"id":"sku","target":"supply.Sku","cardinality":{"to":"one","from":"many"}}]},
        {"name":"plan.SkuProfile","links":[{"id":"sku","target":"supply.Sku","cardinality":{"to":"one","from":"one"}}]}
    ]"#);
    let mut cell = MemoryCell::<(), (), ()>::new(|_| ()).with_types(types);
    let sku = FactKey::new("supply.Sku", "SKU-1");
    let line1 = FactKey::new("supply.OrderLine", "PO-1/1");
    let line2 = FactKey::new("supply.OrderLine", "PO-1/2");
    let profile1 = FactKey::new("plan.SkuProfile", "SKU-1");
    let profile2 = FactKey::new("plan.SkuProfile", "SKU-1-DUP");

    cell.commit(commit_writes_and_links(
        vec![put(&sku), put(&line1)],
        vec![add_sku(&line1, &sku)],
    ))?;

    cell.commit(commit_writes_and_links(
        vec![put(&line2), put(&profile1)],
        vec![add_sku(&line2, &sku), add_sku(&profile1, &sku)],
    ))?;

    let duplicate = cell.commit(commit_writes_and_links(
        vec![put(&profile2)],
        vec![add_sku(&profile2, &sku)],
    ));
    assert!(
        matches!(duplicate, Err(CommitError::LinkCardinality { .. })),
        "second SkuProfile.sku on same Sku must refuse with LinkCardinality, got {duplicate:?}"
    );
    Ok(())
}
