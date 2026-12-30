use std::collections::BTreeSet;

use ed25519_dalek::SigningKey;
use norn_cell_wasm::commitment_sync::{
    CommitmentHeader, EdgeCommitmentController, EdgeCommitmentWire, EdgeSyncError,
    OptimisticIntentEntry, StageIntentRequestWire, SyncAdvanceRequestWire, SyncSuffixStepWire,
    VerifiedEdgeAnchor, VerifiedSyncAdvance, derive_chain_root, derive_commitment_digest,
    encode_digest_hex, verify_witness_non_vacuity,
};
use norn_cell_wasm::{Definitions, Grant, LocalCell, Principal, Snapshot};
use norn_kernel::FactKey;

#[path = "support/treasury.rs"]
mod treasury;

const CELL_A: &str = "cell-treasury-1";
const CELL_B: &str = "cell-treasury-2";
const SCOPE_A: &str = "org:acme/ws:prod";
const SCOPE_B: &str = "org:acme/ws:staging";
const RECIPIENT_A: &str = "user:actor-a";
const RECIPIENT_B: &str = "user:actor-b";

fn digest(seed: u8) -> [u8; 32] {
    [seed; 32]
}

fn commitment_wire(header: &CommitmentHeader<'_>) -> EdgeCommitmentWire {
    let commitment_digest = derive_commitment_digest(header);
    EdgeCommitmentWire {
        cell_id: header.cell_id.to_owned(),
        scope_key: header.scope_key.to_owned(),
        recipient: header.recipient.to_owned(),
        epoch: header.epoch,
        commit_seq: header.commit_seq,
        chain_root: encode_digest_hex(header.chain_root),
        state_root: encode_digest_hex(header.state_root),
        policy_hash: encode_digest_hex(header.policy_hash),
        commitment_digest: encode_digest_hex(&commitment_digest),
    }
}

fn base_header<'a>(
    epoch: u64,
    commit_seq: u64,
    chain_root: &'a [u8; 32],
    state_root: &'a [u8; 32],
    policy_hash: &'a [u8; 32],
) -> CommitmentHeader<'a> {
    CommitmentHeader {
        cell_id: CELL_A,
        scope_key: SCOPE_A,
        recipient: RECIPIENT_A,
        epoch,
        commit_seq,
        chain_root,
        state_root,
        policy_hash,
    }
}

fn suffix_step(
    prev_chain_root: &[u8; 32],
    commit_seq: u64,
    epoch: u64,
    next_state_root: &[u8; 32],
    acked_intent_id: Option<&str>,
) -> (SyncSuffixStepWire, [u8; 32]) {
    let next_chain_root = derive_chain_root(
        prev_chain_root,
        commit_seq,
        epoch,
        next_state_root,
        acked_intent_id,
    );
    (
        SyncSuffixStepWire {
            commit_seq,
            epoch,
            prev_chain_root: encode_digest_hex(prev_chain_root),
            next_chain_root: encode_digest_hex(&next_chain_root),
            next_state_root: encode_digest_hex(next_state_root),
            acked_intent_id: acked_intent_id.map(str::to_owned),
        },
        next_chain_root,
    )
}

fn stage_request(intent_id: &str, action_id: &str, seed: u8) -> StageIntentRequestWire {
    StageIntentRequestWire {
        intent_id: intent_id.to_owned(),
        action_id: action_id.to_owned(),
        payload_digest: encode_digest_hex(&digest(seed)),
    }
}

#[test]
fn verus_non_vacuity_witness_holds_at_runtime() {
    assert!(verify_witness_non_vacuity());
}

