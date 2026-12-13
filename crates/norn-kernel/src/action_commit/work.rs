//! Shared typed-Core admission cache, metered evaluator, and static read /
//! provenance analysis for `action_commit` runtime paths.

mod reads;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use norn_core::{Abs, AdmittedCore, CoreEnv, EvalExit, ValidatedInputs, Value, admit_core, eval};
use norn_expr::TurnFuel;
use norn_ir::calendar::civil_from_days;
use norn_ir::v2::core::{CoreProgram, ReadPath, ReadSource};
use norn_ir::v2::ty::CoreType;
use norn_ir::{Decimal, ResourceLimitProfile, RuntimeValue};

pub(crate) use reads::{
    core_flat_self_roots, core_owned_row_self_properties, core_reads_clock, core_reads_only_input,
    core_reads_root, core_root_reads, first_slice_derivation_index, trusted_server_derived_fields,
};

use crate::TypeCatalog;
use crate::cell_host::JsonObject;

const MAX_ADMITTED: usize = 256;
const NANOS_PER_SEC: i128 = 1_000_000_000;
const SECS_PER_DAY: i128 = 86_400;
const NANOS_PER_DAY: i128 = SECS_PER_DAY * NANOS_PER_SEC;

/// Allowed alias scope for one action-layer Core program evaluation.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum CoreScope {
    Command,
    Precondition {
        has_slice: bool,
        has_aggregates: bool,
    },
    DerivePreSlice {
        has_actor: bool,
        has_clock: bool,
    },
    DerivePostSlice {
        has_slice: bool,
        has_aggregates: bool,
    },
    OwnedRow,
}

impl CoreScope {
    fn aliases(self) -> BTreeMap<String, ReadSource> {
        let mut aliases = BTreeMap::new();
        match self {
            Self::Command => {
                aliases.insert("self".to_owned(), ReadSource::Input);
                aliases.insert("input".to_owned(), ReadSource::Input);
            }
            Self::Precondition {
                has_slice,
                has_aggregates,
            } => {
                aliases.insert("self".to_owned(), ReadSource::Snapshot);
                aliases.insert("input".to_owned(), ReadSource::Input);
                if has_slice {
                    aliases.insert("slice".to_owned(), ReadSource::Snapshot);
                }
                if has_aggregates {
                    aliases.insert("aggregates".to_owned(), ReadSource::Snapshot);
                }
            }
            Self::DerivePreSlice {
                has_actor,
                has_clock,
            } => {
                aliases.insert("self".to_owned(), ReadSource::Input);
                aliases.insert("input".to_owned(), ReadSource::Input);
                if has_actor {
                    aliases.insert("actor".to_owned(), ReadSource::Input);
                }
                if has_clock {
                    aliases.insert("clock".to_owned(), ReadSource::Input);
                }
            }
            Self::DerivePostSlice {
                has_slice,
                has_aggregates,
            } => {
                aliases.insert("self".to_owned(), ReadSource::Snapshot);
                aliases.insert("input".to_owned(), ReadSource::Input);
                aliases.insert("actor".to_owned(), ReadSource::Input);
                aliases.insert("clock".to_owned(), ReadSource::Input);
                if has_slice {
                    aliases.insert("slice".to_owned(), ReadSource::Snapshot);
                }
                if has_aggregates {
                    aliases.insert("aggregates".to_owned(), ReadSource::Snapshot);
                }
            }
            Self::OwnedRow => {
                aliases.insert("self".to_owned(), ReadSource::Snapshot);
                aliases.insert("input".to_owned(), ReadSource::Input);
            }
        }
        aliases
    }
}

#[derive(Debug)]
struct AdmittedEntry {
    key: (CoreScope, String),
    result: Result<Arc<AdmittedCore>, String>,
}

/// Shared admitted-Core cache attached to a catalog's `DefinitionWork`.
/// Keys are `(CoreScope, canonical digest)` so cached admissions are content-addressed.
#[derive(Debug, Default)]
pub(crate) struct ActionWork(Mutex<Vec<AdmittedEntry>>);

