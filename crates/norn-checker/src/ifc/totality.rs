//! Which action derivations cannot refuse. The checker's information-flow
//! analysis and the kernel's reveal enforcement both read this answer, so a
//! derive the checker admits without joining `action.pc` is exactly a derive
//! the kernel evaluates for a caller without reveal clearance.
//!
//! A derive is total when its expression lowers to a v2 core program over
//! its declared slice and input types, core admission finds no reachable
//! trap within budget, and its value range fits both the action input
//! schema that validates it and every property it writes. Bounded `decimal`
//! and `integer` constraints make `+` and `-` total; division, unbounded
//! arithmetic, functions, aggregates and any write the target's invariants,
//! laws, keys, computed properties, guards or effects can still refuse stay
//! fallible, as does a text result, whose length a receipt would disclose.
//!
//! A total derive leaves the program counter only while no precondition and
//! no derive on the program counter reads its field ([`pc_free_derives`]).

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv, Totality, admit_core};
use norn_ir::v2::core::ReadSource;
use norn_ir::v2::row::RowExpr;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{
    ActionEffectProgram, ActionRoot, DecimalLiteral, JsonValue, PropertyConstraints, PropertyType,
};

use crate::entity_instance::{EffectiveKind, EffectiveObjectType, EffectiveProperty};

const ALIAS: &str = "r";
const SEP: &str = "__";
const BUDGET: u64 = 1_000_000_000;
const DEFAULT_TEXT_BYTES: u32 = 65_536;

/// The effective types an action's derivations read and write.
pub trait DeriveTypes {
    /// Every concrete effective type an object declared as `declared` may be.
    fn variants(&self, declared: &str) -> Vec<&EffectiveObjectType>;
    /// Whether a governing law or invariant may refuse a write to `object`.
    fn governed(&self, object: &EffectiveObjectType) -> bool;
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Origin {
    Slice { entry: String, property: String },
    Input(String),
}

struct Aliased {
    expr: RowExpr,
    columns: BTreeMap<String, Origin>,
}

/// The offset from `from` of the first byte `stop` accepts.
fn run(bytes: &[u8], from: usize, stop: impl Fn(u8) -> bool) -> Option<usize> {
    bytes.get(from..)?.iter().position(|next| stop(*next))
}

const fn word_end(next: u8) -> bool {
    !(next.is_ascii_alphanumeric() || matches!(next, b'.' | b'_'))
}

/// Rewrite `slice.<entry>.<property>` and `input.<field>` reads to columns
/// of one alias and project the result onto the row subset. `None` for
/// anything else: other roots, escapes, templates or constructs outside the
/// subset.
fn aliased(source: &str) -> Option<Aliased> {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut columns: BTreeMap<String, Origin> = BTreeMap::new();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'\\' | b'`' | b'.' => return None,
            b'\'' | b'"' => {
                let end = run(bytes, index.checked_add(1)?, |next| {
                    next == byte || next == b'\\'
                })?;
                let close = index.checked_add(1)?.checked_add(end)?;
                if bytes.get(close) != Some(&byte) {
                    return None;
                }
                out.push_str(source.get(index..=close)?);
                index = close.checked_add(1)?;
            }
            b'0'..=b'9' => {
                let len = run(bytes, index, word_end)
                    .unwrap_or_else(|| bytes.len().saturating_sub(index));
                let end = index.checked_add(len)?;
                out.push_str(source.get(index..end)?);
                index = end;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                if index > 0 && bytes.get(index.saturating_sub(1)) == Some(&b'.') {
                    return None;
                }
                let len = run(bytes, index, word_end)
                    .unwrap_or_else(|| bytes.len().saturating_sub(index));
                let end = index.checked_add(len)?;
                let chain = source.get(index..end)?;
                let segments: Vec<&str> = chain.split('.').collect();
                let column = match segments.as_slice() {
                    ["null" | "true" | "false" | "and" | "or" | "not"] => None,
                    ["slice", entry, property] => Some((
                        format!("s{SEP}{entry}{SEP}{property}"),
                        Origin::Slice {
                            entry: (*entry).to_owned(),
                            property: (*property).to_owned(),
                        },
                    )),
                    ["input", field] => {
                        Some((format!("i{SEP}{field}"), Origin::Input((*field).to_owned())))
                    }
                    _ => return None,
                };
                match column {
                    None => out.push_str(chain),
                    Some((name, origin)) => {
                        if chain.split('.').any(str::is_empty) {
                            return None;
                        }
                        if columns
                            .insert(name.clone(), origin.clone())
                            .is_some_and(|previous| previous != origin)
                        {
                            return None;
                        }
                        out.push_str(ALIAS);
                        out.push('.');
                        out.push_str(&name);
                    }
                }
                index = end;
            }
            _ => {
                let width = source.get(index..)?.chars().next()?.len_utf8();
                let end = index.checked_add(width)?;
                out.push_str(source.get(index..end)?);
                index = end;
            }
        }
    }
    let expr = norn_expr::row_expression(&out, ALIAS).ok()??;
    Some(Aliased { expr, columns })
}

