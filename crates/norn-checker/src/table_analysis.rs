//! Finite domain evaluation limits and unknown verdicts shared with Lane C passes.

/// Maximum finite input combinations explored by one analysis.
pub const MAX_CONTEXTS: usize = 256;
/// Maximum row/cell evaluations.
pub const MAX_EVALUATIONS: usize = 8_192;
/// Maximum aggregate encoded bytes in an enumerated domain.
pub const MAX_DOMAIN_BYTES: usize = 65_536;

/// Why an exhaustive verdict could not be established.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unknown {
    /// The schema has an unbounded leaf or array.
    UnboundedDomain,
    /// Enumeration or expression-work limits would be exceeded.
    Limit,
    /// Table loop execution requires a different input model.
    LoopExecution,
    /// Array-collect output changes selection even under the first policy.
    ArrayOutput,
    /// The engine shares its mutable unary-test subject between cells.
    SharedSubject,
    /// Opaque temporal values cannot cross the Norn value projection losslessly.
    TemporalIntermediate,
    /// Re-entering the evaluator would normalize an intermediate string or key.
    NonCanonicalIntermediate,
    /// An expression did not compile, evaluate, or produce a boolean.
    Expression(String),
}