impl ActionWork {
    fn admit(
        &self,
        program: &CoreProgram,
        scope: CoreScope,
        budget: u64,
    ) -> Result<Arc<AdmittedCore>, String> {
        let default_budget = ResourceLimitProfile::norn_limits_v1().turn.fuel_units;
        if budget > default_budget {
            return admit_uncached(program, scope, budget);
        }
        let key = (scope, core_program_identity(program));
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(position) = entries.iter().position(|entry| entry.key == key) {
            let entry = entries.remove(position);
            let result = entry.result.clone();
            entries.insert(0, entry);
            return result;
        }
        drop(entries);
        let result = admit_uncached(program, scope, default_budget);
        let mut entries = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(position) = entries.iter().position(|entry| entry.key == key) {
            let entry = entries.remove(position);
            let cached = entry.result.clone();
            entries.insert(0, entry);
            return cached;
        }
        entries.truncate(MAX_ADMITTED.saturating_sub(1));
        entries.insert(
            0,
            AdmittedEntry {
                key,
                result: result.clone(),
            },
        );
        result
    }
}

fn admit_uncached(
    program: &CoreProgram,
    scope: CoreScope,
    budget: u64,
) -> Result<Arc<AdmittedCore>, String> {
    let env = CoreEnv {
        aliases: scope.aliases(),
        budget,
    };
    admit_core(program.clone(), &env)
        .map(Arc::new)
        .map_err(|error| format!("core admission failed: {error}"))
}

/// Root objects bound during one action-layer Core evaluation.
pub(crate) struct CoreRoots<'a> {
    pub(crate) self_root: &'a JsonObject,
    pub(crate) aliases: BTreeMap<&'static str, &'a JsonObject>,
}

