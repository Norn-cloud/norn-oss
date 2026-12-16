#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScienceOp {
    Forecast,
    Survival,
    Conformal,
    Drift,
    Audit,
    Lifecycle,
    Lineage,
}

impl ScienceOp {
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
