//! Typed [`CoreProgram`] lowering for non-law expressions, `ValueSchema` to
//! `CoreType` conversion, action stamp programs, and expression budget /
//! temporal utilities.
//!
//! No ZEN text rendering, no parser shims, and no fallback escapes: every
//! non-law expression lowers directly to a typed [`CoreProgram`].
//! Op lowering helpers live in [`super::zen_parser`].

use std::collections::BTreeMap;

use norn_ir::v2::core::{Block, CoreProgram, Let, Literal, Op, Param, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ParamId, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, LinkId, PropertyId, Rounding, UnitRef, UnitSystem, ValueLimits};
use serde_json::Value;
use tsrs_ast::Node;
use tsrs_core::P;

use super::expr::{BinderId, Binding, Expr, ExprError, ReadLimits, Scope};
use super::expr_narrow::narrowed_scope;
use super::expr_type::{ResolvedBinding, resolve_binding};
use super::types::CompileError;
use super::value_schema::{TemporalSchema, ValueSchema};
use super::value_types::Rounding as AuthoringRounding;

pub(super) const MAX_LOWER_DEPTH: usize = 64;
const MAX_DECIMAL_SCALE: u8 = 28;
const DEFAULT_NUMBER_DECIMAL_SCALE: u8 = 6;

pub(super) type Lowered = (ValueId, CoreType);

/// Validates an identifier key (`[A-Za-z_][A-Za-z0-9_]*`).
///
/// # Errors
///
/// Returns [`ExprError`] if `name` is not a valid identifier.
pub(crate) fn zen_key(name: &str) -> Result<&str, ExprError> {
    let mut bytes = name.bytes();
    let ok = bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !ok {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            format!("record key {name:?} is not an identifier"),
        ));
    }
    Ok(name)
}

/// Default bounded UTF-8 byte cap matching `ValueLimits::DEFAULT`.
#[must_use]
pub(crate) fn default_text_max_bytes() -> u32 {
    u32::try_from(ValueLimits::DEFAULT.effective_string_max_bytes(None)).unwrap_or(u32::MAX)
}

/// Default bounded collection item cap matching `ValueLimits::DEFAULT`.
#[must_use]
pub(crate) fn default_collection_max_items() -> u32 {
    ValueLimits::DEFAULT.effective_collection_max_items(None)
}

pub(crate) use norn_ir::v2::ty::widest_decimal;

pub(super) fn untyped_none() -> CoreType {
    CoreType::Option {
        inner: Box::new(CoreType::Text { max_bytes: 0 }),
    }
}

pub(super) fn parse_decimal_literal(text: &str) -> Result<(u8, DecimalLiteral), ExprError> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.contains('e') || trimmed.contains('E') {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            format!("numeric literal {text:?} is not a canonical exact decimal"),
        ));
    }
    let unsigned = trimmed.strip_prefix('-').unwrap_or(trimmed);
    let scale = match unsigned.split_once('.') {
        Some((whole, frac))
            if !whole.is_empty()
                && !frac.is_empty()
                && whole.bytes().all(|b| b.is_ascii_digit())
                && frac.bytes().all(|b| b.is_ascii_digit()) =>
        {
            u8::try_from(frac.len()).map_err(|_err| {
                ExprError::new("NORN-FLOW-TYPE", "decimal literal exceeds scale 28")
            })?
        }
        None if !unsigned.is_empty() && unsigned.bytes().all(|b| b.is_ascii_digit()) => 0,
        _ => {
            return Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                format!("numeric literal {text:?} is not a canonical exact decimal"),
            ));
        }
    };
    if scale > MAX_DECIMAL_SCALE {
        return Err(ExprError::new(
            "NORN-FLOW-TYPE",
            "decimal literal exceeds scale 28",
        ));
    }
    Ok((scale, DecimalLiteral(trimmed.to_owned())))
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

/// Converts a closed authoring [`ValueSchema`] to its refined [`CoreType`].
#[must_use]
pub(crate) fn value_schema_to_core_type(schema: &ValueSchema) -> CoreType {
    read_type(schema, None, DEFAULT_NUMBER_DECIMAL_SCALE)
}

