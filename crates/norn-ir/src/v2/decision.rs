use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Recourse {
    pub after: u16,
    pub at_least: u32,
    pub units: Vec<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CapacityGoal {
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
