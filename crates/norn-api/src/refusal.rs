use http::StatusCode;
use serde::Serialize;
use utoipa::ToSchema;

pub mod codes {
    pub const SCOPE_MISSING: &str = "scope.missing";
    pub const SCOPE_DENIED: &str = "scope.denied";
    pub const AUTHZ_DENIED: &str = "authz.denied";
    pub const UNAUTHENTICATED: &str = "auth.unauthenticated";
    pub const NO_ACTIVE_ACCESS: &str = "authz.no_active_access";
    pub const LAST_KEEPER: &str = "membership.last_keeper";
    pub const INSTALLER_WITHOUT_ACCESS: &str = "membership.installer_without_access";
    pub const DECLARATION_KEPT: &str = "membership.declaration_kept";
    pub const KEEPER_REQUIRED: &str = "membership.keeper_required";
    pub const CONFIDENTIAL_RECORDS: &str = "membership.confidential_records";
    pub const OBJECT_NOT_FOUND: &str = "object.not_found";
    pub const OBJECT_VERSION_MISMATCH: &str = "object.version_mismatch";
    pub const UNKNOWN_TYPE: &str = "object.unknown_type";
    pub const INVALID_REQUEST: &str = "request.invalid";
    pub const HOST_ERROR: &str = "host.error";
    pub const CELL_VERIFYING: &str = "cell.verifying";
    pub const CELL_FENCED: &str = "cell.fenced";
    pub const CELL_BUSY: &str = "cell.busy";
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

    #[must_use]
    pub fn of_status(status: StatusCode) -> Self {
        match status.as_u16() {
            401 | 403 => Self::Permission,
            404 => Self::Visibility,
            409 => Self::Conflict,
            412 => Self::Precondition,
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

impl Eq for RefusalDiagnostic {}

fn witness_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "Structured counterexample witness showing the finding, when the check found one.",
        false,
    )
}

impl RefusalDiagnostic {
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
    pub fn set_restatement(&mut self, restatement: RefusalRestatement) {
        self.restatement = Some(restatement.restatement);
        self.restatement_sha256 = Some(restatement.restatement_sha256);
    }
}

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
    pub const UNPROVEN_DETAIL: &str =
        "diagnostic detail is unavailable under the caller's disclosure authority";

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

    #[must_use]
    pub fn with_cause(mut self, cause: impl std::fmt::Display) -> Self {
        self.extra.get_or_insert_with(Box::default).cause = Some(cause.to_string());
        self
    }

    pub fn set_decided_at(&mut self, decided_at: impl Into<String>) {
        self.extra.get_or_insert_with(Box::default).decided_at = Some(decided_at.into());
    }

    #[must_use]
    pub fn with_decided_at(mut self, decided_at: impl Into<String>) -> Self {
        self.set_decided_at(decided_at);
        self
    }

    #[must_use]
    pub fn is_internal(&self) -> bool {
        matches!(self.category, RefusalCategory::Internal)
    }

    #[must_use]
    pub fn with_diagnostics(mut self, findings: &[norn_checker::Diagnostic], under: &str) -> Self {
        self.diagnostics = RefusalDiagnostic::from_checker(findings, under);
        self
    }

    #[must_use]
    pub fn with_category(mut self, category: RefusalCategory) -> Self {
        self.category = category;
        self
    }

