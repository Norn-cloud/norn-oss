//! Compact deterministic restatement of questions and dashboards for sign-off.

use std::fmt;

use norn_ir::RuntimeValue;
use norn_ir::metric::{
    CalendarPolicy, DimensionPath, FilterOperator, FreshnessPolicy, MetricDefinition, MetricFilter,
    MetricType, QuestionIR, QuestionMetric, QuestionTimeWindow, TimeGrain,
};
use sha2::{Digest, Sha256};

/// Why a question or dashboard cannot be restated.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RestateError {
    /// The question selects a metric the declarations do not hold.
    UnknownMetric(String),
    /// A ratio metric names a numerator or denominator the declarations do not hold.
    UnknownOperand {
        /// The ratio metric.
        metric: String,
        /// The missing operand.
        operand: String,
    },
    /// A dashboard payload that is not `{title, tiles: [{title, question}]}`.
    Dashboard(String),
    /// A timestamp that is not valid UTC RFC 3339.
    Timestamp(String),
    /// A filter value with no canonical form.
    Value(String),
    /// An inline calculation.
    Inline(String),
}

impl fmt::Display for RestateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownMetric(metric) => write!(f, "no declared metric {metric}"),
            Self::UnknownOperand { metric, operand } => {
                write!(f, "ratio metric {metric} names undeclared metric {operand}")
            }
            Self::Dashboard(detail) => write!(f, "not a dashboard: {detail}"),
            Self::Timestamp(timestamp) => write!(f, "not a UTC timestamp: {timestamp}"),
            Self::Value(detail) => write!(f, "not a canonical value: {detail}"),
            Self::Inline(metric) => {
                write!(f, "inline calculation {metric} has no restatement")
            }
        }
    }
}

impl std::error::Error for RestateError {}

fn path_words(path: &DimensionPath) -> String {
    let mut parts: Vec<&str> = path.links.iter().map(norn_ir::LinkId::as_str).collect();
    parts.push(path.property.as_str());
    parts.join(".")
}

fn op_words(op: FilterOperator) -> &'static str {
    match op {
        FilterOperator::Eq => "=",
        FilterOperator::Ne => "!=",
        FilterOperator::Lt => "<",
        FilterOperator::Le => "<=",
        FilterOperator::Gt => ">",
        FilterOperator::Ge => ">=",
    }
}

fn grain_words(grain: TimeGrain) -> &'static str {
    match grain {
        TimeGrain::Day => "day",
        TimeGrain::Week => "week",
        TimeGrain::Month => "month",
        TimeGrain::Quarter => "quarter",
        TimeGrain::Year => "year",
    }
}

fn filter_words(filter: &MetricFilter) -> Result<String, RestateError> {
    let value = norn_canonical::canonical_json_of(&filter.value)
        .map_err(|e| RestateError::Value(e.to_string()))?;
    let text = String::from_utf8(value).map_err(|e| RestateError::Value(e.to_string()))?;
    Ok(format!(
        "{} {} {text}",
        path_words(&filter.path),
        op_words(filter.operator)
    ))
}

fn measure_words(
    metrics: &[MetricDefinition],
    selection: &QuestionMetric,
) -> Result<String, RestateError> {
    let def = metrics
        .iter()
        .find(|m| m.name == selection.metric)
        .ok_or_else(|| RestateError::UnknownMetric(selection.metric.clone()))?;
    if def.metric_type == MetricType::Ratio {
        for operand in [
            def.type_params.numerator.as_deref(),
            def.type_params.denominator.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            if !metrics.iter().any(|m| m.name == operand) {
                return Err(RestateError::UnknownOperand {
                    metric: def.name.clone(),
                    operand: operand.to_owned(),
                });
            }
        }
    }
    Ok(format!("{} ({})", def.label, def.name))
}

