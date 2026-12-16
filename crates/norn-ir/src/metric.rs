#![doc = " Declarative BI metric interchange contracts for OSI 0.1.1 and Apache Ossie 0.2.0."]
#![doc = ""]
#![doc = " Paths are relative to each measure's object type. Units are inferred from"]
#![doc = " effective property types; money binds the separate ontology currency property."]

use schemars::{JsonSchema, Schema, schema_for};
use serde::{Deserialize, Serialize};

use crate::{
    IrVersion01, LinkId, ObjectTypeName, PropertyId, RuntimeValue, UtcTimestamp, WholeNumber,
};

#[doc = " A property reached by zero or more declared directional link roles."]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DimensionPath {
    #[doc = " Forward or inverse roles, in traversal order; empty means the root object."]
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<LinkId>,
    #[doc = " The terminal property."]
    pub property: PropertyId,
}

crate::members::ir_types! {
    #[doc = " A `MetricFlow` definition carried by the OSI DBT extension."]
    #[doc = " Norn-specific policy is isolated in `x-norn`."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricDefinition {
        #[doc = " Stable metric identifier."]
        pub name: String,
        #[doc = " Human-readable `MetricFlow` label."]
        pub label: String,
        #[doc = " How a person would name the metric in a sentence, for prompts and suggestions."]
        opt pub display: String,
        #[doc = " `MetricFlow` metric type."]
        #[serde(rename = "type")]
        pub metric_type: MetricType,
        #[doc = " Closure-free `MetricFlow` calculation parameters."]
        pub type_params: MetricTypeParams,
        #[doc = " Policies which do not belong to OSI or `MetricFlow`."]
        #[serde(rename = "x-norn")]
        pub norn: MetricNorn,
    }

    #[doc = " Standard `MetricFlow` metric metadata, without Norn policy."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricFlowMetric {
        #[doc = " Metric name."]
        pub name: String,
        #[doc = " Display label."]
        pub label: String,
        #[doc = " Calculation type."]
        #[serde(rename = "type")]
        pub metric_type: MetricType,
        #[doc = " Calculation parameters."]
        pub type_params: MetricTypeParams,
        #[doc = " Standard `MetricFlow` filter text, projected from exact bound predicates."]
        opt pub filter: String,
    }
}

#[doc = " `MetricFlow`'s five metric types; conversion means cohort conversion, not FX."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricType {
    #[doc = " Aggregate a measure."]
    Simple,
    #[doc = " Divide two bucket metrics."]
    Ratio,
    #[doc = " Accumulate a metric over a window."]
    Cumulative,
    #[doc = " Expression over named input metrics."]
    Derived,
    #[doc = " Cohort conversion calculation."]
    Conversion,
}

crate::members::ir_types! {
    #[doc = " `MetricFlow` calculation parameters. The checker enforces the fields for each type."]
    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricTypeParams {
        #[doc = " Stored property for a simple metric, or derived expression."]
        opt pub expr: String,
        #[doc = " Modern `MetricFlow` aggregate specification."]
        opt pub metric_aggregation_params: MetricAggregationParams,
        #[doc = " Numerator metric."]
        opt pub numerator: String,
        #[doc = " Denominator metric."]
        opt pub denominator: String,
        #[doc = " Derived metric inputs."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub metrics: Vec<MetricInput>,
        #[doc = " Cumulative parameters."]
        opt pub cumulative_type_params: CumulativeTypeParams,
        #[doc = " Conversion parameters."]
        opt pub conversion_type_params: ConversionTypeParams,
    }

    #[doc = " Aggregate parameters use `MetricFlow` field names."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricAggregationParams {
        #[doc = " Ontology-bound semantic model."]
        pub semantic_model: ObjectTypeName,
        #[doc = " Aggregate operator."]
        pub agg: MeasureAggregate,
        #[doc = " Generated scalar field name; directional ontology paths bind in `x-norn`."]
        pub agg_time_dimension: String,
        #[doc = " Snapshot dimension and series groupings."]
        opt pub non_additive_dimension: NonAdditiveDimension,
    }
}

