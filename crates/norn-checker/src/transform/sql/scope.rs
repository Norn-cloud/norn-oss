//! Source columns of a SELECT's flat row: which column a name reads, and
//! typed [`CoreProgram`] lowering of row expressions over `input.<column>`.

use norn_ir::PropertyId;
use norn_ir::v2::core::{BinOp, Block, CoreProgram, Let, Literal, Op, ReadPath, UnOp};
use norn_ir::v2::idx::{Idx, IdxVec, ValueId};
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange};
use serde_json::Value;

use super::{Ex, Refusal, Scope, refusal};

pub(super) fn property_core_type(property: &crate::entity_instance::EffectiveProperty) -> CoreType {
    use crate::entity_instance::EffectiveKind;
    use norn_ir::PropertyType;
    let base = match &property.kind {
        EffectiveKind::Base(ty) => match ty {
            PropertyType::Boolean {} => CoreType::Bool,
            PropertyType::Integer { .. } => CoreType::Int(IntRange {
                lo: i64::MIN,
                hi: i64::MAX,
            }),
            PropertyType::Decimal { scale, .. } => CoreType::Decimal(Box::new(DecimalTy {
                scale: u8::try_from(scale.0).unwrap_or(2),
                lo: norn_ir::DecimalLiteral("-999999999999999999".to_owned()),
                hi: norn_ir::DecimalLiteral("999999999999999999".to_owned()),
                rounding: None,
            })),
            PropertyType::DecimalBinding { .. } => CoreType::Decimal(Box::new(DecimalTy {
                scale: 2,
                lo: norn_ir::DecimalLiteral("-999999999999999999".to_owned()),
                hi: norn_ir::DecimalLiteral("999999999999999999".to_owned()),
                rounding: None,
            })),
            PropertyType::Text { .. } => CoreType::Text { max_bytes: 4096 },
            PropertyType::Enum { values } => CoreType::Enum {
                values: values.iter().map(|v| v.value.clone()).collect(),
            },
            PropertyType::Date {} => CoreType::Date,
            PropertyType::Timestamp { .. } => CoreType::Instant,
            PropertyType::Duration {} => CoreType::Duration,
            PropertyType::Record { .. }
            | PropertyType::JsonExt { .. }
            | PropertyType::Ref { .. } => CoreType::JsonExt,
        },
        EffectiveKind::Registry(_) | EffectiveKind::Unresolved => CoreType::JsonExt,
    };
    if property.nullable {
        CoreType::Option {
            inner: Box::new(base),
        }
    } else {
        base
    }
}

/// A SQL number's canonical decimal literal text without leading zeros (`007.50` -> `7.50`).
fn zen_number(number: &str) -> String {
    let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
    let whole = whole.trim_start_matches('0');
    let whole = if whole.is_empty() { "0" } else { whole };
    if fraction.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{fraction}")
    }
}

const DEFAULT_TEXT_BYTES: u32 = 4096;

struct Builder<'s> {
    scope: &'s Scope,
    lets: Vec<Let>,
    next_id: u32,
}

impl<'s> Builder<'s> {
    fn new(scope: &'s Scope) -> Self {
        Self {
            scope,
            lets: Vec::new(),
            next_id: 0,
        }
    }

