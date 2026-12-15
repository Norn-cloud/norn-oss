//! `CoreType` conversion, literal retyping, and numeric/branch type joins for
//! typed `LawIR` `CoreProgram` lowering.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{BinOp, Block, Let, Literal, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, Rounding, UnitRef, UnitSystem};

use super::def_helpers::SubjectSchema;
use super::expr::{ExprError, TemporalKind};
pub(super) use super::expr_render::{default_collection_max_items, default_text_max_bytes};
use super::law_core::SubjectCoreMember;
use super::schema::{SchemaNode, SchemaNodeKind};
use super::value_schema::ValueSchema;
use super::value_types::{
    DecimalType, PropertyType, Rounding as AuthoringRounding, TimezonePolicy, registry_value_type,
};

const MAX_DECIMAL_SCALE: u8 = 28;
const DEFAULT_SETTING_DECIMAL_SCALE: u8 = 6;

/// The widest exact 96-bit decimal at `scale` fraction digits.
#[must_use]
fn widest_decimal(scale: u8) -> Option<DecimalTy> {
    (scale <= MAX_DECIMAL_SCALE).then(|| norn_ir::v2::ty::widest_decimal(scale))
}

fn decimal_zero_text(scale: u8) -> String {
    if scale == 0 {
        "0".to_owned()
    } else {
        format!("0.{}", "0".repeat(usize::from(scale)))
    }
}

const fn convert_rounding(rounding: AuthoringRounding) -> Rounding {
    match rounding {
        AuthoringRounding::Refuse => Rounding::Refuse,
        AuthoringRounding::TowardZero => Rounding::TowardZero,
        AuthoringRounding::HalfEven => Rounding::HalfEven,
        AuthoringRounding::HalfAwayFromZero => Rounding::HalfAwayFromZero,
        AuthoringRounding::Floor => Rounding::Floor,
    }
}

pub(super) fn decimal_type_to_core(dec: &DecimalType) -> CoreType {
    let scale = u8::try_from(dec.scale)
        .unwrap_or(MAX_DECIMAL_SCALE)
        .min(MAX_DECIMAL_SCALE);
    let mut amount = norn_ir::v2::ty::widest_decimal(scale);
    amount.rounding = dec.rounding.map(convert_rounding);
    if let Some(unit) = &dec.denomination.unit {
        let system = if unit.system == "qudt" {
            UnitSystem::Qudt
        } else {
            UnitSystem::Ucum
        };
        CoreType::Quantity(Box::new(QuantityTy {
            amount,
            unit: UnitRef {
                system,
                code: unit.code.clone(),
            },
        }))
    } else {
        CoreType::Decimal(Box::new(amount))
    }
}

/// Resolves a declared authoring [`PropertyType`], expanding known registry
/// references (including `core.time.*`) to their underlying property type.
#[must_use]
pub(crate) fn resolve_law_property_type(declared: &PropertyType) -> PropertyType {
    match declared {
        PropertyType::Ref { name, .. } => registry_value_type(name)
            .or(match name.as_str() {
                "core.time.instant" => Some(PropertyType::Timestamp {
                    timezone: TimezonePolicy::Utc,
                }),
                "core.time.date" => Some(PropertyType::Date),
                "core.time.duration" => Some(PropertyType::Duration),
                _ => None,
            })
            .unwrap_or_else(|| declared.clone()),
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::Decimal(_)
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean
        | PropertyType::Timestamp { .. }
        | PropertyType::Date
        | PropertyType::Duration
        | PropertyType::JsonExt
        | PropertyType::Enum { .. } => declared.clone(),
    }
}

/// Converts a projected authoring [`PropertyType`] to its covering [`CoreType`].
#[must_use]
pub(crate) fn property_type_to_core(declared: &PropertyType, nullable: bool) -> CoreType {
    let resolved = resolve_law_property_type(declared);
    let inner = match resolved {
        PropertyType::Boolean => CoreType::Bool,
        PropertyType::Integer { .. } => CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        }),
        PropertyType::Decimal(dec) => decimal_type_to_core(&dec),
        PropertyType::Text { .. } | PropertyType::Ref { .. } => CoreType::Text {
            max_bytes: default_text_max_bytes(),
        },
        PropertyType::Enum { values } => {
            let set: BTreeSet<String> = values.into_iter().map(|v| v.value).collect();
            if set.is_empty() {
                CoreType::JsonExt
            } else {
                CoreType::Enum { values: set }
            }
        }
        PropertyType::Date => CoreType::Date,
        PropertyType::Timestamp { .. } => CoreType::Instant,
        PropertyType::Duration => CoreType::Duration,
        PropertyType::JsonExt | PropertyType::DecimalBinding { .. } => CoreType::JsonExt,
    };
    if nullable && !matches!(inner, CoreType::Option { .. }) {
        CoreType::Option {
            inner: Box::new(inner),
        }
    } else {
        inner
    }
}