#[doc = " `MetricFlow` snapshot metadata. Admission does not promise snapshot evaluation."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NonAdditiveDimension {
    #[doc = " Time dimension."]
    pub name: String,
    #[doc = " Choose the earliest/latest timestamp, rather than a min/max amount."]
    pub window_choice: WindowChoice,
    #[doc = " Snapshot series keys."]
    #[serde(default)]
    pub window_groupings: Vec<String>,
}

#[doc = " `MetricFlow` timestamp selection."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WindowChoice {
    #[doc = " Earliest timestamp."]
    Min,
    #[doc = " Latest timestamp."]
    Max,
}

crate::members::ir_types! {
    #[doc = " Named metric input in a derived calculation."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricInput {
        #[doc = " Metric name."]
        pub name: String,
        #[doc = " Expression alias."]
        opt pub alias: String,
    }

    #[doc = " `MetricFlow` cumulative window parameters."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct CumulativeTypeParams {
        #[doc = " Underlying metric."]
        pub metric: String,
        #[doc = " Rolling window, e.g. `7 days`."]
        opt pub window: String,
        #[doc = " Calendar grain to date."]
        opt pub grain_to_date: TimeGrain,
    }
}

#[doc = " `MetricFlow` cohort conversion parameters."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ConversionTypeParams {
    #[doc = " Base population metric."]
    pub base_metric: String,
    #[doc = " Converted population metric."]
    pub conversion_metric: String,
    #[doc = " Join entity."]
    pub entity: String,
    #[doc = " Allowed conversion interval."]
    pub window: String,
    #[doc = " Conversion count or rate."]
    pub calculation: ConversionCalculation,
}

#[doc = " Conversion outputs."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ConversionCalculation {
    #[doc = " Count converted entities."]
    Conversions,
    #[doc = " Converted entities divided by base entities."]
    ConversionRate,
}

crate::members::ir_types! {
    #[doc = " Norn policy extension. Units are derived from typed properties, never asserted here."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MetricNorn {
        #[doc = " Norn extension version."]
        pub ir_version: IrVersion01,
        #[doc = " Conservative scalar roll-up policy."]
        pub additivity: MetricAdditivity,
        #[doc = " Time binding for composite metrics; simple metrics use `agg_time_dimension`."]
        opt pub time_dimension: DimensionPath,
        #[doc = " Exact predicates applied before aggregation."]
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub default_filters: Vec<MetricFilter>,
        #[doc = " Optional FX conversion; authoritative currency comes from the amount type."]
        opt pub currency: MetricCurrency,
        #[doc = " Identity deduplication within each bucket."]
        opt pub safe_aggregation: SafeAggregation,
        #[doc = " Accountable owner."]
        pub owner: String,
        #[doc = " Certification does not grant access."]
        pub certified: bool,
        #[doc = " Explicit authorization and aggregate disclosure requirements."]
        opt pub authz: MetricAuthorization,
        #[doc = " Definition freshness requirement."]
        opt pub freshness: FreshnessPolicy,
        #[doc = " Generated inspection metadata, never an author assertion."]
        opt pub derived: MetricPropertySemantics,
        #[doc = " Maintenance hint only; no incremental engine is selected."]
        opt pub incremental: IncrementalHint,
    }

    #[doc = " Generated type semantics for inspecting a standalone metric file."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MetricPropertySemantics {
        #[doc = " Quantity unit of the underlying property; counts and ratios are dimensionless."]
        opt pub unit: crate::UnitRef,
        #[doc = " Authoritative source attached to a monetary decimal type."]
        opt pub currency_source: DimensionPath,
    }
}

#[doc = " Authorization remains a runtime boundary; checker admission never grants access."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MetricAuthorization {
    #[doc = " Named authorization action evaluated for the object population."]
    pub action: String,
    #[doc = " Minimum distinct objects allowed in disclosed buckets."]
    pub min_group_size: WholeNumber,
}

