//! Compact `MetricIR`/`QuestionIR` admission checks over the admitted ontology.

pub mod compute;
mod markings;
pub use markings::{retained_metric_markings, retained_question_markings};
pub mod restate;

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::metric::{
    DimensionPath, FreshnessPolicy, MeasureAggregate, MetricAdditivity, MetricCurrency,
    MetricDefinition, MetricFilter, MetricType, Reaggregate,
};
use norn_ir::{PropertyType, QuestionIR, TimezonePolicy};

use crate::entity_instance::EffectiveCatalog;
use crate::property_types::error;
use crate::{Diagnostic, Span};

/// Stable diagnostic codes for `MetricIR`/`QuestionIR` admission.
pub mod codes {
    /// Numeric types without an explicit aggregation contract fail closed.
    pub const UNDECLARED_ADDITIVITY: &str = "metric.validation.undeclared_additivity";
    /// Ratios must be recomputed from operand sums, never aggregated as scalars.
    pub const RATIO_AGGREGATION: &str = "metric.validation.ratio_aggregation";
    /// Calculation semantics outside the admitted pure checker profile.
    pub const UNSUPPORTED_SEMANTICS: &str = "metric.validation.unsupported_semantics";
    /// Norn policy values must be explicit and valid.
    pub const INVALID_POLICY: &str = "metric.validation.invalid_policy";
    /// Metric currency must match the amount type's authoritative currency source.
    pub const CURRENCY_SOURCE_MISMATCH: &str = "metric.validation.currency_source_mismatch";
    /// Currency and rate inputs require total paths.
    pub const PARTIAL_PATH: &str = "metric.validation.partial_path";
    /// Overlapping fan-out buckets cannot be rolled up as scalars.
    pub const FAN_OUT_ROLLUP: &str = "question.validation.fan_out_rollup";
    /// Metric names must be dotted lower-case identifiers.
    pub const INVALID_NAME: &str = "metric.validation.invalid_name";
    /// Metric names must be unique.
    pub const DUPLICATE_METRIC: &str = "metric.validation.duplicate_metric";
    /// Metrics require an explicit non-blank owner.
    pub const INVALID_OWNER: &str = "metric.validation.invalid_owner";
    /// The referenced metric does not exist.
    pub const UNKNOWN_METRIC: &str = "metric.validation.unknown_metric";
    /// Ratio metrics must not form cycles.
    pub const METRIC_CYCLE: &str = "metric.validation.cycle";
    /// The named object type or property does not exist or is unavailable.
    pub const UNKNOWN_OBJECT_TYPE: &str = "metric.validation.unknown_object_type";
    /// The measure expression does not fit its aggregate or property type.
    pub const INVALID_MEASURE: &str = "metric.validation.invalid_measure";
    /// The additivity declaration disagrees with the property or aggregate.
    pub const INVALID_ADDITIVITY: &str = "metric.validation.invalid_additivity";
    /// The time dimension is missing or not temporal.
    pub const INVALID_TIME: &str = "metric.validation.invalid_time";
    /// A dimension or filter path does not resolve on the measured object type.
    pub const INVALID_DIMENSION: &str = "metric.validation.invalid_dimension";
    /// A path traverses a link outside the admitted profile.
    pub const LINKED_PATH: &str = "metric.validation.linked_path";
    /// A path traverses a to-many link, fanning out the measure.
    pub const FAN_OUT: &str = "metric.validation.fan_out";
    /// Grain mismatch between metric and question or operands.
    pub const GRAIN_MISMATCH: &str = "metric.validation.grain_mismatch";
}

#[derive(Debug, Clone)]
pub(super) struct BoundMetric {
    pub(super) name: String,
    pub(super) measure: BoundMeasure,
    pub(super) additivity: MetricAdditivity,
    pub(super) time_dimension: DimensionPath,
    pub(super) default_filters: Vec<MetricFilter>,
    pub(super) snapshot: bool,
    pub(super) snapshot_groupings: Vec<DimensionPath>,
    pub(super) currency: Option<MetricCurrency>,
    pub(super) owner: String,
}

#[derive(Debug, Clone)]
pub(super) enum BoundMeasure {
    Property {
        object_type: norn_ir::ObjectTypeName,
        aggregate: MeasureAggregate,
        property: Option<norn_ir::PropertyId>,
    },
    Ratio {
        numerator: String,
        denominator: String,
    },
}

