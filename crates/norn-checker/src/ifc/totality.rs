//! Which action derivations cannot refuse, shared by IFC and kernel reveal checks.

use std::collections::{BTreeMap, BTreeSet};

use norn_core::{Abs, CoreEnv, Totality, admit_core};
use norn_ir::v2::core::{Block, CoreProgram, Literal, Op, ReadSource};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use norn_ir::{
    ActionEffectProgram, ActionRoot, DecimalLiteral, JsonValue, PropertyConstraints, PropertyType,
};

use crate::entity_instance::{EffectiveKind, EffectiveObjectType, EffectiveProperty};

const BUDGET: u64 = 1_000_000_000;
const DEFAULT_TEXT_BYTES: u32 = 65_536;

/// The effective types an action's derivations read and write.
pub trait DeriveTypes {
    /// Every concrete effective type an object declared as `declared` may be.
    fn variants(&self, declared: &str) -> Vec<&EffectiveObjectType>;
    /// Whether a governing law or invariant may refuse a write to `object`.
    fn governed(&self, object: &EffectiveObjectType) -> bool;
}

#[derive(Clone, Copy)]
enum Origin<'a> {
    Slice { entry: &'a str, property: &'a str },
    Input(&'a str),
}

fn rewrite_derive_block(block: &mut Block, action: &ActionRoot, types: &dyn DeriveTypes) -> bool {
    for binding in &mut block.lets {
        if let Op::Read { path } = &binding.op {
            let origin = match (path.alias.as_str(), path.hops.as_slice()) {
                ("slice", [entry]) => Origin::Slice {
                    entry: entry.as_str(),
                    property: path.property.as_str(),
                },
                ("input", []) => Origin::Input(path.property.as_str()),
                _ => return false,
            };
            let Some(ty) = column_type(action, origin, types) else {
                return false;
            };
            binding.ty = ty;
        } else if let Op::If {
            then, otherwise, ..
        } = &mut binding.op
        {
            if !rewrite_derive_block(then, action, types)
                || !rewrite_derive_block(otherwise, action, types)
            {
                return false;
            }
        } else if !matches!(
            binding.op,
            Op::Const { .. } | Op::Un { .. } | Op::Bin { .. } | Op::Unwrap { .. }
        ) {
            return false;
        }
    }
    true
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
        .filter(|(_, step)| derive_is_total(action, step.field.as_str(), &step.expression, types))
        .map(|(index, _)| index)
        .collect()
}

/// Total derives whose field no precondition and no program-counter derive reads, transitively.
#[must_use]
pub fn pc_free_derives(action: &ActionRoot, types: &dyn DeriveTypes) -> BTreeSet<usize> {
    let total = total_derives(action, types);
    let mut pending: Vec<&CoreProgram> = action
        .preconditions
        .iter()
        .chain(
            action
                .derive
                .iter()
                .enumerate()
                .filter(|(i, _)| !BTreeSet::contains(&total, i))
                .map(|(_, s)| &s.expression),
        )
        .collect();
    let mut consumed = BTreeSet::new();
    while let Some(expr) = pending.pop() {
        let input_paths = norn_expr::program_read_paths(expr, "input");
        let reads_all_inputs = BTreeSet::contains(&input_paths, &Vec::new());
        let mut fields: BTreeSet<String> = input_paths
            .into_iter()
            .filter_map(|p| p.into_iter().next())
            .collect();
        fields.extend(expr.params.iter().map(|p| p.name.clone()));
        fields.extend(expr.read_paths().into_iter().map(|p| p.alias));
        for (index, step) in action.derive.iter().enumerate() {
            if (reads_all_inputs || BTreeSet::contains(&fields, step.field.as_str()))
                && consumed.insert(index)
            {
                pending.push(&step.expression);
            }
        }
    }
    total.difference(&consumed).copied().collect()
}

fn derive_is_total(
    action: &ActionRoot,
    field: &str,
    expression: &CoreProgram,
    types: &dyn DeriveTypes,
) -> bool {
    if !expression.params.is_empty() || !expression.tables.is_empty() {
        return false;
    }
    let mut program = expression.clone();
    if !rewrite_derive_block(&mut program.body, action, types) {
        return false;
    }
    let env = CoreEnv {
        aliases: BTreeMap::from([
            ("slice".to_owned(), ReadSource::Snapshot),
            ("input".to_owned(), ReadSource::Snapshot),
        ]),
        budget: BUDGET,
    };
    let Ok(admitted) = admit_core(program, &env) else {
        return false;
    };
    if admitted.totality() != Totality::Total {
        return false;
    }
    let range = admitted.range();
    let Some(validated) = input_type(action, field, true) else {
        return false;
    };
    fits(range, expression, &validated) && writes_fit(action, field, range, expression, types)
}