/// Converts a `LawSettingBinding.valueType` (and optional sample literal) into a [`CoreType`].
pub(crate) fn setting_value_type_to_core(
    value_type: &str,
    sample_value: Option<&str>,
) -> Result<CoreType, String> {
    match value_type {
        "boolean" => Ok(CoreType::Bool),
        "text" => Ok(CoreType::Text {
            max_bytes: default_text_max_bytes(),
        }),
        "json" => Ok(CoreType::JsonExt),
        "number" => {
            let scale = match sample_value {
                Some(raw) => raw
                    .split_once('.')
                    .map_or(0, |(_, frac)| {
                        u8::try_from(frac.len()).unwrap_or(MAX_DECIMAL_SCALE)
                    })
                    .min(MAX_DECIMAL_SCALE),
                None => DEFAULT_SETTING_DECIMAL_SCALE,
            };
            let dec = widest_decimal(scale)
                .ok_or_else(|| format!("invalid decimal scale {scale} for law setting"))?;
            Ok(CoreType::Decimal(Box::new(dec)))
        }
        other => Err(format!(
            "law setting valueType {other:?} must be \"text\", \"number\", \"boolean\", or \"json\""
        )),
    }
}

/// Converts a closed [`ValueSchema`] into a [`SubjectSchema`] with [`SubjectCoreMember`] metadata.
pub(crate) fn subject_from_value_schema(schema: ValueSchema) -> Result<SubjectSchema, ExprError> {
    let mut core_fields = BTreeMap::new();
    if let ValueSchema::Object(ref obj) = schema {
        for (name, field) in &obj.properties {
            let member = match field {
                ValueSchema::Array { items, .. } => match items.as_ref() {
                    ValueSchema::Object(inner_obj) => SubjectCoreMember::LinkMany {
                        fields: object_fields_to_core(&inner_obj.properties)?,
                    },
                    ValueSchema::String { .. }
                    | ValueSchema::Integer { .. }
                    | ValueSchema::Number { .. }
                    | ValueSchema::Boolean { .. }
                    | ValueSchema::Null { .. }
                    | ValueSchema::Array { .. }
                    | ValueSchema::Nullable(_)
                    | ValueSchema::JsonValue { .. } => {
                        SubjectCoreMember::Property(value_schema_to_core(field)?)
                    }
                },
                ValueSchema::Object(inner_obj) => SubjectCoreMember::LinkOne {
                    fields: object_fields_to_core(&inner_obj.properties)?,
                },
                ValueSchema::Nullable(inner) => match inner.as_ref() {
                    ValueSchema::Object(inner_obj) => SubjectCoreMember::LinkOne {
                        fields: object_fields_to_core(&inner_obj.properties)?,
                    },
                    ValueSchema::String { .. }
                    | ValueSchema::Integer { .. }
                    | ValueSchema::Number { .. }
                    | ValueSchema::Boolean { .. }
                    | ValueSchema::Null { .. }
                    | ValueSchema::Array { .. }
                    | ValueSchema::Nullable(_)
                    | ValueSchema::JsonValue { .. } => {
                        SubjectCoreMember::Property(value_schema_to_core(field)?)
                    }
                },
                ValueSchema::String { .. }
                | ValueSchema::Integer { .. }
                | ValueSchema::Number { .. }
                | ValueSchema::Boolean { .. }
                | ValueSchema::Null { .. }
                | ValueSchema::JsonValue { .. } => {
                    SubjectCoreMember::Property(value_schema_to_core(field)?)
                }
            };
            core_fields.insert(name.clone(), member);
        }
    }
    Ok(SubjectSchema {
        schema,
        temporal: BTreeMap::new(),
        settings: None,
        core_fields,
        core_settings: BTreeMap::new(),
    })
}

