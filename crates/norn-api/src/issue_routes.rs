#![doc = " Agent Self-Reporting V1 (`POST /v1/issues/report`, `GET /v1/issues`,"]
#![doc = " `GET /v1/issues/{id}`): governed structured issue reporting, fail-closed"]
#![doc = " server-side receipt binding, retry-inflation deduplication, and"]
#![doc = " deterministic root-cause Issue clustering (#407)."]
#![doc = ""]
#![doc = " # Security & Privacy Invariants"]
#![doc = ""]
#![doc = " - **Zero free-text surface by default:** [`ReportIssueRequest`] uses"]
#![doc = "   `deny_unknown_fields` and accepts only a closed [`IssueCategory`],"]
#![doc = "   required opaque `receiptId`, and strictly validated identifier fields."]
#![doc = "   Arbitrary prose (`summary`, `details`, `message`, etc.) and untrusted"]
#![doc = "   agent metadata (`sessionId`, `definitionsVersion`, `modelHash`,"]
#![doc = "   `refusalCode`, `tenantId`, `principal`) are refused with `400`."]
#![doc = " - **Server-side context resolution:** `tenantId`, `principal`, `sessionId`,"]
#![doc = "   `definitionsVersion`, `refusalCode`, canonical `artifactId`, and served"]
#![doc = "   Norn `modelHash` are resolved exclusively from the persisted cell receipt"]
#![doc = "   and its committed records/events. Any optional `callerModel` LLM ID is"]
#![doc = "   kept strictly separate from Norn's `modelHash`."]
#![doc = " - **Fail-closed receipt binding:** unknown, cross-tenant, cross-principal,"]
#![doc = "   fork-bound (on a main cell), system-only, or self-report receipts refuse"]
#![doc = "   with one opaque `404` `issue.receipt_unknown` (`visibility` category)."]
#![doc = " - **Retry-inflation immunity:** repeated reports for the same"]
#![doc = "   `(issueId, receiptHash)` or `(issueId, sessionId)` by the same principal"]
#![doc = "   deduplicate without writing duplicate ledger events or inflating"]
#![doc = "   `affectedSessions`."]

use std::collections::{BTreeMap, BTreeSet};

use http::StatusCode;
use norn_cell::{
    HostReader, HostStore, MAIN_WORLD, Receipt, compute::lineage::keyed_receipt_handle,
    engine::SqlEngine,
};
use norn_ir::{RuntimeValue, canonical::HashProfile};
use norn_kernel::{ACTION_CALL_TYPE, LogicalTime};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{
    authz::{AccessRequest, Operation, ReadCapability, ReadRequest, read_denied},
    host::DevHost,
    object_routes::ObjectAccess,
    policy::PolicyObjectAccess,
    refusal::{Refusal, RefusalCategory},
    scope::{CellScope, ScopeQuery},
};

#[doc = " Canonical HTTP path for submitting a governed agent self-report."]
pub const REPORT_PATH: &str = "/v1/issues/report";

#[doc = " Canonical HTTP path for querying ranked root-cause Issues."]
pub const ISSUES_PATH: &str = "/v1/issues";

#[doc = " Prefix for single-issue detail reads (`GET /v1/issues/{id}`)."]
pub const ISSUES_PREFIX: &str = "/v1/issues/";

#[doc = " MCP tool name projected over [`REPORT_PATH`]."]
pub const REPORT_ISSUE_TOOL: &str = "report_issue";

#[doc = " Ledger event type tag for durable bound agent issue reports."]
pub const ISSUE_EVENT_TYPE: &str = "norn.agent.issue_report/1";

#[doc = " Minimum byte length required for a receipt-handle disclosure key."]
pub const MIN_HANDLE_KEY_BYTES: usize = 32;

#[doc = " Idempotency key prefix for bound issue-report commits."]
const REPORT_KEY_PREFIX: &str = "issue-report:";

#[doc = " Maximum length of an opaque `receiptId` handle, in bytes."]
pub const MAX_RECEIPT_ID_BYTES: usize = 256;

#[doc = " Maximum length of an optional `tool` identifier, in bytes."]
pub const MAX_TOOL_BYTES: usize = 128;

#[doc = " Maximum length of an optional `artifactId` identifier, in bytes."]
pub const MAX_ARTIFACT_ID_BYTES: usize = 256;

#[doc = " Maximum length of an optional `callerModel` LLM identifier, in bytes."]
pub const MAX_CALLER_MODEL_BYTES: usize = 128;

#[doc = " Sliding rate-limit window per principal, in seconds."]
pub const DEFAULT_RATE_LIMIT_WINDOW_SECS: u64 = 60;

#[doc = " Sliding rate-limit window per principal, in milliseconds (60 seconds)."]
pub const DEFAULT_RATE_LIMIT_WINDOW_MS: u64 = 60_000;

#[doc = " Maximum distinct new issue reports one principal may commit per window."]
pub const DEFAULT_RATE_LIMIT_MAX_REPORTS: usize = 30;

#[doc = " Default page limit for `GET /v1/issues`."]
pub const DEFAULT_LIST_LIMIT: usize = 50;

#[doc = " Maximum page limit for `GET /v1/issues`."]
pub const MAX_LIST_LIMIT: usize = 200;

#[doc = " Maximum bound reports attached to one [`IssueBucket`] response."]
pub const MAX_REPORTS_PER_ISSUE: usize = 100;

const RECEIPT_PAGE_LIMIT: usize = 256;

#[doc = " Stable refusal codes for governed agent self-reporting."]
pub mod codes {
    #[doc = " Referenced receipt does not exist in scope or is not owned by the caller."]
    pub const RECEIPT_UNKNOWN: &str = "issue.receipt_unknown";
    #[doc = " Principal exceeded the per-window issue report rate limit."]
    pub const RATE_LIMITED: &str = "issue.rate_limited";
    #[doc = " Requested issue bucket does not exist or is not visible to the caller."]
    pub const ISSUE_NOT_FOUND: &str = "issue.not_found";
}

#[doc = " Host-supplied receipt-handle keying and whole-world Values disclosure seam"]
#[doc = " for governed agent self-reporting."]
pub trait IssueDisclosure: Send + Sync {
    #[doc = " Lineage/receipt handle key (at least [`MIN_HANDLE_KEY_BYTES`] bytes;"]
    #[doc = " shorter keys fail closed with `500 host.error`)."]
    fn handle_key(&self) -> &[u8];

    #[doc = " Map `capability` over the whole collection `object_type` without"]
    #[doc = " reading cell data. A caller granted unconditional `Values` on every"]
    #[doc = " object type of an unmarked cell sees raw receipt hashes; every other"]
    #[doc = " caller sees keyed handles. Defaults to denying."]
    fn collection_access(
        &self,
        _scope: &CellScope,
        _actor: &str,
        _capability: ReadCapability,
        _object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Err(read_denied())
    }
}

#[doc = " Concrete [`IssueDisclosure`] pairing a handle key with an [`ObjectAccess`]"]
#[doc = " mapper (defaults to [`PolicyObjectAccess`])."]
pub struct PolicyIssueDisclosure<A = PolicyObjectAccess> {
    handle_key: Vec<u8>,
    access: A,
}

impl PolicyIssueDisclosure<PolicyObjectAccess> {
    #[doc = " Construct a policy-backed disclosure adapter over `handle_key`."]
    #[must_use]
    pub const fn new(handle_key: Vec<u8>) -> Self {
        Self {
            handle_key,
            access: PolicyObjectAccess,
        }
    }
}

impl<A: ObjectAccess> IssueDisclosure for PolicyIssueDisclosure<A> {
    fn handle_key(&self) -> &[u8] {
        &self.handle_key
    }

    fn collection_access(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        self.access
            .access(scope, actor, capability, object_type, None)
    }
}

fn validate_handle_key(disclosure: &dyn IssueDisclosure) -> Result<&[u8], Refusal> {
    let key = disclosure.handle_key();
    if key.len() < MIN_HANDLE_KEY_BYTES {
        return Err(Refusal::host(
            "the lineage handle key is shorter than 32 bytes",
        ));
    }
    Ok(key)
}

fn world_values<E: SqlEngine>(
    host: &DevHost<E>,
    disclosure: &dyn IssueDisclosure,
    store: &HostStore<E>,
    actor: &str,
) -> bool {
    let unmarked = host
        .marking_catalog(&store.read())
        .is_ok_and(|catalog| catalog.is_empty());
    let mut types = store.model().object_types().peekable();
    unmarked
        && types.peek().is_some()
        && types.all(|object_type| {
            let name = object_type.name.as_str();
            disclosure
                .collection_access(host.scope(), actor, ReadCapability::Values, name)
                .is_ok_and(|access| {
                    let mut every = access.clone();
                    norn_cell::compute::ALL_MEMBERS.clone_into(&mut every.resource_mut().id);
                    access.principal().subject_id == actor
                        && access.resource().object_type == name
                        && access.resource().id == name
                        && [&access, &every].into_iter().all(|request| {
                            host.read_unconditional(&ReadRequest {
                                capability: ReadCapability::Values,
                                access: request,
                            })
                        })
                })
        })
}

#[doc = " Extract `{id}` from `/v1/issues/{id}`, excluding the reserved `/v1/issues/report`"]
#[doc = " submission route."]
#[must_use]
pub fn issue_id_path(path: &str) -> Option<&str> {
    let id = path.strip_prefix(ISSUES_PREFIX)?;
    (!id.is_empty() && !id.contains('/') && id != "report").then_some(id)
}