/// Check standalone metric and question definitions against an admitted ontology.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "single-pass metric and question validation keeps span pointers together"
)]
pub fn check_metrics_and_questions(
    definitions: &[MetricDefinition],
    questions: &[QuestionIR],
    catalog: &EffectiveCatalog,
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut bound: BTreeMap<&str, BoundMetric> = BTreeMap::new();
    for (index, def) in definitions.iter().enumerate() {
        let base = format!("/metrics/{index}");
        if !valid_metric_name(&def.name) {
            out.push(error(
                codes::INVALID_NAME,
                format!("invalid metric name {:?}", def.name),
                Span::pointer(format!("{base}/name")),
            ));
        }
        if def.norn.owner.trim().is_empty() {
            out.push(error(
                codes::INVALID_OWNER,
                "metric owner must not be blank".into(),
                Span::pointer(format!("{base}/x-norn/owner")),
            ));
        }
        match bind_metric(def) {
            Ok(metric) => {
                if bound.insert(def.name.as_str(), metric).is_some() {
                    out.push(error(
                        codes::DUPLICATE_METRIC,
                        format!("duplicate metric {:?}", def.name),
                        Span::pointer(format!("{base}/name")),
                    ));
                }
            }
            Err((code, field)) => {
                out.push(error(
                    code,
                    format!("metric {:?} failed {code} at {field}", def.name),
                    Span::pointer(format!("{base}/{field}")),
                ));
            }
        }
    }

    for (index, def) in definitions.iter().enumerate() {
        let Some(metric) = bound.get(def.name.as_str()) else {
            continue;
        };
        let base = format!("/metrics/{index}");
        match &metric.measure {
            BoundMeasure::Property {
                object_type,
                property,
                ..
            } => {
                let Some(Ok(obj)) = catalog.object_type_named(object_type.as_str()) else {
                    out.push(error(
                        codes::UNKNOWN_OBJECT_TYPE,
                        format!("unknown object type {}", object_type.as_str()),
                        Span::pointer(format!("{base}/type_params/metric_aggregation_params")),
                    ));
                    continue;
                };
                if let Some(prop) = property
                    && !obj.properties.iter().any(|p| p.id == *prop)
                {
                    out.push(error(
                        codes::INVALID_MEASURE,
                        format!(
                            "unknown property {} on {}",
                            prop.as_str(),
                            object_type.as_str()
                        ),
                        Span::pointer(format!("{base}/type_params/expr")),
                    ));
                }
                if metric.time_dimension.links.is_empty() {
                    let is_temporal = obj
                        .properties
                        .iter()
                        .find(|p| p.id == metric.time_dimension.property)
                        .is_some_and(|p| {
                            matches!(
                                p.kind,
                                crate::entity_instance::EffectiveKind::Base(
                                    PropertyType::Date { .. } | PropertyType::Timestamp { .. }
                                )
                            )
                        });
                    if !is_temporal {
                        out.push(error(
                            codes::INVALID_TIME,
                            format!(
                                "time dimension {} is not a temporal property on {}",
                                metric.time_dimension.property.as_str(),
                                object_type.as_str()
                            ),
                            Span::pointer(format!("{base}/x-norn/timeDimension")),
                        ));
                    }
                }
            }
            BoundMeasure::Ratio {
                numerator,
                denominator,
            } => {
                for (slot, operand) in [("numerator", numerator), ("denominator", denominator)] {
                    if !bound.contains_key(operand.as_str()) {
                        out.push(error(
                            codes::UNKNOWN_METRIC,
                            format!("ratio operand {operand:?} is not declared"),
                            Span::pointer(format!("{base}/type_params/{slot}")),
                        ));
                    } else if operand == &def.name {
                        out.push(error(
                            codes::METRIC_CYCLE,
                            format!("metric {:?} references itself", def.name),
                            Span::pointer(format!("{base}/type_params/{slot}")),
                        ));
                    }
                }
            }
        }
        let _ = (
            &metric.additivity,
            &metric.default_filters,
            metric.snapshot,
            &metric.currency,
            &metric.owner,
        );
    }

    for (qi, question) in questions.iter().enumerate() {
        let base = format!("/questions/{qi}");
        for (mi, selection) in question.metrics.iter().enumerate() {
            if !bound.contains_key(selection.metric.as_str()) {
                out.push(error(
                    codes::UNKNOWN_METRIC,
                    format!("unknown metric {:?}", selection.metric),
                    Span::pointer(format!("{base}/metrics/{mi}/metric")),
                ));
            }
        }
    }
    out
}

/// Format a [`DimensionPath`] in `MetricFlow` dotted field notation.
#[must_use]
pub fn field_name(path: &DimensionPath) -> String {
    let mut parts: Vec<&str> = path.links.iter().map(norn_ir::LinkId::as_str).collect();
    parts.push(path.property.as_str());
    parts.join("__")
}

pub(crate) fn dimension_path(name: &str) -> DimensionPath {
    let mut parts: Vec<&str> = name.split("__").collect();
    let property = parts.pop().unwrap_or(name);
    DimensionPath {
        links: parts
            .into_iter()
            .map(|segment| norn_ir::LinkId(segment.to_owned()))
            .collect(),
        property: norn_ir::PropertyId(property.to_owned()),
    }
}