fn schema_node_value_type(node: &SchemaNode) -> Option<(&PropertyType, bool)> {
    match &node.kind {
        SchemaNodeKind::ValueType(prop_ty) => Some((prop_ty, false)),
        SchemaNodeKind::Union(members) => {
            let mut found: Option<&PropertyType> = None;
            let mut has_null = false;
            for member in members {
                match &member.kind {
                    SchemaNodeKind::Null => has_null = true,
                    SchemaNodeKind::ValueType(prop_ty) if found.is_none() => found = Some(prop_ty),
                    SchemaNodeKind::String
                    | SchemaNodeKind::Int
                    | SchemaNodeKind::Finite
                    | SchemaNodeKind::Boolean
                    | SchemaNodeKind::Literals(_)
                    | SchemaNodeKind::Struct(_)
                    | SchemaNodeKind::Array(_)
                    | SchemaNodeKind::Union(_)
                    | SchemaNodeKind::ValueType(_)
                    | SchemaNodeKind::JsonValue => return None,
                }
            }
            if has_null {
                found.map(|prop_ty| (prop_ty, true))
            } else {
                None
            }
        }
        SchemaNodeKind::String
        | SchemaNodeKind::Int
        | SchemaNodeKind::Finite
        | SchemaNodeKind::Boolean
        | SchemaNodeKind::Null
        | SchemaNodeKind::Literals(_)
        | SchemaNodeKind::Struct(_)
        | SchemaNodeKind::Array(_)
        | SchemaNodeKind::JsonValue => None,
    }
}

fn record_temporal_kind(
    temporal: &mut BTreeMap<String, TemporalKind>,
    key: String,
    resolved: &PropertyType,
) {
    match resolved {
        PropertyType::Date => {
            temporal.insert(key, TemporalKind::Date);
        }
        PropertyType::Timestamp { .. } => {
            temporal.insert(key, TemporalKind::Timestamp);
        }
        PropertyType::Text { .. }
        | PropertyType::Integer { .. }
        | PropertyType::Decimal(_)
        | PropertyType::DecimalBinding { .. }
        | PropertyType::Boolean
        | PropertyType::Duration
        | PropertyType::JsonExt
        | PropertyType::Enum { .. }
        | PropertyType::Ref { .. } => {}
    }
}

/// Restores typed `PropertyType` fields (`Norn.date()`, `Norn.timestamp(...)`,
/// `Norn.ref("core.time.*")`) that `SchemaProjection::expression_input` flattened
/// to `ValueSchema::String`.
pub(crate) fn refine_subject_from_schema_node(subject: &mut SubjectSchema, node: &SchemaNode) {
    let SchemaNodeKind::Struct(fields) = &node.kind else {
        return;
    };
    for field in fields {
        if let Some((prop_ty, nullable)) = schema_node_value_type(&field.schema) {
            let resolved = resolve_law_property_type(prop_ty);
            let core_ty = property_type_to_core(prop_ty, nullable);
            subject
                .core_fields
                .insert(field.name.clone(), SubjectCoreMember::Property(core_ty));
            record_temporal_kind(&mut subject.temporal, field.name.clone(), &resolved);
        } else if let SchemaNodeKind::Array(items) = &field.schema.kind
            && let SchemaNodeKind::Struct(elem_fields) = &items.kind
            && let Some(SubjectCoreMember::LinkMany { fields: core_map }) =
                subject.core_fields.get_mut(&field.name)
        {
            for elem in elem_fields {
                if let Some((prop_ty, nullable)) = schema_node_value_type(&elem.schema) {
                    let resolved = resolve_law_property_type(prop_ty);
                    let core_ty = property_type_to_core(prop_ty, nullable);
                    core_map.insert(elem.name.clone(), core_ty);
                    record_temporal_kind(
                        &mut subject.temporal,
                        format!("{}.{}", field.name, elem.name),
                        &resolved,
                    );
                }
            }
        }
    }
}

