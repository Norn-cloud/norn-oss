use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::claims::{ActionContractV2, BindingMode};
use crate::entity_v2::object::ObjectTypeName;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DecisionBasis {
    CompanyMandate,
    BranchMandate,
    RecordObservation,
    BeginCount,
    RecordCount,
}

pub const MANDATE_FIELDS: [&str; 5] = [
    "principal_id",
    "action_id",
    "valid_from",
    "valid_until",
    "grant_state",
];

pub const DECISION_CAPABILITY: &str = "__norn_decision_basis_v1";
pub const AUTHORITY_CAPABILITY: &str = "__norn_replay_authority_v1";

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

    #[must_use]
    pub fn deciding_fields<'a>(
        self,
        contract: &'a ActionContractV2,
        count: Option<&'a CountBinding>,
    ) -> Vec<(&'a ObjectTypeName, &'a str)> {
        let mut fields = Vec::new();
        let mut read = |binding: &str, names: &[&'a str]| {
            let row = contract.bindings.iter().find(|row| row.name == binding);
            if let Some(row) = row {
                for name in names {
                    fields.push((&row.object_type, *name));
                }
            }
        };
        match self {
            Self::RecordObservation => {}
            Self::CompanyMandate | Self::BranchMandate => {
                for row in &contract.bindings {
                    read(&row.name, &["company_id"]);
                    if self == Self::BranchMandate {
                        read(&row.name, &["branch_id"]);
                    }
                }
                read("mandate", &MANDATE_FIELDS);
            }
            Self::BeginCount | Self::RecordCount => {
                let Some(count) = count else {
                    return fields;
                };
                read(
                    &count.subject,
                    &["status", &count.actor_field, &count.scope_field],
                );
                read(
                    &count.authority,
                    &[
                        &count.active_field,
                        &count.principal_field,
                        &count.issuer_field,
                        &count.authority_scope_field,
                    ],
                );
                if let Some(source) = &count.source {
                    for (from, to) in &source.key {
                        read(&source.binding, &[from]);
                        read(&count.subject, &[to]);
                    }
                    for row in &contract.bindings {
                        if row.mode == BindingMode::Produce {
                            read(&row.name, &[&source.measurement_field]);
                        }
                    }
                }
            }
        }
        fields
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CountBinding {
    pub subject: String,
    pub actor_field: String,
    pub authority: String,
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
