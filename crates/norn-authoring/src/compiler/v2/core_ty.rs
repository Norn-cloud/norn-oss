#![doc = " Result types of core operations. Arithmetic takes the widest refinement of"]
#![doc = " its kind (every integer canonical JSON carries, or a 96-bit decimal at the"]
#![doc = " result scale), so range, overflow and totality are decided by the core"]
#![doc = " checker, never assumed here."]

use std::collections::BTreeMap;

use norn_ir::v2::core::BinOp;
use norn_ir::v2::ty::{CoreType, DecimalTy, IntRange, QuantityTy};
use norn_ir::{DecimalLiteral, UnitRef};

use super::types::MAX_DECIMAL_SCALE;
use crate::compiler::canonical::{MAX_SAFE_INTEGER_I64, MIN_SAFE_INTEGER_I64};

const MAX_MANTISSA_DIGITS: &str = "79228162514264337593543950335";

#[doc = " Every integer canonical JSON carries: `-(2^53 - 1)..=2^53 - 1`."]
pub(super) const WIDE_INT: CoreType = CoreType::Int(IntRange {
    lo: MIN_SAFE_INTEGER_I64,
    hi: MAX_SAFE_INTEGER_I64,
});

#[doc = " The widest decimal at `scale` fraction digits."]
pub(super) fn widest(scale: u8) -> Option<DecimalTy> {
    let split = MAX_MANTISSA_DIGITS
        .len()
        .checked_sub(usize::from(scale))
        .filter(|_| scale <= MAX_DECIMAL_SCALE)?;
    let (whole, frac) = MAX_MANTISSA_DIGITS.split_at(split);
    let hi = if frac.is_empty() {
        whole.to_owned()
    } else {
        format!("{whole}.{frac}")
    };
    Some(DecimalTy {
        scale,
        lo: DecimalLiteral(format!("-{hi}")),
        hi: DecimalLiteral(hi),
        rounding: None,
    })
}