fn refine_core_type(expr_ty: &CoreType, declared_ty: &CoreType) -> Option<CoreType> {
    if matches!(expr_ty, CoreType::Text { .. })
        && matches!(
            declared_ty,
            CoreType::Date
                | CoreType::Instant
                | CoreType::Duration
                | CoreType::Currency
                | CoreType::Enum { .. }
        )
    {
        return Some(declared_ty.clone());
    }
    if let (
        CoreType::Option { inner: expr_inner },
        CoreType::Option {
            inner: declared_inner,
        },
    ) = (expr_ty, declared_ty)
    {
        return refine_core_type(expr_inner, declared_inner).map(|inner| CoreType::Option {
            inner: Box::new(inner),
        });
    }
    None
}

/// Overlays effective declared `CoreType`s (such as `Date` or `Instant`) from a
/// subject entity declaration onto text-typed fields in a v1 `Norn.expression`
/// schema (e.g., `Schema.String` for declared `Norn.date()` properties).
pub(crate) fn refine_subject_from_declared(subject: &mut SubjectSchema, declared: &SubjectSchema) {
    for (name, member) in &mut subject.core_fields {
        let Some(decl_member) = declared.core_fields.get(name) else {
            continue;
        };
        match (member, decl_member) {
            (SubjectCoreMember::Property(expr_ty), SubjectCoreMember::Property(decl_ty)) => {
                if let Some(refined) = refine_core_type(expr_ty, decl_ty) {
                    *expr_ty = refined;
                    if let Some(&kind) = declared.temporal.get(name) {
                        subject.temporal.insert(name.clone(), kind);
                    }
                }
            }
            (
                SubjectCoreMember::LinkOne { fields },
                SubjectCoreMember::LinkOne {
                    fields: decl_fields,
                },
            )
            | (
                SubjectCoreMember::LinkMany { fields },
                SubjectCoreMember::LinkMany {
                    fields: decl_fields,
                },
            ) => {
                for (field_name, field_ty) in fields.iter_mut() {
                    if let Some(decl_field_ty) = decl_fields.get(field_name)
                        && let Some(refined) = refine_core_type(field_ty, decl_field_ty)
                    {
                        *field_ty = refined;
                        let key = format!("{name}.{field_name}");
                        if let Some(&kind) = declared.temporal.get(&key) {
                            subject.temporal.insert(key, kind);
                        }
                    }
                }
            }
            (
                SubjectCoreMember::Property(_),
                SubjectCoreMember::LinkOne { .. } | SubjectCoreMember::LinkMany { .. },
            )
            | (
                SubjectCoreMember::LinkOne { .. },
                SubjectCoreMember::Property(_) | SubjectCoreMember::LinkMany { .. },
            )
            | (
                SubjectCoreMember::LinkMany { .. },
                SubjectCoreMember::Property(_) | SubjectCoreMember::LinkOne { .. },
            ) => {}
        }
    }
}

fn object_fields_to_core(
    properties: &BTreeMap<String, ValueSchema>,
) -> Result<BTreeMap<String, CoreType>, ExprError> {
    let mut fields = BTreeMap::new();
    for (k, v) in properties {
        fields.insert(k.clone(), value_schema_to_core(v)?);
    }
    Ok(fields)
}

fn value_schema_to_core(schema: &ValueSchema) -> Result<CoreType, ExprError> {
    match schema {
        ValueSchema::Boolean { .. } => Ok(CoreType::Bool),
        ValueSchema::Integer { .. } => Ok(CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        })),
        ValueSchema::Number { norn_type, .. } => {
            if let Some(dec) = norn_type {
                Ok(decimal_type_to_core(dec))
            } else {
                let dec = widest_decimal(DEFAULT_SETTING_DECIMAL_SCALE).ok_or_else(|| {
                    ExprError::new("NORN-FLOW-EXPRESSION", "invalid default decimal scale")
                })?;
                Ok(CoreType::Decimal(Box::new(dec)))
            }
        }
        ValueSchema::String {
            enum_values: Some(vals),
            ..
        } => {
            let set: BTreeSet<String> = vals.iter().cloned().collect();
            if set.is_empty() {
                Ok(CoreType::JsonExt)
            } else {
                Ok(CoreType::Enum { values: set })
            }
        }
        ValueSchema::String {
            enum_values: None, ..
        } => Ok(CoreType::Text {
            max_bytes: default_text_max_bytes(),
        }),
        ValueSchema::Array { items, .. } => Ok(CoreType::List {
            elem: Box::new(value_schema_to_core(items)?),
            max_len: default_collection_max_items(),
        }),
        ValueSchema::Object(obj) => Ok(CoreType::Record {
            members: object_fields_to_core(&obj.properties)?,
        }),
        ValueSchema::Nullable(inner) => {
            let core_inner = value_schema_to_core(inner)?;
            if matches!(core_inner, CoreType::Option { .. }) {
                Ok(core_inner)
            } else {
                Ok(CoreType::Option {
                    inner: Box::new(core_inner),
                })
            }
        }
        ValueSchema::JsonValue { .. } => Ok(CoreType::JsonExt),
        ValueSchema::Null { .. } => Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            "untyped null schema has no typed CoreProgram representation",
        )),
    }
}