    #[must_use]
    pub fn from_kernel(source: norn_kernel::Refusal, revealable: bool) -> Self {
        use norn_kernel::RefusalCategory as Kernel;
        let (status, category, fallback_message) = match source.category {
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
        let message = if matches!(
            category,
            RefusalCategory::Visibility | RefusalCategory::Internal
        ) {
            fallback_message.to_owned()
        } else {
            source
                .authored_message
                .filter(|text| norn_ir::v2::refusal::is_valid_refusal_message(text))
                .unwrap_or_else(|| fallback_message.to_owned())
        };
        let mut projected =
            Self::new(status, &source.code, message, source.message).with_category(category);
        projected.reason = source.reason.map(Box::new);
        projected.retryable = source.retryable;
        projected.project_detail(revealable)
    }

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

    #[must_use]
    pub fn from_compute(error: norn_cell::CellError) -> Self {
        if matches!(
            error,
            norn_cell::CellError::SettingDatesUnreadable { .. }
                | norn_cell::CellError::LawsNotApplied { .. }
        ) {
            return crate::cell_definitions::unservable(error.to_string());
        }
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

    #[must_use]
    pub fn from_cell_error(error: &norn_cell::CellError) -> Self {
        if matches!(error, norn_cell::CellError::UniqueConflict) {
            return Self::new(
                StatusCode::CONFLICT,
                "action.write.unique_conflict",
                "a declared unique key is already in use",
                "choose a value that does not collide with another live object in this scope and world",
            )
            .with_category(RefusalCategory::Conflict);
        }
        if matches!(error, norn_cell::CellError::RecordIdForm { .. }) {
            return Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "action.write.id_form",
                "the id of a new record is not in Unicode Normalization Form C",
                "send the id in that form, in which an accented letter is one character",
            )
            .with_category(RefusalCategory::Invalid);
        }
        if matches!(error, norn_cell::CellError::LastKeeper) {
            return Self::new(
                StatusCode::CONFLICT,
                codes::LAST_KEEPER,
                "At least one person who can restore access must stay active.",
                "the change would leave no active record without an end date that the membership declaration names as a keeper; give another active person that right first",
            )
            .with_category(RefusalCategory::Precondition);
        }
        if matches!(error, norn_cell::CellError::MissingValue { .. }) {
            return Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "action.write.missing_value",
                "the action leaves out a value that its definitions require",
                "nothing was saved; make the field nullable or give it a default. Actions give the fields of a link no values",
            )
            .with_category(RefusalCategory::Precondition);
        }
        if let Some(limit) = error.payload_limit() {
            return Self::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "action.write.too_large",
                "the action would save too much at once",
                format!(
                    "one save holds at most {}; nothing was saved, so make the action write less",
                    byte_size(limit)
                ),
            )
            .with_category(RefusalCategory::Limit);
        }
        if let Some(refusal) = Self::cell_availability_refusal(error) {
            return refusal;
        }
        Self::host(error)
    }

    #[must_use]
    pub fn from_open_error(error: &norn_cell::CellError) -> Self {
        if matches!(error, norn_cell::CellError::EngineDowngrade { .. }) {
            return Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                norn_checker::ENGINE_DOWNGRADE,
                "a newer engine wrote this cell; it was left unchanged",
                error.to_string(),
            );
        }
        if matches!(error, norn_cell::CellError::EngineUpgradeUnsupported { .. }) {
            return Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                norn_checker::ENGINE_UPGRADE_UNSUPPORTED,
                "this cell has an older storage layout; it was left unchanged",
                error.to_string(),
            );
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
        if matches!(error, norn_cell::CellError::StorageBusy) {
            return Some(Self::storage_busy());
        }
        if let norn_cell::CellError::ObservationCommit(commit) = error
            && let norn_kernel::CommitError::Host(inner) = commit.as_ref()
        {
            return Self::cell_availability_refusal(inner);
        }
        None
    }

    #[must_use]
    pub fn from_commit_host_error(error: &norn_kernel::CommitError<norn_cell::CellError>) -> Self {
        if let norn_kernel::CommitError::Host(host_error) = error {
            return Self::from_cell_error(host_error);
        }
        Self::host(format!("{error:?}"))
    }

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
        if matches!(
            host_error,
            norn_cell::CellError::UniqueConflict
                | norn_cell::CellError::LastKeeper
                | norn_cell::CellError::MissingValue { .. }
                | norn_cell::CellError::RecordIdForm { .. }
        ) || host_error.payload_limit().is_some()
        {
            return Some(Self::from_cell_error(host_error));
        }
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

    #[must_use]
    pub fn is_unrecorded_approval_refusal(&self) -> bool {
        matches!(
            self.category,
            RefusalCategory::Internal | RefusalCategory::Permission | RefusalCategory::Visibility
        ) || matches!(
            self.code.as_str(),
            codes::CELL_VERIFYING | codes::CELL_FENCED | codes::CELL_BUSY
        )
    }

    #[must_use]
    pub fn host(detail: impl std::fmt::Display) -> Self {
        let cause = detail.to_string();
        if cause.starts_with(codes::CELL_VERIFYING) {
            return Self::verifying();
        }
        if cause.starts_with(codes::CELL_FENCED) {
            return Self::fenced(cause);
        }
        if cause.starts_with(codes::CELL_BUSY) {
            return Self::storage_busy();
        }
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            codes::HOST_ERROR,
            "the cell host failed; nothing was committed",
            Self::UNPROVEN_DETAIL,
        )
        .with_cause(cause)
    }

    pub(crate) fn is_host_failure(&self) -> bool {
        self.status >= StatusCode::INTERNAL_SERVER_ERROR.as_u16()
            && matches!(
                self.code.as_str(),
                codes::HOST_ERROR | codes::CELL_VERIFYING | codes::CELL_FENCED | codes::CELL_BUSY
            )
    }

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

    #[must_use]
    pub fn storage_busy() -> Self {
        let mut refusal = Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            codes::CELL_BUSY,
            "the storage is busy; send the request again",
            "another connection holds the storage, so the request may not be complete; send the same request again, with the same idempotency key if it has one",
        )
        .with_category(RefusalCategory::Precondition);
        refusal.retryable = true;
        refusal
    }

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

