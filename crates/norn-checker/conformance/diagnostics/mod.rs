macro_rules! decls {
    ($($code:literal, $tier:ident, $sev:ident, $msg:literal, $since:literal;)*) => {
        pub(super) const CODES: &[CodeDecl] = &[$(CodeDecl {
            code: $code,
            tier: Tier::$tier,
            severity: Severity::$sev,
            message: $msg,
            since: $since,
        }),*];
    };
}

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

use crate::Tier;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    #[must_use]
    pub(crate) const fn as_variant(self) -> &'static str {
        match self {
            Self::Error => "Error",
            Self::Warning => "Warning",
            Self::Info => "Info",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CodeDecl {
    pub(crate) code: &'static str,
    pub(crate) tier: Tier,
    pub(crate) severity: Severity,
    pub(crate) message: &'static str,
    pub(crate) since: &'static str,
}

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
