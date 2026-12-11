use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signature, Signer as _, SigningKey};
use http::StatusCode;
use norn_cell::engine::NativeEngine;
use norn_cell::function_receipt::{
    FUNCTION_COMMAND_TYPE, FUNCTION_PAYLOAD_TYPE, ReceiptIntakeError,
};
use norn_cell::{CellError, ClaimOutcome, outbox_outcome_digest};
use norn_ir::function::{
    Authority, AuthorityKind, CacheOrigin, Digest, ExecutionProvenance, FactPin, Fencing,
    FreshnessMode, FunctionInvocation, FunctionOutcome, FunctionReceipt, RelevantStateToken,
    ResourceUse, RetryCeiling, RunRef, SuccessOutcome, output_manifest_digest,
};
use norn_ir::{RuntimeObject, RuntimeValue};
use norn_kernel::result_reconciliation::{
    CommandState, Completion, DispatchedCommand, InvalidReceipt, MAIN_WORLD, ReceiptValidator,
    RefusalReason, ResultAuthorizer, ResultAuthzRequest, ResultChecks, ResultDenial,
};
use norn_kernel::world::outbox_ledger::ReconciliationDecision;
use norn_kernel::{
    CellCommit, CellHost as _, Command, CommandId, Effect, FactKey, FactMutation, FactVersion,
    FactWrite, FreshnessPolicy, Generation, IdempotencyKey, LogicalTime,
};
use sha2::{Digest as _, Sha256};

use crate::host::ActionCell;
use crate::refusal::{Refusal, RefusalDiagnostic, codes};

const FIXTURE_EXECUTOR: &str = "norn-test/fixture-executor";

const EXECUTOR_SEED: &str = "norn-test/fixture-executor/ed25519";
const FORGED_SEED: &str = "norn-test/forged-executor/ed25519";
const INTAKE_REFUSED: &str = "receipt.intake_refused";
const DISPATCH_REFUSED: &str = "receipt.dispatch_refused";
const OUTBOX_BUSY: &str = "receipt.outbox_busy";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureFault {
    Tampered,
    Forged,
    InputsDiffer,
    OtherDispatch,
}

impl FixtureFault {
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "tampered" => Some(Self::Tampered),
            "forged" => Some(Self::Forged),
            "inputsDiffer" => Some(Self::InputsDiffer),
            "otherDispatch" => Some(Self::OtherDispatch),
            _ => None,
        }
    }

    pub const NAMES: [&'static str; 4] = ["tampered", "forged", "inputsDiffer", "otherDispatch"];
}

#[derive(Debug, Clone)]
pub struct FixtureDispatch {
    pub command_id: String,
    pub run_id: String,
    pub authority: String,
    pub manifest: String,
    pub inputs: RuntimeObject,
    pub pins: Vec<(String, String)>,
    pub deadline_ms: u64,
    pub result: RuntimeObject,
    pub fault: Option<FixtureFault>,
}

#[derive(Clone, Default)]
pub(super) struct Answers(Arc<Mutex<BTreeMap<String, RuntimeObject>>>);

impl Answers {
    pub(super) fn respond(&self, command: &Command<RuntimeObject>) -> RuntimeObject {
        self.0
            .lock()
            .ok()
            .and_then(|mut staged| staged.remove(&command.id.0))
            .unwrap_or_else(|| command.payload.clone())
    }

    fn stage(&self, command_id: &str, answer: RuntimeObject) -> Result<(), Refusal> {
        self.0
            .lock()
            .map_err(Refusal::host)?
            .insert(command_id.to_owned(), answer);
        Ok(())
    }

    fn discard(&self, command_id: &str) {
        if let Ok(mut staged) = self.0.lock() {
            staged.remove(command_id);
        }
    }
}

pub(super) struct FixtureAuthorities(pub(super) BTreeSet<String>);

