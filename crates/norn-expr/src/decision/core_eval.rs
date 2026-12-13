//! Typed [`CoreProgram`] admission, fuel metering, strict path resolution,
//! exact value bridging, and [`norn_core::eval`] execution for decision graphs.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::rc::Rc;
use std::sync::Arc;

use norn_core::{
    AdmittedCore, ContractError, CoreEnv, Date, Dec, ValidatedInputs, Value as CoreValue,
    admit_core, persisted,
};
use norn_ir::ResourceLimitProfile;
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource};
use norn_ir::v2::idx::{Idx, ParamId};
use norn_ir::v2::ty::CoreType;

use crate::temporal::TzdbBundle;
use crate::{EvaluationBudget, ExprError, Value};

use super::admit::{ENGINE_TAG, FuelBound};
use super::convert::value_to_canonical;
use super::error::{AdmissionError, DecisionError};

/// Maximum container nesting depth accepted by value bridges and graph merges.
pub(crate) const MAX_VALUE_DEPTH: usize = 128;

/// Maximum segments in a strict dotted field path (`inputField` / `inputs[].field`).
const MAX_PATH_SEGMENTS: usize = 32;

/// Maximum UTF-8 byte length of a strict dotted field path.
const MAX_PATH_BYTES: usize = 1024;

/// Fuel charged per graph node visited during evaluation.
pub(crate) const NODE_VISIT_COST: u64 = 1;

/// Fuel charged per decision-table row considered during evaluation.
pub(crate) const TABLE_ROW_COST: u64 = 1;

/// Fuel charged per element iterated by a looped node transform.
pub(crate) const TRANSFORM_ITEM_COST: u64 = 1;

/// Budget exhaustion record raised by [`DecisionMeter`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BudgetExhausted {
    pub(crate) limit: u64,
    pub(crate) used: u64,
}

impl fmt::Display for BudgetExhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "decision evaluation budget exhausted: {} units needed, limit {}",
            self.used, self.limit
        )
    }
}

impl std::error::Error for BudgetExhausted {}

#[derive(Debug)]
struct MeterState {
    limit: u64,
    used: u64,
    exhausted: Option<BudgetExhausted>,
}

/// Shared monotonic fuel meter for one synchronous decision evaluation and its
/// entire sub-decision and ordered-fold closure.
#[derive(Clone, Debug)]
pub(crate) struct DecisionMeter(Rc<RefCell<MeterState>>);

impl DecisionMeter {
    pub(crate) fn new(limit: u64) -> Self {
        Self(Rc::new(RefCell::new(MeterState {
            limit,
            used: 0,
            exhausted: None,
        })))
    }

    pub(crate) fn used(&self) -> u64 {
        self.0.borrow().used
    }

    pub(crate) fn remaining(&self) -> u64 {
        let state = self.0.borrow();
        if state.exhausted.is_some() {
            0
        } else {
            state.limit.saturating_sub(state.used)
        }
    }

    pub(crate) fn exhausted(&self) -> Option<BudgetExhausted> {
        self.0.borrow().exhausted
    }

    pub(crate) fn charge(&self, units: u64) -> Result<(), BudgetExhausted> {
        let mut state = self.0.borrow_mut();
        if let Some(exhausted) = state.exhausted {
            return Err(exhausted);
        }
        match state.used.checked_add(units) {
            Some(needed) if needed <= state.limit => {
                state.used = needed;
                Ok(())
            }
            Some(needed) => {
                let exhausted = BudgetExhausted {
                    limit: state.limit,
                    used: needed,
                };
                state.used = state.limit;
                state.exhausted = Some(exhausted);
                Err(exhausted)
            }
            None => {
                let exhausted = BudgetExhausted {
                    limit: state.limit,
                    used: u64::MAX,
                };
                state.used = state.limit;
                state.exhausted = Some(exhausted);
                Err(exhausted)
            }
        }
    }

