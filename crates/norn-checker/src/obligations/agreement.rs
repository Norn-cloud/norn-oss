pub trait Solver {
    fn run(&mut self, script: &str) -> Result<String, String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKind {
    Law,
    Invariant,
    Guard,
    Precondition,
    Norm,
    Decision,
}

impl RuleKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Law => "law",
            Self::Invariant => "invariant",
            Self::Guard => "guard",
            Self::Precondition => "precondition",
            Self::Norm => "norm",
            Self::Decision => "decision",
        }
    }
}
