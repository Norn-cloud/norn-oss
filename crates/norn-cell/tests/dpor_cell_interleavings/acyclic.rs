use std::convert::Infallible;

use norn_ir::{Multiplicity, ObjectTypeName};
use norn_kernel::{CommitView, Consumed, LinkReadTarget, Proposed};

use super::{
    CellHost, Command, Commit, CommitError, CommitModel, FactKey, FactVersion, ITEM, JsonObject,
    LinkKey, LinkMutation, LinkWrite, MemHost, MemoryCell, PARENT, Suite, Tag, TypeCatalog, fk,
    link_add, ok, put, some, tag,
};

const EDGES: [(u8, &str, &str); 6] = [
    (1, "a", "b"),
    (2, "b", "a"),
    (4, "a", "c"),
    (8, "c", "a"),
    (16, "b", "c"),
    (32, "c", "b"),
];

fn acyclic(mask: u8) -> bool {
    ["abc", "acb", "bac", "bca", "cab", "cba"]
        .iter()
        .any(|order| {
            EDGES.iter().all(|&(bit, src, dst)| {
                mask & bit == 0 || some(order.find(src)) < some(order.find(dst))
            })
        })
}

fn delta(before: u8, after: u8) -> Commit {
    let mut batch = Commit::empty();
    for (bit, src, dst) in EDGES {
        if (before ^ after) & bit == 0 {
            continue;
        }
        let (src, dst) = (fk(ITEM, src), fk(ITEM, dst));
        if after & bit == 0 {
            batch.links.push(LinkWrite {
                key: LinkKey::new(src, PARENT, dst),
                expected: FactVersion(1),
                mutation: LinkMutation::Remove,
            });
        } else {
            batch.links.extend(link_add(&src, PARENT, &dst).links);
        }
    }
    batch
}

fn graph_suite() -> Suite {
    let mut suite = Suite::new();
    let role = some(suite.0.first_mut().and_then(|ty| ty.links.first_mut()));
    role.acyclic = true;
    role.cardinality.to = Multiplicity::Many;
    suite
}

const CHILD: &str = "dpor.Child";

fn inherited() -> Suite {
    let mut suite = graph_suite();
    let roles = &some(suite.0.first()).links;
    suite.0.push(ok(serde_json::from_value(serde_json::json!({
        "name": CHILD, "extends": ITEM, "links": roles
    }))));
    suite
}

pub(crate) fn inherited_role_regression() {
    let suite = inherited();
    let catalog = TypeCatalog::new(&suite.0);
    let model = CommitModel::new(&catalog);
    let a = fk(ITEM, "a");
    let b = fk(CHILD, "b");
    let slot = fk(super::SLOT, "slot");
    let (mut mem, mut sql) = suite.hosts();
    let mut commit = |request: Commit, expected| {
        assert_eq!(tag(&mem.commit(request.clone())), expected);
        assert_eq!(tag(&sql.commit(request)), expected);
    };
    for key in [&a, &b, &slot] {
        commit(put(key, 0, 1), Tag::Ok);
    }
    for role in [PARENT, super::SLOT_LINK] {
        assert_eq!(
            model.link_owner(&b.object_type, role),
            Some(a.object_type.clone())
        );
    }
    let add = link_add(&a, PARENT, &b);
    let reverse = link_add(&b, PARENT, &a);
    let mut both = add.clone();
    both.links.extend(reverse.links.clone());
    commit(both, Tag::Cycle);
    commit(add, Tag::Ok);
    commit(reverse, Tag::Cycle);
    let first = link_add(&a, super::SLOT_LINK, &slot);
    let second = link_add(&b, super::SLOT_LINK, &slot);
    let mut both = first.clone();
    both.links.extend(second.links.clone());
    commit(both, Tag::LinkCardinality);
    commit(first, Tag::Ok);
    commit(second, Tag::LinkCardinality);
}

