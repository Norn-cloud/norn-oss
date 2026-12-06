//! Explicit environment-format selection for retained receipts.

/// VAL-ENV: supported formats are distinct domains; unknown versions refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(test, derive(strum::EnumIter))]
pub enum TypeEnvVersion {
    /// Historical projection without currency-source bindings.
    V1,
    /// Historical currency-source and rate projection without decimal-binding owners.
    V2,
    /// Owner-aware projection for new admissions.
    V3,
}

impl TypeEnvVersion {
    /// Every supported format, in declaration order. Decoding searches only this
    /// list, so a decoded format always writes back the number it was read from.
    const ALL: [Self; 3] = [Self::V1, Self::V2, Self::V3];

    /// Decode a receipt's version without reinterpreting unknown formats.
    ///
    /// VAL-ENV by construction: the result is the supported format
    /// whose [`Self::number`] is `version`, or `None` when there is none.
    #[must_use]
    pub const fn from_number(version: u32) -> Option<Self> {
        let mut candidates: &[Self] = &Self::ALL;
        while let [candidate, rest @ ..] = candidates {
            if candidate.number() == version {
                return Some(*candidate);
            }
            candidates = rest;
        }
        None
    }

    /// The exact version written in the canonical preimage and reference.
    #[must_use]
    pub const fn number(self) -> u32 {
        match self {
            Self::V1 => 1,
            Self::V2 => 2,
            Self::V3 => 3,
        }
    }
}
