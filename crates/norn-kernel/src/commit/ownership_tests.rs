use std::collections::BTreeMap;
use std::convert::Infallible;
use std::slice;

use norn_ir::{ObjectTypeDef, ObjectTypeName, RuntimeValue};
use norn_testkit::finite::check_property;
use serde_json::json;

use crate::action_commit::{ACTION_CALL_TYPE, OWNED_ROWS_TYPE};
use crate::cell_host::{
    CellCommit, CommitError, Consumed, FactKey, FactMutation, FactVersion, FactWrite, JsonObject,
    LinkKey, LinkMutation, LinkWrite, OwnedRowsCommitProof,
};
use crate::commit::{CommitModel, CommitView, Proposed};
use crate::decision_commit::TypeCatalog;
use crate::naming_series::NAMING_SERIES_COUNTER_TYPE;

struct StubView {
    versions: BTreeMap<FactKey, FactVersion>,
    concretes: BTreeMap<FactKey, ObjectTypeName>,
}

impl StubView {
    fn new() -> Self {
        Self {
            versions: BTreeMap::new(),
            concretes: BTreeMap::new(),
        }
    }

    fn with_live(mut self, canonical: FactKey, concrete: &str) -> Self {
        self.versions.insert(canonical.clone(), FactVersion(1));
        self.concretes
            .insert(canonical, ObjectTypeName(concrete.to_owned()));
        self
    }
}

impl CommitView for StubView {
    type Error = Infallible;

    fn pending(&self, _consumed: &Consumed) -> Result<bool, Self::Error> {
        Ok(true)
    }

    fn version(&self, key: &FactKey) -> Result<FactVersion, Self::Error> {
        Ok(self
            .versions
            .get(key)
            .copied()
            .unwrap_or(FactVersion::ABSENT))
    }

    fn concrete(&self, key: &FactKey) -> Result<Option<ObjectTypeName>, Self::Error> {
        Ok(self.concretes.get(key).cloned())
    }
}

#[derive(Clone, Copy)]
enum StagedCase {
    ExactStaged,
    ExactStagedNormalizedHostValues,
    ExactStagedWithSameIdOtherRootLink,
    ExtraUnapprovedFact,
    ExtraUnapprovedLink,
    SameRootDeclaredTypeSubstitution,
    PutProofWithDeleteCommit,
    DeleteProofWithPutCommit,
    PutProofWithDifferentValues,
    PutProofWithDifferentExpected,
    AddLinkProofWithRemoveCommit,
    OmittedStagedFact,
    OmittedStagedLink,
}

fn fixture_defs() -> Result<Vec<ObjectTypeDef>, serde_json::Error> {
    let raw = vec![
        json!({
            "name": "acme.Entity",
            "properties": []
        }),
        json!({
            "name": "acme.Customer",
            "extends": "acme.Entity",
            "properties": []
        }),
        json!({
            "name": "acme.OrderLine",
            "extends": "acme.Entity",
            "properties": [
                { "id": "row_id", "type": { "kind": "text" } },
                { "id": "position", "type": { "kind": "integer" } }
            ]
        }),
        json!({
            "name": "acme.DiscountedLine",
            "extends": "acme.OrderLine",
            "properties": []
        }),
        json!({
            "name": "acme.Vendor",
            "properties": []
        }),
        json!({
            "name": "acme.Order",
            "extends": "acme.Entity",
            "properties": [],
            "links": [
                {
                    "id": "lines",
                    "target": "acme.OrderLine",
                    "cardinality": { "from": "one", "to": "many", "required": false }
                },
                {
                    "id": "customer",
                    "target": "acme.Customer",
                    "cardinality": { "from": "many", "to": "one", "required": false }
                },
                {
                    "id": "vendor",
                    "target": "acme.Vendor",
                    "cardinality": { "from": "many", "to": "one", "required": false }
                }
            ],
            "ownedCollections": [
                {
                    "id": "lines",
                    "childType": "acme.OrderLine",
                    "rowIdProperty": "row_id",
                    "orderingKey": "position",
                    "maxRows": 10,
                    "cascadeOnParentDelete": true
                }
            ]
        }),
        json!({
            "name": "acme.PriorityOrder",
            "extends": "acme.Order",
            "properties": []
        }),
    ];
    raw.into_iter().map(serde_json::from_value).collect()
}

fn put_write(object_type: &str, key: &str, expected: FactVersion) -> FactWrite {
    FactWrite {
        key: FactKey::new(object_type, key),
        expected,
        mutation: FactMutation::Put {
            values: JsonObject::new(),
        },
    }
}

