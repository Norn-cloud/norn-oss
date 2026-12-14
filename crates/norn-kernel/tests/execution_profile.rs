#![allow(
    clippy::expect_used,
    missing_docs,
    reason = "boundary scenario assertions"
)]
use crate::support::{assert_hegel, commit_writes, delete_fact, jv};
use norn_ir::ObjectTypeName;
use norn_kernel::execution_profile::AtomicOwnership::{Foreign, Local, Unknown};
use norn_kernel::execution_profile::{AtomicOwnership, supports_local};
use norn_kernel::{
    CellCommit, CommitError, CommitModel, CommitView, Consumed, FactExpectation, FactKey,
    FactVersion, LinkKey, PredicateQuery, PredicateReadExpectation, PredicateReadMember,
    TypeCatalog, check_commit,
};
use norn_testkit::cell_host::{law_key, law_object_types};
use norn_testkit::hegel::generators as gs;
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
        let remote = key.key == "foreign" || self.partition.as_ref() == Some(&key.object_type);
        Ok(if remote { self.ownership } else { Local })
    }
    fn consumed_ownership(&self, _: &Consumed) -> Result<AtomicOwnership, Infallible> {
        Ok(self.ownership)
    }
    fn pending(&self, _: &Consumed) -> Result<bool, Infallible> {
        let calls = &self.pending_calls;
        calls.set(calls.get().checked_add(1).expect("pending call count"));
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
        let foreign = FactKey::new(key.object_type.as_str(), "foreign");
        let edge = self
            .hidden
            .then(|| LinkKey::new(key.clone(), "next", foreign));
        Ok(edge.into_iter().collect())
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
fn assert_boundary(commit: &CellCommit<(), (), ()>, model: CommitModel<'_, '_>, boundary: &View) {
    let result = check_commit(commit, &model, boundary);
    if boundary.ownership == Local {
        assert!(result.is_ok(), "{result:?}");
    } else {
        assert!(
            matches!(result, Err(CommitError::AtomicBoundary { .. })),
            "{result:?}"
        );
    }
}
fn foreign_reads(count: usize) -> CellCommit<(), (), ()> {
    let key = FactKey::new(law_key(1).object_type.as_str(), "foreign");
    let read = FactExpectation {
        key,
        expected: FactVersion::ABSENT,
    };
    CellCommit {
        reads: vec![read; count],
        ..CellCommit::empty()
    }
}
#[test]
fn explicit_and_discovered_dependencies_must_be_owned_locally() {
    let types = law_object_types();
    let catalog = TypeCatalog::new(&types);
    let model = CommitModel::new(&catalog);
    let read = foreign_reads(1);
    let delete = commit_writes::<(), (), ()>(vec![delete_fact(law_key(1), FactVersion::ABSENT)]);
    assert_hegel(|tc| {
        let ownership =
            [Local, Foreign, Unknown][usize::from(tc.draw(gs::integers::<u8>().max_value(2)))];
        assert_eq!(supports_local(ownership), ownership == Local);
        assert_boundary(&read, model, &view(ownership, false));
        if ownership != Local {
            assert_boundary(&delete, model, &view(ownership, true));
        }
    });
}
#[test]
fn predicate_partition_ownership_is_checked_even_with_zero_members() {
    let mut types = law_object_types();
    let parent = types.first().expect("base type").name.clone();
    types.push(jv(json!({"name":"test.PartitionChild","extends":parent})));
    let catalog = TypeCatalog::new(&types);
    let model = CommitModel::new(&catalog);
    let types_in_partition = [parent, ObjectTypeName("test.PartitionChild".into())];
    assert_hegel(|tc| {
        let ty = &types_in_partition[usize::from(tc.draw(gs::booleans()))];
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
        for ownership in [Local, Foreign, Unknown] {
            let boundary = View {
                partition: Some(ty.clone()),
                ..view(ownership, false)
            };
            assert_boundary(&proposal, model, &boundary);
        }
    });
}
#[test]
fn foreign_delivery_and_shape_refusals_precede_pending_probes_and_keep_their_codes() {
    let types = law_object_types();
    let catalog = TypeCatalog::new(&types);
    let model = CommitModel::new(&catalog);
    assert_hegel(|tc| {
        let id = tc.draw(gs::from_regex("[a-z][a-z0-9-]{0,11}"));
        let n = tc.draw(gs::integers::<u64>());
        let consumed = match tc.draw(gs::integers::<u8>().max_value(2)) {
            0 => Consumed::Timer {
                id: norn_kernel::TimerId(id),
                incarnation: norn_kernel::LedgerSeq(n),
            },
            1 => Consumed::Result {
                command: norn_kernel::CommandId(id),
                generation: norn_kernel::Generation(n),
            },
            _ => Consumed::Observation {
                id: norn_kernel::ObservationId(id),
            },
        };
        let proposal = CellCommit::<(), (), ()>::empty().consuming(consumed.clone());
        for ownership in [Foreign, Unknown] {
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
        let local = view(Local, false);
        check_commit(&proposal, &model, &local).expect("co-located delivery");
        assert_eq!(local.pending_calls.get(), 1);
    });
    let boundary = view(Foreign, false);
    let result = check_commit(&foreign_reads(2), &model, &boundary);
    assert!(
        matches!(result, Err(CommitError::DuplicateKey { .. })),
        "pre-storage shape refusal must not be overwritten by atomic_ownership, got {result:?}"
    );
    let commit: CommitError<Infallible> = CommitError::AtomicBoundary { key: law_key(1) };
    let decision: norn_kernel::DecisionRefusal<Infallible> =
        norn_kernel::DecisionRefusal::AtomicBoundary { key: law_key(1) };
    assert_eq!(commit.code(), "core.txn.atomic_boundary");
    assert_eq!(decision.code(), commit.code());
    assert_eq!(decision.category(), commit.category());
}