#[test]
fn sealed_witnesses_verify_pin_stage_and_linear_advance() {
    let policy_v1 = digest(0x10);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor_wire = commitment_wire(&base_header(1, 10, &root0, &state0, &policy_v1));
    let anchor = VerifiedEdgeAnchor::pin(&anchor_wire).expect("valid anchor must verify");
    let intent =
        OptimisticIntentEntry::stage(&anchor, &stage_request("intent-w1", "treasury.post", 0x33))
            .expect("intent must stage against verified anchor");
    let state1 = digest(0x21);
    let (step1, root1) = suffix_step(&root0, 11, 1, &state1, Some("intent-w1"));
    let head1 = commitment_wire(&base_header(1, 11, &root1, &state1, &policy_v1));
    let advance = VerifiedSyncAdvance::verify(&anchor, &[step1], &head1, &[intent])
        .expect("valid suffix must produce sealed advance witness");
    assert_eq!(advance.retired_intent_ids(), &["intent-w1".to_owned()]);
    assert_eq!(advance.rebase_required_intent_ids(), <&[String]>::default());
    assert_eq!(advance.carry_forward_intent_ids(), <&[String]>::default());
    let next_anchor = advance.into_anchor();
    assert_eq!(next_anchor.commit_seq(), 11);
    assert_eq!(next_anchor.chain_root(), &root1);
}

#[test]
fn initial_pin_staging_contiguous_sync_and_intent_reconciliation() {
    let mut controller = EdgeCommitmentController::new();
    let policy_v1 = digest(0x10);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor0 = commitment_wire(&base_header(1, 10, &root0, &state0, &policy_v1));
    assert_eq!(controller.pin_commitment(&anchor0), Ok(anchor0.clone()));
    assert_eq!(controller.pinned_commitment(), Some(anchor0));

    assert!(
        controller
            .stage_optimistic_intent(&stage_request("intent-1", "treasury.approve", 0x31))
            .is_ok()
    );
    assert!(
        controller
            .stage_optimistic_intent(&stage_request("intent-2", "treasury.reconcile", 0x32))
            .is_ok()
    );
    assert_eq!(controller.pending_intents().len(), 2);

    let state1 = digest(0x21);
    let state2 = digest(0x22);
    let (step1, root1) = suffix_step(&root0, 11, 1, &state1, Some("intent-1"));
    let (step2, root2) = suffix_step(&root1, 12, 1, &state2, None);
    let head2 = commitment_wire(&base_header(1, 12, &root2, &state2, &policy_v1));

    let report = controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![step1, step2],
            server_head: head2.clone(),
        })
        .expect("valid contiguous suffix must admit");
    assert_eq!(report.anchor, head2);
    assert_eq!(report.retired_intent_ids, vec!["intent-1".to_owned()]);
    assert_eq!(report.rebase_required_intent_ids, Vec::<String>::new());
    assert_eq!(report.carry_forward_intent_ids, vec!["intent-2".to_owned()]);
    assert_eq!(report.pending.len(), 1);
    assert_eq!(report.pending[0].intent_id, "intent-2");
    assert!(!report.pending[0].rebase_required);
    assert_eq!(controller.pinned_commitment(), Some(head2));
}

#[test]
fn policy_and_epoch_changes_flag_unacked_intents_for_rebase() {
    let mut controller = EdgeCommitmentController::new();
    let policy_v1 = digest(0x10);
    let policy_v2 = digest(0x11);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor0 = commitment_wire(&base_header(1, 5, &root0, &state0, &policy_v1));
    controller
        .pin_commitment(&anchor0)
        .expect("anchor pin must succeed");
    controller
        .stage_optimistic_intent(&stage_request("intent-policy", "treasury.post", 0x41))
        .expect("intent staging must succeed");

    let state1 = digest(0x21);
    let (step1, root1) = suffix_step(&root0, 6, 1, &state1, None);
    let head1 = commitment_wire(&base_header(1, 6, &root1, &state1, &policy_v2));
    let report = controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![step1],
            server_head: head1,
        })
        .expect("policy upgrade sync must admit");
    assert_eq!(
        report.rebase_required_intent_ids,
        vec!["intent-policy".to_owned()]
    );
    assert_eq!(report.carry_forward_intent_ids, Vec::<String>::new());
    assert_eq!(report.pending.len(), 1);
    assert!(report.pending[0].rebase_required);

    controller
        .stage_optimistic_intent(&stage_request("intent-epoch", "treasury.close", 0x42))
        .expect("second intent staging must succeed");
    let state2 = digest(0x22);
    let (step2, root2) = suffix_step(&root1, 7, 2, &state2, None);
    let head2 = commitment_wire(&base_header(2, 7, &root2, &state2, &policy_v2));
    let report2 = controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![step2],
            server_head: head2,
        })
        .expect("epoch advance sync must admit");
    assert_eq!(
        report2.rebase_required_intent_ids,
        vec!["intent-policy".to_owned(), "intent-epoch".to_owned()]
    );
    assert!(report2.pending.iter().all(|entry| entry.rebase_required));
}