/// Restate a question's time window deterministically.
pub fn window_words(window: &QuestionTimeWindow) -> Result<String, RestateError> {
    fn check_ts(ts: &str) -> Result<&str, RestateError> {
        if crate::object_types::valid_timestamp(ts, norn_ir::TimezonePolicy::Utc) {
            Ok(ts)
        } else {
            Err(RestateError::Timestamp(ts.to_owned()))
        }
    }
    Ok(format!(
        "from {} to {}",
        check_ts(window.start.as_str())?,
        check_ts(window.end.as_str())?
    ))
}

/// Restate a question into canonical plain text for sign-off hashing.
pub fn restate_question(
    question: &QuestionIR,
    metrics: &[MetricDefinition],
) -> Result<String, RestateError> {
    let CalendarPolicy::IsoUtc = question.calendar;
    let measures = question
        .metrics
        .iter()
        .map(|s| measure_words(metrics, s))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let dims = question
        .dimensions
        .iter()
        .map(|d| match d.grain {
            Some(g) => format!("{}({})", grain_words(g), path_words(&d.path)),
            None => path_words(&d.path),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let filters = question
        .filters
        .iter()
        .map(filter_words)
        .collect::<Result<Vec<_>, _>>()?
        .join(" and ");
    let freshness = match &question.freshness {
        FreshnessPolicy::Live { max_age_ms } => format!("live<={}ms", max_age_ms.0),
        FreshnessPolicy::Delayed { max_age_ms } => format!("delayed<={}ms", max_age_ms.0),
        FreshnessPolicy::AsOf { at } => format!("as_of({})", at.as_str()),
    };
    let mut parts = vec![
        format!("measures=[{measures}]"),
        format!("dims=[{dims}]"),
        format!("window={}", window_words(&question.time_window)?),
        format!("freshness={freshness}"),
    ];
    if !filters.is_empty() {
        parts.push(format!("filters=[{filters}]"));
    }
    if let Some(cmp) = &question.comparison {
        let json = norn_canonical::canonical_json_of(cmp)
            .map_err(|e| RestateError::Value(e.to_string()))?;
        let text = String::from_utf8(json).map_err(|e| RestateError::Value(e.to_string()))?;
        parts.push(format!("comparison={text}"));
    }
    Ok(parts.join("; "))
}

/// Restate a dashboard payload into canonical plain text for sign-off hashing.
pub fn restate_dashboard(
    payload_json: &str,
    metrics: &[MetricDefinition],
) -> Result<String, RestateError> {
    let payload: serde_json::Value =
        serde_json::from_str(payload_json).map_err(|e| RestateError::Dashboard(e.to_string()))?;
    let title = payload
        .get("title")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| RestateError::Dashboard("no title".to_owned()))?;
    let tiles = payload
        .get("tiles")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| RestateError::Dashboard("no tiles array".to_owned()))?;
    let mut lines = vec![title.to_owned()];
    for (number, tile) in (1_usize..).zip(tiles) {
        let tile_title = tile
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Untitled question");
        let question: QuestionIR = tile
            .get("question")
            .cloned()
            .ok_or_else(|| RestateError::Dashboard(format!("tile {number} has no question")))
            .and_then(|value| {
                serde_json::from_value(value)
                    .map_err(|error| RestateError::Dashboard(format!("tile {number}: {error}")))
            })?;
        lines.push(format!(
            "{number}. {tile_title}: {}",
            restate_question(&question, metrics)?
        ));
    }
    Ok(lines.join("\n"))
}

/// Exact scale of a dashboard control decimal value.
#[must_use]
pub fn control_scale(scale: &RuntimeValue) -> Option<u32> {
    match scale {
        RuntimeValue::Number(d) => Some(d.scale()),
        RuntimeValue::Null
        | RuntimeValue::Bool(_)
        | RuntimeValue::String(_)
        | RuntimeValue::Array(_)
        | RuntimeValue::Object(_) => None,
    }
}

/// Lower-case hex SHA-256 of a restatement text.
#[must_use]
pub fn restatement_sha256(restatement: &str) -> String {
    format!("{:x}", Sha256::digest(restatement.as_bytes()))
}