#[doc = " Closed V1 taxonomy of silent agent failures (#407)."]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum IssueCategory {
    #[doc = " A tool returned garbage, truncated, or semantically broken data."]
    ToolGarbage,
    #[doc = " The agent lacked access or permissions needed for an assigned task."]
    MissingAccess,
    #[doc = " Instructions, tool descriptions, or policies contradicted each other."]
    ContradictoryInstructions,
    #[doc = " A refusal or empty result gave no actionable path forward."]
    UnexpectedRefusal,
    #[doc = " Returned data was stale, incomplete, or unexpectedly missing."]
    StaleOrMissingData,
    #[doc = " Execution hit excessive latency or timed out."]
    LatencyOrTimeout,
    #[doc = " Another structured failure class not covered above."]
    Other,
}

impl IssueCategory {
    #[doc = " Canonical `snake_case` wire spelling."]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ToolGarbage => "tool_garbage",
            Self::MissingAccess => "missing_access",
            Self::ContradictoryInstructions => "contradictory_instructions",
            Self::UnexpectedRefusal => "unexpected_refusal",
            Self::StaleOrMissingData => "stale_or_missing_data",
            Self::LatencyOrTimeout => "latency_or_timeout",
            Self::Other => "other",
        }
    }

    #[doc = " Parse a canonical `snake_case` category string."]
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tool_garbage" => Some(Self::ToolGarbage),
            "missing_access" => Some(Self::MissingAccess),
            "contradictory_instructions" => Some(Self::ContradictoryInstructions),
            "unexpected_refusal" => Some(Self::UnexpectedRefusal),
            "stale_or_missing_data" => Some(Self::StaleOrMissingData),
            "latency_or_timeout" => Some(Self::LatencyOrTimeout),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[doc = " `POST /v1/issues/report` request body: strictly typed, no free-text fields."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportIssueRequest {
    #[doc = " Closed failure category."]
    pub category: IssueCategory,
    #[doc = " Required opaque receipt correlation handle from a prior persisted call"]
    #[doc = " in this tenant cell."]
    #[serde(alias = "receipt_id")]
    pub receipt_id: String,
    #[doc = " Optional validated tool identifier (used only when the receipt does not"]
    #[doc = " already pin a canonical tool/action identity)."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[doc = " Optional validated Norn artifact identifier (used only when the receipt"]
    #[doc = " does not already pin a canonical artifact identity)."]
    #[serde(
        default,
        alias = "artifact_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub artifact_id: Option<String>,
    #[doc = " Optional caller LLM identifier (stored strictly separately from Norn's"]
    #[doc = " server-resolved `modelHash`)."]
    #[serde(
        default,
        alias = "caller_model",
        skip_serializing_if = "Option::is_none"
    )]
    pub caller_model: Option<String>,
}

#[doc = " `POST /v1/issues/report` response document."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportIssueResponse {
    #[doc = " Deterministic report identifier (`rep_<24 hex>`)."]
    pub report_id: String,
    #[doc = " Deterministic root-cause Issue bucket identifier (`iss_<24 hex>`)."]
    pub issue_id: String,
    #[doc = " `true` when this call matched an already-recorded report for the same"]
    #[doc = " receipt or trajectory/session within this Issue bucket (no retry inflation)."]
    pub deduplicated: bool,
    #[doc = " Tenant scope (`<orgId>/<environmentId>`)."]
    pub tenant_id: String,
    #[doc = " Failure category."]
    pub category: IssueCategory,
    #[doc = " Bound receipt correlation handle (keyed for callers without whole-world"]
    #[doc = " Values disclosure)."]
    pub receipt_id: String,
    #[doc = " Commit sequence of the bound receipt."]
    pub receipt_commit_seq: u64,
    #[doc = " Server-resolved trajectory / session identifier."]
    pub session_id: String,
    #[doc = " Server-resolved principal who owns the bound receipt."]
    pub principal: String,
    #[doc = " Server-resolved canonical artifact identifier."]
    pub artifact_id: String,
    #[doc = " Server-resolved tool name."]
    pub tool: String,
    #[doc = " Server-resolved definitions version at the bound receipt."]
    pub definitions_version: u64,
    #[doc = " Server-resolved Norn model hash (strictly separate from `callerModel`)."]
    pub model_hash: String,
    #[doc = " Optional caller LLM identifier, kept strictly separate from `modelHash`."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_model: Option<String>,
    #[doc = " Server-resolved refusal code from the bound receipt, if any."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_code: Option<String>,
    #[doc = " Current distinct affected sessions in this Issue bucket."]
    pub affected_sessions: u64,
    #[doc = " Current deduplicated report count in this Issue bucket."]
    pub report_count: u64,
    #[doc = " Logical timestamp (Unix ms) of the recorded report."]
    pub reported_at_ms: u64,
}

#[doc = " Query filters for `GET /v1/issues`."]
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListIssuesQuery {
    #[doc = " Required organization."]
    pub org_id: Option<String>,
    #[doc = " Required environment."]
    pub environment_id: Option<String>,
    #[doc = " Optional failure category filter."]
    pub category: Option<IssueCategory>,
    #[doc = " Optional artifact ID filter."]
    pub artifact_id: Option<String>,
    #[doc = " Optional tool name filter."]
    pub tool: Option<String>,
    #[doc = " Optional refusal code filter."]
    pub refusal_code: Option<String>,
    #[doc = " Optional definitions version filter."]
    pub definitions_version: Option<u64>,
    #[doc = " Maximum ranked Issue buckets to return (`1..=200`, default `50`)."]
    pub limit: Option<usize>,
}

#[doc = " One bound, deduplicated self-report backing a clustered [`IssueBucket`]."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BoundIssueReport {
    #[doc = " Deterministic report identifier (`rep_<24 hex>`)."]
    pub report_id: String,
    #[doc = " Bound receipt correlation handle (keyed unless caller has whole-world"]
    #[doc = " Values disclosure)."]
    pub receipt_id: String,
    #[doc = " Commit sequence of the bound receipt."]
    pub receipt_commit_seq: u64,
    #[doc = " Server-resolved trajectory / session identifier."]
    pub session_id: String,
    #[doc = " Server-resolved principal who filed the report."]
    pub principal: String,
    #[doc = " Server-resolved tool name."]
    pub tool: String,
    #[doc = " Server-resolved Norn model hash at the bound receipt."]
    pub model_hash: String,
    #[doc = " Optional caller LLM identifier, kept strictly separate from `modelHash`."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_model: Option<String>,
    #[doc = " Logical timestamp (Unix ms) when the report was recorded."]
    pub reported_at_ms: u64,
}

#[doc = " One deterministic root-cause Issue bucket, ranked by distinct affected"]
#[doc = " sessions/trajectories."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct IssueBucket {
    #[doc = " Deterministic root-cause bucket ID (`iss_<24 hex>`)."]
    pub issue_id: String,
    #[doc = " Tenant scope (`<orgId>/<environmentId>`)."]
    pub tenant_id: String,
    #[doc = " Typed failure category."]
    pub category: IssueCategory,
    #[doc = " Server-resolved canonical artifact identifier."]
    pub artifact_id: String,
    #[doc = " Server-resolved tool name."]
    pub tool: String,
    #[doc = " Server-resolved definitions version."]
    pub definitions_version: u64,
    #[doc = " Server-resolved refusal code, if any."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal_code: Option<String>,
    #[doc = " Distinct served Norn `modelHash` values seen in this bucket."]
    pub model_hashes: Vec<String>,
    #[doc = " Distinct caller LLM identifiers seen in this bucket (strictly separate"]
    #[doc = " from `modelHashes`)."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub caller_models: Vec<String>,
    #[doc = " Number of distinct affected sessions/trajectories (primary ranking key)."]
    pub affected_sessions: u64,
    #[doc = " Number of distinct affected principals."]
    pub affected_principals: u64,
    #[doc = " Number of deduplicated bound reports backing this Issue."]
    pub report_count: u64,
    #[doc = " Earliest report timestamp (Unix ms)."]
    pub first_seen_ms: u64,
    #[doc = " Most recent report timestamp (Unix ms)."]
    pub last_seen_ms: u64,
    #[doc = " Underlying bound report handles/receipts, in deterministic order."]
    pub reports: Vec<BoundIssueReport>,
}

#[doc = " `GET /v1/issues` response document."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornIssuesResponse {
    #[doc = " Tenant scope (`<orgId>/<environmentId>`)."]
    pub tenant_id: String,
    #[doc = " Total matching Issue buckets before `limit` truncation."]
    pub total_issues: u64,
    #[doc = " Ranked Issue buckets (highest `affectedSessions` first)."]
    pub issues: Vec<IssueBucket>,
}

#[doc = " Durable ledger event payload written for each non-duplicate self-report."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredIssueReport {
    #[serde(rename = "type")]
    event_type: String,
    report_id: String,
    issue_id: String,
    tenant_id: String,
    principal: String,
    category: IssueCategory,
    receipt_hash: String,
    receipt_commit_seq: u64,
    session_id: String,
    artifact_id: String,
    tool: String,
    definitions_version: u64,
    model_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    caller_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    refusal_code: Option<String>,
    reported_at_ms: u64,
}

#[doc = " Server-side context resolved strictly from a persisted receipt."]
struct BoundReceiptContext {
    receipt_hash: String,
    commit_seq: u64,
    definitions_version: u64,
    model_hash: String,
    session_id: String,
    artifact_id: Option<String>,
    tool: Option<String>,
    refusal_code: Option<String>,
}

fn receipt_not_accessible() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        codes::RECEIPT_UNKNOWN,
        "the referenced receipt is unknown or not accessible",
        "supply a receiptId from a persisted receipt bound to your scope and principal",
    )
    .with_category(RefusalCategory::Visibility)
}

fn issue_not_found() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        codes::ISSUE_NOT_FOUND,
        "no such issue",
        "list visible issues with GET /v1/issues",
    )
    .with_category(RefusalCategory::Visibility)
}