/// The indices of `action.derive` that cannot refuse.
#[must_use]
pub fn total_derives(action: &ActionRoot, types: &dyn DeriveTypes) -> BTreeSet<usize> {
    if !action.commands.is_empty()
        || action.quantity_effect.is_some()
        || !action.create_links.is_empty()
        || action.synchronous_rule.is_some()
        || action.compensation.is_some()
    {
        return BTreeSet::new();
    }
    action
        .derive
        .iter()
        .enumerate()
        .filter(|(_, step)| {
            derive_is_total(action, step.field.as_str(), step.expression.as_str(), types)
        })
        .map(|(index, _)| index)
        .collect()
}

/// The total derives that may stay off the program counter: those whose
/// field no precondition and no other program-counter derive reads,
/// transitively. A read of `input.<field>` and of the bare `<field>` both
/// count, since every input field is also bound at the expression root.
#[must_use]
pub fn pc_free_derives(action: &ActionRoot, types: &dyn DeriveTypes) -> BTreeSet<usize> {
    let total = total_derives(action, types);
    let all: BTreeSet<usize> = (0..action.derive.len()).collect();
    let mut pending: Vec<&str> = action
        .preconditions
        .iter()
        .map(norn_ir::ZenExpression::as_str)
        .chain(
            all.difference(&total)
                .filter_map(|index| action.derive.get(*index))
                .map(|step| step.expression.as_str()),
        )
        .collect();
    let mut consumed = BTreeSet::new();
    while let Some(expression) = pending.pop() {
        for (index, step) in action.derive.iter().enumerate() {
            if reads_field(expression, &step.field) && consumed.insert(index) {
                pending.push(step.expression.as_str());
            }
        }
    }
    total.difference(&consumed).copied().collect()
}

/// Whether `expression` may read input `field`, as `input.<field>`, as the
/// bare `<field>` or through a whole-input read; `true` when unparsed.
fn reads_field(expression: &str, field: &str) -> bool {
    norn_expr::expression_read_paths(expression, "input").map_or(true, |paths| {
        paths
            .iter()
            .any(|path| path.first().is_none_or(|first| first == field))
    }) || norn_expr::expression_read_paths(expression, field)
        .map_or(true, |paths| !paths.is_empty())
}

fn derive_is_total(
    action: &ActionRoot,
    field: &str,
    expression: &str,
    types: &dyn DeriveTypes,
) -> bool {
    let Some(aliased) = aliased(expression) else {
        return false;
    };
    let mut columns = BTreeMap::new();
    for (name, origin) in &aliased.columns {
        let Some(ty) = column_type(action, origin, types) else {
            return false;
        };
        columns.insert(name.clone(), ty);
    }
    let Ok(lowered) = norn_core::lower_core::lower_core(&aliased.expr, ALIAS, &columns) else {
        return false;
    };
    let env = CoreEnv {
        aliases: BTreeMap::from([(ALIAS.to_owned(), ReadSource::Snapshot)]),
        budget: BUDGET,
    };
    let Ok(admitted) = admit_core(lowered.program, &env) else {
        return false;
    };
    if admitted.totality() != Totality::Total {
        return false;
    }
    let range = admitted.range();
    let Some(validated) = input_type(action, field, true) else {
        return false;
    };
    fits(range, &aliased.expr, &validated) && writes_fit(action, field, range, &aliased.expr, types)
}