fn read_type(schema: &ValueSchema, limits: Option<ReadLimits>, number_scale: u8) -> CoreType {
    match schema {
        ValueSchema::Boolean { .. } => CoreType::Bool,
        ValueSchema::Integer { .. } => CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        }),
        ValueSchema::Number {
            norn_type: Some(dec),
            ..
        } => {
            let scale = u8::try_from(dec.scale).unwrap_or(MAX_DECIMAL_SCALE);
            let mut amount = widest_decimal(scale);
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
        ValueSchema::Number {
            norn_type: None, ..
        } => CoreType::Decimal(Box::new(widest_decimal(number_scale))),
        ValueSchema::String {
            temporal: Some(TemporalSchema::Timestamp),
            ..
        } => CoreType::Instant,
        ValueSchema::String {
            temporal: Some(TemporalSchema::Date),
            ..
        } => CoreType::Date,
        ValueSchema::String {
            enum_values: Some(values),
            ..
        } => CoreType::Enum {
            values: values.iter().cloned().collect(),
        },
        ValueSchema::String {
            enum_values: None, ..
        } => CoreType::Text {
            max_bytes: limits.map_or_else(default_text_max_bytes, |l| l.max_bytes),
        },
        ValueSchema::Null { .. } => untyped_none(),
        ValueSchema::Nullable(inner) => {
            let core = read_type(inner, limits, number_scale);
            if matches!(core, CoreType::Option { .. }) {
                core
            } else {
                CoreType::Option {
                    inner: Box::new(core),
                }
            }
        }
        ValueSchema::Array { items, .. } => CoreType::List {
            elem: Box::new(read_type(items, limits, number_scale)),
            max_len: limits.map_or_else(default_collection_max_items, |l| l.max_items),
        },
        ValueSchema::Object(obj) => {
            let mut members = BTreeMap::new();
            for (key, prop) in &obj.properties {
                let mut ty = read_type(prop, limits, number_scale);
                if !obj.required.iter().any(|r| r == key) && !matches!(ty, CoreType::Option { .. })
                {
                    ty = CoreType::Option {
                        inner: Box::new(ty),
                    };
                }
                members.insert(key.clone(), ty);
            }
            CoreType::Record { members }
        }
        ValueSchema::JsonValue { .. } => CoreType::JsonExt,
    }
}

/// Builds the exact 2-let trusted stamp [`CoreProgram`] for an authenticated
/// principal (`actor.subjectId`) or host commit clock (`clock.nowIso` /
/// `clock.nowMillis`):
/// - `id: 0`: `Op::Read { path: ReadPath { alias: "self", hops: [], property: root } }`
///   with `ty: Record { members: { field: field_ty } }`
/// - `id: 1`: `Op::Field { record: 0, field }` with `ty: field_ty`
/// - `result: 1`, `params: []`, `tables: []`.
#[must_use]
pub(crate) fn action_stamp_core_program(
    root: &str,
    field: &str,
    field_ty: CoreType,
) -> CoreProgram {
    let mut members = BTreeMap::new();
    members.insert(field.to_owned(), field_ty.clone());
    CoreProgram {
        params: IdxVec::new(),
        tables: IdxVec::new(),
        body: Block {
            lets: vec![
                Let {
                    id: ValueId::from_raw(0),
                    ty: CoreType::Record { members },
                    op: Op::Read {
                        path: ReadPath {
                            alias: "self".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId(root.to_owned()),
                        },
                    },
                },
                Let {
                    id: ValueId::from_raw(1),
                    ty: field_ty,
                    op: Op::Field {
                        record: ValueId::from_raw(0),
                        field: field.to_owned(),
                    },
                },
            ],
            result: ValueId::from_raw(1),
        },
    }
}

/// Serializes a typed [`CoreProgram`] to its canonical JSON wire value.
///
/// # Errors
///
/// Returns [`CompileError`] if serialization fails.
pub(crate) fn core_program_to_json(
    program: &CoreProgram,
    node: P<Node>,
) -> Result<Value, CompileError> {
    serde_json::to_value(program).map_err(|error| {
        CompileError::new(
            "NORN-FLOW-LITERAL",
            format!("failed to serialize CoreProgram: {error}"),
            node,
        )
    })
}

/// Explicit scaled decimal arithmetic profile for ordered-fold steps and
/// scaled decision helpers (`Op::ScaledBinary`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScaledProfile {
    /// Fixed decimal fraction digits (`0..=18`).
    pub(crate) scale: u8,
    /// Rounding mode applied on quantization.
    pub(crate) rounding: Rounding,
}