fn put_write_with(object_type: &str, key: &str, expected: FactVersion, row_id: &str) -> FactWrite {
    let mut values = JsonObject::new();
    values.insert("row_id".to_owned(), RuntimeValue::String(row_id.to_owned()));
    FactWrite {
        key: FactKey::new(object_type, key),
        expected,
        mutation: FactMutation::Put { values },
    }
}

fn delete_write(object_type: &str, key: &str, expected: FactVersion) -> FactWrite {
    FactWrite {
        key: FactKey::new(object_type, key),
        expected,
        mutation: FactMutation::Delete,
    }
}

fn add_link(
    source_ty: &str,
    source_id: &str,
    link: &str,
    target_ty: &str,
    target_id: &str,
) -> LinkWrite {
    LinkWrite {
        key: LinkKey::new(
            FactKey::new(source_ty, source_id),
            link,
            FactKey::new(target_ty, target_id),
        ),
        expected: FactVersion::ABSENT,
        mutation: LinkMutation::Add {
            values: JsonObject::new(),
        },
    }
}

fn remove_link(
    source_ty: &str,
    source_id: &str,
    link: &str,
    target_ty: &str,
    target_id: &str,
) -> LinkWrite {
    LinkWrite {
        key: LinkKey::new(
            FactKey::new(source_ty, source_id),
            link,
            FactKey::new(target_ty, target_id),
        ),
        expected: FactVersion::ABSENT,
        mutation: LinkMutation::Remove,
    }
}

fn build_staged_case(mode: StagedCase) -> (OwnedRowsCommitProof, CellCommit<(), (), ()>) {
    let staged_put = put_write("acme.OrderLine", "l1", FactVersion::ABSENT);
    let staged_del = delete_write("acme.OrderLine", "l2", FactVersion(1));
    let staged_link = add_link("acme.Order", "o1", "lines", "acme.OrderLine", "l1");
    let mut commit = CellCommit::<(), (), ()>::empty();

    let proof = match mode {
        StagedCase::ExactStaged => {
            let proof = OwnedRowsCommitProof::new(
                &[staged_put.clone(), staged_del.clone()],
                slice::from_ref(&staged_link),
                None,
            );
            commit.writes.push(staged_put);
            commit.writes.push(staged_del);
            commit.links.push(staged_link);
            proof
        }
        StagedCase::ExactStagedNormalizedHostValues => {
            let proof = OwnedRowsCommitProof::new(
                slice::from_ref(&staged_put),
                slice::from_ref(&staged_link),
                None,
            );
            let mut normalized = JsonObject::new();
            normalized.insert("row_id".to_owned(), RuntimeValue::Null);
            normalized.insert("position".to_owned(), RuntimeValue::Null);
            commit.writes.push(FactWrite {
                key: FactKey::new("acme.OrderLine", "l1"),
                expected: FactVersion::ABSENT,
                mutation: FactMutation::Put { values: normalized },
            });
            commit.links.push(staged_link);
            proof
        }
        StagedCase::ExactStagedWithSameIdOtherRootLink => {
            let proof = OwnedRowsCommitProof::new(
                slice::from_ref(&staged_put),
                slice::from_ref(&staged_link),
                None,
            );
            commit.writes.push(staged_put);
            commit.links.push(staged_link);
            commit
                .links
                .push(add_link("acme.Order", "o1", "vendor", "acme.Vendor", "l1"));
            proof
        }
        StagedCase::ExtraUnapprovedFact => {
            let proof = OwnedRowsCommitProof::new(
                slice::from_ref(&staged_put),
                slice::from_ref(&staged_link),
                None,
            );
            commit.writes.push(staged_put);
            commit
                .writes
                .push(put_write("acme.OrderLine", "l9", FactVersion::ABSENT));
            commit.links.push(staged_link);
            proof
        }
        StagedCase::ExtraUnapprovedLink => {
            let proof = OwnedRowsCommitProof::new(
                slice::from_ref(&staged_put),
                slice::from_ref(&staged_link),
                None,
            );
            commit.writes.push(staged_put);
            commit.links.push(staged_link);
            commit.links.push(add_link(
                "acme.Order",
                "o1",
                "lines",
                "acme.OrderLine",
                "l2",
            ));
            proof
        }
        StagedCase::SameRootDeclaredTypeSubstitution => {
            let proof = OwnedRowsCommitProof::new(
                slice::from_ref(&staged_put),
                slice::from_ref(&staged_link),
                None,
            );
            commit
                .writes
                .push(put_write("acme.DiscountedLine", "l1", FactVersion::ABSENT));
            commit.links.push(staged_link);
            proof
        }
        StagedCase::PutProofWithDeleteCommit => {
            let put_l2 = put_write("acme.OrderLine", "l2", FactVersion(1));
            let proof = OwnedRowsCommitProof::new(slice::from_ref(&put_l2), &[], None);
            commit.writes.push(staged_del);
            proof
        }
        StagedCase::DeleteProofWithPutCommit => {
            let del_l1 = delete_write("acme.OrderLine", "l1", FactVersion::ABSENT);
            let proof = OwnedRowsCommitProof::new(slice::from_ref(&del_l1), &[], None);
            commit.writes.push(staged_put);
            proof
        }
        StagedCase::PutProofWithDifferentValues => {
            let proof = OwnedRowsCommitProof::new(slice::from_ref(&staged_put), &[], None);
            commit.writes.push(put_write_with(
                "acme.OrderLine",
                "l1",
                FactVersion::ABSENT,
                "tampered",
            ));
            proof
        }
        StagedCase::PutProofWithDifferentExpected => {
            let expected_v1 = put_write("acme.OrderLine", "l1", FactVersion(1));
            let proof = OwnedRowsCommitProof::new(slice::from_ref(&expected_v1), &[], None);
            commit.writes.push(staged_put);
            proof
        }
        StagedCase::AddLinkProofWithRemoveCommit => {
            let proof = OwnedRowsCommitProof::new(
                slice::from_ref(&staged_put),
                slice::from_ref(&staged_link),
                None,
            );
            commit.writes.push(staged_put);
            commit.links.push(remove_link(
                "acme.Order",
                "o1",
                "lines",
                "acme.OrderLine",
                "l1",
            ));
            proof
        }
        StagedCase::OmittedStagedFact => {
            let proof = OwnedRowsCommitProof::new(
                &[staged_put.clone(), staged_del],
                slice::from_ref(&staged_link),
                None,
            );
            commit.writes.push(staged_put);
            commit.links.push(staged_link);
            proof
        }
        StagedCase::OmittedStagedLink => {
            let proof = OwnedRowsCommitProof::new(
                slice::from_ref(&staged_put),
                slice::from_ref(&staged_link),
                None,
            );
            commit.writes.push(staged_put);
            proof
        }
    };
    commit
        .writes
        .push(put_write("acme.Customer", "c-side", FactVersion::ABSENT));
    (proof, commit)
}

