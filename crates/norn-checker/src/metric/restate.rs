//! Plain-words restatement of questions and dashboards for sign-off.
//! The wording is part of the signed contract ([`restatement_sha256`]).

use std::fmt;

use norn_ir::RuntimeValue;
use norn_ir::metric::{
    CalendarPolicy, DimensionPath, FilterOperator, FreshnessPolicy, MeasureAggregate,
    MetricDefinition, MetricFilter, MetricRollup, MetricType, QuestionComparison, QuestionIR,
    QuestionMetric, QuestionTimeWindow, Reaggregate, TimeGrain,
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
    /// A timestamp that is not `YYYY-MM-DDTHH:MM:SS[.f]Z`.
    Timestamp(String),
    /// A filter value with no canonical form.
    Value(String),
    /// An inline calculation (named by the metric it outputs).
    Inline(String),
}

impl fmt::Display for RestateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownMetric(m) => write!(f, "no declared metric {m}"),
            Self::UnknownOperand { metric, operand } => {
                write!(f, "ratio metric {metric} names undeclared metric {operand}")
            }
            Self::Dashboard(d) => write!(f, "not a dashboard: {d}"),
            Self::Timestamp(t) => write!(f, "not a UTC timestamp: {t}"),
            Self::Value(d) => write!(f, "not a canonical value: {d}"),
            Self::Inline(m) => write!(
                f,
                "inline calculation {m} has no restatement; select a declared metric"
            ),
        }
    }
}

impl std::error::Error for RestateError {}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn words(name: &str) -> String {
    name.replace('_', " ")
}

fn path_words(path: &DimensionPath) -> String {
    path.links
        .iter()
        .map(|l| words(l.as_str()))
        .chain(std::iter::once(words(path.property.as_str())))
        .collect::<Vec<_>>()
        .join("'s ")
}

fn operator_words(op: FilterOperator) -> &'static str {
    match op {
        FilterOperator::Eq => "is",
        FilterOperator::Ne => "is not",
        FilterOperator::Lt => "is below",
        FilterOperator::Le => "is at most",
        FilterOperator::Gt => "is above",
        FilterOperator::Ge => "is at least",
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

fn aggregate_words(agg: MeasureAggregate) -> &'static str {
    match agg {
        MeasureAggregate::Sum => "sum of",
        MeasureAggregate::Count => "count of",
        MeasureAggregate::CountDistinct => "count of distinct",
        MeasureAggregate::Min => "least",
        MeasureAggregate::Max => "greatest",
        MeasureAggregate::Avg => "average of",
    }
}

fn reaggregate_words(agg: Reaggregate) -> &'static str {
    match agg {
        Reaggregate::Sum => "total",
        Reaggregate::First => "first value",
        Reaggregate::Last => "last value",
        Reaggregate::Min => "least",
        Reaggregate::Max => "greatest",
    }
}

fn value_words(value: &RuntimeValue) -> Result<String, RestateError> {
    match value {
        RuntimeValue::Null => Ok("no value".to_owned()),
        RuntimeValue::Bool(flag) => Ok(flag.to_string()),
        RuntimeValue::Number(n) => Ok(n.canonical()),
        RuntimeValue::String(_) | RuntimeValue::Array(_) | RuntimeValue::Object(_) => {
            let bytes = value
                .canonical_json()
                .map_err(|e| RestateError::Value(e.to_string()))?;
            String::from_utf8(bytes).map_err(|e| RestateError::Value(e.to_string()))
        }
    }
}

fn metric<'a>(metrics: &'a [MetricDefinition], name: &str) -> Option<&'a MetricDefinition> {
    metrics.iter().find(|d| d.name == name)
}