    /// Sticky-drains the meter on budget exhaustion from a child Core evaluation.
    /// Preserves any earlier exhaustion record and sets `used == limit`.
    pub(crate) fn drain_exhausted(&self, child_used: u64) -> BudgetExhausted {
        let mut state = self.0.borrow_mut();
        if let Some(exhausted) = state.exhausted {
            return exhausted;
        }
        let needed = state
            .used
            .saturating_add(child_used)
            .max(state.limit.saturating_add(1));
        let exhausted = BudgetExhausted {
            limit: state.limit,
            used: needed,
        };
        state.used = state.limit;
        state.exhausted = Some(exhausted);
        exhausted
    }
}

/// A validated strict dotted field path (`a`, `slice.items`, `$nodes.step.total`).
///
/// No expression grammar, operators, indexing, or text fallback is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FieldPath {
    raw: Arc<str>,
    segments: Vec<Arc<str>>,
}

impl FieldPath {
    pub(crate) fn parse(
        rule_id: &str,
        location: &str,
        source: &str,
    ) -> Result<Self, AdmissionError> {
        let trimmed = source.trim();
        let invalid = |message: &str| AdmissionError::InvalidExpression {
            rule_id: rule_id.to_owned(),
            path: location.to_owned(),
            code: "decision.path.invalid".to_owned(),
            message: message.to_owned(),
        };
        if trimmed.is_empty() || trimmed.len() > MAX_PATH_BYTES {
            return Err(invalid("field path must be non-empty and bounded"));
        }
        let mut segments = Vec::new();
        for segment in trimmed.split('.') {
            if !is_valid_segment(segment) {
                return Err(invalid(
                    "field path must contain only strict identifier segments separated by `.`",
                ));
            }
            segments.push(Arc::from(segment));
            if segments.len() > MAX_PATH_SEGMENTS {
                return Err(invalid("field path exceeds maximum segment depth"));
            }
        }
        Ok(Self {
            raw: Arc::from(trimmed),
            segments,
        })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.raw
    }

    pub(crate) fn resolve<'a>(&self, input: &'a Value, nodes: &'a Value) -> Option<&'a Value> {
        let (first, rest) = self.segments.split_first()?;
        let (mut current, tail) = if first.as_ref() == "$nodes" {
            (nodes, rest)
        } else {
            let Value::Object(map) = input else {
                return None;
            };
            (map.get(first.as_ref())?, rest)
        };
        for segment in tail {
            let Value::Object(map) = current else {
                return None;
            };
            current = map.get(segment.as_ref())?;
        }
        Some(current)
    }

    pub(crate) fn charge_units(&self) -> u64 {
        u64::try_from(self.segments.len())
            .unwrap_or(u64::MAX)
            .max(1)
    }
}