impl ResultAuthorizer for FixtureAuthorities {
    fn authorize(&self, request: &ResultAuthzRequest<'_>) -> Result<(), ResultDenial> {
        if matches!(request.authority.kind, AuthorityKind::Service)
            && self.0.contains(&request.authority.id)
        {
            Ok(())
        } else {
            Err(ResultDenial {
                reason: codes::AUTHZ_DENIED.into(),
            })
        }
    }
}

struct FixtureContract;

impl ReceiptValidator for FixtureContract {
    fn validate(
        &self,
        _dispatched: &DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), InvalidReceipt> {
        let FunctionOutcome::Success(success) = &receipt.outcome else {
            return Err(InvalidReceipt {
                reason: "receipt.outcome_not_success".to_owned(),
            });
        };
        let recomputed = output_manifest_digest(&success.outputs, &success.summary).ok();
        if recomputed.as_ref() == Some(&success.output_manifest) {
            Ok(())
        } else {
            Err(InvalidReceipt {
                reason: "receipt.output_manifest_mismatch".to_owned(),
            })
        }
    }
}

pub(super) struct Fixture<'a> {
    pub(super) cell: &'a mut ActionCell<NativeEngine>,
    pub(super) tenant: &'a str,
    pub(super) now: LogicalTime,
    pub(super) grants: BTreeSet<String>,
    pub(super) answers: &'a Answers,
}

impl Fixture<'_> {
    pub(super) fn retain(self, dispatch: &FixtureDispatch) -> Result<String, Refusal> {
        let Self {
            cell,
            tenant,
            now,
            grants,
            answers,
        } = self;
        let now = crate::actions::turn_clock(cell, now)?;
        if let Some(head) = cell.store().read().head_command().map_err(Refusal::host)? {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                OUTBOX_BUSY,
                "another command is pending ahead of the Function dispatch",
                format!(
                    "command `{}` is still pending; consume its delivery (publish or refuse it) before dispatching `{}`",
                    head.command.command_id, dispatch.command_id
                ),
            ));
        }
        let dispatched = dispatched(cell, tenant, now, dispatch)?;
        let (receipt, signature) = execute(&dispatched, dispatch)?;
        let RuntimeValue::Object(answer) =
            norn_ir::runtime::encode(&receipt).map_err(Refusal::host)?
        else {
            return Err(Refusal::host("a Function receipt encodes as an object"));
        };
        answers.stage(&dispatch.command_id, answer)?;
        let performed = enqueue(cell, &dispatched).and_then(|()| perform(cell, &dispatched));
        answers.discard(&dispatch.command_id);
        performed?;
        let command = dispatched.command_id();
        let completion = Completion {
            receipt: &receipt,
            command: &command,
            generation: dispatched.generation(),
            authenticated_executor: authenticate(&receipt, &signature),
        };
        let checks = ResultChecks {
            authorizer: &FixtureAuthorities(grants),
            validator: &FixtureContract,
        };
        match cell.retain_function_receipt(&dispatched, &completion, &checks) {
            Ok(digest) => Ok(digest.0),
            Err(ReceiptIntakeError::Store(error)) => Err(Refusal::host(error)),
            Err(error) => {
                cell.commit_result_refusal(completion.consumed())
                    .map_err(Refusal::host)?;
                Err(intake_refusal(&error))
            }
        }
    }
}

fn fixture_digest(label: &str) -> Result<Digest, Refusal> {
    let document = serde_json::json!({ "fixture": label }).to_string();
    Digest::of_json_document(document).map_err(Refusal::host)
}

fn signing_key(seed: &str) -> SigningKey {
    let bytes: [u8; 32] = Sha256::digest(seed.as_bytes()).into();
    SigningKey::from_bytes(&bytes)
}

fn signed_bytes(receipt: &FunctionReceipt) -> Result<String, Refusal> {
    receipt
        .content_digest()
        .map(|digest| digest.0)
        .map_err(Refusal::host)
}

fn authenticate(receipt: &FunctionReceipt, signature: &Signature) -> Option<&'static str> {
    let message = signed_bytes(receipt).ok()?;
    signing_key(EXECUTOR_SEED)
        .verifying_key()
        .verify_strict(message.as_bytes(), signature)
        .ok()
        .map(|()| FIXTURE_EXECUTOR)
}