fn writes_fit(
    action: &ActionRoot,
    field: &str,
    range: &Abs,
    expr: &RowExpr,
    types: &dyn DeriveTypes,
) -> bool {
    let Some(effect) = &action.effect_program else {
        return true;
    };
    let target = effect.target();
    if target.object_id_field == field {
        return false;
    }
    let (properties, guards): (Vec<&str>, Option<(&str, &str)>) = match effect {
        ActionEffectProgram::FireTransition {
            lifecycle,
            transition,
            set_fields,
            accept_receipt,
            ..
        } => {
            if accept_receipt.is_some() {
                return false;
            }
            (
                set_fields
                    .iter()
                    .filter(|(_, input)| input.as_str() == field)
                    .map(|(property, _)| property.as_str())
                    .collect(),
                Some((lifecycle.as_str(), transition.as_str())),
            )
        }
        ActionEffectProgram::UpsertInputObject { .. } => (vec![field], None),
        ActionEffectProgram::MutateParentWithRows { .. } => return false,
    };
    let variants = types.variants(target.object_kind);
    if variants.is_empty() {
        return false;
    }
    variants.into_iter().all(|object| {
        if let Some((lifecycle, transition)) = guards
            && object
                .lifecycle(lifecycle)
                .and_then(|machine| {
                    machine
                        .lifecycle
                        .transitions
                        .iter()
                        .find(|step| step.id.as_str() == transition)
                })
                .is_none_or(|step| !step.guards.is_empty())
        {
            return false;
        }
        properties.iter().all(|&name| {
            let Some(property) = object.property(name) else {
                return matches!(effect, ActionEffectProgram::UpsertInputObject { .. });
            };
            !types.governed(object)
                && !property.protected()
                && !property.immutable_after_create()
                && property.origin().is_none()
                && object.lifecycle(name).is_none()
                && !keyed(object, name)
                && !feeds_computed(object, name)
                && property_type(property, true).is_some_and(|ty| fits(range, expr, &ty))
        })
    })
}

fn keyed(object: &EffectiveObjectType, property: &str) -> bool {
    object
        .keys
        .iter()
        .flat_map(|key| &key.components)
        .any(|component| component.as_str() == property)
}

fn feeds_computed(object: &EffectiveObjectType, property: &str) -> bool {
    object.properties.iter().any(|candidate| {
        candidate
            .computed_inputs()
            .is_some_and(|inputs| match inputs {
                crate::entity_instance::ComputedInputs::AllObjectProperties => true,
                crate::entity_instance::ComputedInputs::Named(names) => {
                    names.iter().any(|name| name.as_str() == property)
                }
            })
    })
}

fn column_type(action: &ActionRoot, origin: &Origin, types: &dyn DeriveTypes) -> Option<CoreType> {
    match origin {
        Origin::Input(field) => input_type(action, field, false),
        Origin::Slice { entry, property } => {
            let declared = action
                .slice
                .iter()
                .find(|candidate| candidate.name == *entry)?;
            if declared.is_list() {
                return None;
            }
            let mut found: Option<CoreType> = None;
            for object in types.variants(declared.object_type.as_str()) {
                let property = object.property(property)?;
                if property.is_computed() {
                    return None;
                }
                let ty = property_type(property, false)?;
                if found.as_ref().is_some_and(|previous| *previous != ty) {
                    return None;
                }
                found = Some(ty);
            }
            let ty = found?;
            Some(if declared.optional { optional(ty) } else { ty })
        }
    }
}

fn optional(ty: CoreType) -> CoreType {
    if matches!(ty, CoreType::Option { .. }) {
        ty
    } else {
        CoreType::Option {
            inner: Box::new(ty),
        }
    }
}

