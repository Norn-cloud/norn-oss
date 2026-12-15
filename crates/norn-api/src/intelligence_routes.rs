//! Compiler name parser retained for CLI compatibility.

/// Deterministic ontology intelligence compiler identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntelligenceCompiler {
    /// Optimization compiler.
    Optimize,
    /// Hierarchical reconciliation compiler.
    Hierarchical,
    /// Survival analysis compiler.
    Survival,
    /// Reconciliation compiler.
    Reconcile,
    /// Stochastic simulation compiler.
    Stochastic,
    /// Digital twin compiler.
    DigitalTwin,
    /// OCEL process compiler.
    Ocel,
    /// Anomaly detection compiler.
    Anomaly,
    /// Blast-radius compiler.
    BlastRadius,
    /// Causal analysis compiler.
    Causal,
    /// Compliance compiler.
    Compliance,
    /// Variance compiler.
    Variance,
}

impl IntelligenceCompiler {
    /// Parse a compiler identifier.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "optimize" => Some(Self::Optimize),
            "hierarchical" => Some(Self::Hierarchical),
            "survival" => Some(Self::Survival),
            "reconcile" => Some(Self::Reconcile),
            "stochastic" => Some(Self::Stochastic),
            "digital_twin" => Some(Self::DigitalTwin),
            "ocel" => Some(Self::Ocel),
            "anomaly" => Some(Self::Anomaly),
            "blast_radius" => Some(Self::BlastRadius),
            "causal" => Some(Self::Causal),
            "compliance" => Some(Self::Compliance),
            "variance" => Some(Self::Variance),
            _ => None,
        }
    }

    /// Wire name of this compiler.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Optimize => "optimize",
            Self::Hierarchical => "hierarchical",
            Self::Survival => "survival",
            Self::Reconcile => "reconcile",
            Self::Stochastic => "stochastic",
            Self::DigitalTwin => "digital_twin",
            Self::Ocel => "ocel",
            Self::Anomaly => "anomaly",
            Self::BlastRadius => "blast_radius",
            Self::Causal => "causal",
            Self::Compliance => "compliance",
            Self::Variance => "variance",
        }
    }
}