#[test]
fn rejects_rollback_epoch_regression_broken_link_and_head_mismatch() {
    let mut controller = EdgeCommitmentController::new();
    let policy_v1 = digest(0x10);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor0 = commitment_wire(&base_header(2, 10, &root0, &state0, &policy_v1));
    controller
        .pin_commitment(&anchor0)
        .expect("anchor pin must succeed");
    controller
        .stage_optimistic_intent(&stage_request("intent-keep", "treasury.approve", 0x51))
        .expect("staging must succeed");

    let rollback_head = commitment_wire(&base_header(2, 9, &root0, &state0, &policy_v1));
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![],
            server_head: rollback_head,
        }),
        Err(EdgeSyncError::Rollback {
            pinned: 10,
            server: 9,
        })
    );

    let epoch_reg_head = commitment_wire(&base_header(1, 10, &root0, &state0, &policy_v1));
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![],
            server_head: epoch_reg_head,
        }),
        Err(EdgeSyncError::EpochRegression {
            pinned: 2,
            server: 1,
        })
    );

    let state1 = digest(0x21);
    let (mut broken_step, root1) = suffix_step(&root0, 11, 2, &state1, None);
    broken_step.prev_chain_root = encode_digest_hex(&digest(0xff));
    let head1 = commitment_wire(&base_header(2, 11, &root1, &state1, &policy_v1));
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![broken_step],
            server_head: head1,
        }),
        Err(EdgeSyncError::BrokenChainLink { step_index: 0 })
    );

    let (valid_step1, valid_root1) = suffix_step(&root0, 11, 2, &state1, None);
    let wrong_state = digest(0x99);
    let mismatched_head =
        commitment_wire(&base_header(2, 11, &valid_root1, &wrong_state, &policy_v1));
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![valid_step1],
            server_head: mismatched_head,
        }),
        Err(EdgeSyncError::HeadMismatch)
    );

    assert_eq!(controller.pinned_commitment(), Some(anchor0));
    assert_eq!(controller.pending_intents().len(), 1);
}