#[test]
fn unproved_protected_fact_writes_are_refused_and_unprotected_admitted()
-> Result<(), Box<dyn std::error::Error>> {
    let defs = fixture_defs()?;
    let catalog = TypeCatalog::new(defs.iter());
    let model = CommitModel::new(&catalog);

    let cases = [
        ("acme.OrderLine", "l1", false, None, true),
        ("acme.OrderLine", "l1", true, Some("acme.OrderLine"), true),
        ("acme.DiscountedLine", "l2", false, None, true),
        ("acme.Entity", "l3", true, Some("acme.OrderLine"), true),
        (OWNED_ROWS_TYPE, "m1", false, None, true),
        (OWNED_ROWS_TYPE, "m1", true, Some(OWNED_ROWS_TYPE), true),
        ("acme.Order", "o1", true, Some("acme.Order"), true),
        (
            "acme.PriorityOrder",
            "o2",
            true,
            Some("acme.PriorityOrder"),
            true,
        ),
        ("acme.Entity", "o3", true, Some("acme.Order"), true),
        ("acme.Order", "o4", false, None, false),
        ("acme.PriorityOrder", "o5", false, None, false),
        ("acme.Customer", "c1", false, None, false),
        ("acme.Customer", "c2", true, Some("acme.Customer"), false),
        (ACTION_CALL_TYPE, "a1", false, None, false),
        (NAMING_SERIES_COUNTER_TYPE, "n1", false, None, false),
    ];

    check_property(
        cases,
        |(ty, id, is_delete, live_concrete, should_refuse)| {
            let mut commit = CellCommit::<(), (), ()>::empty();
            let expected = if live_concrete.is_some() {
                FactVersion(1)
            } else {
                FactVersion::ABSENT
            };
            let write = if is_delete {
                delete_write(ty, id, expected)
            } else {
                put_write(ty, id, expected)
            };
            let canonical = model.canonical(&write.key);
            let view = match live_concrete {
                Some(concrete) => StubView::new().with_live(canonical, concrete),
                None => StubView::new(),
            };
            commit.writes.push(write);
            let outcome = Proposed::new(&commit)
                .authorize(None, None)
                .and_then(|auth| auth.check(&model, &view));
            if should_refuse {
                assert!(
                    matches!(outcome, Err(CommitError::OwnedRowsProtected { .. })),
                    "expected OwnedRowsProtected for {ty}/{id} delete={is_delete}, got {outcome:?}"
                );
            } else {
                assert!(
                    outcome.is_ok(),
                    "expected admission for {ty}/{id} delete={is_delete}, got {outcome:?}"
                );
            }
        },
    );
    Ok(())
}

