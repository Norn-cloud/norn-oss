#![doc = " Typed refusals: every route answers an error as `{code, category,"]
#![doc = " message, explanation}` with a stable machine code and the kernel"]
#![doc = " taxonomy's category, the discriminant generated SDKs switch on."]

use http::StatusCode;
use serde::Serialize;
use utoipa::ToSchema;

#[doc = " Stable refusal codes of the dev host's own checks. Kernel and checker"]
#[doc = " refusals keep their own codes (`lifecycle.validation.*`, `decision.*`,"]
#[doc = " `commit.*`)."]
pub mod codes {
    #[doc = " The request names no scope."]
    pub const SCOPE_MISSING: &str = "scope.missing";
    #[doc = " The request's scope is not this cell's scope."]
    pub const SCOPE_DENIED: &str = "scope.denied";
    #[doc = " The authorizer refused the request."]
    pub const AUTHZ_DENIED: &str = "authz.denied";
    #[doc = " The object does not exist."]
    pub const OBJECT_NOT_FOUND: &str = "object.not_found";
    #[doc = " The object type is not in the admitted definitions."]
    pub const UNKNOWN_TYPE: &str = "object.unknown_type";
    #[doc = " The request body or query is malformed."]
    pub const INVALID_REQUEST: &str = "request.invalid";
    #[doc = " The cell host failed."]
    pub const HOST_ERROR: &str = "host.error";
    #[doc = " OPEN-CHECKPOINT-1: the cell is verifying its history after an"]
    #[doc = " open from its checkpoint; the read or write waits for it (retryable)."]
    pub const CELL_VERIFYING: &str = "cell.verifying";
    #[doc = " OPEN-CHECKPOINT-1: the cell's history did not verify; it is"]
    #[doc = " fenced and serves nothing."]
    pub const CELL_FENCED: &str = "cell.fenced";
}

#[doc = " What the caller can do about a refusal: the kernel refusal taxonomy's"]
#[doc = " closed category set (`norn_kernel::RefusalCategory`)."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCategory {
    #[doc = " The target does not exist for this actor (absent or invisible alike)."]
    Visibility,
    #[doc = " The actor may see the target but may not do this."]
    Permission,
    #[doc = " Well-formed, but the current state does not allow it."]
    Precondition,
    #[doc = " State changed concurrently, or a retry does not match the original."]
    Conflict,
    #[doc = " The request is malformed or names something undeclared."]
    Invalid,
    #[doc = " A resource limit was exceeded."]
    Limit,
    #[doc = " The host failed; nothing was committed."]
    Internal,
}

impl RefusalCategory {
    #[doc = " Its wire name (`snake_case`), as served."]
    #[must_use]
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::Visibility => "visibility",
            Self::Permission => "permission",
            Self::Precondition => "precondition",
            Self::Conflict => "conflict",
            Self::Invalid => "invalid",
            Self::Limit => "limit",
            Self::Internal => "internal",
        }
    }

    #[doc = " The category named `name` ([`Self::wire_name`])."]
    #[must_use]
    pub fn from_wire_name(name: &str) -> Option<Self> {
        [
            Self::Visibility,
            Self::Permission,
            Self::Precondition,
            Self::Conflict,
            Self::Invalid,
            Self::Limit,
            Self::Internal,
        ]
        .into_iter()
        .find(|category| category.wire_name() == name)
    }

    #[doc = " The category of a host check refused with `status`. The host's own"]
    #[doc = " `422`s are malformed content, so they are `invalid`; a precondition"]
    #[doc = " comes only from a kernel refusal, which carries its own category"]
    #[doc = " through [`Refusal::with_category`]."]
    #[must_use]
    pub fn of_status(status: StatusCode) -> Self {
        match status.as_u16() {
            401 | 403 => Self::Permission,
            404 => Self::Visibility,
            409 => Self::Conflict,
            413 | 429 => Self::Limit,
            400..=499 => Self::Invalid,
            _ => Self::Internal,
        }
    }
}