fn declared_how(
    metrics: &[MetricDefinition],
    def: &MetricDefinition,
) -> Result<Option<String>, RestateError> {
    Ok(match def.metric_type {
        MetricType::Ratio => {
            let operand = |op: Option<&String>| -> Result<String, RestateError> {
                let op = op.map_or("", String::as_str);
                let decl = metric(metrics, op).ok_or_else(|| RestateError::UnknownOperand {
                    metric: def.name.clone(),
                    operand: op.to_owned(),
                })?;
                Ok(words(
                    decl.type_params.expr.as_deref().unwrap_or(&decl.label),
                ))
            };
            Some(format!(
                "{} ÷ {}",
                operand(def.type_params.numerator.as_ref())?,
                operand(def.type_params.denominator.as_ref())?
            ))
        }
        MetricType::Simple => {
            let agg = def
                .type_params
                .metric_aggregation_params
                .as_ref()
                .map_or(MeasureAggregate::Sum, |p| p.agg);
            let subject = def.type_params.expr.as_deref().unwrap_or(&def.label);
            Some(format!("{} {}", aggregate_words(agg), words(subject)))
        }
        MetricType::Cumulative | MetricType::Derived | MetricType::Conversion => None,
    })
}

fn rollup_words(rollup: &MetricRollup) -> String {
    let agg = reaggregate_words(rollup.aggregate);
    let across: Vec<_> = rollup.across.iter().map(path_words).collect();
    match (across.is_empty(), rollup.over_time) {
        (true, false) => format!("then the {agg}"),
        (true, true) => format!("then the {agg} over time"),
        (false, false) => format!("then the {agg} across {}", across.join(" and ")),
        (false, true) => format!(
            "then the {agg} across {} and over time",
            across.join(" and ")
        ),
    }
}

fn sentence_case(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

fn measure_words(
    metrics: &[MetricDefinition],
    selection: &QuestionMetric,
) -> Result<String, RestateError> {
    if selection.inline.is_some() {
        return Err(RestateError::Inline(selection.metric.clone()));
    }
    let def = metric(metrics, &selection.metric)
        .ok_or_else(|| RestateError::UnknownMetric(selection.metric.clone()))?;
    let label = def
        .display
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .map_or_else(|| def.label.clone(), sentence_case);
    Ok(
        match (
            declared_how(metrics, def)?,
            selection.reaggregate.as_ref().map(rollup_words),
        ) {
            (None, None) => label,
            (Some(how), None) => format!("{label} ({how})"),
            (None, Some(rollup)) => format!("{label} ({rollup})"),
            (Some(how), Some(rollup)) => format!("{label} ({how}; {rollup})"),
        },
    )
}

struct Instant<'a> {
    day: u32,
    month: &'static str,
    year: &'a str,
    time: Option<String>,
}

fn instant(timestamp: &str) -> Result<Instant<'_>, RestateError> {
    let malformed = || RestateError::Timestamp(timestamp.to_owned());
    let digits = |range: std::ops::Range<usize>| -> Result<&str, RestateError> {
        timestamp
            .get(range)
            .filter(|p| p.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(malformed)
    };
    let (year, month_s, day_s) = (digits(0..4)?, digits(5..7)?, digits(8..10)?);
    let (hour, minute, second) = (digits(11..13)?, digits(14..16)?, digits(17..19)?);
    if [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')]
        .iter()
        .any(|&(at, b)| timestamp.as_bytes().get(at) != Some(&b))
    {
        return Err(malformed());
    }
    let rest = timestamp.get(19..).ok_or_else(malformed)?;
    let fraction = match rest.strip_suffix('Z').ok_or_else(malformed)? {
        "" => "",
        dotted => dotted
            .strip_prefix('.')
            .filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(malformed)?
            .trim_end_matches('0'),
    };
    let month = month_s
        .parse::<usize>()
        .ok()
        .and_then(|m| m.checked_sub(1))
        .and_then(|i| MONTHS.get(i))
        .ok_or_else(malformed)?;
    let day: u32 = day_s.parse().ok().ok_or_else(malformed)?;
    let time = match (second, fraction) {
        ("00", "") if hour == "00" && minute == "00" => None,
        ("00", "") => Some(format!("{hour}:{minute}")),
        (_, "") => Some(format!("{hour}:{minute}:{second}")),
        _ => Some(format!("{hour}:{minute}:{second}.{fraction}")),
    };
    Ok(Instant {
        day,
        month,
        year,
        time,
    })
}

impl Instant<'_> {
    fn full(&self, with_time: bool) -> String {
        let date = format!("{} {} {}", self.day, self.month, self.year);
        match (&self.time, with_time) {
            (Some(t), _) => format!("{date} {t}"),
            (None, true) => format!("{date} 00:00"),
            (None, false) => date,
        }
    }
}