pub(super) fn expect_bool(ty: &CoreType) -> Result<(), ExprError> {
    if *ty == CoreType::Bool {
        Ok(())
    } else {
        Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            "expected a boolean CoreProgram operand",
        ))
    }
}

pub(super) fn untyped_none() -> CoreType {
    CoreType::Option {
        inner: Box::new(CoreType::JsonExt),
    }
}

pub(super) fn retype_in(
    lets: &mut [Let],
    id: ValueId,
    hint: &CoreType,
) -> Result<Option<CoreType>, ExprError> {
    let Some(binding) = lets.iter_mut().find(|b| b.id == id) else {
        return Ok(None);
    };
    let target = match hint {
        CoreType::Option { inner } => inner.as_ref(),
        other => other,
    };
    let Op::Const { value } = &mut binding.op else {
        return Ok(None);
    };
    match value {
        Literal::Text(text) => match target {
            CoreType::Enum { values } => {
                if !values.contains(text.as_str()) {
                    return Err(ExprError::new(
                        "NORN-FLOW-TYPE",
                        format!("unknown enum literal {text:?}"),
                    ));
                }
                let val = text.clone();
                let new_ty = CoreType::Enum {
                    values: BTreeSet::from([val.clone()]),
                };
                *value = Literal::Enum(val);
                binding.ty = new_ty.clone();
                Ok(Some(new_ty))
            }
            CoreType::Date => {
                let val = text.clone();
                *value = Literal::Date(val);
                binding.ty = CoreType::Date;
                Ok(Some(CoreType::Date))
            }
            CoreType::Currency => {
                binding.ty = CoreType::Currency;
                Ok(Some(CoreType::Currency))
            }
            CoreType::Bool
            | CoreType::Int(_)
            | CoreType::Decimal(_)
            | CoreType::Quantity(_)
            | CoreType::Text { .. }
            | CoreType::Instant
            | CoreType::Duration
            | CoreType::Option { .. }
            | CoreType::List { .. }
            | CoreType::Record { .. }
            | CoreType::JsonExt => Ok(None),
        },
        Literal::None if matches!(hint, CoreType::Option { .. }) => {
            binding.ty = hint.clone();
            Ok(Some(hint.clone()))
        }
        Literal::Bool(_)
        | Literal::Int(_)
        | Literal::Decimal(_)
        | Literal::Enum(_)
        | Literal::Date(_)
        | Literal::None => Ok(None),
    }
}

pub(super) fn parse_decimal_literal(text: &str) -> Result<(u8, DecimalLiteral), ExprError> {
    if text.contains(['e', 'E']) {
        return Err(ExprError::new(
            "NORN-FLOW-LITERAL",
            format!("scientific notation literal {text:?} is not an exact decimal"),
        ));
    }
    let scale = text
        .split_once('.')
        .map_or(0, |(_, frac)| u8::try_from(frac.len()).unwrap_or(u8::MAX));
    if scale > MAX_DECIMAL_SCALE {
        return Err(ExprError::new(
            "NORN-FLOW-LITERAL",
            format!("decimal literal {text:?} exceeds scale {MAX_DECIMAL_SCALE}"),
        ));
    }
    Ok((scale, DecimalLiteral(text.to_owned())))
}