fn rate_limited() -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::TOO_MANY_REQUESTS,
        codes::RATE_LIMITED,
        "issue self-reporting rate limit exceeded",
        format!(
            "at most {DEFAULT_RATE_LIMIT_MAX_REPORTS} new issue reports per principal every {DEFAULT_RATE_LIMIT_WINDOW_SECS} seconds"
        ),
    )
    .with_category(RefusalCategory::Limit);
    refusal.retryable = true;
    refusal
}

const fn valid_identifier_byte(byte: u8, allow_at: bool) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(byte, b'.' | b'_' | b'-' | b':' | b'/')
        || (allow_at && byte == b'@')
}

fn validate_identifier(
    value: &str,
    field: &str,
    max_bytes: usize,
    allow_at: bool,
) -> Result<(), Refusal> {
    if value.is_empty()
        || value.len() > max_bytes
        || !value
            .bytes()
            .all(|byte| valid_identifier_byte(byte, allow_at))
    {
        return Err(Refusal::invalid(format!(
            "{field} must be 1 to {max_bytes} identifier characters without whitespace or free text"
        )));
    }
    Ok(())
}

#[doc = " Parse and strictly validate a `POST /v1/issues/report` request body."]
#[doc = ""]
#[doc = " Any unknown or free-text field (`summary`, `details`, `message`, etc.) and"]
#[doc = " any untrusted metadata field (`sessionId`, `modelHash`, `refusalCode`, etc.)"]
#[doc = " is refused with `400 request.invalid`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " `request.invalid` (400) if JSON is malformed, carries unknown/free-text"]
#[doc = " fields, or fails strict identifier validation."]
pub fn decode_report_request(body: &str) -> Result<ReportIssueRequest, Refusal> {
    let request: ReportIssueRequest = serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!(
            "the body is not a valid issue report (free-text and unknown fields are rejected): {error}"
        ))
    })?;
    validate_report_request(&request)?;
    Ok(request)
}

#[doc = " Strictly validate all fields of a [`ReportIssueRequest`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " `request.invalid` (400) when any identifier is blank, overlong, or carries"]
#[doc = " whitespace/control/free-text characters."]
pub fn validate_report_request(request: &ReportIssueRequest) -> Result<(), Refusal> {
    validate_identifier(
        &request.receipt_id,
        "receiptId",
        MAX_RECEIPT_ID_BYTES,
        false,
    )?;
    if let Some(tool) = request.tool.as_deref() {
        validate_identifier(tool, "tool", MAX_TOOL_BYTES, false)?;
    }
    if let Some(artifact_id) = request.artifact_id.as_deref() {
        validate_identifier(artifact_id, "artifactId", MAX_ARTIFACT_ID_BYTES, false)?;
    }
    if let Some(caller_model) = request.caller_model.as_deref() {
        validate_identifier(caller_model, "callerModel", MAX_CALLER_MODEL_BYTES, true)?;
    }
    Ok(())
}

#[doc = " Deterministic root-cause bucket ID over"]
#[doc = " `(tenant_id, category, refusal_code, artifact_id, definitions_version)`."]
#[must_use]
pub fn compute_issue_id(
    tenant_id: &str,
    category: IssueCategory,
    refusal_code: Option<&str>,
    artifact_id: &str,
    definitions_version: u64,
) -> String {
    let key = RuntimeValue::Array(vec![
        RuntimeValue::String("norn.issue/1".to_owned()),
        RuntimeValue::String(tenant_id.to_owned()),
        RuntimeValue::String(category.as_str().to_owned()),
        refusal_code.map_or(RuntimeValue::Null, |code| {
            RuntimeValue::String(code.to_owned())
        }),
        RuntimeValue::String(artifact_id.to_owned()),
        RuntimeValue::Number(norn_ir::Decimal::from(definitions_version)),
    ]);
    let digest = key.canonical_json().map_or_else(
        |_error| {
            HashProfile::Norn1.hash_canonical_bytes(
                format!(
                    "{tenant_id}|{}|{}|{artifact_id}|{definitions_version}",
                    category.as_str(),
                    refusal_code.unwrap_or("")
                )
                .as_bytes(),
            )
        },
        |bytes| HashProfile::Norn1.hash_canonical_bytes(&bytes),
    );
    let prefix = digest.get(..24).unwrap_or(&digest);
    format!("iss_{prefix}")
}

fn compute_report_id(issue_id: &str, receipt_hash: &str) -> String {
    let digest = HashProfile::Norn1
        .hash_canonical_bytes(format!("norn.issue-report/1|{issue_id}|{receipt_hash}").as_bytes());
    let prefix = digest.get(..24).unwrap_or(&digest);
    format!("rep_{prefix}")
}

fn project_receipt_handle(receipt_hash: &str, raw_hash: bool, key: Option<&[u8]>) -> String {
    if let (false, Some(key)) = (raw_hash, key) {
        keyed_receipt_handle(key, receipt_hash)
    } else {
        receipt_hash.to_owned()
    }
}

fn allows_raw_receipt_handle(receipt: &Receipt) -> bool {
    receipt.body.written.is_empty()
        && receipt.body.linked.is_empty()
        && receipt
            .body
            .idempotency_key
            .as_deref()
            .is_some_and(|idem| idem.starts_with("guard:") || idem.starts_with("reveal:"))
}

fn receipt_matches_handle(
    receipt: &Receipt,
    receipt_id: &str,
    raw_hash: bool,
    key: Option<&[u8]>,
) -> bool {
    let candidate = receipt_id.strip_prefix("sha256:").unwrap_or(receipt_id);
    if (raw_hash || allows_raw_receipt_handle(receipt))
        && (receipt.hash == receipt_id || receipt.hash == candidate)
    {
        return true;
    }
    if let Some(key) = key {
        let keyed = keyed_receipt_handle(key, &receipt.hash);
        if keyed == receipt_id || keyed == candidate {
            return true;
        }
    }
    false
}

fn non_empty_str<'a>(value: &'a RuntimeValue, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(RuntimeValue::as_str)
        .filter(|text| !text.trim().is_empty())
}

fn non_empty_map_str<'a>(values: &'a BTreeMap<String, RuntimeValue>, key: &str) -> Option<&'a str> {
    values
        .get(key)
        .and_then(RuntimeValue::as_str)
        .filter(|text| !text.trim().is_empty())
}

struct LedgerReceiptMeta {
    actor: Option<String>,
    session_id: Option<String>,
    artifact_id: Option<String>,
    tool: Option<String>,
    refusal_code: Option<String>,
    is_issue_report: bool,
}

fn inspect_receipt_events<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    receipt: &Receipt,
) -> Result<LedgerReceiptMeta, Refusal> {
    let mut meta = LedgerReceiptMeta {
        actor: None,
        session_id: None,
        artifact_id: None,
        tool: None,
        refusal_code: None,
        is_issue_report: false,
    };
    if receipt.body.event_count == 0 {
        return Ok(meta);
    }
    let count = usize::try_from(receipt.body.event_count)
        .unwrap_or(RECEIPT_PAGE_LIMIT)
        .min(RECEIPT_PAGE_LIMIT);
    let entries = reader
        .ledger_page(receipt.body.first_event_seq.saturating_sub(1), count)
        .map_err(Refusal::host)?;
    for entry in entries {
        if entry.commit_seq != receipt.body.commit_seq {
            continue;
        }
        let event = &entry.event;
        if event.get("type").and_then(RuntimeValue::as_str) == Some(ISSUE_EVENT_TYPE) {
            meta.is_issue_report = true;
        }
        if meta.actor.is_none() {
            meta.actor = non_empty_str(event, "actor")
                .or_else(|| non_empty_str(event, "principal"))
                .or_else(|| non_empty_str(event, "decidedBy"))
                .map(str::to_owned);
        }
        if meta.session_id.is_none() {
            meta.session_id = non_empty_str(event, "sessionId")
                .or_else(|| non_empty_str(event, "sessionDigest"))
                .or_else(|| non_empty_str(event, "traceId"))
                .or_else(|| non_empty_str(event, "runId"))
                .map(str::to_owned);
        }
        if meta.artifact_id.is_none() {
            meta.artifact_id = non_empty_str(event, "artifactId")
                .or_else(|| non_empty_str(event, "actionArtifactId"))
                .or_else(|| non_empty_str(event, "actionId"))
                .map(str::to_owned);
        }
        if meta.tool.is_none() {
            meta.tool = non_empty_str(event, "tool")
                .or_else(|| non_empty_str(event, "actionId"))
                .map(str::to_owned);
        }
        if meta.refusal_code.is_none() {
            meta.refusal_code = event
                .get("refused")
                .and_then(|refused| non_empty_str(refused, "code"))
                .or_else(|| non_empty_str(event, "refusalCode"))
                .or_else(|| {
                    (non_empty_str(event, "op") == Some("data_quality_finding"))
                        .then(|| non_empty_str(event, "code"))
                        .flatten()
                })
                .map(str::to_owned);
        }
    }
    Ok(meta)
}

fn resolve_model_and_version<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    receipt_definitions_version: u64,
) -> Result<(u64, String), Refusal> {
    if receipt_definitions_version > 0 {
        let model_hash = reader
            .installed_definitions(Some(receipt_definitions_version))
            .map_err(Refusal::host)?
            .map_or_else(
                || reader.model().model_hash().to_owned(),
                |set| set.model_hash,
            );
        return Ok((receipt_definitions_version, model_hash));
    }
    match reader.installed_definitions(None).map_err(Refusal::host)? {
        Some(active) => Ok((active.version, active.model_hash)),
        None => Ok((0, reader.model().model_hash().to_owned())),
    }
}