fn is_valid_segment(segment: &str) -> bool {
    let mut bytes = segment.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    let valid_first = first.is_ascii_alphabetic() || first == b'_' || first == b'$';
    valid_first && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Inserts `value` into `root` along a dot-separated `path`, creating
/// intermediate objects where absent. Does nothing if `root` or an existing
/// intermediate segment is not an object.
pub(crate) fn dot_insert(root: &mut Value, path: &str, value: Value) {
    let mut parts = path.split('.');
    let Some(last) = parts.next_back() else {
        return;
    };
    let mut cursor = root;
    for part in parts {
        let Value::Object(map) = cursor else {
            return;
        };
        cursor = map
            .entry(part.to_owned())
            .or_insert_with(|| Value::Object(BTreeMap::new()));
    }
    if let Value::Object(map) = cursor {
        map.insert(last.to_owned(), value);
    }
}

/// Merges `patch` over `base` following JDM graph merge semantics:
/// at the top level, an array patch replaces `base`, a non-object/non-array
/// patch leaves `base` unchanged, and object-over-object merges recursively
/// with `Null` removing keys.
pub(crate) fn merge_values(mut base: Value, patch: &Value) -> Value {
    merge_at(&mut base, patch, true, 0);
    base
}

fn merge_at(doc: &mut Value, patch: &Value, top_level: bool, depth: usize) {
    if depth > MAX_VALUE_DEPTH {
        return;
    }
    if top_level {
        if matches!(patch, Value::Array(_)) {
            *doc = patch.clone();
            return;
        }
        if !matches!(patch, Value::Object(_)) {
            return;
        }
    }
    if let (Value::Object(doc_map), Value::Object(patch_map)) = (doc, patch) {
        let next = depth.saturating_add(1);
        for (key, value) in patch_map {
            if matches!(value, Value::Null) {
                doc_map.remove(key);
            } else {
                let entry = doc_map.entry(key.clone()).or_insert(Value::Null);
                merge_at(entry, value, false, next);
            }
        }
    } else {
        *doc = patch.clone();
    }
}

/// Removes the reserved `$nodes` member from every object reachable from a
/// root decision result.
pub(crate) fn clean_nodes_member(value: &mut Value) {
    clean_nodes_at(value, 0);
}

fn clean_nodes_at(value: &mut Value, depth: usize) {
    if depth > MAX_VALUE_DEPTH {
        return;
    }
    let next = depth.saturating_add(1);
    match value {
        Value::Array(items) => {
            for item in items {
                clean_nodes_at(item, next);
            }
        }
        Value::Object(members) => {
            members.remove("$nodes");
            for item in members.values_mut() {
                clean_nodes_at(item, next);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// Scoped read authority for admitting [`CoreProgram`]s in one graph.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProgramScope {
    /// Allowed read aliases mapped into `CoreEnv::aliases`.
    pub(crate) allowed_aliases: BTreeSet<String>,
    /// Aliases / parameter names explicitly forbidden (for example `"principal"`
    /// when a root decide rule declares no `principalInputs`).
    pub(crate) forbidden_aliases: BTreeSet<String>,
}

impl ProgramScope {
    pub(crate) fn core_env(&self, program: &CoreProgram, budget: u64) -> CoreEnv {
        let mut aliases: BTreeMap<String, ReadSource> = self
            .allowed_aliases
            .iter()
            .map(|alias| (alias.clone(), ReadSource::Input))
            .collect();
        if self.allowed_aliases.is_empty() {
            for read_path in program.read_paths() {
                if !BTreeSet::contains(&self.forbidden_aliases, read_path.alias.as_str()) {
                    aliases.insert(read_path.alias, ReadSource::Input);
                }
            }
        }
        CoreEnv { aliases, budget }
    }
}

/// Admitted typed Core program together with its canonical digest and fuel bound.
pub(crate) struct AdmittedProgram {
    pub(crate) core: Arc<AdmittedCore>,
    pub(crate) digest_hex: String,
    pub(crate) fuel: FuelBound,
}

/// Admits one [`CoreProgram`] via [`norn_core::admit_core`], enforces graph
/// read scope and the Norn decide fuel budget, and derives its canonical
/// [`FuelBound`]. When `require_unary_subject` is true, parameter index `0`
/// must be named `"$"` and no other parameter may be named `"$"`.
pub(crate) fn admit_core_program(
    rule_id: &str,
    path: &str,
    program: &CoreProgram,
    scope: &ProgramScope,
    tzdb_sha256: &str,
    require_unary_subject: bool,
) -> Result<AdmittedProgram, AdmissionError> {
    let limits = ResourceLimitProfile::norn_limits_v1();
    let budget = limits.decide.fuel_units;
    let env = scope.core_env(program, budget);
    let invalid = |code: &str, message: String| AdmissionError::InvalidExpression {
        rule_id: rule_id.to_owned(),
        path: path.to_owned(),
        code: code.to_owned(),
        message,
    };

    if require_unary_subject {
        let first_is_dollar = program
            .params
            .get(ParamId::from_raw(0))
            .is_some_and(|param| param.name == "$");
        let duplicate_dollar = program.params.iter().skip(1).any(|param| param.name == "$");
        if !first_is_dollar || duplicate_dollar {
            return Err(invalid(
                "decision.unary.subject_param",
                "unary table input cell must declare Op::Param index 0 named `$` exclusively"
                    .to_owned(),
            ));
        }
    }

    let admitted = admit_core(program.clone(), &env)
        .map_err(|error| invalid(check_error_code(error.code), error.to_string()))?;

    if admitted.report().cost_bound > budget {
        return Err(invalid(
            "core.cost.exceeds_budget",
            format!(
                "static worst-case fuel {} exceeds decide budget {budget}",
                admitted.report().cost_bound
            ),
        ));
    }

    for param in admitted.program().params.iter() {
        if BTreeSet::contains(&scope.forbidden_aliases, param.name.as_str()) {
            return Err(invalid(
                "decision.scope.forbidden_read",
                format!("undeclared read of `{}` is forbidden", param.name),
            ));
        }
    }
    for read_path in admitted.program().read_paths() {
        if BTreeSet::contains(&scope.forbidden_aliases, read_path.alias.as_str()) {
            return Err(invalid(
                "decision.scope.forbidden_read",
                format!("undeclared read of `{}` is forbidden", read_path.alias),
            ));
        }
        if !scope.allowed_aliases.is_empty()
            && !BTreeSet::contains(&scope.allowed_aliases, read_path.alias.as_str())
        {
            return Err(invalid(
                "decision.scope.undeclared_alias",
                format!("read alias `{}` is not in graph scope", read_path.alias),
            ));
        }
    }

    let digest_hex = hex_encode(admitted.digest());
    let units = admitted.report().cost_bound.max(1);
    let core_semantics =
        crate::fuel_semantics().map_err(|error| invalid("core.digest.failed", error))?;
    let semantics = norn_ir::canonical::domain_hash_hex(
        b"norn.decision.core.fuel/1\0",
        &(ENGINE_TAG, &core_semantics, &digest_hex, tzdb_sha256, units),
    )
    .map_err(|error| invalid("core.digest.failed", error.to_string()))?;

    Ok(AdmittedProgram {
        core: Arc::new(admitted),
        digest_hex,
        fuel: FuelBound { units, semantics },
    })
}

const fn check_error_code(code: norn_core::ErrorCode) -> &'static str {
    match code {
        norn_core::ErrorCode::Unbound => "core.scope.unbound",
        norn_core::ErrorCode::Redefined => "core.scope.redefined",
        norn_core::ErrorCode::UnknownParam => "core.scope.unknown_param",
        norn_core::ErrorCode::UnknownTable => "core.scope.unknown_table",
        norn_core::ErrorCode::TableReused => "core.match.table_reused",
        norn_core::ErrorCode::Type => "core.type.mismatch",
        norn_core::ErrorCode::Schema => "core.schema.invalid",
        norn_core::ErrorCode::Overlap => "core.match.overlap",
        norn_core::ErrorCode::ReadConflict => "core.read.conflict",
    }
}

/// Failure raised while binding or running an admitted [`AdmittedCore`].
#[derive(Debug)]
pub(crate) enum CoreEvalError {
    Budget(BudgetExhausted),
    Contract(String),
    UnsupportedValue { type_name: String },
    Decision(DecisionError),
}

impl fmt::Display for CoreEvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Budget(exhausted) => write!(f, "{exhausted}"),
            Self::Contract(message) => f.write_str(message),
            Self::UnsupportedValue { type_name } => write!(
                f,
                "unsupported core value type `{type_name}` has no Norn value representation"
            ),
            Self::Decision(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for CoreEvalError {}

/// Input bindings supplied to one [`eval_core_program`] invocation.
pub(crate) struct EvalContext<'a> {
    /// Incoming node value (or current loop item / sub-decision input).
    pub(crate) input: &'a Value,
    /// Expression-node `$` object of earlier assignments, if any.
    pub(crate) dollar: Option<&'a Value>,
    /// Unary table input subject exclusively bound to `Op::Param` index `0` (`"$"`).
    pub(crate) unary_subject: Option<&'a Value>,
    /// `$nodes` map of previously executed nodes in the current graph.
    pub(crate) nodes: &'a Value,
}

/// Evaluates `admitted` against `ctx` under the shared `meter` and validated
/// `tzdb` bundle, delegating metered Core execution to
/// [`crate::evaluate_core_metered_in`] with no post-hoc budget check and sticky
/// drain on exhaustion.
pub(crate) fn eval_core_program(
    admitted: &AdmittedCore,
    ctx: &EvalContext<'_>,
    meter: &DecisionMeter,
    tzdb: &TzdbBundle,
) -> Result<Value, CoreEvalError> {
    if let Some(exhausted) = meter.exhausted() {
        return Err(CoreEvalError::Budget(exhausted));
    }

    let remaining = meter.remaining();
    let params = bind_params(admitted, ctx)?;
    let reads = bind_reads(admitted, ctx)?;
    let validated = ValidatedInputs::new(admitted, params, reads).map_err(map_contract_error)?;
    let attempt = crate::evaluate_core_metered_in(
        admitted,
        &validated,
        EvaluationBudget::new(remaining),
        tzdb,
    );

    match attempt.result {
        Ok(evaluation) => {
            meter
                .charge(evaluation.units_used())
                .map_err(CoreEvalError::Budget)?;
            Ok(evaluation.into_value())
        }
        Err(ExprError::BudgetExhausted { used, .. }) => {
            Err(CoreEvalError::Budget(meter.drain_exhausted(used)))
        }
        Err(ExprError::UnsupportedResult { type_name }) => {
            if let Err(exhausted) = meter.charge(attempt.units_used) {
                return Err(CoreEvalError::Budget(exhausted));
            }
            Err(CoreEvalError::UnsupportedValue { type_name })
        }
        Err(ExprError::InvalidNumber { input, reason }) => {
            if let Err(exhausted) = meter.charge(attempt.units_used) {
                return Err(CoreEvalError::Budget(exhausted));
            }
            Err(CoreEvalError::Decision(DecisionError::InvalidNumber {
                input,
                reason,
            }))
        }
        Err(other) => {
            if let Err(exhausted) = meter.charge(attempt.units_used) {
                return Err(CoreEvalError::Budget(exhausted));
            }
            Err(CoreEvalError::Contract(other.to_string()))
        }
    }
}

fn map_contract_error(error: ContractError) -> CoreEvalError {
    CoreEvalError::Contract(format!("core input contract violation: {error}"))
}

fn bind_params(
    core: &AdmittedCore,
    ctx: &EvalContext<'_>,
) -> Result<Vec<CoreValue>, CoreEvalError> {
    let mut out = Vec::with_capacity(core.program().params.len());
    for (index, param) in core.program().params.iter().enumerate() {
        let resolved = if let Some(subject) = ctx.unary_subject
            && index == 0
            && param.name == "$"
        {
            Some(subject)
        } else {
            resolve_param(&param.name, ctx)
        };
        let value = match (resolved, &param.ty) {
            (Some(raw), ty) => to_core_value(ty, raw).map_err(|reason| {
                CoreEvalError::Contract(format!("parameter `{}`: {reason}", param.name))
            })?,
            (None, CoreType::Option { .. }) => CoreValue::None,
            (None, _) => {
                return Err(CoreEvalError::Contract(format!(
                    "missing required parameter `{}`",
                    param.name
                )));
            }
        };
        out.push(value);
    }
    Ok(out)
}

fn resolve_param<'a>(name: &str, ctx: &EvalContext<'a>) -> Option<&'a Value> {
    match name {
        "$" => ctx.unary_subject.or(ctx.dollar),
        "$nodes" => Some(ctx.nodes),
        "self" | "input" => {
            if let Value::Object(map) = ctx.input
                && let Some(member) = map.get(name)
            {
                return Some(member);
            }
            Some(ctx.input)
        }
        other => match ctx.input {
            Value::Object(map) => map.get(other),
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_) => None,
        },
    }
}