fn writes_fit(
    action: &ActionRoot,
    field: &str,
    range: &Abs,
    expr: &CoreProgram,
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
                    .map(|(prop, _)| prop.as_str())
                    .collect(),
                Some((lifecycle.as_str(), transition.as_str())),
            )
        }
        ActionEffectProgram::UpsertInputObject { .. } => (vec![field], None),
        ActionEffectProgram::MutateParentWithRows { .. } => return false,
    };
    let variants = types.variants(target.object_kind);
    !variants.is_empty()
        && variants.into_iter().all(|object| {
            if let Some((lc, tr)) = guards
                && object
                    .lifecycle(lc)
                    .and_then(|m| m.lifecycle.transitions.iter().find(|s| s.id.as_str() == tr))
                    .is_none_or(|s| !s.guards.is_empty())
            {
                return false;
            }
            properties.iter().all(|&name| {
                let Some(prop) = object.property(name) else {
                    return matches!(effect, ActionEffectProgram::UpsertInputObject { .. });
                };
                !types.governed(object)
                    && !prop.protected()
                    && !prop.immutable_after_create()
                    && prop.origin().is_none()
                    && object.lifecycle(name).is_none()
                    && !keyed(object, name)
                    && !feeds_computed(object, name)
                    && property_type(prop, true).is_some_and(|ty| fits(range, expr, &ty))
            })
        })
}

fn keyed(object: &EffectiveObjectType, property: &str) -> bool {
    object
        .keys
        .iter()
        .flat_map(|k| &k.components)
        .any(|c| c.as_str() == property)
}

fn feeds_computed(object: &EffectiveObjectType, property: &str) -> bool {
    object.properties.iter().any(|c| {
        c.computed_inputs().is_some_and(|inputs| match inputs {
            crate::entity_instance::ComputedInputs::Named(names) => {
                names.iter().any(|n| n.as_str() == property)
            }
        })
    })
}