#[test]
fn rejects_cross_cell_cross_scope_cross_recipient_and_clears_session() {
    let mut controller = EdgeCommitmentController::new();
    let policy_v1 = digest(0x10);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor0 = commitment_wire(&base_header(2, 10, &root0, &state0, &policy_v1));
    controller
        .pin_commitment(&anchor0)
        .expect("anchor pin must succeed");
    controller
        .stage_optimistic_intent(&stage_request("intent-keep", "treasury.approve", 0x51))
        .expect("staging must succeed");

    let state1 = digest(0x21);
    let (valid_step1, valid_root1) = suffix_step(&root0, 11, 2, &state1, None);

    let mut cross_cell = base_header(2, 11, &valid_root1, &state1, &policy_v1);
    cross_cell.cell_id = CELL_B;
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![valid_step1.clone()],
            server_head: commitment_wire(&cross_cell),
        }),
        Err(EdgeSyncError::CellMismatch)
    );

    let mut cross_scope = base_header(2, 11, &valid_root1, &state1, &policy_v1);
    cross_scope.scope_key = SCOPE_B;
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![valid_step1.clone()],
            server_head: commitment_wire(&cross_scope),
        }),
        Err(EdgeSyncError::ScopeMismatch)
    );

    let mut cross_recipient = base_header(2, 11, &valid_root1, &state1, &policy_v1);
    cross_recipient.recipient = RECIPIENT_B;
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![valid_step1],
            server_head: commitment_wire(&cross_recipient),
        }),
        Err(EdgeSyncError::RecipientMismatch)
    );

    assert_eq!(controller.pinned_commitment(), Some(anchor0));
    assert_eq!(controller.pending_intents().len(), 1);
    assert_eq!(controller.pending_intents()[0].intent_id, "intent-keep");

    controller.clear_on_session_switch();
    assert_eq!(controller.pinned_commitment(), None);
    assert_eq!(controller.pending_intents(), Vec::new());
    let head1 = commitment_wire(&base_header(2, 11, &valid_root1, &state1, &policy_v1));
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![],
            server_head: head1,
        }),
        Err(EdgeSyncError::Unpinned)
    );
}

#[test]
fn rejects_tampered_commitment_digest_and_forged_step_hash() {
    let mut controller = EdgeCommitmentController::new();
    let policy_v1 = digest(0x10);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let mut tampered = commitment_wire(&base_header(1, 1, &root0, &state0, &policy_v1));
    tampered.commitment_digest = encode_digest_hex(&digest(0xee));
    assert_eq!(
        controller.pin_commitment(&tampered),
        Err(EdgeSyncError::CommitmentDigestMismatch)
    );

    let valid = commitment_wire(&base_header(1, 1, &root0, &state0, &policy_v1));
    controller
        .pin_commitment(&valid)
        .expect("valid anchor must pin");

    let state1 = digest(0x21);
    let fake_root1 = digest(0x77);
    let forged_step = SyncSuffixStepWire {
        commit_seq: 2,
        epoch: 1,
        prev_chain_root: encode_digest_hex(&root0),
        next_chain_root: encode_digest_hex(&fake_root1),
        next_state_root: encode_digest_hex(&state1),
        acked_intent_id: None,
    };
    let forged_head = commitment_wire(&base_header(1, 2, &fake_root1, &state1, &policy_v1));
    assert_eq!(
        controller.verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![forged_step],
            server_head: forged_head,
        }),
        Err(EdgeSyncError::BrokenChainLink { step_index: 0 })
    );
}

#[test]
fn sticky_rebase_persists_across_quiet_second_sync_and_policy_revert() {
    let mut controller = EdgeCommitmentController::new();
    let policy_a = digest(0x10);
    let policy_b = digest(0x11);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor0 = commitment_wire(&base_header(1, 10, &root0, &state0, &policy_a));
    controller
        .pin_commitment(&anchor0)
        .expect("anchor pin must succeed");
    controller
        .stage_optimistic_intent(&stage_request("intent-a", "treasury.post", 0x61))
        .expect("intent-a must stage");

    let state1 = digest(0x21);
    let (step1, root1) = suffix_step(&root0, 11, 2, &state1, None);
    let head1 = commitment_wire(&base_header(2, 11, &root1, &state1, &policy_b));
    let report1 = controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![step1],
            server_head: head1,
        })
        .expect("epoch and policy upgrade sync must admit");
    assert_eq!(
        report1.rebase_required_intent_ids,
        vec!["intent-a".to_owned()]
    );
    assert!(report1.pending[0].rebase_required);

    let state2 = digest(0x22);
    let (step2, root2) = suffix_step(&root1, 12, 2, &state2, None);
    let head2 = commitment_wire(&base_header(2, 12, &root2, &state2, &policy_b));
    let report2 = controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![step2],
            server_head: head2,
        })
        .expect("quiet second sync must admit");
    assert_eq!(
        report2.rebase_required_intent_ids,
        vec!["intent-a".to_owned()]
    );
    assert_eq!(report2.carry_forward_intent_ids, Vec::<String>::new());
    assert!(report2.pending[0].rebase_required);

    controller
        .stage_optimistic_intent(&stage_request("intent-b", "treasury.close", 0x62))
        .expect("intent-b must stage");
    let state3 = digest(0x23);
    let (step3, root3) = suffix_step(&root2, 13, 2, &state3, None);
    let head3 = commitment_wire(&base_header(2, 13, &root3, &state3, &policy_a));
    let report3 = controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![step3],
            server_head: head3.clone(),
        })
        .expect("policy revert sync must admit");
    assert_eq!(
        report3.rebase_required_intent_ids,
        vec!["intent-a".to_owned(), "intent-b".to_owned()]
    );
    assert_eq!(report3.carry_forward_intent_ids, Vec::<String>::new());

    let noop = controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![],
            server_head: head3,
        })
        .expect("empty suffix no-op sync must admit");
    assert_eq!(
        noop.rebase_required_intent_ids,
        vec!["intent-a".to_owned(), "intent-b".to_owned()]
    );
}

