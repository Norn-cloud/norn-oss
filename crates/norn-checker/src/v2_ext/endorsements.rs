#![doc = " Typed action boundaries shared by approval and data-path analysis."]
use super::{ArtifactEnvelope, BTreeMap, CoreProgram, EXT, Site, ValueId, World, at, extensions};

#[doc = " One approved integrity promotion in an admitted action program."]
#[doc = " Consumers can bind approval to the same typed facts used by IFC."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionEndorsement {
    #[doc = " Envelope containing the action."]
    pub artifact_id: String,
    #[doc = " Ledger action and its effective access policy."]
    pub action_id: String,
    #[doc = " Policy selected by the action, independent of its envelope name."]
    pub policy_id: String,
    #[doc = " Program location within the action."]
    pub pointer: String,
    #[doc = " Enclosing rule."]
    pub rule_id: String,
    #[doc = " Write or refusal destination."]
    pub sink: (String, String),
    #[doc = " Resolved slice aliases."]
    pub aliases: BTreeMap<String, String>,
    #[doc = " Admitted program including the operations defining the operand."]
    pub program: std::sync::Arc<CoreProgram>,
    #[doc = " Value promoted by this operation."]
    pub operand: ValueId,
    #[doc = " IFC location, canonical boundary, justification and incoming label."]
    pub site: norn_ir::v2::label::EndorseSite,
}

#[doc = " Project approved action sites from a definition set. This projection"]
#[doc = " complements admission diagnostics and does not replace checking the set."]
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

#[doc = " Join the summary's approved sites to the operands in this admitted program."]
pub(super) fn record(
    out: &mut Vec<ActionEndorsement>,
    (artifact_id, action_id, policy_id): (&str, &str, &str),
    (pointer, rule_id): (&str, &str),
    (object, property): (&str, &str),
    aliases: &BTreeMap<String, String>,
    core: &CoreProgram,
    sites: Vec<norn_ir::v2::label::EndorseSite>,
) {
    if sites.is_empty() {
        return;
    }
    let mut operands = BTreeMap::new();
    super::law_flow::each_let(core, &mut |binding| {
        if let super::Op::Endorse { value, .. } = &binding.op {
            operands.insert(binding.id, *value);
        }
    });
    let admitted = std::sync::Arc::new(core.clone());
    for site in sites {
        if let Some(&operand) = operands.get(&site.at) {
            out.push(ActionEndorsement {
                artifact_id: artifact_id.to_owned(),
                action_id: action_id.to_owned(),
                policy_id: policy_id.to_owned(),
                pointer: pointer.to_owned(),
                rule_id: rule_id.to_owned(),
                sink: (object.to_owned(), property.to_owned()),
                aliases: aliases.clone(),
                program: std::sync::Arc::clone(&admitted),
                operand,
                site,
            });
        }
    }
}