fn bind_reads(
    core: &AdmittedCore,
    ctx: &EvalContext<'_>,
) -> Result<BTreeMap<ReadPath, CoreValue>, CoreEvalError> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let Some(raw) = resolve_read_path(path, ctx) else {
            continue;
        };
        if matches!(raw, Value::Null) {
            continue;
        }
        let present = present_type(ty);
        let converted = to_core_value(present, raw).map_err(|reason| {
            CoreEvalError::Contract(format!("read `{}`: {reason}", format_read_path(path)))
        })?;
        reads.insert(path.clone(), converted);
    }
    for path in core.program().read_paths() {
        if core.read_types().contains_key(&path) {
            continue;
        }
        if let Some(raw) = resolve_read_path(&path, ctx)
            && !matches!(raw, Value::Null)
        {
            reads.insert(path, CoreValue::Bool(true));
        }
    }
    Ok(reads)
}

fn resolve_read_path<'a>(path: &ReadPath, ctx: &EvalContext<'a>) -> Option<&'a Value> {
    let mut current = resolve_param(path.alias.as_str(), ctx)?;
    for hop in &path.hops {
        let Value::Object(map) = current else {
            return None;
        };
        current = map.get(hop.as_str())?;
    }
    let Value::Object(map) = current else {
        return None;
    };
    map.get(path.property.as_str())
}

