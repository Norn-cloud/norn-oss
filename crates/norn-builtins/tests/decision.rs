//! DECISION-1 / DECISION-ISSUED-1: only the cell resolves `norn.decision@1`,
//! by issuing the receipt for a verified decider. Reconciliation refuses any
//! other receipt, however well-formed.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    reason = "test assertions"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;

use norn_builtins::Registered;
use norn_builtins::decision::{
    DeciderEvidence, Decision, DecisionRefusal, IssuedOnly, REQUEST_BLOB, expire, issue, withdraw,
};
use norn_ir::function::{
    Authority, AuthorityKind, BlobRef, Digest, Fencing, FreshnessMode, FunctionInvocation,
    FunctionOutcome, FunctionReceipt, MemberPin, PredicatePin, RelevantStateToken, RetryCeiling,
    RunRef,
};
use norn_kernel::result_reconciliation::{
    CommandState, Completion, DispatchedCommand, InvalidReceipt, ReceiptValidator,
    ReconcileContext, ReconcilePolicy, Reconciliation, ResultAuthorizer, ResultAuthzRequest,
    ResultChecks, ResultDenial, StateView, reconcile,
};
use norn_kernel::{FactKey, FactVersion, Generation, LogicalTime};
#[cfg(not(target_arch = "wasm32"))]
use norn_testkit::hegel::{
    self, Hegel, Settings, TestCase,
    generators::{self as gs, Generator as _},
};
use serde_json::json;

const TENANT: &str = "org_demo";
const DEADLINE: u64 = 10_000;

fn manifest() -> Registered {
    norn_builtins::registered_decision().unwrap()
}

