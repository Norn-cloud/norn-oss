use transparency_sha2::{Digest as _, Sha256};

use super::{
    Checkpoint, ConsistencyProof, InclusionProof, ReceiptLog, rfc6962_consistency_path,
    rfc6962_inclusion_path,
};
use crate::hegel_support::{TestCase, VecOf, cases, draw};

const LEAF: &str = "[ -~]{0,16}";

fn split(n: usize) -> usize {
    let mut k: usize = 1;
    while k.saturating_mul(2) < n {
        k = k.saturating_mul(2);
    }
    k
}

fn mth(leaves: &[String]) -> Vec<u8> {
    let mut hasher = Sha256::new();
    match leaves {
        [] => {}
        [leaf] => {
            hasher.update([0_u8]);
            hasher.update(leaf.as_bytes());
        }
        _ => {
            let k = split(leaves.len());
            hasher.update([1_u8]);
            hasher.update(mth(&leaves[..k]));
            hasher.update(mth(&leaves[k..]));
        }
    }
    hasher.finalize().to_vec()
}

fn path(m: usize, leaves: &[String]) -> Vec<u8> {
    if leaves.len() <= 1 {
        return Vec::new();
    }
    let k = split(leaves.len());
    let (mut out, sibling) = if m < k {
        (path(m, &leaves[..k]), mth(&leaves[k..]))
    } else {
        (path(m.saturating_sub(k), &leaves[k..]), mth(&leaves[..k]))
    };
    out.extend(sibling);
    out
}

fn subproof(m: usize, leaves: &[String], whole: bool) -> Vec<u8> {
    if m == leaves.len() {
        return if whole { Vec::new() } else { mth(leaves) };
    }
    let k = split(leaves.len());
    let (mut out, sibling) = if m <= k {
        (subproof(m, &leaves[..k], whole), mth(&leaves[k..]))
    } else {
        (
            subproof(m.saturating_sub(k), &leaves[k..], false),
            mth(&leaves[..k]),
        )
    };
    out.extend(sibling);
    out
}

fn size(n: usize) -> u64 {
    u64::try_from(n).expect("small tree")
}

fn checkpoint(leaves: &[String]) -> Checkpoint {
    Checkpoint::new(mth(leaves).try_into().expect("digest"), size(leaves.len()))
}

fn log_of(leaves: &[String]) -> ReceiptLog {
    let mut log = ReceiptLog::new();
    for leaf in leaves {
        log.push(leaf.clone());
    }
    log
}

fn tampered(tc: &TestCase, mut proof: Vec<u8>) -> Option<Vec<u8>> {
    let at = draw(tc, 0..proof.len().max(1));
    let byte = proof.get_mut(at)?;
    *byte ^= draw(tc, 1..=u8::MAX);
    Some(proof)
}

#[hegel::test(cases(128))]
fn receipt_log_roots_and_subtrees_match_the_rfc6962_tree_hash(tc: TestCase) {
    let leaves = draw(&tc, VecOf(LEAF, 0..48_usize));
    let log = log_of(&leaves);
    let root = log.root();
    assert_eq!(root.num_leaves(), size(leaves.len()));
    assert_eq!(root.as_bytes().as_slice(), mth(&leaves).as_slice());
    let end = draw(&tc, 0..=leaves.len());
    let start = draw(&tc, 0..=end);
    let subtree = log.subtree_hash_in_memory(size(start), size(end));
    assert_eq!(subtree.map(Vec::from), Some(mth(&leaves[start..end])));
}

#[hegel::test(cases(128))]
fn inclusion_paths_match_rfc6962_and_only_the_proven_leaf_verifies(tc: TestCase) {
    let leaves = draw(&tc, VecOf(LEAF, 1..48_usize));
    let m = draw(&tc, 0..leaves.len());
    let log = log_of(&leaves);
    let mut ours = Vec::new();
    let mut hash = |s, e| Ok(log.subtree_hash_in_memory(s, e).expect("subtree"));
    rfc6962_inclusion_path(size(m), 0, log.len, &mut hash, &mut ours).expect("inclusion path");
    assert_eq!(ours, path(m, &leaves));
    let root = checkpoint(&leaves);
    let proof = InclusionProof::try_from_bytes(ours.clone()).expect("wire proof");
    assert!(root.verify_inclusion(&leaves[m], size(m), &proof).is_ok());
    assert!(
        root.verify_inclusion(&leaves[m], size(leaves.len()), &proof)
            .is_err()
    );
    let other = draw(&tc, LEAF);
    assert_eq!(
        root.verify_inclusion(&other, size(m), &proof).is_ok(),
        other == leaves[m]
    );
    if let Some(bad) = tampered(&tc, ours) {
        assert!(
            InclusionProof::try_from_bytes(bad)
                .is_ok_and(|bad| root.verify_inclusion(&leaves[m], size(m), &bad).is_err())
        );
    }
}

#[hegel::test(cases(128))]
fn consistency_proofs_match_rfc6962_and_refuse_forks_and_the_empty_tree(tc: TestCase) {
    let leaves = draw(&tc, VecOf(LEAF, 1..48_usize));
    let m = draw(&tc, 1..=leaves.len());
    let log = log_of(&leaves);
    let mut ours = Vec::new();
    let mut hash = |s, e| Ok(log.subtree_hash_in_memory(s, e).expect("subtree"));
    rfc6962_consistency_path(size(m), 0, log.len, true, &mut hash, &mut ours)
        .expect("consistency path");
    assert_eq!(ours, subproof(m, &leaves, true));
    let new = checkpoint(&leaves);
    let proof = ConsistencyProof::try_from_bytes(ours.clone()).expect("wire proof");
    assert!(
        new.verify_consistency(&checkpoint(&leaves[..m]), &proof)
            .is_ok()
    );
    assert!(new.verify_consistency(&checkpoint(&[]), &proof).is_err());
    let mut forked = leaves[..m].to_vec();
    let at = draw(&tc, 0..m);
    forked[at] = draw(&tc, LEAF);
    assert_eq!(
        new.verify_consistency(&checkpoint(&forked), &proof).is_ok(),
        forked[..] == leaves[..m]
    );
    if let Some(bad) = tampered(&tc, ours) {
        assert!(ConsistencyProof::try_from_bytes(bad).is_ok_and(|bad| {
            new.verify_consistency(&checkpoint(&leaves[..m]), &bad)
                .is_err()
        }));
    }
}