#[test]
fn unproved_protected_link_writes_are_refused_without_cross_type_key_collision()
-> Result<(), Box<dyn std::error::Error>> {
    let defs = fixture_defs()?;
    let catalog = TypeCatalog::new(defs.iter());
    let model = CommitModel::new(&catalog);

    let cases = [
        (
            add_link("acme.Order", "o1", "lines", "acme.OrderLine", "l1"),
            None,
            true,
        ),
        (
            add_link(
                "acme.PriorityOrder",
                "o1",
                "lines",
                "acme.DiscountedLine",
                "l1",
            ),
            None,
            true,
        ),
        (
            add_link("acme.Order", "o1", "customer", "acme.Entity", "x1"),
            Some((FactKey::new("acme.Entity", "x1"), "acme.OrderLine")),
            true,
        ),
        (
            add_link("acme.Order", "o1", "customer", "acme.Customer", "shared-id"),
            None,
            false,
        ),
    ];

    check_property(cases, |(link, live, should_refuse)| {
        let mut commit = CellCommit::<(), (), ()>::empty();
        let mut view = StubView::new()
            .with_live(
                model.canonical(&FactKey::new("acme.Order", "o1")),
                "acme.Order",
            )
            .with_live(
                model.canonical(&FactKey::new("acme.Customer", "shared-id")),
                "acme.Customer",
            );
        if let Some((canonical, concrete)) = live {
            view = view.with_live(canonical, concrete);
        }
        commit.links.push(link);
        let outcome = Proposed::new(&commit)
            .authorize(None, None)
            .and_then(|auth| auth.check(&model, &view));
        if should_refuse {
            assert!(
                matches!(outcome, Err(CommitError::OwnedRowsProtected { .. })),
                "expected OwnedRowsProtected, got {outcome:?}"
            );
        } else {
            assert!(outcome.is_ok(), "expected admission, got {outcome:?}");
        }
    });
    Ok(())
}

#[test]
fn staged_proof_admits_exact_subset_and_refuses_extra_mismatched_or_omitted_writes()
-> Result<(), Box<dyn std::error::Error>> {
    let defs = fixture_defs()?;
    let catalog = TypeCatalog::new(defs.iter());
    let model = CommitModel::new(&catalog);

    let cases = [
        (StagedCase::ExactStaged, false),
        (StagedCase::ExactStagedNormalizedHostValues, false),
        (StagedCase::ExactStagedWithSameIdOtherRootLink, false),
        (StagedCase::ExtraUnapprovedFact, true),
        (StagedCase::ExtraUnapprovedLink, true),
        (StagedCase::SameRootDeclaredTypeSubstitution, true),
        (StagedCase::PutProofWithDeleteCommit, true),
        (StagedCase::DeleteProofWithPutCommit, true),
        (StagedCase::PutProofWithDifferentValues, true),
        (StagedCase::PutProofWithDifferentExpected, true),
        (StagedCase::AddLinkProofWithRemoveCommit, true),
        (StagedCase::OmittedStagedFact, true),
        (StagedCase::OmittedStagedLink, true),
    ];

    check_property(cases, |(mode, should_refuse)| {
        let view = StubView::new()
            .with_live(
                model.canonical(&FactKey::new("acme.Order", "o1")),
                "acme.Order",
            )
            .with_live(
                model.canonical(&FactKey::new("acme.OrderLine", "l2")),
                "acme.OrderLine",
            )
            .with_live(
                model.canonical(&FactKey::new("acme.Vendor", "l1")),
                "acme.Vendor",
            );
        let (proof, commit) = build_staged_case(mode);
        let outcome = Proposed::new(&commit)
            .authorize(Some(proof), None)
            .and_then(|auth| auth.check(&model, &view));
        if should_refuse {
            assert!(
                matches!(outcome, Err(CommitError::OwnedRowsProtected { .. })),
                "expected OwnedRowsProtected, got {outcome:?}"
            );
        } else {
            assert!(outcome.is_ok(), "expected admission, got {outcome:?}");
        }
    });
    Ok(())
}