fn is_self_report_receipt<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    receipt: &Receipt,
) -> Result<bool, Refusal> {
    if !receipt.body.written.is_empty() || receipt.body.event_count == 0 {
        return Ok(false);
    }
    let Some(entry) = reader
        .ledger_page(receipt.body.first_event_seq.saturating_sub(1), 1)
        .map_err(Refusal::host)?
        .into_iter()
        .next()
    else {
        return Ok(false);
    };
    Ok(entry.commit_seq == receipt.body.commit_seq
        && entry.event.get("type").and_then(RuntimeValue::as_str) == Some(ISSUE_EVENT_TYPE))
}

fn find_matching_receipt<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
    receipt_id: &str,
    raw_hash: bool,
    key: Option<&[u8]>,
) -> Result<Option<Receipt>, Refusal> {
    let mut after = 0_u64;
    loop {
        let page = reader
            .receipts_after(after, RECEIPT_PAGE_LIMIT)
            .map_err(Refusal::host)?;
        let count = page.len();
        for receipt in page {
            after = receipt.body.commit_seq;
            if receipt.body.world != MAIN_WORLD {
                continue;
            }
            if !host.is_scenario() && receipt.body.fork_pin.is_some() {
                continue;
            }
            if receipt.body.written.is_empty()
                && receipt
                    .body
                    .idempotency_key
                    .as_deref()
                    .is_some_and(|idem| idem.starts_with(REPORT_KEY_PREFIX))
                && is_self_report_receipt(reader, &receipt)?
            {
                continue;
            }
            if receipt_matches_handle(&receipt, receipt_id, raw_hash, key) {
                return Ok(Some(receipt));
            }
        }
        if count < RECEIPT_PAGE_LIMIT {
            return Ok(None);
        }
    }
}

fn resolve_bound_receipt<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
    actor: &str,
    receipt_id: &str,
    raw_hash: bool,
    key: Option<&[u8]>,
) -> Result<BoundReceiptContext, Refusal> {
    let receipt = find_matching_receipt(host, reader, receipt_id, raw_hash, key)?
        .ok_or_else(receipt_not_accessible)?;
    let mut event_meta = inspect_receipt_events(reader, &receipt)?;
    if event_meta.is_issue_report {
        return Err(receipt_not_accessible());
    }
    let mut receipt_actor = event_meta.actor.take();
    let mut session_id = event_meta.session_id.take();
    let mut artifact_id = event_meta.artifact_id.take();
    let mut tool = event_meta.tool.take();

    if let Some(call) = receipt
        .body
        .written
        .iter()
        .find(|row| row.object_type == ACTION_CALL_TYPE)
        && let Some(record) = reader
            .object_at_version(MAIN_WORLD, &call.object_type, &call.key, call.version)
            .map_err(Refusal::host)?
    {
        if let Some(call_actor) = non_empty_map_str(&record.values, "actor") {
            receipt_actor = Some(call_actor.to_owned());
        }
        if let Some(action_id) = non_empty_map_str(&record.values, "actionId") {
            tool = Some(action_id.to_owned());
            if artifact_id.is_none() {
                artifact_id = Some(action_id.to_owned());
            }
        }
        if let Some(action_artifact_id) = non_empty_map_str(&record.values, "actionArtifactId") {
            artifact_id = Some(action_artifact_id.to_owned());
        }
        if let Some(trace) = record.values.get("trace")
            && let Some(trace_session) =
                non_empty_str(trace, "sessionDigest").or_else(|| non_empty_str(trace, "traceId"))
        {
            session_id = Some(trace_session.to_owned());
        }
        if session_id.is_none()
            && let Some(turn) = non_empty_map_str(&record.values, "turn")
        {
            session_id = Some(turn.to_owned());
        }
    }

    if receipt_actor.as_deref() != Some(actor) {
        return Err(receipt_not_accessible());
    }

    let (definitions_version, model_hash) =
        resolve_model_and_version(reader, receipt.body.definitions_version)?;
    let session_id = session_id.unwrap_or_else(|| {
        let short_hash = receipt.hash.get(..16).unwrap_or(&receipt.hash);
        format!("receipt:{}:{short_hash}", receipt.body.commit_seq)
    });
    Ok(BoundReceiptContext {
        receipt_hash: receipt.hash,
        commit_seq: receipt.body.commit_seq,
        definitions_version,
        model_hash,
        session_id,
        artifact_id,
        tool,
        refusal_code: event_meta.refusal_code,
    })
}

fn load_stored_reports<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &HostReader<'_, E>,
) -> Result<Vec<StoredIssueReport>, Refusal> {
    let mut reports = Vec::new();
    let mut after = 0_u64;
    loop {
        let page = reader
            .receipts_after(after, RECEIPT_PAGE_LIMIT)
            .map_err(Refusal::host)?;
        let count = page.len();
        for receipt in page {
            after = receipt.body.commit_seq;
            if receipt.body.world != MAIN_WORLD
                || !receipt.body.written.is_empty()
                || (!host.is_scenario() && receipt.body.fork_pin.is_some())
            {
                continue;
            }
            let Some(idem) = receipt.body.idempotency_key.as_deref() else {
                continue;
            };
            if !idem.starts_with(REPORT_KEY_PREFIX) || receipt.body.event_count == 0 {
                continue;
            }
            let Some(entry) = reader
                .ledger_page(receipt.body.first_event_seq.saturating_sub(1), 1)
                .map_err(Refusal::host)?
                .into_iter()
                .next()
            else {
                continue;
            };
            if entry.commit_seq != receipt.body.commit_seq {
                continue;
            }
            if entry.event.get("type").and_then(RuntimeValue::as_str) != Some(ISSUE_EVENT_TYPE) {
                continue;
            }
            let report: StoredIssueReport =
                norn_ir::runtime::decode(&entry.event).map_err(Refusal::host)?;
            reports.push(report);
        }
        if count < RECEIPT_PAGE_LIMIT {
            break;
        }
    }
    Ok(reports)
}

fn can_read_all_reports<E: SqlEngine>(host: &DevHost<E>, actor: &str) -> bool {
    host.authorizer
        .authorize(&AccessRequest {
            scope: host.scope(),
            actor: Some(actor),
            operation: Operation::WriteDefinitions,
        })
        .is_ok()
}

fn bucket_counts(
    reports: &[StoredIssueReport],
    tenant_id: &str,
    issue_id: &str,
    actor: &str,
    can_read_all: bool,
) -> (u64, u64) {
    let mut sessions = BTreeSet::new();
    let mut count = 0_u64;
    for report in reports {
        if report.tenant_id == tenant_id
            && report.issue_id == issue_id
            && (can_read_all || report.principal == actor)
        {
            sessions.insert(report.session_id.as_str());
            count = count.saturating_add(1);
        }
    }
    (u64::try_from(sessions.len()).unwrap_or(u64::MAX), count)
}

fn response_from_stored(
    report: &StoredIssueReport,
    deduplicated: bool,
    affected_sessions: u64,
    report_count: u64,
    raw_hash: bool,
    key: Option<&[u8]>,
) -> ReportIssueResponse {
    ReportIssueResponse {
        report_id: report.report_id.clone(),
        issue_id: report.issue_id.clone(),
        deduplicated,
        tenant_id: report.tenant_id.clone(),
        category: report.category,
        receipt_id: project_receipt_handle(&report.receipt_hash, raw_hash, key),
        receipt_commit_seq: report.receipt_commit_seq,
        session_id: report.session_id.clone(),
        principal: report.principal.clone(),
        artifact_id: report.artifact_id.clone(),
        tool: report.tool.clone(),
        definitions_version: report.definitions_version,
        model_hash: report.model_hash.clone(),
        caller_model: report.caller_model.clone(),
        refusal_code: report.refusal_code.clone(),
        affected_sessions,
        report_count,
        reported_at_ms: report.reported_at_ms,
    }
}

fn check_rate_limit(
    existing: &[StoredIssueReport],
    actor: &str,
    now_ms: u64,
) -> Result<(), Refusal> {
    let window_start = now_ms.saturating_sub(DEFAULT_RATE_LIMIT_WINDOW_MS);
    let recent_by_actor = existing
        .iter()
        .filter(|prior| prior.principal == actor && prior.reported_at_ms >= window_start)
        .count();
    if recent_by_actor >= DEFAULT_RATE_LIMIT_MAX_REPORTS {
        return Err(rate_limited());
    }
    Ok(())
}

fn commit_issue_report<E: SqlEngine>(
    cell: &mut crate::host::ActionCell<E>,
    stored: &StoredIssueReport,
    now_ms: u64,
) -> Result<bool, Refusal> {
    let idem_key = format!(
        "{REPORT_KEY_PREFIX}{}:{}",
        stored.issue_id, stored.receipt_hash
    );
    let encoded = norn_ir::runtime::encode(stored).map_err(Refusal::host)?;
    let floor = cell.now().as_millis();
    if now_ms > floor {
        cell.advance_to(LogicalTime::from_millis(now_ms));
    }
    let outcome = cell
        .record_privacy_event(&idem_key, encoded)
        .map_err(Refusal::host)?;
    Ok(matches!(outcome, norn_cell::CommitOutcome::Replayed(_)))
}