/// A half-open window in words.
///
/// # Errors
/// A bound that is not a UTC timestamp.
pub fn window_words(window: &QuestionTimeWindow) -> Result<String, RestateError> {
    let (start, end) = (
        instant(window.start.as_str())?,
        instant(window.end.as_str())?,
    );
    if start.time.is_none() && end.time.is_none() {
        let start_year = if start.year == end.year {
            String::new()
        } else {
            format!(" {}", start.year)
        };
        return Ok(format!(
            "from {} {}{start_year} to {} {} {} ({} {} not included)",
            start.day, start.month, end.day, end.month, end.year, end.day, end.month
        ));
    }
    let end_words = end.full(true);
    Ok(format!(
        "from {} to {end_words} UTC ({end_words} not included)",
        start.full(true)
    ))
}

fn age_words(ms: u64) -> String {
    match (ms.checked_rem(1000), ms.checked_div(1000)) {
        (Some(0), Some(1)) => "1 second".to_owned(),
        (Some(0), Some(s)) => format!("{s} seconds"),
        _ => format!("{ms} ms"),
    }
}

fn freshness_words(freshness: &FreshnessPolicy) -> Result<String, RestateError> {
    Ok(match freshness {
        FreshnessPolicy::Live { max_age_ms } => {
            format!("live data at most {} old", age_words(max_age_ms.0))
        }
        FreshnessPolicy::Delayed { max_age_ms } => {
            format!("delayed data at most {} old", age_words(max_age_ms.0))
        }
        FreshnessPolicy::AsOf { at } => {
            format!("data as of {} UTC", instant(at.as_str())?.full(true))
        }
    })
}

fn comparison_words(comparison: &QuestionComparison) -> String {
    let (kind, question, mapping) = match comparison {
        QuestionComparison::PreviousPeriod => return "compared with the period before".to_owned(),
        QuestionComparison::Plan { question, mapping } => ("plan", question, mapping),
        QuestionComparison::Forecast { question, mapping } => ("forecast", question, mapping),
    };
    let matching = if mapping.is_empty() {
        String::new()
    } else {
        let pairs: Vec<_> = mapping
            .iter()
            .map(|p| format!("{} to {}", p.metric, p.reference_metric))
            .collect();
        format!(" (matching {})", pairs.join(" and "))
    };
    format!("compared with the {kind} in question {question}{matching}")
}

fn conditions_words(filters: &[MetricFilter]) -> Result<String, RestateError> {
    Ok(filters
        .iter()
        .map(|f| {
            Ok(format!(
                "{} {} {}",
                path_words(&f.path),
                operator_words(f.operator),
                value_words(&f.value)?
            ))
        })
        .collect::<Result<Vec<_>, RestateError>>()?
        .join(" and "))
}

fn population_words(question: &QuestionIR) -> String {
    let object_set = question.object_set.as_str();
    let (ns, ty) = object_set.rsplit_once('.').unwrap_or(("", object_set));
    let start = if ns.is_empty() {
        format!("{} records", words(ty))
    } else {
        format!("{} {} records", words(ns), words(ty))
    };
    if question.search_around.is_empty() {
        start
    } else {
        let links: Vec<_> = question
            .search_around
            .iter()
            .map(|l| words(l.as_str()))
            .collect();
        format!(
            "the records reached from {start} through {}",
            links.join(" then ")
        )
    }
}

