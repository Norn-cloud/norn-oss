use super::{ArtifactEnvelope, BTreeMap, CoreProgram, EXT, Site, ValueId, World, at, extensions};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionEndorsement {
    pub artifact_id: String,
    pub action_id: String,
    pub policy_id: String,
    pub pointer: String,
    pub rule_id: String,
    pub sink: (String, String),
    pub aliases: BTreeMap<String, String>,
    pub program: std::sync::Arc<CoreProgram>,
    pub operand: ValueId,
    pub site: norn_ir::v2::label::EndorseSite,
}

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
