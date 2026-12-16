#![doc = " Typed Core / `RuleIR` v3 / `ActionContract` v2 authoring compiler (`@norn/authoring/v2`),"]
#![doc = " canonical JSON helpers, and shared compiler diagnostics and envelope types."]

pub(crate) mod canonical;
pub(crate) mod types;
pub mod v2;

pub use canonical::{
    CanonicalError, canonical_json, compact_canonical_json, norn_canonical_hash, norn1_sha256,
    to_canonical_json,
};
pub use types::{
    CompilerLimits, EnvelopeOptions, Position, ProfileDiagnostic, RetainedDefinitionDoc,
    SourceLocation,
};