fn build_stored_report(
    tenant_id: String,
    actor: &str,
    request: &ReportIssueRequest,
    bound: BoundReceiptContext,
    reported_at_ms: u64,
) -> StoredIssueReport {
    let artifact_id = bound
        .artifact_id
        .or_else(|| request.artifact_id.clone())
        .or_else(|| request.tool.clone())
        .unwrap_or_else(|| "unknown".to_owned());
    let tool = bound
        .tool
        .or_else(|| request.tool.clone())
        .unwrap_or_else(|| artifact_id.clone());
    let issue_id = compute_issue_id(
        &tenant_id,
        request.category,
        bound.refusal_code.as_deref(),
        &artifact_id,
        bound.definitions_version,
    );
    let report_id = compute_report_id(&issue_id, &bound.receipt_hash);
    StoredIssueReport {
        event_type: ISSUE_EVENT_TYPE.to_owned(),
        report_id,
        issue_id,
        tenant_id,
        principal: actor.to_owned(),
        category: request.category,
        receipt_hash: bound.receipt_hash,
        receipt_commit_seq: bound.commit_seq,
        session_id: bound.session_id,
        artifact_id,
        tool,
        definitions_version: bound.definitions_version,
        model_hash: bound.model_hash,
        caller_model: request.caller_model.clone(),
        refusal_code: bound.refusal_code,
        reported_at_ms,
    }
}

#[doc = " `POST /v1/issues/report`: bind a strictly structured agent self-report to an"]
#[doc = " authenticated persisted receipt in this tenant cell, deduplicating repeated"]
#[doc = " reports on the same receipt or trajectory/session and bucketing"]
#[doc = " deterministically by root cause."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " - `403 authz.denied` for missing/unverified caller or foreign scope."]
#[doc = " - `400 request.invalid` for malformed identifiers."]
#[doc = " - `404 issue.receipt_unknown` when `receiptId` does not resolve to a"]
#[doc = "   persisted receipt owned by `actor` in this cell."]
#[doc = " - `429 issue.rate_limited` when `actor` exceeds the per-window report cap."]
#[doc = " - `500 host.error` on storage failure or an invalid disclosure handle key."]
pub fn report_issue<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &ReportIssueRequest,
    disclosure: Option<&dyn IssueDisclosure>,
    now_ms: u64,
) -> Result<ReportIssueResponse, Refusal> {
    let _epoch = crate::routes::admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        actor,
    )?;
    let actor = actor.ok_or_else(read_denied)?;
    validate_report_request(request)?;

    let can_read_all = can_read_all_reports(host, actor);
    let mut cell = host.cell()?;
    let key = disclosure.map(validate_handle_key).transpose()?;
    let raw_hash =
        disclosure.is_none_or(|runtime| world_values(host, runtime, cell.owner(), actor));
    let tenant_id = host.scope().key();
    let effective_now_ms = now_ms.max(cell.now().as_millis());

    let (bound, mut existing) = {
        let reader = cell.owner().read();
        let bound =
            resolve_bound_receipt(host, &reader, actor, &request.receipt_id, raw_hash, key)?;
        let existing = load_stored_reports(host, &reader)?;
        (bound, existing)
    };

    let stored = build_stored_report(tenant_id, actor, request, bound, effective_now_ms);
    if let Some(duplicate) = existing.iter().find(|prior| {
        prior.tenant_id == stored.tenant_id
            && prior.principal == actor
            && prior.issue_id == stored.issue_id
            && (prior.receipt_hash == stored.receipt_hash || prior.session_id == stored.session_id)
    }) {
        let (affected_sessions, report_count) = bucket_counts(
            &existing,
            &stored.tenant_id,
            &stored.issue_id,
            actor,
            can_read_all,
        );
        return Ok(response_from_stored(
            duplicate,
            true,
            affected_sessions,
            report_count,
            raw_hash,
            key,
        ));
    }

    check_rate_limit(&existing, actor, effective_now_ms)?;

    let deduplicated = commit_issue_report(&mut cell, &stored, effective_now_ms)?;
    if !deduplicated {
        existing.push(stored.clone());
    }
    let (affected_sessions, report_count) = bucket_counts(
        &existing,
        &stored.tenant_id,
        &stored.issue_id,
        actor,
        can_read_all,
    );
    Ok(response_from_stored(
        &stored,
        deduplicated,
        affected_sessions,
        report_count,
        raw_hash,
        key,
    ))
}

struct BucketAcc {
    issue_id: String,
    tenant_id: String,
    category: IssueCategory,
    artifact_id: String,
    tool: String,
    definitions_version: u64,
    refusal_code: Option<String>,
    model_hashes: BTreeSet<String>,
    caller_models: BTreeSet<String>,
    sessions: BTreeSet<String>,
    principals: BTreeSet<String>,
    first_seen_ms: u64,
    last_seen_ms: u64,
    reports: Vec<BoundIssueReport>,
}

fn cluster_and_rank(
    reports: Vec<StoredIssueReport>,
    raw_hash: bool,
    key: Option<&[u8]>,
) -> Vec<IssueBucket> {
    let mut buckets: BTreeMap<String, BucketAcc> = BTreeMap::new();
    for report in reports {
        let issue_id = report.issue_id;
        let entry = buckets
            .entry(issue_id.clone())
            .or_insert_with(|| BucketAcc {
                issue_id,
                tenant_id: report.tenant_id,
                category: report.category,
                artifact_id: report.artifact_id,
                tool: report.tool.clone(),
                definitions_version: report.definitions_version,
                refusal_code: report.refusal_code,
                model_hashes: BTreeSet::new(),
                caller_models: BTreeSet::new(),
                sessions: BTreeSet::new(),
                principals: BTreeSet::new(),
                first_seen_ms: report.reported_at_ms,
                last_seen_ms: report.reported_at_ms,
                reports: Vec::new(),
            });
        entry.model_hashes.insert(report.model_hash.clone());
        if let Some(caller_model) = report.caller_model.as_ref() {
            entry.caller_models.insert(caller_model.clone());
        }
        entry.sessions.insert(report.session_id.clone());
        entry.principals.insert(report.principal.clone());
        entry.first_seen_ms = entry.first_seen_ms.min(report.reported_at_ms);
        entry.last_seen_ms = entry.last_seen_ms.max(report.reported_at_ms);
        entry.reports.push(BoundIssueReport {
            report_id: report.report_id,
            receipt_id: project_receipt_handle(&report.receipt_hash, raw_hash, key),
            receipt_commit_seq: report.receipt_commit_seq,
            session_id: report.session_id,
            principal: report.principal,
            tool: report.tool,
            model_hash: report.model_hash,
            caller_model: report.caller_model,
            reported_at_ms: report.reported_at_ms,
        });
    }

    let mut ranked: Vec<IssueBucket> = buckets
        .into_values()
        .map(|mut acc| {
            acc.reports.sort_by(|left, right| {
                left.reported_at_ms
                    .cmp(&right.reported_at_ms)
                    .then_with(|| left.receipt_commit_seq.cmp(&right.receipt_commit_seq))
                    .then_with(|| left.report_id.cmp(&right.report_id))
            });
            let report_count = u64::try_from(acc.reports.len()).unwrap_or(u64::MAX);
            acc.reports.truncate(MAX_REPORTS_PER_ISSUE);
            IssueBucket {
                issue_id: acc.issue_id,
                tenant_id: acc.tenant_id,
                category: acc.category,
                artifact_id: acc.artifact_id,
                tool: acc.tool,
                definitions_version: acc.definitions_version,
                refusal_code: acc.refusal_code,
                model_hashes: acc.model_hashes.into_iter().collect(),
                caller_models: acc.caller_models.into_iter().collect(),
                affected_sessions: u64::try_from(acc.sessions.len()).unwrap_or(u64::MAX),
                affected_principals: u64::try_from(acc.principals.len()).unwrap_or(u64::MAX),
                report_count,
                first_seen_ms: acc.first_seen_ms,
                last_seen_ms: acc.last_seen_ms,
                reports: acc.reports,
            }
        })
        .collect();

    ranked.sort_by(|left, right| {
        right
            .affected_sessions
            .cmp(&left.affected_sessions)
            .then_with(|| right.affected_principals.cmp(&left.affected_principals))
            .then_with(|| right.last_seen_ms.cmp(&left.last_seen_ms))
            .then_with(|| left.issue_id.cmp(&right.issue_id))
    });
    ranked
}

struct VisibleReports {
    reports: Vec<StoredIssueReport>,
    raw_hash: bool,
    key: Option<Vec<u8>>,
}

fn visible_reports<E: SqlEngine>(
    host: &DevHost<E>,
    actor: &str,
    disclosure: Option<&dyn IssueDisclosure>,
) -> Result<VisibleReports, Refusal> {
    let can_read_all = can_read_all_reports(host, actor);
    let tenant_id = host.scope().key();
    let cell = host.cell()?;
    let key = disclosure
        .map(validate_handle_key)
        .transpose()?
        .map(<[u8]>::to_vec);
    let raw_hash =
        disclosure.is_none_or(|runtime| world_values(host, runtime, cell.owner(), actor));
    let reader = cell.owner().read();
    let reports = load_stored_reports(host, &reader)?
        .into_iter()
        .filter(|report| {
            report.tenant_id == tenant_id && (can_read_all || report.principal == actor)
        })
        .collect();
    Ok(VisibleReports {
        reports,
        raw_hash,
        key,
    })
}