fn property_type(property: &EffectiveProperty, write: bool) -> Option<CoreType> {
    let EffectiveKind::Base(declared) = &property.kind else {
        return None;
    };
    let constraints = &property.constraints;
    let ty = match declared {
        PropertyType::Decimal {
            scale,
            unit: None,
            per_unit: None,
            unit_source,
            ..
        } if unit_source.is_empty() => {
            let scale = u8::try_from(scale.0).ok()?;
            let (lo, hi) = bounds(constraints, scale)?;
            CoreType::Decimal(Box::new(DecimalTy {
                scale,
                lo: literal(lo, scale)?,
                hi: literal(hi, scale)?,
                rounding: None,
            }))
        }
        PropertyType::Integer { .. } => {
            let (lo, hi) = bounds(constraints, 0)?;
            CoreType::Int(IntRange {
                lo: i64::try_from(lo).ok()?,
                hi: i64::try_from(hi).ok()?,
            })
        }
        PropertyType::Boolean {} => CoreType::Bool,
        PropertyType::Enum { values } => CoreType::Enum {
            values: values.iter().map(|value| value.value.clone()).collect(),
        },
        PropertyType::Text { .. } => {
            if write {
                return None;
            }
            let max_bytes = constraints
                .iter()
                .filter_map(|set| set.max_length)
                .map(|length| length.0.saturating_mul(4))
                .min()
                .map_or(DEFAULT_TEXT_BYTES, |bytes| {
                    u32::try_from(bytes).unwrap_or(u32::MAX)
                });
            CoreType::Text { max_bytes }
        }
        PropertyType::Decimal { .. }
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Timestamp { .. }
        | PropertyType::Date { .. }
        | PropertyType::Duration { .. }
        | PropertyType::Record { .. }
        | PropertyType::JsonExt { .. }
        | PropertyType::Ref { .. } => return None,
    };
    Some(if property.nullable { optional(ty) } else { ty })
}

/// The tightest bounds every constraint set admits, as mantissas at `scale`;
/// the widest core decimal when none bounds a side.
fn bounds(constraints: &[PropertyConstraints], scale: u8) -> Option<(i128, i128)> {
    let widest = norn_core::MAX_MANTISSA;
    let mut lo = widest.checked_neg()?;
    let mut hi = widest;
    for set in constraints {
        if let Some(min) = &set.min {
            lo = lo.max(parse_at(min.as_str(), scale)?);
        }
        if let Some(max) = &set.max {
            hi = hi.min(parse_at(max.as_str(), scale)?);
        }
    }
    (lo <= hi).then_some((lo, hi))
}

fn pow10(exponent: u8) -> Option<i128> {
    10_i128.checked_pow(u32::from(exponent))
}

/// `text` as a mantissa at `scale`; `None` when it has more fraction digits
/// or exceeds the core range.
fn parse_at(text: &str, scale: u8) -> Option<i128> {
    let (negative, digits) = text
        .strip_prefix('-')
        .map_or((false, text), |rest| (true, rest));
    let (whole, fraction) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.len() > usize::from(scale)
    {
        return None;
    }
    let padded = format!(
        "{whole}{fraction}{}",
        "0".repeat(usize::from(scale).saturating_sub(fraction.len()))
    );
    let magnitude: i128 = padded.parse().ok()?;
    let value = if negative {
        magnitude.checked_neg()?
    } else {
        magnitude
    };
    (value.abs() <= norn_core::MAX_MANTISSA).then_some(value)
}

fn literal(mantissa: i128, scale: u8) -> Option<DecimalLiteral> {
    let digits = mantissa.unsigned_abs().to_string();
    let width = usize::from(scale);
    let padded = if digits.len() <= width {
        format!(
            "{}{digits}",
            "0".repeat(width.saturating_add(1).saturating_sub(digits.len()))
        )
    } else {
        digits
    };
    let split = padded.len().checked_sub(width)?;
    let (whole, fraction) = padded.split_at(split);
    let sign = if mantissa < 0 { "-" } else { "" };
    Some(DecimalLiteral(if fraction.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{fraction}")
    }))
}

