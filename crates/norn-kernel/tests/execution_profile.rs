#![allow(
    clippy::expect_used,
    missing_docs,
    reason = "boundary scenario assertions"
)]

use crate::support::{commit_writes, delete_fact, jv};
use norn_ir::ObjectTypeName;
use norn_kernel::execution_profile::{AtomicOwnership, supports_local};
use norn_kernel::{
    CellCommit, CommitError, CommitModel, CommitView, Consumed, FactExpectation, FactKey,
    FactVersion, LinkKey, PredicateQuery, PredicateReadExpectation, PredicateReadMember,
    TypeCatalog, check_commit,
};
use norn_testkit::cell_host::{law_key, law_object_types};
use norn_testkit::proptest::prelude::*;
use serde_json::json;
use std::collections::BTreeMap;
use std::convert::Infallible;

struct View {
    ownership: AtomicOwnership,
    hidden: bool,
    partition: Option<ObjectTypeName>,
    pending_calls: std::cell::Cell<usize>,
}
impl CommitView for View {
    type Error = Infallible;
    fn atomic_ownership(&self, key: &FactKey) -> Result<AtomicOwnership, Infallible> {
        Ok(
            if key.key == "foreign" || self.partition.as_ref() == Some(&key.object_type) {
                self.ownership
            } else {
                AtomicOwnership::Local
            },
        )
    }
    fn consumed_ownership(&self, _: &Consumed) -> Result<AtomicOwnership, Infallible> {
        Ok(self.ownership)
    }
    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        self.pending_calls.set(
            self.pending_calls
                .get()
                .checked_add(1)
                .expect("pending call count"),
        );
        Ok(true)
    }
    fn version(&self, _: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion::ABSENT)
    }
    fn concrete(&self, _: &FactKey) -> Result<Option<ObjectTypeName>, Infallible> {
        Ok(None)
    }
    fn link_version(&self, _: &LinkKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion::ABSENT)
    }
    fn predicate_members(
        &self,
        _: &PredicateQuery,
        _: usize,
    ) -> Result<Option<Vec<PredicateReadMember>>, Infallible> {
        Ok(Some(Vec::new()))
    }

    fn links_of(&self, key: &FactKey) -> Result<Vec<LinkKey>, Infallible> {
        Ok(if self.hidden {
            vec![LinkKey::new(
                key.clone(),
                "next",
                FactKey::new(key.object_type.as_str(), "foreign"),
            )]
        } else {
            vec![]
        })
    }
}

fn view(ownership: AtomicOwnership, hidden: bool) -> View {
    View {
        ownership,
        hidden,
        partition: None,
        pending_calls: std::cell::Cell::default(),
    }
}

#[test]
fn explicit_and_discovered_dependencies_must_be_owned_locally() {
    let types = law_object_types();
    let catalog = TypeCatalog::new(&types);
    let model = CommitModel::new(&catalog);
    let foreign = FactKey::new(law_key(1).object_type.as_str(), "foreign");
    let read = CellCommit::<(), (), ()> {
        reads: vec![FactExpectation {
            key: foreign,
            expected: FactVersion::ABSENT,
        }],
        ..CellCommit::empty()
    };
    let delete = commit_writes::<(), (), ()>(vec![delete_fact(law_key(1), FactVersion::ABSENT)]);
    for ownership in [
        AtomicOwnership::Local,
        AtomicOwnership::Foreign,
        AtomicOwnership::Unknown,
    ] {
        let result = check_commit(&read, &model, &view(ownership, false));
        assert_eq!(result.is_ok(), ownership == AtomicOwnership::Local);
        if ownership != AtomicOwnership::Local {
            assert!(matches!(result, Err(CommitError::AtomicBoundary { .. })));
            let result = check_commit(&delete, &model, &view(ownership, true));
            assert!(
                matches!(result, Err(CommitError::AtomicBoundary { .. })),
                "{result:?}"
            );
        }
    }
}