#[doc = " Version of the public refusal projection, independent of stored receipt formats."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, ToSchema)]
pub enum RefusalFormat {
    #[doc = " Pinned typed reasons and explicit engine retry semantics."]
    #[serde(rename = "norn/refusal@2")]
    V2,
}

#[doc = " A refused request."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Refusal {
    #[doc = " Versioned projection; stored checker receipts keep their original bytes."]
    pub format: RefusalFormat,
    #[doc = " Engine-defined retryability, false unless explicitly supplied by the engine."]
    pub retryable: bool,
    #[doc = " Shared declaration pin and typed operands, disclosed together."]
    #[schema(required = true, schema_with = refusal_reason_schema)]
    pub reason: Option<Box<norn_ir::RefusalReason>>,
    #[doc = " The HTTP status the refusal is served with."]
    #[serde(skip)]
    pub status: u16,
    #[doc = " Stable machine code (`scope.denied`, `lifecycle.validation.undeclared_write`, …)."]
    pub code: String,
    #[doc = " What the caller can do about it (the discriminant SDKs switch on)."]
    pub category: RefusalCategory,
    #[doc = " One-line summary."]
    pub message: String,
    #[doc = " Why, and what would make the request admissible."]
    pub explanation: String,
    #[doc = " Checker findings for an inadmissible submission (a question or a"]
    #[doc = " definition), each pointing into the submitted document. Absent when"]
    #[doc = " empty. Only ever produced after the caller is authorized for"]
    #[doc = " everything the submission reads, so no finding describes an"]
    #[doc = " ungranted resource."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<RefusalDiagnostic>,
    #[doc = " What only some refusals carry, flattened into the refusal: on"]
    #[doc = " `definition.signoff_mismatch`, the host's restatement of the caller's"]
    #[doc = " own admitted payload (`restatement`, `restatementSha256`); on an"]
    #[doc = " internal refusal, its `incidentId` (INCIDENT-1). Absent otherwise."]
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    #[schema(inline)]
    pub extra: Option<Box<RefusalExtra>>,
}

#[doc = " One checker finding in a refusal."]
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusalDiagnostic {
    #[doc = " Stable registered checker code: the rule that refused."]
    pub code: String,
    #[doc = " `error`, `warning` or `info`; any error refuses."]
    pub severity: String,
    #[doc = " Human-readable message; the code is the contract."]
    pub message: String,
    #[doc = " The law that refused, when a declared law did."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub law: Option<String>,
    #[doc = " Where in the submitted document, when the check can say."]
    #[schema(required = true, nullable = true)]
    pub span: Option<RefusalSpan>,
    #[doc = " Structured counterexample witness showing the finding, when the check found one."]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(schema_with = witness_schema)]
    pub witness: Option<serde_json::Value>,
}

#[doc = " JSON witnesses contain only finite JSON values (never `NaN`), so structural"]
#[doc = " equality is reflexive."]
impl Eq for RefusalDiagnostic {}

fn witness_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "Structured counterexample witness showing the finding, when the check found one.",
        false,
    )
}

impl RefusalDiagnostic {
    #[doc = " Checker findings, each pointer prefixed by `under` (the checked"]
    #[doc = " document's place in the submission)."]
    #[must_use]
    pub fn from_checker(findings: &[norn_checker::Diagnostic], under: &str) -> Vec<Self> {
        findings
            .iter()
            .map(|finding| Self {
                code: finding.code.as_str().to_owned(),
                severity: match finding.severity {
                    norn_ir::DiagnosticSeverity::Error => "error",
                    norn_ir::DiagnosticSeverity::Warning => "warning",
                    norn_ir::DiagnosticSeverity::Info => "info",
                }
                .to_owned(),
                message: finding.message.clone(),
                law: None,
                span: finding.span.as_ref().map(|span| RefusalSpan {
                    pointer: format!("{under}{}", span.pointer),
                }),
                witness: finding
                    .witness
                    .as_ref()
                    .map(norn_checker::DiagnosticWitness::to_json),
            })
            .collect()
    }