fn valid_metric_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').all(|seg| {
            let mut bytes = seg.bytes();
            bytes.next().is_some_and(|b| b.is_ascii_lowercase())
                && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn valid_utc(text: &str) -> bool {
    crate::object_types::valid_timestamp(text, TimezonePolicy::Utc)
}

#[allow(
    clippy::too_many_lines,
    reason = "single-pass MetricFlow binding with fail-closed policy checks"
)]
pub(super) fn bind_metric(
    definition: &MetricDefinition,
) -> Result<BoundMetric, (&'static str, &'static str)> {
    let p = &definition.type_params;
    let n = &definition.norn;
    if n.derived.is_some() {
        return Err((codes::INVALID_POLICY, "x-norn/derived"));
    }
    if n.authz.as_ref().is_some_and(|a| {
        a.action.trim().is_empty() || a.action.trim() != a.action || a.min_group_size.0 == 0
    }) {
        return Err((codes::INVALID_POLICY, "x-norn/authz"));
    }
    if n.freshness.as_ref().is_some_and(|f| match f {
        FreshnessPolicy::Live { max_age_ms } | FreshnessPolicy::Delayed { max_age_ms } => {
            max_age_ms.0 == 0
        }
        FreshnessPolicy::AsOf { at } => !valid_utc(at.as_str()),
    }) {
        return Err((codes::INVALID_POLICY, "x-norn/freshness"));
    }
    if definition.label.trim().is_empty() {
        return Err((codes::INVALID_MEASURE, "label"));
    }
    let mut additivity = n.additivity.clone();
    let (measure, time_dimension) = match definition.metric_type {
        MetricType::Simple => {
            let agg = p.metric_aggregation_params.as_ref().ok_or((
                codes::INVALID_MEASURE,
                "type_params/metric_aggregation_params",
            ))?;
            let time = n
                .time_dimension
                .clone()
                .unwrap_or_else(|| dimension_path(&agg.agg_time_dimension));
            if field_name(&time) != agg.agg_time_dimension {
                return Err((
                    codes::GRAIN_MISMATCH,
                    "type_params/metric_aggregation_params/agg_time_dimension",
                ));
            }
            if let Some(snapshot) = &agg.non_additive_dimension {
                if snapshot.name != agg.agg_time_dimension {
                    return Err((
                        codes::GRAIN_MISMATCH,
                        "type_params/metric_aggregation_params/non_additive_dimension/name",
                    ));
                }
                let unique: BTreeSet<_> = snapshot.window_groupings.iter().collect();
                if unique.len() != snapshot.window_groupings.len() {
                    return Err((
                        codes::INVALID_DIMENSION,
                        "type_params/metric_aggregation_params/non_additive_dimension/window_groupings",
                    ));
                }
                let expected = MetricAdditivity::SemiAdditive {
                    over: norn_ir::metric::AdditivityAxis::Time,
                    aggregate: match snapshot.window_choice {
                        norn_ir::metric::WindowChoice::Min => Reaggregate::First,
                        norn_ir::metric::WindowChoice::Max => Reaggregate::Last,
                    },
                };
                if additivity != expected {
                    return Err((codes::INVALID_ADDITIVITY, "x-norn/additivity"));
                }
                additivity = expected;
            }
            (
                BoundMeasure::Property {
                    object_type: agg.semantic_model.clone(),
                    aggregate: agg.agg,
                    property: p
                        .expr
                        .as_ref()
                        .filter(|expr| expr.as_str() != "*")
                        .map(|id| norn_ir::PropertyId(id.clone())),
                },
                time,
            )
        }
        MetricType::Ratio => (
            BoundMeasure::Ratio {
                numerator: p
                    .numerator
                    .clone()
                    .ok_or((codes::INVALID_MEASURE, "type_params/numerator"))?,
                denominator: p
                    .denominator
                    .clone()
                    .ok_or((codes::INVALID_MEASURE, "type_params/denominator"))?,
            },
            n.time_dimension
                .clone()
                .ok_or((codes::INVALID_TIME, "x-norn/timeDimension"))?,
        ),
        MetricType::Cumulative | MetricType::Derived | MetricType::Conversion => {
            return Err((codes::UNSUPPORTED_SEMANTICS, "type_params"));
        }
    };
    Ok(BoundMetric {
        name: definition.name.clone(),
        measure,
        additivity,
        time_dimension,
        default_filters: n.default_filters.clone(),
        snapshot: p
            .metric_aggregation_params
            .as_ref()
            .is_some_and(|p| p.non_additive_dimension.is_some()),
        snapshot_groupings: p
            .metric_aggregation_params
            .as_ref()
            .and_then(|p| p.non_additive_dimension.as_ref())
            .map_or_else(Vec::new, |snapshot| {
                snapshot
                    .window_groupings
                    .iter()
                    .map(|name| dimension_path(name))
                    .collect()
            }),
        currency: n.currency.clone(),
        owner: n.owner.clone(),
    })
}