fn dispatched(
    cell: &ActionCell<NativeEngine>,
    tenant: &str,
    now: LogicalTime,
    dispatch: &FixtureDispatch,
) -> Result<DispatchedCommand, Refusal> {
    let manifest = Digest(dispatch.manifest.clone());
    if !manifest.is_well_formed() {
        return Err(Refusal::invalid(
            "`manifest` must be `sha256:` followed by 64 lower-case hex digits",
        ));
    }
    let mut facts = Vec::with_capacity(dispatch.pins.len());
    for (object_type, key) in &dispatch.pins {
        let state = cell
            .load(&FactKey::new(object_type.as_str(), key.as_str()))
            .map_err(Refusal::host)?;
        if state.values.is_none() {
            return Err(Refusal::invalid(format!(
                "pinned object `{object_type}/{key}` does not exist"
            )));
        }
        facts.push(FactPin {
            object_type: object_type.clone(),
            key: key.clone(),
            version: state.version.0,
        });
    }
    let provenance_commit = cell
        .store()
        .read()
        .head_commit_seq()
        .map_err(Refusal::host)?;
    let invocation = FunctionInvocation {
        tenant: tenant.to_owned(),
        world: MAIN_WORLD.to_owned(),
        authority: Authority {
            kind: AuthorityKind::Service,
            id: dispatch.authority.clone(),
        },
        command_id: dispatch.command_id.clone(),
        run: RunRef {
            id: dispatch.run_id.clone(),
            generation: 1,
        },
        manifest,
        inputs: dispatch.inputs.clone(),
        blobs: BTreeMap::new(),
        provenance_commit,
        dependency: RelevantStateToken {
            facts,
            predicates: Vec::new(),
            collections: Vec::new(),
        },
        freshness: FreshnessMode::RelevantState,
        destination: None,
        deadline_millis: now.as_millis().saturating_add(dispatch.deadline_ms),
        retry: RetryCeiling {
            max_attempts: 1,
            max_cost_units: 1,
        },
        fencing: Fencing {
            token: format!("fixture/{}", dispatch.command_id),
            cancellation_generation: 0,
        },
    };
    DispatchedCommand::pin(invocation, fixture_digest("execution-profile")?).map_err(Refusal::host)
}

fn success(summary: RuntimeObject) -> Result<FunctionOutcome, Refusal> {
    Ok(FunctionOutcome::Success(SuccessOutcome {
        output_manifest: output_manifest_digest(&[], &summary).map_err(Refusal::host)?,
        outputs: Vec::new(),
        summary,
    }))
}

fn execute(
    dispatched: &DispatchedCommand,
    dispatch: &FixtureDispatch,
) -> Result<(FunctionReceipt, Signature), Refusal> {
    let mut receipt = FunctionReceipt {
        command_id: dispatched.invocation.command_id.clone(),
        run: dispatched.invocation.run.clone(),
        attempt: 1,
        dispatch: dispatched.dispatch.clone(),
        manifest: dispatched.invocation.manifest.clone(),
        execution_profile: dispatched.execution_profile.clone(),
        input_identity: dispatched.input_identity.clone(),
        dependency_token: dispatched.dependency_token.clone(),
        outcome: success(dispatch.result.clone())?,
        provenance: ExecutionProvenance {
            executor: FIXTURE_EXECUTOR.to_owned(),
            placement: "norn-test/local".to_owned(),
            runtime: fixture_digest("runtime")?,
        },
        resources: ResourceUse {
            cpu_millis: 0,
            wall_millis: 0,
            peak_memory_bytes: 0,
            output_bytes: 0,
            fuel: None,
        },
        cache: CacheOrigin::Miss {},
    };
    match dispatch.fault {
        Some(FixtureFault::InputsDiffer) => receipt.input_identity = fixture_digest("inputs")?,
        Some(FixtureFault::OtherDispatch) => receipt.dispatch = fixture_digest("dispatch")?,
        Some(FixtureFault::Tampered | FixtureFault::Forged) | None => {}
    }
    let seed = if dispatch.fault == Some(FixtureFault::Forged) {
        FORGED_SEED
    } else {
        EXECUTOR_SEED
    };
    let signature = signing_key(seed).sign(signed_bytes(&receipt)?.as_bytes());
    if dispatch.fault == Some(FixtureFault::Tampered) {
        let mut summary = dispatch.result.clone();
        summary.insert("tampered".to_owned(), RuntimeValue::Bool(true));
        receipt.outcome = success(summary)?;
    }
    Ok((receipt, signature))
}

