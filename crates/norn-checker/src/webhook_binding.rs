#![doc = " Minimal webhook binding admission check (connector set pass)."]

use norn_ir::ArtifactEnvelope;

use crate::Diagnostic;

pub(crate) const fn check_set(
    _artifacts: &[ArtifactEnvelope],
    _base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    Vec::new()
}