    #[doc = " One error-severity finding at `pointer`."]
    #[must_use]
    pub fn error(code: &str, message: impl Into<String>, pointer: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            severity: "error".to_owned(),
            message: message.into(),
            law: None,
            span: Some(RefusalSpan {
                pointer: pointer.into(),
            }),
            witness: None,
        }
    }
}

#[doc = " The words a signer can sign: what the host reads the submission as."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusalRestatement {
    #[doc = " The plain-words restatement the host recomputed. Present, with its"]
    #[doc = " digest, only on `definition.signoff_mismatch`."]
    #[schema(required = false)]
    pub restatement: String,
    #[doc = " Lower-case hex SHA-256 of `restatement`'s UTF-8 bytes."]
    #[schema(required = false)]
    pub restatement_sha256: String,
}

#[doc = " The rarely present parts of a refusal, boxed so every refusal stays small."]
#[doc = " Its fields sit flat in the refusal, exactly where the restatement always"]
#[doc = " did, so the wire shape only gains `incidentId`."]
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusalExtra {
    #[doc = " The plain-words restatement the host recomputed. Present, with its"]
    #[doc = " digest, only on `definition.signoff_mismatch`."]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = String, required = false)]
    pub restatement: Option<String>,
    #[doc = " Lower-case hex SHA-256 of `restatement`'s UTF-8 bytes."]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = String, required = false)]
    pub restatement_sha256: Option<String>,
    #[doc = " INCIDENT-1: the id under which the host logged this internal"]
    #[doc = " refusal's cause. The caller quotes it; the cause is never served."]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = String, required = false)]
    pub incident_id: Option<String>,
    #[doc = " The host clock instant (RFC 3339 UTC) at which the cell decided this"]
    #[doc = " refusal, when the boundary supplied a clock."]
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = String, required = false)]
    pub decided_at: Option<String>,
    #[doc = " INCIDENT-1: the error chain, for the operator's log only: never"]
    #[doc = " serialized, never compared."]
    #[serde(skip)]
    #[schema(ignore)]
    pub cause: Option<String>,
}

impl RefusalExtra {
    #[doc = " Carry the host's restatement (`definition.signoff_mismatch`)."]
    pub fn set_restatement(&mut self, restatement: RefusalRestatement) {
        self.restatement = Some(restatement.restatement);
        self.restatement_sha256 = Some(restatement.restatement_sha256);
    }
}

#[doc = " Two refusals that differ only in their cause are the same refusal."]
impl PartialEq for RefusalExtra {
    fn eq(&self, other: &Self) -> bool {
        self.restatement == other.restatement
            && self.restatement_sha256 == other.restatement_sha256
            && self.incident_id == other.incident_id
            && self.decided_at == other.decided_at
    }
}

impl Eq for RefusalExtra {}

#[doc = " A location in the submitted document."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefusalSpan {
    #[doc = " RFC 6901 JSON pointer into the submitted document."]
    pub pointer: String,
}

impl Refusal {
    #[doc = " Opaque diagnostics have no trusted stored-value provenance. Neither an"]
    #[doc = " ordinary read grant nor a broad marking grant proves them revealable."]
    pub const UNPROVEN_DETAIL: &str =
        "diagnostic detail is unavailable under the caller's disclosure authority";

    #[doc = " Project the entire diagnostic, never fragments matched against values."]
    #[doc = " Codes, categories and status remain usable even when detail is hidden."]
    #[must_use]
    pub fn project_detail(mut self, revealable: bool) -> Self {
        if !revealable
            || matches!(
                self.category,
                RefusalCategory::Visibility | RefusalCategory::Internal
            )
        {
            Self::UNPROVEN_DETAIL.clone_into(&mut self.explanation);
            self.reason = None;
            self.diagnostics.clear();
            if let Some(extra) = self.extra.as_mut() {
                extra.restatement = None;
                extra.restatement_sha256 = None;
            }
        }
        self
    }