fn format_read_path(path: &ReadPath) -> String {
    let mut parts = Vec::with_capacity(path.hops.len().saturating_add(2));
    parts.push(path.alias.as_str());
    for hop in &path.hops {
        parts.push(hop.as_str());
    }
    parts.push(path.property.as_str());
    parts.join(".")
}

const fn present_type(ty: &CoreType) -> &CoreType {
    match ty {
        CoreType::Option { inner } => inner,
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => ty,
    }
}

/// Converts a Norn [`Value`] to a typed [`CoreValue`] guided by `ty`.
pub(crate) fn to_core_value(ty: &CoreType, value: &Value) -> Result<CoreValue, String> {
    to_core_value_at(ty, value, 0)
}

fn to_core_value_at(ty: &CoreType, value: &Value, depth: usize) -> Result<CoreValue, String> {
    if depth > MAX_VALUE_DEPTH {
        return Err(format!("value nesting depth exceeds {MAX_VALUE_DEPTH}"));
    }
    let next = depth.saturating_add(1);
    match (ty, value) {
        (CoreType::Option { .. }, Value::Null) => Ok(CoreValue::None),
        (CoreType::Option { inner }, present) => Ok(CoreValue::Some(Box::new(to_core_value_at(
            inner, present, next,
        )?))),
        (CoreType::Bool, Value::Bool(flag)) => Ok(CoreValue::Bool(*flag)),
        (CoreType::Int(_), Value::Number(number)) => number
            .as_str()
            .parse::<i64>()
            .map(CoreValue::Int)
            .map_err(|_error| format!("expected integer, got `{}`", number.as_str())),
        (CoreType::Decimal(decimal), Value::Number(number)) => {
            let parsed = Dec::parse(number.as_str())
                .ok_or_else(|| format!("decimal `{}` out of range", number.as_str()))?;
            persisted::rescale(parsed, decimal.scale)
                .map(CoreValue::Dec)
                .ok_or_else(|| {
                    format!(
                        "decimal `{}` cannot rescale exactly to scale {}",
                        number.as_str(),
                        decimal.scale
                    )
                })
        }
        (CoreType::Quantity(quantity), Value::Number(number)) => {
            let parsed = Dec::parse(number.as_str())
                .ok_or_else(|| format!("quantity `{}` out of range", number.as_str()))?;
            persisted::rescale(parsed, quantity.amount.scale)
                .map(CoreValue::Dec)
                .ok_or_else(|| {
                    format!(
                        "quantity `{}` cannot rescale exactly to scale {}",
                        number.as_str(),
                        quantity.amount.scale
                    )
                })
        }
        (
            CoreType::Currency | CoreType::Text { .. } | CoreType::Enum { .. },
            Value::String(text),
        ) => Ok(CoreValue::Text(text.clone())),
        (CoreType::Date, Value::String(text)) => Date::parse(text)
            .map(CoreValue::Date)
            .ok_or_else(|| format!("invalid calendar date `{text}`")),
        (CoreType::Instant, Value::String(text)) => {
            let canonical = crate::temporal::canonical_timestamp(text)
                .map_err(|error| format!("invalid timestamp `{text}`: {error}"))?;
            persisted::parse_instant_nanos(&canonical)
                .map(CoreValue::Instant)
                .ok_or_else(|| format!("timestamp `{text}` out of nanosecond range"))
        }
        (CoreType::Duration, Value::String(text)) => persisted::parse_duration_nanos(text)
            .map(CoreValue::Duration)
            .ok_or_else(|| format!("invalid duration `{text}`")),
        (CoreType::Duration, Value::Number(number)) => number
            .as_str()
            .parse::<i128>()
            .map(CoreValue::Duration)
            .map_err(|_error| format!("invalid duration `{}`", number.as_str())),
        (CoreType::List { elem, max_len }, Value::Array(items)) => {
            let within = u32::try_from(items.len()).is_ok_and(|len| len <= *max_len);
            if !within {
                return Err(format!(
                    "list length {} exceeds declared maxLen {max_len}",
                    items.len()
                ));
            }
            let out = items
                .iter()
                .map(|item| to_core_value_at(elem, item, next))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(CoreValue::List(out))
        }
        (CoreType::Record { members }, Value::Object(map)) => {
            let mut out = BTreeMap::new();
            for (name, field_ty) in members {
                let converted = match map.get(name) {
                    Some(raw) => to_core_value_at(field_ty, raw, next)?,
                    None if matches!(field_ty, CoreType::Option { .. }) => CoreValue::None,
                    None => return Err(format!("missing record member `{name}`")),
                };
                out.insert(name.clone(), converted);
            }
            Ok(CoreValue::Record(out))
        }
        (CoreType::JsonExt, other) => {
            let encoded = norn_ir::canonical::serialize(&value_to_canonical(other))
                .map_err(|error| error.to_string())?;
            Ok(CoreValue::Json(encoded))
        }
        (
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Currency
            | CoreType::Text { .. }
            | CoreType::Enum { .. }
            | CoreType::Instant
            | CoreType::Date
            | CoreType::Duration
            | CoreType::List { .. }
            | CoreType::Record { .. },
            other,
        ) => Err(format!(
            "value `{}` does not match Core type {ty:?}",
            value_kind_name(other)
        )),
    }
}