pub(crate) fn byte_size(bytes: usize) -> String {
    const MIB: usize = 1 << 20;
    match (bytes.checked_div(MIB), bytes.checked_rem(MIB)) {
        (Some(whole), Some(0)) if whole > 0 => format!("{whole} MiB"),
        _ => format!("{bytes} bytes"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Refusal, RefusalCategory, codes};
    use http::StatusCode;

    #[test]
    fn declared_unique_conflicts_are_typed_without_storage_details() {
        let error: norn_kernel::ActionRefusal<norn_cell::CellError> =
            norn_kernel::DecisionRefusal::Host(norn_cell::CellError::UniqueConflict).into();
        let refusal = Refusal::from_action_host_error(&error);
        assert!(refusal.is_some());
        if let Some(refusal) = refusal {
            assert_eq!(refusal.status, StatusCode::CONFLICT.as_u16());
            assert_eq!(refusal.code, "action.write.unique_conflict");
            assert_eq!(refusal.category, RefusalCategory::Conflict);
            assert!(refusal.reason.is_none());
            assert!(refusal.extra.is_none());
        }
    }

    #[hegel::test(crate::hegel_cases(48))]
    fn a_save_that_is_too_large_answers_the_same_however_it_is_wrapped(tc: hegel::TestCase) {
        use norn_cell::CellError;

        let bytes = tc.draw(crate::ints(0_usize, 64 << 20));
        let depth = tc.draw(crate::ints(0_u8, 3));
        let limit = bytes.min(32 << 20);
        let wrapped = (0..depth).fold(CellError::PayloadTooLarge { limit }, |inner, _| {
            CellError::ObservationCommit(Box::new(norn_kernel::CommitError::Host(inner)))
        });
        let plain = Refusal::from_cell_error(&CellError::PayloadTooLarge { limit });
        assert_eq!(Refusal::from_cell_error(&wrapped), plain);
        let error: norn_kernel::ActionRefusal<CellError> =
            norn_kernel::DecisionRefusal::Host(wrapped).into();
        assert_eq!(Refusal::from_action_host_error(&error), Some(plain.clone()));
        assert_eq!(
            (
                plain.status,
                plain.code.as_str(),
                plain.category,
                plain.retryable
            ),
            (422, "action.write.too_large", RefusalCategory::Limit, false)
        );
    }

    #[test]
    fn unclassified_storage_errors_remain_internal() {
        let refusal =
            Refusal::from_cell_error(&norn_cell::CellError::Engine("storage failure".to_owned()));
        assert_eq!(refusal.status, StatusCode::INTERNAL_SERVER_ERROR.as_u16());
        assert_eq!(refusal.code, codes::HOST_ERROR);
    }

    #[test]
    fn authored_kernel_refusal_surfaces_copy_while_keeping_disclosure_and_visibility_guards() {
        let mut kernel = norn_kernel::Refusal::new(
            "treasury.variance_out_of_band",
            norn_kernel::RefusalCategory::Precondition,
            "Variance exceeds the allowed threshold.",
        )
        .with_authored_message(Some("Variance exceeds the allowed threshold."));
        kernel.reason = Some(norn_ir::RefusalReason {
            law: "treasury.reconcile_count.refuse.variance_out_of_band".into(),
            subject: "treasury.CashShift/shift-1".into(),
            values: std::collections::BTreeMap::from([(
                "band".into(),
                norn_ir::RuntimeValue::String("major".into()),
            )]),
            pin: None,
        });

        let opaque = Refusal::from_kernel(kernel.clone(), false);
        assert_eq!(opaque.status, StatusCode::UNPROCESSABLE_ENTITY.as_u16());
        assert_eq!(opaque.message, "Variance exceeds the allowed threshold.");
        assert_eq!(opaque.explanation, Refusal::UNPROVEN_DETAIL);
        assert!(opaque.reason.is_none());

        let revealed = Refusal::from_kernel(kernel, true);
        assert_eq!(revealed.message, "Variance exceeds the allowed threshold.");
        assert_eq!(
            revealed.explanation,
            "Variance exceeds the allowed threshold."
        );
        assert_eq!(
            revealed
                .reason
                .as_deref()
                .and_then(|reason| reason.values.get("band")),
            Some(&norn_ir::RuntimeValue::String("major".into()))
        );

        for (category, expected_message) in [
            (norn_kernel::RefusalCategory::Visibility, "not found"),
            (
                norn_kernel::RefusalCategory::Internal,
                "the cell could not complete the request",
            ),
        ] {
            let mut protected = norn_kernel::Refusal::new("demo.hidden", category, "secret");
            protected.authored_message = Some("Should never surface.".into());
            protected.reason = Some(norn_ir::RefusalReason {
                law: "demo.law".into(),
                subject: "demo.Obj/1".into(),
                values: std::collections::BTreeMap::from([(
                    "secret".into(),
                    norn_ir::RuntimeValue::String("classified".into()),
                )]),
                pin: None,
            });
            for revealable in [false, true] {
                let projected = Refusal::from_kernel(protected.clone(), revealable);
                assert_eq!(projected.message, expected_message);
                assert_eq!(projected.explanation, Refusal::UNPROVEN_DETAIL);
                assert!(projected.reason.is_none());
            }
        }
    }
}