pub(super) fn numeric_info(ty: &CoreType) -> Option<(u8, Option<&UnitRef>)> {
    match ty {
        CoreType::Int(_) => Some((0, None)),
        CoreType::Decimal(dec) => Some((dec.scale, None)),
        CoreType::Quantity(qty) => Some((qty.amount.scale, Some(&qty.unit))),
        CoreType::Bool
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

fn wide_numeric(scale: u8, unit: Option<&UnitRef>) -> Option<CoreType> {
    let amount = widest_decimal(scale)?;
    Some(match unit {
        Some(unit) => CoreType::Quantity(Box::new(QuantityTy {
            amount,
            unit: unit.clone(),
        })),
        None => CoreType::Decimal(Box::new(amount)),
    })
}

pub(super) fn arith_result_type(op: BinOp, lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    if matches!((lhs, rhs), (CoreType::Int(_), CoreType::Int(_))) {
        return Some(CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        }));
    }
    let ((ls, lu), (rs, ru)) = (numeric_info(lhs)?, numeric_info(rhs)?);
    if op == BinOp::Mul {
        let unit = match (lu, ru) {
            (Some(_), Some(_)) => return None,
            (unit, None) | (None, unit) => unit,
        };
        return wide_numeric(ls.checked_add(rs)?, unit);
    }
    if lu == ru {
        wide_numeric(ls.max(rs), lu)
    } else {
        None
    }
}

fn decimal_info(ty: &CoreType) -> Option<(u8, Option<&UnitRef>)> {
    match ty {
        CoreType::Decimal(dec) => Some((dec.scale, None)),
        CoreType::Quantity(qty) => Some((qty.amount.scale, Some(&qty.unit))),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

pub(super) fn try_mul_result_type(lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    let ((ls, lu), (rs, ru)) = (decimal_info(lhs)?, decimal_info(rhs)?);
    let unit = match (lu, ru) {
        (Some(_), Some(_)) => return None,
        (unit, None) | (None, unit) => unit,
    };
    let inner = wide_numeric(ls.checked_add(rs)?, unit)?;
    Some(CoreType::Option {
        inner: Box::new(inner),
    })
}

pub(super) fn nearest_quotients_result_type(lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    let ((ls, lu), (rs, ru)) = (decimal_info(lhs)?, decimal_info(rhs)?);
    if ls != rs || lu != ru {
        return None;
    }
    Some(CoreType::List {
        elem: Box::new(CoreType::Decimal(Box::new(widest_decimal(ls)?))),
        max_len: 2,
    })
}

pub(super) fn finish_try_mul<'a>(
    left: &super::expr::Expr,
    right: &super::expr::Expr,
    root: impl Fn(&str) -> Option<&'a ValueSchema>,
    mut lhs: super::law_core::Lowered,
    mut rhs: super::law_core::Lowered,
    mut bind: impl FnMut(CoreType, Op) -> Result<super::law_core::Lowered, ExprError>,
) -> Result<super::law_core::Lowered, ExprError> {
    cancel_rate_unit(left, right, root, &mut lhs, &mut rhs, &mut bind)?;
    let result_ty = try_mul_result_type(&lhs.1, &rhs.1).ok_or_else(|| {
        ExprError::new(
            "NORN-FLOW-TYPE",
            "try_mul requires two exact decimal operands (at most one with a unit) whose scales sum to at most 28",
        )
    })?;
    bind(
        result_ty,
        Op::Bin {
            fun: BinOp::TryMul,
            lhs: lhs.0,
            rhs: rhs.0,
        },
    )
}

pub(super) fn finish_nearest_quotients(
    lhs: &super::law_core::Lowered,
    rhs: &super::law_core::Lowered,
    mut bind: impl FnMut(CoreType, Op) -> Result<super::law_core::Lowered, ExprError>,
) -> Result<super::law_core::Lowered, ExprError> {
    let result_ty = nearest_quotients_result_type(&lhs.1, &rhs.1).ok_or_else(|| {
        ExprError::new(
            "NORN-FLOW-TYPE",
            "nearest_quotients requires two exact decimal operands with the same scale and unit",
        )
    })?;
    bind(
        result_ty,
        Op::Bin {
            fun: BinOp::NearestQuotients,
            lhs: lhs.0,
            rhs: rhs.0,
        },
    )
}

pub(super) fn is_valid_dst_policy(policy: &str) -> bool {
    matches!(policy, "reject" | "earlier" | "later")
}

pub(super) fn validate_dst_policy_ty(ty: &CoreType) -> Result<(), ExprError> {
    match ty {
        CoreType::Enum { values }
            if !values.is_empty() && values.iter().all(|value| is_valid_dst_policy(value)) =>
        {
            Ok(())
        }
        CoreType::Enum { .. } => Err(ExprError::new(
            "NORN-FLOW-TYPE",
            "resolveLocalTimestamp DST policy enum may contain only \"reject\", \"earlier\", or \"later\"",
        )),
        CoreType::Text { .. } => Err(ExprError::new(
            "NORN-FLOW-TYPE",
            "resolveLocalTimestamp DST policy must be a core.time.dst_policy enum or valid string literal (\"reject\", \"earlier\", or \"later\")",
        )),
        CoreType::Bool
        | CoreType::Int(_)
        | CoreType::Decimal(_)
        | CoreType::Quantity(_)
        | CoreType::Currency
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => Err(ExprError::new(
            "NORN-FLOW-TYPE",
            "resolveLocalTimestamp requires a DST policy enum or valid string literal operand",
        )),
    }
}

impl super::law_core::LawLowerer<'_> {
    pub(super) fn lower_try_mul(
        &mut self,
        left: &super::expr::Expr,
        right: &super::expr::Expr,
        depth: usize,
    ) -> Result<super::law_core::Lowered, ExprError> {
        let lhs = self.lower(left, depth)?;
        let rhs = self.lower(right, depth)?;
        let subject = self.subject;
        let root = |name: &str| (name == "input").then_some(&subject.schema);
        finish_try_mul(left, right, root, lhs, rhs, |ty, op| self.bind(ty, op))
    }

    pub(super) fn lower_nearest_quotients(
        &mut self,
        numerator: &super::expr::Expr,
        denominator: &super::expr::Expr,
        depth: usize,
    ) -> Result<super::law_core::Lowered, ExprError> {
        let lhs = self.lower(numerator, depth)?;
        let rhs = self.lower(denominator, depth)?;
        let (lhs, rhs) = self.align_operands(lhs, rhs)?;
        finish_nearest_quotients(&lhs, &rhs, |ty, op| self.bind(ty, op))
    }
}

