use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::function::{
    AuthorityKind, CacheOrigin, Digest, ExecutionProvenance, FailureOutcome, FunctionInvocation,
    FunctionOutcome, FunctionReceipt, ResourceUse, SuccessOutcome,
};
use serde::{Deserialize, Serialize};

use crate::Registered;

pub const FUNCTION_ID: &str = "norn.decision";
pub const VERSION: u32 = 1;
pub const INPUT_SCHEMA: &str = include_str!("schemas/decision.input.json");
pub const OUTPUT_SCHEMA: &str = include_str!("schemas/decision.output.json");
pub const ERROR_SCHEMA: &str = include_str!("schemas/decision.error.json");
pub const REQUEST_BLOB: &str = "request";
pub const MAX_TEXT_CHARS: usize = 500;
pub const MAX_OPTION_ID_CHARS: usize = 64;
pub const MAX_OPTIONS: usize = 9;
pub const MAX_REQUEST_BYTES: u64 = 64 * 1024;

fn too_large(request: &[u8]) -> bool {
    !u64::try_from(request.len()).is_ok_and(|len| len <= MAX_REQUEST_BYTES)
}
pub const MAX_EXPIRES_IN_MS: u64 = 7 * 24 * 60 * 60 * 1000;
pub const PLACEMENT: &str = "norn.cell";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptionEffect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionOption {
    pub id: String,
    pub label: String,
    pub effect: OptionEffect,
    pub scope: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Decider {
    pub roles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub law: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionRequest {
    pub question: String,
    pub risk: Risk,
    pub options: Vec<DecisionOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_pick: Option<String>,
    pub decider: Decider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Decision {
    pub choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub struct DeciderEvidence<'a> {
    pub actor: &'a norn_ir::function::Authority,
    pub roles: &'a BTreeSet<String>,
    pub satisfied_laws: &'a BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecisionRefusal {
    InvalidRequest(&'static str),
    NotThisCommand,
    NotADecider,
    LawNotSatisfied,
    UnknownChoice,
    NoteTooLong,
    SummaryTooLarge,
    Expired,
    NotExpired,
    Canonical,
}

impl DecisionRefusal {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidRequest(code) => code,
            Self::NotThisCommand => "decision.not_this_command",
            Self::NotADecider => "decision.not_a_decider",
            Self::LawNotSatisfied => "decision.law_not_satisfied",
            Self::UnknownChoice => "decision.unknown_choice",
            Self::NoteTooLong => "decision.note_too_long",
            Self::SummaryTooLarge => "decision.summary_too_large",
            Self::Expired => "decision.expired",
            Self::NotExpired => "decision.not_expired",
            Self::Canonical => "decision.canonical",
        }
    }
}

impl std::fmt::Display for DecisionRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for DecisionRefusal {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuedReceipt {
    receipt: FunctionReceipt,
    digest: Digest,
}

impl IssuedReceipt {
    #[must_use]
    pub const fn receipt(&self) -> &FunctionReceipt {
        &self.receipt
    }

    #[must_use]
    pub const fn digest(&self) -> &Digest {
        &self.digest
    }
}

fn is_option_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= MAX_OPTION_ID_CHARS
        && chars.next().is_some_and(|first| first.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

pub fn parse_request(bytes: &[u8]) -> Result<DecisionRequest, DecisionRefusal> {
    let invalid = DecisionRefusal::InvalidRequest;
    if too_large(bytes) {
        return Err(invalid("decision.request_too_large"));
    }
    let request: DecisionRequest =
        serde_json::from_slice(bytes).map_err(|_shape| invalid("decision.request_shape"))?;
    if request.question.trim().is_empty() || request.question.chars().count() > MAX_TEXT_CHARS {
        return Err(invalid("decision.question_length"));
    }
    if request.options.is_empty() || request.options.len() > MAX_OPTIONS {
        return Err(invalid("decision.option_count"));
    }
    let mut ids = BTreeSet::new();
    for option in &request.options {
        if !is_option_id(&option.id) || !ids.insert(option.id.as_str()) {
            return Err(invalid("decision.option_id"));
        }
        if option.effect.action.is_some() == option.effect.binding.is_some() {
            return Err(invalid("decision.option_effect"));
        }
        if [&option.label, &option.scope]
            .iter()
            .any(|text| text.chars().count() > MAX_TEXT_CHARS)
        {
            return Err(invalid("decision.option_text"));
        }
    }
    if request
        .agent_pick
        .as_deref()
        .is_some_and(|pick| !ids.contains(pick))
    {
        return Err(invalid("decision.agent_pick"));
    }
    if request.decider.roles.is_empty() || request.decider.roles.iter().any(String::is_empty) {
        return Err(invalid("decision.decider_roles"));
    }
    if request
        .expires_in_ms
        .is_some_and(|ms| ms == 0 || ms > MAX_EXPIRES_IN_MS)
    {
        return Err(invalid("decision.expires_in_ms"));
    }
    Ok(request)
}

const fn open(invocation: &FunctionInvocation, now_ms: u64) -> bool {
    now_ms < invocation.deadline_millis
}

fn bind(
    registered: &Registered,
    invocation: &FunctionInvocation,
    request: &[u8],
) -> Result<DecisionRequest, DecisionRefusal> {
    if too_large(request) {
        return Err(DecisionRefusal::InvalidRequest(
            "decision.request_too_large",
        ));
    }
    let manifest = registered.manifest();
    let blob = invocation
        .blobs
        .get(REQUEST_BLOB)
        .ok_or(DecisionRefusal::NotThisCommand)?;
    let request_digest =
        Digest::of_json_document(request).map_err(|_canonical| DecisionRefusal::NotThisCommand)?;
    if manifest.function_id != FUNCTION_ID
        || manifest.version != VERSION
        || &invocation.manifest != registered.digest()
        || blob.digest != request_digest
        || u64::try_from(request.len()).ok() != Some(blob.size_bytes)
        || invocation.blobs.len() != 1
        || !invocation.inputs.is_empty()
    {
        return Err(DecisionRefusal::NotThisCommand);
    }
    parse_request(request)
}

fn receipt(
    registered: &Registered,
    invocation: &FunctionInvocation,
    executor: &str,
    outcome: FunctionOutcome,
) -> Result<IssuedReceipt, DecisionRefusal> {
    let canonical = |_error| DecisionRefusal::Canonical;
    let manifest = registered.manifest();
    let receipt = FunctionReceipt {
        command_id: invocation.command_id.clone(),
        run: invocation.run.clone(),
        attempt: 1,
        dispatch: invocation.content_digest().map_err(canonical)?,
        manifest: registered.digest().clone(),
        execution_profile: manifest.execution_profile_digest().map_err(canonical)?,
        input_identity: invocation.input_identity().map_err(canonical)?,
        dependency_token: invocation.dependency.digest().map_err(canonical)?,
        outcome,
        provenance: ExecutionProvenance {
            executor: executor.to_owned(),
            placement: PLACEMENT.to_owned(),
            runtime: manifest.runtime.digest.clone(),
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
    let digest = receipt.content_digest().map_err(canonical)?;
    Ok(IssuedReceipt { receipt, digest })
}

pub fn issue(
    registered: &Registered,
    invocation: &FunctionInvocation,
    request: &[u8],
    decider: &DeciderEvidence<'_>,
    decision: &Decision,
    now_ms: u64,
) -> Result<IssuedReceipt, DecisionRefusal> {
    let request = bind(registered, invocation, request)?;
    if !open(invocation, now_ms) {
        return Err(DecisionRefusal::Expired);
    }
    if decider.actor.kind != AuthorityKind::Actor
        || decider.actor.id.is_empty()
        || !request
            .decider
            .roles
            .iter()
            .any(|role| decider.roles.contains(role))
    {
        return Err(DecisionRefusal::NotADecider);
    }
    if request
        .decider
        .law
        .as_ref()
        .is_some_and(|law| !decider.satisfied_laws.contains(law))
    {
        return Err(DecisionRefusal::LawNotSatisfied);
    }
    if !request
        .options
        .iter()
        .any(|option| option.id == decision.choice)
    {
        return Err(DecisionRefusal::UnknownChoice);
    }
    let mut summary = BTreeMap::from([(
        "choice".to_owned(),
        RuntimeValue::String(decision.choice.clone()),
    )]);
    if let Some(note) = &decision.note {
        if note.chars().count() > MAX_TEXT_CHARS {
            return Err(DecisionRefusal::NoteTooLong);
        }
        summary.insert("note".to_owned(), RuntimeValue::String(note.clone()));
    }
    let size = norn_ir::canonical::canonical_json_of(&summary)
        .map_err(|_canonical| DecisionRefusal::Canonical)?
        .len();
    if !u64::try_from(size).is_ok_and(|size| size <= norn_ir::function::MAX_RECEIPT_SUMMARY_BYTES) {
        return Err(DecisionRefusal::SummaryTooLarge);
    }
    let output_manifest = norn_ir::function::output_manifest_digest(&[], &summary)
        .map_err(|_canonical| DecisionRefusal::Canonical)?;
    receipt(
        registered,
        invocation,
        &decider.actor.id,
        FunctionOutcome::Success(SuccessOutcome {
            output_manifest,
            outputs: Vec::new(),
            summary,
        }),
    )
}

fn failure(tag: &str) -> FunctionOutcome {
    FunctionOutcome::Failure(FailureOutcome {
        code: tag.to_owned(),
        detail: BTreeMap::from([("_tag".to_owned(), RuntimeValue::String(tag.to_owned()))]),
    })
}

pub fn expire(
    registered: &Registered,
    invocation: &FunctionInvocation,
    request: &[u8],
    now_ms: u64,
) -> Result<IssuedReceipt, DecisionRefusal> {
    bind(registered, invocation, request)?;
    if open(invocation, now_ms) {
        return Err(DecisionRefusal::NotExpired);
    }
    receipt(registered, invocation, PLACEMENT, failure("Expired"))
}

pub fn withdraw(
    registered: &Registered,
    invocation: &FunctionInvocation,
    request: &[u8],
    withdrawer: &DeciderEvidence<'_>,
    now_ms: u64,
) -> Result<IssuedReceipt, DecisionRefusal> {
    let request = bind(registered, invocation, request)?;
    if !open(invocation, now_ms) {
        return Err(DecisionRefusal::Expired);
    }
    let actor = withdrawer.actor;
    let owner = actor == &invocation.authority;
    let decider = actor.kind == AuthorityKind::Actor
        && request
            .decider
            .roles
            .iter()
            .any(|role| withdrawer.roles.contains(role));
    if actor.id.is_empty() || !(owner || decider) {
        return Err(DecisionRefusal::NotADecider);
    }
    receipt(registered, invocation, &actor.id, failure("Withdrawn"))
}

pub struct IssuedOnly<'a, R: ?Sized> {
    pub manifest: &'a Digest,
    pub issued: &'a BTreeSet<Digest>,
    pub inner: &'a R,
}

impl<R: norn_kernel::result_reconciliation::ReceiptValidator + ?Sized>
    norn_kernel::result_reconciliation::ReceiptValidator for IssuedOnly<'_, R>
{
    fn validate(
        &self,
        dispatched: &norn_kernel::result_reconciliation::DispatchedCommand,
        receipt: &FunctionReceipt,
    ) -> Result<(), norn_kernel::result_reconciliation::InvalidReceipt> {
        if &dispatched.invocation.manifest != self.manifest && &receipt.manifest != self.manifest {
            return self.inner.validate(dispatched, receipt);
        }
        let issued = receipt
            .content_digest()
            .is_ok_and(|digest| self.issued.contains(&digest));
        if !issued || receipt.provenance.placement != PLACEMENT {
            return Err(norn_kernel::result_reconciliation::InvalidReceipt {
                reason: "decision.receipt_not_cell_issued".to_owned(),
            });
        }
        self.inner.validate(dispatched, receipt)
    }
}