#[doc = " `GET /v1/issues`: list deterministically clustered and ranked Issues for"]
#[doc = " this tenant cell, respecting caller authz and tenant/env isolation."]
#[doc = ""]
#[doc = " Operators holding [`Operation::WriteDefinitions`] see all tenant reports;"]
#[doc = " other verified members see only reports they filed themselves."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " - `403 authz.denied` for missing/unverified caller or foreign scope."]
#[doc = " - `400 request.invalid` when `limit` is outside `1..=200`."]
#[doc = " - `500 host.error` on storage failure or an invalid disclosure handle key."]
pub fn list_issues<E: SqlEngine>(
    host: &DevHost<E>,
    query: &ListIssuesQuery,
    actor: Option<&str>,
    disclosure: Option<&dyn IssueDisclosure>,
) -> Result<NornIssuesResponse, Refusal> {
    let _epoch = crate::routes::admit_definition_read(
        host,
        query.org_id.as_deref(),
        query.environment_id.as_deref(),
        actor,
    )?;
    let actor = actor.ok_or_else(read_denied)?;
    let limit = query.limit.unwrap_or(DEFAULT_LIST_LIMIT);
    if !(1..=MAX_LIST_LIMIT).contains(&limit) {
        return Err(Refusal::invalid(format!(
            "limit must be between 1 and {MAX_LIST_LIMIT}"
        )));
    }
    let VisibleReports {
        reports,
        raw_hash,
        key,
    } = visible_reports(host, actor, disclosure)?;
    let filtered = reports
        .into_iter()
        .filter(|report| {
            query
                .category
                .is_none_or(|category| report.category == category)
                && query
                    .artifact_id
                    .as_deref()
                    .is_none_or(|artifact| report.artifact_id == artifact)
                && query.tool.as_deref().is_none_or(|tool| report.tool == tool)
                && query
                    .refusal_code
                    .as_deref()
                    .is_none_or(|code| report.refusal_code.as_deref() == Some(code))
                && query
                    .definitions_version
                    .is_none_or(|version| report.definitions_version == version)
        })
        .collect();
    let mut ranked = cluster_and_rank(filtered, raw_hash, key.as_deref());
    let total_issues = u64::try_from(ranked.len()).unwrap_or(u64::MAX);
    ranked.truncate(limit);
    Ok(NornIssuesResponse {
        tenant_id: host.scope().key(),
        total_issues,
        issues: ranked,
    })
}

#[doc = " `GET /v1/issues/{id}`: fetch one ranked Issue bucket and its underlying"]
#[doc = " bound reports, respecting caller authz and tenant/env isolation."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " - `403 authz.denied` for missing/unverified caller or foreign scope."]
#[doc = " - `404 issue.not_found` when the Issue does not exist or has no reports"]
#[doc = "   visible to `actor`."]
#[doc = " - `500 host.error` on storage failure or an invalid disclosure handle key."]
pub fn get_issue<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    issue_id: &str,
    disclosure: Option<&dyn IssueDisclosure>,
) -> Result<IssueBucket, Refusal> {
    let _epoch = crate::routes::admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        actor,
    )?;
    let actor = actor.ok_or_else(read_denied)?;
    let VisibleReports {
        reports,
        raw_hash,
        key,
    } = visible_reports(host, actor, disclosure)?;
    let matching: Vec<StoredIssueReport> = reports
        .into_iter()
        .filter(|report| report.issue_id == issue_id)
        .collect();
    cluster_and_rank(matching, raw_hash, key.as_deref())
        .into_iter()
        .next()
        .ok_or_else(issue_not_found)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "unit tests for agent self-reporting"
)]
mod tests {
    use super::*;
    use crate::authz::Authorizer;
    use crate::declared_reads::{READ_ACTION, read_capability_name};
    use norn_cell::Model;
    use norn_cell::engine::NativeEngine;
    use norn_kernel::authz::{
        ActorKind, Binding, ResourceInput, UnboundProfile, VerifiedPrincipal,
    };
    use norn_kernel::{CellCommit, CellHost as _, FactKey, FactMutation, FactVersion, FactWrite};
    use serde_json::json;

    const TEST_HANDLE_KEY: [u8; 32] = [7_u8; 32];

