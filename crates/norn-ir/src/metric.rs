//! Declarative dimension-path and metric contract types referenced by
//! `entity_v2::property` and pre-flight answerability checks.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{IrVersion01, LinkId, ObjectTypeName, PropertyId, RuntimeValue, UnitRef, WholeNumber};

/// Property traversal path naming a dynamic currency or unit source.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DimensionPath {
    /// Forward or inverse roles, in traversal order; empty means the root object.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LinkId>,
    /// The terminal property.
    pub property: PropertyId,
}

crate::members::ir_types! {
    /// A declarative metric definition with Norn policy isolated in `x-norn`.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricDefinition {
        /// Stable metric identifier.
        pub name: String,
        /// Human-readable metric label.
        pub label: String,
        /// Optional human sentence display name.
        opt pub display: String,
        /// Calculation kind.
        #[serde(rename = "type")]
        pub metric_type: MetricType,
        /// Closure-free calculation parameters.
        pub type_params: MetricTypeParams,
        /// Norn-specific semantic and governance policies.
        #[serde(rename = "x-norn")]
        pub norn: MetricNorn,
    }
}

/// The five metric calculation kinds; conversion means cohort conversion, not FX.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricType {
    /// Aggregate a measure.
    Simple,
    /// Divide two bucket metrics.
    Ratio,
    /// Accumulate a metric over a window.
    Cumulative,
    /// Expression over named input metrics.
    Derived,
    /// Cohort conversion calculation.
    Conversion,
}

crate::members::ir_types! {
    /// Metric calculation parameters. The checker enforces the fields for each type.
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricTypeParams {
        /// Stored property for a simple metric, or derived expression.
        opt pub expr: String,
        /// Simple aggregate specification.
        opt pub metric_aggregation_params: MetricAggregationParams,
        /// Numerator metric.
        opt pub numerator: String,
        /// Denominator metric.
        opt pub denominator: String,
        /// Derived metric inputs.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub metrics: Vec<MetricInput>,
        /// Cumulative parameters.
        opt pub cumulative_type_params: CumulativeTypeParams,
        /// Conversion parameters.
        opt pub conversion_type_params: ConversionTypeParams,
    }

    /// Aggregate parameters for a simple metric.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricAggregationParams {
        /// Ontology-bound semantic model.
        pub semantic_model: ObjectTypeName,
        /// Aggregate operator.
        pub agg: MeasureAggregate,
        /// Generated scalar field name; directional ontology paths bind in `x-norn`.
        pub agg_time_dimension: String,
        /// Snapshot dimension and series groupings.
        opt pub non_additive_dimension: NonAdditiveDimension,
    }
}

/// Snapshot metadata for non-additive dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NonAdditiveDimension {
    /// Time dimension.
    pub name: String,
    /// Choose the earliest or latest timestamp, rather than a min/max amount.
    pub window_choice: WindowChoice,
    /// Snapshot series keys.
    #[serde(default)]
    pub window_groupings: Vec<String>,
}

/// Snapshot timestamp selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WindowChoice {
    /// Earliest timestamp.
    Min,
    /// Latest timestamp.
    Max,
}

crate::members::ir_types! {
    /// Named metric input in a derived calculation.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricInput {
        /// Metric name.
        pub name: String,
        /// Expression alias.
        opt pub alias: String,
    }

    /// Cumulative window parameters.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct CumulativeTypeParams {
        /// Underlying metric.
        pub metric: String,
        /// Rolling window, e.g. `7 days`.
        opt pub window: String,
        /// Calendar grain to date.
        opt pub grain_to_date: TimeGrain,
    }
}

/// Cohort conversion parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversionTypeParams {
    /// Base population metric.
    pub base_metric: String,
    /// Converted population metric.
    pub conversion_metric: String,
    /// Join entity.
    pub entity: String,
    /// Allowed conversion interval.
    pub window: String,
    /// Conversion count or rate.
    pub calculation: ConversionCalculation,
}

/// Conversion outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConversionCalculation {
    /// Count converted entities.
    Conversions,
    /// Converted entities divided by base entities.
    ConversionRate,
}

