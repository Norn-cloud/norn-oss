//! Compact cardinality tier reporting and seed declaration checks.

use norn_ir::ArtifactEnvelope;
use serde_json::{Map, Value, json};

use crate::Diagnostic;

pub const CARDINALITY_FORMAT: &str = "norn-checker/cardinality@1";

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CardinalityReport {
    pub inferences: Vec<Value>,
}

impl CardinalityReport {
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        json!({
            "format": CARDINALITY_FORMAT,
            "count": self.inferences.len(),
            "inferences": self.inferences,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeedDeclaration {
    pub source: String,
    pub pointer: String,
    pub object_type: String,
}

pub struct SeedValues {
    pub object_type: String,
    pub key: String,
    pub fields: Map<String, Value>,
}

pub(crate) fn check_catalog_anchors(
    _pool: &[&ArtifactEnvelope],
    _seeds: &[SeedDeclaration],
    _findings: &mut Vec<crate::AnchoringFinding>,
) {
}

#[must_use]
pub fn analyze_cardinality_with_base(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
    _seeds: &[SeedDeclaration],
) -> (CardinalityReport, Vec<Diagnostic>) {
    (CardinalityReport::default(), Vec::new())
}

/// # Errors
/// Never fails in compact mode.
pub const fn check_seed_values(
    _artifacts: &[ArtifactEnvelope],
    _desired: &[SeedValues],
    _live: &[SeedValues],
) -> Result<(), (usize, String)> {
    Ok(())
}