fn enqueue(
    cell: &mut ActionCell<NativeEngine>,
    dispatched: &DispatchedCommand,
) -> Result<(), Refusal> {
    let state =
        norn_ir::runtime::encode(&CommandState::dispatched(dispatched)).map_err(Refusal::host)?;
    let invocation = norn_ir::runtime::encode(&dispatched.invocation).map_err(Refusal::host)?;
    let freshness = dispatched
        .freshness()
        .ok_or_else(|| Refusal::host("a relevant-state dispatch has a freshness policy"))?;
    let command_id = dispatched.invocation.command_id.as_str();
    let commit = CellCommit {
        writes: vec![FactWrite {
            key: FactKey::new(FUNCTION_COMMAND_TYPE, command_id),
            expected: FactVersion::ABSENT,
            mutation: FactMutation::Put {
                values: RuntimeObject::from([("state".to_owned(), state)]),
            },
        }],
        effects: vec![Effect::Perform(Command {
            id: dispatched.command_id(),
            generation: dispatched.generation(),
            idempotency_key: IdempotencyKey(format!("{command_id}/1")),
            freshness,
            deadline: None,
            payload: RuntimeObject::from([
                (
                    "type".to_owned(),
                    RuntimeValue::String(FUNCTION_PAYLOAD_TYPE.to_owned()),
                ),
                ("invocation".to_owned(), invocation),
            ]),
        })],
        ..CellCommit::empty()
    };
    cell.commit(commit).map(|_receipt| ()).map_err(|error| {
        Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            DISPATCH_REFUSED,
            "the cell refused the Function dispatch",
            format!(
                "{error}; the pack must declare an action that accepts a Function receipt, and `commandId` must be new"
            ),
        )
    })
}

fn perform(
    cell: &mut ActionCell<NativeEngine>,
    dispatched: &DispatchedCommand,
) -> Result<(), Refusal> {
    let performed = cell.perform().map_err(Refusal::host)?;
    if performed.is_some_and(|performed| performed.command == dispatched.command_id()) {
        Ok(())
    } else {
        Err(Refusal::host(
            "the Function dispatch was not the next command the cell performed",
        ))
    }
}

fn reason_code(reason: &RefusalReason) -> String {
    let value = serde_json::to_value(reason).unwrap_or_default();
    let tag = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_object().and_then(|map| map.keys().next().cloned()))
        .unwrap_or_default();
    format!("receipt.{tag}")
}

fn intake_refusal(error: &ReceiptIntakeError) -> Refusal {
    let ReceiptIntakeError::Refused {
        classification,
        reason,
    } = error
    else {
        let code = error.to_string();
        return Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            &code,
            "the cell refused the Function receipt",
            "the delivery was recorded as refused and nothing was retained",
        );
    };
    let detail = serde_json::to_string(reason).unwrap_or_default();
    let mut refusal = Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        INTAKE_REFUSED,
        "the cell refused the Function receipt",
        format!(
            "{classification:?}: {detail}; the delivery was recorded as refused and nothing was retained"
        ),
    );
    refusal.diagnostics = vec![RefusalDiagnostic {
        code: reason_code(reason),
        severity: "error".to_owned(),
        message: detail,
        law: None,
        span: None,
        witness: None,
    }];
    refusal
}

