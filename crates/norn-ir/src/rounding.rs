//! Explicit quantization modes shared by exact value and computation contracts.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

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

        #[cfg(test)]
        impl Rounding {
            const ALL: &'static [Self] = &[$(Self::$variant,)+];
        }
    };
}

define_rounding! {
    /// FOLD-ARITHMETIC / VAL-ROUND: a rounding site declares its mode explicitly.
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
    /// VAL-ROUND: omitted modes are exact/refuse before canonicalization.
    #[must_use]
    pub const fn effective(mode: Option<Self>) -> Self {
        match mode {
            Some(mode) => mode,
            None => Self::Refuse,
        }
    }

    /// Canonical wire spelling; the default Refuse field is omitted.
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

#[cfg(test)]
mod tests {
    use super::Rounding;

    #[test]
    fn omitted_and_explicit_refuse_have_one_canonical_mode() {
        assert_eq!(
            Rounding::effective(None),
            Rounding::effective(Some(Rounding::Refuse))
        );
        for &mode in Rounding::ALL {
            assert_eq!(Rounding::effective(Some(mode)), mode);
            match mode {
                Rounding::Refuse => assert!(mode.canonical_field().is_none()),
                Rounding::TowardZero
                | Rounding::HalfEven
                | Rounding::HalfAwayFromZero
                | Rounding::Floor => {
                    assert!(mode.canonical_field().is_some());
                }
            }
        }
    }
}