/// Build the `self` context object for action preconditions and derivations,
/// preserving non-reserved flat input fields without ever allowing caller
/// fields to shadow `input`, `slice`, `aggregates`, `actor`, `clock`, or
/// `approved`.
#[must_use]
pub(super) fn build_action_self_root(
    input: &JsonObject,
    slice: Option<&JsonObject>,
    aggregates: Option<&JsonObject>,
    actor: Option<&JsonObject>,
    clock: Option<&JsonObject>,
) -> JsonObject {
    let mut self_root: JsonObject = input
        .iter()
        .filter(|(name, _)| {
            !matches!(
                name.as_str(),
                "input" | "slice" | "aggregates" | "actor" | "clock" | "approved"
            )
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    self_root.insert("input".to_owned(), RuntimeValue::Object(input.clone()));
    if let Some(slice) = slice {
        self_root.insert("slice".to_owned(), RuntimeValue::Object(slice.clone()));
    }
    if let Some(aggregates) = aggregates {
        self_root.insert(
            "aggregates".to_owned(),
            RuntimeValue::Object(aggregates.clone()),
        );
    }
    if let Some(actor) = actor {
        self_root.insert("actor".to_owned(), RuntimeValue::Object(actor.clone()));
    }
    if let Some(clock) = clock {
        self_root.insert("clock".to_owned(), RuntimeValue::Object(clock.clone()));
    }
    self_root
}

/// Why one metered action-layer Core evaluation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoreEvalError {
    BudgetExceeded,
    Failed(String),
}

/// Canonical identity of a typed Core program in receipts, diagnostics, and
/// replay agreement.
#[must_use]
pub(crate) fn core_program_identity(program: &CoreProgram) -> String {
    norn_ir::canonical::domain_hash_hex(b"norn.core-program.v1\0", program).map_or_else(
        |_error| "core:unhashable".to_owned(),
        |hex| format!("core:{hex}"),
    )
}

/// Admit (using the catalog cache when available), project typed inputs, and
/// run `program` under `remaining_fuel`.
pub(crate) fn evaluate_core_program(
    catalog: Option<&TypeCatalog<'_>>,
    program: &CoreProgram,
    scope: CoreScope,
    roots: &CoreRoots<'_>,
    require_bool: bool,
    remaining_fuel: &mut TurnFuel,
) -> Result<Value, CoreEvalError> {
    if !program.params.is_empty() {
        return Err(CoreEvalError::Failed(
            "action core program cannot have parameters".to_owned(),
        ));
    }
    let admit_budget = remaining_fuel
        .limit()
        .max(ResourceLimitProfile::norn_limits_v1().turn.fuel_units);
    let core = match catalog {
        Some(catalog) => catalog.action_work().admit(program, scope, admit_budget),
        None => admit_uncached(program, scope, admit_budget),
    }
    .map_err(CoreEvalError::Failed)?;
    if !core.settings().is_empty() {
        return Err(CoreEvalError::Failed(
            "action core program cannot read settings".to_owned(),
        ));
    }
    if !core.footprints().prefetch.whole_aliases.is_empty() {
        return Err(CoreEvalError::Failed(
            "action core program reads an undeclared alias".to_owned(),
        ));
    }
    if require_bool && core.range() != &Abs::Bool {
        return Err(CoreEvalError::Failed(
            "the expression did not evaluate to a boolean".to_owned(),
        ));
    }
    if core.report().cost_bound > remaining_fuel.remaining() {
        return Err(CoreEvalError::BudgetExceeded);
    }
    let reads = build_core_reads(&core, roots, remaining_fuel)?;
    let inputs = ValidatedInputs::new(&core, Vec::new(), reads).map_err(|error| {
        CoreEvalError::Failed(format!("core inputs failed validation: {error}"))
    })?;
    if core.report().cost_bound > remaining_fuel.remaining() {
        return Err(CoreEvalError::BudgetExceeded);
    }
    match eval(&core, &inputs) {
        Ok(report) => {
            remaining_fuel.burn(report.fuel_used);
            match report.exit {
                EvalExit::Value(value) => Ok(value),
                EvalExit::OutOfFuel => Err(CoreEvalError::BudgetExceeded),
                EvalExit::Trap(trap) => Err(CoreEvalError::Failed(format!(
                    "core evaluation trapped at {:?}: {:?}",
                    trap.at, trap.kind
                ))),
            }
        }
        Err(error) => {
            remaining_fuel.burn(core.report().cost_bound);
            Err(CoreEvalError::Failed(format!(
                "core evaluation failed: {error}"
            )))
        }
    }
}

fn resolve_raw<'a>(
    roots: &CoreRoots<'a>,
    path: &ReadPath,
) -> Result<Option<&'a RuntimeValue>, String> {
    let start = if path.alias == "self" {
        roots.self_root
    } else if let Some(object) = roots.aliases.get(path.alias.as_str()).copied() {
        object
    } else {
        return Err(format!("core read {path:?} targets unsupported alias"));
    };
    let mut current = start;
    for hop in &path.hops {
        match current.get(hop.as_str()) {
            Some(RuntimeValue::Object(next)) => current = next,
            None | Some(RuntimeValue::Null) => return Ok(None),
            Some(
                RuntimeValue::Bool(_)
                | RuntimeValue::Number(_)
                | RuntimeValue::String(_)
                | RuntimeValue::Array(_),
            ) => {
                return Err(format!(
                    "core read {path:?} traverses non-object hop `{}`",
                    hop.as_str()
                ));
            }
        }
    }
    Ok(current.get(path.property.as_str()))
}

