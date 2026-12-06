//! Decider laws and a pre-extraction reference for the ring-0 action
//! transition.
//!
//! The model is a transcription of the check order `norn-engine`'s
//! `commit_versioned_action_effect` applied before the extraction (identity →
//! protocol ownership → exact replay → duplicate/missing preconditions → CAS
//! in owner order → idempotency), over a deliberately small universe so
//! replays, conflicts, and idempotency collisions are frequent. The engine's
//! own differential test (`storage::tests::legacy_action_differential`)
//! checks byte-identical engine outputs against a frozen copy of the
//! pre-extraction code; this suite checks the kernel decider's laws.

use std::collections::{BTreeMap, BTreeSet};

use norn_kernel::action::{
    ActionCommandRejection, ActionCommandShape, ActionRejection, AuthorizedActionRequest,
    AuthorizedActionShell, AuthorizedActionState, AuthorizedBinding, AuthorizedOutcome,
    AuthorizedRejection, OwnerExpectation, TransitionBinding, TransitionIdOwnership,
    VersionedAction, VersionedActionRequest, check_action_command, decide_authorized,
};
use norn_kernel::{Decider, Entropy, LogicalTime, Observations};
use norn_testkit::proptest::prelude::*;

type Owner = u8;

/// The pre-extraction verdict for one request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Replay,
    Commit,
    Reject(&'static str),
}

/// The authority slice as the pre-extraction engine kept it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Model {
    versions: BTreeMap<Owner, u64>,
    receipts: BTreeMap<String, (String, String)>,
    idempotency: BTreeSet<String>,
}

fn reference(model: &Model, request: &VersionedActionRequest<Owner>) -> Verdict {
    if request.transition_id.trim().is_empty() || request.binding.input_sha256.trim().is_empty() {
        return Verdict::Reject("invalid_identity");
    }
    if request.binding.effect_sha256.trim().is_empty() {
        return Verdict::Reject("invalid_identity");
    }
    if let Some((input, effect)) = model.receipts.get(&request.transition_id) {
        if *input != request.binding.input_sha256
            || effect.is_empty()
            || *effect != request.binding.effect_sha256
        {
            return Verdict::Reject("binding_mismatch");
        }
        return Verdict::Replay;
    }
    let mut expectations = BTreeMap::new();
    for expectation in &request.preconditions {
        if expectations
            .insert(expectation.owner, expectation.expected_version)
            .is_some()
        {
            return Verdict::Reject("duplicate_precondition");
        }
    }
    for owner in &request.mutation_owners {
        if !expectations.contains_key(owner) {
            return Verdict::Reject("missing_precondition");
        }
    }
    for (owner, expected) in &expectations {
        if model.versions.get(owner).copied().unwrap_or(0) != *expected {
            return Verdict::Reject("version_conflict");
        }
    }
    if model.idempotency.contains(&request.idempotency_key) {
        return Verdict::Reject("idempotency_without_receipt");
    }
    Verdict::Commit
}

fn apply(model: &Model, request: &VersionedActionRequest<Owner>) -> Model {
    let mut next = model.clone();
    for owner in &request.mutation_owners {
        let version = next.versions.entry(*owner).or_insert(0);
        *version = version.saturating_add(1);
    }
    next.receipts.insert(
        request.transition_id.clone(),
        (
            request.binding.input_sha256.clone(),
            request.binding.effect_sha256.clone(),
        ),
    );
    next.idempotency.insert(request.idempotency_key.clone());
    next
}

const fn rejection_label(rejection: &ActionRejection) -> &'static str {
    match rejection {
        ActionRejection::InvalidTransitionIdentity => "invalid_identity",
        ActionRejection::TransitionUsedByOtherProtocol { .. } => "other_protocol",
        ActionRejection::TransitionBindingMismatch { .. } => "binding_mismatch",
        ActionRejection::DuplicatePrecondition => "duplicate_precondition",
        ActionRejection::MissingPrecondition => "missing_precondition",
        ActionRejection::OwnerVersionConflict { .. } => "version_conflict",
        ActionRejection::IdempotencyWithoutReceipt => "idempotency_without_receipt",
        ActionRejection::OwnerVersionOverflow => "overflow",
    }
}

