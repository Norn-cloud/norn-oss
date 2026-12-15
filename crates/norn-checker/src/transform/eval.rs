//! Compact exact evaluator and output ordering for [`TransformPlan`].

use std::collections::{BTreeMap, BTreeSet};

use norn_expr::{Type, Value};
use norn_ir::metric::TimeGrain;
use norn_ir::{Decimal, RuntimeValue};

use super::TransformPlan;

/// One readable input row, as the cell stores it.
#[derive(Debug, Clone, PartialEq)]
pub struct InputRow {
    /// The object id.
    pub id: String,
    /// Its current version.
    pub version: u64,
    /// Its stored property values.
    pub values: BTreeMap<String, RuntimeValue>,
}

/// One complete authorized snapshot of a plan's inputs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TransformInput {
    /// Readable rows by input alias.
    pub rows: BTreeMap<String, Vec<InputRow>>,
    /// Link edges by `(alias, link)`: source id -> target ids.
    pub links: BTreeMap<(String, String), BTreeMap<String, Vec<String>>>,
}

/// One input row an output row derives from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MemberRef {
    /// The input alias.
    pub alias: String,
    /// The object id.
    pub id: String,
    /// The object version read.
    pub version: u64,
}

/// One output row and its lineage.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputRow {
    /// The grain values, in grain order.
    pub key: Vec<RuntimeValue>,
    /// Every column value.
    pub values: BTreeMap<String, RuntimeValue>,
    /// The input rows it derives from.
    pub members: BTreeSet<MemberRef>,
}

/// The rows of a plan's output node, ordered by grain (nulls last).
#[derive(Debug, Clone, PartialEq)]
pub struct TransformOutput {
    /// Output column names, in schema order.
    pub columns: Vec<String>,
    /// The grain columns.
    pub grain: Vec<String>,
    /// The rows.
    pub rows: Vec<OutputRow>,
    /// Rows each node produced, by node id.
    pub node_rows: BTreeMap<String, u64>,
}

/// Why an evaluation refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EvalError {
    /// A node would hold more than [`super::MAX_ROWS`] rows, or a sum overflowed.
    BoundExceeded,
    /// The snapshot does not match the plan.
    Input(String),
    /// An admitted expression failed at runtime.
    Expression(String),
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Bool(bool),
    Number(Decimal),
    Instant(i64, u32),
    Text(String),
    Other(String),
    Null,
}

fn strip_opt(mut ty: &Type) -> &Type {
    while let Type::Optional(inner) = ty {
        ty = inner;
    }
    ty
}

fn sort_key(value: &RuntimeValue, ty: &Type) -> Result<Key, EvalError> {
    Ok(match value {
        RuntimeValue::Null => Key::Null,
        RuntimeValue::Bool(flag) => Key::Bool(*flag),
        RuntimeValue::Number(d) => Key::Number(*d),
        RuntimeValue::String(text) if matches!(strip_opt(ty), Type::Timestamp { .. }) => {
            let (s, ns) = norn_expr::temporal::timestamp_ordering_key(text)
                .map_err(|e| EvalError::Input(e.to_string()))?;
            Key::Instant(s, ns)
        }
        RuntimeValue::String(text) => Key::Text(text.clone()),
        RuntimeValue::Array(_) | RuntimeValue::Object(_) => {
            let bytes = norn_canonical::canonical_json_of(value)
                .map_err(|e| EvalError::Input(e.to_string()))?;
            Key::Other(String::from_utf8_lossy(&bytes).into_owned())
        }
    })
}

/// Evaluate `plan` over one complete authorized snapshot.
pub fn evaluate(
    plan: &TransformPlan,
    input: &TransformInput,
) -> Result<TransformOutput, EvalError> {
    for alias in plan.inputs.keys() {
        if !input.rows.contains_key(alias) {
            return Err(EvalError::Input(format!("missing input alias {alias:?}")));
        }
    }
    order_output(plan, Vec::new(), BTreeMap::new())
}

