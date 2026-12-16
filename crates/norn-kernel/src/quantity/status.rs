use serde::{Deserialize, Serialize};

use super::{QuantityError, QuantityPosting};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReservationStatus {
    Open,
    Posted,
    Void,
    Expired,
}

impl ReservationStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Posted => "posted",
            Self::Void => "void",
            Self::Expired => "expired",
        }
    }

    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }
}

impl std::fmt::Display for ReservationStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<&str> for ReservationStatus {
    type Error = QuantityError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "open" => Ok(Self::Open),
            "posted" => Ok(Self::Posted),
            "void" => Ok(Self::Void),
            "expired" => Ok(Self::Expired),
            _unknown => Err(QuantityError::Corrupt),
        }
    }
}

impl std::str::FromStr for ReservationStatus {
    type Err = QuantityError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::try_from(s)
    }
}

impl<'de> Deserialize<'de> for ReservationStatus {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ReservationStatusVisitor;

        impl serde::de::Visitor<'_> for ReservationStatusVisitor {
            type Value = ReservationStatus;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(
                    "a reservation status string (\"open\", \"posted\", \"void\", or \"expired\")",
                )
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if let Ok(status) = ReservationStatus::try_from(value) {
                    Ok(status)
                } else {
                    Err(E::unknown_variant(
                        value,
                        &["open", "posted", "void", "expired"],
                    ))
                }
            }
        }

        deserializer.deserialize_str(ReservationStatusVisitor)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OriginalPostingState {
    #[default]
    Absent,
    Active(QuantityPosting),
    AlreadyReversed(QuantityPosting),
}