fn build_core_reads(
    core: &AdmittedCore,
    roots: &CoreRoots<'_>,
    remaining_fuel: &mut TurnFuel,
) -> Result<BTreeMap<ReadPath, Value>, CoreEvalError> {
    let mut reads = BTreeMap::new();
    for (path, ty) in core.read_types() {
        let raw = resolve_raw(roots, path).map_err(CoreEvalError::Failed)?;
        let projected = match raw {
            Some(value) => project_core_value(ty, value, remaining_fuel)?,
            None if matches!(ty, CoreType::Option { .. }) => continue,
            None => None,
        };
        let Some(value) = projected else {
            return Err(CoreEvalError::Failed(format!(
                "core read {path:?} has no compatible stored value"
            )));
        };
        if let Some(value) = value.into_snapshot_read() {
            reads.insert(path.clone(), value);
        }
    }
    for source_fp in core.footprints().prefetch.by_source.values() {
        for path in &source_fp.exists {
            if core.read_types().contains_key(path) {
                continue;
            }
            let present = match resolve_raw(roots, path) {
                Ok(Some(value)) => !value.is_null(),
                Ok(None) => false,
                Err(reason) => return Err(CoreEvalError::Failed(reason)),
            };
            if present {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                reads.insert(path.clone(), Value::Bool(true));
            }
        }
    }
    Ok(reads)
}

fn project_core_value(
    ty: &CoreType,
    raw: &RuntimeValue,
    remaining_fuel: &mut TurnFuel,
) -> Result<Option<Value>, CoreEvalError> {
    match (ty, raw) {
        (CoreType::Option { .. }, RuntimeValue::Null) => {
            remaining_fuel
                .charge(1)
                .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            Ok(Some(Value::None))
        }
        (CoreType::Option { inner }, present) => {
            Ok(project_core_value(inner, present, remaining_fuel)?
                .map(|v| Value::Some(Box::new(v))))
        }
        (CoreType::List { elem, max_len }, RuntimeValue::Array(items)) => {
            let Ok(limit) = usize::try_from(*max_len) else {
                return Ok(None);
            };
            if items.len() > limit {
                return Ok(None);
            }
            remaining_fuel
                .charge(1)
                .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            let count = u64::try_from(items.len()).unwrap_or(u64::MAX);
            if count > remaining_fuel.remaining() {
                return Err(CoreEvalError::BudgetExceeded);
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(val) = project_core_value(elem, item, remaining_fuel)? else {
                    return Ok(None);
                };
                out.push(val);
            }
            Ok(Some(Value::List(out)))
        }
        (CoreType::Record { members }, RuntimeValue::Object(map)) => {
            remaining_fuel
                .charge(1)
                .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            let mut out = BTreeMap::new();
            for (name, field_ty) in members {
                remaining_fuel
                    .charge(u64::try_from(name.len()).unwrap_or(u64::MAX).max(1))
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                let value = match map.get(name) {
                    Some(field_raw) => {
                        let Some(val) = project_core_value(field_ty, field_raw, remaining_fuel)?
                        else {
                            return Ok(None);
                        };
                        val
                    }
                    None if matches!(field_ty, CoreType::Option { .. }) => {
                        remaining_fuel
                            .charge(1)
                            .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                        Value::None
                    }
                    None => return Ok(None),
                };
                out.insert(name.clone(), value);
            }
            Ok(Some(Value::Record(out)))
        }
        (CoreType::JsonExt, value) => {
            charge_persisted_copy(value, remaining_fuel)?;
            let Ok(encoded) = norn_ir::canonical::canonical_json_of(value) else {
                return Ok(None);
            };
            let Ok(text) = String::from_utf8(encoded) else {
                return Ok(None);
            };
            Ok(Some(Value::Json(text)))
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
            value,
        ) => {
            charge_persisted_copy(value, remaining_fuel)?;
            Ok(norn_core::persisted::core(ty, value))
        }
    }
}