/// Typed `CoreProgram` lowerer over a closed authoring [`Scope`].
pub(super) struct CoreLowerer {
    /// Branches may narrow a value, but its storage read must retain the declared option type.
    optional_reads: BTreeMap<ReadPath, CoreType>,
    pub(super) lets: Vec<Let>,
    pub(super) next: u32,
    pub(super) params: Vec<Param>,
    pub(super) binders: Vec<(BinderId, ValueId, CoreType)>,
    pub(super) unary_param: Option<(String, ParamId, CoreType)>,
    pub(super) scaled: Option<ScaledProfile>,
}

impl CoreLowerer {
    pub(super) fn new() -> Self {
        Self::new_with_scaled(None)
    }

    pub(super) fn new_with_scaled(scaled: Option<ScaledProfile>) -> Self {
        Self {
            optional_reads: BTreeMap::new(),
            lets: Vec::new(),
            next: 0,
            params: Vec::new(),
            binders: Vec::new(),
            unary_param: None,
            scaled,
        }
    }

    pub(super) fn fresh(&mut self) -> Result<ValueId, ExprError> {
        let id = ValueId::from_raw(self.next);
        self.next = self.next.checked_add(1).ok_or_else(|| {
            ExprError::new("NORN-FLOW-UNBOUNDED", "CoreProgram value id overflow")
        })?;
        Ok(id)
    }

    pub(super) fn bind(&mut self, ty: CoreType, op: Op) -> Result<Lowered, ExprError> {
        if let Op::Read { path } = &op {
            if matches!(ty, CoreType::Option { .. }) {
                self.optional_reads.insert(path.clone(), ty.clone());
            } else if let Some(declared @ CoreType::Option { inner }) =
                self.optional_reads.get(path)
                && inner.as_ref() == &ty
            {
                let (value, _) = self.bind(declared.clone(), op)?;
                return self.bind(ty, Op::Unwrap { value });
            }
        }
        let id = self.fresh()?;
        self.lets.push(Let {
            id,
            ty: ty.clone(),
            op,
        });
        Ok((id, ty))
    }

    pub(super) fn lower_block(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<(Block, CoreType), ExprError> {
        let outer = std::mem::take(&mut self.lets);
        let lowered = self.lower(expr, scope, depth);
        let inner_lets = std::mem::replace(&mut self.lets, outer);
        let (result, ty) = lowered?;
        Ok((
            Block {
                lets: inner_lets,
                result,
            },
            ty,
        ))
    }

    pub(super) fn lower(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        if depth > MAX_LOWER_DEPTH {
            return Err(ExprError::new(
                "NORN-FLOW-UNBOUNDED",
                "expression nests deeper than the compiler bound",
            ));
        }
        let next = depth.saturating_add(1);
        match expr {
            Expr::Literal(val) => self.lower_literal(val),
            Expr::Input { name, path } => self.lower_input(name, path, scope, next),
            Expr::Bound { binder, path } => self.lower_bound(*binder, path),
            Expr::Not(inner) => {
                let (arg, ty) = self.lower(inner, scope, next)?;
                super::zen_parser::expect_bool(&ty)?;
                self.bind(
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::Not,
                        arg,
                    },
                )
            }
            Expr::Logical { op, left, right } => self.lower_logical(*op, left, right, scope, next),
            Expr::Compare { op, left, right } => self.lower_compare(*op, left, right, scope, next),
            Expr::Binary { op, left, right } => self.lower_binary(*op, left, right, scope, next),
            Expr::Conditional { condition, yes, no } => {
                self.lower_conditional(condition, yes, no, scope, next)
            }
            Expr::Coalesce { value, fallback } => self.lower_coalesce(value, fallback, scope, next),
            Expr::Record(entries) => self.lower_record(entries, scope, next),
            Expr::List(items) => self.lower_list(items, scope, next),
            Expr::Closure {
                func,
                list,
                binder,
                body,
            } => self.lower_closure(*func, list, *binder, body, scope, next),
            Expr::Call { func, args } => self.lower_call(*func, args, scope, next),
        }
    }