    fn alloc(&mut self) -> ValueId {
        let id = ValueId::from_raw(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        id
    }

    fn push(&mut self, ty: CoreType, op: Op) -> (ValueId, CoreType) {
        let id = self.alloc();
        self.lets.push(Let {
            id,
            ty: ty.clone(),
            op,
        });
        (id, ty)
    }

    fn lower(&mut self, ex: &Ex, at: usize) -> Result<(ValueId, CoreType), Refusal> {
        match ex {
            Ex::Column(alias, column) => {
                let name = self.scope.column(alias.as_deref(), column, at)?;
                let ty = self.scope.column_type(&name);
                Ok(self.push(
                    ty,
                    Op::Read {
                        path: ReadPath {
                            alias: "input".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId(name),
                        },
                    },
                ))
            }
            Ex::Number(number) => {
                let normalized = zen_number(number);
                if let Some((_, frac)) = normalized.split_once('.') {
                    let scale = u8::try_from(frac.len()).map_err(|error| {
                        refusal(
                            &format!("decimal literal scale exceeds supported precision: {error}"),
                            at,
                        )
                    })?;
                    let lit = norn_ir::DecimalLiteral(normalized.clone());
                    let ty = CoreType::Decimal(Box::new(DecimalTy {
                        scale,
                        lo: lit.clone(),
                        hi: lit.clone(),
                        rounding: None,
                    }));
                    Ok(self.push(
                        ty,
                        Op::Const {
                            value: Literal::Decimal(lit),
                        },
                    ))
                } else {
                    let parsed = normalized.parse::<i64>().map_err(|error| {
                        refusal(&format!("integer literal out of i64 range: {error}"), at)
                    })?;
                    let ty = CoreType::Int(IntRange {
                        lo: parsed,
                        hi: parsed,
                    });
                    Ok(self.push(
                        ty,
                        Op::Const {
                            value: Literal::Int(parsed),
                        },
                    ))
                }
            }
            Ex::Text(text) => {
                let max_bytes = u32::try_from(text.len())
                    .unwrap_or(DEFAULT_TEXT_BYTES)
                    .max(1);
                Ok(self.push(
                    CoreType::Text { max_bytes },
                    Op::Const {
                        value: Literal::Text(text.clone()),
                    },
                ))
            }
            Ex::Bool(flag) => Ok(self.push(
                CoreType::Bool,
                Op::Const {
                    value: Literal::Bool(*flag),
                },
            )),
            Ex::Null => Ok(self.push(
                CoreType::Option {
                    inner: Box::new(CoreType::Text {
                        max_bytes: DEFAULT_TEXT_BYTES,
                    }),
                },
                Op::Const {
                    value: Literal::None,
                },
            )),
            Ex::Not(inner) => {
                let (arg, _) = self.lower(inner, at)?;
                Ok(self.push(
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::Not,
                        arg,
                    },
                ))
            }
            Ex::Negate(inner) => {
                let (arg, ty) = self.lower(inner, at)?;
                let out_ty = widen_numeric_type(&ty);
                Ok(self.push(
                    out_ty,
                    Op::Un {
                        fun: UnOp::Neg,
                        arg,
                    },
                ))
            }
            Ex::Binary(op, left, right) => {
                let (lhs, lty) = self.lower(left, at)?;
                let (rhs, rty) = self.lower(right, at)?;
                let (fun, out_ty) = match *op {
                    "+" => (BinOp::Add, join_arith_type(&lty, &rty)),
                    "-" => (BinOp::Sub, join_arith_type(&lty, &rty)),
                    "*" => (BinOp::Mul, join_arith_type(&lty, &rty)),
                    "==" => (BinOp::Eq, CoreType::Bool),
                    "!=" => (BinOp::Ne, CoreType::Bool),
                    "<" => (BinOp::Lt, CoreType::Bool),
                    "<=" => (BinOp::Le, CoreType::Bool),
                    ">" => (BinOp::Gt, CoreType::Bool),
                    ">=" => (BinOp::Ge, CoreType::Bool),
                    "and" => (BinOp::And, CoreType::Bool),
                    "or" => (BinOp::Or, CoreType::Bool),
                    other => {
                        return Err(refusal(
                            format!("unsupported binary operator {other:?}"),
                            at,
                        ));
                    }
                };
                Ok(self.push(out_ty, Op::Bin { fun, lhs, rhs }))
            }
            Ex::IsNull(inner, negated) => {
                let (arg, _) = self.lower(inner, at)?;
                let (is_some, _) = self.push(
                    CoreType::Bool,
                    Op::Un {
                        fun: UnOp::IsSome,
                        arg,
                    },
                );
                if *negated {
                    Ok((is_some, CoreType::Bool))
                } else {
                    Ok(self.push(
                        CoreType::Bool,
                        Op::Un {
                            fun: UnOp::Not,
                            arg: is_some,
                        },
                    ))
                }
            }
            Ex::Case(condition, then_ex, otherwise_ex) => {
                let (cond, _) = self.lower(condition, at)?;
                let (then_block, then_ty) = self.lower_block(then_ex, at)?;
                let (else_block, else_ty) = self.lower_block(otherwise_ex, at)?;
                let ty = join_branch_type(&then_ty, &else_ty);
                Ok(self.push(
                    ty,
                    Op::If {
                        cond,
                        then: then_block,
                        otherwise: else_block,
                    },
                ))
            }
            Ex::Coalesce(args) => {
                if args.len() < 2 {
                    return Err(refusal("COALESCE takes two or more values", at));
                }
                self.lower_coalesce(args, at)
            }
            Ex::Call(call) => Err(refusal(
                format!("{} is not a row expression here", call.name.to_uppercase()),
                call.at,
            )),
        }
    }

