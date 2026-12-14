use norn_kernel::action::{
    ActionCommandRejection, ActionCommandShape, ActionRejection, AuthorizedActionRequest,
    AuthorizedActionShell, AuthorizedActionState, AuthorizedBinding, AuthorizedOutcome,
    AuthorizedRejection, OwnerExpectation, TransitionBinding, TransitionIdOwnership,
    VersionedAction, VersionedActionRequest, check_action_command, decide_authorized,
};
use norn_kernel::{Decider, Entropy, LogicalTime, Observations};
use norn_testkit::hegel::{Hegel, Settings, TestCase, generators as gs};
use std::collections::{BTreeMap, BTreeSet};
type Owner = u8;
#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Replay,
    Commit,
    Reject(&'static str),
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Model {
    versions: BTreeMap<Owner, u64>,
    receipts: BTreeMap<String, (String, String)>,
    idempotency: BTreeSet<String>,
    foreign: BTreeSet<String>,
}
fn reference(model: &Model, request: &VersionedActionRequest<Owner>) -> Verdict {
    if request.transition_id.trim().is_empty() || request.binding.input_sha256.trim().is_empty() {
        return Verdict::Reject("invalid_identity");
    }
    if request.binding.effect_sha256.trim().is_empty() {
        return Verdict::Reject("invalid_identity");
    }
    if model.foreign.contains(&request.transition_id) {
        return Verdict::Reject("other_protocol");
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
    if request
        .mutation_owners
        .iter()
        .any(|owner| model.versions.get(owner) == Some(&u64::MAX))
    {
        return Verdict::Reject("overflow");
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
fn request(tc: &TestCase, base: u64) -> VersionedActionRequest<Owner> {
    let n = |max: u8| tc.draw(gs::integers::<u8>().max_value(max));
    let tag = |max, prefix: &str, rare: &str| match n(9) {
        0 => rare.to_string(),
        _ => format!("{prefix}{}", n(max)),
    };
    let (transition_id, input_sha256, effect_sha256) =
        (tag(3, "t", " "), tag(1, "in", ""), tag(1, "fx", ""));
    let mutation_owners: BTreeSet<Owner> = (0..n(2)).map(|_| n(2)).collect();
    let exact = if n(1) == 1 {
        mutation_owners.clone()
    } else {
        BTreeSet::new()
    };
    let guards = (0..n(3)).map(|_| (n(2), base.saturating_add(u64::from(n(2)))));
    let preconditions = exact.into_iter().map(|owner| (owner, base)).chain(guards);
    VersionedActionRequest {
        transition_id,
        binding: TransitionBinding {
            input_sha256,
            effect_sha256,
        },
        preconditions: preconditions
            .map(|(owner, expected_version)| OwnerExpectation {
                owner,
                expected_version,
            })
            .collect(),
        mutation_owners,
        idempotency_key: format!("k{}", n(2)),
    }
}
#[test]
fn versioned_rejection_matches_pre_extraction_order() {
    Hegel::new(|tc| {
        let decider = VersionedAction::<Owner>::new();
        let observations = Observations::main(LogicalTime::EPOCH, Entropy::from_bytes([0; 32]));
        let (mut state, mut model) = (decider.initial_state(), Model::default());
        let base = if tc.draw(gs::booleans()) {
            0
        } else {
            u64::MAX.saturating_sub(2)
        };
        state.owner_versions = (0..3).map(|owner| (owner, base)).collect();
        model.versions.clone_from(&state.owner_versions);
        if tc.draw(gs::booleans()) {
            let id = format!("t{}", tc.draw(gs::integers::<u8>().max_value(3)));
            let (input_sha256, effect_sha256) = (String::from("in0"), String::from("fx0"));
            model
                .receipts
                .insert(id.clone(), (input_sha256.clone(), effect_sha256.clone()));
            let binding = TransitionBinding {
                input_sha256,
                effect_sha256,
            };
            state.transitions.insert(id.clone(), binding);
            state.foreign_transitions.insert(id.clone());
            model.foreign.insert(id);
        }
        for _ in 0..=tc.draw(gs::integers::<usize>().max_value(7)) {
            let input = &request(&tc, base);
            let actual = decider.decide(&state, input, &observations);
            let expected = reference(&model, input);
            let agrees = match (&actual, &expected) {
                (Ok(decision), Verdict::Replay) => decision.events.is_empty(),
                (Ok(decision), Verdict::Commit) => decision.events.len() == 1,
                (Err(rejection), Verdict::Reject(label)) => rejection_label(rejection) == *label,
                _ => false,
            };
            assert!(agrees, "kernel {actual:?} vs reference {expected:?}");
            if let Ok(decision) = actual {
                for event in &decision.events {
                    state = decider.evolve(&state, event);
                }
            }
            if expected == Verdict::Commit {
                model = apply(&model, input);
            }
        }
    })
    .settings(Settings::new().test_cases(512).database(None))
    .run();
}
#[test]
fn action_command_scope_fails_closed_before_identity_fields() {
    use ActionCommandRejection::{BlankField, MissingOrgScope};
    fn shape<'a>(
        org_id: Option<&'a str>,
        action_id: &'a str,
        action_version: Option<&'a str>,
        idempotency_key: &'a str,
    ) -> ActionCommandShape<'a> {
        ActionCommandShape {
            org_id,
            action_id,
            action_version,
            idempotency_key,
        }
    }
    Hegel::new(|tc| {
        let word = || tc.draw(gs::from_regex("[ \ta-z]{0,4}"));
        let [org, action, version, key] = [word(), word(), word(), word()];
        let org = tc.draw(gs::booleans()).then_some(org.as_str());
        let version = tc.draw(gs::booleans()).then_some(version.as_str());
        let blank = |text: &str| text.trim().is_empty();
        let expected = if org.is_none_or(blank) {
            Err(MissingOrgScope)
        } else if blank(&action) || version.is_some_and(blank) || blank(&key) {
            Err(BlankField)
        } else {
            Ok(())
        };
        assert_eq!(
            check_action_command(&shape(org, action.as_str(), version, key.as_str())),
            expected
        );
    })
    .run();
}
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
type Decision = Result<AuthorizedOutcome<u8>, AuthorizedRejection<&'static str>>;
fn authorized_model(
    state: &AuthorizedActionState,
    request: &AuthorizedActionRequest,
    shell: &RecordingShell,
) -> (Decision, Vec<&'static str>) {
    use AuthorizedRejection as Reject;
    use TransitionIdOwnership as Own;
    let (transition_id, early) = (request.transition_id.clone(), |e| (Err(e), vec![]));
    let replay = match &state.transition {
        Own::Authorized(recorded) if *recorded != request.binding => {
            return early(Reject::BindingMismatch { transition_id });
        }
        Own::Authorized(_) => true,
        Own::AuthorityProtocol => return early(Reject::UsedByAuthorityProtocol { transition_id }),
        Own::LegacyVersionedProtocol => return early(Reject::LegacyVersionedReceipt),
        Own::Available => false,
    };
    let verified = if replay { vec!["verify"] } else { vec![] };
    if let (true, Err(error)) = (replay, shell.integrity) {
        return (Err(Reject::Shell(error)), verified);
    }
    let stale = |last: u64| request.commit_logical_time < last;
    if state.last_commit_logical_time.is_some_and(stale) {
        return (Err(Reject::LogicalTimeRollback), verified);
    }
    let outcome = match shell.authorization {
        Err(error) => Err(Reject::Shell(error)),
        Ok(_) if replay => Ok(AuthorizedOutcome::Replay),
        Ok(authorized) => Ok(AuthorizedOutcome::Proceed(authorized)),
    };
    (outcome, [verified, vec!["authorize"]].concat())
}
fn pick<T: Clone + Send + Sync + std::fmt::Debug>(
    tc: &TestCase,
    rows: &[T],
    fresh: impl FnOnce() -> T,
) -> T {
    if tc.draw(gs::booleans()) {
        tc.draw(gs::sampled_from(rows))
    } else {
        fresh()
    }
}
#[test]
fn authorized_stage_orders_binding_protocol_time_then_authorization() {
    Hegel::new(|tc| {
        let text = || tc.draw(gs::text().max_size(12));
        let tag = || pick(&tc, &["a", "b"].map(String::from), text);
        let binding = || AuthorizedBinding {
            authorization_input_sha256: format!("auth-{}", tag()),
            transition: TransitionBinding {
                input_sha256: format!("in-{}", tag()),
                effect_sha256: format!("fx-{}", tag()),
            },
        };
        let recorded = binding();
        let transition = match tc.draw(gs::integers::<u8>().max_value(3)) {
            0 => TransitionIdOwnership::Available,
            1 => TransitionIdOwnership::Authorized(recorded.clone()),
            2 => TransitionIdOwnership::AuthorityProtocol,
            _ => TransitionIdOwnership::LegacyVersionedProtocol,
        };
        let time = || tc.draw(gs::integers::<u64>());
        let state = AuthorizedActionState {
            transition,
            last_commit_logical_time: pick(&tc, &[Some(100), None], || Some(time())),
        };
        let ids = ["a", "actor-42", "tenant:other", "é"].map(String::from);
        let request = AuthorizedActionRequest {
            transition_id: pick(&tc, &ids, text),
            binding: pick(&tc, &[recorded], binding),
            commit_logical_time: pick(&tc, &[50, 100, 150], time),
        };
        let mut shell = RecordingShell {
            integrity: if tc.draw(gs::booleans()) {
                Ok(())
            } else {
                Err("integrity")
            },
            authorization: pick(&tc, &[Ok(1), Err("denied"), Err("revoked")], || {
                Ok(tc.draw(gs::integers::<u8>()))
            }),
            log: Vec::new(),
        };
        let expected = authorized_model(&state, &request, &shell);
        let actual = decide_authorized(&state, &request, &mut shell);
        assert_eq!((actual, shell.log), expected);
    })
    .settings(Settings::new().test_cases(256).database(None))
    .run();
}
