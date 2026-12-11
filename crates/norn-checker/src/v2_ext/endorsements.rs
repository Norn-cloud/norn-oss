//! Typed action boundaries shared by approval and data-path analysis.
use super::{ArtifactEnvelope, BTreeMap, CoreProgram, EXT, Site, ValueId, World, at, extensions};

/// One approved integrity promotion in an admitted action program.
/// Consumers can bind approval to the same typed facts used by IFC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionEndorsement {
    /// Envelope containing the action.
    pub artifact_id: String,
    /// Ledger action and its effective access policy.
    pub action_id: String,
    /// Policy selected by the action, independent of its envelope name.
    pub policy_id: String,
    /// Program location within the action.
    pub pointer: String,
    /// Enclosing rule.
    pub rule_id: String,
    /// Write or refusal destination.
    pub sink: (String, String),
    /// Resolved slice aliases.
    pub aliases: BTreeMap<String, String>,
    /// Admitted program including the operations defining the operand.
    pub program: std::sync::Arc<CoreProgram>,
    /// Value promoted by this operation.
    pub operand: ValueId,
    /// IFC location, canonical boundary, justification and incoming label.
    pub site: norn_ir::v2::label::EndorseSite,
}

/// Project approved action sites from a definition set. This projection
/// complements admission diagnostics and does not replace checking the set.
#[must_use]
pub fn action_endorsements(artifacts: &[ArtifactEnvelope]) -> Vec<ActionEndorsement> {
    let world = World::new(&artifacts.iter().collect::<Vec<_>>());
    let mut sites = Vec::new();
    for (artifact, payload) in extensions(artifacts) {
        if let Some(action) = at(&payload, EXT).get("action") {
            let mut site = Site {
                artifact: &artifact.artifact_id,
                out: &mut Vec::new(),
            };
            world.action(&mut site, &payload, action, Some(&mut sites));
        }
    }
    sites
}

impl ActionEndorsement {
    /// An admitted binding is unique within its enclosing program.
    pub(crate) fn location(&self) -> (&str, &str, ValueId) {
        (&self.artifact_id, &self.pointer, self.site.at)
    }
}