/// Deterministic external-world connector chaos faults exercised over the real outbox ledger.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectorFault {
    /// Remote provider commits the side effect, then drops the ACK (`OutcomeUnknown`).
    CommitThenTimeout,
    /// Remote provider delivers the same completion callback twice.
    DuplicateDelivery,
    /// Remote provider delivers an out-of-order callback for a later queued command first.
    Reorder,
    /// Late ACK arrives for a superseded generation after durable reissue reconciliation.
    StaleGenerationAck,
}

impl ConnectorFault {
    /// Parse a scenario `connector_fault` name (`commitThenTimeout`, `timeout_unknown`,
    /// `duplicateDelivery`, `reorder`, or `staleGenerationAck`).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "commitThenTimeout" | "timeout_unknown" => Some(Self::CommitThenTimeout),
            "duplicateDelivery" => Some(Self::DuplicateDelivery),
            "reorder" => Some(Self::Reorder),
            "staleGenerationAck" => Some(Self::StaleGenerationAck),
            _ => None,
        }
    }

    /// Canonical wire name of this fault.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommitThenTimeout => "commitThenTimeout",
            Self::DuplicateDelivery => "duplicateDelivery",
            Self::Reorder => "reorder",
            Self::StaleGenerationAck => "staleGenerationAck",
        }
    }

    /// All accepted scenario fault names.
    pub const NAMES: [&'static str; 5] = [
        "commitThenTimeout",
        "timeout_unknown",
        "duplicateDelivery",
        "reorder",
        "staleGenerationAck",
    ];
}

/// Specification for one deterministic connector chaos fault exercise.
#[derive(Debug, Clone)]
pub struct ConnectorFaultSpec {
    pub command_id: String,
    pub fault: ConnectorFault,
    pub payload: RuntimeObject,
    pub result: RuntimeObject,
}

/// Observed external-provider and durable local-reconciliation counts for one chaos exercise.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorChaosReport {
    pub command_id: String,
    pub fault: &'static str,
    pub remote_effects: u64,
    pub local_settlements: u64,
    pub pending_after: usize,
    pub fault_observed: bool,
}

fn connector_command(id: &str, generation: u64, payload: &RuntimeObject) -> Command<RuntimeObject> {
    Command {
        id: CommandId(id.to_owned()),
        generation: Generation(generation),
        idempotency_key: IdempotencyKey(format!("{id}-g{generation}")),
        freshness: FreshnessPolicy::AppendOnly,
        deadline: None,
        payload: payload.clone(),
    }
}

fn enqueue_connector_command(
    cell: &mut ActionCell<NativeEngine>,
    cmd: Command<RuntimeObject>,
) -> Result<(), Refusal> {
    cell.commit(CellCommit {
        effects: vec![Effect::Perform(cmd)],
        ..CellCommit::empty()
    })
    .map(|_receipt| ())
    .map_err(Refusal::host)
}

fn settle_performed(
    cell: &mut ActionCell<NativeEngine>,
    performed: &norn_kernel::Performed<RuntimeObject>,
) -> Result<(), Refusal> {
    let batch = CellCommit::empty().consuming(performed.consumed());
    cell.commit(batch.clone()).map_err(Refusal::host)?;
    if cell.commit(batch).is_ok() {
        return Err(Refusal::host(
            "duplicate settlement of an already-consumed outbox perform was accepted",
        ));
    }
    Ok(())
}

fn outcome_is_ok(outcome: &RuntimeObject) -> bool {
    if let Some(ok) = outcome.get("ok").and_then(RuntimeValue::as_bool) {
        return ok;
    }
    if outcome
        .get("error")
        .is_some_and(|err| !err.is_null() && err != &RuntimeValue::Bool(false))
    {
        return false;
    }
    !matches!(
        outcome.get("status").and_then(RuntimeValue::as_str),
        Some("failed" | "error" | "rejected" | "denied")
    )
}