/// The core type the action input schema validates `field` at. A read field
/// outside `required` may be absent; a validated one may be null only when
/// its schema admits null. `validated` refuses schema keywords this analysis
/// does not model, since each could refuse a value, and text, whose length a
/// receipt would disclose.
fn input_type(action: &ActionRoot, field: &str, validated: bool) -> Option<CoreType> {
    let JsonValue::Object(properties) = action.input_schema.get("properties")? else {
        return None;
    };
    let JsonValue::Object(schema) = properties.get(field)? else {
        return None;
    };
    let required = match action.input_schema.get("required") {
        Some(JsonValue::Array(names)) => names
            .iter()
            .any(|name| matches!(name, JsonValue::String(text) if text == field)),
        _ => false,
    };
    if validated
        && schema.keys().any(|key| {
            !matches!(
                key.as_str(),
                "type" | "nornType" | "enum" | "description" | "title"
            )
        })
    {
        return None;
    }
    let (kind, nullable) = match schema.get("type")? {
        JsonValue::String(kind) => (kind.as_str(), false),
        JsonValue::Array(kinds) => {
            let names: Vec<&str> = kinds
                .iter()
                .filter_map(|kind| match kind {
                    JsonValue::String(text) => Some(text.as_str()),
                    JsonValue::Null
                    | JsonValue::Bool(_)
                    | JsonValue::Number(_)
                    | JsonValue::Array(_)
                    | JsonValue::Object(_) => None,
                })
                .collect();
            match names.as_slice() {
                [kind, "null"] | ["null", kind] => (*kind, true),
                _ => return None,
            }
        }
        JsonValue::Null | JsonValue::Bool(_) | JsonValue::Number(_) | JsonValue::Object(_) => {
            return None;
        }
    };
    let ty = match (kind, schema.get("nornType"), schema.get("enum")) {
        ("number", Some(JsonValue::Object(norn)), None) => {
            if norn.keys().any(|key| key != "kind" && key != "scale")
                || norn.get("kind") != Some(&JsonValue::String("decimal".to_owned()))
            {
                return None;
            }
            let JsonValue::Number(scale) = norn.get("scale")? else {
                return None;
            };
            let scale = (0_u8..=18)
                .find(|candidate| (f64::from(*candidate) - *scale).abs() < f64::EPSILON)?;
            let widest = norn_core::MAX_MANTISSA;
            CoreType::Decimal(Box::new(DecimalTy {
                scale,
                lo: literal(widest.checked_neg()?, scale)?,
                hi: literal(widest, scale)?,
                rounding: None,
            }))
        }
        ("string", None, Some(JsonValue::Array(values))) => CoreType::Enum {
            values: values
                .iter()
                .map(|value| match value {
                    JsonValue::String(text) => Some(text.clone()),
                    JsonValue::Null
                    | JsonValue::Bool(_)
                    | JsonValue::Number(_)
                    | JsonValue::Array(_)
                    | JsonValue::Object(_) => None,
                })
                .collect::<Option<BTreeSet<_>>>()?,
        },
        ("string", None, None) if !validated => CoreType::Text {
            max_bytes: DEFAULT_TEXT_BYTES,
        },
        ("integer", None, None) => CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        }),
        ("boolean", None, None) => CoreType::Bool,
        _ => return None,
    };
    Some(if nullable || (!validated && !required) {
        optional(ty)
    } else {
        ty
    })
}

/// Whether every value in `range` (computed by `expr`) satisfies `target`.
fn fits(range: &Abs, expr: &RowExpr, target: &CoreType) -> bool {
    match (range, target) {
        (Abs::Opt { inner, .. }, CoreType::Option { inner: target }) => fits(inner, expr, target),
        (
            Abs::Opt {
                may_none: false,
                inner,
            },
            _,
        ) => fits(inner, expr, target),
        (Abs::Opt { .. }, _) => false,
        (_, CoreType::Option { inner }) => fits(range, expr, inner),
        (Abs::Bool, CoreType::Bool) => true,
        (Abs::Int { lo, hi }, CoreType::Int(bound)) => bound.lo <= *lo && *hi <= bound.hi,
        (Abs::Int { lo, hi }, CoreType::Decimal(bound)) => {
            within(i128::from(*lo), i128::from(*hi), 0, bound)
        }
        (
            Abs::Dec {
                scale,
                lo,
                hi,
                unit: None,
            },
            CoreType::Decimal(bound),
        ) => within(*lo, *hi, *scale, bound),
        (Abs::Enum(values), CoreType::Enum { values: allowed }) => values.is_subset(allowed),
        (Abs::Text { .. }, CoreType::Enum { values: allowed }) => {
            let mut leaves = BTreeSet::new();
            literal_leaves(expr, &mut leaves) && leaves.is_subset(allowed)
        }
        (Abs::Text { max_bytes }, CoreType::Text { max_bytes: allowed }) => max_bytes <= allowed,
        (Abs::Enum(values), CoreType::Text { max_bytes }) => values
            .iter()
            .all(|value| u32::try_from(value.len()).is_ok_and(|len| len <= *max_bytes)),
        _ => false,
    }
}

