//! Temporal literal lowering, DST policy validation, and integer `floor`
//! division lowering split out of [`super::calls`].

use norn_ir::v2::core::{Literal, Op};
use norn_ir::v2::idx::ValueId;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, Rounding};
use serde_json::Value;

use super::super::expr::{BinaryOp, Expr, ExprError, Scope};
use super::super::expr_render::{CoreLowerer, Lowered, widest_decimal};
use super::is_numeric_core_ty;

impl CoreLowerer {
    pub(super) fn lower_round(
        &mut self,
        value: &Expr,
        scale_expr: &Expr,
        mode_expr: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let Expr::Literal(Value::Number(n)) = scale_expr else {
            return Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "round scale must be a literal integer",
            ));
        };
        let scale = n
            .as_u64()
            .and_then(|v| u8::try_from(v).ok())
            .filter(|s| *s <= 18)
            .ok_or_else(|| {
                ExprError::new(
                    "NORN-FLOW-EXPRESSION",
                    "round scale must be an integer 0..=18",
                )
            })?;
        let Expr::Literal(Value::String(s)) = mode_expr else {
            return Err(ExprError::new(
                "NORN-FLOW-EXPRESSION",
                "round mode must be a string literal",
            ));
        };
        let rounding = match s.as_str() {
            "refuse" => Rounding::Refuse,
            "toward_zero" => Rounding::TowardZero,
            "half_even" => Rounding::HalfEven,
            "half_away_from_zero" => Rounding::HalfAwayFromZero,
            "floor" => Rounding::Floor,
            _ => {
                return Err(ExprError::new(
                    "NORN-FLOW-EXPRESSION",
                    format!("unknown rounding mode {s:?}"),
                ));
            }
        };
        let (num_id, den_id, out_ty) = if let Expr::Binary {
            op: BinaryOp::Div,
            left,
            right,
        } = value
        {
            let (lhs_id, lhs_ty) = self.lower(left, scope, depth)?;
            let (rhs_id, _) = self.lower(right, scope, depth)?;
            let out_ty = rounded_type(&lhs_ty, scale, rounding);
            (lhs_id, rhs_id, out_ty)
        } else {
            let (val_id, val_ty) = self.lower(value, scope, depth)?;
            let one = DecimalLiteral("1".to_owned());
            let (den_id, _) = self.bind(
                CoreType::Decimal(Box::new(DecimalTy {
                    scale: 0,
                    lo: one.clone(),
                    hi: one.clone(),
                    rounding: None,
                })),
                Op::Const {
                    value: Literal::Decimal(one),
                },
            )?;
            let out_ty = rounded_type(&val_ty, scale, rounding);
            (val_id, den_id, out_ty)
        };
        self.bind(
            out_ty,
            Op::Div {
                num: num_id,
                den: den_id,
                rounding,
                scale,
            },
        )
    }

    pub(super) fn lower_dst_policy(
        &mut self,
        expr: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<ValueId, ExprError> {
        if let Expr::Literal(Value::String(policy)) = expr {
            if !is_valid_dst_policy(policy) {
                return Err(ExprError::new(
                    "NORN-FLOW-LITERAL",
                    format!(
                        "resolveLocalTimestamp DST policy must be \"reject\", \"earlier\", or \"later\", not {policy:?}"
                    ),
                ));
            }
            let (id, _) = self.lower_text(expr, scope, depth, "resolveLocalTimestamp")?;
            return Ok(id);
        }
        let (id, ty) = self.lower(expr, scope, depth)?;
        match ty {
            CoreType::Enum { values }
                if !values.is_empty() && values.iter().all(|value| is_valid_dst_policy(value)) =>
            {
                Ok(id)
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

    pub(super) fn lower_floor(
        &mut self,
        value: &Expr,
        scope: &Scope,
        depth: usize,
    ) -> Result<Lowered, ExprError> {
        let int_ty = CoreType::Int(IntRange {
            lo: i64::MIN,
            hi: i64::MAX,
        });
        let (num_id, den_id) = if let Expr::Binary {
            op: BinaryOp::Div,
            left,
            right,
        } = value
        {
            let (lhs_id, lhs_ty) = self.lower(left, scope, depth)?;
            let (rhs_id, rhs_ty) = self.lower(right, scope, depth)?;
            if !is_numeric_core_ty(&lhs_ty) || !is_numeric_core_ty(&rhs_ty) {
                return Err(ExprError::new(
                    "NORN-FLOW-TYPE",
                    "floor division requires numeric operands",
                ));
            }
            (lhs_id, rhs_id)
        } else {
            let (val_id, val_ty) = self.lower(value, scope, depth)?;
            if matches!(val_ty, CoreType::Int(_)) {
                return Ok((val_id, val_ty));
            }
            if !matches!(val_ty, CoreType::Decimal(_)) {
                return Err(ExprError::new(
                    "NORN-FLOW-TYPE",
                    "floor requires a scalar numeric operand",
                ));
            }
            let one = DecimalLiteral("1".to_owned());
            let (den_id, _) = self.bind(
                CoreType::Decimal(Box::new(DecimalTy {
                    scale: 0,
                    lo: one.clone(),
                    hi: one.clone(),
                    rounding: None,
                })),
                Op::Const {
                    value: Literal::Decimal(one),
                },
            )?;
            (val_id, den_id)
        };
        self.bind(
            int_ty,
            Op::Div {
                num: num_id,
                den: den_id,
                rounding: Rounding::Floor,
                scale: 0,
            },
        )
    }

    pub(super) fn lower_instant_literal(&mut self, text: &str) -> Result<Lowered, ExprError> {
        let local = validate_utc_rfc3339_literal(text)?;
        let local_bytes = u32::try_from(local.len()).map_err(|_err| {
            ExprError::new("NORN-FLOW-LITERAL", "timestamp literal exceeds byte bound")
        })?;
        let (local_id, _) = self.bind(
            CoreType::Text {
                max_bytes: local_bytes,
            },
            Op::Const {
                value: Literal::Text(local.to_owned()),
            },
        )?;
        let (zone_id, _) = self.bind(
            CoreType::Text { max_bytes: 3 },
            Op::Const {
                value: Literal::Text("UTC".to_owned()),
            },
        )?;
        let (policy_id, _) = self.bind(
            CoreType::Text { max_bytes: 6 },
            Op::Const {
                value: Literal::Text("reject".to_owned()),
            },
        )?;
        self.bind(
            CoreType::Instant,
            Op::ResolveLocalTimestamp {
                local: local_id,
                zone: zone_id,
                policy: policy_id,
            },
        )
    }
}

fn rounded_type(src: &CoreType, scale: u8, rounding: Rounding) -> CoreType {
    let mut dec = widest_decimal(scale);
    dec.rounding = Some(rounding);
    if let CoreType::Quantity(qty) = src {
        CoreType::Quantity(Box::new(QuantityTy {
            amount: dec,
            unit: qty.unit.clone(),
        }))
    } else {
        CoreType::Decimal(Box::new(dec))
    }
}

fn is_valid_dst_policy(policy: &str) -> bool {
    matches!(policy, "reject" | "earlier" | "later")
}

fn parse_ascii_u32(bytes: &[u8], range: std::ops::Range<usize>) -> Option<u32> {
    let slice = bytes.get(range)?;
    if slice.is_empty() || !slice.iter().all(u8::is_ascii_digit) {
        return None;
    }
    slice.iter().try_fold(0_u32, |acc, byte| {
        acc.checked_mul(10)?
            .checked_add(u32::from(byte.checked_sub(b'0')?))
    })
}

fn validate_utc_rfc3339_literal(text: &str) -> Result<&str, ExprError> {
    let invalid = || {
        ExprError::new(
            "NORN-FLOW-LITERAL",
            format!(
                "timestamp literal {text:?} must be canonical UTC RFC 3339 (YYYY-MM-DDTHH:MM:SS[.f]Z)"
            ),
        )
    };
    let local = text.strip_suffix('Z').ok_or_else(invalid)?;
    let bytes = local.as_bytes();
    if !(19..=29).contains(&bytes.len())
        || !local.is_ascii()
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return Err(invalid());
    }
    let year = parse_ascii_u32(bytes, 0..4).ok_or_else(invalid)?;
    let month = parse_ascii_u32(bytes, 5..7).ok_or_else(invalid)?;
    let day = parse_ascii_u32(bytes, 8..10).ok_or_else(invalid)?;
    let hour = parse_ascii_u32(bytes, 11..13).ok_or_else(invalid)?;
    let minute = parse_ascii_u32(bytes, 14..16).ok_or_else(invalid)?;
    let second = parse_ascii_u32(bytes, 17..19).ok_or_else(invalid)?;
    if !(1..=9999).contains(&year)
        || norn_ir::calendar::days_from_civil(i64::from(year), month, day).is_none()
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(invalid());
    }
    if bytes.len() > 19 {
        if bytes.get(19) != Some(&b'.') {
            return Err(invalid());
        }
        let frac = bytes.get(20..).ok_or_else(invalid)?;
        if !(1..=9).contains(&frac.len()) || !frac.iter().all(u8::is_ascii_digit) {
            return Err(invalid());
        }
    }
    Ok(local)
}
