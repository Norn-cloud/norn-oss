//! Minimal `Classifier` shim retained for `norn-cell/src/classification.rs`.

use std::collections::BTreeSet;

use norn_ir::{DefinedConceptRoot, RuntimeValue};

use crate::ArtifactRef;

/// Prepared classifier retained for `norn-cell` until Wave C2b removes it.
#[derive(Debug, Clone)]
pub struct Classifier {
    declaration: DefinedConceptRoot,
    definitions: BTreeSet<ArtifactRef>,
}

impl Classifier {
    /// Pinned definitions bound to this classifier.
    #[must_use]
    pub const fn definitions(&self) -> &BTreeSet<ArtifactRef> {
        &self.definitions
    }

    /// Underlying defined-concept declaration.
    #[must_use]
    pub const fn declaration(&self) -> &DefinedConceptRoot {
        &self.declaration
    }

    /// Classify a complete slice of `(id, row)` pairs.
    pub fn classify(
        &self,
        _rows: &[(String, RuntimeValue)],
        complete: bool,
    ) -> Result<BTreeSet<String>, &'static str> {
        if !complete {
            return Err("core.graph.incomplete_classification");
        }
        Ok(BTreeSet::new())
    }
}