#[doc = " Declarative incremental hint."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum IncrementalHint {
    #[doc = " Recompute from the authorized object population."]
    Recompute,
    #[doc = " Request maintenance from cell-ledger changes."]
    LedgerDelta,
}

#[doc = " Base aggregate operators. Count without a property counts objects."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MeasureAggregate {
    #[doc = " Exact total."]
    Sum,
    #[doc = " Count objects or non-null property values."]
    Count,
    #[doc = " Minimum value."]
    Min,
    #[doc = " Maximum value."]
    Max,
    #[doc = " Arithmetic mean."]
    #[serde(rename = "average")]
    Avg,
    #[doc = " Count distinct property values."]
    CountDistinct,
}

#[doc = " Operators over already aggregated results."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Reaggregate {
    #[doc = " Total across admitted axes."]
    Sum,
    #[doc = " First value in time order."]
    First,
    #[doc = " Last value in time order."]
    Last,
    #[doc = " Minimum."]
    Min,
    #[doc = " Maximum."]
    Max,
}

#[doc = " The axis on which a metric is semi-additive."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdditivityAxis {
    #[doc = " The declared time dimension."]
    Time,
}

#[doc = " Algebraic contract for re-aggregation."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MetricAdditivity {
    #[doc = " Sum across any dimension, including time."]
    Additive,
    #[doc = " Sum across non-time axes; use the declared reduction along time."]
    SemiAdditive {
        #[doc = " Restricted axis."]
        over: AdditivityAxis,
        #[doc = " One of first/last/min/max; sum is rejected by the checker."]
        aggregate: Reaggregate,
    },
    #[doc = " Must be computed from underlying objects for each requested bucket."]
    NonAdditive,
}

#[doc = " A safe strategy for a to-many dimension path."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SafeAggregation {
    #[doc = " Deduplicate measure object identities within each output bucket, including"]
    #[doc = " combinations of multiple fan-out paths. Never deduplicate by measure value."]
    Symmetric,
}

crate::members::ir_types! {
    #[doc = " Currency binding; the amount itself remains an ontology decimal property."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    pub struct MetricCurrency {
        #[doc = " ISO 4217 registry property or a closed currency-code enum."]
        pub property: DimensionPath,
        #[doc = " Converts the amounts to one target currency."]
        opt pub conversion: CurrencyConversion,
    }
}

#[doc = " Explicit source-to-target conversion, before any aggregation."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrencyConversion {
    #[doc = " Target ISO 4217 code."]
    pub target: String,
    #[doc = " Dimensionless decimal rate (target units per source unit) at measure grain."]
    pub rate: DimensionPath,
}

#[doc = " Comparison operators for exact typed literals."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FilterOperator {
    #[doc = " Equality."]
    Eq,
    #[doc = " Inequality."]
    Ne,
    #[doc = " Less than."]
    Lt,
    #[doc = " Less than or equal."]
    Le,
    #[doc = " Greater than."]
    Gt,
    #[doc = " Greater than or equal."]
    Ge,
}

#[doc = " A predicate over a resolved property; numeric values retain exact decimals."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MetricFilter {
    #[doc = " Relative property path. To-many filters are existential predicates."]
    pub path: DimensionPath,
    #[doc = " Operator compatible with the property's type."]
    pub operator: FilterOperator,
    #[doc = " Exact runtime literal checked against the effective property contract."]
    pub value: RuntimeValue,
}

#[doc = " Calendar bucket grain."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeGrain {
    #[doc = " Day."]
    Day,
    #[doc = " Week."]
    Week,
    #[doc = " Month."]
    Month,
    #[doc = " Quarter."]
    Quarter,
    #[doc = " Year."]
    Year,
}

