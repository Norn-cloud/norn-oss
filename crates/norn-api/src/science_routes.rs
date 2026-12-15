//! Science operation name parser retained for CLI compatibility.

/// Data-science operation identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScienceOp {
    /// Forecast operation.
    Forecast,
    /// Survival operation.
    Survival,
    /// Conformal prediction operation.
    Conformal,
    /// Drift detection operation.
    Drift,
    /// Audit operation.
    Audit,
    /// Lifecycle operation.
    Lifecycle,
    /// Lineage operation.
    Lineage,
}

impl ScienceOp {
    /// Parse a science operation name.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "forecast" => Some(Self::Forecast),
            "survival" => Some(Self::Survival),
            "conformal" => Some(Self::Conformal),
            "drift" => Some(Self::Drift),
            "audit" => Some(Self::Audit),
            "lifecycle" => Some(Self::Lifecycle),
            "lineage" => Some(Self::Lineage),
            _ => None,
        }
    }

    /// Wire name of this operation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Forecast => "forecast",
            Self::Survival => "survival",
            Self::Conformal => "conformal",
            Self::Drift => "drift",
            Self::Audit => "audit",
            Self::Lifecycle => "lifecycle",
            Self::Lineage => "lineage",
        }
    }
}