fn column_type(
    action: &ActionRoot,
    origin: Origin<'_>,
    types: &dyn DeriveTypes,
) -> Option<CoreType> {
    match origin {
        Origin::Input(field) => input_type(action, field, false),
        Origin::Slice { entry, property } => {
            let declared = action.slice.iter().find(|c| c.name == entry)?;
            if declared.is_list() {
                return None;
            }
            let mut found: Option<CoreType> = None;
            for object in types.variants(declared.object_type.as_str()) {
                let prop = object.property(property)?;
                if prop.is_computed() {
                    return None;
                }
                let ty = property_type(prop, false)?;
                if found.as_ref().is_some_and(|prev| *prev != ty) {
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

fn decimal_ty(scale: u8, lo: i128, hi: i128) -> Option<CoreType> {
    Some(CoreType::Decimal(Box::new(DecimalTy {
        scale,
        lo: literal(lo, scale)?,
        hi: literal(hi, scale)?,
        rounding: None,
    })))
}

fn property_type(property: &EffectiveProperty, write: bool) -> Option<CoreType> {
    let EffectiveKind::Base(declared) = &property.kind else {
        return None;
    };
    let constraints = &property.constraints;
    let ty = if let PropertyType::Decimal {
        scale,
        unit: None,
        per_unit: None,
        unit_source,
        ..
    } = declared
        && unit_source.is_empty()
    {
        let scale = u8::try_from(scale.0).ok()?;
        let (lo, hi) = bounds(constraints, scale)?;
        decimal_ty(scale, lo, hi)?
    } else if matches!(declared, PropertyType::Integer { .. }) {
        let (lo, hi) = bounds(constraints, 0)?;
        CoreType::Int(IntRange {
            lo: i64::try_from(lo).ok()?,
            hi: i64::try_from(hi).ok()?,
        })
    } else if matches!(declared, PropertyType::Boolean {}) {
        CoreType::Bool
    } else if let PropertyType::Enum { values } = declared {
        CoreType::Enum {
            values: values.iter().map(|v| v.value.clone()).collect(),
        }
    } else if matches!(declared, PropertyType::Text { .. }) && !write {
        let max_bytes = constraints
            .iter()
            .filter_map(|s| s.max_length)
            .map(|l| l.0.saturating_mul(4))
            .min()
            .map_or(DEFAULT_TEXT_BYTES, |b| u32::try_from(b).unwrap_or(u32::MAX));
        CoreType::Text { max_bytes }
    } else {
        return None;
    };
    Some(if property.nullable { optional(ty) } else { ty })
}

fn bounds(constraints: &[PropertyConstraints], scale: u8) -> Option<(i128, i128)> {
    let widest = norn_core::MAX_MANTISSA;
    let (mut lo, mut hi) = (widest.checked_neg()?, widest);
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

fn parse_at(text: &str, scale: u8) -> Option<i128> {
    let (neg, digits) = text.strip_prefix('-').map_or((false, text), |r| (true, r));
    let (whole, frac) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || !frac.bytes().all(|b| b.is_ascii_digit())
        || frac.len() > usize::from(scale)
    {
        return None;
    }
    let zeros = "0".repeat(usize::from(scale).saturating_sub(frac.len()));
    let mag: i128 = format!("{whole}{frac}{zeros}").parse().ok()?;
    let val = if neg { mag.checked_neg()? } else { mag };
    (val.abs() <= norn_core::MAX_MANTISSA).then_some(val)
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
    let (whole, frac) = padded.split_at(padded.len().checked_sub(width)?);
    let sign = if mantissa < 0 { "-" } else { "" };
    Some(DecimalLiteral(if frac.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{frac}")
    }))
}

fn input_type(action: &ActionRoot, field: &str, validated: bool) -> Option<CoreType> {
    let schema = action
        .input_schema
        .get("properties")?
        .as_object()?
        .get(field)?
        .as_object()?;
    let required = action
        .input_schema
        .get("required")
        .and_then(JsonValue::as_array)
        .is_some_and(|names| names.iter().any(|n| n.as_string() == Some(field)));
    if validated
        && schema.keys().any(|k| {
            !matches!(
                k.as_str(),
                "type" | "nornType" | "enum" | "description" | "title"
            )
        })
    {
        return None;
    }
    let (kind, nullable) = if let Some(k) = schema.get("type")?.as_string() {
        (k, false)
    } else {
        let kinds = schema.get("type")?.as_array()?;
        let names: Vec<&str> = kinds.iter().filter_map(JsonValue::as_string).collect();
        match names.as_slice() {
            [kind, "null"] | ["null", kind] => (*kind, true),
            _ => return None,
        }
    };
    let ty = match (kind, schema.get("nornType"), schema.get("enum")) {
        ("number", Some(JsonValue::Object(norn)), None) => {
            if norn.keys().any(|k| k != "kind" && k != "scale")
                || norn.get("kind").and_then(JsonValue::as_string) != Some("decimal")
            {
                return None;
            }
            let JsonValue::Number(scale) = norn.get("scale")? else {
                return None;
            };
            let scale = (0_u8..=18).find(|&c| (f64::from(c) - *scale).abs() < f64::EPSILON)?;
            let widest = norn_core::MAX_MANTISSA;
            decimal_ty(scale, widest.checked_neg()?, widest)?
        }
        ("string", None, Some(JsonValue::Array(values))) => CoreType::Enum {
            values: values
                .iter()
                .map(|v| v.as_string().map(str::to_owned))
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

fn fits(range: &Abs, expr: &CoreProgram, target: &CoreType) -> bool {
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
        (Abs::Int { lo, hi }, CoreType::Int(b)) => b.lo <= *lo && *hi <= b.hi,
        (Abs::Int { lo, hi }, CoreType::Decimal(b)) => {
            within(i128::from(*lo), i128::from(*hi), 0, b)
        }
        (
            Abs::Dec {
                scale,
                lo,
                hi,
                unit: None,
            },
            CoreType::Decimal(b),
        ) => within(*lo, *hi, *scale, b),
        (Abs::Enum(values), CoreType::Enum { values: allowed }) => values.is_subset(allowed),
        (Abs::Text { .. }, CoreType::Enum { values: allowed }) => {
            block_literal_leaves(&expr.body, &BTreeMap::new())
                .is_some_and(|leaves| leaves.is_subset(allowed))
        }
        (Abs::Text { max_bytes }, CoreType::Text { max_bytes: allowed }) => max_bytes <= allowed,
        (Abs::Enum(values), CoreType::Text { max_bytes }) => values
            .iter()
            .all(|v| u32::try_from(v.len()).is_ok_and(|len| len <= *max_bytes)),
        _ => false,
    }
}

fn within(lo: i128, hi: i128, scale: u8, bound: &DecimalTy) -> bool {
    let Some(shift) = bound
        .scale
        .checked_sub(scale)
        .and_then(|e| 10_i128.checked_pow(u32::from(e)))
    else {
        return false;
    };
    let (Some(lo), Some(hi), Some(min), Some(max)) = (
        lo.checked_mul(shift),
        hi.checked_mul(shift),
        parse_at(bound.lo.as_str(), bound.scale),
        parse_at(bound.hi.as_str(), bound.scale),
    ) else {
        return false;
    };
    min <= lo && hi <= max
}

fn block_literal_leaves(
    block: &Block,
    outer: &BTreeMap<ValueId, BTreeSet<String>>,
) -> Option<BTreeSet<String>> {
    let mut env = outer.clone();
    for binding in &block.lets {
        if let Op::Const {
            value: Literal::Text(text) | Literal::Enum(text),
        } = &binding.op
        {
            env.insert(binding.id, BTreeSet::from([text.clone()]));
        } else if let Op::If {
            then, otherwise, ..
        } = &binding.op
            && let (Some(mut left), Some(right)) = (
                block_literal_leaves(then, &env),
                block_literal_leaves(otherwise, &env),
            )
        {
            left.extend(right);
            env.insert(binding.id, left);
        }
    }
    env.remove(&block.result)
}
