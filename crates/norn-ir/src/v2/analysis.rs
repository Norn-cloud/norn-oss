use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::entity_v2::property::{DecimalLiteral, UnitRef};

pub const ANALYSIS_FORMAT: &str = "norn.analysis/1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AnalysisGoal {
    Optimise(OptimiseGoal),
    Forecast(ForecastGoal),
    Unusual(UnusualGoal),
    Variance(VarianceGoal),
    HowLong(HowLongGoal),
    Process(ProcessGoal),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "from",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Amount {
    Column { column: String },
    Value { value: DecimalLiteral },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "of",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Term {
    Choice { per_unit: Amount },
    Change { per_unit: DecimalLiteral },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Direction {
    Minimise,
    Maximise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Aim {
    pub name: String,
    pub direction: Direction,
    pub terms: Vec<Term>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Sense {
    AtMost,
    AtLeast,
    Exactly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "over",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Scope {
    All,
    Matching { column: String, equals: String },
    EachRow,
    EachGroup { column: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Limit {
    pub name: String,
    pub scope: Scope,
    pub terms: Vec<Term>,
    pub sense: Sense,
    pub amount: Amount,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Choices {
    pub min: Amount,
    pub max: Amount,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_change: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OptimiseGoal {
    pub population: String,
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub choices: Choices,
    pub aim: Aim,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trade_off: Option<Aim>,
    pub limits: Vec<Limit>,
    pub max_steps: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForecastGoal {
    pub population: String,
    pub period: String,
    pub measure: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_at: Option<String>,
    pub through: i32,
    pub season: u16,
    pub horizon: u16,
    pub min_inside_bps: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnusualGoal {
    pub population: String,
    pub key: String,
    pub measure: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub sensitivity_tenths: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PriceQuantity {
    pub price: String,
    pub quantity: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "of",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Compared {
    Total {
        before: String,
        after: String,
    },
    PriceQuantity {
        before: PriceQuantity,
        after: PriceQuantity,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VarianceGoal {
    pub population: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub compared: Compared,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HowLongGoal {
    pub population: String,
    pub key: String,
    pub started: String,
    pub ended: String,
    pub through: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProcessGoal {
    pub population: String,
    pub lifecycle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_ms: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum AnalysisBlocker {
    InvalidGoal,
    PopulationMismatch,
    MissingColumn,
    MissingCurrency,
    MixedUnits,
    MixedCurrencies,
    InvalidValue,
    DuplicateKey,
    IncompleteRows,
    TooLittleHistory,
    MissingPeriod,
    TimeLeakage,
    WorseThanSimple,
    UnreliableRange,
    NothingFits,
    StepLimit,
    TooLarge,
    HistoryUnavailable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Measured {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<UnitRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Standing {
    Proved,
    Found,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Chosen {
    pub key: String,
    pub row: u32,
    pub value: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitUse {
    pub limit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub used: DecimalLiteral,
    pub amount: DecimalLiteral,
    pub tight: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanOption {
    pub index: u16,
    pub status: Standing,
    pub aim: DecimalLiteral,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trade_off: Option<DecimalLiteral>,
    pub choices: Vec<Chosen>,
    pub limits: Vec<LimitUse>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Relaxation {
    pub limit: String,
    pub by: DecimalLiteral,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<DecimalLiteral>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<DecimalLiteral>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConflictStatus {
    Proved,
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptimiseResult {
    pub options: Vec<PlanOption>,
    pub conflicts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conflict_status: Option<ConflictStatus>,
    pub relax: Vec<Relaxation>,
    pub steps: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker: Option<AnalysisBlocker>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ForecastModel {
    Simple,
    RecentAverage,
    SeasonalMedian,
    SeasonalDrift,
    SmoothedSlow,
    SmoothedFast,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Observed {
    pub period: i32,
    pub row: u32,
    pub actual: DecimalLiteral,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForecastPoint {
    pub period: i32,
    pub low: DecimalLiteral,
    pub mid: DecimalLiteral,
    pub high: DecimalLiteral,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForecastError {
    pub model: DecimalLiteral,
    pub simple: DecimalLiteral,
    pub tested: u32,
    pub inside_range: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HistoryBasis {
    AsCorrected,
    KnownAt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForecastResult {
    #[serde(flatten)]
    pub measured: Measured,
    pub through: i32,
    pub model: ForecastModel,
    pub history: Vec<Observed>,
    pub history_basis: HistoryBasis,
    pub chosen_on: [i32; 2],
    pub tested_on: [i32; 2],
    pub points: Vec<ForecastPoint>,
    pub error: ForecastError,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocker: Option<AnalysisBlocker>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnusualRow {
    pub key: String,
    pub row: u32,
    pub actual: DecimalLiteral,
    pub expected_low: DecimalLiteral,
    pub expected_high: DecimalLiteral,
    pub unusual: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnusualResult {
    #[serde(flatten)]
    pub measured: Measured,
    pub rows: Vec<UnusualRow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordRef {
    #[serde(rename = "type")]
    pub object_type: String,
    pub id: String,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Contribution {
    pub field: String,
    pub value: String,
    pub delta: DecimalLiteral,
    pub rows: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceQuantitySplit {
    pub price: DecimalLiteral,
    pub quantity: DecimalLiteral,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VarianceResult {
    #[serde(flatten)]
    pub measured: Measured,
    pub before: DecimalLiteral,
    pub after: DecimalLiteral,
    pub delta: DecimalLiteral,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub split: Option<PriceQuantitySplit>,
    pub contributions: Vec<Contribution>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StillOpen {
    pub after: u32,
    pub at_risk: u32,
    pub ended: u32,
    pub open_bps: u16,
    pub low_bps: u16,
    pub high_bps: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HowLongResult {
    pub cases: u32,
    pub unfinished: u32,
    pub half_done_after: Option<u32>,
    pub curve: Vec<StillOpen>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Spread {
    pub p50: String,
    pub p90: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessStep {
    pub id: String,
    pub action_id: Option<String>,
    pub state: Option<String>,
    pub cases: u32,
    pub visits: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessMove {
    pub from: String,
    pub to: String,
    pub cases: u32,
    pub times: u32,
    pub wait_ms: Spread,
    pub back: bool,
    pub declared: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessPath {
    pub id: String,
    pub steps: Vec<String>,
    pub cases: u32,
    pub duration_ms: Spread,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessResult {
    pub case_type: String,
    pub min_group: u16,
    pub steps: Vec<ProcessStep>,
    pub moves: Vec<ProcessMove>,
    pub paths: Vec<ProcessPath>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AnalysisResult {
    Optimise(OptimiseResult),
    Forecast(ForecastResult),
    Unusual(UnusualResult),
    Variance(VarianceResult),
    HowLong(HowLongResult),
    Process(ProcessResult),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub view_id: String,
    pub object_type: String,
    pub snapshot_version: String,
    pub definitions: String,
    pub fields: Vec<String>,
    pub row_count: u32,
    pub rows_digest: String,
    pub rows_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records: Option<Vec<RecordRef>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Coverage {
    VisibleRows,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessLimits {
    pub actor: String,
    pub scope: String,
    pub coverage: Coverage,
    pub field_markings: BTreeMap<String, Vec<String>>,
    pub reveal_purposes: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Method {
    pub name: String,
    pub version: u32,
    pub estimate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Lineage {
    pub sources: Vec<Source>,
    pub method: Method,
    pub assumptions: AnalysisGoal,
    pub access: AccessLimits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisCertificate {
    pub format: String,
    pub certificate_id: String,
    pub lineage: Lineage,
    pub blocker: Option<AnalysisBlocker>,
    pub result: Option<AnalysisResult>,
}
