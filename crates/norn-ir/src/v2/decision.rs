use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DecisionBasis {
    CompanyMandate,
    BranchMandate,
    RecordObservation,
    BeginCount,
    RecordCount,
}

pub const DECISION_CAPABILITY: &str = "__norn_decision_basis_v1";

impl DecisionBasis {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::CompanyMandate => "companyMandate",
            Self::BranchMandate => "branchMandate",
            Self::RecordObservation => "recordObservation",
            Self::BeginCount => "beginCount",
            Self::RecordCount => "recordCount",
        }
    }

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [
            Self::CompanyMandate,
            Self::BranchMandate,
            Self::RecordObservation,
            Self::BeginCount,
            Self::RecordCount,
        ]
        .into_iter()
        .find(|basis| basis.name() == name)
    }

    #[must_use]
    pub const fn is_count(self) -> bool {
        matches!(self, Self::BeginCount | Self::RecordCount)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CountBinding {
    pub subject: String,
    pub actor_field: String,
    pub authority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eligibility: Option<crate::ObjectTypeName>,
    pub principal_field: String,
    pub issuer_field: String,
    pub active_field: String,
    pub scope_field: String,
    pub authority_scope_field: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CountSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CountEligibility {
    pub subject_type: crate::ObjectTypeName,
    pub begin_action: String,
    pub record_action: String,
    pub actor_field: String,
    pub subject_company_field: String,
    pub subject_branch_field: String,
    pub principal_field: String,
    pub issuer_field: String,
    pub active_field: String,
    pub company_field: String,
    pub branch_field: String,
    pub grant_scope_field: String,
    pub role_field: String,
    pub branch_roles: Vec<String>,
    pub valid_from_field: String,
    pub valid_to_field: String,
}

impl CountEligibility {
    #[must_use]
    pub fn fields(&self) -> [&str; 9] {
        [
            &self.principal_field,
            &self.issuer_field,
            &self.active_field,
            &self.company_field,
            &self.branch_field,
            &self.grant_scope_field,
            &self.role_field,
            &self.valid_from_field,
            &self.valid_to_field,
        ]
    }

    #[must_use]
    pub fn permits(
        &self,
        contract: &super::claims::ActionContractV2,
        basis: DecisionBasis,
        binding: &CountBinding,
    ) -> bool {
        let expected = match basis {
            DecisionBasis::BeginCount => &self.begin_action,
            DecisionBasis::RecordCount => &self.record_action,
            DecisionBasis::BranchMandate
            | DecisionBasis::CompanyMandate
            | DecisionBasis::RecordObservation => return false,
        };
        let Some(authority) = &binding.eligibility else {
            return false;
        };
        self.begin_action != self.record_action
            && expected == &contract.action_id
            && contract.bindings.first().is_some_and(|subject| {
                subject.name == binding.subject && subject.object_type == self.subject_type
            })
            && contract
                .bindings
                .iter()
                .all(|row| row.name != binding.authority && &row.object_type != authority)
            && binding.actor_field == self.actor_field
            && binding.principal_field == self.principal_field
            && binding.issuer_field == self.issuer_field
            && binding.active_field == self.active_field
            && binding.scope_field == self.subject_branch_field
            && binding.authority_scope_field == self.branch_field
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CountSource {
    pub binding: String,
    pub key: BTreeMap<String, String>,
    pub measurement_field: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Recourse {
    pub after: u16,
    pub at_least: u32,
    pub units: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapacityTarget {
    pub action_id: String,
    pub ids: std::collections::BTreeMap<String, String>,
    pub input: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapacityGoal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<CapacityTarget>,
    #[serde(default)]
    pub advance: bool,
    #[serde(default)]
    pub recourse: Vec<Option<Recourse>>,
    pub population: String,
    pub period: String,
    pub count: String,
    pub through: i32,
    pub horizon: u16,
    pub history_blocks: u16,
    pub max_mae: u32,
    pub min_coverage_bps: u16,
    pub capacity_per_unit: u32,
    pub unit_cost: u32,
    pub change_cost: u32,
    pub max_cost: u32,
    pub current: Vec<u16>,
    pub committed: Vec<Option<u16>>,
    pub alternatives: Vec<Vec<u16>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Blocker {
    AnticipatoryPlan,
    InvalidGoal,
    PopulationMismatch,
    InvalidGrain,
    IncompleteHistory,
    AmbiguousPeriod,
    InvalidObservation,
    UnqualifiedForecast,
    NoFeasiblePlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Alternative {
    pub index: u16,
    pub cost: u64,
    pub changes: u64,
    pub uncovered: u64,
    pub worst_shortfall: u64,
    pub covered_paths: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Validation {
    pub predictions: u32,
    pub absolute_error: u64,
    pub seasonal_naive_error: u64,
    pub inside_p10_p90: u32,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Forecast {
    pub by_step: Vec<Validation>,
    pub evidence_digest: String,
    pub through: i32,
    pub paths: Vec<Vec<u32>>,
    pub p10: Vec<u32>,
    pub p50: Vec<u32>,
    pub p90: Vec<u32>,
    pub validation: Validation,
    pub frontier: Vec<Alternative>,
    pub feasible: u16,
    pub blocker: Option<Blocker>,
}