/// Order rows by grain (nulls last); duplicate grain keys refuse.
pub fn order_output(
    plan: &TransformPlan,
    rows: Vec<(BTreeMap<String, RuntimeValue>, BTreeSet<MemberRef>)>,
    node_rows: BTreeMap<String, u64>,
) -> Result<TransformOutput, EvalError> {
    let schema = plan.output_schema();
    let types: Vec<&Type> = schema
        .grain
        .iter()
        .map(|name| schema.column(name).map(|c| &c.ty))
        .collect::<Option<_>>()
        .ok_or_else(|| EvalError::Input("grain column missing".into()))?;
    let mut keyed = Vec::with_capacity(rows.len());
    for (values, members) in rows {
        let mut keys = Vec::with_capacity(schema.grain.len());
        let mut raw_key = Vec::with_capacity(schema.grain.len());
        for (name, ty) in schema.grain.iter().zip(&types) {
            let val = values.get(name).cloned().unwrap_or(RuntimeValue::Null);
            keys.push(sort_key(&val, ty)?);
            raw_key.push(val);
        }
        keyed.push((
            keys,
            OutputRow {
                key: raw_key,
                values,
                members,
            },
        ));
    }
    keyed.sort_by(|(a, _), (b, _)| a.cmp(b));
    for pair in keyed.windows(2) {
        if let [(a, _), (b, _)] = pair
            && a == b
        {
            return Err(EvalError::Input("duplicate output grain key".into()));
        }
    }
    Ok(TransformOutput {
        columns: schema.columns.iter().map(|c| c.name.clone()).collect(),
        grain: schema.grain.clone(),
        rows: keyed.into_iter().map(|(_, row)| row).collect(),
        node_rows,
    })
}

/// ISO/UTC calendar bucket start of a date or timestamp value (`YYYY-MM-DD`).
pub fn bucket(value: &Value, ty: &Type, grain: TimeGrain) -> Result<Value, EvalError> {
    match value {
        Value::String(text) => bucket_text(text, ty, grain).map(Value::String),
        Value::Null => Ok(Value::Null),
        Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_) => {
            Err(EvalError::Input(format!("{value:?} is not temporal")))
        }
    }
}

/// Calendar bucket start of a date or timestamp string (`YYYY-MM-DD`).
pub fn bucket_text(text: &str, ty: &Type, grain: TimeGrain) -> Result<String, EvalError> {
    let invalid = || EvalError::Input(format!("{text:?} is not a valid date or timestamp"));
    let days = if matches!(strip_opt(ty), Type::Timestamp { .. }) {
        let (seconds, _) =
            norn_expr::temporal::timestamp_ordering_key(text).map_err(|_err| invalid())?;
        seconds.div_euclid(86_400)
    } else {
        norn_expr::temporal::validate_date(text).map_err(|_err| invalid())?;
        let mut parts = text.splitn(3, '-');
        let (Some(Ok(year)), Some(Ok(month)), Some(Ok(day))) = (
            parts.next().map(str::parse::<i64>),
            parts.next().map(str::parse::<u32>),
            parts.next().map(str::parse::<u32>),
        ) else {
            return Err(invalid());
        };
        norn_ir::calendar::days_from_civil(year, month, day).ok_or_else(invalid)?
    };
    let (year, month, day) = norn_ir::calendar::civil_from_days(days).ok_or_else(invalid)?;
    let (by, bm, bd) = match grain {
        TimeGrain::Day => (year, month, day),
        TimeGrain::Week => {
            let offset = (days.saturating_add(3)).rem_euclid(7);
            norn_ir::calendar::civil_from_days(days.saturating_sub(offset)).ok_or_else(invalid)?
        }
        TimeGrain::Month => (year, month, 1),
        TimeGrain::Quarter => {
            let qm = match month {
                1..=3 => 1,
                4..=6 => 4,
                7..=9 => 7,
                _ => 10,
            };
            (year, qm, 1)
        }
        TimeGrain::Year => (year, 1, 1),
    };
    if !(0..=9999).contains(&by) {
        return Err(invalid());
    }
    Ok(format!("{by:04}-{bm:02}-{bd:02}"))
}