const fn value_kind_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Lowercase hexadecimal encoding of a 32-byte digest.
pub(crate) fn hex_encode(bytes: &[u8; 32]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &byte in bytes {
        let hi = usize::from(byte.wrapping_shr(4));
        let lo = usize::from(byte & 0x0f);
        if let (Some(&high), Some(&low)) = (DIGITS.get(hi), DIGITS.get(lo)) {
            out.push(char::from(high));
            out.push(char::from(low));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{DecisionMeter, FieldPath, clean_nodes_member, dot_insert, merge_values};
    use crate::Value;

    #[test]
    fn meter_paths_and_merge_invariants() {
        let m = DecisionMeter::new(10);
        assert!(m.charge(4).is_ok() && m.charge(7).is_err() && m.remaining() == 0);
        let input = Value::object([("slice", Value::object([("x", Value::from(42))]))]);
        assert_eq!(
            FieldPath::parse("r", "p", "slice.x")
                .expect("p")
                .resolve(&input, &Value::Null),
            Some(&Value::from(42))
        );
        assert!(
            ["", ".a", "a..b", "take(s, 1)", "a + b"]
                .iter()
                .all(|b| FieldPath::parse("r", "p", b).is_err())
        );
        let mut root = Value::Object(BTreeMap::new());
        dot_insert(&mut root, "a.b", Value::from(1));
        dot_insert(&mut root, "$nodes.n", Value::from(true));
        let patch = Value::object([(
            "a",
            Value::object([("b", Value::Null), ("c", Value::from(2))]),
        )]);
        let mut merged = merge_values(root, &patch);
        clean_nodes_member(&mut merged);
        assert_eq!(
            merged,
            Value::object([("a", Value::object([("c", Value::from(2))]))])
        );
    }
}