#[test]
fn shared_golden_sha256_vectors_match_typescript() {
    let prev = digest(0x01);
    let state = digest(0x21);
    let policy = digest(0x10);
    let chain = derive_chain_root(&prev, 11, 1, &state, Some("intent-golden-1"));
    assert_eq!(
        encode_digest_hex(&chain),
        "6f5b50c14456bd948cf282559402eab49027fb0df67506a22eb0c144a9a3324b"
    );
    let commit = derive_commitment_digest(&CommitmentHeader {
        cell_id: CELL_A,
        scope_key: SCOPE_A,
        recipient: RECIPIENT_A,
        epoch: 1,
        commit_seq: 11,
        chain_root: &chain,
        state_root: &state,
        policy_hash: &policy,
    });
    assert_eq!(
        encode_digest_hex(&commit),
        "454db0eb0888575d041fd02697815fdc343eedd875daca473db033a91b4257ff"
    );
}

#[test]
fn discard_pending_intent_clears_flagged_rebase_intent() {
    let mut controller = EdgeCommitmentController::new();
    let policy_a = digest(0x10);
    let policy_b = digest(0x11);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor0 = commitment_wire(&base_header(1, 1, &root0, &state0, &policy_a));
    controller
        .pin_commitment(&anchor0)
        .expect("anchor pin must succeed");
    controller
        .stage_optimistic_intent(&stage_request("intent-stale", "treasury.post", 0x63))
        .expect("stage must succeed");
    let state1 = digest(0x21);
    let (step1, root1) = suffix_step(&root0, 2, 1, &state1, None);
    let head1 = commitment_wire(&base_header(1, 2, &root1, &state1, &policy_b));
    controller
        .verify_and_advance(&SyncAdvanceRequestWire {
            suffix: vec![step1],
            server_head: head1,
        })
        .expect("sync must admit");
    assert!(controller.pending_intents()[0].rebase_required);
    assert_eq!(controller.discard_pending_intent("intent-stale"), Ok(true));
    assert_eq!(controller.discard_pending_intent("intent-stale"), Ok(false));
    assert_eq!(controller.pending_intents(), Vec::new());
}

fn make_test_snapshot(scope_key: &str, subject: &str) -> Result<String, serde_json::Error> {
    let snap = Snapshot {
        principal: Principal {
            subject: subject.to_owned(),
            kind: "Actor".to_owned(),
            roles: vec!["supervisor".to_owned()],
            clearance: vec![],
        },
        rows: vec![],
        consumed: BTreeSet::new(),
        now_ms: 10,
        scope_key: scope_key.to_owned(),
        version: 1,
        unpredictable: false,
    };
    serde_json::to_string(&snap)
}

