#![doc = " Finite domain evaluation limits and unknown verdicts."]

#[doc = " Maximum finite input combinations explored by one analysis."]
pub const MAX_CONTEXTS: usize = 256;
#[doc = " Maximum row/cell evaluations."]
pub const MAX_EVALUATIONS: usize = 8_192;
#[doc = " Maximum aggregate encoded bytes in an enumerated domain."]
pub const MAX_DOMAIN_BYTES: usize = 65_536;

#[doc = " Why an exhaustive verdict could not be established."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unknown {
    #[doc = " The schema has an unbounded leaf or array."]
    UnboundedDomain,
    #[doc = " Enumeration or expression-work limits would be exceeded."]
    Limit,
    #[doc = " Table loop execution requires a different input model."]
    LoopExecution,
    #[doc = " Array-collect output changes selection even under the first policy."]
    ArrayOutput,
    #[doc = " The engine shares its mutable unary-test subject between cells."]
    SharedSubject,
    #[doc = " Opaque temporal values cannot cross the Norn value projection losslessly."]
    TemporalIntermediate,
    #[doc = " Re-entering the evaluator would normalize an intermediate string or key."]
    NonCanonicalIntermediate,
    #[doc = " An expression did not compile, evaluate, or produce a boolean."]
    Expression(String),
}
