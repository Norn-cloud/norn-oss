//! Minimal compatibility shim for legacy v1 fact-decision inspection used by Lane C.

use norn_ir::{ArtifactEnvelope, FactChangeOp, JsonValue};

pub mod codes {
    pub const UNKNOWN_TRANSITION: &str = "lifecycle.write.unknown_transition";
}

/// Compatibility wrapper over legacy fact-change output schemas.
pub struct FactSchema<'a>(std::marker::PhantomData<&'a JsonValue>);

impl<'a> FactSchema<'a> {
    #[must_use]
    pub const fn of(_value: &'a JsonValue) -> Option<Self> {
        None
    }

    #[must_use]
    pub const fn ops(&self) -> Vec<FactChangeOp> {
        Vec::new()
    }

    #[must_use]
    pub const fn values(&self, _field: &str) -> Option<Vec<&'a str>> {
        None
    }
}

pub(crate) fn fact_decisions<'a>(
    _artifacts: impl IntoIterator<Item = &'a ArtifactEnvelope>,
) -> Vec<(&'a ArtifactEnvelope, JsonValue)> {
    Vec::new()
}

pub(crate) fn rule_emitted_transitions(
    _artifact: &ArtifactEnvelope,
) -> Option<Vec<(String, String, String)>> {
    None
}