fn request(extra: &serde_json::Value) -> Vec<u8> {
    let mut body = json!({
        "question": "Publish the Q3 dashboard?",
        "risk": "high",
        "options": [
            { "id": "publish", "label": "Publish", "effect": { "action": "dash.publish" }, "scope": "Public" },
            { "id": "hold", "label": "Hold", "effect": { "binding": "dash.hold" }, "scope": "Nobody" }
        ],
        "agentPick": "hold",
        "decider": { "roles": ["finance.approver"], "law": "law.two_person" },
        "expiresInMs": 86_400_000_u64
    });
    if let (Some(base), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    serde_json::to_vec(&body).unwrap()
}

fn invocation(manifest: &Registered, request: &[u8]) -> FunctionInvocation {
    FunctionInvocation {
        tenant: TENANT.to_owned(),
        world: "main".to_owned(),
        authority: Authority {
            kind: AuthorityKind::Service,
            id: "flow:publish".to_owned(),
        },
        command_id: "run-1/ask_publish".to_owned(),
        run: RunRef {
            id: "run-1".to_owned(),
            generation: 1,
        },
        manifest: manifest.digest().clone(),
        inputs: BTreeMap::new(),
        blobs: BTreeMap::from([(
            REQUEST_BLOB.to_owned(),
            BlobRef {
                digest: Digest::of_json_document(request).unwrap(),
                version: None,
                size_bytes: u64::try_from(request.len()).unwrap(),
            },
        )]),
        provenance_commit: 7,
        dependency: RelevantStateToken::default(),
        freshness: FreshnessMode::AppendOnly,
        destination: None,
        deadline_millis: DEADLINE,
        retry: RetryCeiling {
            max_attempts: 1,
            max_cost_units: 0,
        },
        fencing: Fencing {
            token: "run-1/ask_publish/1".to_owned(),
            cancellation_generation: 0,
        },
    }
}

fn ada() -> Authority {
    Authority {
        kind: AuthorityKind::Actor,
        id: "user:ada".to_owned(),
    }
}

fn roles(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn decide(choice: &str) -> Decision {
    Decision {
        choice: choice.to_owned(),
        note: Some("Numbers reconciled.".to_owned()),
    }
}

struct Allow;
impl ResultAuthorizer for Allow {
    fn authorize(&self, _: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        Ok(())
    }
}

struct Contract;
impl ReceiptValidator for Contract {
    fn validate(&self, _: &DispatchedCommand, _: &FunctionReceipt) -> Result<(), InvalidReceipt> {
        Ok(())
    }
}

struct Unchanged;
impl StateView for Unchanged {
    type Error = Infallible;
    fn fact_version(&self, _: &FactKey) -> Result<FactVersion, Infallible> {
        Ok(FactVersion(0))
    }
    fn predicate_members(&self, _: &PredicatePin) -> Result<Vec<MemberPin>, Infallible> {
        Ok(Vec::new())
    }
    fn collection_epoch(&self, _: &str) -> Result<u64, Infallible> {
        Ok(0)
    }
}

fn reconcile_issued(
    dispatched: &DispatchedCommand,
    state: &CommandState,
    digest: &Digest,
    issued: &BTreeSet<Digest>,
    receipt: &FunctionReceipt,
    at: u64,
    policy: ReconcilePolicy,
) -> Reconciliation {
    let validator = IssuedOnly {
        manifest: digest,
        issued,
        inner: &Contract,
    };
    reconcile(
        &ReconcileContext {
            tenant: TENANT,
            world: "main",
            now: LogicalTime::from_millis(at),
            policy,
        },
        dispatched,
        state,
        &Completion {
            receipt,
            command: &dispatched.command_id(),
            generation: Generation(1),
            authenticated_executor: Some(receipt.provenance.executor.as_str()),
        },
        &ResultChecks {
            authorizer: &Allow,
            validator: &validator,
        },
        &Unchanged,
    )
    .unwrap()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_client_supplied_result_is_refused_however_well_formed() {
    let manifest = manifest();
    let body = request(&json!({}));
    let invocation = invocation(&manifest, &body);
    let (held, laws) = (roles(&["finance.approver"]), roles(&["law.two_person"]));
    let profile = manifest.manifest().execution_profile_digest().unwrap();
    let dispatched = DispatchedCommand::pin(invocation.clone(), profile).unwrap();
    let choices = ["publish", "hold", "ship"];
    Hegel::new(|tc| {
        let picked = tc.draw(gs::integers::<usize>().max_value(1));
        let claimed = tc.draw(gs::integers::<usize>().max_value(2));
        let recorded = tc.draw(gs::booleans());
        let at = tc.draw(gs::integers::<u64>().max_value(DEADLINE - 1));
        let evidence = DeciderEvidence {
            actor: &ada(),
            roles: &held,
            satisfied_laws: &laws,
        };
        let issued = issue(
            &manifest,
            &invocation,
            &body,
            &evidence,
            &decide(choices[picked]),
            at,
        );
        let issued = issued.unwrap();
        let mut receipt = issued.receipt().clone();
        if let FunctionOutcome::Success(success) = &mut receipt.outcome {
            let claim = norn_ir::RuntimeValue::String(choices[claimed].to_owned());
            success.summary.insert("choice".to_owned(), claim);
            success.output_manifest =
                norn_ir::function::output_manifest_digest(&success.outputs, &success.summary)
                    .unwrap();
        }
        let ledger: BTreeSet<_> = recorded
            .then(|| issued.digest().clone())
            .into_iter()
            .collect();
        let state = CommandState::dispatched(&dispatched);
        let policy = ReconcilePolicy::DEFAULT;
        match reconcile_issued(
            &dispatched,
            &state,
            manifest.digest(),
            &ledger,
            &receipt,
            at,
            policy,
        ) {
            Reconciliation::Accepted(_) => assert!(recorded && picked == claimed),
            Reconciliation::Refused(refused) => {
                assert!(!recorded || picked != claimed);
                let reason = format!("{:?}", refused.record.reason);
                assert!(
                    reason.contains("decision.receipt_not_cell_issued"),
                    "{reason}"
                );
            }
        }
    })
    .settings(Settings::new().test_cases(64))
    .run();
}

#[cfg(not(target_arch = "wasm32"))]
fn drawn_roles(tc: &TestCase) -> BTreeSet<String> {
    let names = ["finance.viewer", "finance.approver", "law.two_person"];
    let picks = tc.draw(gs::vecs(gs::integers::<usize>().max_value(2)).max_size(3));
    picks.into_iter().map(|at| names[at].to_owned()).collect()
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_non_decider_is_refused_before_any_receipt_exists() {
    let manifest = manifest();
    let body = request(&json!({}));
    let invocation = invocation(&manifest, &body);
    Hegel::new(|tc| {
        let person = tc.draw(gs::booleans());
        let (held, satisfied) = (drawn_roles(&tc), drawn_roles(&tc));
        let actor = Authority {
            kind: [AuthorityKind::Service, AuthorityKind::Actor][usize::from(person)],
            id: ["agent:copilot", "user:ada"][usize::from(person)].to_owned(),
        };
        let eligible = person && held.contains("finance.approver");
        let evidence = DeciderEvidence {
            actor: &actor,
            roles: &held,
            satisfied_laws: &satisfied,
        };
        let result = issue(
            &manifest,
            &invocation,
            &body,
            &evidence,
            &decide("publish"),
            5_000,
        );
        let expected = match (eligible, satisfied.contains("law.two_person")) {
            (false, _) => Err(DecisionRefusal::NotADecider),
            (true, false) => Err(DecisionRefusal::LawNotSatisfied),
            (true, true) => Ok(()),
        };
        assert_eq!(result.map(|_issued| ()), expected);
    })
    .settings(Settings::new().test_cases(64))
    .run();
}

/// One cell-side attempt to resolve the decision at a logical time.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone)]
enum Attempt {
    Decide(usize),
    Withdraw,
    Expire,
}

/// DECISION-TERMINAL-1: for any interleaving of decide, withdraw and
/// expire, delivered in order to reconciliation, exactly one terminal
/// receipt is accepted per decision: the first one issued.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn any_interleaving_accepts_exactly_one_terminal_receipt() {
    let manifest = manifest();
    let body = request(&json!({}));
    let invocation = invocation(&manifest, &body);
    let held = roles(&["finance.approver"]);
    let laws = roles(&["law.two_person"]);
    let evidence = DeciderEvidence {
        actor: &ada(),
        roles: &held,
        satisfied_laws: &laws,
    };
    let profile = manifest.manifest().execution_profile_digest().unwrap();
    let dispatched = DispatchedCommand::pin(invocation.clone(), profile).unwrap();
    let choices = ["publish", "hold", "ship"];
    let policy = ReconcilePolicy {
        accept_late: true,
        ..ReconcilePolicy::DEFAULT
    };
    Hegel::new(|tc| {
        let attempt = hegel::one_of![
            gs::integers::<usize>().max_value(2).map(Attempt::Decide),
            gs::just(Attempt::Withdraw),
            gs::just(Attempt::Expire),
        ];
        let times = gs::integers::<u64>().max_value(2 * DEADLINE - 1);
        let mut attempts = tc.draw(gs::vecs(hegel::tuples!(attempt, times)).min_size(1).max_size(11));
        attempts.sort_by_key(|(_, at)| *at);
        attempts.push((Attempt::Expire, 2 * DEADLINE));

        let mut state = CommandState::dispatched(&dispatched);
        let mut ledger = BTreeSet::new();
        let mut first_issued = None;
        let mut accepted = None;
        for (attempt, at) in attempts {
            let issued = match attempt {
                Attempt::Decide(choice) => {
                    issue(&manifest, &invocation, &body, &evidence, &decide(choices[choice]), at)
                }
                Attempt::Withdraw => withdraw(&manifest, &invocation, &body, &evidence, at),
                Attempt::Expire => expire(&manifest, &invocation, &body, at),
            };
            let Ok(issued) = issued else { continue };
            let receipt = issued.receipt();
            let expiry = matches!(&receipt.outcome, FunctionOutcome::Failure(failure) if failure.code == "Expired");
            assert_eq!(expiry, at >= DEADLINE);
            ledger.insert(issued.digest().clone());
            first_issued.get_or_insert_with(|| issued.digest().clone());
            state = match reconcile_issued(&dispatched, &state, manifest.digest(), &ledger, receipt, at, policy) {
                Reconciliation::Accepted(acceptance) => {
                    assert!(accepted.replace(acceptance.record.receipt).is_none());
                    acceptance.state
                }
                Reconciliation::Refused(refused) => refused.state,
            };
        }
        assert_eq!(accepted, Some(first_issued.expect("alarm issued a receipt")));
    })
    .settings(Settings::new().test_cases(64))
    .run();
}