    #[doc = " A refusal served with `status`."]
    #[must_use]
    pub fn new(
        status: StatusCode,
        code: &str,
        message: impl Into<String>,
        explanation: impl Into<String>,
    ) -> Self {
        Self {
            format: RefusalFormat::V2,
            retryable: false,
            reason: None,
            status: status.as_u16(),
            code: code.to_owned(),
            category: RefusalCategory::of_status(status),
            message: message.into(),
            explanation: explanation.into(),
            diagnostics: Vec::new(),
            extra: None,
        }
    }

    #[doc = " The same refusal remembering `cause` for the operator's log (an"]
    #[doc = " internal refusal's error chain). Never served to the caller."]
    #[must_use]
    pub fn with_cause(mut self, cause: impl std::fmt::Display) -> Self {
        self.extra.get_or_insert_with(Box::default).cause = Some(cause.to_string());
        self
    }

    #[doc = " Record the RFC 3339 UTC host clock instant at which this refusal was"]
    #[doc = " decided at the server boundary."]
    pub fn set_decided_at(&mut self, decided_at: impl Into<String>) {
        self.extra.get_or_insert_with(Box::default).decided_at = Some(decided_at.into());
    }

    #[doc = " The same refusal carrying the host clock instant at which it was"]
    #[doc = " decided."]
    #[must_use]
    pub fn with_decided_at(mut self, decided_at: impl Into<String>) -> Self {
        self.set_decided_at(decided_at);
        self
    }

    #[doc = " Whether this refusal is an internal failure whose cause the host logs"]
    #[doc = " under an incident id (INCIDENT-1)."]
    #[must_use]
    pub fn is_internal(&self) -> bool {
        matches!(self.category, RefusalCategory::Internal)
    }

    #[doc = " The same refusal carrying checker findings, each pointer prefixed by"]
    #[doc = " `under` (the submitted document's place in the request body)."]
    #[must_use]
    pub fn with_diagnostics(mut self, findings: &[norn_checker::Diagnostic], under: &str) -> Self {
        self.diagnostics = RefusalDiagnostic::from_checker(findings, under);
        self
    }

    #[doc = " The same refusal with the category its source declared (a kernel"]
    #[doc = " refusal's `category()`)."]
    #[must_use]
    pub fn with_category(mut self, category: RefusalCategory) -> Self {
        self.category = category;
        self
    }

    #[doc = " Project a kernel refusal under the caller's proven disclosure authority."]
    #[doc = " DIAG-REDACT-1: codes remain usable; pins and operands are one disclosure unit."]
    #[must_use]
    pub fn from_kernel(source: norn_kernel::Refusal, revealable: bool) -> Self {
        use norn_kernel::RefusalCategory as Kernel;
        let (status, category, message) = match source.category {
            Kernel::Visibility => (
                StatusCode::NOT_FOUND,
                RefusalCategory::Visibility,
                "not found",
            ),
            Kernel::Permission => (
                StatusCode::FORBIDDEN,
                RefusalCategory::Permission,
                "the action is not permitted",
            ),
            Kernel::Precondition => (
                StatusCode::UNPROCESSABLE_ENTITY,
                RefusalCategory::Precondition,
                "a declared precondition does not hold",
            ),
            Kernel::Conflict => (
                StatusCode::CONFLICT,
                RefusalCategory::Conflict,
                "the request conflicts with current state",
            ),
            Kernel::Invalid => (
                StatusCode::BAD_REQUEST,
                RefusalCategory::Invalid,
                "the request is invalid",
            ),
            Kernel::Limit => (
                StatusCode::TOO_MANY_REQUESTS,
                RefusalCategory::Limit,
                "a declared limit was exceeded",
            ),
            Kernel::Internal => (
                StatusCode::INTERNAL_SERVER_ERROR,
                RefusalCategory::Internal,
                "the cell could not complete the request",
            ),
        };
        let mut projected =
            Self::new(status, &source.code, message, source.message).with_category(category);
        projected.reason = source.reason.map(Box::new);
        projected.retryable = source.retryable;
        projected.project_detail(revealable)
    }