    fn lower_block(&mut self, ex: &Ex, at: usize) -> Result<(Block, CoreType), Refusal> {
        let start = self.lets.len();
        let (result, ty) = self.lower(ex, at)?;
        let lets = self.lets.split_off(start);
        Ok((Block { lets, result }, ty))
    }

    fn lower_coalesce(&mut self, args: &[Ex], at: usize) -> Result<(ValueId, CoreType), Refusal> {
        let Some((first, rest)) = args.split_first() else {
            return Err(refusal("COALESCE takes two or more values", at));
        };
        if rest.is_empty() {
            return self.lower(first, at);
        }
        let (val_id, val_ty) = self.lower(first, at)?;
        let (cond_id, _) = self.push(
            CoreType::Bool,
            Op::Un {
                fun: UnOp::IsSome,
                arg: val_id,
            },
        );
        let unwrapped_ty = match val_ty {
            CoreType::Option { inner } => *inner,
            other => other,
        };
        let unwrap_id = self.alloc();
        let then_block = Block {
            lets: vec![Let {
                id: unwrap_id,
                ty: unwrapped_ty.clone(),
                op: Op::Unwrap { value: val_id },
            }],
            result: unwrap_id,
        };
        let start = self.lets.len();
        let (else_result, else_ty) = self.lower_coalesce(rest, at)?;
        let else_lets = self.lets.split_off(start);
        let otherwise_block = Block {
            lets: else_lets,
            result: else_result,
        };
        let out_ty = join_branch_type(&unwrapped_ty, &else_ty);
        Ok(self.push(
            out_ty,
            Op::If {
                cond: cond_id,
                then: then_block,
                otherwise: otherwise_block,
            },
        ))
    }
}

fn widen_numeric_type(ty: &CoreType) -> CoreType {
    match ty {
        CoreType::Int(_) => CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        }),
        CoreType::Decimal(dec) => CoreType::Decimal(Box::new(DecimalTy {
            scale: dec.scale,
            lo: norn_ir::DecimalLiteral("-999999999999999999".to_owned()),
            hi: norn_ir::DecimalLiteral("999999999999999999".to_owned()),
            rounding: dec.rounding,
        })),
        other => other.clone(),
    }
}

fn join_arith_type(left: &CoreType, right: &CoreType) -> CoreType {
    match (left, right) {
        (CoreType::Decimal(a), CoreType::Decimal(b)) => CoreType::Decimal(Box::new(DecimalTy {
            scale: a.scale.max(b.scale),
            lo: norn_ir::DecimalLiteral("-999999999999999999".to_owned()),
            hi: norn_ir::DecimalLiteral("999999999999999999".to_owned()),
            rounding: a.rounding.or(b.rounding),
        })),
        (CoreType::Decimal(a), _) | (_, CoreType::Decimal(a)) => {
            widen_numeric_type(&CoreType::Decimal(a.clone()))
        }
        (CoreType::Text { max_bytes: a }, CoreType::Text { max_bytes: b }) => CoreType::Text {
            max_bytes: a.saturating_add(*b).min(16_384),
        },
        _ => CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        }),
    }
}

fn join_branch_type(then_ty: &CoreType, else_ty: &CoreType) -> CoreType {
    match (then_ty, else_ty) {
        (CoreType::Option { inner }, other) | (other, CoreType::Option { inner }) => {
            if matches!(other, CoreType::Option { .. }) {
                then_ty.clone()
            } else {
                CoreType::Option {
                    inner: Box::new(join_branch_type(inner, other)),
                }
            }
        }
        (CoreType::Text { max_bytes: a }, CoreType::Text { max_bytes: b }) => CoreType::Text {
            max_bytes: (*a).max(*b),
        },
        (CoreType::Int(a), CoreType::Int(b)) => CoreType::Int(IntRange {
            lo: a.lo.min(b.lo),
            hi: a.hi.max(b.hi),
        }),
        _ => then_ty.clone(),
    }
}