fn rate_denominator<'a>(
    expr: &super::expr::Expr,
    root: &impl Fn(&str) -> Option<&'a ValueSchema>,
) -> Option<&'a super::value_types::UnitRef> {
    let super::expr::Expr::Input { name, path } = expr else {
        return None;
    };
    let mut schema = root(name)?;
    for key in path {
        let ValueSchema::Object(obj) = schema else {
            return None;
        };
        schema = obj.properties.get(key)?;
    }
    let ValueSchema::Number {
        norn_type: Some(dec),
        ..
    } = schema
    else {
        return None;
    };
    dec.denomination.per_unit.as_ref()
}

/// A rate stores its numeric value per one denominator unit. Divide a matching
/// quantity by that unit at its original scale, so the division is exact.
pub(super) fn cancel_rate_unit<'a>(
    left: &super::expr::Expr,
    right: &super::expr::Expr,
    root: impl Fn(&str) -> Option<&'a ValueSchema>,
    lhs: &mut super::law_core::Lowered,
    rhs: &mut super::law_core::Lowered,
    mut bind: impl FnMut(CoreType, Op) -> Result<super::law_core::Lowered, ExprError>,
) -> Result<(), ExprError> {
    let (unit, quantity) = if let Some(unit) = rate_denominator(left, &root) {
        (unit, rhs)
    } else if let Some(unit) = rate_denominator(right, &root) {
        (unit, lhs)
    } else {
        return Ok(());
    };
    let CoreType::Quantity(q) = &quantity.1 else {
        return Ok(());
    };
    let system = match q.unit.system {
        UnitSystem::Ucum => "ucum",
        UnitSystem::Qudt => "qudt",
    };
    if system != unit.system || q.unit.code != unit.code {
        return Err(ExprError::new(
            "NORN-FLOW-TYPE",
            "quantity unit must match the rate denominator",
        ));
    }
    let (den, _) = bind(
        CoreType::Quantity(Box::new(QuantityTy {
            unit: q.unit.clone(),
            amount: norn_ir::v2::ty::widest_decimal(0),
        })),
        Op::Const {
            value: Literal::Int(1),
        },
    )?;
    *quantity = bind(
        CoreType::Decimal(Box::new(q.amount.clone())),
        Op::Div {
            num: quantity.0,
            den,
            scale: q.amount.scale,
            rounding: Rounding::TowardZero,
        },
    )?;
    Ok(())
}