#[test]
fn predicate_partition_ownership_is_checked_even_with_zero_members() {
    let mut types = law_object_types();
    let parent = types.first().expect("base type").name.clone();
    types.push(jv(json!({"name":"test.PartitionChild","extends":parent})));
    let catalog = TypeCatalog::new(&types);
    let model = CommitModel::new(&catalog);
    for ty in [parent, ObjectTypeName("test.PartitionChild".into())] {
        let proposal = CellCommit::<(), (), ()> {
            predicate_reads: vec![PredicateReadExpectation {
                predicate: PredicateQuery {
                    object_type: ty.clone(),
                    filter: BTreeMap::new(),
                    window: None,
                },
                members: Vec::new(),
            }],
            ..CellCommit::empty()
        };
        for ownership in [
            AtomicOwnership::Local,
            AtomicOwnership::Foreign,
            AtomicOwnership::Unknown,
        ] {
            let boundary = View {
                partition: Some(ty.clone()),
                ..view(ownership, false)
            };
            let result = check_commit(&proposal, &model, &boundary);
            assert_eq!(
                result.is_ok(),
                ownership == AtomicOwnership::Local,
                "{ty:?} {ownership:?}"
            );
            if ownership != AtomicOwnership::Local {
                assert!(matches!(result, Err(CommitError::AtomicBoundary { .. })));
            }
        }
    }
}

proptest! {
    #[test]
    fn unresolved_ownership_never_gains_support(foreign in any::<bool>()) {
        let ownership = if foreign { AtomicOwnership::Foreign } else { AtomicOwnership::Unknown };
        prop_assert!(!supports_local(ownership));
        prop_assert!(supports_local(AtomicOwnership::Local));
    }
}

#[test]
fn foreign_and_unknown_delivery_consumption_refuses_before_pending_or_effects() {
    let types = law_object_types();
    let catalog = TypeCatalog::new(&types);
    let model = CommitModel::new(&catalog);
    let deliveries = [
        Consumed::Timer {
            id: norn_kernel::TimerId("timer".into()),
            incarnation: norn_kernel::LedgerSeq(1),
        },
        Consumed::Result {
            command: norn_kernel::CommandId("command".into()),
            generation: norn_kernel::Generation(1),
        },
        Consumed::Observation {
            id: norn_kernel::ObservationId("observation".into()),
        },
    ];
    for consumed in deliveries {
        let proposal = CellCommit {
            consumes: Some(consumed.clone()),
            ..CellCommit::<(), (), ()>::empty()
        };
        for ownership in [AtomicOwnership::Foreign, AtomicOwnership::Unknown] {
            let boundary = view(ownership, false);
            let result = check_commit(&proposal, &model, &boundary);
            assert!(
                matches!(&result, Err(CommitError::AtomicDeliveryBoundary { consumed: found }) if *found == consumed)
            );
            assert_eq!(boundary.pending_calls.get(), 0);
            assert_eq!(
                result.as_ref().expect_err("foreign delivery").code(),
                "core.txn.atomic_boundary"
            );
        }
        let local = view(AtomicOwnership::Local, false);
        check_commit(&proposal, &model, &local).expect("co-located delivery");
        assert_eq!(local.pending_calls.get(), 1);
    }
}

#[test]
fn shape_refusal_returns_before_probing_atomic_ownership() {
    let types = law_object_types();
    let catalog = TypeCatalog::new(&types);
    let model = CommitModel::new(&catalog);
    let foreign_key = FactKey::new(law_key(1).object_type.as_str(), "foreign");
    let duplicate_proposal: CellCommit<(), (), ()> = CellCommit {
        reads: vec![
            FactExpectation {
                key: foreign_key.clone(),
                expected: FactVersion::ABSENT,
            },
            FactExpectation {
                key: foreign_key,
                expected: FactVersion::ABSENT,
            },
        ],
        ..CellCommit::empty()
    };
    let result = check_commit(
        &duplicate_proposal,
        &model,
        &view(AtomicOwnership::Foreign, false),
    );
    assert!(
        matches!(result, Err(CommitError::DuplicateKey { .. })),
        "pre-storage shape refusal must not be overwritten by atomic_ownership, got {result:?}"
    );
}

#[test]
fn boundary_code_survives_refusal_adapters() {
    let commit: CommitError<Infallible> = CommitError::AtomicBoundary { key: law_key(1) };
    let decision: norn_kernel::DecisionRefusal<Infallible> =
        norn_kernel::DecisionRefusal::AtomicBoundary { key: law_key(1) };
    assert_eq!(commit.code(), "core.txn.atomic_boundary");
    assert_eq!(decision.code(), commit.code());
    assert_eq!(decision.category(), commit.category());
}