#[test]
fn local_cell_pin_rejects_empty_scope_empty_subject_and_recipient_mismatch() {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, _) = treasury::fixture(&signer);
    let policy = digest(0x10);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let valid_wire = commitment_wire(&CommitmentHeader {
        cell_id: CELL_A,
        scope_key: treasury::SCOPE,
        recipient: "actor-a",
        epoch: 1,
        commit_seq: 1,
        chain_root: &root0,
        state_root: &state0,
        policy_hash: &policy,
    });

    let empty_scope = make_test_snapshot("", "actor-a").expect("snap");
    let mut cell_empty_scope = LocalCell::load(&definitions, &empty_scope).expect("load");
    assert_eq!(
        cell_empty_scope.pin_commitment(&valid_wire),
        Err(EdgeSyncError::ScopeMismatch)
    );

    let empty_subject = make_test_snapshot(treasury::SCOPE, "").expect("snap");
    let mut cell_empty_subject = LocalCell::load(&definitions, &empty_subject).expect("load");
    assert_eq!(
        cell_empty_subject.pin_commitment(&valid_wire),
        Err(EdgeSyncError::RecipientMismatch)
    );

    let wrong_recipient = make_test_snapshot(treasury::SCOPE, "actor-b").expect("snap");
    let mut cell_wrong_recipient = LocalCell::load(&definitions, &wrong_recipient).expect("load");
    assert_eq!(
        cell_wrong_recipient.pin_commitment(&valid_wire),
        Err(EdgeSyncError::RecipientMismatch)
    );
}

#[test]
fn local_cell_clear_on_session_switch_retains_consumed_replay_nonces() {
    let signer = SigningKey::from_bytes(&[7; 32]);
    let (definitions, policies) = treasury::fixture(&signer);
    let defs = Definitions::from_json(&definitions).expect("defs");
    let cell = treasury::seeded().expect("seeded");
    let keys = [
        FactKey::new("treasury.CashShift", "s1"),
        FactKey::new("treasury.CashDrawer", "d1"),
        FactKey::new("treasury.CashCount", "c-t1"),
        FactKey::new("norn.ActionCall", "treasury.reconcile_count/t1"),
    ];
    let principal = Principal {
        subject: "sup-1".to_owned(),
        kind: "user".to_owned(),
        roles: vec!["supervisor".to_owned()],
        clearance: vec![norn_ir::MarkingId("treasury.blind_count".to_owned())],
    };
    let consumed = cell.consumed_claims(&keys).expect("claims");
    let snap = Snapshot::capture(&cell, principal.clone(), &keys, consumed, 10)
        .expect("capture")
        .pinned(treasury::SCOPE, 1);
    let mut local =
        LocalCell::load(&definitions, &serde_json::to_string(&snap).expect("snap")).expect("load");

    let policy = digest(0x10);
    let root0 = digest(0x01);
    let state0 = digest(0x20);
    let anchor = commitment_wire(&CommitmentHeader {
        cell_id: CELL_A,
        scope_key: treasury::SCOPE,
        recipient: "sup-1",
        epoch: 1,
        commit_seq: 1,
        chain_root: &root0,
        state_root: &state0,
        policy_hash: &policy,
    });
    assert_eq!(local.pin_commitment(&anchor), Ok(anchor));

    let action = treasury::msg("reconcile_count", "t1");
    let token = policies
        .issue(
            &defs,
            &principal,
            &action,
            Grant {
                now_ms: 10,
                ttl_ms: 60,
                nonce: "nonce-once".to_owned(),
                key: &signer,
            },
        )
        .expect("issue token");
    assert!(local.preflight(&action, Some(&token), 10).can_run);
    local.consume_nonce("nonce-once");
    local.clear_on_session_switch();
    assert_eq!(local.pinned_commitment(), None);

    let replayed = local.preflight(&action, Some(&token), 10);
    assert!(!replayed.can_run);
    assert_eq!(
        replayed.refusal.expect("refusal").code,
        "authz.token_replayed"
    );
}