fn within(lo: i128, hi: i128, scale: u8, bound: &DecimalTy) -> bool {
    let Some(shift) = bound.scale.checked_sub(scale).and_then(pow10) else {
        return false;
    };
    let (Some(lo), Some(hi)) = (lo.checked_mul(shift), hi.checked_mul(shift)) else {
        return false;
    };
    let (Some(min), Some(max)) = (
        parse_at(bound.lo.as_str(), bound.scale),
        parse_at(bound.hi.as_str(), bound.scale),
    ) else {
        return false;
    };
    min <= lo && hi <= max
}

/// Collect the text literals `expr` can return; `false` when a result
/// position is anything but a text literal.
fn literal_leaves(expr: &RowExpr, leaves: &mut BTreeSet<String>) -> bool {
    match expr {
        RowExpr::Text(text) => {
            leaves.insert(text.clone());
            true
        }
        RowExpr::Conditional(_, then, otherwise) => {
            literal_leaves(then, leaves) && literal_leaves(otherwise, leaves)
        }
        RowExpr::Null
        | RowExpr::Bool(_)
        | RowExpr::Number(_)
        | RowExpr::Column(_)
        | RowExpr::Not(_)
        | RowExpr::Negate(_)
        | RowExpr::Arithmetic(..)
        | RowExpr::Compare(..)
        | RowExpr::And(..)
        | RowExpr::Or(..)
        | RowExpr::Coalesce(..) => false,
    }
}

#[cfg(test)]
mod tests {
    struct Untyped;
    impl super::DeriveTypes for Untyped {
        fn variants(&self, _: &str) -> Vec<&crate::EffectiveObjectType> {
            Vec::new()
        }
        fn governed(&self, _: &crate::EffectiveObjectType) -> bool {
            true
        }
    }

    #[test]
    fn total_derives_leave_the_pc_only_while_no_counter_read_consumes_them() {
        let d = |field: &str, expr: &str| format!(r#"{{"field":"{field}","expression":"{expr}"}}"#);
        let (f, g) = (d("f", "input.a > 0"), d("g", "input.f"));
        for (derive, precondition, free) in [
            (vec![f.clone()], "input.a > 1", "0"),
            (vec![f.clone()], "f", ""),
            (vec![f.clone()], "input.f", ""),
            (vec![f.clone(), g.clone()], "input.a > 1", "0 1"),
            (vec![f, g], "g", ""),
            (vec![d("g", "input.c")], "true", ""),
            (vec![d("n", "input.c")], "true", "0"),
            (vec![d("t", "input.t")], "true", ""),
        ] {
            let derive = derive.join(",");
            let action: norn_ir::ActionRoot = serde_json::from_str(&format!(
                r#"{{"actionId":"t.a","scopeRequired":[],"idempotent":true,"ledgered":true,"outputSchema":{{}},"derive":[{derive}],"preconditions":["{precondition}"],"inputSchema":{{"type":"object","required":["a","f"],"properties":{{"a":{{"type":"integer"}},"c":{{"type":"boolean"}},"f":{{"type":"boolean"}},"g":{{"type":"boolean"}},"n":{{"type":["boolean","null"]}},"t":{{"type":"string"}}}}}}}}"#
            ))
            .expect("action");
            let found = super::pc_free_derives(&action, &Untyped);
            let found: Vec<String> = found.iter().map(ToString::to_string).collect();
            assert_eq!(found.join(" "), free, "{derive} {precondition}");
        }
        assert_eq!(super::parse_at("-1.5", 2), Some(-150));
    }
}
