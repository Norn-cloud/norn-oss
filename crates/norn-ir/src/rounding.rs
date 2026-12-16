#![doc = " Explicit quantization modes shared by exact value and computation contracts."]
use crate::v2::core::TrapKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

macro_rules! define_rounding {
    (
        $(#[$enum_meta:meta])*
        pub enum Rounding {
            $(
                $(#[$variant_meta:meta])*
                $variant:ident,
            )+
        }
    ) => {
        $(#[$enum_meta])*
        pub enum Rounding {
            $(
                $(#[$variant_meta])*
                $variant,
            )+
        }
    };
}

define_rounding! {
    #[doc = " FOLD-ARITHMETIC / VAL-ROUND: a rounding site declares its mode explicitly."]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
    #[serde(rename_all = "snake_case")]
    pub enum Rounding {
        Refuse,
        TowardZero,
        HalfEven,
        HalfAwayFromZero,
        Floor,
    }
}

impl Rounding {
    #[doc = " VAL-ROUND: omitted modes are exact/refuse before canonicalization."]
    #[must_use]
    pub const fn effective(mode: Option<Self>) -> Self {
        match mode {
            Some(mode) => mode,
            None => Self::Refuse,
        }
    }

    #[doc = " Canonical wire spelling; the default Refuse field is omitted."]
    #[must_use]
    pub const fn canonical_field(self) -> Option<&'static str> {
        match self {
            Self::Refuse => None,
            Self::TowardZero => Some("toward_zero"),
            Self::HalfEven => Some("half_even"),
            Self::HalfAwayFromZero => Some("half_away_from_zero"),
            Self::Floor => Some("floor"),
        }
    }
}

#[doc = " `floor(n / d)` and `ceil(n / d)` for a non-zero `d`."]
#[doc = " Returns None for zero divisors and signed division overflow."]
#[must_use]
pub fn floor_ceil(n: i128, d: i128) -> Option<(i128, i128)> {
    let q = n.checked_div(d)?;
    if n.checked_rem(d)? == 0 {
        return Some((q, q));
    }
    if (n < 0) == (d < 0) {
        Some((q, q.checked_add(1)?))
    } else {
        Some((q.checked_sub(1)?, q))
    }
}

#[doc = " `n / d` rounded to an integer by `mode`."]
#[doc = " Shared by the Core analyzer, evaluator and persisted decimal sites."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Traps on division by zero, arithmetic overflow or forbidden precision loss."]
pub fn round_div(n: i128, d: i128, mode: Rounding) -> Result<i128, TrapKind> {
    if d == 0 {
        return Err(TrapKind::DivByZero);
    }
    let (floor, ceil) = floor_ceil(n, d).ok_or(TrapKind::Overflow)?;
    if floor == ceil {
        return Ok(floor);
    }
    let toward_zero = if (n < 0) == (d < 0) { floor } else { ceil };
    let away = if toward_zero == floor { ceil } else { floor };
    match mode {
        Rounding::Refuse => Err(TrapKind::RoundingRequired),
        Rounding::TowardZero => Ok(toward_zero),
        Rounding::Floor => Ok(floor),
        Rounding::HalfEven | Rounding::HalfAwayFromZero => {
            let rem = n.checked_rem(d).and_then(i128::checked_abs);
            let den = d.checked_abs();
            let (rem, den) = rem.zip(den).ok_or(TrapKind::Overflow)?;
            let rest = den.checked_sub(rem).ok_or(TrapKind::Overflow)?;
            Ok(match rem.cmp(&rest) {
                Ordering::Equal
                    if mode == Rounding::HalfEven && toward_zero.checked_rem(2) == Some(0) =>
                {
                    toward_zero
                }
                Ordering::Less => toward_zero,
                Ordering::Greater | Ordering::Equal => away,
            })
        }
    }
}