/// The question in plain words, from its IR and the metric declarations it was admitted with.
///
/// # Errors
/// Undeclared metric or ratio operand, inline calculation, invalid timestamp or value.
pub fn restate_question(
    question: &QuestionIR,
    metrics: &[MetricDefinition],
) -> Result<String, RestateError> {
    let CalendarPolicy::IsoUtc = question.calendar;
    let measures = question
        .metrics
        .iter()
        .map(|s| measure_words(metrics, s))
        .collect::<Result<Vec<_>, _>>()?;
    let measures = if measures.is_empty() {
        "No measure".to_owned()
    } else {
        measures.join(" and ")
    };
    let grouping = if question.dimensions.is_empty() {
        "in total".to_owned()
    } else {
        question
            .dimensions
            .iter()
            .map(|d| {
                let path = path_words(&d.path);
                match d.grain {
                    Some(g) => format!("by {} of {path}", grain_words(g)),
                    None => format!("by {path}"),
                }
            })
            .collect::<Vec<_>>()
            .join(" and ")
    };
    let mut parts = vec![
        format!("{measures} of {}", population_words(question)),
        grouping,
    ];
    if !question.filters.is_empty() {
        parts.push(format!("where {}", conditions_words(&question.filters)?));
    }
    parts.push(window_words(&question.time_window)?);
    parts.push(freshness_words(&question.freshness)?);
    if let Some(cmp) = &question.comparison {
        parts.push(comparison_words(cmp));
    }
    Ok(parts.join(", "))
}

/// A dashboard in plain words: title, optional origin, numbered tiles, and numbered controls.
///
/// # Errors
/// Invalid JSON, unexpected payload shape, unrestatable tile question, or malformed control.
pub fn restate_dashboard(
    payload_json: &str,
    metrics: &[MetricDefinition],
) -> Result<String, RestateError> {
    let invalid = |e: String| RestateError::Dashboard(format!("payload: {e}"));
    let payload: serde_json::Value =
        serde_json::from_str(payload_json).map_err(|e| invalid(e.to_string()))?;
    let exact = RuntimeValue::from_json_text(payload_json).map_err(|e| invalid(e.to_string()))?;
    let title = payload
        .get("title")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| RestateError::Dashboard("no title".to_owned()))?;
    let tiles = payload
        .get("tiles")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| RestateError::Dashboard("no tiles array".to_owned()))?;
    let mut lines = vec![title.to_owned()];
    if let Some(origin) = payload.get("origin") {
        lines.push(origin_words(origin)?);
    }
    for (number, tile) in (1_usize..).zip(tiles) {
        let tile_title = tile
            .get("title")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Untitled question");
        let question: QuestionIR = tile
            .get("question")
            .cloned()
            .ok_or_else(|| RestateError::Dashboard(format!("tile {number} has no question")))
            .and_then(|v| {
                serde_json::from_value(v)
                    .map_err(|e| RestateError::Dashboard(format!("tile {number}: {e}")))
            })?;
        lines.push(format!(
            "{number}. {tile_title}: {}",
            restate_question(&question, metrics)?
        ));
    }
    if let Some(controls) = exact.get("controls") {
        let controls = controls
            .as_array()
            .ok_or_else(|| RestateError::Dashboard("controls is not an array".to_owned()))?;
        for (number, control) in (1_usize..).zip(controls) {
            lines.push(control_words(number, control)?);
        }
    }
    Ok(lines.join("\n"))
}