pub(super) fn sum_accumulator_shape(ty: &CoreType) -> Option<(CoreType, Literal, CoreType)> {
    match ty {
        CoreType::Int(_) => Some((
            CoreType::Int(IntRange { lo: 0, hi: 0 }),
            Literal::Int(0),
            CoreType::Int(IntRange {
                lo: i64::MIN,
                hi: i64::MAX,
            }),
        )),
        CoreType::Decimal(dec) => {
            let zero = DecimalLiteral(decimal_zero_text(dec.scale));
            let init_ty = CoreType::Decimal(Box::new(DecimalTy {
                scale: dec.scale,
                lo: zero.clone(),
                hi: zero.clone(),
                rounding: None,
            }));
            let acc_ty = CoreType::Decimal(Box::new(widest_decimal(dec.scale)?));
            Some((init_ty, Literal::Decimal(zero), acc_ty))
        }
        CoreType::Quantity(qty) => {
            let scale = qty.amount.scale;
            let zero = DecimalLiteral(decimal_zero_text(scale));
            let init_ty = CoreType::Quantity(Box::new(QuantityTy {
                amount: DecimalTy {
                    scale,
                    lo: zero.clone(),
                    hi: zero.clone(),
                    rounding: None,
                },
                unit: qty.unit.clone(),
            }));
            let acc_ty = CoreType::Quantity(Box::new(QuantityTy {
                amount: widest_decimal(scale)?,
                unit: qty.unit.clone(),
            }));
            Some((init_ty, Literal::Decimal(zero), acc_ty))
        }
        CoreType::Bool
        | CoreType::Currency
        | CoreType::Text { .. }
        | CoreType::Enum { .. }
        | CoreType::Instant
        | CoreType::Date
        | CoreType::Duration
        | CoreType::Option { .. }
        | CoreType::List { .. }
        | CoreType::Record { .. }
        | CoreType::JsonExt => None,
    }
}

pub(super) fn join_core_types(lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    if lhs == rhs {
        return Some(lhs.clone());
    }
    match (lhs, rhs) {
        (CoreType::Int(a), CoreType::Int(b)) => Some(CoreType::Int(IntRange {
            lo: a.lo.min(b.lo),
            hi: a.hi.max(b.hi),
        })),
        (CoreType::Text { max_bytes: a }, CoreType::Text { max_bytes: b }) => {
            Some(CoreType::Text {
                max_bytes: (*a).max(*b),
            })
        }
        (CoreType::Enum { values: a }, CoreType::Enum { values: b }) => Some(CoreType::Enum {
            values: a.union(b).cloned().collect(),
        }),
        (CoreType::Record { members: a }, CoreType::Record { members: b })
            if a.len() == b.len() && a.keys().eq(b.keys()) =>
        {
            let mut merged = BTreeMap::new();
            for (k, va) in a {
                let vb = b.get(k)?;
                merged.insert(k.clone(), join_core_types(va, vb)?);
            }
            Some(CoreType::Record { members: merged })
        }
        (CoreType::Option { inner }, other) | (other, CoreType::Option { inner }) => {
            let joined = if let CoreType::Option { inner: nested } = other {
                join_core_types(inner, nested)?
            } else {
                join_core_types(inner, other)?
            };
            Some(CoreType::Option {
                inner: Box::new(joined),
            })
        }
        (left, right) => {
            let ((ls, lu), (rs, ru)) = (numeric_info(left)?, numeric_info(right)?);
            if lu == ru {
                wide_numeric(ls.max(rs), lu)
            } else {
                None
            }
        }
    }
}

pub(super) fn join_blocks(
    (then, then_ty): (&mut Block, CoreType),
    (otherwise, else_ty): (&mut Block, CoreType),
) -> Option<CoreType> {
    if let Some(joined) = join_core_types(&then_ty, &else_ty) {
        return Some(joined);
    }
    let then_ty = retype_in(&mut then.lets, then.result, &else_ty)
        .ok()
        .flatten()
        .unwrap_or(then_ty);
    let else_ty = retype_in(&mut otherwise.lets, otherwise.result, &then_ty)
        .ok()
        .flatten()
        .unwrap_or(else_ty);
    join_core_types(&then_ty, &else_ty)
}