fn chaos_commit_then_timeout(
    cell: &mut ActionCell<NativeEngine>,
    spec: &ConnectorFaultSpec,
) -> Result<ConnectorChaosReport, Refusal> {
    let cmd = connector_command(&spec.command_id, 0, &spec.payload);
    enqueue_connector_command(cell, cmd.clone())?;
    let ClaimOutcome::Fresh(claimed) = cell.claim_perform().map_err(Refusal::host)? else {
        return Err(Refusal::host("expected fresh claim for commitThenTimeout"));
    };
    if claimed != cmd {
        return Err(Refusal::host("claimed command mismatch"));
    }
    let remote_effects = 1_u64;
    let unknown = cell.claim_perform().map_err(Refusal::host)?;
    let fault_observed = matches!(unknown, ClaimOutcome::OutcomeUnknown(ref seen) if seen == &cmd)
        && matches!(cell.perform(), Err(CellError::PerformOutcomeUnknown { .. }));
    let outcome_digest =
        outbox_outcome_digest(&RuntimeValue::Object(spec.result.clone())).map_err(Refusal::host)?;
    let decision = ReconciliationDecision::ConfirmedOutcome {
        ok: outcome_is_ok(&spec.result),
        outcome_digest,
    };
    cell.reconcile_outbox(&cmd.id, cmd.generation, decision, Some(&spec.result))
        .map_err(Refusal::host)?;
    let ClaimOutcome::Recorded { performed, .. } = cell.claim_perform().map_err(Refusal::host)?
    else {
        return Err(Refusal::host(
            "expected recorded outcome after durable commitThenTimeout reconciliation",
        ));
    };
    settle_performed(cell, &performed)?;
    let pending_after = cell.pending_commands().map_err(Refusal::host)?.len();
    Ok(ConnectorChaosReport {
        command_id: spec.command_id.clone(),
        fault: spec.fault.as_str(),
        remote_effects,
        local_settlements: 1,
        pending_after,
        fault_observed,
    })
}

fn chaos_duplicate_delivery(
    cell: &mut ActionCell<NativeEngine>,
    spec: &ConnectorFaultSpec,
) -> Result<ConnectorChaosReport, Refusal> {
    let cmd = connector_command(&spec.command_id, 0, &spec.payload);
    enqueue_connector_command(cell, cmd.clone())?;
    let ClaimOutcome::Fresh(_) = cell.claim_perform().map_err(Refusal::host)? else {
        return Err(Refusal::host("expected fresh claim for duplicateDelivery"));
    };
    let first = cell
        .complete_perform(&cmd, spec.result.clone())
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("first delivery was not accepted"))?;
    let second = cell
        .complete_perform(&cmd, spec.result.clone())
        .map_err(Refusal::host)?;
    settle_performed(cell, &first)?;
    let pending_after = cell.pending_commands().map_err(Refusal::host)?.len();
    Ok(ConnectorChaosReport {
        command_id: spec.command_id.clone(),
        fault: spec.fault.as_str(),
        remote_effects: 1,
        local_settlements: 1,
        pending_after,
        fault_observed: second.is_none(),
    })
}

fn chaos_reorder(
    cell: &mut ActionCell<NativeEngine>,
    spec: &ConnectorFaultSpec,
) -> Result<ConnectorChaosReport, Refusal> {
    let first_cmd = connector_command(&spec.command_id, 0, &spec.payload);
    let peer_cmd = connector_command(&format!("{}-peer", spec.command_id), 0, &spec.payload);
    enqueue_connector_command(cell, first_cmd.clone())?;
    enqueue_connector_command(cell, peer_cmd.clone())?;
    let ClaimOutcome::Fresh(claimed) = cell.claim_perform().map_err(Refusal::host)? else {
        return Err(Refusal::host("expected fresh head claim for reorder"));
    };
    if claimed != first_cmd {
        return Err(Refusal::host(
            "FIFO outbox did not claim head command first",
        ));
    }
    let reordered = cell
        .complete_perform(&peer_cmd, spec.result.clone())
        .map_err(Refusal::host)?;
    let settled_first = cell
        .complete_perform(&first_cmd, spec.result.clone())
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("head command completion refused"))?;
    settle_performed(cell, &settled_first)?;
    let ClaimOutcome::Fresh(claimed_peer) = cell.claim_perform().map_err(Refusal::host)? else {
        return Err(Refusal::host(
            "expected fresh peer claim after head settled",
        ));
    };
    if claimed_peer != peer_cmd {
        return Err(Refusal::host("expected peer command next in FIFO order"));
    }
    let settled_peer = cell
        .complete_perform(&peer_cmd, spec.result.clone())
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("peer command completion refused"))?;
    settle_performed(cell, &settled_peer)?;
    let pending_after = cell.pending_commands().map_err(Refusal::host)?.len();
    Ok(ConnectorChaosReport {
        command_id: spec.command_id.clone(),
        fault: spec.fault.as_str(),
        remote_effects: 1,
        local_settlements: 1,
        pending_after,
        fault_observed: reordered.is_none(),
    })
}