    #[doc = " A malformed request."]
    #[must_use]
    pub fn invalid(detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self::new(
            StatusCode::BAD_REQUEST,
            codes::INVALID_REQUEST,
            "the request is malformed",
            detail,
        )
    }

    #[doc = " Preserve stable compute refusals without exposing storage diagnostics."]
    #[must_use]
    pub fn from_compute(error: norn_cell::CellError) -> Self {
        let code = if let norn_cell::CellError::ComputeRefused(code) = error {
            code
        } else if matches!(error, norn_cell::CellError::TemporalLeakage) {
            "core.compute.stale_input"
        } else if matches!(error, norn_cell::CellError::ForkInvalidWorld) {
            "core.world.fork_invalid_world"
        } else if matches!(error, norn_cell::CellError::WorldSimulationForbidden) {
            "core.world.simulation_forbidden"
        } else if matches!(error, norn_cell::CellError::ForkClosed { .. }) {
            "core.world.fork_closed"
        } else if matches!(error, norn_cell::CellError::ForkMergeRefused { .. }) {
            "core.world.merge_refused"
        } else {
            return Self::host(error);
        };
        if code == "core.projection.answer_moved" {
            let mut refusal = Self::new(
                StatusCode::CONFLICT,
                code,
                "the data changed since this answer",
                "ask the question again for a fresh answer and its trace",
            );
            refusal.retryable = true;
            return refusal;
        }
        if code == "core.compute.bound_exceeded" {
            return Self::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                code,
                "the question exceeds its admitted bounds",
                "no partial answer is returned",
            );
        }
        Self::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            code,
            "the question cannot be evaluated at the requested frontier",
            "the admitted computation or exact-result precondition is not satisfied",
        )
        .with_category(RefusalCategory::Precondition)
    }

    #[doc = " Map a [`norn_cell::CellError`] directly to a [`Refusal`], preserving"]
    #[doc = " typed `cell.verifying` (retryable 503) and `cell.fenced` (fail-closed"]
    #[doc = " 503) even when wrapped inside [`norn_cell::CellError::ObservationCommit`]."]
    #[must_use]
    pub fn from_cell_error(error: &norn_cell::CellError) -> Self {
        if let Some(refusal) = Self::cell_availability_refusal(error) {
            return refusal;
        }
        Self::host(error)
    }

    fn cell_availability_refusal(error: &norn_cell::CellError) -> Option<Self> {
        if matches!(error, norn_cell::CellError::Verifying(_)) {
            return Some(Self::verifying());
        }
        if matches!(error, norn_cell::CellError::Fenced(_)) {
            return Some(Self::fenced(error));
        }
        if let norn_cell::CellError::ObservationCommit(commit) = error
            && let norn_kernel::CommitError::Host(inner) = commit.as_ref()
        {
            return Self::cell_availability_refusal(inner);
        }
        None
    }

    #[doc = " Map a kernel [`norn_kernel::CommitError<norn_cell::CellError>`] on a"]
    #[doc = " host-internal commit path to a [`Refusal`], preserving typed"]
    #[doc = " `cell.verifying` and `cell.fenced` instead of returning non-retryable"]
    #[doc = " `500 host.error` (OPEN-CHECKPOINT-1)."]
    #[must_use]
    pub fn from_commit_host_error(error: &norn_kernel::CommitError<norn_cell::CellError>) -> Self {
        if let norn_kernel::CommitError::Host(host_error) = error {
            return Self::from_cell_error(host_error);
        }
        Self::host(format!("{error:?}"))
    }

    #[doc = " Classify storage availability and quantity preconditions on an authorized action."]
    #[doc = " Balance values and account identities stay private."]
    #[must_use]
    pub fn from_action_host_error(
        error: &norn_kernel::ActionRefusal<norn_cell::CellError>,
    ) -> Option<Self> {
        use norn_kernel::quantity::QuantityError;
        let norn_kernel::ActionRefusal::Decision(norn_kernel::DecisionRefusal::Host(host_error)) =
            error
        else {
            return None;
        };
        if let norn_cell::CellError::Quantity(reason) = host_error {
            if matches!(reason, QuantityError::StaleVersion { .. }) {
                return Some(
                    Self::new(
                        StatusCode::CONFLICT,
                        "action.quantity.stale_balance_version",
                        "a balance changed before the posting committed",
                        "read the balance versions again before submitting the posting",
                    )
                    .with_category(RefusalCategory::Conflict),
                );
            }
            if matches!(reason, QuantityError::InsufficientAvailable { .. }) {
                return Some(
                    Self::new(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "action.quantity.insufficient_available",
                        "the posting exceeds available quantity",
                        "the account funding policy requires sufficient available quantity",
                    )
                    .with_category(RefusalCategory::Precondition),
                );
            }
        }
        Self::cell_availability_refusal(host_error)
    }

    #[doc = " Whether this refusal is never recorded as a permanent approval refusal"]
    #[doc = " (internal/visibility/permission or verifying/fenced cell)."]
    #[must_use]
    pub fn is_unrecorded_approval_refusal(&self) -> bool {
        matches!(
            self.category,
            RefusalCategory::Internal | RefusalCategory::Permission | RefusalCategory::Visibility
        ) || matches!(
            self.code.as_str(),
            codes::CELL_VERIFYING | codes::CELL_FENCED
        )
    }

    #[doc = " A host failure (the request changed nothing). A cell still"]
    #[doc = " verifying its history, or fenced by it, answers its own refusal."]
    #[must_use]
    pub fn host(detail: impl std::fmt::Display) -> Self {
        let cause = detail.to_string();
        if cause.starts_with(codes::CELL_VERIFYING) {
            return Self::verifying();
        }
        if cause.starts_with(codes::CELL_FENCED) {
            return Self::fenced(cause);
        }
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::HOST_ERROR,
            "the cell host failed; nothing was committed",
            Self::UNPROVEN_DETAIL,
        )
        .with_cause(cause)
    }

    #[doc = " OPEN-CHECKPOINT-1: the cell opened from its checkpoint and"]
    #[doc = " has not finished verifying the history this request depends on."]
    #[doc = " Nothing changed; retry."]
    #[must_use]
    pub fn verifying() -> Self {
        let mut refusal = Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            codes::CELL_VERIFYING,
            "the cell is verifying its history",
            "this request depends on history the cell is still verifying; nothing was committed; retry",
        )
        .with_category(RefusalCategory::Precondition);
        refusal.retryable = true;
        refusal
    }

    #[doc = " OPEN-CHECKPOINT-1: the cell's history did not verify, so it"]
    #[doc = " serves nothing until an operator restores it."]
    #[must_use]
    pub fn fenced(finding: impl std::fmt::Display) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            codes::CELL_FENCED,
            "the cell's history did not verify; it serves nothing",
            Self::UNPROVEN_DETAIL,
        )
        .with_cause(finding)
    }

    #[doc = " Refuse if the cell's history scrub has fenced it."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = " [`Self::fenced`] when `status` is [`norn_cell::ScrubStatus::Fenced`]."]
    pub fn check_scrub(status: norn_cell::ScrubStatus) -> Result<(), Self> {
        if let norn_cell::ScrubStatus::Fenced { finding } = status {
            return Err(Self::fenced(finding));
        }
        Ok(())
    }
}

fn refusal_reason_schema() -> utoipa::openapi::schema::Schema {
    utoipa::openapi::schema::Schema::AnyOf(
        utoipa::openapi::schema::AnyOfBuilder::new()
            .item(utoipa::openapi::Ref::from_schema_name(
                "NornIrRefusalReason",
            ))
            .item(
                utoipa::openapi::schema::ObjectBuilder::new()
                    .schema_type(utoipa::openapi::schema::Type::Null),
            )
            .build(),
    )
}

#[doc = " An error and every source under it, outermost first, as one line for the"]
#[doc = " operator's log (INCIDENT-1)."]
#[must_use]
pub fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut line = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        line.push_str(": ");
        line.push_str(&cause.to_string());
        source = cause.source();
    }
    line
}
