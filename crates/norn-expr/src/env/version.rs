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

/// VAL-ENV, exhaustive over the domain the type itself defines (`EnumIter`).
///
/// `from_number` returns only a member of `ALL` whose number matches, so over
/// every `u32` it is exact once `ALL` lists every variant and numbers never
/// alias; both finite facts are checked here for every variant and pair.
#[cfg(test)]
mod tests {
    use super::TypeEnvVersion;
    use strum::IntoEnumIterator;

    #[test]
    fn val_env_decoding_searches_every_variant_once() {
        let variants: Vec<TypeEnvVersion> = TypeEnvVersion::iter().collect();
        assert_eq!(TypeEnvVersion::ALL.as_slice(), variants.as_slice());
    }

    #[test]
    fn val_env_versions_never_alias_and_round_trip() {
        for left in TypeEnvVersion::iter() {
            assert_eq!(TypeEnvVersion::from_number(left.number()), Some(left));
            for right in TypeEnvVersion::iter() {
                assert_eq!(left.number() == right.number(), left == right);
            }
        }
    }

    #[test]
    fn val_env_supported_numbers_are_exactly_one_two_three() {
        let numbers: Vec<u32> = TypeEnvVersion::iter().map(TypeEnvVersion::number).collect();
        assert_eq!(numbers, [1, 2, 3]);
        for unknown in [0, 4, u32::MAX] {
            assert_eq!(TypeEnvVersion::from_number(unknown), None);
        }
    }
}