impl Scope {
    /// The flat-row name of `alias.column`; unqualified, the base source's
    /// column, or in a joined row the one source's that has it.
    pub(super) fn column(
        &self,
        alias: Option<&str>,
        column: &str,
        at: usize,
    ) -> Result<String, Refusal> {
        let alias = match alias {
            Some(alias) => alias,
            None if self.aliases.len() > 1 => {
                let mut owners = self.columns.iter().filter(|(_, has)| has.contains(column));
                match (owners.next(), owners.next()) {
                    (Some((only, _)), None) => only.as_str(),
                    (Some(_), Some(_)) => {
                        return Err(refusal(
                            format!("{column:?} is a column of more than one source; qualify it"),
                            at,
                        ));
                    }
                    (None, _) => {
                        return Err(refusal(format!("no source has a column {column:?}"), at));
                    }
                }
            }
            None => &self.base,
        };
        let (_, prefix) = self
            .aliases
            .get(alias)
            .ok_or_else(|| refusal(format!("no source is named {alias:?}"), at))?;
        let name = format!("{prefix}{column}");
        let has = |source: &str, column: &str| {
            self.columns
                .get(source)
                .is_some_and(|columns| columns.contains(column))
        };
        let shared = self.aliases.iter().any(|(other, (_, other_prefix))| {
            other != alias
                && name
                    .strip_prefix(other_prefix.as_str())
                    .is_some_and(|rest| has(other, rest))
        });
        if self.aliases.len() > 1 && !has(alias, column) {
            return Err(refusal(format!("{alias} has no column {column:?}"), at));
        }
        if self.aliases.len() > 1 && shared {
            return Err(refusal(
                format!(
                    "{alias}.{column} and another source's column are both {name:?} in the joined row"
                ),
                at,
            ));
        }
        Ok(name)
    }

    pub(super) fn column_type(&self, flat_name: &str) -> CoreType {
        self.column_types
            .get(flat_name)
            .cloned()
            .unwrap_or(CoreType::Text {
                max_bytes: DEFAULT_TEXT_BYTES,
            })
    }

    /// Build a direct pass-through `input.<column>` [`CoreProgram`].
    pub(super) fn direct_column_program(&self, flat_name: &str) -> CoreProgram {
        CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: vec![Let {
                    id: ValueId::from_raw(0),
                    ty: self.column_type(flat_name),
                    op: Op::Read {
                        path: ReadPath {
                            alias: "input".to_owned(),
                            hops: Vec::new(),
                            property: PropertyId(flat_name.to_owned()),
                        },
                    },
                }],
                result: ValueId::from_raw(0),
            },
        }
    }

    /// Lower a SQL row expression over `input.<column>` into a typed [`CoreProgram`];
    /// aggregates and windows refuse.
    pub(super) fn core_program(&self, ex: &Ex, at: usize) -> Result<CoreProgram, Refusal> {
        let mut builder = Builder::new(self);
        let (result, _) = builder.lower(ex, at)?;
        Ok(CoreProgram {
            params: IdxVec::new(),
            tables: IdxVec::new(),
            body: Block {
                lets: builder.lets,
                result,
            },
        })
    }

    /// Lower `ex` to a serialized JSON [`CoreProgram`] and its canonical equality key.
    pub(super) fn core_json(&self, ex: &Ex, at: usize) -> Result<(Value, String), Refusal> {
        let program = self.core_program(ex, at)?;
        let value = serde_json::to_value(&program)
            .map_err(|error| refusal(format!("failed to serialize CoreProgram: {error}"), at))?;
        let key = norn_canonical::canonical_json_of(&program)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_else(|| value.to_string());
        Ok((value, key))
    }

    /// Direct pass-through JSON [`CoreProgram`] and canonical key for `flat_name`.
    pub(super) fn direct_column_json(&self, flat_name: &str) -> (Value, String) {
        let program = self.direct_column_program(flat_name);
        let value = serde_json::to_value(&program).unwrap_or(Value::Null);
        let key = norn_canonical::canonical_json_of(&program)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .unwrap_or_else(|| value.to_string());
        (value, key)
    }
}