#[test]
fn inherited_roles_and_new_nodes_match_the_topological_oracle_on_both_hosts() {
    let suite = inherited();
    let mut initial = delta(0, 1);
    for key in [fk(ITEM, "a"), fk(CHILD, "b")] {
        initial.writes.extend(put(&key, 0, 1).writes);
    }
    let c = fk(ITEM, "c");
    let mut accepted = 0_usize;
    for after in 0..64 {
        let (mut mem, mut sql) = suite.hosts();
        ok(mem.commit(initial.clone()));
        ok(sql.commit(initial.clone()));
        let mut edit = delta(1, after);
        edit.writes.extend(put(&c, 0, 1).writes);
        let allowed = acyclic(after);
        accepted = accepted.saturating_add(usize::from(allowed));
        let expected = if allowed { Tag::Ok } else { Tag::Cycle };
        assert_eq!(tag(&mem.commit(edit.clone())), expected, "mask {after}");
        edit.links.reverse();
        assert_eq!(tag(&sql.commit(edit)), expected, "mask {after}");
        assert_eq!(ok(mem.load(&c)).exists(), allowed);
        assert_eq!(ok(sql.load(&c)).exists(), allowed);
        let final_mask = if allowed { after } else { 1 };
        for (bit, src, dst) in EDGES {
            let key = LinkKey::new(fk(ITEM, src), PARENT, fk(ITEM, dst));
            let expected = final_mask & bit != 0;
            assert_eq!(
                ok(mem.load_link(&key)).exists(),
                expected,
                "mask {after}, {key:?}"
            );
            assert_eq!(
                ok(sql.load_link(&key)).exists(),
                expected,
                "mask {after}, {key:?}"
            );
        }
    }
    assert_eq!(accepted, 25);
}

#[test]
fn every_three_node_dag_edit_agrees_with_a_topological_order() {
    let suite = graph_suite();
    let mut counts = [0_usize; 2];
    for before in (0..64).filter(|mask| acyclic(*mask)) {
        let mut initial = delta(0, before);
        for id in ["a", "b", "c"] {
            initial.writes.extend(put(&fk(ITEM, id), 0, 1).writes);
        }
        for after in 0..64 {
            let mut edit = delta(before, after);
            let accepted = acyclic(after);
            for _ in 0..2 {
                let mut host: MemHost =
                    MemoryCell::new(|c: &Command<JsonObject>| c.payload.clone())
                        .with_types(suite.0.clone());
                ok(host.commit(initial.clone()));
                let expected = if accepted { Tag::Ok } else { Tag::Cycle };
                assert_eq!(
                    tag(&host.commit(edit.clone())),
                    expected,
                    "{before} -> {after}"
                );
                let final_mask = if accepted { after } else { before };
                for (bit, src, dst) in EDGES {
                    let key = LinkKey::new(fk(ITEM, src), PARENT, fk(ITEM, dst));
                    assert_eq!(ok(host.load_link(&key)).exists(), final_mask & bit != 0);
                }
                let count = some(counts.get_mut(usize::from(accepted)));
                *count = count.saturating_add(1);
                edit.links.reverse();
            }
        }
    }
    assert_eq!(counts, [1_950, 1_250]);
}

struct Adjacency(Option<Vec<LinkReadTarget>>);

impl CommitView for Adjacency {
    type Error = Infallible;

    fn pending(&self, _: &Consumed) -> Result<bool, Self::Error> {
        Ok(false)
    }

    fn version(&self, _: &FactKey) -> Result<FactVersion, Self::Error> {
        Ok(FactVersion(1))
    }

    fn concrete(&self, key: &FactKey) -> Result<Option<ObjectTypeName>, Self::Error> {
        Ok(Some(key.object_type.clone()))
    }

    fn link_targets(
        &self,
        source: &FactKey,
        _: &str,
    ) -> Result<Option<Vec<LinkReadTarget>>, Self::Error> {
        Ok(if source.key == "a" {
            self.0.clone()
        } else {
            Some(Vec::new())
        })
    }
}

#[test]
fn missing_or_over_budget_adjacency_cannot_certify_a_dag() {
    let suite = graph_suite();
    let catalog = TypeCatalog::new(&suite.0);
    let model = CommitModel::new(&catalog);
    let a = fk(ITEM, "a");
    let request = link_add(&a, PARENT, &fk(ITEM, "b"));
    let check = |view| {
        ok(Proposed::new(&request).authorize::<Infallible>(None, None))
            .check(&model, &view)
            .map(|_| ())
    };
    let edge = |id: &str| LinkReadTarget {
        key: LinkKey::new(a.clone(), PARENT, fk(ITEM, id)),
        version: FactVersion(1),
    };
    assert!(check(Adjacency(Some(Vec::new()))).is_ok());
    let limits = norn_ir::ResourceLimitProfile::norn_limits_v1().slice;
    let mut count: Vec<_> = (1..limits.max_records)
        .map(|id| edge(&id.to_string()))
        .collect();
    assert!(check(Adjacency(Some(count.clone()))).is_ok());
    count.push(edge("extra"));
    let bytes = usize::try_from(limits.max_canonical_bytes).unwrap_or_default();
    assert!(
        check(Adjacency(Some(vec![edge(
            &"x".repeat(bytes.saturating_sub(1))
        )])))
        .is_ok()
    );
    for incomplete in [None, Some(count), Some(vec![edge(&"x".repeat(bytes))])] {
        assert!(matches!(
            check(Adjacency(incomplete)),
            Err(CommitError::TraversalLimitExceeded { .. })
        ));
    }
}