fn control_words(number: usize, control: &RuntimeValue) -> Result<String, RestateError> {
    let malformed = |key: &str| RestateError::Dashboard(format!("control {number} has no {key}"));
    let member = |key: &str| control.get(key).ok_or_else(|| malformed(key));
    let quoted = |key: &str| -> Result<String, RestateError> {
        let val = member(key)?.as_str().ok_or_else(|| malformed(key))?;
        Ok(serde_json::Value::from(val).to_string())
    };
    let exact = |key: &str| -> Result<String, RestateError> {
        Ok(member(key)?
            .as_decimal()
            .ok_or_else(|| malformed(key))?
            .canonical())
    };
    let kind = match member("kind")?.as_str().unwrap_or_default() {
        "slider" => {
            let mut parts = vec![format!(
                "slider from {} to {} in steps of {}",
                exact("min")?,
                exact("max")?,
                exact("step")?
            )];
            if control.get("unit").is_some() {
                parts.push(format!("unit {}", quoted("unit")?));
            }
            if let Some(scale) = control.get("scale") {
                parts.push(format!(
                    "scale {}",
                    control_scale(scale).ok_or_else(|| malformed("scale"))?
                ));
            }
            parts.push(format!("default {}", exact("defaultValue")?));
            parts.join(", ")
        }
        "select" => {
            let opts = member("options")?
                .as_array()
                .ok_or_else(|| malformed("options"))?;
            let texts = opts
                .iter()
                .map(RuntimeValue::as_str)
                .collect::<Option<Vec<_>>>()
                .filter(|t| !t.is_empty())
                .ok_or_else(|| malformed("options"))?;
            format!(
                "select one of {}, default {}",
                serde_json::Value::from(texts),
                quoted("defaultValue")?
            )
        }
        "toggle" => match member("defaultValue")?.as_bool() {
            Some(true) => "toggle, default on".to_owned(),
            Some(false) => "toggle, default off".to_owned(),
            None => return Err(malformed("defaultValue")),
        },
        "dateRange" => format!(
            "date range, default {} to {}",
            quoted("defaultFrom")?,
            quoted("defaultTo")?
        ),
        _ => return Err(malformed("kind")),
    };
    let target = member("target")?;
    let param = serde_json::Value::from(
        target
            .get("param")
            .and_then(RuntimeValue::as_str)
            .ok_or_else(|| malformed("target param"))?,
    );
    let target = match target.get("mode").and_then(RuntimeValue::as_str) {
        Some("filter") => format!("filters {param}"),
        Some("whatIf") => format!("sets the what-if parameter {param}"),
        _ => return Err(malformed("target mode")),
    };
    Ok(format!(
        "Control {number}. {} ({}): {kind}; {target}",
        quoted("label")?,
        quoted("id")?
    ))
}

/// The largest fixed decimal scale a dashboard slider may declare.
pub const MAX_CONTROL_SCALE: u32 = 18;

/// A slider's `scale`: an integer from 0 to [`MAX_CONTROL_SCALE`] by exact decimal value.
#[must_use]
pub fn control_scale(scale: &RuntimeValue) -> Option<u32> {
    let s = u32::try_from(scale.as_i64()?).ok()?;
    (s <= MAX_CONTROL_SCALE).then_some(s)
}

fn origin_words(origin: &serde_json::Value) -> Result<String, RestateError> {
    let text = |key: &str| origin.get(key).and_then(serde_json::Value::as_str);
    match text("by") {
        Some("studio") => Ok("Built in Studio.".to_owned()),
        Some("code") => Ok("Written as code.".to_owned()),
        Some("assistant") => {
            let model = text("model").map_or_else(String::new, |m| format!(" ({m})"));
            Ok(match text("request") {
                Some(r) => format!("Proposed by the assistant{model} for the request: \"{r}\""),
                None => format!("Proposed by the assistant{model}."),
            })
        }
        _ => Err(RestateError::Dashboard(
            "an origin's by is studio, code or assistant".to_owned(),
        )),
    }
}

/// Lower-case hex SHA-256 of the restatement's UTF-8 bytes.
#[must_use]
pub fn restatement_sha256(restatement: &str) -> String {
    format!("{:x}", Sha256::digest(restatement.as_bytes()))
}