    struct TestPolicy;
    impl Authorizer for TestPolicy {
        fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
            let allowed = matches!(
                (&request.operation, request.actor),
                (
                    Operation::ReadDefinitions | Operation::CallAction(_),
                    Some("alice" | "bob" | "admin")
                ) | (Operation::WriteDefinitions, Some("admin"))
            );
            if allowed { Ok(()) } else { Err(read_denied()) }
        }
        fn read(&self, _request: &ReadRequest<'_>) -> Result<(), Refusal> {
            Ok(())
        }
        fn read_unconditional(&self, request: &ReadRequest<'_>) -> bool {
            request.access.principal().subject_id == "admin"
        }
    }

    struct TestDisclosure;
    impl IssueDisclosure for TestDisclosure {
        fn handle_key(&self) -> &[u8] {
            &TEST_HANDLE_KEY
        }
        fn collection_access(
            &self,
            scope: &CellScope,
            actor: &str,
            capability: ReadCapability,
            object_type: &str,
        ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
            let principal = VerifiedPrincipal::new(
                actor.to_owned(),
                ActorKind::User,
                Some(scope.org_id.clone()),
                vec!["member".to_owned()],
                BTreeMap::new(),
            );
            let scope_key = scope.authz_key();
            let resource = ResourceInput {
                object_type: object_type.into(),
                id: object_type.into(),
                scope: scope_key.clone(),
                attributes: BTreeMap::new(),
            };
            Ok(norn_kernel::authz::AccessRequest::new(
                &principal,
                Some(scope_key),
                read_capability_name(capability),
                READ_ACTION,
                resource,
                BTreeMap::new(),
                Binding::Unbound(UnboundProfile::HostedRead),
            ))
        }
    }

    struct ShortKeyDisclosure;
    impl IssueDisclosure for ShortKeyDisclosure {
        fn handle_key(&self) -> &[u8] {
            &[1; 16]
        }
    }

    fn make_action_host() -> (DevHost<NativeEngine>, ScopeQuery) {
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "dev".to_owned(),
        };
        let store = crate::action_cell::melt_store(
            crate::action_cell::DERIVES_LOSS,
            crate::kernel_set::prepare_action_model,
        );
        let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(TestPolicy);
        let query = ScopeQuery {
            org_id: Some(scope.org_id),
            environment_id: Some(scope.environment_id),
        };
        (host, query)
    }

    fn commit_action_call(
        host: &DevHost<NativeEngine>,
        actor: &str,
        action_id: &str,
        turn_key: &str,
        input: BTreeMap<String, RuntimeValue>,
        now_ms: u64,
    ) -> Receipt {
        let mut values = BTreeMap::new();
        values.insert(
            "actionId".to_owned(),
            RuntimeValue::String(action_id.to_owned()),
        );
        values.insert(
            "actionArtifactId".to_owned(),
            RuntimeValue::String(action_id.to_owned()),
        );
        values.insert("actor".to_owned(), RuntimeValue::String(actor.to_owned()));
        values.insert("turn".to_owned(), RuntimeValue::String(turn_key.to_owned()));
        values.insert("input".to_owned(), RuntimeValue::Object(input));
        let mut cell = host.cell().unwrap();
        cell.advance_to(LogicalTime::from_millis(now_ms));
        let committed = cell
            .commit(CellCommit {
                writes: vec![FactWrite {
                    key: FactKey::new(ACTION_CALL_TYPE, format!("{action_id}/{turn_key}")),
                    expected: FactVersion::ABSENT,
                    mutation: FactMutation::Put { values },
                }],
                ..CellCommit::empty()
            })
            .unwrap();
        cell.owner()
            .read()
            .receipt_at(committed.seq.0)
            .unwrap()
            .unwrap()
    }

    fn submit(
        host: &DevHost<NativeEngine>,
        scope: &ScopeQuery,
        actor: &str,
        category: IssueCategory,
        receipt_id: String,
        caller_model: Option<&str>,
        now_ms: u64,
    ) -> Result<ReportIssueResponse, Refusal> {
        report_issue(
            host,
            scope,
            Some(actor),
            &ReportIssueRequest {
                category,
                receipt_id,
                tool: None,
                artifact_id: None,
                caller_model: caller_model.map(str::to_owned),
            },
            None,
            now_ms,
        )
    }

    fn make_host(org: &str, env: &str) -> (DevHost<NativeEngine>, ScopeQuery) {
        let scope = CellScope {
            org_id: org.to_owned(),
            environment_id: env.to_owned(),
        };
        let model = Model::from_definitions(&[], &[]).unwrap();
        let store = HostStore::open_in_memory(model).unwrap();
        let host = DevHost::from_store(store, scope.clone(), |cmd| cmd.payload.clone())
            .unwrap()
            .with_authorizer(TestPolicy);
        let query = ScopeQuery {
            org_id: Some(scope.org_id),
            environment_id: Some(scope.environment_id),
        };
        (host, query)
    }

    fn record_mock_receipt(
        host: &DevHost<NativeEngine>,
        key: &str,
        actor: &str,
        session_id: &str,
        artifact_id: &str,
        refusal_code: Option<&str>,
    ) -> String {
        let mut payload = json!({
            "type": "test.tool.receipt",
            "actor": actor,
            "sessionId": session_id,
            "artifactId": artifact_id,
            "tool": artifact_id,
        });
        if let Some(code) = refusal_code {
            payload["refusalCode"] = json!(code);
        }
        let encoded = RuntimeValue::from_json(payload).unwrap();
        let mut cell = host.cell().unwrap();
        let outcome = cell.record_privacy_event(key, encoded).unwrap();
        outcome.receipt().hash.clone()
    }

    fn base_list_query(scope: &ScopeQuery) -> ListIssuesQuery {
        ListIssuesQuery {
            org_id: scope.org_id.clone(),
            environment_id: scope.environment_id.clone(),
            ..ListIssuesQuery::default()
        }
    }

    fn bare_request(receipt_id: String) -> ReportIssueRequest {
        ReportIssueRequest {
            category: IssueCategory::ToolGarbage,
            receipt_id,
            tool: None,
            artifact_id: None,
            caller_model: None,
        }
    }

    #[test]
    fn rejects_free_text_and_untrusted_metadata_fields() {
        for bad_body in [
            r#"{"category":"tool_garbage","receiptId":"abc","details":"secret SSN 123-45-6789"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","summary":"tool broke"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","message":"free text"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","sessionId":"forged-session"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","modelHash":"forged-hash"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","definitionsVersion":99}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","refusalCode":"authz.denied"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","tool":"contains spaces prose"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","artifactId":"bad\nnewline"}"#,
            r#"{"category":"tool_garbage","receiptId":"abc","callerModel":"llm with spaces"}"#,
        ] {
            let err = decode_report_request(bad_body).unwrap_err();
            assert_eq!(err.status, 400, "body={bad_body}");
            assert_eq!(err.code, "request.invalid", "body={bad_body}");
        }
    }

    #[test]
    fn binds_receipt_server_side_and_keeps_model_hash_separate_from_caller_model() {
        let (host, scope) = make_host("org_alpha", "prod");
        let receipt_hash = record_mock_receipt(
            &host,
            "r-1",
            "alice",
            "sess-1",
            "orders.approve",
            Some("core.laws.violated"),
        );
        let req = ReportIssueRequest {
            category: IssueCategory::UnexpectedRefusal,
            receipt_id: receipt_hash,
            tool: Some("forged_tool".to_owned()),
            artifact_id: Some("forged.artifact".to_owned()),
            caller_model: Some("external-llm-v1".to_owned()),
        };
        let resp = report_issue(&host, &scope, Some("alice"), &req, None, 1_000).unwrap();
        assert!(!resp.deduplicated);
        assert_eq!(resp.tenant_id, "org_alpha/prod");
        assert_eq!(resp.principal, "alice");
        assert_eq!(resp.session_id, "sess-1");
        assert_eq!(resp.artifact_id, "orders.approve");
        assert_eq!(resp.tool, "orders.approve");
        assert_eq!(resp.refusal_code.as_deref(), Some("core.laws.violated"));
        assert_eq!(resp.caller_model.as_deref(), Some("external-llm-v1"));
        assert_ne!(resp.model_hash, "");
        assert_ne!(resp.model_hash, "external-llm-v1");
        assert_eq!(resp.affected_sessions, 1);
        assert_eq!(resp.report_count, 1);
    }

    #[test]
    fn fails_closed_on_unknown_cross_principal_and_cross_tenant_receipts() {
        let (host_a, scope_a) = make_host("org_alpha", "prod");
        let (host_b, scope_b) = make_host("org_beta", "prod");
        let alice_receipt = record_mock_receipt(&host_a, "r-a", "alice", "s-1", "inv.read", None);
        let beta_receipt = record_mock_receipt(&host_b, "r-b", "alice", "s-2", "inv.read", None);

        let err = submit(
            &host_a,
            &scope_a,
            "alice",
            IssueCategory::ToolGarbage,
            "0".repeat(64),
            None,
            1_000,
        )
        .unwrap_err();
        assert_eq!(err.status, 404);
        assert_eq!(err.code, codes::RECEIPT_UNKNOWN);
        assert_eq!(err.category, RefusalCategory::Visibility);

        let cross_principal = submit(
            &host_a,
            &scope_a,
            "bob",
            IssueCategory::ToolGarbage,
            alice_receipt.clone(),
            None,
            1_000,
        )
        .unwrap_err();
        assert_eq!(cross_principal, err);

        let cross_tenant = submit(
            &host_a,
            &scope_a,
            "alice",
            IssueCategory::ToolGarbage,
            beta_receipt,
            None,
            1_000,
        )
        .unwrap_err();
        assert_eq!(cross_tenant, err);

        let wrong_scope = submit(
            &host_a,
            &scope_b,
            "alice",
            IssueCategory::ToolGarbage,
            alice_receipt,
            None,
            1_000,
        )
        .unwrap_err();
        assert_eq!(wrong_scope.status, 403);
    }

    fn assert_ranked_and_isolated(host: &DevHost<NativeEngine>, scope: &ScopeQuery) {
        let query = base_list_query(scope);
        let listed = list_issues(host, &query, Some("admin"), None).unwrap();
        assert_eq!(listed.total_issues, 2);
        assert_eq!(listed.issues[0].artifact_id, "tool.beta");
        assert_eq!(listed.issues[0].affected_sessions, 2);
        assert_eq!(listed.issues[0].affected_principals, 2);
        assert_eq!(listed.issues[0].report_count, 2);
        assert_eq!(listed.issues[0].caller_models, vec!["caller-a", "caller-b"]);
        assert_eq!(listed.issues[1].artifact_id, "tool.alpha");
        assert_eq!(listed.issues[1].affected_sessions, 1);

        let bob_view = list_issues(host, &query, Some("bob"), None).unwrap();
        assert_eq!(bob_view.total_issues, 1);
        assert_eq!(bob_view.issues[0].artifact_id, "tool.beta");
        assert_eq!(bob_view.issues[0].reports.len(), 1);
        assert_eq!(bob_view.issues[0].reports[0].principal, "bob");

        let alpha_id = &listed.issues[1].issue_id;
        assert!(get_issue(host, scope, Some("admin"), alpha_id, None).is_ok());
        assert_eq!(
            get_issue(host, scope, Some("bob"), alpha_id, None)
                .unwrap_err()
                .code,
            codes::ISSUE_NOT_FOUND
        );
    }

    #[test]
    fn deduplicates_retries_and_ranks_by_distinct_affected_sessions() {
        let (host, scope) = make_host("org_alpha", "prod");
        let a1 = record_mock_receipt(&host, "a1", "alice", "sess-a1", "tool.alpha", None);
        let a2 = record_mock_receipt(&host, "a2", "alice", "sess-a1", "tool.alpha", None);
        let a3 = record_mock_receipt(&host, "a3", "alice", "sess-a1", "tool.alpha", None);
        let b1 = record_mock_receipt(
            &host,
            "b1",
            "alice",
            "sess-b1",
            "tool.beta",
            Some("authz.denied"),
        );
        let b2 = record_mock_receipt(
            &host,
            "b2",
            "bob",
            "sess-b2",
            "tool.beta",
            Some("authz.denied"),
        );

        let first = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::ToolGarbage,
            a1.clone(),
            None,
            1_000,
        )
        .unwrap();
        assert!(!first.deduplicated);
        let same = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::ToolGarbage,
            a1,
            None,
            1_100,
        )
        .unwrap();
        assert!(same.deduplicated);
        assert_eq!(same.report_id, first.report_id);

        for (receipt, ts) in [(a2, 1_200), (a3, 1_300)] {
            let dup = submit(
                &host,
                &scope,
                "alice",
                IssueCategory::ToolGarbage,
                receipt,
                None,
                ts,
            )
            .unwrap();
            assert!(dup.deduplicated);
            assert_eq!((dup.affected_sessions, dup.report_count), (1, 1));
        }

        submit(
            &host,
            &scope,
            "alice",
            IssueCategory::MissingAccess,
            b1,
            Some("caller-a"),
            2_000,
        )
        .unwrap();
        submit(
            &host,
            &scope,
            "bob",
            IssueCategory::MissingAccess,
            b2,
            Some("caller-b"),
            2_100,
        )
        .unwrap();
        assert_ranked_and_isolated(&host, &scope);
    }

    #[test]
    fn enforces_per_principal_sliding_window_rate_limit() {
        let (host, scope) = make_host("org_alpha", "prod");
        for index in 0..DEFAULT_RATE_LIMIT_MAX_REPORTS {
            let receipt = record_mock_receipt(
                &host,
                &format!("rl-{index}"),
                "alice",
                &format!("sess-{index}"),
                "tool.noisy",
                None,
            );
            submit(
                &host,
                &scope,
                "alice",
                IssueCategory::LatencyOrTimeout,
                receipt,
                None,
                100_000_u64.saturating_add(u64::try_from(index).unwrap()),
            )
            .unwrap();
        }
        let extra =
            record_mock_receipt(&host, "rl-extra", "alice", "sess-extra", "tool.noisy", None);
        let skewed = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::LatencyOrTimeout,
            extra.clone(),
            None,
            99_500,
        )
        .unwrap_err();
        assert_eq!(skewed.status, 429);
        assert_eq!(skewed.code, codes::RATE_LIMITED);

        let limited = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::LatencyOrTimeout,
            extra.clone(),
            None,
            100_500,
        )
        .unwrap_err();
        assert_eq!(limited.status, 429);
        assert_eq!(limited.code, codes::RATE_LIMITED);
        assert!(limited.retryable);

        let after_window = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::LatencyOrTimeout,
            extra,
            None,
            100_000_u64
                .saturating_add(DEFAULT_RATE_LIMIT_WINDOW_MS)
                .saturating_add(1_000),
        )
        .unwrap();
        assert!(!after_window.deduplicated);
    }

    #[test]
    fn disclosure_enforces_keyed_handles_and_projects_receipt_ids() {
        let (host, scope) = make_action_host();
        let receipt = commit_action_call(
            &host,
            "alice",
            crate::action_cell::MELT_ACTION,
            "k-disc-1",
            BTreeMap::new(),
            1_700_000_000_000,
        );
        let raw_hash = receipt.hash;
        let keyed_handle = keyed_receipt_handle(&TEST_HANDLE_KEY, &raw_hash);
        assert_ne!(raw_hash, keyed_handle);

        let raw_err = report_issue(
            &host,
            &scope,
            Some("alice"),
            &bare_request(raw_hash.clone()),
            Some(&TestDisclosure),
            1_700_000_001_000,
        )
        .unwrap_err();
        assert_eq!(raw_err.status, 404);
        assert_eq!(raw_err.code, codes::RECEIPT_UNKNOWN);

        let resp = report_issue(
            &host,
            &scope,
            Some("alice"),
            &bare_request(keyed_handle.clone()),
            Some(&TestDisclosure),
            1_700_000_001_000,
        )
        .unwrap();
        assert!(!resp.deduplicated);
        assert_eq!(resp.receipt_id, keyed_handle);
        assert_eq!(resp.tool, crate::action_cell::MELT_ACTION);

        let prefixed_retry = report_issue(
            &host,
            &scope,
            Some("alice"),
            &bare_request(format!("sha256:{keyed_handle}")),
            Some(&TestDisclosure),
            1_700_000_001_100,
        )
        .unwrap();
        assert!(prefixed_retry.deduplicated);
        assert_eq!(prefixed_retry.report_id, resp.report_id);

        let query = base_list_query(&scope);
        let alice_list = list_issues(&host, &query, Some("alice"), Some(&TestDisclosure)).unwrap();
        assert_eq!(alice_list.issues[0].reports[0].receipt_id, keyed_handle);
        let alice_detail = get_issue(
            &host,
            &scope,
            Some("alice"),
            &resp.issue_id,
            Some(&TestDisclosure),
        )
        .unwrap();
        assert_eq!(alice_detail.reports[0].receipt_id, keyed_handle);
        let admin_list = list_issues(&host, &query, Some("admin"), Some(&TestDisclosure)).unwrap();
        assert_eq!(admin_list.issues[0].reports[0].receipt_id, raw_hash);
    }

    #[test]
    fn disclosure_allows_guard_raw_hash_and_fails_closed_on_short_key() {
        let (host, scope) = make_action_host();
        let guard_raw = record_mock_receipt(
            &host,
            "guard:alice:prompt-1",
            "alice",
            "guard-sess",
            "guard.prompt",
            None,
        );
        let guard_resp = report_issue(
            &host,
            &scope,
            Some("alice"),
            &bare_request(guard_raw.clone()),
            Some(&TestDisclosure),
            1_700_000_001_200,
        )
        .unwrap();
        let expected_keyed = keyed_receipt_handle(&TEST_HANDLE_KEY, &guard_raw);
        assert_eq!(guard_resp.receipt_id, expected_keyed);

        let query = base_list_query(&scope);
        for err in [
            report_issue(
                &host,
                &scope,
                Some("alice"),
                &bare_request(expected_keyed),
                Some(&ShortKeyDisclosure),
                1_700_000_001_300,
            )
            .unwrap_err(),
            list_issues(&host, &query, Some("alice"), Some(&ShortKeyDisclosure)).unwrap_err(),
            get_issue(
                &host,
                &scope,
                Some("alice"),
                &guard_resp.issue_id,
                Some(&ShortKeyDisclosure),
            )
            .unwrap_err(),
        ] {
            assert_eq!(err.status, 500);
            assert_eq!(err.code, crate::refusal::codes::HOST_ERROR);
        }
    }

    #[test]
    fn cross_principal_same_session_id_does_not_leak_or_inflate_non_operator_counts() {
        let (host, scope) = make_host("org_alpha", "prod");
        let r_alice = record_mock_receipt(
            &host,
            "k-alice",
            "alice",
            "shared-sess",
            "tool.shared",
            None,
        );
        let r_bob = record_mock_receipt(&host, "k-bob", "bob", "shared-sess", "tool.shared", None);
        let r_bob_2 =
            record_mock_receipt(&host, "k-bob-2", "bob", "shared-sess", "tool.shared", None);
        let r_admin =
            record_mock_receipt(&host, "k-admin", "admin", "admin-sess", "tool.shared", None);

        let alice_resp = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::ToolGarbage,
            r_alice.clone(),
            Some("alice-private-model"),
            1_000,
        )
        .unwrap();
        assert!(!alice_resp.deduplicated);

        let bob_resp = submit(
            &host,
            &scope,
            "bob",
            IssueCategory::ToolGarbage,
            r_bob.clone(),
            Some("bob-model"),
            1_100,
        )
        .unwrap();
        assert!(!bob_resp.deduplicated);
        assert_eq!(bob_resp.issue_id, alice_resp.issue_id);
        assert_eq!(bob_resp.principal, "bob");
        assert_ne!(bob_resp.report_id, alice_resp.report_id);
        assert_eq!(bob_resp.receipt_id, r_bob);
        assert_ne!(bob_resp.receipt_id, r_alice);
        assert_eq!(bob_resp.caller_model.as_deref(), Some("bob-model"));
        assert_eq!(bob_resp.affected_sessions, 1);
        assert_eq!(bob_resp.report_count, 1);

        let bob_dup = submit(
            &host,
            &scope,
            "bob",
            IssueCategory::ToolGarbage,
            r_bob_2,
            Some("bob-model-2"),
            1_200,
        )
        .unwrap();
        assert!(bob_dup.deduplicated);
        assert_eq!(bob_dup.report_id, bob_resp.report_id);
        assert_eq!(bob_dup.report_count, 1);

        let admin_resp = submit(
            &host,
            &scope,
            "admin",
            IssueCategory::ToolGarbage,
            r_admin,
            None,
            1_300,
        )
        .unwrap();
        assert_eq!(admin_resp.issue_id, alice_resp.issue_id);
        assert_eq!(admin_resp.affected_sessions, 2);
        assert_eq!(admin_resp.report_count, 3);
    }

    #[test]
    fn action_commit_with_issue_report_prefix_and_exact_decimal_does_not_dos() {
        let (host, scope) = make_action_host();
        let exact = norn_ir::Decimal::parse("100000000000000000001").unwrap();
        assert!(serde_json::to_value(RuntimeValue::Number(exact)).is_err());

        let mut action_input = BTreeMap::new();
        action_input.insert("input_fine_g".to_owned(), RuntimeValue::Number(exact));
        let action_receipt = commit_action_call(
            &host,
            "alice",
            crate::action_cell::MELT_ACTION,
            "issue-report:forged-decimal",
            action_input,
            1_700_000_000_000,
        );
        let keyed_action_handle = keyed_receipt_handle(&TEST_HANDLE_KEY, &action_receipt.hash);

        let mut fields = BTreeMap::new();
        fields.insert(
            "type".to_owned(),
            RuntimeValue::String("test.other.decimal".to_owned()),
        );
        fields.insert("amount".to_owned(), RuntimeValue::Number(exact));
        host.cell()
            .unwrap()
            .record_privacy_event(
                "issue-report:non-issue-decimal",
                RuntimeValue::Object(fields),
            )
            .unwrap();

        let query = base_list_query(&scope);
        let empty = list_issues(&host, &query, Some("admin"), None).unwrap();
        assert_eq!(empty.total_issues, 0);

        let bound = report_issue(
            &host,
            &scope,
            Some("alice"),
            &ReportIssueRequest {
                category: IssueCategory::Other,
                receipt_id: keyed_action_handle,
                tool: None,
                artifact_id: None,
                caller_model: None,
            },
            Some(&TestDisclosure),
            1_700_000_002_000,
        )
        .unwrap();
        assert!(!bound.deduplicated);
        let listed = list_issues(&host, &query, Some("admin"), None).unwrap();
        assert_eq!(listed.total_issues, 1);
        assert_eq!(listed.issues[0].report_count, 1);
    }

    #[test]
    fn refuses_system_and_self_report_receipts() {
        let (host, scope) = make_host("org_alpha", "prod");
        let system_hash = {
            let mut cell = host.cell().unwrap();
            let event = RuntimeValue::from_json(json!({"type": "system.checkpoint"})).unwrap();
            cell.record_privacy_event("sys-1", event)
                .unwrap()
                .receipt()
                .hash
                .clone()
        };
        let sys_err = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::Other,
            system_hash,
            None,
            1_000,
        )
        .unwrap_err();
        assert_eq!(sys_err.status, 404);
        assert_eq!(sys_err.code, codes::RECEIPT_UNKNOWN);
        assert_eq!(sys_err.category, RefusalCategory::Visibility);

        let r1 = record_mock_receipt(&host, "r-1", "alice", "sess-1", "tool.alpha", None);
        submit(
            &host,
            &scope,
            "alice",
            IssueCategory::ToolGarbage,
            r1,
            None,
            1_100,
        )
        .unwrap();
        let self_report_hash = {
            let cell = host.cell().unwrap();
            let reader = cell.owner().read();
            reader
                .receipts_after(0, 32)
                .unwrap()
                .into_iter()
                .find(|r| {
                    r.body
                        .idempotency_key
                        .as_deref()
                        .is_some_and(|key| key.starts_with(REPORT_KEY_PREFIX))
                })
                .unwrap()
                .hash
        };
        let self_err = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::Other,
            self_report_hash,
            None,
            1_200,
        )
        .unwrap_err();
        assert_eq!(self_err, sys_err);
    }

    #[test]
    fn refuses_fork_receipt_on_main_cell() {
        let (host, scope) = make_host("org_alpha", "prod");
        let forked_store = {
            let cell = host.cell().unwrap();
            let head = cell.owner().verified_head().unwrap();
            cell.owner().fork("scenario-1", &head).unwrap()
        };
        let fork_host = DevHost::from_store(forked_store, host.scope().clone(), |cmd| {
            cmd.payload.clone()
        })
        .unwrap()
        .with_authorizer(TestPolicy);
        let fork_receipt = record_mock_receipt(
            &fork_host,
            "fork-1",
            "alice",
            "sess-fork",
            "tool.fork",
            None,
        );
        assert!(
            fork_host
                .cell()
                .unwrap()
                .owner()
                .read()
                .receipts_after(0, 32)
                .unwrap()
                .iter()
                .any(|r| r.hash == fork_receipt && r.body.fork_pin.is_some())
        );
        let fork_err = submit(
            &host,
            &scope,
            "alice",
            IssueCategory::Other,
            fork_receipt,
            None,
            1_300,
        )
        .unwrap_err();
        assert_eq!(fork_err.status, 404);
        assert_eq!(fork_err.code, codes::RECEIPT_UNKNOWN);
        assert_eq!(fork_err.category, RefusalCategory::Visibility);
    }
}