#[doc = " The scale and unit of a numeric type."]
pub(super) fn numeric(ty: &CoreType) -> Option<(u8, Option<&UnitRef>)> {
    match ty {
        CoreType::Int(_) => Some((0, None)),
        CoreType::Decimal(dec) => Some((dec.scale, None)),
        CoreType::Quantity(quantity) => Some((quantity.amount.scale, Some(&quantity.unit))),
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

#[doc = " The widest numeric type at `scale`, keeping `unit`."]
pub(super) fn wide(scale: u8, unit: Option<&UnitRef>) -> Option<CoreType> {
    let amount = widest(scale)?;
    Some(match unit {
        Some(unit) => CoreType::Quantity(Box::new(QuantityTy {
            amount,
            unit: unit.clone(),
        })),
        None => CoreType::Decimal(Box::new(amount)),
    })
}

#[doc = " The result type of an arithmetic [`BinOp`], or `None` for ill-typed operands."]
pub(super) fn arith(op: BinOp, lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    if matches!((lhs, rhs), (CoreType::Int(_), CoreType::Int(_))) {
        return Some(WIDE_INT);
    }
    let ((ls, lu), (rs, ru)) = (numeric(lhs)?, numeric(rhs)?);
    if op == BinOp::Mul {
        let unit = match (lu, ru) {
            (Some(_), Some(_)) => return None,
            (unit, None) | (None, unit) => unit,
        };
        return wide(ls.checked_add(rs)?, unit);
    }
    if lu == ru { wide(ls.max(rs), lu) } else { None }
}

#[doc = " Maps a v2 expression builder name (`E.<name>`) to its core [`BinOp`]."]
pub(super) fn bin_op(name: &str) -> Option<BinOp> {
    Some(match name {
        "add" => BinOp::Add,
        "sub" => BinOp::Sub,
        "mul" => BinOp::Mul,
        "tryMul" => BinOp::TryMul,
        "nearestQuotients" => BinOp::NearestQuotients,
        "min" => BinOp::Min,
        "max" => BinOp::Max,
        "eq" => BinOp::Eq,
        "ne" => BinOp::Ne,
        "lt" => BinOp::Lt,
        "le" => BinOp::Le,
        "gt" => BinOp::Gt,
        "ge" => BinOp::Ge,
        "and" => BinOp::And,
        "or" => BinOp::Or,
        _ => return None,
    })
}

#[doc = " The widest numeric type of the same kind and unit as `ty`."]
pub(super) fn widen(ty: &CoreType) -> Option<CoreType> {
    if matches!(ty, CoreType::Int(_)) {
        return Some(WIDE_INT);
    }
    let (scale, unit) = numeric(ty)?;
    wide(scale, unit)
}

#[doc = " The least type both branches of a conditional fit, or `None`."]
pub(super) fn join(lhs: &CoreType, rhs: &CoreType) -> Option<CoreType> {
    if lhs == rhs {
        return Some(lhs.clone());
    }
    match (lhs, rhs) {
        (CoreType::Int(_), CoreType::Int(_)) => Some(WIDE_INT),
        (CoreType::Text { max_bytes }, CoreType::Text { max_bytes: other }) => {
            Some(CoreType::Text {
                max_bytes: *max_bytes.max(other),
            })
        }
        (CoreType::Enum { values }, CoreType::Enum { values: other }) => Some(CoreType::Enum {
            values: values.union(other).cloned().collect(),
        }),
        (
            CoreType::List { elem, max_len },
            CoreType::List {
                elem: other_elem,
                max_len: other_len,
            },
        ) => Some(CoreType::List {
            elem: Box::new(join(elem, other_elem)?),
            max_len: *max_len.max(other_len),
        }),
        (
            CoreType::Record { members },
            CoreType::Record {
                members: other_members,
            },
        ) if members.keys().eq(other_members.keys()) => {
            let mut joined = BTreeMap::new();
            for ((name, left_ty), right_ty) in members.iter().zip(other_members.values()) {
                joined.insert(name.clone(), join(left_ty, right_ty)?);
            }
            Some(CoreType::Record { members: joined })
        }
        (CoreType::Option { inner }, other) | (other, CoreType::Option { inner }) => {
            let joined = if let CoreType::Option { inner: nested } = other {
                join(inner, nested)?
            } else {
                join(inner, other)?
            };
            Some(CoreType::Option {
                inner: Box::new(joined),
            })
        }
        (left, right) => {
            let ((ls, lu), (rs, ru)) = (numeric(left)?, numeric(right)?);
            if lu == ru { wide(ls.max(rs), lu) } else { None }
        }
    }
}

#[doc = " The `(value, declared)` scales when a decimal or quantity would be stored at"]
#[doc = " another scale than it was computed at, or in an integer at all; only an"]
#[doc = " integer widens into a decimal exactly."]
pub(super) fn rescaled(value: &CoreType, declared: &CoreType) -> Option<(u8, u8)> {
    let (value, declared) = (unwrap_option(value), unwrap_option(declared));
    if matches!(value, CoreType::Int(_)) {
        return None;
    }
    let ((from, _), (to, _)) = (numeric(value)?, numeric(declared)?);
    (from != to || matches!(declared, CoreType::Int(_))).then_some((from, to))
}

#[doc = " Whether `ty` is an integer or an optional one."]
pub(super) fn is_int(ty: &CoreType) -> bool {
    matches!(unwrap_option(ty), CoreType::Int(_))
}

pub(super) fn unwrap_option(ty: &CoreType) -> &CoreType {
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

#[doc = " Whether a value of type `value` may be stored as `declared`: enum values"]
#[doc = " must be declared ones and kinds must agree. Numeric ranges, rescaling and"]
#[doc = " reads of types declared outside the module are the core checker's to decide."]
pub(super) fn fits(value: &CoreType, declared: &CoreType) -> bool {
    match (value, declared) {
        (CoreType::JsonExt, _) | (CoreType::Record { .. }, CoreType::JsonExt) => true,
        (CoreType::Enum { values }, CoreType::Enum { values: allowed }) => {
            values.is_subset(allowed)
        }
        (CoreType::Option { inner }, CoreType::Option { inner: allowed }) => fits(inner, allowed),
        (CoreType::Option { .. }, _) => false,
        (_, CoreType::Option { inner: allowed }) => fits(value, allowed),
        (
            CoreType::List { elem, .. },
            CoreType::List {
                elem: allowed_elem, ..
            },
        ) => fits(elem, allowed_elem),
        (
            CoreType::Record { members },
            CoreType::Record {
                members: allowed_members,
            },
        ) => {
            members.keys().eq(allowed_members.keys())
                && members
                    .values()
                    .zip(allowed_members.values())
                    .all(|(field, expected)| fits(field, expected))
        }
        (lhs, rhs) => join(lhs, rhs).is_some(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use norn_ir::v2::ty::CoreType;

    use super::{fits, join};

    #[test]
    fn join_and_fits_support_typed_lists_and_closed_records() {
        let narrow_rec = CoreType::Record {
            members: BTreeMap::from([("op".to_owned(), CoreType::Text { max_bytes: 3 })]),
        };
        let wide_rec = CoreType::Record {
            members: BTreeMap::from([("op".to_owned(), CoreType::Text { max_bytes: 32 })]),
        };
        let short_list = CoreType::List {
            elem: Box::new(narrow_rec.clone()),
            max_len: 1,
        };
        let long_list = CoreType::List {
            elem: Box::new(wide_rec.clone()),
            max_len: 4,
        };
        assert_eq!(join(&short_list, &long_list), Some(long_list.clone()));
        assert!(fits(&short_list, &long_list));
        assert!(fits(
            &short_list,
            &CoreType::List {
                elem: Box::new(CoreType::JsonExt),
                max_len: 2,
            }
        ));

        let bad_enum_list = CoreType::List {
            elem: Box::new(CoreType::Enum {
                values: BTreeSet::from(["z".to_owned()]),
            }),
            max_len: 1,
        };
        let declared_enum_list = CoreType::List {
            elem: Box::new(CoreType::Enum {
                values: BTreeSet::from(["a".to_owned(), "b".to_owned()]),
            }),
            max_len: 2,
        };
        assert!(!fits(&bad_enum_list, &declared_enum_list));
        assert!(!fits(
            &narrow_rec,
            &CoreType::Record {
                members: BTreeMap::new()
            }
        ));
        assert!(fits(&narrow_rec, &wide_rec));
    }
}