fn request() -> BoxedStrategy<VersionedActionRequest<Owner>> {
    (
        prop_oneof![9 => (0_u8..4).prop_map(|t| format!("t{t}")), 1 => Just(" ".to_string())],
        prop_oneof![9 => (0_u8..2).prop_map(|i| format!("in{i}")), 1 => Just(String::new())],
        prop_oneof![9 => (0_u8..2).prop_map(|e| format!("fx{e}")), 1 => Just(String::new())],
        prop::collection::vec((0_u8..3, 0_u64..3), 0..4),
        prop::collection::btree_set(0_u8..3, 0..3),
        (0_u8..3).prop_map(|k| format!("k{k}")),
        any::<bool>(),
    )
        .prop_map(
            |(transition_id, input, effect, guards, mutation_owners, idempotency_key, exact)| {
                let mut preconditions: Vec<_> = if exact {
                    mutation_owners
                        .iter()
                        .map(|owner| OwnerExpectation {
                            owner: *owner,
                            expected_version: 0,
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                preconditions.extend(guards.into_iter().map(|(owner, expected_version)| {
                    OwnerExpectation {
                        owner,
                        expected_version,
                    }
                }));
                VersionedActionRequest {
                    transition_id,
                    binding: TransitionBinding {
                        input_sha256: input,
                        effect_sha256: effect,
                    },
                    preconditions,
                    mutation_owners,
                    idempotency_key,
                }
            },
        )
        .boxed()
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 512,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Beyond the harness's accept/reject agreement: the exact rejection
    /// matches the pre-extraction check order, on arbitrary reachable slices.
    #[test]
    fn versioned_rejection_matches_pre_extraction_order(
        history in prop::collection::vec(request(), 0..8),
        probe in request(),
    ) {
        let decider = VersionedAction::<Owner>::new();
        let observations = Observations::main(LogicalTime::EPOCH, Entropy::from_bytes([0; 32]));
        let mut state = decider.initial_state();
        let mut model = Model::default();
        for input in history.iter().chain(std::iter::once(&probe)) {
            let actual = decider.decide(&state, input, &observations);
            let expected = reference(&model, input);
            match (&actual, &expected) {
                (Ok(decision), Verdict::Replay) => prop_assert!(decision.events.is_empty()),
                (Ok(decision), Verdict::Commit) => prop_assert_eq!(decision.events.len(), 1),
                (Err(rejection), Verdict::Reject(label)) => {
                    prop_assert_eq!(rejection_label(rejection), *label);
                }
                _ => prop_assert!(false, "kernel {:?} vs reference {:?}", actual, expected),
            }
            if let Ok(decision) = actual {
                for event in &decision.events {
                    state = decider.evolve(&state, event);
                }
            }
            if expected == Verdict::Commit {
                model = apply(&model, input);
            }
        }
    }
}

#[test]
fn foreign_transition_ids_are_refused_before_replay() {
    let decider = VersionedAction::<Owner>::new();
    let mut state = decider.initial_state();
    state.foreign_transitions.insert("t0".to_string());
    state.transitions.insert(
        "t0".to_string(),
        TransitionBinding {
            input_sha256: "in".to_string(),
            effect_sha256: "fx".to_string(),
        },
    );
    let request = VersionedActionRequest {
        transition_id: "t0".to_string(),
        binding: TransitionBinding {
            input_sha256: "in".to_string(),
            effect_sha256: "fx".to_string(),
        },
        preconditions: Vec::new(),
        mutation_owners: BTreeSet::new(),
        idempotency_key: "k".to_string(),
    };
    let observations = Observations::main(LogicalTime::EPOCH, Entropy::from_bytes([0; 32]));
    assert_eq!(
        decider.decide(&state, &request, &observations),
        Err(ActionRejection::TransitionUsedByOtherProtocol {
            transition_id: "t0".to_string()
        })
    );
}

#[test]
fn action_command_scope_fails_closed_before_identity_fields() {
    use ActionCommandRejection::{BlankField, MissingOrgScope};
    let shape = |org_id, action_id, action_version, idempotency_key| ActionCommandShape {
        org_id,
        action_id,
        action_version,
        idempotency_key,
    };
    for (command, expected) in [
        (shape(None, "", None, ""), Err(MissingOrgScope)),
        (shape(Some("  "), "a", None, "k"), Err(MissingOrgScope)),
        (shape(Some("org"), " ", None, "k"), Err(BlankField)),
        (shape(Some("org"), "a", Some(""), "k"), Err(BlankField)),
        (shape(Some("org"), "a", None, "\t"), Err(BlankField)),
        (shape(Some("org"), "a", Some("1"), "k"), Ok(())),
    ] {
        assert_eq!(check_action_command(&command), expected, "{command:?}");
    }
}

/// A shell that records which checks the kernel asked for, in order.
struct RecordingShell {
    integrity: Result<(), &'static str>,
    authorization: Result<u8, &'static str>,
    log: Vec<&'static str>,
}

impl AuthorizedActionShell for RecordingShell {
    type Error = &'static str;
    type Authorized = u8;

    fn verify_recorded_receipt(&mut self) -> Result<(), &'static str> {
        self.log.push("verify");
        self.integrity
    }

    fn authorize(&mut self) -> Result<u8, &'static str> {
        self.log.push("authorize");
        self.authorization
    }
}

fn binding(tag: &str) -> AuthorizedBinding {
    AuthorizedBinding {
        authorization_input_sha256: format!("auth-{tag}"),
        transition: TransitionBinding {
            input_sha256: format!("in-{tag}"),
            effect_sha256: format!("fx-{tag}"),
        },
    }
}

fn shell(
    integrity: Result<(), &'static str>,
    authorization: Result<u8, &'static str>,
) -> RecordingShell {
    RecordingShell {
        integrity,
        authorization,
        log: Vec::new(),
    }
}

#[test]
fn authorized_stage_orders_binding_protocol_time_then_authorization() {
    let request = |tag: &str, time| AuthorizedActionRequest {
        transition_id: "t".to_string(),
        binding: binding(tag),
        commit_logical_time: time,
    };
    let recorded = AuthorizedActionState {
        transition: TransitionIdOwnership::Authorized(binding("a")),
        last_commit_logical_time: Some(100),
    };

    let mut s = shell(Err("integrity"), Err("denied"));
    assert_eq!(
        decide_authorized(&recorded, &request("b", 50), &mut s),
        Err(AuthorizedRejection::BindingMismatch {
            transition_id: "t".to_string()
        })
    );
    assert_eq!(s.log.len(), 0);

    let mut s = shell(Err("integrity"), Ok(1));
    assert_eq!(
        decide_authorized(&recorded, &request("a", 150), &mut s),
        Err(AuthorizedRejection::Shell("integrity"))
    );
    let mut s = shell(Ok(()), Ok(1));
    assert_eq!(
        decide_authorized(&recorded, &request("a", 50), &mut s),
        Err(AuthorizedRejection::LogicalTimeRollback)
    );
    assert_eq!(s.log, ["verify"]);
    let mut s = shell(Ok(()), Err("revoked"));
    assert_eq!(
        decide_authorized(&recorded, &request("a", 150), &mut s),
        Err(AuthorizedRejection::Shell("revoked"))
    );
    let mut s = shell(Ok(()), Ok(1));
    assert_eq!(
        decide_authorized(&recorded, &request("a", 150), &mut s),
        Ok(AuthorizedOutcome::Replay)
    );
    assert_eq!(s.log, ["verify", "authorize"]);

    let mut fresh = AuthorizedActionState {
        transition: TransitionIdOwnership::AuthorityProtocol,
        last_commit_logical_time: recorded.last_commit_logical_time,
    };
    let mut s = shell(Ok(()), Ok(1));
    assert_eq!(
        decide_authorized(&fresh, &request("a", 50), &mut s),
        Err(AuthorizedRejection::UsedByAuthorityProtocol {
            transition_id: "t".to_string()
        })
    );
    fresh.transition = TransitionIdOwnership::LegacyVersionedProtocol;
    assert_eq!(
        decide_authorized(&fresh, &request("a", 50), &mut s),
        Err(AuthorizedRejection::LegacyVersionedReceipt)
    );
    fresh.transition = TransitionIdOwnership::Available;
    assert_eq!(
        decide_authorized(&fresh, &request("a", 50), &mut s),
        Err(AuthorizedRejection::LogicalTimeRollback)
    );
    assert_eq!(s.log.len(), 0);
    assert_eq!(
        decide_authorized(&fresh, &request("a", 100), &mut s),
        Ok(AuthorizedOutcome::Proceed(1))
    );
    assert_eq!(s.log, ["authorize"]);
}

#[test]
fn version_overflow_refuses_mutations_but_accepts_guard_only_reads() {
    let decider = VersionedAction::<Owner>::new();
    let mut state = decider.initial_state();
    state.owner_versions = BTreeMap::from([(0, u64::MAX), (1, u64::MAX.saturating_sub(1))]);
    let observations = Observations::main(LogicalTime::EPOCH, Entropy::from_bytes([0; 32]));
    let request = |owner| VersionedActionRequest {
        transition_id: "edge".into(),
        binding: TransitionBinding {
            input_sha256: "in".into(),
            effect_sha256: "fx".into(),
        },
        preconditions: state
            .owner_versions
            .iter()
            .map(|(&owner, &expected_version)| OwnerExpectation {
                owner,
                expected_version,
            })
            .collect(),
        mutation_owners: BTreeSet::from([owner]),
        idempotency_key: "edge".into(),
    };
    assert_eq!(
        decider.decide(&state, &request(0), &observations),
        Err(ActionRejection::OwnerVersionOverflow)
    );
    let admitted = decider.decide(&state, &request(1), &observations).unwrap();
    let after = admitted
        .events
        .iter()
        .fold(state.clone(), |state, event| decider.evolve(&state, event));
    assert_eq!(
        after.owner_versions,
        BTreeMap::from([(0, u64::MAX), (1, u64::MAX)])
    );
    let mut overflow = request(1);
    overflow.transition_id = "next".into();
    overflow.idempotency_key = "next".into();
    overflow
        .preconditions
        .iter_mut()
        .for_each(|pin| pin.expected_version = u64::MAX);
    assert_eq!(
        decider.decide(&after, &overflow, &observations),
        Err(ActionRejection::OwnerVersionOverflow)
    );
}