    fn lower_literal(&mut self, val: &Value) -> Result<Lowered, ExprError> {
        match val {
            Value::Bool(flag) => self.bind(
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(*flag),
                },
            ),
            Value::Number(num) => {
                if let Some(n) = num.as_i64() {
                    self.bind(
                        CoreType::Int(IntRange { lo: n, hi: n }),
                        Op::Const {
                            value: Literal::Int(n),
                        },
                    )
                } else {
                    let text = num.to_string();
                    let (scale, dec_lit) = parse_decimal_literal(&text)?;
                    self.bind(
                        CoreType::Decimal(Box::new(DecimalTy {
                            scale,
                            lo: dec_lit.clone(),
                            hi: dec_lit.clone(),
                            rounding: None,
                        })),
                        Op::Const {
                            value: Literal::Decimal(dec_lit),
                        },
                    )
                }
            }
            Value::String(text) => {
                let max_bytes = u32::try_from(text.len()).map_err(|_err| {
                    ExprError::new("NORN-FLOW-UNBOUNDED", "string literal exceeds byte bound")
                })?;
                self.bind(
                    CoreType::Text { max_bytes },
                    Op::Const {
                        value: Literal::Text(text.clone()),
                    },
                )
            }
            Value::Null => self.bind(
                untyped_none(),
                Op::Const {
                    value: Literal::None,
                },
            ),
            Value::Array(_) | Value::Object(_) => Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "composite JSON literals are not CoreProgram constants",
            )),
        }
    }

    fn lower_input(
        &mut self,
        name: &str,
        path: &[String],
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        if let Some((param_name, param_id, param_ty)) = self.unary_param.clone()
            && name == param_name
        {
            let (mut id, mut ty) = self.bind(param_ty, Op::Param { param: param_id })?;
            for segment in path {
                let CoreType::Record { members } = &ty else {
                    return Err(ExprError::new(
                        "NORN-FLOW-TYPE",
                        format!("cannot read field {segment:?} on non-record unary subject"),
                    ));
                };
                let field_ty = members.get(segment).cloned().ok_or_else(|| {
                    ExprError::new(
                        "NORN-FLOW-SLICE",
                        format!("unary subject has no field {segment:?}"),
                    )
                })?;
                (id, ty) = self.bind(
                    field_ty,
                    Op::Field {
                        record: id,
                        field: segment.clone(),
                    },
                )?;
            }
            return Ok((id, ty));
        }

        let (resolved, schema) = resolve_binding(scope.get(name), name, path)?;
        match resolved {
            ResolvedBinding::Inline {
                expr: inline_expr,
                scope: inline_scope,
            } => self.lower(&inline_expr, &inline_scope, depth),
            ResolvedBinding::Path { segments } => {
                let limits = match scope.get(name) {
                    Some(Binding::Zen { limits, .. }) => *limits,
                    Some(Binding::Inline { .. }) | None => None,
                };
                self.lower_read_segments(&segments, &schema, limits)
            }
        }
    }

    pub(super) fn lower_read_segments(
        &mut self,
        segments: &[String],
        schema: &ValueSchema,
        limits: Option<ReadLimits>,
    ) -> Result<Lowered, ExprError> {
        let number_scale = self
            .scaled
            .map_or(DEFAULT_NUMBER_DECIMAL_SCALE, |profile| profile.scale);
        let ty = read_type(schema, limits, number_scale);
        if let [root, field] = segments
            && (root == "actor" || root == "clock")
        {
            let mut members = BTreeMap::new();
            members.insert(field.clone(), ty.clone());
            let (rec_id, _) = self.bind(
                CoreType::Record { members },
                Op::Read {
                    path: ReadPath {
                        alias: "self".to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(root.clone()),
                    },
                },
            )?;
            return self.bind(
                ty,
                Op::Field {
                    record: rec_id,
                    field: field.clone(),
                },
            );
        }
        if let [root, setting_key] = segments
            && root == "settings"
        {
            return self.bind(
                ty,
                Op::ReadSetting {
                    key: setting_key.clone(),
                    as_of: None,
                },
            );
        }
        match segments {
            [] => {
                let ValueSchema::Object(obj) = schema else {
                    return Err(ExprError::new(
                        "NORN-FLOW-EXPRESSION",
                        "root expression without a property path must be a closed record",
                    ));
                };
                let mut fields = BTreeMap::new();
                let mut members = BTreeMap::new();
                for (prop, prop_schema) in &obj.properties {
                    let prop_ty = read_type(prop_schema, limits, number_scale);
                    let (id, bound_ty) = self.bind(
                        prop_ty,
                        Op::Read {
                            path: ReadPath {
                                alias: "input".to_owned(),
                                hops: Vec::new(),
                                property: PropertyId(prop.clone()),
                            },
                        },
                    )?;
                    fields.insert(prop.clone(), id);
                    members.insert(prop.clone(), bound_ty);
                }
                self.bind(CoreType::Record { members }, Op::Record { fields })
            }
            [single] => self.bind(
                ty,
                Op::Read {
                    path: ReadPath {
                        alias: "input".to_owned(),
                        hops: Vec::new(),
                        property: PropertyId(single.clone()),
                    },
                },
            ),
            [alias, rest @ ..] => {
                let (property, hops_slice) = rest
                    .split_last()
                    .ok_or_else(|| ExprError::new("NORN-FLOW-EXPRESSION", "empty read path"))?;
                let hops = hops_slice.iter().cloned().map(LinkId).collect();
                self.bind(
                    ty,
                    Op::Read {
                        path: ReadPath {
                            alias: alias.clone(),
                            hops,
                            property: PropertyId(property.clone()),
                        },
                    },
                )
            }
        }
    }

    fn lower_bound(&mut self, binder: BinderId, path: &[String]) -> Result<Lowered, ExprError> {
        let (_, mut id, mut ty) = self
            .binders
            .iter()
            .rev()
            .find(|(b, _, _)| *b == binder)
            .cloned()
            .ok_or_else(|| ExprError::new("NORN-FLOW-EXPRESSION", "unbound closure variable"))?;
        for segment in path {
            let CoreType::Record { members } = &ty else {
                return Err(ExprError::new(
                    "NORN-FLOW-TYPE",
                    format!("cannot read field {segment:?} on non-record closure element"),
                ));
            };
            let field_ty = members.get(segment).cloned().ok_or_else(|| {
                ExprError::new(
                    "NORN-FLOW-SLICE",
                    format!("closure record has no field {segment:?}"),
                )
            })?;
            (id, ty) = self.bind(
                field_ty,
                Op::Field {
                    record: id,
                    field: segment.clone(),
                },
            )?;
        }
        Ok((id, ty))
    }

    pub(super) fn finish(self, result: ValueId) -> CoreProgram {
        let mut params = IdxVec::new();
        for p in self.params {
            params.push(p).ok();
        }
        CoreProgram {
            params,
            tables: IdxVec::new(),
            body: Block {
                lets: self.lets,
                result,
            },
        }
    }
}