crate::members::ir_types! {
    /// Norn policy extension. Units are derived from typed properties, never asserted here.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MetricNorn {
        /// Norn extension version.
        pub ir_version: IrVersion01,
        /// Conservative scalar roll-up policy.
        pub additivity: MetricAdditivity,
        /// Time binding for composite metrics; simple metrics use `agg_time_dimension`.
        opt pub time_dimension: DimensionPath,
        /// Exact predicates applied before aggregation.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub default_filters: Vec<MetricFilter>,
        /// Optional FX conversion; authoritative currency comes from the amount type.
        opt pub currency: MetricCurrency,
        /// Identity deduplication within each bucket.
        opt pub safe_aggregation: SafeAggregation,
        /// Accountable owner.
        pub owner: String,
        /// Certification does not grant access.
        pub certified: bool,
        /// Explicit authorization and aggregate disclosure requirements.
        opt pub authz: MetricAuthorization,
        /// Generated inspection metadata, never an author assertion.
        opt pub derived: MetricPropertySemantics,
        /// Maintenance hint only; no incremental engine is selected.
        opt pub incremental: IncrementalHint,
    }

    /// Generated type semantics for inspecting a standalone metric file.
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MetricPropertySemantics {
        /// Quantity unit of the underlying property; counts and ratios are dimensionless.
        opt pub unit: UnitRef,
        /// Authoritative source attached to a monetary decimal type.
        opt pub currency_source: DimensionPath,
    }
}

/// Authorization remains a runtime boundary; checker admission never grants access.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MetricAuthorization {
    /// Named authorization action evaluated for the object population.
    pub action: String,
    /// Minimum distinct objects allowed in disclosed buckets.
    pub min_group_size: WholeNumber,
}

/// Declarative incremental hint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IncrementalHint {
    /// Recompute from the authorized object population.
    Recompute,
    /// Request maintenance from cell-ledger changes.
    LedgerDelta,
}

/// Base aggregate operators. Count without a property counts objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MeasureAggregate {
    /// Exact total.
    Sum,
    /// Count objects or non-null property values.
    Count,
    /// Minimum value.
    Min,
    /// Maximum value.
    Max,
    /// Arithmetic mean.
    #[serde(rename = "average")]
    Avg,
    /// Count distinct property values.
    CountDistinct,
}

/// Operators over already aggregated results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reaggregate {
    /// Total across admitted axes.
    Sum,
    /// First value in time order.
    First,
    /// Last value in time order.
    Last,
    /// Minimum.
    Min,
    /// Maximum.
    Max,
}

/// The axis on which a metric is semi-additive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdditivityAxis {
    /// The declared time dimension.
    Time,
}

/// Algebraic contract for re-aggregation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MetricAdditivity {
    /// Sum across any dimension, including time.
    Additive,
    /// Sum across non-time axes; use the declared reduction along time.
    SemiAdditive {
        /// Restricted axis.
        over: AdditivityAxis,
        /// One of first/last/min/max; sum is rejected by the checker.
        aggregate: Reaggregate,
    },
    /// Must be computed from underlying objects for each requested bucket.
    NonAdditive,
}

/// A safe strategy for a to-many dimension path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafeAggregation {
    /// Deduplicate measure object identities within each output bucket, including
    /// combinations of multiple fan-out paths. Never deduplicate by measure value.
    Symmetric,
}

crate::members::ir_types! {
    /// Currency binding; the amount itself remains an ontology decimal property.
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MetricCurrency {
        /// ISO 4217 registry property or a closed currency-code enum.
        pub property: DimensionPath,
        /// Converts the amounts to one target currency. Without it, amounts whose currency is not a single code aggregate per currency.
        opt pub conversion: CurrencyConversion,
    }
}

/// Explicit source-to-target conversion, before any aggregation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrencyConversion {
    /// Target ISO 4217 code.
    pub target: String,
    /// Dimensionless decimal rate (target units per source unit) at measure grain.
    pub rate: DimensionPath,
}

/// Comparison operators for exact typed literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterOperator {
    /// Equality.
    Eq,
    /// Inequality.
    Ne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
}

/// A predicate over a resolved property; numeric values retain exact decimals.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MetricFilter {
    /// Relative property path. To-many filters are existential predicates.
    pub path: DimensionPath,
    /// Operator compatible with the property's type.
    pub operator: FilterOperator,
    /// Exact runtime literal checked against the effective property contract.
    pub value: RuntimeValue,
}

/// Calendar bucket grain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeGrain {
    /// Day.
    Day,
    /// Week.
    Week,
    /// Month.
    Month,
    /// Quarter.
    Quarter,
    /// Year.
    Year,
}
