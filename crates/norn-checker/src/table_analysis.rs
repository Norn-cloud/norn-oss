pub const MAX_CONTEXTS: usize = 256;
pub const MAX_EVALUATIONS: usize = 8_192;
pub const MAX_DOMAIN_BYTES: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unknown {
    UnboundedDomain,
    Limit,
    LoopExecution,
    ArrayOutput,
    SharedSubject,
    TemporalIntermediate,
    NonCanonicalIntermediate,
    Expression(String),
}