/// Lowers a type-checked [`Expr`] in `scope` to a parameter-free [`CoreProgram`].
///
/// # Errors
///
/// Returns [`ExprError`] if the expression cannot be lowered to typed Core.
pub(crate) fn lower_expr_to_core(expr: &Expr, scope: &Scope) -> Result<CoreProgram, ExprError> {
    lower_expr_to_core_scaled(expr, scope, None)
}

/// Lowers a type-checked [`Expr`] in `scope` under an optional [`ScaledProfile`].
///
/// # Errors
///
/// Returns [`ExprError`] if the expression cannot be lowered to typed Core.
pub(crate) fn lower_expr_to_core_scaled(
    expr: &Expr,
    scope: &Scope,
    scaled: Option<ScaledProfile>,
) -> Result<CoreProgram, ExprError> {
    let mut lowerer = CoreLowerer::new_with_scaled(scaled);
    let (result, _) = lowerer.lower(expr, scope, 0)?;
    Ok(lowerer.finish(result))
}

/// Lowers a type-checked [`Expr`] in `scope` to canonical JSON [`CoreProgram`].
///
/// # Errors
///
/// Returns [`CompileError`] if lowering or serialization fails.
pub(crate) fn lower_expr_to_core_json(
    expr: &Expr,
    scope: &Scope,
    at: P<Node>,
) -> Result<Value, CompileError> {
    lower_expr_to_core_scaled_json(expr, scope, None, at)
}

