#![doc = " Compiler name parser retained for CLI compatibility."]

#[doc = " Deterministic ontology intelligence compiler identifier."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntelligenceCompiler {
    #[doc = " Optimization compiler."]
    Optimize,
    #[doc = " Hierarchical reconciliation compiler."]
    Hierarchical,
    #[doc = " Survival analysis compiler."]
    Survival,
    #[doc = " Reconciliation compiler."]
    Reconcile,
    #[doc = " Stochastic simulation compiler."]
    Stochastic,
    #[doc = " Digital twin compiler."]
    DigitalTwin,
    #[doc = " OCEL process compiler."]
    Ocel,
    #[doc = " Anomaly detection compiler."]
    Anomaly,
    #[doc = " Blast-radius compiler."]
    BlastRadius,
    #[doc = " Causal analysis compiler."]
    Causal,
    #[doc = " Compliance compiler."]
    Compliance,
    #[doc = " Variance compiler."]
    Variance,
}

impl IntelligenceCompiler {
    #[doc = " Parse a compiler identifier."]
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

    #[doc = " Wire name of this compiler."]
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