fn charge_persisted_copy(
    value: &RuntimeValue,
    remaining_fuel: &mut TurnFuel,
) -> Result<(), CoreEvalError> {
    let mut pending = vec![value];
    while let Some(value) = pending.pop() {
        match value {
            RuntimeValue::String(text) => {
                remaining_fuel
                    .charge(u64::try_from(text.len()).unwrap_or(u64::MAX).max(1))
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            }
            RuntimeValue::Array(items) => {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(items.len())).unwrap_or(u64::MAX);
                if minimum > remaining_fuel.remaining() {
                    return Err(CoreEvalError::BudgetExceeded);
                }
                pending.extend(items.iter());
            }
            RuntimeValue::Object(fields) => {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                let minimum =
                    u64::try_from(pending.len().saturating_add(fields.len())).unwrap_or(u64::MAX);
                if minimum > remaining_fuel.remaining() {
                    return Err(CoreEvalError::BudgetExceeded);
                }
                for (name, value) in fields.iter().rev() {
                    remaining_fuel
                        .charge(u64::try_from(name.len()).unwrap_or(u64::MAX).max(1))
                        .map_err(|_error| CoreEvalError::BudgetExceeded)?;
                    pending.push(value);
                }
            }
            RuntimeValue::Null | RuntimeValue::Bool(_) | RuntimeValue::Number(_) => {
                remaining_fuel
                    .charge(1)
                    .map_err(|_error| CoreEvalError::BudgetExceeded)?;
            }
        }
    }
    Ok(())
}

/// Convert an evaluated [`Value`] back to an exact [`RuntimeValue`] for action
/// derivations, commands, and owned-row derivations.
pub(super) fn core_value_to_runtime(value: &Value) -> Result<RuntimeValue, String> {
    Ok(match value {
        Value::Bool(flag) => RuntimeValue::Bool(*flag),
        Value::Int(number) => RuntimeValue::from(*number),
        Value::Dec(number) => {
            RuntimeValue::Number(Decimal::parse(&number.to_string()).map_err(|e| e.to_string())?)
        }
        Value::Text(text) => RuntimeValue::String(text.clone()),
        Value::Date(date) => RuntimeValue::String(date.to_string()),
        Value::Instant(nanos) => RuntimeValue::String(
            format_instant_nanos_precise(*nanos)
                .ok_or_else(|| "instant value is outside RFC 3339 wire range".to_owned())?,
        ),
        Value::Duration(nanos) => {
            RuntimeValue::String(super::v2_exec::values::format_duration_nanos(*nanos))
        }
        Value::None => RuntimeValue::Null,
        Value::Some(inner) => core_value_to_runtime(inner)?,
        Value::List(items) => RuntimeValue::Array(
            items
                .iter()
                .map(core_value_to_runtime)
                .collect::<Result<_, _>>()?,
        ),
        Value::Record(fields) => RuntimeValue::Object(
            fields
                .iter()
                .map(|(name, item)| core_value_to_runtime(item).map(|v| (name.clone(), v)))
                .collect::<Result<_, _>>()?,
        ),
        Value::Json(text) => RuntimeValue::from_json_text(text).map_err(|e| e.to_string())?,
    })
}

/// Format signed Unix-epoch nanoseconds as canonical RFC 3339 UTC with
/// 0, 3, 6, or 9 fractional digits (matching `norn_expr::temporal::format_utc_millis`).
fn format_instant_nanos_precise(nanos: i128) -> Option<String> {
    let days = i64::try_from(nanos.div_euclid(NANOS_PER_DAY)).ok()?;
    let rem_day = nanos.rem_euclid(NANOS_PER_DAY);
    let secs = rem_day.div_euclid(NANOS_PER_SEC);
    let sub_nanos = rem_day.rem_euclid(NANOS_PER_SEC);
    let (year, month, day) = civil_from_days(days)?;
    if !(0..=9999).contains(&year) {
        return None;
    }
    let hour = secs.div_euclid(3600);
    let minute = secs.rem_euclid(3600).div_euclid(60);
    let second = secs.rem_euclid(60);
    if sub_nanos == 0 {
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
        ))
    } else if sub_nanos.rem_euclid(1_000_000) == 0 {
        let millis = sub_nanos.div_euclid(1_000_000);
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z"
        ))
    } else if sub_nanos.rem_euclid(1_000) == 0 {
        let micros = sub_nanos.div_euclid(1_000);
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{micros:06}Z"
        ))
    } else {
        Some(format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{sub_nanos:09}Z"
        ))
    }
}