/// Lowers a type-checked [`Expr`] under an optional [`ScaledProfile`] to canonical JSON.
///
/// # Errors
///
/// Returns [`CompileError`] if lowering or serialization fails.
pub(crate) fn lower_expr_to_core_scaled_json(
    expr: &Expr,
    scope: &Scope,
    scaled: Option<ScaledProfile>,
    at: P<Node>,
) -> Result<Value, CompileError> {
    let program = lower_expr_to_core_scaled(expr, scope, scaled)
        .map_err(|err| CompileError::new(err.code, err.message, at))?;
    core_program_to_json(&program, at)
}

/// Lowers a boolean [`Expr`] in `scope` to canonical JSON [`CoreProgram`].
///
/// # Errors
///
/// Returns [`CompileError`] if the expression is not boolean or lowering fails.
pub(crate) fn lower_expr_to_core_bool_json(
    expr: &Expr,
    scope: &Scope,
    at: P<Node>,
) -> Result<Value, CompileError> {
    lower_expr_to_core_bool_scaled_json(expr, scope, None, at)
}

/// Lowers a boolean [`Expr`] under an optional [`ScaledProfile`] to canonical JSON.
///
/// # Errors
///
/// Returns [`CompileError`] if the expression is not boolean or lowering fails.
pub(crate) fn lower_expr_to_core_bool_scaled_json(
    expr: &Expr,
    scope: &Scope,
    scaled: Option<ScaledProfile>,
    at: P<Node>,
) -> Result<Value, CompileError> {
    let mut lowerer = CoreLowerer::new_with_scaled(scaled);
    let (result, ty) = lowerer
        .lower(expr, scope, 0)
        .map_err(|err| CompileError::new(err.code, err.message, at))?;
    if ty != CoreType::Bool {
        return Err(CompileError::new(
            "NORN-FLOW-EXPRESSION",
            "expected a boolean CoreProgram",
            at,
        ));
    }
    let program = lowerer.finish(result);
    core_program_to_json(&program, at)
}

/// Lowers an ordered chain of `(Option<condition>, value)` rows under an optional
/// [`ScaledProfile`].
///
/// # Errors
///
/// Returns [`CompileError`] if any row fails lowering or branch types disagree.
pub(crate) fn lower_core_if_chain_scaled_json(
    rows: &[(Option<Expr>, Expr)],
    scope: &Scope,
    scaled: Option<ScaledProfile>,
    at: P<Node>,
) -> Result<Value, CompileError> {
    let Some((_, last_val)) = rows.last() else {
        return Err(CompileError::new(
            "NORN-FLOW-EXPRESSION",
            "exact decision callback produced no rows",
            at,
        ));
    };
    let mut combined = last_val.clone();
    for (cond, val) in rows.iter().rev().skip(1) {
        combined = match cond {
            Some(c) => Expr::conditional(c.clone(), val.clone(), combined),
            None => val.clone(),
        };
    }
    lower_expr_to_core_scaled_json(&combined, scope, scaled, at)
}

/// Lowers a unary JDM input cell expression where `"$"` is `Op::Param(0)`.
///
/// # Errors
///
/// Returns [`ExprError`] if the expression fails boolean typing or lowering.
#[allow(dead_code, reason = "Used by unary JDM table cell lowering")]
pub(crate) fn lower_unary_cell_core(
    expr: &Expr,
    param_ty: CoreType,
    scope: &Scope,
) -> Result<CoreProgram, ExprError> {
    let mut lowerer = CoreLowerer::new();
    let param_id = ParamId::from_raw(0);
    lowerer.params.push(Param {
        name: "$".to_owned(),
        ty: param_ty.clone(),
    });
    lowerer.unary_param = Some(("$".to_owned(), param_id, param_ty));
    let (result, ty) = lowerer.lower(expr, scope, 0)?;
    if ty != CoreType::Bool {
        return Err(ExprError::new(
            "NORN-FLOW-EXPRESSION",
            "a unary input cell must lower to a boolean CoreProgram",
        ));
    }
    Ok(lowerer.finish(result))
}

mod compile;
pub(crate) use self::compile::{assert_expression_budget, narrow_subject_schema, parsed_temporal};

/// Applies flow narrowing when lowering a conditional or lazy logical branch.
pub(super) fn branch_scope(condition: &Expr, holds: bool, scope: &Scope) -> Option<Scope> {
    narrowed_scope(condition, holds, scope)
}
