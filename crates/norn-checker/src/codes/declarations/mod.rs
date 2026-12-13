//! Typed Rust declarations for every registered diagnostic code.

mod action_to_artifact_set;
mod business_to_consumption;
mod core_to_expr;
mod function_to_ir;
mod labels_to_lcwa;
mod ledger;
mod lexicon_to_mapping;
mod metric_to_model;
mod object_type;
mod ontology_to_question;
mod red_team_to_source_schema;
mod ui_to_verification;
mod widget;

/// Checker tier for a declared diagnostic code.
#[allow(
    dead_code,
    reason = "all eight checker tiers T0-T7 are part of the typed diagnostic schema"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tier {
    /// Authoring syntax, names, advisory types, module resolution, limits.
    T0,
    /// Builder construction (arguments, enums, ranges, local ids, ZEN parse).
    T1,
    /// Per-artifact IR validation.
    T2,
    /// Artifact-set and graph semantics.
    T3,
    /// BAC plan (compatibility diff, monotonicity, approvals).
    T4,
    /// Activation (re-run T2-T4 on exact bytes, verify plan and evidence).
    T5,
    /// Runtime/commit (input validation, scope, CAS, idempotency, receipts).
    T6,
    /// Gateway/edge.
    T7,
}

impl Tier {
    /// The tier label (`"T2"`).
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::T0 => "T0",
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
            Self::T4 => "T4",
            Self::T5 => "T5",
            Self::T6 => "T6",
            Self::T7 => "T7",
        }
    }
}

/// Diagnostic severity for a declared diagnostic code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Severity {
    /// Finding rejects admission.
    Error,
    /// Advisory finding that does not reject admission.
    Warning,
    /// Informational finding.
    Info,
}

impl Severity {
    /// The `DiagnosticSeverity` variant name (`"Error"`).
    #[must_use]
    pub(crate) const fn as_variant(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
        }
    }
}

/// One registered diagnostic code declaration before guidance is joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodeDecl {
    /// The stable dotted diagnostic code.
    pub(crate) code: &'static str,
    /// The checker tier that emits it.
    pub(crate) tier: Tier,
    /// The severity every emission carries.
    pub(crate) severity: Severity,
    /// The message template with `{placeholders}`.
    pub(crate) message: &'static str,
    /// The checker version that introduced the code.
    pub(crate) since: &'static str,
}

/// Every diagnostic code declaration group, in lexicographical code order.
pub(crate) const GROUPS: &[&[CodeDecl]] = &[
    action_to_artifact_set::CODES,
    business_to_consumption::CODES,
    core_to_expr::CODES,
    function_to_ir::CODES,
    labels_to_lcwa::CODES,
    ledger::CODES,
    lexicon_to_mapping::CODES,
    metric_to_model::CODES,
    object_type::CODES,
    ontology_to_question::CODES,
    red_team_to_source_schema::CODES,
    ui_to_verification::CODES,
    widget::CODES,
];