#[doc = " Declarative freshness requirement; it chooses no runtime."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum FreshnessPolicy {
    #[doc = " Live series with a bounded age in milliseconds."]
    Live {
        #[doc = " Positive age bound."]
        max_age_ms: WholeNumber,
    },
    #[doc = " Delayed series with a bounded age in milliseconds."]
    Delayed {
        #[doc = " Positive age bound."]
        max_age_ms: WholeNumber,
    },
    #[doc = " Reproducible historical view."]
    AsOf {
        #[doc = " UTC instant."]
        at: UtcTimestamp,
    },
}

#[doc = " JSON Schema for the standalone metric vocabulary."]
#[must_use]
pub fn metric_ir_schema() -> Schema {
    schema_for!(crate::osi::MetricIR)
}

#[doc = " JSON Schema for one named metric definition."]
#[must_use]
pub fn metric_definition_schema() -> Schema {
    schema_for!(MetricDefinition)
}

#[doc = " `MetricFlow`'s measure-based semantic model import surface."]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MetricFlowSemanticModel {
    #[doc = " Semantic model name."]
    pub name: String,
    #[doc = " Physical model reference, mapped to an ontology binding rather than executed."]
    pub model: String,
    #[doc = " Default aggregation time dimension."]
    #[serde(default)]
    pub defaults: MetricFlowDefaults,
    #[doc = " Primary, unique and foreign join entities."]
    #[serde(default)]
    pub entities: Vec<MetricFlowEntity>,
    #[doc = " Grouping and temporal dimensions."]
    #[serde(default)]
    pub dimensions: Vec<MetricFlowDimension>,
    #[doc = " Stored-property measures."]
    #[serde(default)]
    pub measures: Vec<MetricFlowMeasure>,
}

crate::members::ir_types! {
    #[doc = " `MetricFlow` semantic model defaults."]
    #[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricFlowDefaults {
        #[doc = " Time dimension used unless a measure overrides it."]
        opt pub agg_time_dimension: String,
    }

    #[doc = " A `MetricFlow` measure imported with an ontology field binding."]
    #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricFlowMeasure {
        #[doc = " Measure name."]
        pub name: String,
        #[doc = " Aggregate."]
        pub agg: MeasureAggregate,
        #[doc = " Scalar expression, admitted only with a matching ontology binding."]
        pub expr: String,
        #[doc = " Time dimension override."]
        opt pub agg_time_dimension: String,
        #[doc = " Snapshot time and series keys."]
        opt pub non_additive_dimension: NonAdditiveDimension,
    }

    #[doc = " Join entity, never treated as an unchecked uniqueness assertion."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricFlowEntity {
        #[doc = " Join entity name."]
        pub name: String,
        #[doc = " Join cardinality role."]
        #[serde(rename = "type")]
        pub entity_type: MetricFlowEntityType,
        #[doc = " Bound key or link role expression."]
        opt pub expr: String,
    }
}

#[doc = " `MetricFlow` entity types."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricFlowEntityType {
    #[doc = " Preferred row identity."]
    Primary,
    #[doc = " Unique key."]
    Unique,
    #[doc = " Non-unique foreign key."]
    Foreign,
    #[doc = " Natural business identity."]
    Natural,
}

crate::members::ir_types! {
    #[doc = " `MetricFlow` grouping dimension."]
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct MetricFlowDimension {
        #[doc = " Dimension name."]
        pub name: String,
        #[doc = " Categorical or time."]
        #[serde(rename = "type")]
        pub dimension_type: MetricFlowDimensionType,
        #[doc = " Bound ontology field expression."]
        opt pub expr: String,
        #[doc = " Time granularity for temporal dimensions."]
        opt pub type_params: MetricFlowDimensionParams,
    }
}

#[doc = " `MetricFlow` dimension categories."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricFlowDimensionType {
    #[doc = " Scalar grouping dimension."]
    Categorical,
    #[doc = " Calendar grouping dimension."]
    Time,
}

#[doc = " `MetricFlow` time dimension parameters."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MetricFlowDimensionParams {
    #[doc = " Declared time granularity."]
    pub time_granularity: TimeGrain,
}