fn chaos_stale_generation_ack(
    cell: &mut ActionCell<NativeEngine>,
    spec: &ConnectorFaultSpec,
) -> Result<ConnectorChaosReport, Refusal> {
    let gen0 = connector_command(&spec.command_id, 0, &spec.payload);
    enqueue_connector_command(cell, gen0.clone())?;
    let ClaimOutcome::Fresh(_) = cell.claim_perform().map_err(Refusal::host)? else {
        return Err(Refusal::host("expected fresh gen-0 claim"));
    };
    let ClaimOutcome::OutcomeUnknown(_) = cell.claim_perform().map_err(Refusal::host)? else {
        return Err(Refusal::host("expected OutcomeUnknown on gen-0 re-claim"));
    };
    let decision = ReconciliationDecision::AuthorizeReissue { next_generation: 1 };
    cell.reconcile_outbox(&gen0.id, gen0.generation, decision, None)
        .map_err(Refusal::host)?;
    let gen1 = connector_command(&spec.command_id, 1, &spec.payload);
    enqueue_connector_command(cell, gen1.clone())?;
    let stale_ack = cell
        .complete_perform(&gen0, spec.result.clone())
        .map_err(Refusal::host)?;
    let ClaimOutcome::Fresh(claimed) = cell.claim_perform().map_err(Refusal::host)? else {
        return Err(Refusal::host("expected fresh gen-1 claim"));
    };
    if claimed != gen1 {
        return Err(Refusal::host("expected reissued gen-1 command"));
    }
    let settled = cell
        .complete_perform(&gen1, spec.result.clone())
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("gen-1 completion refused"))?;
    settle_performed(cell, &settled)?;
    let pending_after = cell.pending_commands().map_err(Refusal::host)?.len();
    Ok(ConnectorChaosReport {
        command_id: spec.command_id.clone(),
        fault: spec.fault.as_str(),
        remote_effects: 1,
        local_settlements: 1,
        pending_after,
        fault_observed: stale_ack.is_none(),
    })
}

/// Exercise one deterministic connector chaos fault over `cell`'s real outbox ledger.
pub(super) fn run_connector_chaos(
    cell: &mut ActionCell<NativeEngine>,
    now: LogicalTime,
    spec: &ConnectorFaultSpec,
) -> Result<ConnectorChaosReport, Refusal> {
    let _clock = crate::actions::turn_clock(cell, now)?;
    if let Some(head) = cell.store().read().head_command().map_err(Refusal::host)? {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            OUTBOX_BUSY,
            "another command is pending ahead of the connector chaos fault",
            format!(
                "command `{}` is still pending before `{}`",
                head.command.command_id, spec.command_id
            ),
        ));
    }
    match spec.fault {
        ConnectorFault::CommitThenTimeout => chaos_commit_then_timeout(cell, spec),
        ConnectorFault::DuplicateDelivery => chaos_duplicate_delivery(cell, spec),
        ConnectorFault::Reorder => chaos_reorder(cell, spec),
        ConnectorFault::StaleGenerationAck => chaos_stale_generation_ack(cell, spec),
    }
}
